use crate::{
    Diff, backend,
    error::{DecodeError, Result},
};

#[derive(Debug, Clone)]
pub struct Checkpoint {
    pub(crate) inner: backend::CheckpointInner,
}

impl Checkpoint {
    // `capture` is implemented in the backend modules.

    pub fn diff(&self, since: &Self) -> Result<Diff> {
        self.inner.diff(&since.inner)
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        todo!()
    }

    pub fn from_bytes(_bytes: &[u8]) -> std::result::Result<Self, DecodeError> {
        todo!()
    }
}

// TODO: tests
