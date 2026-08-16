use std::{
    io::{BufRead, Write},
    path::Path,
    sync::Arc,
    time::Duration,
};

use crate::{
    Change, Checkpoint, Diff, Result, Watch, Watcher,
    diff::{ExactDiff, ExactDiffInner},
    error::{DecodeError, Error},
    format::{
        DecodableV0, Encodable,
        cursor::{Reader, Writer},
    },
    watcher::{Event, Stop},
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

impl Encodable for CheckpointInner {
    fn encode(&self, _writer: &mut Writer<impl Write>) -> std::io::Result<()> {
        todo!()
    }
}

impl DecodableV0 for CheckpointInner {
    fn decode_v0(_reader: &mut Reader<impl BufRead>) -> std::result::Result<Self, DecodeError> {
        todo!()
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

#[derive(Debug)]
pub(crate) struct WatcherInner;

impl Watcher {
    /// Opens a watcher on the directory at `path`.
    pub fn open(_path: impl AsRef<Path>) -> Result<Self> {
        todo!()
    }

    /// Captures a checkpoint of the watched directory.
    pub fn checkpoint(&self) -> Result<Checkpoint> {
        todo!()
    }

    /// The changes between `since` and now.
    pub fn diff(&self, _since: &Checkpoint) -> Result<Diff> {
        todo!()
    }

    /// Streams the changes that happen from now on.
    pub fn watch(&self) -> Result<Watch> {
        todo!()
    }

    /// Streams the changes that happened since `since`, and then the ones that keep happening.
    pub fn watch_since(&self, _since: &Checkpoint) -> Result<Watch> {
        todo!()
    }
}

#[derive(Debug)]
pub(crate) struct WatchIter;

impl Iterator for WatchIter {
    type Item = Result<Event>;

    fn next(&mut self) -> Option<Self::Item> {
        todo!()
    }
}

impl WatchIter {
    pub(crate) fn checkpoint(&self) -> Checkpoint {
        todo!()
    }

    pub(crate) fn resync(&mut self) -> Result<()> {
        todo!()
    }

    pub(crate) fn stop(&self) -> Arc<Stop> {
        todo!()
    }

    pub(crate) fn set_poll_interval(&mut self, _interval: Duration) {
        todo!()
    }
}
