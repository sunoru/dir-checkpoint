use std::{fmt::Debug, path::PathBuf};

use crate::{Checkpoint, error::Result};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChangeKind {
    Created { is_dir: bool },
    Modified,
    Deleted { is_dir: bool },
    Renamed { from: PathBuf },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    pub kind: ChangeKind,
    pub file: PathBuf,
}

#[derive(Debug, Clone)]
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
pub struct Diff {
    pub kind: DiffKind,
    pub new_checkpoint: Checkpoint,
}
