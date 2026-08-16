use std::{path::Path, sync::Arc};

use crate::{
    Change, Checkpoint, Diff, Result,
    diff::{ExactDiff, ExactDiffInner},
    error::Error,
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

pub(crate) fn diff(_old: Arc<CheckpointInner>, _new: Arc<CheckpointInner>) -> Result<Diff> {
    Ok(Diff::Exact(Box::new(ExactDiff(ExactDiffInner::Platform(
        DiffIter,
    )))))
}
