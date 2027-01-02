//! A library to capture states of a directory and calculate the changes between them.

mod backend;
mod checkpoint;
mod diff;
mod error;
mod file_type;
mod format;
mod stat;
mod watcher;

pub use backend::FileTypeExt;
pub use checkpoint::Checkpoint;
pub use diff::{Change, ChangeKind, Diff};
pub use error::{DecodeError, Error, Result};
pub use file_type::FileType;
pub use format::{Encoding, EncodingKind, Platform};
// pub use watcher::Watcher;

#[cfg(test)]
mod test_utils;
