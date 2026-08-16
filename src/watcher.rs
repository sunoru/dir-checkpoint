use std::{
    path::{Path, PathBuf},
    sync::mpsc::Sender,
};

use crate::{Change, Checkpoint, diff::Diff, error::Result};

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

    pub fn checkpoint(&self) -> Result<Checkpoint> {
        Checkpoint::capture(&self.path)
    }

    pub fn diff(&self, _since: &Checkpoint) -> Result<Diff> {
        todo!()
    }

    pub fn watch(&self, tx: Sender<Change>) -> Result<()> {
        todo!()
    }
}
