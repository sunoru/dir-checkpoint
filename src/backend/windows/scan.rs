use core::slice;
use std::{
    ffi::OsString,
    fmt::Debug,
    marker::PhantomData,
    os::{raw::c_void, windows::ffi::OsStringExt},
    path::Path,
};

use cap_std::fs::Dir;
use windows::{
    Win32::{
        Foundation::{
            ERROR_NO_MORE_FILES, STATUS_DELETE_PENDING, STATUS_NOT_SUPPORTED,
            STATUS_OBJECT_NAME_NOT_FOUND, STATUS_SHARING_VIOLATION,
        },
        Storage::FileSystem::{
            FILE_FLAGS_AND_ATTRIBUTES, FILE_ID_BOTH_DIR_INFO, FILE_ID_EXTD_DIR_INFO,
            FileIdBothDirectoryInfo, FileIdBothDirectoryRestartInfo, FileIdExtdDirectoryInfo,
            FileIdExtdDirectoryRestartInfo, GetFileInformationByHandleEx,
        },
    },
    core::HRESULT,
};

use crate::{
    Error, FileType, Result,
    backend::{
        FileId, RawEntry, RawTimestamp, ScanContext,
        windows::{entry::NtEntry, handle::RawHandleExt},
    },
};

const BUFFER_SIZE: usize = 32 * 1024;
#[repr(align(8))]
#[derive(Clone)]
struct Buffer([u8; BUFFER_SIZE]);

impl Debug for Buffer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Buffer").finish()
    }
}

impl Buffer {
    fn new() -> Self {
        Self([0u8; BUFFER_SIZE])
    }

    fn as_ptr(&self) -> *const u8 {
        self.0.as_ptr()
    }
}

pub(crate) fn read_dir_stats<'a>(
    ctx: &'a ScanContext,
    dir: &'a Dir,
    path: &'a Path,
) -> Result<ReadDirStats<'a>> {
    let mut iter = ReadDirStats {
        ctx,
        dir,
        path,
        buffer: Box::new(Buffer::new()),
        state: ReadDirStatsState::Done,
    };
    match iter.fill_buffer(true) {
        Ok(true) => {
            iter.state = ReadDirStatsState::Batch { offset: 0 };
        }
        Ok(false) => {
            // No entries, default to empty iterator
        }
        Err(err) => {
            return Err(err);
        }
    }
    Ok(iter)
}

/// An iterator over the entries in a directory
///
/// WARNING: each `Dir` can only have one `ReadDirStats` at a time.
#[derive(Debug)]
pub(crate) struct ReadDirStats<'a> {
    ctx: &'a ScanContext,
    dir: &'a Dir,
    path: &'a Path,
    buffer: Box<Buffer>,
    state: ReadDirStatsState,
}

#[derive(Debug, Clone, Copy)]
enum ReadDirStatsState {
    NeedFill,
    Batch { offset: usize },
    Done,
}

impl Iterator for ReadDirStats<'_> {
    type Item = Result<RawEntry>;

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            match self.state {
                ReadDirStatsState::NeedFill => match self.fill_buffer(false) {
                    Ok(true) => {
                        // Buffer is filled
                        self.state = ReadDirStatsState::Batch { offset: 0 };
                    }
                    Ok(false) => {
                        // No more entries
                        self.state = ReadDirStatsState::Done;
                        return None;
                    }
                    Err(err) => {
                        self.state = ReadDirStatsState::Done;
                        return Some(Err(err));
                    }
                },
                ReadDirStatsState::Batch { offset } => {
                    self.state = self.next_state(offset);
                    let Some(info) = self.entry_at(offset) else {
                        continue;
                    };
                    if let Some(result) = self.latest_stat(&info) {
                        return Some(result);
                    }
                }
                ReadDirStatsState::Done => {
                    return None;
                }
            }
        }
    }
}

// SAFETY: ^1 (for most of unsafe blocks in `ReadDirStats` and `FileInfo`)
// `buffer[offset]` should be a valid structure.
// We use `read_unaligned`s to ensure the correctness because windows API doesn't
// guarantee the offset always has a 8 byte alignment and compiler optimization
// might introduce an UB.
impl ReadDirStats<'_> {
    fn fill_buffer(&mut self, restart: bool) -> Result<bool> {
        let class = match (self.ctx.has_128bit_file_id, restart) {
            (true, true) => FileIdExtdDirectoryRestartInfo,
            (true, false) => FileIdExtdDirectoryInfo,
            (false, true) => FileIdBothDirectoryRestartInfo,
            (false, false) => FileIdBothDirectoryInfo,
        };
        // SAFETY: the buffer has the right size
        let r = unsafe {
            GetFileInformationByHandleEx(
                self.dir.raw_handle(),
                class,
                self.buffer.0.as_mut_ptr().cast(),
                BUFFER_SIZE as u32,
            )
        };
        match r {
            Ok(()) => Ok(true),
            Err(e) if e.code() == HRESULT::from_win32(ERROR_NO_MORE_FILES.0) => Ok(false),
            Err(e) => Err(Error::windows_io(self.path, e)),
        }
    }

    fn next_state(&self, offset: usize) -> ReadDirStatsState {
        // SAFETY: see ^1.
        let info = unsafe {
            self.buffer
                .as_ptr()
                .add(offset)
                .cast::<FILE_ID_EXTD_DIR_INFO>()
        };
        // SAFETY: see ^1.
        let next_offset = unsafe { (&raw const (*info).NextEntryOffset).read_unaligned() };
        if next_offset == 0 {
            ReadDirStatsState::NeedFill
        } else {
            ReadDirStatsState::Batch {
                offset: offset + next_offset as usize,
            }
        }
    }

    /// Reads an entry from the buffer
    ///
    /// Returns `None` for "." and ".."
    fn entry_at(&self, offset: usize) -> Option<FileInfo<'_>> {
        let info = FileInfo::new(&self.buffer, offset, self.ctx);
        const DOT: u16 = '.' as u16;
        if matches!(info.raw_name(), [DOT] | [DOT, DOT]) {
            return None;
        }
        Some(info)
    }

    fn latest_stat(&self, info: &FileInfo<'_>) -> Option<Result<RawEntry>> {
        let entry = info.to_raw_entry();
        if self.ctx.can_query_by_name {
            match NtEntry::new(self.dir, info.raw_name()).query() {
                Ok(stat) => {
                    return Some(Ok(RawEntry::from_stat_info(
                        entry.file_name,
                        entry.file_id,
                        &stat,
                    )));
                }
                // The file is deleted after being listed.
                Err(STATUS_OBJECT_NAME_NOT_FOUND | STATUS_DELETE_PENDING) => return None,
                // Fallback to the listed information.
                Err(STATUS_SHARING_VIOLATION | STATUS_NOT_SUPPORTED) => {}
                Err(status) => {
                    let path = self.path.join(&entry.file_name);
                    return Some(Err(Error::nt_io(path, status)));
                }
            }
        }
        Some(Ok(entry))
    }
}

/// A wrapper of `FILE_ID_EXTD_DIR_INFO` or `FILE_ID_BOTH_DIR_INFO`
struct FileInfo<'a> {
    info: *const c_void,
    ctx: &'a ScanContext,
    _marker: PhantomData<&'a Buffer>,
}

/// Pointer to a field
macro_rules! field_ptr {
    ($self:ident.$field:ident) => {
        field_ptr!($self.$field | $field)
    };
    ($self:ident.$field:ident | $field_id64:ident) => {
        if $self.ctx.has_128bit_file_id {
            &raw const (*$self.info()).$field
        } else {
            &raw const (*$self.info_id64()).$field_id64
        }
    };
}

impl<'a> FileInfo<'a> {
    fn new(buffer: &'a Buffer, offset: usize, ctx: &'a ScanContext) -> Self {
        // SAFETY: see ^1.
        let info = unsafe { buffer.as_ptr().add(offset).cast::<FILE_ID_EXTD_DIR_INFO>() };
        Self {
            info: info.cast(),
            ctx,
            _marker: PhantomData,
        }
    }

    fn info(&self) -> *const FILE_ID_EXTD_DIR_INFO {
        self.info.cast()
    }

    fn info_id64(&self) -> *const FILE_ID_BOTH_DIR_INFO {
        self.info.cast()
    }

    pub(crate) fn raw_name(&self) -> &[u16] {
        // SAFETY: see ^1. Also, the windows API should return valid bytes for the name.
        unsafe {
            let len = field_ptr!(self.FileNameLength).read_unaligned() as usize;
            let ptr = field_ptr!(self.FileName).cast();
            // Divide by 2 because `len` is in bytes but the os str is wide
            // This `ptr` is guaranteed to be aligned to 2 bytes.
            slice::from_raw_parts(ptr, len / 2)
        }
    }

    pub(crate) fn file_name(&self) -> OsString {
        OsString::from_wide(self.raw_name())
    }

    pub(crate) fn file_id(&self) -> FileId {
        if self.ctx.has_128bit_file_id {
            // SAFETY: see ^1.
            let file_id = unsafe { (&raw const (*self.info()).FileId).read_unaligned() };
            // All files under the root have the same volume serial number because we don't support
            // mount point for now. (#1)
            FileId::new(self.ctx.volume_serial_number(), file_id)
        } else {
            // SAFETY: see ^1.
            let file_id = unsafe { (&raw const (*self.info_id64()).FileId).read_unaligned() };
            FileId::from_id64(self.ctx.volume_serial_number(), file_id as u64)
        }
    }

    pub(crate) fn birth_time(&self) -> RawTimestamp {
        // SAFETY: see ^1.
        unsafe { RawTimestamp(field_ptr!(self.CreationTime).read_unaligned()) }
    }

    pub(crate) fn modification_time(&self) -> RawTimestamp {
        // SAFETY: see ^1.
        unsafe { RawTimestamp(field_ptr!(self.LastWriteTime).read_unaligned()) }
    }

    pub(crate) fn change_time(&self) -> RawTimestamp {
        if self.ctx.has_128bit_file_id {
            // SAFETY: see ^1.
            unsafe { RawTimestamp((&raw const (*self.info()).ChangeTime).read_unaligned()) }
        } else {
            // On FAT32 and exFAT this is not supported. Returns `UNKNOWN` to be consistent.
            RawTimestamp::UNKNOWN
        }
    }

    pub(crate) fn size(&self) -> u64 {
        // SAFETY: see ^1.
        unsafe { field_ptr!(self.EndOfFile).read_unaligned() as u64 }
    }

    pub(crate) fn file_type(&self) -> FileType {
        // SAFETY: see ^1.
        let (attrs, reparse_tag) = unsafe {
            (
                field_ptr!(self.FileAttributes).read_unaligned(),
                // `EaSize` holds the reparse tag.
                field_ptr!(self.ReparsePointTag | EaSize).read_unaligned(),
            )
        };
        FileType::from_raw(FILE_FLAGS_AND_ATTRIBUTES(attrs), reparse_tag)
    }

    pub(crate) fn to_raw_entry(&self) -> RawEntry {
        RawEntry {
            file_name: self.file_name(),
            file_id: self.file_id(),
            birth_time: self.birth_time(),
            modification_time: self.modification_time(),
            change_time: self.change_time(),
            size: self.size(),
            file_type: self.file_type(),
        }
    }
}
