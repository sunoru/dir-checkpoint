use std::{collections::HashSet, path::Path, sync::LazyLock};

use cap_std::{ambient_authority, fs::Dir};

use crate::{Change, ChangeKind, Error, FileType};

pub(crate) fn collect_changes(
    diff: impl IntoIterator<Item = Result<Change, Error>>,
) -> Vec<Change> {
    diff.into_iter().map(Result::unwrap).collect()
}

#[track_caller]
pub(crate) fn check_changes(
    changes: impl IntoIterator<Item = Change>,
    expected_changes: impl IntoIterator<Item = Change>,
    ignore_order: bool,
) {
    if ignore_order {
        assert_eq!(
            changes.into_iter().collect::<HashSet<_>>(),
            expected_changes.into_iter().collect::<HashSet<_>>()
        );
    } else {
        assert_eq!(
            changes.into_iter().collect::<Vec<_>>(),
            expected_changes.into_iter().collect::<Vec<_>>()
        );
    }
}

macro_rules! check_diff {
    ($old:expr, $new:expr, $expected:expr, $ignore_order:expr) => {
        let changes = collect_changes(
            StatSnapshot::diff(std::sync::Arc::from($old), std::sync::Arc::from($new)).unwrap(),
        );
        check_changes(changes, $expected, $ignore_order);
    };

    ($old:expr, $new:expr, $expected:expr) => {
        check_diff!($old, $new, $expected, false);
    };
}
pub(crate) use check_diff;

#[derive(Debug)]
pub(crate) struct TestDir {
    tmp: tempfile::TempDir,
    dir: Dir,
}

impl Default for TestDir {
    fn default() -> Self {
        Self::new()
    }
}

impl TestDir {
    pub(crate) fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let dir = Dir::open_ambient_dir(tmp.path(), ambient_authority()).unwrap();
        Self { tmp, dir }
    }

    pub(crate) fn path(&self) -> &Path {
        self.tmp.path()
    }

    pub(crate) fn dir(&self) -> &Dir {
        &self.dir
    }
}

pub(crate) fn create_file(dir: &Dir, path: impl AsRef<Path>) -> std::io::Result<()> {
    dir.create(path)?;
    Ok(())
}
pub(crate) fn modify_file(dir: &Dir, path: impl AsRef<Path>) -> std::io::Result<()> {
    // Just write something to the file
    dir.write(path, "something")
}

pub(crate) fn make_changes<'a>(
    dir: &Dir,
    changes: impl Iterator<Item = &'a Change>,
) -> std::io::Result<()> {
    for change in changes {
        let path = &change.path;
        match &change.kind {
            ChangeKind::Created { file_type } => {
                if file_type.is_file() {
                    create_file(dir, path)?
                } else if file_type.is_dir() {
                    dir.create_dir_all(path)?
                } else {
                    unimplemented!()
                }
            }

            ChangeKind::Deleted { file_type } => {
                if file_type.is_file() {
                    dir.remove_file(path)?
                } else if file_type.is_dir() {
                    dir.remove_dir_all(path)?
                } else {
                    unimplemented!()
                }
            }
            ChangeKind::Renamed { from, modified } => {
                dir.rename(from, dir, path)?;
                if *modified {
                    modify_file(dir, path)?
                };
            }
            ChangeKind::Modified => modify_file(dir, path)?,
        }
    }
    Ok(())
}

pub(crate) fn example_setup(dir: &Dir) -> std::io::Result<()> {
    dir.create_dir("existing_dir")?;
    create_file(dir, "existing_file")?;
    create_file(dir, "existing_dir/existing_file2")?;

    Ok(())
}

pub(crate) static EXAMPLE_CHANGES: LazyLock<[Change; 8]> = LazyLock::new(|| {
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
