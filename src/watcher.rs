#![allow(dead_code, unreachable_pub)] // TODO: remove
use std::path::{Path, PathBuf};

use crate::{Checkpoint, diff::Diff, error::Result};

#[derive(Debug)]
pub struct Watcher {
    pub path: PathBuf,
}

impl Watcher {
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        Ok(Self {
            path: path.as_ref().to_path_buf(),
        })
    }

    pub fn checkpoint(&self) -> Checkpoint {
        todo!()
    }

    pub fn diff(&self, _checkpoint: &Checkpoint) -> Result<Diff> {
        todo!()
    }
}
