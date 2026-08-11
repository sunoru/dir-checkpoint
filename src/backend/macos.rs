use std::path::Path;

use crate::{Checkpoint, Result};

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

impl CheckpointInner {
    pub(crate) fn diff(&self, _other: &Self) -> Result<crate::diff::Diff> {
        todo!()
    }
}
