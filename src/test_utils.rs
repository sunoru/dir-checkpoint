use std::{
    collections::HashSet,
    path::{Path, PathBuf},
    sync::LazyLock,
};

use cap_std::{ambient_authority, fs::Dir};

use crate::{Change, ChangeKind, Error, ExactDiff, FileType};

#[derive(Debug)]
pub struct Scenario {
    pub setup: fn(&Dir),
    pub ops: fn(&Dir),
    pub expected_changes: Vec<Change>,
}

pub trait TestCheckpoint: Sized {
    fn capture(path: impl AsRef<Path>) -> Result<Self, Error>;
    fn diff(&self, since: &Self) -> Result<ExactDiff, Error>;
}

pub fn collect_changes(diff: impl IntoIterator<Item = Result<Change, Error>>) -> Vec<Change> {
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

#[derive(Debug)]
pub struct TestDir {
    tmp: tempfile::TempDir,
    dir: Dir,
}

impl Default for TestDir {
    fn default() -> Self {
        Self::new()
    }
}

impl TestDir {
    pub fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let dir = Dir::open_ambient_dir(tmp.path(), ambient_authority()).unwrap();
        Self { tmp, dir }
    }

    pub fn path(&self) -> &Path {
        self.tmp.path()
    }

    pub fn dir(&self) -> &Dir {
        &self.dir
    }
}

pub fn run_scenario<C: TestCheckpoint>(scenario: Scenario, instable_order: bool) {
    let root = TestDir::new();
    let (dir, path) = (root.dir(), root.path());
    (scenario.setup)(dir);
    let checkpoint0 = C::capture(path).unwrap();
    (scenario.ops)(dir);
    let checkpoint1 = C::capture(path).unwrap();
    let diff = checkpoint1.diff(&checkpoint0).unwrap();
    let changes = collect_changes(diff);
    check_changes(changes, scenario.expected_changes, instable_order);
    let new_checkpoint = C::capture(path).unwrap();
    let new_diff = new_checkpoint.diff(&checkpoint1).unwrap();
    let new_changes = collect_changes(new_diff);
    assert!(new_changes.is_empty());
}

pub fn create_dir(dir: &Dir, path: impl AsRef<Path>) -> std::io::Result<()> {
    dir.create_dir_all(path)
}
pub fn create_file(dir: &Dir, path: impl AsRef<Path>) -> std::io::Result<()> {
    dir.create(path)?;
    Ok(())
}
pub fn modify_file(dir: &Dir, path: impl AsRef<Path>) -> std::io::Result<()> {
    // Just write something to the file
    dir.write(path, "something")
}
pub fn delete_dir(dir: &Dir, path: impl AsRef<Path>) -> std::io::Result<()> {
    dir.remove_dir_all(path)
}
pub fn delete_file(dir: &Dir, path: impl AsRef<Path>) -> std::io::Result<()> {
    dir.remove_file(path)
}
pub fn rename_file(dir: &Dir, from: impl AsRef<Path>, to: impl AsRef<Path>) -> std::io::Result<()> {
    dir.rename(from, dir, to)
}

pub fn make_changes<'a>(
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
                    create_dir(dir, path)?
                } else {
                    unimplemented!()
                }
            }

            ChangeKind::Deleted { file_type } => {
                if file_type.is_file() {
                    delete_file(dir, path)?
                } else if file_type.is_dir() {
                    delete_dir(dir, path)?
                } else {
                    unimplemented!()
                }
            }
            ChangeKind::Renamed { from, modified } => {
                rename_file(dir, from, path)?;
                if *modified {
                    modify_file(dir, path)?
                };
            }
            ChangeKind::Modified => modify_file(dir, path)?,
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

#[cfg(unix)]
impl FileType {
    pub const fn dir() -> Self {
        Self::from_mode(libc::S_IFDIR)
    }
    pub const fn file() -> Self {
        Self::from_mode(libc::S_IFREG)
    }
}
#[cfg(windows)]
impl FileType {
    pub const fn dir() -> Self {
        use windows::Win32::Storage::FileSystem::FILE_ATTRIBUTE_DIRECTORY;

        Self::from_raw(FILE_ATTRIBUTE_DIRECTORY, 0)
    }
    pub const fn file() -> Self {
        use windows::Win32::Storage::FileSystem::FILE_FLAGS_AND_ATTRIBUTES;

        Self::from_raw(FILE_FLAGS_AND_ATTRIBUTES(0), 0)
    }
}

pub fn example_setup(dir: &Dir) -> std::io::Result<()> {
    create_dir(dir, "existing_dir")?;
    create_file(dir, "existing_file")?;
    create_file(dir, "existing_dir/existing_file2")?;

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
