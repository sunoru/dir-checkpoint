use std::path::Path;

use crate::error::{Error, Result};

#[derive(Debug, Clone)]
pub(crate) struct CheckpointInner {
    // TODO
}

impl CheckpointInner {
    pub(crate) fn capture(_path: impl AsRef<Path>) -> Result<Self> {
        Err(Error::PlatformNotSupported(
            crate::format::header::Platform::CURRENT,
        ))
    }
}
