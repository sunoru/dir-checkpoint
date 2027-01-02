use std::{
    ffi::OsString,
    fmt::Debug,
    marker::PhantomData,
    mem::MaybeUninit,
    os::windows::{
        ffi::OsStrExt,
        io::{FromRawHandle, OwnedHandle},
    },
    path::Path,
};

use cap_std::fs::Dir;
use windows::{
    Wdk::{
        Foundation::OBJECT_ATTRIBUTES,
        Storage::FileSystem::{
            FILE_OPEN_FOR_BACKUP_INTENT, FILE_OPEN_REPARSE_POINT, FILE_STAT_INFORMATION,
            FILE_SYNCHRONOUS_IO_NONALERT, FileStatInformation, NtOpenFile,
            NtQueryInformationByName,
        },
    },
    Win32::{
        Foundation::{
            HANDLE, NTSTATUS, STATUS_DELETE_PENDING, STATUS_NOT_SUPPORTED,
            STATUS_OBJECT_NAME_NOT_FOUND, STATUS_SHARING_VIOLATION, UNICODE_STRING,
        },
        Storage::FileSystem::{
            FILE_ATTRIBUTE_TAG_INFO, FILE_BASIC_INFO, FILE_FLAGS_AND_ATTRIBUTES,
            FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
            FILE_STANDARD_INFO, FileAttributeTagInfo, FileBasicInfo, FileStandardInfo,
            GetVolumeInformationByHandleW, SYNCHRONIZE,
        },
        System::IO::IO_STATUS_BLOCK,
    },
};

use crate::{
    Error, FileType,
    backend::{
        FileId, RawEntry, RawTimestamp,
        scan::{ScanDir, scan_dir},
        types::{RawHandleExt, read_handle_info},
    },
    error::Result,
};

#[derive(Debug, Clone)]
pub(crate) struct ScanContext {
    volume_serial_number: u64,
    // If the target directory is on a file system that supports `NtQueryInformationByName`.
    can_query_by_name: bool,
    // Only NTFS guarantees that the 64-bit file ID is the whole ID.
    is_ntfs: bool,
}

impl ScanContext {
    pub(crate) fn has_birth_time(&self) -> bool {
        true
    }

    fn stat_by_query(&self, dir: &Dir, path: &Path, file_name: OsString) -> Result<RawEntry> {
        let name: Vec<_> = file_name.encode_wide().collect();
        let stat = NtEntry::new(dir, &name)
            .query()
            .map_err(|status| Error::nt_io(path.join(&file_name), status))?;
        let file_id = FileId::new_ntfs(self.volume_serial_number, stat.FileId);
        Ok(RawEntry {
            file_name,
            file_id,
            birth_time: RawTimestamp(stat.CreationTime),
            modification_time: RawTimestamp(stat.LastWriteTime),
            change_time: RawTimestamp(stat.ChangeTime),
            size: stat.EndOfFile as u64,
            file_type: FileType::from_raw(
                FILE_FLAGS_AND_ATTRIBUTES(stat.FileAttributes),
                stat.ReparseTag,
            ),
        })
    }

    #[cfg_attr(not(test), expect(dead_code))]
    pub(crate) fn stat_entry(
        &self,
        dir: &Dir,
        path: &Path,
        file_name: OsString,
    ) -> Result<RawEntry> {
        if self.can_query_by_name && self.is_ntfs {
            self.stat_by_query(dir, path, file_name)
        } else {
            stat_by_open(dir, path, file_name)
        }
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
            if self.ctx.can_query_by_name {
                match NtEntry::new(self.dir, info.raw_name()).query() {
                    Ok(stat) => {
                        update_entry(&mut entry, &stat);
                    }
                    // The file is deleted after being listed.
                    Err(STATUS_OBJECT_NAME_NOT_FOUND | STATUS_DELETE_PENDING) => continue,
                    // Fallback to the listed information.
                    Err(STATUS_SHARING_VIOLATION | STATUS_NOT_SUPPORTED) => {}
                    Err(status) => {
                        let path = self.path.join(&entry.file_name);
                        return Some(Err(Error::nt_io(path, status)));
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

fn is_ntfs(dir: &Dir) -> bool {
    let mut name = [0u16; 32];
    // SAFETY: the handle is alive.
    let result = unsafe {
        GetVolumeInformationByHandleW(dir.raw_handle(), None, None, None, None, Some(&mut name))
    };
    const EXPECTED: &str = "NTFS";
    result.is_ok()
        && name
            .into_iter()
            .take_while(|c| *c != 0)
            .eq(EXPECTED.encode_utf16())
}

pub(crate) fn read_root(dir: &Dir, path: &Path) -> Result<(FileId, ScanContext)> {
    let root_id = FileId::read_handle(dir.raw_handle()).map_err(|e| Error::windows_io(path, e))?;
    let query_by_name = NtEntry::new(dir, &[]).query().is_ok();
    let is_ntfs = is_ntfs(dir);
    Ok((
        root_id,
        ScanContext {
            volume_serial_number: root_id.volume_serial_number,
            can_query_by_name: query_by_name,
            is_ntfs,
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

/// Refers to an entry by its name under `dir` which may not exist.
struct NtEntry<'a> {
    dir: &'a Dir,
    name: UNICODE_STRING,
    // `name` points to the borrowed slice.
    _marker: PhantomData<&'a [u16]>,
}

impl<'a> NtEntry<'a> {
    fn new(dir: &'a Dir, name: &'a [u16]) -> Self {
        debug_assert!(name.len() <= u16::MAX as usize / 2);
        let length = name.len() as u16 * 2; // in bytes
        let name = UNICODE_STRING {
            Length: length,
            MaximumLength: length,
            Buffer: windows::core::PWSTR(name.as_ptr().cast_mut()),
        };
        Self {
            dir,
            name,
            _marker: PhantomData,
        }
    }

    /// The result points to self, so it must not outlive it.
    fn object_attributes(&self) -> OBJECT_ATTRIBUTES {
        OBJECT_ATTRIBUTES {
            Length: size_of::<OBJECT_ATTRIBUTES>() as u32,
            RootDirectory: self.dir.raw_handle(),
            ObjectName: &self.name,
            ..Default::default()
        }
    }

    /// Uses `NtQueryInformationByName` to query the latest information of some file.
    ///
    /// Not `NtQueryInformationFile` since it needs to open the files first (and will be unnecessarily slower).
    /// Not `NtQueryDirectoryFile` since it might read an older version of the file.
    /// Not `NtQueryFullAttributesFile` since it doesn't return reparse tag and file ID.
    /// Not `GetFileInformationByName` since it only supports recent Windows 11 versions.
    fn query(&self) -> std::result::Result<FILE_STAT_INFORMATION, NTSTATUS> {
        let mut io_status_block = MaybeUninit::<IO_STATUS_BLOCK>::uninit();
        let mut file_info = MaybeUninit::<FILE_STAT_INFORMATION>::uninit();
        // SAFETY: the invocation should be valid because `name` and `object_attributes` should live through the
        // function call, and the buffer has the right size. After the function call, the `MaybeUninit` struct
        // is filled if it succeeds. The `*mut` under the `UNICODE_STRING` is actually an input const in this
        // function call.
        unsafe {
            let status = NtQueryInformationByName(
                &self.object_attributes(),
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

    fn open(&self) -> std::result::Result<OwnedHandle, NTSTATUS> {
        let mut handle = MaybeUninit::<HANDLE>::uninit();
        let mut io_status_block = MaybeUninit::<IO_STATUS_BLOCK>::uninit();

        // SAFETY: similar to above, everything is valid during the call.
        unsafe {
            let status = NtOpenFile(
                handle.as_mut_ptr(),
                (FILE_READ_ATTRIBUTES | SYNCHRONIZE).0,
                &self.object_attributes(),
                io_status_block.as_mut_ptr(),
                (FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE).0,
                (FILE_OPEN_REPARSE_POINT
                    | FILE_OPEN_FOR_BACKUP_INTENT
                    | FILE_SYNCHRONOUS_IO_NONALERT)
                    .0,
            );
            if status.is_ok() {
                Ok(OwnedHandle::from_raw_handle(handle.assume_init().0))
            } else {
                Err(status)
            }
        }
    }
}

fn stat_by_open(dir: &Dir, path: &Path, file_name: OsString) -> Result<RawEntry> {
    let map_err = |e| Error::windows_io(path.join(&file_name), e);
    let name: Vec<_> = file_name.encode_wide().collect();
    let handle = NtEntry::new(dir, &name)
        .open()
        .map_err(|status| Error::nt_io(path.join(&file_name), status))?;
    let file_id = FileId::read_handle(handle.raw_handle()).map_err(map_err)?;
    // SAFETY: All following types and classes are consistent.
    let basic: FILE_BASIC_INFO =
        unsafe { read_handle_info(handle.raw_handle(), FileBasicInfo).map_err(map_err)? };
    // SAFETY: See above.
    let standard: FILE_STANDARD_INFO =
        unsafe { read_handle_info(handle.raw_handle(), FileStandardInfo).map_err(map_err)? };
    // SAFETY: See above.
    let attr_tag: FILE_ATTRIBUTE_TAG_INFO =
        unsafe { read_handle_info(handle.raw_handle(), FileAttributeTagInfo).map_err(map_err)? };
    Ok(RawEntry {
        file_name,
        file_id,
        birth_time: RawTimestamp(basic.CreationTime),
        modification_time: RawTimestamp(basic.LastWriteTime),
        change_time: RawTimestamp(basic.ChangeTime),
        size: standard.EndOfFile as u64,
        file_type: FileType::from_raw(
            FILE_FLAGS_AND_ATTRIBUTES(attr_tag.FileAttributes),
            attr_tag.ReparseTag,
        ),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::{
        ffi::OsString,
        fs::File,
        os::windows::{ffi::OsStrExt, fs::OpenOptionsExt},
    };

    use windows::Win32::{
        Foundation::STATUS_OBJECT_NAME_NOT_FOUND,
        Storage::FileSystem::{DELETE, FILE_FLAG_DELETE_ON_CLOSE, FILE_GENERIC_READ},
    };

    use crate::{
        stat::StatSnapshot,
        test_utils::{TestDir, create_file, modify_file},
    };

    #[test]
    fn query_hard_link() {
        let root = TestDir::new();
        let dir = root.dir();
        create_file(dir, "a").unwrap();
        dir.hard_link("a", dir, "b").unwrap();
        modify_file(dir, "b").unwrap(); // writes "something"
        let name: Vec<_> = OsString::from("a").encode_wide().collect();
        let file_info = NtEntry::new(dir, &name).query().expect("query succeeded");
        assert_eq!(file_info.EndOfFile, 9);
    }

    #[test]
    fn query_missing() {
        let root = TestDir::new();
        let dir = root.dir();
        let name: Vec<_> = OsString::from("a").encode_wide().collect();
        let status = NtEntry::new(dir, &name).query().expect_err("query failed");
        assert_eq!(status, STATUS_OBJECT_NAME_NOT_FOUND)
    }

    #[test]
    fn capture_pending_delete() {
        let root = TestDir::new();
        let (dir, path) = (root.dir(), root.path());
        create_file(dir, "a").unwrap();
        create_file(dir, "b").unwrap();
        let file_path = path.join("a");
        // Keep the file open.
        let _keep = File::options().read(true).open(&file_path).unwrap();
        let file = File::options()
            .access_mode((FILE_GENERIC_READ | DELETE).0)
            .custom_flags(FILE_FLAG_DELETE_ON_CLOSE.0)
            .open(&file_path)
            .unwrap();
        drop(file);

        let name: Vec<_> = OsString::from("a").encode_wide().collect();
        let status = NtEntry::new(dir, &name)
            .query()
            .expect_err("query should fail");
        assert_eq!(status, STATUS_DELETE_PENDING);

        let snapshot = StatSnapshot::capture(path).unwrap();
        assert_eq!(
            snapshot
                .iter_files()
                .map(|(path, _)| path)
                .collect::<Vec<_>>(),
            [Path::new("b")]
        );
    }

    #[test]
    fn stat_by_query_vs_open() {
        let root = TestDir::new();
        let (dir, path) = (root.dir(), root.path());
        create_file(dir, "a").unwrap();
        create_file(dir, "b").unwrap();
        modify_file(dir, "a").unwrap();
        dir.create_dir("c").unwrap();
        dir.symlink_file("a", "d").unwrap();

        let (_, ctx_query) = read_root(dir, path).unwrap();
        assert!(ctx_query.can_query_by_name && ctx_query.is_ntfs);
        let ctx_open = ScanContext {
            can_query_by_name: false,
            ..ctx_query.clone()
        };
        let listed: Vec<_> = read_dir_stats(&ctx_query, dir, path)
            .unwrap()
            .map(Result::unwrap)
            .collect();
        assert_eq!(listed.len(), 4);
        for ctx in [&ctx_query, &ctx_open] {
            for entry in &listed {
                let stat = ctx.stat_entry(dir, path, entry.file_name.clone()).unwrap();
                assert_eq!(&stat, entry);
            }
            let err = ctx.stat_entry(dir, path, "missing".into()).unwrap_err();
            assert!(matches!(
                err,
                Error::Io { source,.. } if source.kind() == std::io::ErrorKind::NotFound
            ))
        }
    }
}
