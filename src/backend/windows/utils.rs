use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};

use cap_std::fs::Dir;
use windows::Win32::Foundation::HANDLE;

pub(crate) const BUFFER_SIZE: usize = 32 * 1024;

#[repr(align(8))]
#[derive(Clone)]
pub(crate) struct Buffer([u8; BUFFER_SIZE]);

impl std::fmt::Debug for Buffer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Buffer").finish()
    }
}

impl Buffer {
    pub(crate) const fn new() -> Self {
        Self([0u8; BUFFER_SIZE])
    }

    pub(crate) fn as_ptr(&self) -> *const u8 {
        self.0.as_ptr()
    }

    pub(crate) fn as_mut_ptr(&mut self) -> *mut u8 {
        self.0.as_mut_ptr()
    }

    pub(crate) fn as_slice(&self) -> &[u8] {
        &self.0
    }
}

pub(crate) trait OwnedHandleExt {
    fn raw(&self) -> HANDLE;
    fn from_handle(handle: HANDLE) -> Self;
}

impl OwnedHandleExt for OwnedHandle {
    fn raw(&self) -> HANDLE {
        HANDLE(self.as_raw_handle())
    }

    fn from_handle(handle: HANDLE) -> Self {
        // SAFETY: the caller should pass in a valid handle
        unsafe { OwnedHandle::from_raw_handle(handle.0) }
    }
}

pub(crate) trait DirExt {
    fn raw_handle(&self) -> HANDLE;
}

impl DirExt for Dir {
    fn raw_handle(&self) -> HANDLE {
        HANDLE(self.as_raw_handle())
    }
}
