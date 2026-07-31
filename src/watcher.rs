use std::path::Path;

use crate::{
    Checkpoint, StatCheckpoint,
    diff::{Diff, StatDiff},
    error::Result,
};

#[derive(Debug)]
struct Inner {}

impl Inner {
    fn open(_path: impl AsRef<Path>) -> Result<Self> {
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

    pub fn diff(&self, checkpoint: &Checkpoint) -> Result<Diff> {
        self.inner.diff(checkpoint)
    }

    pub fn stat_diff(&self, _checkpoint: &StatCheckpoint) -> Result<StatDiff> {
        todo!()
    }
}

impl LiveWatcher {
    pub fn open(path: impl AsRef<Path>) -> Result<LiveWatcher> {
        Ok(LiveWatcher {
            inner: Inner::open(path)?,
        })
    }

    pub fn diff(&self, checkpoint: &Checkpoint) -> Result<Diff> {
        self.inner.diff(checkpoint)
    }
}
