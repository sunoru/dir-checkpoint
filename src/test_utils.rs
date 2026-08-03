use std::{
    collections::HashSet,
    fs::File,
    path::{Path, PathBuf},
    sync::LazyLock,
};

use cap_std::fs::FileType;

use crate::{Change, ChangeKind, Error, ExactDiff};

#[derive(Debug)]
pub struct Scenario {
    pub setup: fn(),
    pub ops: fn(),
    pub expected_changes: Vec<Change>,
}

pub trait TestCheckpoint: Sized {
    fn capture(path: impl AsRef<Path>) -> Result<Self, Error>;
    fn diff(&self, since: &Self) -> Result<ExactDiff, Error>;
}

fn collect_changes(diff: ExactDiff) -> Vec<Change> {
    diff.into_iter().map(Result::unwrap).collect()
}

fn check_changes(changes: Vec<Change>, expected_changes: Vec<Change>, instable_order: bool) {
    if instable_order {
        assert_eq!(
            changes.into_iter().collect::<HashSet<_>>(),
            expected_changes.into_iter().collect::<HashSet<_>>()
        );
    } else {
        assert_eq!(changes, expected_changes);
    }
}

pub fn run_scenario<C: TestCheckpoint>(scenario: Scenario, instable_order: bool) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path();
    std::env::set_current_dir(path).unwrap();
    (scenario.setup)();
    let checkpoint0 = C::capture(path).unwrap();
    (scenario.ops)();
    let checkpoint1 = C::capture(path).unwrap();
    let diff = checkpoint1.diff(&checkpoint0).unwrap();
    let changes = collect_changes(diff);
    check_changes(changes, scenario.expected_changes, instable_order);
    let new_checkpoint = C::capture(path).unwrap();
    let new_diff = new_checkpoint.diff(&checkpoint1).unwrap();
    let new_changes = collect_changes(new_diff);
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
        let path = &change.path;
        match &change.kind {
            ChangeKind::Created { file_type } => {
                if file_type.is_file() {
                    create_file(path)?
                } else if file_type.is_dir() {
                    create_dir(path)?
                } else {
                    unimplemented!()
                }
            }

            ChangeKind::Deleted { file_type } => {
                if file_type.is_file() {
                    delete_file(path)?
                } else if file_type.is_dir() {
                    delete_dir(path)?
                } else {
                    unimplemented!()
                }
            }
            ChangeKind::Renamed { from, modified } => {
                rename_file(from, path)?;
                if *modified {
                    modify_file(path)?
                };
            }
            ChangeKind::Modified => modify_file(path)?,
        }
    }
    Ok(())
}

impl Change {
    pub fn create(path: &str, file_type: FileType) -> Self {
        Self {
            path: PathBuf::from(path),
            kind: ChangeKind::Created { file_type },
        }
    }

    pub fn modify(path: &str) -> Self {
        Self {
            path: PathBuf::from(path),
            kind: ChangeKind::Modified,
        }
    }

    pub fn delete(path: &str, file_type: FileType) -> Self {
        Self {
            path: PathBuf::from(path),
            kind: ChangeKind::Deleted { file_type },
        }
    }

    pub fn rename(from: &str, to: &str, modified: bool) -> Self {
        Self {
            path: PathBuf::from(to),
            kind: ChangeKind::Renamed {
                from: PathBuf::from(from),
                modified,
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
        Change::create("some_file", FileType::file()),
        Change::modify("existing_file"),
        Change::delete("existing_dir/existing_file2", FileType::file()),
        Change::delete("existing_dir", FileType::dir()),
        Change::rename("existing_file", "renamed_file", false),
        Change::modify("some_file"),
        Change::create("some_dir", FileType::dir()),
        Change::create("some_dir/new_file", FileType::file()),
    ]
});
