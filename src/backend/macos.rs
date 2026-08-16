use std::{path::Path, sync::Arc};

use crate::{Change, Checkpoint, Result};

#[derive(Debug, Clone)]
pub(crate) struct CheckpointInner {
    // TODO:
}

impl Checkpoint {
    /// Captures a checkpoint of the directory at `path`.
    pub fn capture(_path: impl AsRef<Path>) -> Result<Self> {
        todo!()
    }
}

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
        Err(Error::UnsupportedPlatform(
            crate::format::header::Platform::CURRENT,
        ))
    }
}

#[derive(Debug, Clone)]
pub(crate) struct DiffIter;

impl Iterator for DiffIter {
    type Item = Result<Change>;

    fn next(&mut self) -> Option<Self::Item> {
        todo!()
    }
}

pub(crate) fn diff(old: Arc<CheckpointInner>, new: Arc<CheckpointInner>) -> Result<DiffIter> {
    todo!()
}
