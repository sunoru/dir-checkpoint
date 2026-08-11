use std::path::Path;

use crate::Result;

#[derive(Debug, Clone)]
pub(crate) struct CheckpointInner {
    // TODO:
}

impl CheckpointInner {
    pub(crate) fn capture(path: impl AsRef<Path>) -> Result<Self> {
        todo!()
    }
}
