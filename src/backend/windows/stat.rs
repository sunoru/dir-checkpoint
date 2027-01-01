use std::{fmt::Debug, mem::MaybeUninit, path::Path};

use cap_std::fs::Dir;
use windows::{
    Wdk::{
        Foundation::OBJECT_ATTRIBUTES,
        Storage::FileSystem::{
            FILE_STAT_INFORMATION, FileStatInformation, NtQueryInformationByName,
        },
    },
    Win32::{
        Foundation::{
            NTSTATUS, STATUS_NOT_SUPPORTED, STATUS_OBJECT_NAME_NOT_FOUND, STATUS_SHARING_VIOLATION,
            UNICODE_STRING,
        },
        Storage::FileSystem::FILE_FLAGS_AND_ATTRIBUTES,
        System::IO::IO_STATUS_BLOCK,
    },
};

use crate::{
    Error, FileType,
    backend::{
        FileId, RawEntry, RawTimestamp,
        scan::{ScanDir, scan_dir},
        types::DirExt,
    },
    error::Result,
};

#[derive(Debug, Clone)]
pub(crate) struct ScanContext {
    volume_serial_number: u64,
    // If the target directory supports `query_by_name`.
    query_by_name: bool,
}

impl ScanContext {
    pub(crate) fn has_birth_time(&self) -> bool {
        true
    }
}

/// The iterator over the entries in a directory
///
/// WARNING: each `Dir` can only have one `ReadDirStats` at a time.
#[derive(Debug)]
pub(crate) struct ReadDirStats<'a> {
    dir: &'a Dir,
    path: &'a Path,
    ctx: &'a ScanContext,
    scan: ScanDir<'a>,
}

impl Iterator for ReadDirStats<'_> {
    type Item = Result<RawEntry>;

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            let info = match self.scan.next()? {
                Ok(info) => info,
                Err(err) => return Some(Err(err)),
            };
            let mut entry = info.to_raw_entry();
            if self.ctx.query_by_name {
                match query_by_name(self.dir, info.raw_name()) {
                    Ok(stat) => {
                        update_entry(&mut entry, &stat);
                    }
                    // The file is deleted after being listed.
                    Err(STATUS_OBJECT_NAME_NOT_FOUND) => continue,
                    // Fallback to the listed information.
                    Err(STATUS_SHARING_VIOLATION) | Err(STATUS_NOT_SUPPORTED) => {}
                    Err(status) => {
                        let path = self.path.join(&entry.file_name);
                        return Some(Err(Error::windows_io(path, status.into())));
                    }
                }
            }
            return Some(Ok(entry));
        }
    }
}

pub(crate) fn read_dir_stats<'a>(
    ctx: &'a ScanContext,
    dir: &'a Dir,
    path: &'a Path,
) -> Result<ReadDirStats<'a>> {
    Ok(ReadDirStats {
        dir,
        path,
        ctx,
        scan: scan_dir(dir, path, ctx.volume_serial_number)?,
    })
}

pub(crate) fn read_root(dir: &Dir, path: &Path) -> Result<(FileId, ScanContext)> {
    let root_id =
        FileId::read_dir_handle(dir.raw_handle()).map_err(|e| Error::windows_io(path, e))?;
    let query_by_name = !matches!(query_by_name(dir, &[]), Err(STATUS_NOT_SUPPORTED));
    Ok((
        root_id,
        ScanContext {
            volume_serial_number: root_id.volume_serial_number,
            query_by_name,
        },
    ))
}

fn update_entry(entry: &mut RawEntry, stat: &FILE_STAT_INFORMATION) {
    entry.birth_time = RawTimestamp(stat.CreationTime);
    entry.modification_time = RawTimestamp(stat.LastWriteTime);
    entry.change_time = RawTimestamp(stat.ChangeTime);
    entry.size = stat.EndOfFile as u64;
    entry.file_type = FileType::from_raw(
        FILE_FLAGS_AND_ATTRIBUTES(stat.FileAttributes),
        stat.ReparseTag,
    );
}

/// Uses `NtQueryInformationByName` to query the latest information of some file.
///
/// Not `NtQueryInformationFile` since it needs to open the files first (and will be unnecessarily slower).
/// Not `NtQueryDirectoryFile` since it might read an older version of the file.
/// Not `NtQueryFullAttributesFile` since it doesn't return reparse tag and file ID.
/// Not `GetFileInformationByName` since it only supports recent Windows 11 versions.
fn query_by_name(dir: &Dir, name: &[u16]) -> std::result::Result<FILE_STAT_INFORMATION, NTSTATUS> {
    debug_assert!(name.len() <= u16::MAX as usize / 2);
    let length = name.len() as u16 * 2; // in bytes
    let name = UNICODE_STRING {
        Length: length,
        MaximumLength: length,
        Buffer: windows::core::PWSTR(name.as_ptr().cast_mut()),
    };
    let object_attributes = OBJECT_ATTRIBUTES {
        Length: size_of::<OBJECT_ATTRIBUTES>() as u32,
        RootDirectory: dir.raw_handle(),
        ObjectName: &name,
        ..Default::default()
    };
    let mut io_status_block = MaybeUninit::<IO_STATUS_BLOCK>::uninit();
    let mut file_info = MaybeUninit::<FILE_STAT_INFORMATION>::uninit();
    // SAFETY: the invocation should be valid because `name` and `object_attributes` should live through the
    // function call, and the buffer has the right size. After the function call, the `MaybeUninit` struct
    // is filled if it succeeds. The `*mut` under the `UNICODE_STRING` is actually an input const in this
    // function call.
    unsafe {
        let status = NtQueryInformationByName(
            &object_attributes,
            io_status_block.as_mut_ptr(),
            file_info.as_mut_ptr().cast(),
            size_of::<FILE_STAT_INFORMATION>() as u32,
            FileStatInformation,
        );
        if status.is_ok() {
            Ok(file_info.assume_init())
        } else {
            Err(status)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::{ffi::OsString, os::windows::ffi::OsStrExt};

    use windows::Win32::Foundation::STATUS_OBJECT_NAME_NOT_FOUND;

    use crate::test_utils::{TestDir, create_file, modify_file};

    #[test]
    fn query_hard_link() {
        let root = TestDir::new();
        let dir = root.dir();
        create_file(dir, "a").unwrap();
        dir.hard_link("a", dir, "b").unwrap();
        modify_file(dir, "b").unwrap(); // writes "something"
        let name: Vec<_> = OsString::from("a").encode_wide().collect();
        let file_info = query_by_name(dir, &name).expect("query succeeded");
        assert_eq!(file_info.EndOfFile, 9);
    }

    #[test]
    fn query_missing() {
        let root = TestDir::new();
        let dir = root.dir();
        let name: Vec<_> = OsString::from("a").encode_wide().collect();
        let status = query_by_name(dir, &name).expect_err("query failed");
        assert_eq!(status, STATUS_OBJECT_NAME_NOT_FOUND)
    }
}
