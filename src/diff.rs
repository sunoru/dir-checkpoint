use std::{
    fmt::Debug,
    path::{Path, PathBuf},
};

use crate::{FileType, backend, error::Result, stat};

/// The kind of a change.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ChangeKind {
    /// The file with `file_type` is created.
    Created { file_type: FileType },
    /// The file with `file_type` is deleted.
    Deleted { file_type: FileType },
    /// The file is renamed(moved) from the `from` file.
    Renamed { from: PathBuf, modified: bool },
    /// The file is modified.
    /// For a directory this happens as long as there are any additions, deletions, or
    /// modifications to its children.
    Modified,
}

/// A change to a file.
///
/// `path` is relative to the root directory of the checkpoint.
#[derive(Debug, Clone, PartialEq, Eq)]
#[cfg_attr(test, derive(Hash))]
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
    // Platform dependent diff
    Platform(backend::DiffIter),
}

impl Iterator for ExactDiff {
    type Item = Result<Change>;

    fn next(&mut self) -> Option<Self::Item> {
        match &mut self.0 {
            ExactDiffInner::Stat(iter) => iter.next(),
            ExactDiffInner::Platform(iter) => iter.next(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum UnknownReason {
    JournalIdMismatch,
    JournalTruncated,
}

#[derive(Debug)]
pub enum Diff {
    Exact(Box<ExactDiff>),
    Unknown { reason: UnknownReason },
}
