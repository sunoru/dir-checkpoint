use core::slice;
use std::{
    collections::{HashMap, VecDeque},
    ffi::{OsStr, OsString},
    marker::PhantomData,
    os::windows::{ffi::OsStringExt, io::OwnedHandle},
    path::PathBuf,
    sync::Arc,
};

use windows::{
    Win32::{
        Foundation::ERROR_JOURNAL_ENTRY_DELETED,
        Storage::FileSystem::FILE_FLAGS_AND_ATTRIBUTES,
        System::{
            IO::DeviceIoControl,
            Ioctl::{
                FSCTL_READ_USN_JOURNAL, READ_USN_JOURNAL_DATA_V1, USN_REASON_BASIC_INFO_CHANGE,
                USN_REASON_CLOSE, USN_REASON_COMPRESSION_CHANGE, USN_REASON_DATA_EXTEND,
                USN_REASON_DATA_OVERWRITE, USN_REASON_DATA_TRUNCATION, USN_REASON_EA_CHANGE,
                USN_REASON_ENCRYPTION_CHANGE, USN_REASON_FILE_CREATE, USN_REASON_FILE_DELETE,
                USN_REASON_HARD_LINK_CHANGE, USN_REASON_INTEGRITY_CHANGE,
                USN_REASON_NAMED_DATA_EXTEND, USN_REASON_NAMED_DATA_OVERWRITE,
                USN_REASON_NAMED_DATA_TRUNCATION, USN_REASON_OBJECT_ID_CHANGE,
                USN_REASON_RENAME_NEW_NAME, USN_REASON_RENAME_OLD_NAME,
                USN_REASON_REPARSE_POINT_CHANGE, USN_REASON_SECURITY_CHANGE,
                USN_REASON_STREAM_CHANGE, USN_RECORD_V3,
            },
        },
    },
    core::HRESULT,
};

use crate::{
    Change, Diff, Error, ExactDiff, FileType, Result,
    backend::{
        BUFFER_SIZE, Buffer, CheckpointInner, FileId,
        scan::FileTree,
        types::OwnedHandleExt,
        windows::{VolumePath, open_volume, query_journal},
    },
    diff::{ExactDiffInner, UnknownReason},
};

#[derive(Debug, Clone)]
pub(crate) struct DiffIter {
    volume_handle: Arc<OwnedHandle>,
    new: Arc<CheckpointInner>,

    buffer: Box<Buffer>,
    bytes_returned: u32,
    next_usn: i64,

    /// The tree as of the point of the journal that has been replayed so far.
    tree: FileTree,
    /// The reasons already reported for each file that is currently open. See [`DiffIter::replay`].
    reported_reasons: HashMap<FileId, u32>,
    /// Where the file of the last `USN_REASON_RENAME_OLD_NAME` record was.
    pending_rename: Option<PendingRename>,
    /// The changes of the last replayed record that have not been yielded yet.
    pending: VecDeque<Change>,

    state: DiffIterState,
}

/// The old half of a rename, which is a record of its own.
#[derive(Debug, Clone)]
struct PendingRename {
    file_id: FileId,
    parent_id: FileId,
    name: OsString,
    path: PathBuf,
}

#[derive(Debug, Clone, Copy)]
enum DiffIterState {
    NeedFill,
    Batch { offset: usize },
    Done,
}

const USN_JOURNAL_HEADER_SIZE: usize = 8;

impl Iterator for DiffIter {
    type Item = Result<Change>;

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            if let Some(change) = self.pending.pop_front() {
                return Some(Ok(change));
            }
            match self.state {
                DiffIterState::NeedFill => match self.fill_buffer() {
                    Ok(true) => {
                        // Buffer is filled
                        self.state = DiffIterState::Batch {
                            offset: USN_JOURNAL_HEADER_SIZE,
                        };
                    }
                    Ok(false) => {
                        // No more entries
                        self.state = DiffIterState::Done;
                        return None;
                    }
                    Err(err) => {
                        self.state = DiffIterState::Done;
                        if err.code() == HRESULT::from_win32(ERROR_JOURNAL_ENTRY_DELETED.0) {
                            return Some(Err(Error::JournalTruncated));
                        }
                        return Some(Err(Error::windows_io(
                            &PathBuf::from(&self.new.volume_path),
                            err,
                        )));
                    }
                },
                DiffIterState::Batch { offset } => {
                    // The state might be updated in `next_change`.
                    match self.next_change(offset) {
                        Ok(Some(change)) => {
                            return Some(Ok(change));
                        }
                        Ok(None) => {
                            continue;
                        }
                        Err(err) => {
                            return Some(Err(err));
                        }
                    }
                }
                DiffIterState::Done => {
                    return None;
                }
            }
        }
    }
}

impl DiffIter {
    fn target_usn(&self) -> i64 {
        self.new.next_usn
    }

    fn usn_journal_id(&self) -> u64 {
        self.new.usn_journal_id
    }

    fn volume_serial_number(&self) -> u64 {
        self.new.file_tree.volume_serial_number()
    }

    fn fill_buffer(&mut self) -> windows::core::Result<bool> {
        if self.next_usn >= self.target_usn() {
            // No more entries to scan
            return Ok(false);
        }
        let input = READ_USN_JOURNAL_DATA_V1 {
            StartUsn: self.next_usn,
            ReasonMask: 0xffffffff, // All
            ReturnOnlyOnClose: 0,
            Timeout: 0,
            BytesToWaitFor: 0,
            UsnJournalID: self.usn_journal_id(),
            MinMajorVersion: 3, // To retrieve V3 record (with FILE_ID_128)
            MaxMajorVersion: 3,
        };
        // SAFETY: read a usn journal with valid input and output buffers.
        unsafe {
            DeviceIoControl(
                self.volume_handle.raw(),
                FSCTL_READ_USN_JOURNAL,
                Some(&input as *const _ as *const _),
                size_of::<READ_USN_JOURNAL_DATA_V1>() as u32,
                Some(self.buffer.as_mut_ptr() as _),
                BUFFER_SIZE as u32,
                Some(&mut self.bytes_returned),
                None,
            )?;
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

    fn record(&self, offset: usize) -> UsnRecord<'_> {
        // SAFETY: the buffer is filled by `fill_buffer` before this is called
        let ptr = unsafe { self.buffer.as_ptr().add(offset).cast::<USN_RECORD_V3>() };
        UsnRecord {
            ptr,
            marker: PhantomData,
        }
    }

    fn next_change(&mut self, mut offset: usize) -> Result<Option<Change>> {
        while offset + size_of::<USN_RECORD_V3>() <= self.bytes_returned as usize {
            let record = self.record(offset);
            let usn = record.usn();
            if usn >= self.target_usn() {
                self.state = DiffIterState::Done;
                return Ok(None);
            }
            let record_length = record.record_length() as usize;
            if record_length < size_of::<USN_RECORD_V3>()
                || offset + record_length > self.bytes_returned as usize
            {
                self.state = DiffIterState::Done;
                return Err(Error::JournalCorrupted);
            }
            offset += record_length;

            let volume_serial_number = self.volume_serial_number();
            let file_id = record.file_id(volume_serial_number);
            let parent_id = record.parent_file_id(volume_serial_number);
            if !self.tree.contains(&parent_id) && !self.tree.contains(&file_id) {
                continue;
            }
            let info = RecordInfo {
                file_id,
                parent_id,
                name: record.file_name(),
                reason: record.reason(),
                file_type: record.file_type(),
            };

            self.replay(info);
            if let Some(change) = self.pending.pop_front() {
                self.state = DiffIterState::Batch { offset };
                return Ok(Some(change));
            }
        }
        self.state = DiffIterState::NeedFill;
        Ok(None)
    }

    /// The type of the file a record is about.
    ///
    /// The record doesn't have a reparse tag, so we can only tell whether it's a symlink when it's
    /// in the new tree.
    fn file_type(&self, file_id: FileId, from_record: FileType) -> FileType {
        self.new.file_tree.file_type(file_id).unwrap_or(from_record)
    }

    /// Replays one record onto [`DiffIter::tree`] and queues the changes it describes.
    fn replay(&mut self, record: RecordInfo) {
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

        // A file created within the diffed range is reported as a single `Created`, so whatever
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

        if new_reasons & USN_REASON_FILE_DELETE != 0
            && let Some(path) = self.tree.path_of(parent_id, &name)
        {
            let file_type = self
                .tree
                .remove(file_id, parent_id, &name)
                .unwrap_or(file_type);
            self.pending.push_back(Change::delete(path, file_type));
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

fn validate_journal_data(
    volume_handle: &OwnedHandle,
    volume_path: &VolumePath,
    old_usn: i64,
    expected_journal_id: u64,
) -> Result<Option<UnknownReason>> {
    let (journal, _) = query_journal(volume_handle)
        .map_err(|e| Error::windows_io(&PathBuf::from(volume_path), e))?;
    if journal.FirstUsn > old_usn {
        return Ok(Some(UnknownReason::JournalTruncated));
    }
    if journal.UsnJournalID != expected_journal_id {
        return Ok(Some(UnknownReason::JournalIdMismatch));
    }
    Ok(None)
}

pub(crate) fn diff(old: Arc<CheckpointInner>, new: Arc<CheckpointInner>) -> Result<Diff> {
    if new.usn_journal_id != old.usn_journal_id {
        return Ok(Diff::Unknown {
            reason: UnknownReason::JournalIdMismatch,
        });
    }
    if new.next_usn < old.next_usn {
        return Err(Error::CheckpointOutofOrder);
    }
    if new.file_tree.root_id() != old.file_tree.root_id() {
        return Err(Error::RootMismatch);
    }

    let volume_handle = Arc::new(
        open_volume(&new.volume_path, false)
            .map_err(|e| Error::windows_io(&PathBuf::from(&new.volume_path), e))?,
    );
    let next_usn = old.next_usn;
    if let Some(reason) = validate_journal_data(
        &volume_handle,
        &new.volume_path,
        next_usn,
        new.usn_journal_id,
    )? {
        return Ok(Diff::Unknown { reason });
    }

    let mut iter = DiffIter {
        volume_handle,
        // The diff is replayed on top of the tree of the old checkpoint.
        tree: old.file_tree.clone(),
        new,
        buffer: Box::new(Buffer::new()),
        bytes_returned: 0,
        next_usn,
        reported_reasons: HashMap::new(),
        pending_rename: None,
        pending: VecDeque::new(),
        state: DiffIterState::Done,
    };
    match iter.fill_buffer() {
        Ok(true) => {
            iter.state = DiffIterState::Batch {
                offset: USN_JOURNAL_HEADER_SIZE,
            };
        }
        Ok(false) => {
            // No entries, default to empty iterator
        }
        Err(err) => {
            if err.code() == HRESULT::from_win32(ERROR_JOURNAL_ENTRY_DELETED.0) {
                return Ok(Diff::Unknown {
                    reason: UnknownReason::JournalTruncated,
                });
            }
            return Err(Error::windows_io(
                &PathBuf::from(&iter.new.volume_path),
                err,
            ));
        }
    }

    Ok(Diff::Exact(Box::new(ExactDiff(ExactDiffInner::Platform(
        iter,
    )))))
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
    /// [`DiffIter::file_type`].
    fn file_type(&self) -> FileType {
        // SAFETY: see ^1
        let attrs = unsafe { (&raw const (*self.ptr).FileAttributes).read_unaligned() };
        FileType::from_raw(FILE_FLAGS_AND_ATTRIBUTES(attrs), 0)
    }
}

/// Like the tests of the module above, these are ignored because they require admin privileges.
/// Run them manually with `cargo test -- --ignored` in an admin session.
#[cfg(test)]
mod tests {
    use super::*;

    use std::path::Path;

    use crate::{
        Checkpoint,
        test_utils::{
            EXAMPLE_CHANGES, Scenario, TestCheckpoint, example_setup, make_changes, run_scenario,
        },
    };

    impl TestCheckpoint for Checkpoint {
        fn capture(path: impl AsRef<Path>) -> Result<Self> {
            Checkpoint::capture(path)
        }

        fn diff(&self, since: &Self) -> Result<ExactDiff> {
            match Checkpoint::diff(self, since.clone())? {
                Diff::Exact(diff) => Ok(*diff),
                Diff::Unknown { reason } => panic!("the diff should be exact, got {reason:?}"),
            }
        }
    }

    #[test]
    #[ignore = "requires admin privileges"]
    fn checkpoint_example() {
        run_scenario::<Checkpoint>(
            Scenario {
                setup: |dir| {
                    example_setup(dir).unwrap();
                },
                ops: |dir| {
                    make_changes(dir, EXAMPLE_CHANGES.iter()).unwrap();
                },
                // Unlike the stat checkpoint, the journal has every change one by one and in the
                // order they happened.
                expected_changes: EXAMPLE_CHANGES.to_vec(),
            },
            false,
        );
    }
}
