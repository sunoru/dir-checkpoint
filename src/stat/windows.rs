use core::slice;
use std::{
    ffi::OsString,
    fmt::Debug,
    os::windows::{ffi::OsStringExt, io::AsRawHandle},
    path::Path,
};

use cap_std::fs::Dir;
use windows::{
    Win32::{
        Foundation::{ERROR_NO_MORE_FILES, HANDLE},
        Storage::FileSystem::{
            FILE_FLAGS_AND_ATTRIBUTES, FILE_ID_EXTD_DIR_INFO, FileIdExtdDirectoryInfo,
            FileIdExtdDirectoryRestartInfo, GetFileInformationByHandleEx,
        },
    },
    core::HRESULT,
};

use crate::{
    Error, FileType,
    backend::{FileId, RawTimestamp},
    error::Result,
    stat::RawEntry,
};

#[derive(Debug, Clone)]
pub(crate) struct ScanContext {
    volume_serial_number: u64,
}

impl ScanContext {
    pub(crate) fn has_birth_time(&self) -> bool {
        true
    }
}

#[derive(Debug, Clone, Copy)]
pub(crate) enum ReadDirStatsState {
    NeedFill { restart: bool },
    Batch { offset: usize },
    Done,
}

const READ_BUFFER_SIZE: usize = 32 * 1024;
#[repr(align(8))]
struct Buffer([u8; READ_BUFFER_SIZE]);

impl Debug for Buffer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Buffer").finish()
    }
}

/// The iterator over the entries in a directory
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

impl Iterator for ReadDirStats<'_> {
    type Item = Result<RawEntry>;

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            match self.state {
                ReadDirStatsState::NeedFill { restart } => match self.fill_buffer(restart) {
                    Ok(true) => {
                        self.state = ReadDirStatsState::Batch { offset: 0 };
                    }
                    Ok(false) => {
                        self.state = ReadDirStatsState::Done;
                        return None;
                    }
                    Err(err) => {
                        self.state = ReadDirStatsState::Done;
                        return Some(Err(err));
                    }
                },
                ReadDirStatsState::Batch { offset } => {
                    if let Some(entry) = self.next_entry(offset) {
                        return Some(Ok(entry));
                    }
                }
                ReadDirStatsState::Done => {
                    return None;
                }
            }
        }
    }
}

impl ReadDirStats<'_> {
    fn fill_buffer(&mut self, restart: bool) -> Result<bool> {
        let handle = HANDLE(self.dir.as_raw_handle());
        let class = if restart {
            FileIdExtdDirectoryRestartInfo
        } else {
            FileIdExtdDirectoryInfo
        };
        // SAFETY: the buffer has the right size
        let r = unsafe {
            GetFileInformationByHandleEx(
                handle,
                class,
                self.buffer.0.as_mut_ptr().cast(),
                READ_BUFFER_SIZE as u32,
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
    fn next_entry(&mut self, offset: usize) -> Option<RawEntry> {
        // SAFETY: (for all unsafe blocks in this function)
        // `buffer[offset]` should be a valid structure.
        // We use `read_unaligned`s to ensure the correctness because windows API doesn't
        // guarantee the offset always has a 8 byte alignment and compiler optimization
        // might introduce an UB.
        let info = unsafe {
            self.buffer
                .0
                .as_ptr()
                .add(offset)
                .cast::<FILE_ID_EXTD_DIR_INFO>()
        };
        // SAFETY: see the comment above
        let next_offset = unsafe { (&raw const (*info).NextEntryOffset).read_unaligned() };
        if next_offset == 0 {
            self.state = ReadDirStatsState::NeedFill { restart: false }
        } else {
            self.state = ReadDirStatsState::Batch {
                offset: offset + next_offset as usize,
            };
        }

        // SAFETY: the windows API should return valid bytes for the name
        let name = unsafe {
            let len = (&raw const (*info).FileNameLength).read_unaligned() as usize;
            let ptr = (&raw const (*info).FileName).cast::<u16>();
            // Divide by 2 because `len` is in bytes but the os str is wide
            // This `ptr` is guaranteed to be aligned to 2 bytes.
            slice::from_raw_parts(ptr, len / 2)
        };
        const DOT: u16 = '.' as u16;
        if matches!(name, [DOT] | [DOT, DOT]) {
            return None;
        }
        let file_name = OsString::from_wide(name);

        // SAFETY: see the comment at the top of this function
        unsafe {
            // All files under the root have the same volume serial number because we don't support mount point
            // for now.
            let file_id = FileId {
                volume_serial_number: self.ctx.volume_serial_number,
                file_id: (&raw const (*info).FileId).read_unaligned(),
            };
            let modification_time =
                RawTimestamp((&raw const (*info).LastWriteTime).read_unaligned());
            let birth_time = RawTimestamp((&raw const (*info).CreationTime).read_unaligned());
            let size = (&raw const (*info).EndOfFile).read_unaligned() as u64;
            let file_type = {
                let attrs =
                    FILE_FLAGS_AND_ATTRIBUTES((&raw const (*info).FileAttributes).read_unaligned());
                let reparse_tag = (&raw const (*info).ReparsePointTag).read_unaligned();
                FileType::from_raw(attrs, reparse_tag)
            };
            Some(RawEntry {
                file_name,
                file_id,
                modification_time,
                birth_time,
                size,
                file_type,
            })
        }
    }
}

pub(super) fn read_dir_stats<'a>(
    ctx: &'a ScanContext,
    dir: &'a Dir,
    path: &'a Path,
) -> Result<ReadDirStats<'a>> {
    Ok(ReadDirStats {
        ctx,
        dir,
        path,
        buffer: Box::new(Buffer([0; READ_BUFFER_SIZE])),
        state: ReadDirStatsState::NeedFill { restart: true },
    })
}

pub(super) fn read_root(dir: &Dir, path: &Path) -> Result<(FileId, ScanContext)> {
    let root_id =
        FileId::read_dir_handle(HANDLE(dir.as_raw_handle())).map_err(|e| Error::windows_io(path, e))?;
    Ok((
        root_id,
        ScanContext {
            volume_serial_number: root_id.volume_serial_number,
        },
    ))
}
