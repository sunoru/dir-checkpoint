use std::{
    mem::MaybeUninit,
    os::windows::io::{AsRawHandle, OwnedHandle},
};

use cap_std::fs::Dir;
use windows::Win32::{
    Foundation::HANDLE,
    Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, FILE_ID_INFO, FILE_INFO_BY_HANDLE_CLASS, FileIdInfo,
        GetFileInformationByHandle, GetFileInformationByHandleEx, GetVolumeInformationByHandleW,
    },
};

use crate::backend::FileId;

pub(crate) trait RawHandleExt {
    fn raw_handle(&self) -> HANDLE;
}

impl RawHandleExt for Dir {
    fn raw_handle(&self) -> HANDLE {
        HANDLE(self.as_raw_handle())
    }
}

impl RawHandleExt for OwnedHandle {
    fn raw_handle(&self) -> HANDLE {
        HANDLE(self.as_raw_handle())
    }
}

/// Reads a handle into a given class
///
/// # Safety
///
/// `T` must correspond to `class`
pub(crate) unsafe fn read_handle_info<T>(
    handle: HANDLE,
    class: FILE_INFO_BY_HANDLE_CLASS,
) -> windows::core::Result<T> {
    let mut info = MaybeUninit::<T>::uninit();
    // SAFETY: the invocation should be valid when `T` is the type of `class`, the handle is alive, and
    // the buffer has the right size.
    unsafe {
        GetFileInformationByHandleEx(
            handle,
            class,
            info.as_mut_ptr().cast(),
            size_of::<T>() as u32,
        )?;
        Ok(info.assume_init())
    }
}

/// Reads the handle info that has 64-bit file ID with `GetFileInformationByHandle`.
pub(crate) fn read_handle_info_id64(
    handle: HANDLE,
) -> windows::core::Result<BY_HANDLE_FILE_INFORMATION> {
    let mut info = MaybeUninit::<BY_HANDLE_FILE_INFORMATION>::uninit();
    // SAFETY: the handle is alive
    unsafe {
        GetFileInformationByHandle(handle, info.as_mut_ptr())?;
        Ok(info.assume_init())
    }
}

impl FileId {
    pub(crate) fn read_handle(handle: HANDLE) -> windows::core::Result<Self> {
        // SAFETY: FileIdInfo gives FILE_ID_INFO
        let info: FILE_ID_INFO = unsafe { read_handle_info(handle, FileIdInfo)? };
        Ok(Self {
            volume_serial_number: info.VolumeSerialNumber,
            file_id: info.FileId,
        })
    }
}

pub(crate) fn is_ntfs(handle: HANDLE) -> bool {
    let mut name = [0u16; 32];
    // SAFETY: the handle is alive.
    let result =
        unsafe { GetVolumeInformationByHandleW(handle, None, None, None, None, Some(&mut name)) };
    const EXPECTED: &str = "NTFS";
    result.is_ok()
        && name
            .into_iter()
            .take_while(|c| *c != 0)
            .eq(EXPECTED.encode_utf16())
}
