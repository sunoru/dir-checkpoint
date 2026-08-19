#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use windows::FileTypeExt;
#[cfg(windows)]
pub(crate) use windows::{
    BUFFER_SIZE, Buffer,
    checkpoint::CheckpointInner,
    diff::{DiffIter, diff},
    scan,
    types::{self, FileId, RawFileType, RawTimestamp},
    watcher::WatcherInner,
};

#[cfg(unix)]
mod unix;
#[cfg(unix)]
pub use unix::FileTypeExt;
#[cfg(unix)]
pub(crate) use unix::{FileId, RawFileType, RawTimestamp};

#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "macos")]
pub(crate) use macos::{CheckpointInner, DiffIter, WatcherInner, diff};

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
pub(crate) use linux::{CheckpointInner, DiffIter, WatcherInner, diff};
