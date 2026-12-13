use std::{
    fmt::Debug,
    path::{Path, PathBuf},
};

use crate::{FileType, error::Result, stat};

/// The kind of a change.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ChangeKind {
    /// The file with `file_type` is created.
    Created {
        /// The type of the created file.
        file_type: FileType,
    },
    /// The file with `file_type` is deleted.
    Deleted {
        /// The type of the deleted file.
        file_type: FileType,
    },
    /// The file is renamed(moved) from the `from` file.
    Renamed {
        /// Where the file is renamed(moved) from.
        from: PathBuf,
        /// If the content is modified.
        modified: bool,
    },
    /// The file is modified.
    /// For a directory this happens as long as there are any additions, deletions, or
    /// modifications to its children.
    Modified,
}

/// A change to a file.
///
/// `path` is relative to the root directory of the checkpoint.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Change {
    pub(crate) path: PathBuf,
    pub(crate) kind: ChangeKind,
}

impl Change {
    /// Returns the path involved in the change
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Returns the kind of the change
    pub const fn kind(&self) -> &ChangeKind {
        &self.kind
    }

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

/// A diff between two checkpoints
#[derive(Debug, Clone)]
pub struct Diff(pub(crate) DiffInner);

#[derive(Debug, Clone)]
pub(crate) enum DiffInner {
    Stat(stat::DiffIter),
    // #3
}

impl Iterator for Diff {
    type Item = Result<Change>;

    fn next(&mut self) -> Option<Self::Item> {
        match &mut self.0 {
            DiffInner::Stat(iter) => iter.next(),
        }
    }
}
