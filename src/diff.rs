use std::{fmt::Debug, path::PathBuf};

use crate::{Checkpoint, StatCheckpoint, error::Result};

#[derive(Debug)]
pub enum ChangeKind {
    Created,
    Modified,
    Deleted,
    Renamed { from: PathBuf },
}

#[derive(Debug)]
pub struct Change {
    pub file: PathBuf,
    pub kind: ChangeKind,
}

#[derive(Debug)]
pub struct ExactDiff;

impl Iterator for ExactDiff {
    type Item = Result<Change>;
    fn next(&mut self) -> Option<Self::Item> {
        todo!()
    }
}

#[derive(Debug)]
pub enum DiffKind {
    Exact(ExactDiff),
    Unknown,
}

#[derive(Debug)]
pub struct DiffBase<T> {
    pub kind: DiffKind,
    pub new_checkpoint: T,
}

pub type Diff = DiffBase<Checkpoint>;
pub type StatDiff = DiffBase<StatCheckpoint>;
