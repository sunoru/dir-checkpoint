use std::{
    io::{BufRead, Write},
    path::Path,
    sync::Arc,
    time::Duration,
};

use crate::{
    Change, Checkpoint, Diff, Result, WatcherEvent,
    diff::{ExactDiff, ExactDiffInner},
    error::{DecodeError, Error},
    format::{
        DecodableV0, Encodable,
        cursor::{Reader, Writer},
    },
    watcher::Stop,
};

#[derive(Debug, Clone)]
pub(crate) struct CheckpointInner {
    // TODO
}

impl CheckpointInner {
    pub(crate) fn capture(_path: impl AsRef<Path>) -> Result<Self> {
        // Offline checkpointing is not supported on Linux.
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

impl WatcherInner {
    pub(crate) fn open(_path: impl AsRef<Path>) -> Result<Self> {
        todo!()
    }

    pub(crate) fn open_since(_path: impl AsRef<Path>, _since: &Checkpoint) -> Result<Self> {
        todo!()
    }

    pub(crate) fn checkpoint(&self) -> Checkpoint {
        todo!()
    }

    pub(crate) fn stop(&self) -> Arc<Stop> {
        todo!()
    }

    pub(crate) fn set_poll_interval(&mut self, _interval: Duration) {
        todo!()
    }
}

impl Iterator for WatcherInner {
    type Item = Result<WatcherEvent>;

    fn next(&mut self) -> Option<Self::Item> {
        todo!()
    }
}
