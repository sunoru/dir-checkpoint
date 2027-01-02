use std::{ffi::OsString, fmt::Debug, path::Path};

use cap_std::fs::Dir;
use windows::Win32::Foundation::{ERROR_INVALID_PARAMETER, HANDLE};

use crate::{
    Error,
    backend::{
        FileId, RawEntry,
        windows::{
            entry::{NtEntry, stat_by_open, stat_by_open_id64, stat_by_query},
            handle::{RawHandleExt, is_ntfs, read_handle_info_id64},
            join_u32,
        },
    },
    error::Result,
};

#[derive(Debug, Clone)]
pub(crate) struct ScanContext {
    pub(crate) root_id: FileId,
    // If the target directory is on a file system that supports `NtQueryInformationByName`.
    pub(crate) can_query_by_name: bool,
    // Only NTFS guarantees that the 64-bit file ID is the whole ID.
    pub(crate) is_ntfs: bool,
    // if `FileId`s are 128 bit.
    pub(crate) has_128bit_file_id: bool,
}

impl ScanContext {
    pub(crate) fn has_birth_time(&self) -> bool {
        true
    }

    pub(crate) fn volume_serial_number(&self) -> u64 {
        self.root_id.volume_serial_number
    }

    #[cfg_attr(not(test), expect(dead_code))]
    pub(crate) fn stat_entry(
        &self,
        dir: &Dir,
        path: &Path,
        file_name: OsString,
    ) -> Result<RawEntry> {
        if self.can_query_by_name && self.is_ntfs {
            stat_by_query(dir, path, file_name, self.volume_serial_number())
        } else if self.has_128bit_file_id {
            stat_by_open(dir, path, file_name)
        } else {
            stat_by_open_id64(dir, path, file_name, self.volume_serial_number())
        }
    }
}

/// Returns `FileId` and if it has 128-bit ID.
fn read_root_id(handle: HANDLE) -> windows::core::Result<(FileId, bool)> {
    match FileId::read_handle(handle) {
        Ok(id) => Ok((id, true)),
        Err(e) if e.code() == ERROR_INVALID_PARAMETER.to_hresult() => {
            let info = read_handle_info_id64(handle)?;
            let file_id = FileId::from_id64(
                info.dwVolumeSerialNumber as u64,
                join_u32(info.nFileIndexHigh, info.nFileIndexLow),
            );
            Ok((file_id, false))
        }
        Err(e) => Err(e),
    }
}

pub(crate) fn read_root(dir: &Dir, path: &Path) -> Result<ScanContext> {
    let (root_id, has_128bit_file_id) =
        read_root_id(dir.raw_handle()).map_err(|e| Error::windows_io(path, e))?;
    let can_query_by_name = has_128bit_file_id && NtEntry::new(dir, &[]).query().is_ok();
    let is_ntfs = is_ntfs(dir.raw_handle());
    Ok(ScanContext {
        root_id,
        can_query_by_name,
        is_ntfs,
        has_128bit_file_id,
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
        Foundation::STATUS_DELETE_PENDING,
        Storage::FileSystem::{DELETE, FILE_FLAG_DELETE_ON_CLOSE, FILE_GENERIC_READ},
    };

    use crate::{
        backend::{RawTimestamp, read_dir_stats},
        stat::StatSnapshot,
        test_utils::{TestDir, create_file, modify_file},
    };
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

        let ctx_query = read_root(dir, path).unwrap();
        assert!(ctx_query.can_query_by_name && ctx_query.is_ntfs);
        assert!(ctx_query.has_128bit_file_id);
        let ctx_open = ScanContext {
            can_query_by_name: false,
            ..ctx_query.clone()
        };
        let ctx_id64 = ScanContext {
            has_128bit_file_id: false,
            can_query_by_name: false,
            ..ctx_query.clone()
        };

        let mut listed: Vec<_> = read_dir_stats(&ctx_query, dir, path)
            .unwrap()
            .map(Result::unwrap)
            .collect();
        assert_eq!(listed.len(), 4);
        let check = |ctx: &ScanContext, expected: &[RawEntry]| {
            for entry in expected {
                let stat = ctx.stat_entry(dir, path, entry.file_name.clone()).unwrap();
                assert_eq!(&stat, entry);
            }
            let err = ctx.stat_entry(dir, path, "missing".into()).unwrap_err();
            assert!(matches!(
                err,
                Error::Io { source,.. } if source.kind() == std::io::ErrorKind::NotFound
            ))
        };
        check(&ctx_query, &listed);
        check(&ctx_open, &listed);
        for each in &mut listed {
            each.change_time = RawTimestamp::UNKNOWN;
        }
        check(&ctx_id64, &listed);
    }

    #[test]
    fn list_with_id64() {
        let root = TestDir::new();
        let (dir, path) = (root.dir(), root.path());
        create_file(dir, "a").unwrap();
        dir.create_dir("b").unwrap();

        let ctx = read_root(dir, path).unwrap();
        let ctx = ScanContext {
            has_128bit_file_id: false,
            can_query_by_name: false,
            ..ctx
        };
        let listed: Vec<_> = read_dir_stats(&ctx, dir, path)
            .unwrap()
            .take(3) // in case it never ends
            .map(|entry| entry.unwrap().file_name)
            .collect();
        assert_eq!(listed, ["a", "b"]);
    }
}
