// pub(crate) mod diff;
pub(crate) mod scan;
pub(crate) mod stat;
pub(crate) mod types;
pub use types::FileTypeExt;

use std::fmt::Debug;

pub(crate) const BUFFER_SIZE: usize = 32 * 1024;
#[repr(align(8))]
#[derive(Clone)]
pub(crate) struct Buffer([u8; BUFFER_SIZE]);

impl Debug for Buffer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Buffer").finish()
    }
}

impl Buffer {
    pub(crate) fn new() -> Self {
        Self([0u8; BUFFER_SIZE])
    }

    pub(crate) fn as_ptr(&self) -> *const u8 {
        self.0.as_ptr()
    }
}
