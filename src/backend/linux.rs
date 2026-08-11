use std::path::Path;

use crate::{
    Checkpoint,
    error::{Error, Result},
};

#[derive(Debug, Clone)]
pub(crate) struct CheckpointInner {
    // TODO
}

impl Checkpoint {
    /// Captures a checkpoint of the directory at `path`.
    ///
    /// WARNING: Offline checkpointing is not supported on Linux.
    /// Use [`Watcher::checkpoint`] instead.
    pub fn capture(path: impl AsRef<Path>) -> Result<Self> {
        let _ = path;
        Err(Error::PlatformNotSupported(
            crate::format::header::Platform::CURRENT,
        ))
    }
}

impl CheckpointInner {
    pub(crate) fn diff(&self, _other: &Self) -> Result<crate::diff::Diff> {
        todo!()
    }
}
