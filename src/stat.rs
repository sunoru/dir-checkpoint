mod format;

use smallvec::SmallVec;

use std::{
    cmp::Ordering,
    collections::HashMap,
    path::{Path, PathBuf},
    range::Range,
    sync::Arc,
    time::{Duration, SystemTime},
};

use cap_std::{ambient_authority, fs::Dir};

use crate::{
    Change, Diff, Error, FileType,
    backend::{self, FileId, RawEntry, RawTimestamp, ScanContext},
    error::Result,
    format::path::path_ord,
};

trait WalkDirCallback: FnMut(StatEntry) -> Result<()> {}
impl<T: FnMut(StatEntry) -> Result<()>> WalkDirCallback for T {}

/// Maximum depth of the directory tree to scan
pub(crate) const MAX_DEPTH: usize = 4096;

fn scan(
    ctx: &ScanContext,
    dir: &Dir,
    prefix: PathBuf,
    depth: usize,
    cb: &mut impl WalkDirCallback,
) -> Result<()> {
    if depth > MAX_DEPTH {
        return Err(Error::TooDeep { limit: MAX_DEPTH });
    }
    for entry in backend::read_dir_stats(ctx, dir, &prefix)? {
        let RawEntry {
            file_name,
            file_id,
            birth_time,
            modification_time,
            change_time,
            size,
            file_type,
        } = entry?;

        let path = prefix.join(&file_name);
        if file_type.is_dir() {
            let subdir = match dir.open_dir(file_name) {
                Ok(subdir) => subdir,
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => continue,
                Err(err) => return Err(Error::io(&path, err)),
            };
            cb(StatEntry {
                path: path.clone(),
                file_id,
                birth_time,
                modification_time,
                change_time,
                size,
                file_type,
            })?;
            scan(ctx, &subdir, path, depth + 1, cb)?
        } else {
            cb(StatEntry {
                path,
                file_id,
                birth_time,
                modification_time,
                change_time,
                size,
                file_type,
            })?;
        }
    }
    Ok(())
}

fn walk_dir(path: &Path, mut cb: impl WalkDirCallback) -> Result<(FileId, bool)> {
    let root = Dir::open_ambient_dir(path, ambient_authority()).map_err(|e| Error::io(path, e))?;
    let ctx = backend::read_root(&root, path)?;
    scan(&ctx, &root, PathBuf::new(), 0, &mut cb)?;
    Ok((ctx.root_id, ctx.has_birth_time()))
}

#[derive(Debug, Clone)]
#[cfg_attr(test, derive(Eq, PartialEq))]
pub(crate) struct StatEntry {
    pub(crate) path: PathBuf,
    pub(crate) file_id: FileId,
    pub(crate) birth_time: RawTimestamp,
    pub(crate) modification_time: RawTimestamp,
    pub(crate) change_time: RawTimestamp,
    pub(crate) size: u64,
    pub(crate) file_type: FileType,
}

/// How far before the start of a scan a timestamp still counts as racy.
///
/// "Racy clean" comes from the concept in git, which is used to account for the possibility that
/// a file could be modified but unnoticed within the scan's timestamp tick.
///
/// 2s is chosen since it's the largest common tick size (mtime on FAT/exFAT).
pub(crate) const RACY_MARGIN: Duration = Duration::from_secs(2);

/// The stat part of a checkpoint.
#[derive(Debug, Clone)]
#[cfg_attr(test, derive(Eq, PartialEq))]
pub(crate) struct StatSnapshot {
    root_id: FileId,
    has_birth_time: bool,
    racy_threshold: RawTimestamp,
    /// Entries are sorted by path
    entries: Vec<StatEntry>,
}

fn sort_entries(entries: &mut [StatEntry]) {
    entries.sort_by(|a, b| path_ord(&a.path, &b.path));
}

impl StatSnapshot {
    pub(crate) fn capture(path: impl AsRef<Path>) -> Result<Self> {
        Self::capture_inner(path, (SystemTime::now() - RACY_MARGIN).into())
    }

    fn new(
        root_id: FileId,
        has_birth_time: bool,
        racy_threshold: RawTimestamp,
        mut entries: Vec<StatEntry>,
    ) -> Self {
        sort_entries(&mut entries);
        Self {
            root_id,
            has_birth_time,
            racy_threshold,
            entries,
        }
    }

    fn capture_inner(path: impl AsRef<Path>, racy_threshold: RawTimestamp) -> Result<Self> {
        let mut entries = Vec::new();
        let (root_id, has_birth_time) = walk_dir(path.as_ref(), |entry| {
            entries.push(entry);
            Ok(())
        })?;
        Ok(Self::new(root_id, has_birth_time, racy_threshold, entries))
    }

    pub(crate) fn diff(since: Arc<Self>, current: Arc<Self>) -> Result<Diff> {
        if current.root_id != since.root_id {
            return Err(Error::RootMismatch);
        }
        let iter = DiffIter::new(since, current);
        Ok(Diff::new(iter))
    }

    pub(crate) fn iter_files(&self) -> impl Iterator<Item = (&Path, &FileType)> {
        self.entries
            .iter()
            .map(|entry| (entry.path.as_ref(), &entry.file_type))
    }

    /// Returns the index range of the subtree under `root`.
    ///
    /// An empty `Range` means `root` doesn't exist in entries.
    ///
    /// The starting index is the one of `root`, except for the case of an empty `root`, where the entire
    /// snapshot is its subtree.
    pub(crate) fn subtree(&self, root: &Path) -> Range<usize> {
        let start = self
            .entries
            .partition_point(|entry| path_ord(&entry.path, root).is_lt());
        let end = self.entries[start..].partition_point(|entry| entry.path.starts_with(root));
        (start..start + end).into()
    }

    /// Replaces a subtree under `root` and returns the replaced entries.
    ///
    /// The caller should make sure all entries are under `root`.
    #[cfg_attr(not(test), expect(dead_code))]
    pub(crate) fn replace_subtree(
        &mut self,
        root: &Path,
        entries: impl IntoIterator<Item = StatEntry>,
    ) -> Vec<StatEntry> {
        let mut entries: Vec<_> = entries.into_iter().collect();
        debug_assert!(entries.iter().all(|entry| entry.path.starts_with(root)));
        sort_entries(&mut entries);
        let range = self.subtree(root);
        let old_entries: Vec<_> = self.entries.splice(range, entries).collect();
        old_entries
    }
}

#[cfg(test)]
impl StatSnapshot {
    // Only used in tests
    pub(crate) fn capture_without_racy(path: impl AsRef<Path>) -> Result<Self> {
        Self::capture_inner(path, RawTimestamp::mock(i64::MAX))
    }
}

// --- Iterator ---

// i and j mean the index in `old` and `new`, respectively.
#[derive(Debug, Clone, Copy)]
enum DiffIterState {
    // There are 3 iterations:
    // 1
    // - yields `Modified` if a file is modified in place (file ID doesn't change);
    // - collects unmatched indices
    MatchByPath { i: usize, j: usize },
    // 2
    // - yields `Renamed` if a file is renamed;
    // - yields `Deleted` if both the file ID and path of some file don't exist in `new`;
    MatchByFileId { i_unmatched: usize },
    // 3
    // - yields `Modified` if a file is modified in place but file ID changes;
    // - yields `Created` if a file is created;
    ResolveUnmatched { j_unmatched: usize },
    Done,
}

// file ID, file type, btime (unknown if !has_birth_time)
type FileKey = (FileId, FileType, RawTimestamp);

#[derive(Debug, Clone)]
pub(crate) struct DiffIter {
    old: Arc<StatSnapshot>,
    new: Arc<StatSnapshot>,
    // true only when both sides have birth time
    use_birth_time: bool,
    new_by_file_id: HashMap<FileKey, SmallVec<[usize; 1]>>,
    // i, maybe_replaced_by_j_unmatched if there is one in new that has the same path
    old_unmatched: Vec<(usize, Option<usize>)>,
    // j, maybe_replaces_i if there is one in old that has the same path
    new_unmatched: Vec<(usize, Option<usize>)>,
    // index is j_unmatched
    new_is_claimed: Vec<bool>,
    state: DiffIterState,
    pending: Option<Change>,
}

impl Iterator for DiffIter {
    type Item = Result<Change>;
    fn next(&mut self) -> Option<Self::Item> {
        if let Some(change) = self.pending.take() {
            return Some(Ok(change));
        }
        loop {
            match self.state {
                DiffIterState::MatchByPath { i, j } => match self.step_match_by_path(i, j) {
                    Some((i, j, change)) => {
                        self.state = DiffIterState::MatchByPath { i, j };
                        return Some(Ok(change));
                    }
                    None => self.start_match_by_file_id(),
                },

                DiffIterState::MatchByFileId { i_unmatched } => {
                    match self.step_match_by_file_id(i_unmatched) {
                        Some((i_unmatched, change)) => {
                            self.state = DiffIterState::MatchByFileId { i_unmatched };
                            return Some(Ok(change));
                        }
                        None => self.state = DiffIterState::ResolveUnmatched { j_unmatched: 0 },
                    }
                }
                DiffIterState::ResolveUnmatched { j_unmatched } => {
                    match self.step_resolve_unmatched(j_unmatched) {
                        Some((j_unmatched, change)) => {
                            self.state = DiffIterState::ResolveUnmatched { j_unmatched };
                            return Some(Ok(change));
                        }
                        None => self.state = DiffIterState::Done,
                    }
                }
                DiffIterState::Done => {
                    return None;
                }
            }
        }
    }
}

impl DiffIter {
    fn new(old: Arc<StatSnapshot>, new: Arc<StatSnapshot>) -> Self {
        let use_birth_time = old.has_birth_time && new.has_birth_time;
        Self {
            old,
            new,
            use_birth_time,
            state: DiffIterState::MatchByPath { i: 0, j: 0 },
            new_by_file_id: HashMap::new(),
            old_unmatched: Vec::new(),
            new_unmatched: Vec::new(),
            new_is_claimed: Vec::new(),
            pending: None,
        }
    }

    fn file_key(&self, entry: &StatEntry) -> FileKey {
        let birth_time = if self.use_birth_time {
            entry.birth_time
        } else {
            RawTimestamp::UNKNOWN
        };
        (entry.file_id, entry.file_type, birth_time)
    }

    fn is_same_entry(&self, old: &StatEntry, new: &StatEntry) -> bool {
        old.file_id == new.file_id
            && old.file_type == new.file_type
            && (!self.use_birth_time || old.birth_time == new.birth_time)
    }

    /// Whether the content of the entry has changed.
    ///
    /// Note that for directories, the size is not checked because it's platform-dependent.
    ///
    /// If a change doesn't affect the size and is in one tick, the racy threshold will be used to
    /// detect it. It will also have some false alarms.
    ///
    /// When `compare_change_time` is true, `change_time` will also be used.
    fn is_entry_modified(
        &self,
        old: &StatEntry,
        new: &StatEntry,
        compare_change_time: bool,
    ) -> bool {
        old.modification_time != new.modification_time
            || (!old.file_type.is_dir() && old.size != new.size)
            || old.modification_time >= self.old.racy_threshold
            || (compare_change_time
                && (old.change_time != new.change_time
                    || old.change_time >= self.old.racy_threshold))
    }

    // returns (next_i, next_j, change)
    //     or None if iteration is done
    fn step_match_by_path(&mut self, mut i: usize, mut j: usize) -> Option<(usize, usize, Change)> {
        loop {
            let old_entry = if i < self.old.entries.len() {
                &self.old.entries[i]
            } else {
                while j < self.new.entries.len() {
                    self.new_unmatched.push((j, None));
                    j += 1
                }
                return None;
            };
            let new_entry = if j < self.new.entries.len() {
                &self.new.entries[j]
            } else {
                while i < self.old.entries.len() {
                    self.old_unmatched.push((i, None));
                    i += 1
                }
                return None;
            };

            match path_ord(&old_entry.path, &new_entry.path) {
                Ordering::Less => {
                    self.old_unmatched.push((i, None));
                    i += 1;
                }
                Ordering::Greater => {
                    self.new_unmatched.push((j, None));
                    j += 1;
                }
                Ordering::Equal if self.is_same_entry(old_entry, new_entry) => {
                    // Same file. Just check if it's modified
                    i += 1;
                    j += 1;
                    if self.is_entry_modified(old_entry, new_entry, true) {
                        return Some((i, j, Change::modify(&old_entry.path)));
                    }
                }
                Ordering::Equal => {
                    // Different file. Push to unmatched for now so we can check if the old one was
                    // moved somewhere else.
                    self.old_unmatched.push((i, Some(self.new_unmatched.len())));
                    self.new_unmatched.push((j, Some(i)));
                    i += 1;
                    j += 1;
                }
            }
        }
    }

    // returns (next_i_unmatched, change)
    //     or None if iteration is done
    fn step_match_by_file_id(&mut self, mut i_unmatched: usize) -> Option<(usize, Change)> {
        loop {
            if i_unmatched >= self.old_unmatched.len() {
                return None;
            }
            let (entry_i, maybe_replaced_by_j_unmatched) = self.old_unmatched[i_unmatched];
            let entry = &self.old.entries[entry_i];
            let key = self.file_key(entry);
            if let Some(renamed_indices) = self.new_by_file_id.get_mut(&key) {
                // Old is moved to a new file
                let j_unmatched = renamed_indices
                    .pop()
                    .expect("if the previous get_mut succeeded, the small vec must not be empty");
                if renamed_indices.is_empty() {
                    self.new_by_file_id.remove(&key);
                }
                debug_assert!(
                    !self.new_is_claimed[j_unmatched],
                    "any j_unmatched should only appear once"
                );
                self.new_is_claimed[j_unmatched] = true;

                if let Some(replaced_by_j_unmatched) = maybe_replaced_by_j_unmatched {
                    // Clear its replaced_by's `maybe_replaces_i`
                    self.new_unmatched[replaced_by_j_unmatched].1 = None;
                }

                let new_entry = &self.new.entries[self.new_unmatched[j_unmatched].0];
                return Some((
                    i_unmatched + 1,
                    Change::rename(
                        &entry.path,
                        &new_entry.path,
                        // For renaming, we shouldn't use ctime to check if its content is modified
                        self.is_entry_modified(entry, new_entry, false),
                    ),
                ));
            } else if maybe_replaced_by_j_unmatched.is_none() {
                // Old is deleted
                return Some((
                    i_unmatched + 1,
                    Change::delete(&entry.path, entry.file_type),
                ));
            } else {
                // The file at the same path might be a renamed file.
                // Skip in this iteration
                i_unmatched += 1;
            }
        }
    }

    fn step_resolve_unmatched(&mut self, mut j_unmatched: usize) -> Option<(usize, Change)> {
        loop {
            if j_unmatched >= self.new_unmatched.len() {
                return None;
            }
            let (entry_j, maybe_replaces_i) = self.new_unmatched[j_unmatched];
            let entry = &self.new.entries[entry_j];
            match (self.new_is_claimed[j_unmatched], maybe_replaces_i) {
                (false, None) => {
                    // Not claimed, no old file to replace
                    return Some((
                        j_unmatched + 1,
                        Change::create(&entry.path, entry.file_type),
                    ));
                }
                (false, Some(i)) => {
                    // Not claimed, old file to replace
                    let old_entry = &self.old.entries[i];
                    debug_assert!(old_entry.path == entry.path);
                    if old_entry.file_type == entry.file_type {
                        // If the file type is the same, it's a modified file
                        return Some((j_unmatched + 1, Change::modify(&entry.path)));
                    } else {
                        // Otherwise, there should be a create and a delete
                        self.pending = Some(Change::create(&entry.path, entry.file_type));
                        return Some((
                            j_unmatched + 1,
                            Change::delete(&entry.path, old_entry.file_type),
                        ));
                    }
                }
                (true, None) => {
                    // Claimed and no old file in the same place
                    // Do nothing
                    j_unmatched += 1;
                }
                (true, Some(i)) => {
                    // Claimed and there's an old file in the same place
                    // The old file was deleted
                    let old_entry = &self.old.entries[i];
                    debug_assert!(old_entry.path == entry.path);
                    return Some((
                        j_unmatched + 1,
                        Change::delete(&entry.path, old_entry.file_type),
                    ));
                }
            }
        }
    }

    fn start_match_by_file_id(&mut self) {
        self.new_by_file_id.clear();
        // Construct `new_by_file_id` reversely so that we can pop from it
        for (j_unmatched, (entry_j, _)) in self.new_unmatched.iter().enumerate().rev() {
            let entry = &self.new.entries[*entry_j];
            let key = self.file_key(entry);
            self.new_by_file_id
                .entry(key)
                .or_default()
                .push(j_unmatched);
        }
        self.new_is_claimed.clear();
        self.new_is_claimed.resize(self.new_unmatched.len(), false);
        self.state = DiffIterState::MatchByFileId { i_unmatched: 0 };
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use super::*;

    use crate::{
        stat::format::tests::to_path_buf,
        test_utils::{
            EXAMPLE_CHANGES, TestDir, check_changes, check_diff, collect_changes, create_file,
            example_setup, make_changes, modify_file,
        },
    };

    fn entry_paths(entries: &[StatEntry]) -> Vec<&Path> {
        entries.iter().map(|e| e.path.as_path()).collect()
    }

    impl StatSnapshot {
        fn entry_paths(&self) -> Vec<&Path> {
            entry_paths(&self.entries)
        }

        /// Creates a stat checkpoint from a list of entries
        ///
        /// Element type is:
        /// - path
        /// - file_id
        /// - birth_time
        /// - size - use size instead of mtime to distinguish files
        /// - file_type
        fn mock_full(
            rows: impl IntoIterator<Item = (&'static str, u64, i64, u64, FileType)>,
            has_birth_time: bool,
        ) -> Self {
            Self::new(
                FileId::mock(0),
                has_birth_time,
                RawTimestamp::mock(1),
                rows.into_iter()
                    .map(|(path, file_id, birth_time, size, file_type)| StatEntry {
                        path: to_path_buf(path),
                        file_id: FileId::mock(file_id),
                        birth_time: RawTimestamp::mock(birth_time),
                        modification_time: RawTimestamp::mock(0),
                        change_time: RawTimestamp::mock(0),
                        size,
                        file_type,
                    })
                    .collect(),
            )
        }

        fn mock(rows: impl IntoIterator<Item = (&'static str, u64, u64)>) -> Self {
            Self::mock_full(
                rows.into_iter()
                    .map(|(path, file_id, size)| (path, file_id, 0, size, FileType::file())),
                true,
            )
        }

        fn mock_birth(rows: impl IntoIterator<Item = (&'static str, u64, i64)>) -> Self {
            Self::mock_full(
                rows.into_iter().map(|(path, file_id, birth_time)| {
                    (path, file_id, birth_time, 0, FileType::file())
                }),
                true,
            )
        }
    }

    macro_rules! check_mock_diff {
        ($old:expr, $new:expr, $expected:expr) => {
            let old = StatSnapshot::mock($old);
            let new = StatSnapshot::mock($new);
            check_diff!(old, new, $expected, true);
        };
    }
    macro_rules! check_mock_birth_diff {
        ($old:expr, $new:expr, $expected:expr) => {
            let old = StatSnapshot::mock_birth($old);
            let new = StatSnapshot::mock_birth($new);
            check_diff!(old, new, $expected, true);
        };
    }

    // --- Tests for the state machine without touching the file system ---

    #[test]
    fn diff_edge_cases() {
        // create a hard link
        check_mock_diff!(
            [("a", 1, 0)],
            [("a", 1, 0), ("b", 1, 0)],
            [Change::create("b", FileType::file())]
        );
        // delete a hard link
        check_mock_diff!(
            [("a", 1, 0), ("b", 1, 0)],
            [("a", 1, 0)],
            [Change::delete("b", FileType::file())]
        );
        // move a hard link
        check_mock_diff!(
            [("a", 1, 0), ("b", 1, 0)],
            [("a", 1, 0), ("c", 1, 0)],
            [Change::rename("b", "c", false)]
        );
        // replace in place - a new file with the same name is created
        check_mock_diff!([("a", 1, 0)], [("a", 2, 0)], [Change::modify("a")]);
        // rename a file over an existing one
        check_mock_diff!(
            [("a", 1, 0), ("b", 2, 0)],
            [("a", 2, 0)],
            [
                Change::delete("a", FileType::file()),
                Change::rename("b", "a", false)
            ]
        );
        // rename a file and create another one with its old name
        check_mock_diff!(
            [("a", 1, 0)],
            [("a", 2, 0), ("b", 1, 0)],
            [
                Change::rename("a", "b", false),
                Change::create("a", FileType::file())
            ]
        );
        // swap two files
        check_mock_diff!(
            [("a", 1, 0), ("b", 2, 0)],
            [("a", 2, 0), ("b", 1, 0)],
            [
                Change::rename("a", "b", false),
                Change::rename("b", "a", false)
            ]
        );
        // all created
        check_mock_diff!(
            [],
            [("a", 1, 0), ("b", 2, 0), ("c", 3, 0)],
            [
                Change::create("a", FileType::file()),
                Change::create("b", FileType::file()),
                Change::create("c", FileType::file())
            ]
        );
        // all deleted
        check_mock_diff!(
            [("a", 1, 0), ("b", 2, 0), ("c", 3, 0)],
            [],
            [
                Change::delete("a", FileType::file()),
                Change::delete("b", FileType::file()),
                Change::delete("c", FileType::file())
            ]
        );
        // both empty
        check_mock_diff!([], [], []);
    }

    /// A file id is reused by a file with a differen type
    #[test]
    fn file_id_reuse() {
        let old = StatSnapshot::mock([("a", 1, 0)]);
        let new = StatSnapshot::mock_full([("a", 1, 100, 0, FileType::dir())], true);
        check_diff!(
            old,
            new,
            [
                Change::delete("a", FileType::file()),
                Change::create("a", FileType::dir())
            ],
            true
        );
    }

    /// A file id is reused by a file with the same content.
    /// Without birth time, it is indistinguishable from a rename.
    #[test]
    fn birth_time_blocks_file_id_reuse() {
        check_mock_birth_diff!(
            [("a", 1, 100)],
            [("b", 1, 200)],
            [
                Change::delete("a", FileType::file()),
                Change::create("b", FileType::file())
            ]
        );
        // A real rename should still be detectable.
        check_mock_birth_diff!(
            [("a", 1, 100)],
            [("b", 1, 100)],
            [Change::rename("a", "b", false)]
        );
        // Replaced in place with a reused file ID - should still be a modification anyway.
        check_mock_birth_diff!([("a", 1, 100)], [("a", 1, 200)], [Change::modify("a")]);
    }

    /// On some platforms/file systems, birth time is not recorded.
    /// This ensures their behavior is consistent.
    #[test]
    fn no_birth_time() {
        let old = StatSnapshot::mock_full([("a", 1, 100, 0, FileType::file())], false);
        let new = StatSnapshot::mock_full([("b", 1, 200, 0, FileType::file())], false);
        check_diff!(old, new, [Change::rename("a", "b", false)]);

        let old = StatSnapshot::mock_full([("a", 1, 100, 0, FileType::file())], true);
        let new = StatSnapshot::mock_full([("b", 1, 200, 0, FileType::file())], false);
        check_diff!(old, new, [Change::rename("a", "b", false)]);

        let old = StatSnapshot::mock_full([("a", 1, 100, 0, FileType::file())], false);
        let new = StatSnapshot::mock_full([("b", 1, 200, 0, FileType::file())], true);
        check_diff!(old, new, [Change::rename("a", "b", false)]);
    }

    #[test]
    fn subtree() {
        let paths = [
            "a", "a/b", "a/b 2", "a b", "a-b", "a0", "b", "c", "c/d", "c/d/e",
        ];
        let snapshot = StatSnapshot::mock_paths(paths, true);

        // The ordered paths should be the same as our input.
        assert_eq!(snapshot.entry_paths(), paths);
        assert_eq!(snapshot.subtree(&to_path_buf("")), Range::from(0..10));
        assert_eq!(snapshot.subtree(&to_path_buf("a")), Range::from(0..3));
        assert_eq!(snapshot.subtree(&to_path_buf("a/b")), Range::from(1..2));
        assert_eq!(snapshot.subtree(&to_path_buf("b")), Range::from(6..7));
        assert_eq!(snapshot.subtree(&to_path_buf("c")), Range::from(7..10));
        assert_eq!(snapshot.subtree(&to_path_buf("c/d")), Range::from(8..10));
        assert!(snapshot.subtree(&to_path_buf("d")).is_empty());
    }

    #[test]
    fn replace_subtree() {
        let paths = ["a", "a/b", "a b", "b"];
        let snapshot = StatSnapshot::mock_paths(paths, true);
        assert_eq!(snapshot.entry_paths(), paths);

        for (root, new_entries, expected, new_snapshot) in [
            // modify
            (
                "a",
                vec!["a", "a/c", "a/d"],
                vec!["a", "a/b"],
                vec!["a", "a/c", "a/d", "a b", "b"],
            ),
            // delete
            ("a", vec![], vec!["a", "a/b"], vec!["a b", "b"]),
            // create in the middle
            (
                "a/c",
                vec!["a/c"],
                vec![],
                vec!["a", "a/b", "a/c", "a b", "b"],
            ),
            // create at the end
            ("c", vec!["c"], vec![], vec!["a", "a/b", "a b", "b", "c"]),
            // replace root
            ("", vec!["x"], vec!["a", "a/b", "a b", "b"], vec!["x"]),
        ] {
            let mut snapshot = snapshot.clone();

            let actual = snapshot.replace_subtree(
                &to_path_buf(root),
                new_entries
                    .iter()
                    .enumerate()
                    .map(|(i, p)| StatEntry::mock(p, i as u64 + 10, true)),
            );
            assert_eq!(entry_paths(&actual), expected);
            assert_eq!(snapshot.entry_paths(), new_snapshot);
        }
    }

    // --- Tests on a real directory ---

    #[test]
    fn checkpoint_example() {
        let root = TestDir::new();
        let (dir, path) = (root.dir(), root.path());
        example_setup(dir).unwrap();
        let checkpoint0 = StatSnapshot::capture_without_racy(path).unwrap();
        make_changes(dir, EXAMPLE_CHANGES.iter()).unwrap();
        let checkpoint1 = StatSnapshot::capture_without_racy(path).unwrap();
        check_diff!(
            checkpoint0,
            checkpoint1.clone(),
            // For stat checkpoint, the changes should be aggregated
            [
                Change::create("some_file", FileType::file()),
                Change::rename("existing_file", "renamed_file", true),
                Change::delete("existing_dir/existing_file2", FileType::file()),
                Change::delete("existing_dir", FileType::dir()),
                Change::create("some_dir", FileType::dir()),
                Change::create("some_dir/new_file", FileType::file()),
            ],
            true
        );

        // Nothing changes without any operations
        let checkpoint2 = StatSnapshot::capture_without_racy(path).unwrap();
        check_diff!(checkpoint1, checkpoint2, []);
    }

    #[test]
    fn clone_diff_iter() {
        let root = TestDir::new();
        let (dir, path) = (root.dir(), root.path());
        example_setup(dir).unwrap();
        let checkpoint0 = Arc::from(StatSnapshot::capture_without_racy(path).unwrap());
        make_changes(dir, EXAMPLE_CHANGES.iter()).unwrap();
        let checkpoint1 = Arc::from(StatSnapshot::capture_without_racy(path).unwrap());

        let iter = StatSnapshot::diff(checkpoint0.clone(), checkpoint1.clone()).unwrap();
        let expected = collect_changes(iter);
        assert!(!expected.is_empty());

        for i in 0..expected.len() {
            let mut iter = StatSnapshot::diff(checkpoint0.clone(), checkpoint1.clone()).unwrap();
            let head = collect_changes((&mut iter).take(i));
            assert_eq!(head.len(), i);
            let tail = collect_changes(iter.clone());
            drop(iter);
            assert_eq!([head, tail].concat(), expected);
        }
    }

    // --- Smoke tests for some edge cases ---

    #[test]
    fn smoke_hard_link() {
        let root = TestDir::new();
        let (dir, path) = (root.dir(), root.path());
        create_file(dir, "a").unwrap();
        dir.hard_link("a", dir, "b").unwrap();
        let checkpoint0 = StatSnapshot::capture_without_racy(path).unwrap();
        dir.rename("b", dir, "c").unwrap();
        let checkpoint1 = StatSnapshot::capture_without_racy(path).unwrap();
        // The ctime of `a` could be changed too, so there might be a false alarm of `Modified("a")`
        let changes = collect_changes(
            StatSnapshot::diff(Arc::new(checkpoint0), Arc::new(checkpoint1)).unwrap(),
        )
        .into_iter()
        .filter(|c| c != &Change::modify("a"));
        check_changes(changes, [Change::rename("b", "c", false)], false);
    }

    #[test]
    fn smoke_atomic_save() {
        let root = TestDir::new();
        let (dir, path) = (root.dir(), root.path());
        create_file(dir, "a").unwrap();
        let checkpoint0 = StatSnapshot::capture_without_racy(path).unwrap();
        modify_file(dir, "a").unwrap();
        dir.copy("a", dir, "a.tmp").unwrap();
        dir.remove_file("a").unwrap();
        dir.rename("a.tmp", dir, "a").unwrap();
        let checkpoint1 = StatSnapshot::capture_without_racy(path).unwrap();
        check_diff!(checkpoint0, checkpoint1, [Change::modify("a")]);
    }

    #[test]
    fn smoke_rename_over_existing() {
        let root = TestDir::new();
        let (dir, path) = (root.dir(), root.path());
        create_file(dir, "a").unwrap();
        create_file(dir, "b").unwrap();
        let checkpoint0 = StatSnapshot::capture_without_racy(path).unwrap();
        dir.rename("b", dir, "a").unwrap();
        let checkpoint1 = StatSnapshot::capture_without_racy(path).unwrap();
        check_diff!(
            checkpoint0,
            checkpoint1,
            [
                Change::delete("a", FileType::file()),
                Change::rename("b", "a", false),
            ],
            true
        );
    }

    #[test]
    fn birth_time_availability_is_stable() {
        let root = TestDir::new();
        let (dir, path) = (root.dir(), root.path());
        example_setup(dir).unwrap();
        let checkpoint0 = StatSnapshot::capture_without_racy(path).unwrap();
        make_changes(dir, EXAMPLE_CHANGES.iter()).unwrap();
        let checkpoint1 = StatSnapshot::capture_without_racy(path).unwrap();
        assert_eq!(checkpoint0.has_birth_time, checkpoint1.has_birth_time);
        if checkpoint0.has_birth_time {
            assert!(
                checkpoint0
                    .entries
                    .iter()
                    .any(|e| e.birth_time != RawTimestamp::UNKNOWN),
                "has_birth_time is set but every entry reported UNKNOWN"
            );
        }
    }

    #[test]
    fn modify_through_hard_link() {
        let root = TestDir::new();
        let (dir, path) = (root.dir(), root.path());
        create_file(dir, "a").unwrap();
        dir.hard_link("a", dir, "b").unwrap();
        let checkpoint0 = StatSnapshot::capture_without_racy(path).unwrap();
        modify_file(dir, "b").unwrap();
        let checkpoint1 = StatSnapshot::capture_without_racy(path).unwrap();
        check_diff!(
            checkpoint0,
            checkpoint1,
            [Change::modify("a"), Change::modify("b")]
        );
    }

    #[test]
    fn modify_without_closing() {
        let root = TestDir::new();
        let (dir, path) = (root.dir(), root.path());
        create_file(dir, "a").unwrap();
        let checkpoint0 = StatSnapshot::capture_without_racy(path).unwrap();
        let checkpoint1 = {
            // The file is only closed after the second snapshot is taken.
            let mut file = std::fs::File::options()
                .append(true)
                .open(path.join("a"))
                .unwrap();
            file.write_all(b"something").unwrap();
            StatSnapshot::capture_without_racy(path).unwrap()
        };
        check_diff!(checkpoint0, checkpoint1, [Change::modify("a")]);
    }

    // --- Racy entries ---

    #[test]
    fn racy_mock() {
        // mtime of mock entries is 0
        let mut old = StatSnapshot::mock([("a", 1, 0), ("b", 2, 0)]);
        let new = StatSnapshot::mock([("a", 1, 0), ("c", 2, 0)]);
        check_diff!(old.clone(), new.clone(), [Change::rename("b", "c", false)]);
        old.racy_threshold = RawTimestamp::mock(0);
        check_diff!(
            old,
            new,
            [Change::modify("a"), Change::rename("b", "c", true)]
        );
    }

    #[test]
    fn racy_real_dir() {
        let root = TestDir::new();
        let (dir, path) = (root.dir(), root.path());
        create_file(dir, "a").unwrap();
        let mtime = SystemTime::now() + Duration::from_secs(3600);
        std::fs::File::options()
            .write(true)
            .open(path.join("a"))
            .unwrap()
            .set_modified(mtime)
            .unwrap();
        let checkpoint0 = StatSnapshot::capture(path).unwrap();
        // `From<SystemTime>` agrees with the backend
        assert_eq!(checkpoint0.entries[0].modification_time, mtime.into());
        let checkpoint1 = StatSnapshot::capture(path).unwrap();
        check_diff!(checkpoint0, checkpoint1.clone(), [Change::modify("a")]);

        // ctime can't be set, so use a threshold later than all timestamps instead
        let threshold = mtime + Duration::from_secs(1);
        let checkpoint0 = StatSnapshot::capture_inner(path, threshold.into()).unwrap();
        check_diff!(checkpoint0, checkpoint1, []);
    }

    // --- Change time ---

    #[test]
    fn change_time_mock() {
        let old = StatSnapshot::mock([("a", 1, 0), ("b", 2, 0)]);
        let mut new = StatSnapshot::mock([("a", 1, 0), ("c", 2, 0)]);
        for entry in &mut new.entries {
            entry.change_time = RawTimestamp::mock(1);
        }
        // ctime is ignored for renaming
        check_diff!(
            old,
            new,
            [Change::modify("a"), Change::rename("b", "c", false)]
        );
    }

    /// Like `cp -p`: same size and mtime, only ctime changes.
    #[test]
    fn change_time_real_dir() {
        let root = TestDir::new();
        let (dir, path) = (root.dir(), root.path());
        dir.write("a", "aaaa").unwrap();
        let checkpoint0 = StatSnapshot::capture_without_racy(path).unwrap();
        // Move past the timestamp granularity
        std::thread::sleep(Duration::from_millis(50));
        let mtime = std::fs::metadata(path.join("a"))
            .unwrap()
            .modified()
            .unwrap();
        dir.write("a", "bbbb").unwrap();
        std::fs::File::options()
            .write(true)
            .open(path.join("a"))
            .unwrap()
            .set_modified(mtime)
            .unwrap();
        let checkpoint1 = StatSnapshot::capture_without_racy(path).unwrap();
        let mtime_of = |c: &StatSnapshot| c.entries[0].modification_time;
        assert_eq!(mtime_of(&checkpoint0), mtime_of(&checkpoint1));
        check_diff!(checkpoint0, checkpoint1, [Change::modify("a")]);
    }
}
