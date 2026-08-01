use std::{
    fs::File,
    path::{Path, PathBuf},
    sync::LazyLock,
};

use crate::{Change, ChangeKind, Checkpoint, Diff, DiffKind, Error, LiveWatcher, Watcher};

#[derive(Debug)]
pub struct Scenario {
    pub setup: fn(),
    pub ops: fn(),
    pub expected_changes: Vec<Change>,
}

pub trait TestWatcher: Sized {
    type Checkpoint;
    type Diff;
    fn open(path: impl AsRef<Path>) -> Result<Self, Error>;
    fn checkpoint(&self) -> Self::Checkpoint;
    fn diff(&self, checkpoint: &Self::Checkpoint) -> Result<Self::Diff, Error>;
    // extract data from a diff
    fn get_changes(diff: &Self::Diff) -> Vec<Change>;
    fn get_new_checkpoint(diff: &Self::Diff) -> Self::Checkpoint;
}

macro_rules! test_watcher {
    ($watcher:ty, $checkpoint:ty, $diff:ty) => {
        impl TestWatcher for $watcher {
            type Checkpoint = $checkpoint;
            type Diff = $diff;

            fn open(path: impl AsRef<Path>) -> Result<Self, Error> {
                <$watcher>::open(path)
            }

            fn checkpoint(&self) -> Self::Checkpoint {
                self.checkpoint()
            }

            fn diff(&self, checkpoint: &Self::Checkpoint) -> Result<Self::Diff, Error> {
                self.diff(checkpoint)
            }

            fn get_changes(diff: &Self::Diff) -> Vec<Change> {
                if let DiffKind::Exact(diff) = &diff.kind {
                    diff.clone().map(|c| c.unwrap()).collect()
                } else {
                    panic!("not an exact diff");
                }
            }

            fn get_new_checkpoint(diff: &Self::Diff) -> Self::Checkpoint {
                diff.new_checkpoint.clone()
            }
        }
    };
}

test_watcher!(Watcher, Checkpoint, Diff);
test_watcher!(LiveWatcher, Checkpoint, Diff);

pub fn run_scenario<W: TestWatcher>(scenario: Scenario) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path();
    std::env::set_current_dir(path).unwrap();
    (scenario.setup)();
    let watcher = W::open(path).unwrap();
    let checkpoint0 = watcher.checkpoint();
    (scenario.ops)();
    let diff = watcher.diff(&checkpoint0).unwrap();
    let changes = W::get_changes(&diff);
    assert_eq!(changes, scenario.expected_changes);
    let checkpoint1 = W::get_new_checkpoint(&diff);
    let diff = watcher.diff(&checkpoint1).unwrap();
    let changes = W::get_changes(&diff);
    assert!(changes.is_empty());
}

pub fn create_dir(path: impl AsRef<Path>) -> std::io::Result<()> {
    std::fs::create_dir_all(path)
}
pub fn create_file(path: impl AsRef<Path>) -> std::io::Result<()> {
    File::create(path)?;
    Ok(())
}
pub fn modify_file(path: &Path) -> std::io::Result<()> {
    // Just write something to the file
    std::fs::write(path, "something")
}
pub fn delete_dir(path: impl AsRef<Path>) -> std::io::Result<()> {
    std::fs::remove_dir_all(path)
}
pub fn delete_file(path: impl AsRef<Path>) -> std::io::Result<()> {
    std::fs::remove_file(path)
}
pub fn rename_file(from: impl AsRef<Path>, to: impl AsRef<Path>) -> std::io::Result<()> {
    std::fs::rename(from, to)
}

pub fn make_changes<'a>(changes: impl Iterator<Item = &'a Change>) -> std::io::Result<()> {
    for change in changes {
        let path = &change.file;
        match &change.kind {
            ChangeKind::Created { is_dir } => {
                if *is_dir {
                    create_dir(path)?
                } else {
                    create_file(path)?
                }
            }
            ChangeKind::Modified => modify_file(path)?,
            ChangeKind::Deleted { is_dir } => {
                if *is_dir {
                    delete_dir(path)?
                } else {
                    delete_file(path)?
                }
            }
            ChangeKind::Renamed { from } => rename_file(from, path)?,
        }
    }
    Ok(())
}

impl Change {
    fn create(path: &str, is_dir: bool) -> Self {
        Self {
            file: PathBuf::from(path),
            kind: ChangeKind::Created { is_dir },
        }
    }

    fn modify(path: &str) -> Self {
        Self {
            file: PathBuf::from(path),
            kind: ChangeKind::Modified,
        }
    }

    fn delete(path: &str, is_dir: bool) -> Self {
        Self {
            file: PathBuf::from(path),
            kind: ChangeKind::Deleted { is_dir },
        }
    }

    fn rename(from: &str, to: &str) -> Self {
        Self {
            file: PathBuf::from(to),
            kind: ChangeKind::Renamed {
                from: PathBuf::from(from),
            },
        }
    }
}

pub fn example_setup() -> std::io::Result<()> {
    create_dir("existing_dir")?;
    create_file("existing_file")?;
    create_file("existing_dir/existing_file2")?;

    Ok(())
}

pub static EXAMPLE_CHANGES: LazyLock<[Change; 8]> = LazyLock::new(|| {
    [
        Change::create("some_file", false),
        Change::modify("existing_file"),
        Change::delete("existing_dir/existing_file2", false),
        Change::delete("existing_dir", true),
        Change::rename("existing_file", "renamed_file"),
        Change::modify("some_file"),
        Change::create("some_dir", true),
        Change::create("some_dir/new_file", false),
    ]
});
