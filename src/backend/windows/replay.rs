//! Replaying the USN journal onto a [`FileTree`].
//!
//! Both a diff (a bounded range between two checkpoints) and a watch (an open-ended stream) are
//! the same thing: the records of the journal are read in order and applied to the tree that was
//! captured at the start, and every record that touches the watched root turns into a [`Change`].
//! The only difference is where the replay stops, so the machinery lives here and
//! [`super::diff::DiffIter`] / [`super::watch::WatchIter`] only decide what to do when the journal
//! runs out.

use core::slice;
use std::{
    collections::{HashMap, VecDeque},
    ffi::{OsStr, OsString},
    marker::PhantomData,
    os::windows::{ffi::OsStringExt, io::OwnedHandle},
    path::PathBuf,
    sync::Arc,
};

use windows::Win32::{
    Foundation::{
        ERROR_JOURNAL_DELETE_IN_PROGRESS, ERROR_JOURNAL_ENTRY_DELETED, ERROR_JOURNAL_NOT_ACTIVE,
    },
    Storage::FileSystem::FILE_FLAGS_AND_ATTRIBUTES,
    System::{
        IO::DeviceIoControl,
        Ioctl::{
            FSCTL_READ_USN_JOURNAL, READ_USN_JOURNAL_DATA_V1, USN_REASON_BASIC_INFO_CHANGE,
            USN_REASON_CLOSE, USN_REASON_COMPRESSION_CHANGE, USN_REASON_DATA_EXTEND,
            USN_REASON_DATA_OVERWRITE, USN_REASON_DATA_TRUNCATION, USN_REASON_EA_CHANGE,
            USN_REASON_ENCRYPTION_CHANGE, USN_REASON_FILE_CREATE, USN_REASON_FILE_DELETE,
            USN_REASON_HARD_LINK_CHANGE, USN_REASON_INTEGRITY_CHANGE, USN_REASON_NAMED_DATA_EXTEND,
            USN_REASON_NAMED_DATA_OVERWRITE, USN_REASON_NAMED_DATA_TRUNCATION,
            USN_REASON_OBJECT_ID_CHANGE, USN_REASON_RENAME_NEW_NAME, USN_REASON_RENAME_OLD_NAME,
            USN_REASON_REPARSE_POINT_CHANGE, USN_REASON_SECURITY_CHANGE, USN_REASON_STREAM_CHANGE,
            USN_RECORD_V3,
        },
    },
};

use crate::{
    Change, Error, FileType, Result,
    backend::{
        BUFFER_SIZE, Buffer, CheckpointInner, FileId,
        scan::FileTree,
        types::OwnedHandleExt,
        windows::{VolumePath, is_win32_error},
    },
};

/// The size of the header `FSCTL_READ_USN_JOURNAL` writes before the first record.
const USN_JOURNAL_HEADER_SIZE: usize = 8;

/// A cursor over the USN journal of a volume.
#[derive(Debug, Clone)]
pub(crate) struct Journal {
    volume_handle: Arc<OwnedHandle>,
    volume_path: VolumePath,
    usn_journal_id: u64,
    buffer: Box<Buffer>,
    bytes_returned: u32,
    /// The USN the next [`Journal::fill`] starts from.
    next_usn: i64,
}

impl Journal {
    pub(crate) fn new(
        volume_handle: Arc<OwnedHandle>,
        volume_path: VolumePath,
        usn_journal_id: u64,
        start_usn: i64,
    ) -> Self {
        Self {
            volume_handle,
            volume_path,
            usn_journal_id,
            buffer: Box::new(Buffer::new()),
            bytes_returned: 0,
            next_usn: start_usn,
        }
    }

    /// Reads the next batch of records into the buffer.
    ///
    /// Returns `false` when the journal has no record left at the moment. This never blocks:
    /// `BytesToWaitFor` is zero, so a watch polls instead of parking in the kernel. The journal is
    /// a persistent log with an explicit cursor, so polling cannot lose a record the way a missing
    /// `ReadDirectoryChangesW` read would.
    fn fill(&mut self) -> Result<bool> {
        let input = READ_USN_JOURNAL_DATA_V1 {
            StartUsn: self.next_usn,
            ReasonMask: 0xffffffff, // All
            ReturnOnlyOnClose: 0,
            Timeout: 0,
            BytesToWaitFor: 0,
            UsnJournalID: self.usn_journal_id,
            MinMajorVersion: 3, // To retrieve V3 record (with FILE_ID_128)
            MaxMajorVersion: 3,
        };
        // SAFETY: read a usn journal with valid input and output buffers.
        let result = unsafe {
            DeviceIoControl(
                self.volume_handle.raw(),
                FSCTL_READ_USN_JOURNAL,
                Some(&input as *const _ as *const _),
                size_of::<READ_USN_JOURNAL_DATA_V1>() as u32,
                Some(self.buffer.as_mut_ptr() as _),
                BUFFER_SIZE as u32,
                Some(&mut self.bytes_returned),
                None,
            )
        };
        if let Err(err) = result {
            return Err(self.map_err(err));
        }
        let more = self.bytes_returned as usize > USN_JOURNAL_HEADER_SIZE;
        if more {
            self.next_usn = i64::from_ne_bytes(
                self.buffer.as_slice()[0..USN_JOURNAL_HEADER_SIZE]
                    .try_into()
                    .expect("there are more than 8 bytes in the buffer"),
            );
        }
        Ok(more)
    }

    /// Maps the errors that mean "the journal can no longer answer for this cursor" onto the
    /// dedicated variants, so that a watch can report them as a desync instead of dying.
    fn map_err(&self, err: windows::core::Error) -> Error {
        if is_win32_error(&err, ERROR_JOURNAL_ENTRY_DELETED) {
            // The records we asked for have already been overwritten.
            Error::JournalTruncated
        } else if is_win32_error(&err, ERROR_JOURNAL_NOT_ACTIVE)
            || is_win32_error(&err, ERROR_JOURNAL_DELETE_IN_PROGRESS)
        {
            // The journal was deleted (and possibly recreated) under us, so our id is stale.
            Error::JournalNotAvailable
        } else {
            Error::windows_io(PathBuf::from(&self.volume_path), err)
        }
    }

    fn record(&self, offset: usize) -> UsnRecord<'_> {
        // SAFETY: the buffer is filled by `fill` before this is called
        let ptr = unsafe { self.buffer.as_ptr().add(offset).cast::<USN_RECORD_V3>() };
        UsnRecord {
            ptr,
            marker: PhantomData,
        }
    }
}

#[derive(Debug, Clone, Copy)]
enum State {
    NeedFill,
    Batch { offset: usize },
    Done,
}

/// Walks the journal and turns its records into [`Change`]s.
#[derive(Debug, Clone)]
pub(crate) struct Replayer {
    journal: Journal,
    replay: Replay,
    volume_serial_number: u64,
    state: State,
    /// The USN of the first record that has not been replayed yet.
    cursor: i64,
    /// The USN of the record that was replayed last.
    record_usn: i64,
}

impl Replayer {
    pub(crate) fn new(journal: Journal, replay: Replay, volume_serial_number: u64) -> Self {
        let start_usn = journal.next_usn;
        Self {
            journal,
            replay,
            volume_serial_number,
            state: State::NeedFill,
            cursor: start_usn,
            record_usn: start_usn,
        }
    }

    /// Reads the first batch eagerly so that a journal that has already dropped the records we
    /// need is reported before any change is yielded.
    pub(crate) fn prime(&mut self) -> Result<()> {
        match self.journal.fill() {
            Ok(true) => {
                self.state = State::Batch {
                    offset: USN_JOURNAL_HEADER_SIZE,
                };
                Ok(())
            }
            // Nothing to read yet; `next_change` will try again.
            Ok(false) => Ok(()),
            Err(err) => {
                self.state = State::Done;
                Err(err)
            }
        }
    }

    /// The next change, or `None` when the journal has been read up to `target` (or to its end
    /// when there is no target).
    ///
    /// Without a target the replayer stays resumable: calling it again after `None` reads whatever
    /// has been written to the journal in the meantime.
    pub(crate) fn next_change(&mut self, target: Option<i64>) -> Option<Result<Change>> {
        loop {
            if let Some(change) = self.replay.pending.pop_front() {
                return Some(Ok(change));
            }
            match self.state {
                State::Done => return None,
                State::NeedFill => {
                    if target.is_some_and(|target| self.journal.next_usn >= target) {
                        self.state = State::Done;
                        return None;
                    }
                    match self.journal.fill() {
                        Ok(true) => {
                            self.state = State::Batch {
                                offset: USN_JOURNAL_HEADER_SIZE,
                            };
                        }
                        // Exhausted for now. The state is left at `NeedFill` on purpose.
                        Ok(false) => return None,
                        Err(err) => {
                            self.state = State::Done;
                            return Some(Err(err));
                        }
                    }
                }
                State::Batch { offset } => {
                    if let Err(err) = self.advance(offset, target) {
                        return Some(Err(err));
                    }
                }
            }
        }
    }

    /// Replays records from `offset` until one of them produces a change.
    fn advance(&mut self, mut offset: usize, target: Option<i64>) -> Result<()> {
        let bytes = self.journal.bytes_returned as usize;
        while offset + size_of::<USN_RECORD_V3>() <= bytes {
            let (usn, record_length, info) = {
                let record = self.journal.record(offset);
                let usn = record.usn();
                if target.is_some_and(|target| usn >= target) {
                    self.state = State::Done;
                    self.cursor = usn;
                    return Ok(());
                }
                let record_length = record.record_length() as usize;
                if record_length < size_of::<USN_RECORD_V3>() || offset + record_length > bytes {
                    self.state = State::Done;
                    return Err(Error::JournalCorrupted);
                }
                let file_id = record.file_id(self.volume_serial_number);
                let parent_id = record.parent_file_id(self.volume_serial_number);
                // The journal covers the whole volume, so most records are about files we don't
                // care about. Only build a `RecordInfo` (which copies the name out) for the rest.
                let info = (self.replay.tree.contains(&parent_id)
                    || self.replay.tree.contains(&file_id))
                .then(|| RecordInfo {
                    file_id,
                    parent_id,
                    name: record.file_name(),
                    reason: record.reason(),
                    file_type: record.file_type(),
                });
                (usn, record_length, info)
            };

            offset += record_length;
            self.record_usn = usn;
            self.cursor = self.peek_usn(offset);
            self.state = State::Batch { offset };

            if let Some(info) = info {
                self.replay.replay(usn, info);
                return Ok(());
            }
        }
        self.state = State::NeedFill;
        self.cursor = self.journal.next_usn;
        Ok(())
    }

    /// The USN of the record at `offset`, or the start of the next batch when the batch ends here.
    fn peek_usn(&self, offset: usize) -> i64 {
        if offset + size_of::<USN_RECORD_V3>() <= self.journal.bytes_returned as usize {
            self.journal.record(offset).usn()
        } else {
            self.journal.next_usn
        }
    }

    /// The USN a checkpoint may be taken at right now.
    ///
    /// This is not [`Replayer::cursor`]: a record whose changes have not all been yielded yet, and
    /// the first half of a rename that has not been paired up yet, both hold it back. Replaying a
    /// record twice only duplicates changes, whereas skipping one loses them.
    pub(crate) fn safe_usn(&self) -> i64 {
        if let Some(rename) = &self.replay.pending_rename {
            rename.usn
        } else if self.replay.pending.is_empty() {
            self.cursor
        } else {
            self.record_usn
        }
    }

    pub(crate) fn tree(&self) -> &FileTree {
        &self.replay.tree
    }

    /// Closes the coalescing window, see [`Replay::reported_reasons`].
    pub(crate) fn end_of_batch(&mut self) {
        self.replay.reported_reasons.clear();
    }
}

/// Where the type of a file that the replay has not seen before comes from.
#[derive(Debug, Clone)]
pub(crate) enum TypeSource {
    /// A diff has the tree of the newer checkpoint, which still carries the reparse tag of every
    /// file that survived the range.
    Checkpoint(Arc<CheckpointInner>),
    /// A live watch has no such tree. A record carries no reparse tag, so a symlink created while
    /// watching is reported as a plain file or directory.
    // TODO: look the tag up with `OpenFileById` on the volume handle when the record says the file
    // is a reparse point.
    Live,
}

/// The state a replay carries between records.
#[derive(Debug, Clone)]
pub(crate) struct Replay {
    /// The tree as of the point of the journal that has been replayed so far.
    tree: FileTree,
    /// The reasons already reported for each file that is currently open.
    ///
    /// A file that is written to over and over produces one record per write, and reporting each
    /// of them as a `Modified` is rarely what a caller wants. The reasons accumulate until the
    /// file is closed, and a watch additionally clears them whenever the journal runs dry (see
    /// [`Replayer::end_of_batch`]) so that a file that stays open forever is still reported again
    /// as it keeps changing.
    reported_reasons: HashMap<FileId, u32>,
    /// Where the file of the last `USN_REASON_RENAME_OLD_NAME` record was.
    pending_rename: Option<PendingRename>,
    /// The changes of the last replayed record that have not been yielded yet.
    pending: VecDeque<Change>,
    types: TypeSource,
}

/// The old half of a rename, which is a record of its own.
#[derive(Debug, Clone)]
struct PendingRename {
    file_id: FileId,
    parent_id: FileId,
    name: OsString,
    path: PathBuf,
    /// The USN of the record, so that a checkpoint taken between the two halves resumes before it.
    usn: i64,
}

impl Replay {
    pub(crate) fn new(tree: FileTree, types: TypeSource) -> Self {
        Self {
            tree,
            reported_reasons: HashMap::new(),
            pending_rename: None,
            pending: VecDeque::new(),
            types,
        }
    }

    /// The type of the file a record is about.
    ///
    /// The record doesn't have a reparse tag, so we can only tell whether it's a symlink when the
    /// file is known to a tree.
    fn file_type(&self, file_id: FileId, from_record: FileType) -> FileType {
        let known = match &self.types {
            TypeSource::Checkpoint(new) => new.file_tree.file_type(file_id),
            TypeSource::Live => self.tree.file_type(file_id),
        };
        known.unwrap_or(from_record)
    }

    /// Replays one record onto [`Replay::tree`] and queues the changes it describes.
    fn replay(&mut self, usn: i64, record: RecordInfo) {
        let RecordInfo {
            file_id,
            parent_id,
            name,
            reason,
            file_type,
        } = record;

        let reported = self.reported_reasons.get(&file_id).copied().unwrap_or(0);
        let new_reasons = reason & !reported;
        if reason & USN_REASON_CLOSE == 0 {
            self.reported_reasons.insert(file_id, reported | reason);
        } else {
            // The reasons start over the next time the file is opened.
            self.reported_reasons.remove(&file_id);
        }

        // A file created within the replayed range is reported as a single `Created`, so whatever
        // is written into it before it is closed is not a change of its own.
        let modified = new_reasons & MODIFY_MASK != 0 && reason & USN_REASON_FILE_CREATE == 0;

        if new_reasons & USN_REASON_RENAME_OLD_NAME != 0 {
            self.pending_rename = self
                .tree
                .path_of(parent_id, &name)
                .map(|path| PendingRename {
                    file_id,
                    parent_id,
                    name: name.clone(),
                    path,
                    usn,
                });
        }

        if new_reasons & USN_REASON_FILE_CREATE != 0 {
            if let Some(path) = self.tree.path_of(parent_id, &name) {
                let file_type = self.file_type(file_id, file_type);
                self.tree
                    .insert(file_id, parent_id, name.clone(), file_type);
                self.pending.push_back(Change::create(path, file_type));
            }
        } else if new_reasons & USN_REASON_RENAME_NEW_NAME != 0 {
            self.replay_rename(file_id, parent_id, &name, file_type, modified);
        } else if new_reasons & USN_REASON_HARD_LINK_CHANGE != 0 {
            self.replay_hard_link(file_id, parent_id, &name, file_type);
        } else if modified && let Some(path) = self.tree.path_of(parent_id, &name) {
            self.pending.push_back(Change::modify(path));
        }

        if new_reasons & USN_REASON_FILE_DELETE != 0 {
            // The id may be reused by a later file, so nothing about the old one may be left.
            self.reported_reasons.remove(&file_id);
            if let Some(path) = self.tree.path_of(parent_id, &name) {
                let file_type = self
                    .tree
                    .remove(file_id, parent_id, &name)
                    .unwrap_or(file_type);
                self.pending.push_back(Change::delete(path, file_type));
            }
        }
    }

    /// Replays the `USN_REASON_RENAME_NEW_NAME` half of a rename.
    fn replay_rename(
        &mut self,
        file_id: FileId,
        parent_id: FileId,
        name: &OsStr,
        file_type: FileType,
        modified: bool,
    ) {
        let from = self
            .pending_rename
            .take()
            .filter(|rename| rename.file_id == file_id);
        let to = self.tree.path_of(parent_id, name);
        match (from, to) {
            (Some(from), Some(to)) => {
                let file_type = self
                    .tree
                    .remove(from.file_id, from.parent_id, &from.name)
                    .unwrap_or(file_type);
                self.tree
                    .insert(file_id, parent_id, name.to_os_string(), file_type);
                self.pending
                    .push_back(Change::rename(from.path, to, modified));
            }
            (Some(from), None) => {
                // Moved out of the root.
                let file_type = self
                    .tree
                    .remove(from.file_id, from.parent_id, &from.name)
                    .unwrap_or(file_type);
                self.pending.push_back(Change::delete(from.path, file_type));
            }
            (None, Some(to)) => {
                // Moved into the root.
                let file_type = self.file_type(file_id, file_type);
                self.tree
                    .insert(file_id, parent_id, name.to_os_string(), file_type);
                self.pending.push_back(Change::create(to, file_type));
            }
            (None, None) => {}
        }
    }

    /// Replays a `USN_REASON_HARD_LINK_CHANGE` record.
    fn replay_hard_link(
        &mut self,
        file_id: FileId,
        parent_id: FileId,
        name: &OsStr,
        file_type: FileType,
    ) {
        let Some(path) = self.tree.path_of(parent_id, name) else {
            return;
        };
        if let Some(file_type) = self.tree.remove(file_id, parent_id, name) {
            self.pending.push_back(Change::delete(path, file_type));
        } else {
            let file_type = self.file_type(file_id, file_type);
            self.tree
                .insert(file_id, parent_id, name.to_os_string(), file_type);
            self.pending.push_back(Change::create(path, file_type));
        }
    }
}

/// The reasons that mean the file itself was changed.
const MODIFY_MASK: u32 = USN_REASON_DATA_OVERWRITE
    | USN_REASON_DATA_EXTEND
    | USN_REASON_DATA_TRUNCATION
    | USN_REASON_NAMED_DATA_OVERWRITE
    | USN_REASON_NAMED_DATA_EXTEND
    | USN_REASON_NAMED_DATA_TRUNCATION
    | USN_REASON_EA_CHANGE
    | USN_REASON_SECURITY_CHANGE
    | USN_REASON_BASIC_INFO_CHANGE
    | USN_REASON_COMPRESSION_CHANGE
    | USN_REASON_ENCRYPTION_CHANGE
    | USN_REASON_OBJECT_ID_CHANGE
    | USN_REASON_REPARSE_POINT_CHANGE
    | USN_REASON_STREAM_CHANGE
    | USN_REASON_INTEGRITY_CHANGE;

/// What we need from a `USN_RECORD_V3`, copied out of the buffer so that the tree can be updated.
#[derive(Debug)]
struct RecordInfo {
    file_id: FileId,
    parent_id: FileId,
    name: OsString,
    reason: u32,
    file_type: FileType,
}

#[derive(Debug, Clone)]
struct UsnRecord<'a> {
    ptr: *const USN_RECORD_V3,
    marker: PhantomData<&'a ()>,
}

// SAFETY: ^1
// We use `read_unaligned`s to ensure the correctness because windows API doesn't
// guarantee the offset always has a 8 byte alignment and compiler optimization
// might introduce an UB.
impl UsnRecord<'_> {
    fn usn(&self) -> i64 {
        // SAFETY: see ^1
        unsafe { (&raw const (*self.ptr).Usn).read_unaligned() }
    }

    fn record_length(&self) -> u32 {
        // SAFETY: see ^1
        unsafe { (&raw const (*self.ptr).RecordLength).read_unaligned() }
    }

    fn raw_name(&self) -> &[u16] {
        // The name is stored at `FileNameOffset` rather than at the end of the structure, so
        // that a record of a newer version can still be read as a V3 one.
        // SAFETY: see ^1.
        let (offset, len) = unsafe {
            (
                (&raw const (*self.ptr).FileNameOffset).read_unaligned() as usize,
                (&raw const (*self.ptr).FileNameLength).read_unaligned() as usize,
            )
        };
        if offset + len > self.record_length() as usize {
            return &[];
        }
        // SAFETY: see ^1. `offset` is a multiple of 4 in practice and the record itself is 8
        // byte aligned, so the name is aligned to the 2 bytes a wide char needs.
        unsafe {
            let ptr = self.ptr.cast::<u8>().add(offset).cast::<u16>();
            // Divide by 2 because `len` is in bytes but the os str is wide
            slice::from_raw_parts(ptr, len / 2)
        }
    }

    fn file_name(&self) -> OsString {
        OsString::from_wide(self.raw_name())
    }

    fn file_id(&self, volume_serial_number: u64) -> FileId {
        // SAFETY: see ^1
        let file_id = unsafe { (&raw const (*self.ptr).FileReferenceNumber).read_unaligned() };
        FileId {
            volume_serial_number,
            file_id,
        }
    }

    fn parent_file_id(&self, volume_serial_number: u64) -> FileId {
        // SAFETY: see ^1
        let file_id =
            unsafe { (&raw const (*self.ptr).ParentFileReferenceNumber).read_unaligned() };
        FileId {
            volume_serial_number,
            file_id,
        }
    }

    fn reason(&self) -> u32 {
        // SAFETY: see ^1
        unsafe { (&raw const (*self.ptr).Reason).read_unaligned() }
    }

    /// The type of the file as far as the record tells.
    ///
    /// A record has no reparse tag, so a symlink can't be told apart here. See
    /// [`Replay::file_type`].
    fn file_type(&self) -> FileType {
        // SAFETY: see ^1
        let attrs = unsafe { (&raw const (*self.ptr).FileAttributes).read_unaligned() };
        FileType::from_raw(FILE_FLAGS_AND_ATTRIBUTES(attrs), 0)
    }
}
