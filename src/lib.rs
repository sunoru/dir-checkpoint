mod backend;
mod checkpoint;
mod diff;
mod error;
mod file_type;
pub mod format;
mod stat;
mod watcher;

pub use backend::FileTypeExt;
pub use checkpoint::Checkpoint;
pub use diff::{Change, ChangeKind, Diff, ExactDiff, UnknownReason};
pub use error::{Error, Result};
pub use file_type::FileType;
pub use format::{CheckpointKind, Encoding};
pub use stat::StatCheckpoint;
pub use watcher::{Stopper, WatchHandle, Watcher, WatcherEvent};

#[cfg(test)]
pub mod test_utils;
