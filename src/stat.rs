#[cfg(unix)]
mod unix;
#[cfg(windows)]
mod windows;

#[cfg(unix)]
use unix as backend;
#[cfg(windows)]
use windows as backend;

use std::{
    collections::{HashMap, hash_map},
    ffi::OsString,
    path::{Path, PathBuf},
    sync::Arc,
};

use cap_std::{ambient_authority, fs::Dir};
use self_cell::self_cell;

use crate::{
    Change, ChangeKind, ExactDiff, FileType,
    diff::ExactDiffInner,
    error::Result,
    stat::backend::{FileId, RawMtime},
};

trait WalkDirCallback: FnMut(FileId, StatEntry) -> Result<()> {}
impl<T: FnMut(FileId, StatEntry) -> Result<()>> WalkDirCallback for T {}

#[derive(Debug)]
pub(crate) struct RawEntry {
    file_name: OsString,
    file_id: FileId,
    mtime: RawMtime,
    size: u64,
    file_type: FileType,
}

fn scan(dir: &Dir, prefix: PathBuf, cb: &mut impl WalkDirCallback) -> Result<()> {
    for entry in backend::read_dir_stats(dir)? {
        let RawEntry {
            file_name,
            file_id,
            mtime,
            size,
            file_type,
        } = entry?;

        let path = prefix.join(&file_name);
        if file_type.is_dir() {
            cb(
                file_id,
                StatEntry {
                    path: path.clone(),
                    mtime,
                    size,
                    file_type,
                },
            )?;
            let subdir = dir.open_dir(file_name)?;
            scan(&subdir, path, cb)?;
        } else {
            cb(
                file_id,
                StatEntry {
                    path,
                    mtime,
                    size,
                    file_type,
                },
            )?;
        }
    }
    Ok(())
}

fn walk_dir(path: &Path, mut cb: impl WalkDirCallback) -> Result<()> {
    let root = Dir::open_ambient_dir(path, ambient_authority())?;
    scan(&root, PathBuf::new(), &mut cb)?;
    Ok(())
}

#[derive(Debug, Clone)]
pub(crate) struct StatEntry {
    pub path: PathBuf,
    pub mtime: RawMtime,
    pub size: u64,
    pub file_type: FileType,
}

impl StatEntry {
    /// Whether the content of the entry has changed.
    ///
    /// The mtime alone is not enough since the system clock has a coarser granularity than the
    /// timestamp resolution (~15ms on Windows).
    ///
    /// Note that for directories, the size is not checked because it's platform-dependent.
    ///
    /// If a change doesn't affect the size and is in one tick, it will not be detected.
    fn is_modified(&self, other: &Self) -> bool {
        self.mtime != other.mtime || (!self.file_type.is_dir() && self.size != other.size)
    }
}

type StatEntries = HashMap<FileId, StatEntry>;

#[derive(Debug, Clone)]
pub struct StatCheckpoint {
    entries: Arc<StatEntries>,
}

impl StatCheckpoint {
    /// Captures the current state of a directory.
    pub fn capture(path: impl AsRef<Path>) -> Result<Self> {
        let mut entries = HashMap::new();
        walk_dir(path.as_ref(), |file_id, entry| {
            entries.insert(file_id, entry);
            Ok(())
        })?;
        Ok(Self {
            entries: Arc::new(entries),
        })
    }

    /// Calculates the diff between two checkpoints.
    ///
    /// Note that it must be an exact diff since we should always be able to calculate the diff if we
    /// can scan the directory.
    ///
    /// > **WARNING**:
    /// > The order of the changes is not guaranteed.
    pub fn diff(&self, since: &Self) -> Result<ExactDiff> {
        let iter = DiffIter::create(DiffIterData {
            old_entries: since.entries.clone(),
            new_entries: self.entries.clone(),
        });
        Ok(ExactDiff(ExactDiffInner::Stat(iter)))
    }

    pub fn diff_capture(&self, _path: impl AsRef<Path>) -> Result<ExactDiff> {
        todo!()
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        todo!()
    }

    pub fn from_bytes(_bytes: &[u8]) -> Result<Self> {
        todo!()
    }
}

// --- Iterator ---

#[derive(Debug, Clone)]
struct DiffIterData {
    old_entries: Arc<StatEntries>,
    new_entries: Arc<StatEntries>,
}

type FileIdIter<'a> = hash_map::Iter<'a, FileId, StatEntry>;

#[derive(Debug, Clone)]
enum DiffIterState<'a> {
    Deletions(FileIdIter<'a>),
    Changed(FileIdIter<'a>),
    Added(FileIdIter<'a>),
    Done,
}

self_cell!(
    pub struct DiffIter {
        owner: DiffIterData,
        #[covariant]
        dependent: DiffIterState,
    }

    impl {Debug}
);

impl DiffIter {
    fn create(data: DiffIterData) -> Self {
        DiffIter::new(data, move |data| {
            DiffIterState::Deletions(data.old_entries.iter())
        })
    }
}

impl Clone for DiffIter {
    fn clone(&self) -> Self {
        let state = self.borrow_dependent().clone();
        DiffIter::new(self.borrow_owner().clone(), move |_| {
            // SAFETY: owner is `Arc`s whose underlying pointers are stable, and the iters are using the same
            // memory. It just needs to align the lifetime to the new cell.
            unsafe { std::mem::transmute(state) }
        })
    }
}

impl Iterator for DiffIter {
    type Item = Result<Change>;
    fn next(&mut self) -> Option<Self::Item> {
        self.with_dependent_mut(|data, state| {
            loop {
                match state {
                    DiffIterState::Deletions(iter) => {
                        // 1st iteration: over old entries - find deletions
                        let Some((id, entry)) = iter.next() else {
                            *state = DiffIterState::Changed(data.old_entries.iter());
                            continue;
                        };
                        if data.new_entries.contains_key(id) {
                            continue;
                        }
                        return Some(Ok(Change::new(
                            entry.path.clone(),
                            ChangeKind::Deleted {
                                file_type: entry.file_type,
                            },
                        )));
                    }
                    DiffIterState::Changed(iter) => {
                        // 2nd iteration: over old entries - find changes
                        let Some((id, entry)) = iter.next() else {
                            *state = DiffIterState::Added(data.new_entries.iter());
                            continue;
                        };
                        let Some(new_entry) = data.new_entries.get(id) else {
                            continue;
                        };
                        if entry.path == new_entry.path {
                            if !entry.is_modified(new_entry) {
                                continue;
                            } else {
                                return Some(Ok(Change::new(
                                    entry.path.clone(),
                                    ChangeKind::Modified,
                                )));
                            }
                        } else {
                            let modified = entry.is_modified(new_entry);
                            return Some(Ok(Change::new(
                                new_entry.path.clone(),
                                ChangeKind::Renamed {
                                    from: entry.path.clone(),
                                    modified,
                                },
                            )));
                        }
                    }
                    DiffIterState::Added(iter) => {
                        // 3rd iteration: over new entries - find additions
                        let Some((id, entry)) = iter.next() else {
                            *state = DiffIterState::Done;
                            return None;
                        };
                        if data.old_entries.contains_key(id) {
                            continue;
                        }
                        return Some(Ok(Change::new(
                            entry.path.clone(),
                            ChangeKind::Created {
                                file_type: entry.file_type,
                            },
                        )));
                    }
                    DiffIterState::Done => return None,
                }
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::test_utils::{
        EXAMPLE_CHANGES, Scenario, TestCheckpoint, TestDir, collect_changes, example_setup,
        make_changes, run_scenario,
    };

    impl TestCheckpoint for StatCheckpoint {
        fn capture(path: impl AsRef<Path>) -> Result<Self> {
            StatCheckpoint::capture(path)
        }

        fn diff(&self, since: &Self) -> Result<ExactDiff> {
            self.diff(since)
        }
    }

    #[test]
    fn test_checkpoint() {
        run_scenario::<StatCheckpoint>(
            Scenario {
                setup: |dir| {
                    example_setup(dir).unwrap();
                },
                ops: |dir| {
                    make_changes(dir, EXAMPLE_CHANGES.iter()).unwrap();
                },
                // For stat checkpoint, the changes should be aggregated
                expected_changes: vec![
                    Change::create("some_file", FileType::file()),
                    Change::rename("existing_file", "renamed_file", true),
                    Change::delete("existing_dir/existing_file2", FileType::file()),
                    Change::delete("existing_dir", FileType::dir()),
                    Change::create("some_dir", FileType::dir()),
                    Change::create("some_dir/new_file", FileType::file()),
                ],
            },
            true,
        );
    }

    #[test]
    fn test_clone_iter() {
        let root = TestDir::new();
        let (dir, path) = (root.dir(), root.path());
        example_setup(dir).unwrap();
        let checkpoint0 = StatCheckpoint::capture(path).unwrap();
        make_changes(dir, EXAMPLE_CHANGES.iter()).unwrap();
        let checkpoint1 = StatCheckpoint::capture(path).unwrap();

        let mut iter = checkpoint0.diff(&checkpoint1).unwrap();

        let expected = collect_changes(iter.clone());
        assert!(!expected.is_empty());

        let head = collect_changes((&mut iter).take(3));
        assert_eq!(head.len(), 3);
        let tail_clone = iter.clone();
        drop(iter);
        let tail = collect_changes(tail_clone);
        assert_eq!([head, tail].concat(), expected);
    }
}
