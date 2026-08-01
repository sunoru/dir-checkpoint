use std::path::Path;

use crate::{Checkpoint, diff::Diff, error::Result};

#[derive(Debug)]
struct Inner {}

impl Inner {
    fn open(_path: impl AsRef<Path>) -> Result<Self> {
        todo!()
    }

    fn checkpoint(&self) -> Checkpoint {
        todo!()
    }

    fn diff(&self, _checkpoint: &Checkpoint) -> Result<Diff> {
        todo!()
    }
}

#[derive(Debug)]
pub struct Watcher {
    inner: Inner,
}

#[derive(Debug)]
pub struct LiveWatcher {
    inner: Inner,
}

impl Watcher {
    pub fn open(path: impl AsRef<Path>) -> Result<Watcher> {
        Ok(Watcher {
            inner: Inner::open(path)?,
        })
    }

    pub fn checkpoint(&self) -> Checkpoint {
        self.inner.checkpoint()
    }

    pub fn diff(&self, checkpoint: &Checkpoint) -> Result<Diff> {
        self.inner.diff(checkpoint)
    }
}

impl LiveWatcher {
    pub fn open(path: impl AsRef<Path>) -> Result<LiveWatcher> {
        Ok(LiveWatcher {
            inner: Inner::open(path)?,
        })
    }

    pub fn checkpoint(&self) -> Checkpoint {
        self.inner.checkpoint()
    }

    pub fn diff(&self, checkpoint: &Checkpoint) -> Result<Diff> {
        self.inner.diff(checkpoint)
    }
}
