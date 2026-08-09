use std::path::Path;

use crate::{
    Diff,
    error::{DecodeError, Result},
};

#[derive(Debug, Clone)]
pub struct Checkpoint {}

impl Checkpoint {
    pub fn capture(_path: impl AsRef<Path>) -> Result<Self> {
        todo!()
    }

    pub fn diff(&self, _since: &Self) -> Result<Diff> {
        todo!()
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        todo!()
    }

    pub fn from_bytes(_bytes: &[u8]) -> std::result::Result<Self, DecodeError> {
        todo!()
    }
}

// TODO: tests
