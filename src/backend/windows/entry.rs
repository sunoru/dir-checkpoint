use std::{
    ffi::OsString,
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
        Foundation::{HANDLE, NTSTATUS, UNICODE_STRING},
        Storage::FileSystem::{
            FILE_ATTRIBUTE_REPARSE_POINT, FILE_ATTRIBUTE_TAG_INFO, FILE_BASIC_INFO,
            FILE_FLAGS_AND_ATTRIBUTES, FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ,
            FILE_SHARE_WRITE, FILE_STANDARD_INFO, FileAttributeTagInfo, FileBasicInfo,
            FileStandardInfo, SYNCHRONIZE,
        },
        System::IO::IO_STATUS_BLOCK,
    },
};

use crate::{
    Error, FileType, Result,
    backend::{
        FileId, RawEntry, RawTimestamp,
        windows::{
            handle::{RawHandleExt, read_handle_info, read_handle_info_id64},
            join_u32,
        },
    },
};

/// Refers to an entry by its name under `dir` which may not exist.
pub(crate) struct NtEntry<'a> {
    dir: &'a Dir,
    name: UNICODE_STRING,
    // `name` points to the borrowed slice.
    _marker: PhantomData<&'a [u16]>,
}

impl<'a> NtEntry<'a> {
    pub(crate) fn new(dir: &'a Dir, name: &'a [u16]) -> Self {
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
    pub(crate) fn query(&self) -> std::result::Result<FILE_STAT_INFORMATION, NTSTATUS> {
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

    pub(crate) fn open(&self) -> std::result::Result<OwnedHandle, NTSTATUS> {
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

impl RawEntry {
    pub(crate) fn from_stat_info(
        file_name: OsString,
        file_id: FileId,
        stat: &FILE_STAT_INFORMATION,
    ) -> Self {
        Self {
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
        }
    }
}

pub(crate) fn stat_by_query(
    dir: &Dir,
    path: &Path,
    file_name: OsString,
    volume_serial_number: u64,
) -> Result<RawEntry> {
    let name: Vec<_> = file_name.encode_wide().collect();
    let stat = NtEntry::new(dir, &name)
        .query()
        .map_err(|status| Error::nt_io(path.join(&file_name), status))?;
    let file_id = FileId::from_id64(volume_serial_number, stat.FileId as u64);
    Ok(RawEntry::from_stat_info(file_name, file_id, &stat))
}

pub(crate) fn stat_by_open(dir: &Dir, path: &Path, file_name: OsString) -> Result<RawEntry> {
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

pub(crate) fn stat_by_open_id64(
    dir: &Dir,
    path: &Path,
    file_name: OsString,
    volume_serial_number: u64,
) -> Result<RawEntry> {
    let map_err = |e| Error::windows_io(path.join(&file_name), e);
    let name: Vec<_> = file_name.encode_wide().collect();
    let handle = NtEntry::new(dir, &name)
        .open()
        .map_err(|status| Error::nt_io(path.join(&file_name), status))?;
    let info = read_handle_info_id64(handle.raw_handle()).map_err(map_err)?;
    // `dwVolumeSerialNumber` should be only the lower 32 bits.
    debug_assert_eq!(volume_serial_number as u32, info.dwVolumeSerialNumber);
    let file_id = FileId::from_id64(
        volume_serial_number,
        join_u32(info.nFileIndexHigh, info.nFileIndexLow),
    );
    let file_type = if (info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT.0) != 0 {
        // SAFETY: the handle just opened is valid.
        let tag_info = unsafe {
            read_handle_info::<FILE_ATTRIBUTE_TAG_INFO>(handle.raw_handle(), FileAttributeTagInfo)
                .map_err(map_err)?
        };
        tag_info.into()
    } else {
        FileType::from_raw(FILE_FLAGS_AND_ATTRIBUTES(info.dwFileAttributes), 0)
    };
    Ok(RawEntry {
        file_name,
        file_id,
        birth_time: info.ftCreationTime.into(),
        modification_time: info.ftLastWriteTime.into(),
        change_time: RawTimestamp::UNKNOWN,
        size: join_u32(info.nFileSizeHigh, info.nFileSizeLow),
        file_type,
    })
}

#[cfg(test)]
mod tests {
    use windows::Win32::Foundation::STATUS_OBJECT_NAME_NOT_FOUND;

    use super::*;

    use crate::test_utils::{TestDir, create_file, modify_file};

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
}
