use std::{fmt::Debug, path::PathBuf};

use cap_std::fs::FileType;

use crate::{error::Result, stat};

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ChangeKind {
    Created { file_type: FileType },
    Deleted { file_type: FileType },
    Renamed { from: PathBuf, modified: bool },
    Modified,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Change {
    pub path: PathBuf,
    pub kind: ChangeKind,
}

impl Change {
    pub(crate) fn new(path: PathBuf, kind: ChangeKind) -> Self {
        Self { kind, path }
    }
}

#[derive(Debug, Clone)]
pub struct ExactDiff(pub(crate) ExactDiffInner);

#[derive(Debug, Clone)]
pub(crate) enum ExactDiffInner {
    Stat(stat::DiffIter),
}

impl Iterator for ExactDiff {
    type Item = Result<Change>;

    fn next(&mut self) -> Option<Self::Item> {
        match &mut self.0 {
            ExactDiffInner::Stat(iter) => iter.next(),
        }
    }
}

// pub type ExactDiff = Box<dyn Iterator<Item = Result<Change>>>;

#[derive(Debug)]
pub enum Diff {
    Exact(ExactDiff),
    Unknown,
}
