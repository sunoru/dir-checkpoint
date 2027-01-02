use std::ffi::OsString;

use crate::FileType;

// TODO: (#3)
#[derive(Debug, Clone)]
pub(crate) struct Cursor;

/// The stat information of a directory entry, as read by the platform backend.
#[cfg_attr(test, derive(PartialEq))]
#[derive(Debug)]
pub(crate) struct RawEntry {
    pub(crate) file_name: OsString,
    pub(crate) file_id: FileId,
    pub(crate) birth_time: RawTimestamp,
    pub(crate) modification_time: RawTimestamp,
    pub(crate) change_time: RawTimestamp,
    pub(crate) size: u64,
    pub(crate) file_type: FileType,
}

#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub use windows::FileTypeExt;
#[cfg(windows)]
pub(crate) use windows::{
    scan,
    stat::{ScanContext, read_dir_stats, read_root},
    types::{FileId, RawFileType, RawTimestamp},
};

#[cfg(unix)]
mod unix;
#[cfg(unix)]
pub use unix::FileTypeExt;
#[cfg(unix)]
pub(crate) use unix::{
    stat::{ScanContext, read_dir_stats, read_root},
    types::{FileId, RawFileType, RawTimestamp},
};

#[cfg(target_os = "macos")]
mod macos;

#[cfg(target_os = "linux")]
mod linux;
