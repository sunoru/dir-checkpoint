use std::{
    fmt::Debug,
    path::{Path, PathBuf},
};

use crate::{FileType, error::Result, stat};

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
    pub(crate) fn new(path: impl AsRef<Path>, kind: ChangeKind) -> Self {
        Self {
            path: path.as_ref().to_path_buf(),
            kind,
        }
    }

    pub(crate) fn create(path: impl AsRef<Path>, file_type: FileType) -> Self {
        Self::new(path, ChangeKind::Created { file_type })
    }

    pub(crate) fn modify(path: impl AsRef<Path>) -> Self {
        Self::new(path, ChangeKind::Modified)
    }

    pub(crate) fn delete(path: impl AsRef<Path>, file_type: FileType) -> Self {
        Self::new(path, ChangeKind::Deleted { file_type })
    }

    pub(crate) fn rename(from: impl AsRef<Path>, to: impl AsRef<Path>, modified: bool) -> Self {
        Self::new(
            to,
            ChangeKind::Renamed {
                from: from.as_ref().to_path_buf(),
                modified,
            },
        )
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
