use std::{
    fs::File,
    path::{Path, PathBuf},
    sync::LazyLock,
};

use crate::{Change, ChangeKind, Checkpoint, Diff, Error, StatCheckpoint};

#[derive(Debug)]
pub struct Scenario {
    pub setup: fn(),
    pub ops: fn(),
    pub expected_changes: Vec<Change>,
}

pub trait TestCheckpoint: Sized {
    fn capture(path: impl AsRef<Path>) -> Result<Self, Error>;
    fn diff(&self, since: &Self) -> Result<Diff, Error>;
}

macro_rules! test_checkpoint {
    ($checkpoint:ty) => {
        impl TestCheckpoint for $checkpoint {
            fn capture(path: impl AsRef<Path>) -> Result<Self, Error> {
                <$checkpoint>::capture(path)
            }

            fn diff(&self, since: &Self) -> Result<Diff, Error> {
                self.diff(since)
            }
        }
    };
}

test_checkpoint!(Checkpoint);
test_checkpoint!(StatCheckpoint);

fn get_exact_changes(diff: Diff) -> Vec<Change> {
    let Diff::Exact(changes) = diff else {
        panic!("not an exact diff");
    };
    changes.into_iter().map(Result::unwrap).collect()
}

pub fn run_scenario<C: TestCheckpoint>(scenario: Scenario) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path();
    std::env::set_current_dir(path).unwrap();
    (scenario.setup)();
    let checkpoint0 = C::capture(path).unwrap();
    (scenario.ops)();
    let checkpoint1 = C::capture(path).unwrap();
    let diff = checkpoint1.diff(&checkpoint0).unwrap();
    let changes = get_exact_changes(diff);
    assert_eq!(changes, scenario.expected_changes);
    let new_checkpoint = C::capture(path).unwrap();
    let new_diff = new_checkpoint.diff(&checkpoint1).unwrap();
    let new_changes = get_exact_changes(new_diff);
    assert!(new_changes.is_empty());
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
