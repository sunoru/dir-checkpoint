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
pub use diff::{Change, ChangeKind, Diff};
pub use error::{Error, Result};
pub use file_type::FileType;
pub use format::Encoding;
pub use watcher::Watcher;

#[cfg(test)]
mod test_utils;
