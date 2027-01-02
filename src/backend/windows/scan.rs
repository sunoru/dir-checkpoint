use core::slice;
use std::{
    ffi::OsString,
    fmt::Debug,
    os::{raw::c_void, windows::ffi::OsStringExt},
    path::Path,
};

use cap_std::fs::Dir;
use windows::{
    Win32::{
        Foundation::ERROR_NO_MORE_FILES,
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
    backend::{FileId, RawEntry, RawTimestamp, windows::handle::RawHandleExt},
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

pub(crate) fn scan_dir<'a>(
    dir: &'a Dir,
    path: &'a Path,
    volume_serial_number: u64,
    has_128bit_file_id: bool,
) -> Result<ScanDir<'a>> {
    let mut iter = ScanDir {
        dir,
        path,
        volume_serial_number,
        has_128bit_file_id,
        buffer: Box::new(Buffer::new()),
        state: ScanDirState::Done,
    };
    match iter.fill_buffer(true) {
        Ok(true) => {
            iter.state = ScanDirState::Batch { offset: 0 };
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
/// It returns one `FileInfo` for each entry and the caller needs to retrieve necessary
/// information from it.
///
/// WARNING: the state of `HANDLE` will be modified so there can only be one `ScanDir` at a time
/// for each handle.
#[derive(Debug)]
pub(crate) struct ScanDir<'a> {
    dir: &'a Dir,
    path: &'a Path,
    volume_serial_number: u64,
    has_128bit_file_id: bool,
    buffer: Box<Buffer>,
    state: ScanDirState,
}

#[derive(Debug, Clone, Copy)]
enum ScanDirState {
    NeedFill,
    Batch { offset: usize },
    Done,
}

impl Iterator for ScanDir<'_> {
    type Item = Result<FileInfo>;

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            match self.state {
                ScanDirState::NeedFill => match self.fill_buffer(false) {
                    Ok(true) => {
                        // Buffer is filled
                        self.state = ScanDirState::Batch { offset: 0 };
                    }
                    Ok(false) => {
                        // No more entries
                        self.state = ScanDirState::Done;
                        return None;
                    }
                    Err(err) => {
                        self.state = ScanDirState::Done;
                        return Some(Err(err));
                    }
                },
                ScanDirState::Batch { offset } => {
                    if let Some(entry) = self.next_entry(offset) {
                        return Some(Ok(entry));
                    }
                }
                ScanDirState::Done => {
                    return None;
                }
            }
        }
    }
}

// SAFETY: ^1 (for most of unsafe blocks in ScanDir and FileInfo)
// `buffer[offset]` should be a valid structure.
// We use `read_unaligned`s to ensure the correctness because windows API doesn't
// guarantee the offset always has a 8 byte alignment and compiler optimization
// might introduce an UB.
impl ScanDir<'_> {
    fn fill_buffer(&mut self, restart: bool) -> Result<bool> {
        let class = match (self.has_128bit_file_id, restart) {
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

    /// Reads an entry from the buffer
    ///
    /// Returns `None` for "." and ".."
    fn next_entry(&mut self, offset: usize) -> Option<FileInfo> {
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
            self.state = ScanDirState::NeedFill;
        } else {
            self.state = ScanDirState::Batch {
                offset: offset + next_offset as usize,
            };
        }
        let info = FileInfo {
            info: info.cast(),
            volume_serial_number: self.volume_serial_number,
            has_128bit_file_id: self.has_128bit_file_id,
        };
        const DOT: u16 = '.' as u16;
        if matches!(info.raw_name(), [DOT] | [DOT, DOT]) {
            return None;
        }
        Some(info)
    }
}

/// A wrapper of `FILE_ID_EXTD_DIR_INFO` or `FILE_ID_BOTH_DIR_INFO`
///
/// WARNING: it shouldn't be stored since it references the buffer which can be refilled.
pub(crate) struct FileInfo {
    info: *const c_void,
    volume_serial_number: u64,
    has_128bit_file_id: bool,
}

impl FileInfo {
    fn info(&self) -> *const FILE_ID_EXTD_DIR_INFO {
        self.info.cast()
    }

    fn info_id64(&self) -> *const FILE_ID_BOTH_DIR_INFO {
        self.info.cast()
    }

    pub(crate) fn raw_name(&self) -> &[u16] {
        if self.has_128bit_file_id {
            // SAFETY: see ^1. Also, the windows API should return valid bytes for the name.
            unsafe {
                let len = (&raw const (*self.info()).FileNameLength).read_unaligned() as usize;
                let ptr = (&raw const (*self.info()).FileName).cast::<u16>();
                // Divide by 2 because `len` is in bytes but the os str is wide
                // This `ptr` is guaranteed to be aligned to 2 bytes.
                slice::from_raw_parts(ptr, len / 2)
            }
        } else {
            // SAFETY: same as above.
            unsafe {
                let len = (&raw const (*self.info_id64()).FileNameLength).read_unaligned() as usize;
                let ptr = (&raw const (*self.info_id64()).FileName).cast::<u16>();
                slice::from_raw_parts(ptr, len / 2)
            }
        }
    }

    pub(crate) fn file_name(&self) -> OsString {
        OsString::from_wide(self.raw_name())
    }

    pub(crate) fn file_id(&self) -> FileId {
        if self.has_128bit_file_id {
            // SAFETY: see ^1.
            let file_id = unsafe { (&raw const (*self.info()).FileId).read_unaligned() };
            // All files under the root have the same volume serial number because we don't support
            // mount point for now. (#1)
            FileId::new(self.volume_serial_number, file_id)
        } else {
            // SAFETY: see ^1.
            let file_id = unsafe { (&raw const (*self.info_id64()).FileId).read_unaligned() };
            FileId::from_id64(self.volume_serial_number, file_id as u64)
        }
    }

    pub(crate) fn birth_time(&self) -> RawTimestamp {
        if self.has_128bit_file_id {
            // SAFETY: see ^1.
            unsafe { RawTimestamp((&raw const (*self.info()).CreationTime).read_unaligned()) }
        } else {
            // SAFETY: see ^1.
            unsafe { RawTimestamp((&raw const (*self.info_id64()).CreationTime).read_unaligned()) }
        }
    }

    pub(crate) fn modification_time(&self) -> RawTimestamp {
        if self.has_128bit_file_id {
            // SAFETY: see ^1.
            unsafe { RawTimestamp((&raw const (*self.info()).LastWriteTime).read_unaligned()) }
        } else {
            // SAFETY: see ^1.
            unsafe { RawTimestamp((&raw const (*self.info_id64()).LastWriteTime).read_unaligned()) }
        }
    }

    pub(crate) fn change_time(&self) -> RawTimestamp {
        if self.has_128bit_file_id {
            // SAFETY: see ^1.
            unsafe { RawTimestamp((&raw const (*self.info()).ChangeTime).read_unaligned()) }
        } else {
            // On FAT32 and exFAT this is not supported. Returns `UNKNOWN` to be consistent.
            RawTimestamp::UNKNOWN
        }
    }

    pub(crate) fn size(&self) -> u64 {
        if self.has_128bit_file_id {
            // SAFETY: see ^1.
            unsafe { (&raw const (*self.info()).EndOfFile).read_unaligned() as u64 }
        } else {
            // SAFETY: see ^1.
            unsafe { (&raw const (*self.info_id64()).EndOfFile).read_unaligned() as u64 }
        }
    }

    pub(crate) fn file_type(&self) -> FileType {
        let (attrs, reparse_tag) = if self.has_128bit_file_id {
            // SAFETY: see ^1.
            unsafe {
                (
                    (&raw const (*self.info()).FileAttributes).read_unaligned(),
                    (&raw const (*self.info()).ReparsePointTag).read_unaligned(),
                )
            }
        } else {
            // SAFETY: see ^1.
            unsafe {
                (
                    (&raw const (*self.info_id64()).FileAttributes).read_unaligned(),
                    (&raw const (*self.info_id64()).EaSize).read_unaligned(),
                )
            }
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
