#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use windows::FileTypeExt;
#[cfg(windows)]
pub(crate) use windows::{CheckpointInner, FileId, RawFileType, RawTimestamp};

#[cfg(unix)]
mod unix;
#[cfg(unix)]
pub use unix::FileTypeExt;
#[cfg(unix)]
pub(crate) use unix::{FileId, RawFileType, RawTimestamp};

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
pub(crate) use macos::CheckpointInner;

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
pub(crate) use linux::CheckpointInner;

#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
mod unsupported;
#[cfg(not(any(windows, target_os = "macos", target_os = "linux")))]
pub use unsupported::*;
