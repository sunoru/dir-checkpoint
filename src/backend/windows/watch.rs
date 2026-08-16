use std::{
    os::windows::io::OwnedHandle,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use cap_std::{ambient_authority, fs::Dir};
use windows::Win32::System::Ioctl::USN_JOURNAL_DATA_V1;

use crate::{
    Checkpoint, Diff, Error, Result, Watcher,
    backend::{
        CheckpointInner, FileId,
        scan::FileTree,
        types::DirExt,
        windows::{
            VolumePath, ensure_journal, get_volume, open_volume, query_journal,
            replay::{Journal, Replay, Replayer, TypeSource},
        },
    },
    diff::UnknownReason,
    watcher::{Event, Stop, Watch},
};

/// How often the journal is polled while nothing is happening.
const DEFAULT_POLL_INTERVAL: Duration = Duration::from_millis(100);

#[derive(Debug)]
pub(crate) struct WatcherInner {
    volume_path: VolumePath,
    volume_handle: Arc<OwnedHandle>,
}

impl Watcher {
    /// Opens a watcher on the directory at `path`.
    ///
    /// The volume that holds `path` is opened once here and reused by every later call, so the
    /// privileges and the state of the USN journal are checked up front rather than on each
    /// capture.
    ///
    /// If the USN journal does not exist, it will be automatically created. This is a persistent
    /// operation on the volume and may affect other software that interacts with it.
    /// See [`Watcher::open_if_journal_exists`] if you want to avoid such behavior.
    ///
    /// # Errors
    /// This function requires admin privileges because it needs to open the volume to access the
    /// USN journal.
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        open_watcher(path.as_ref(), true)
    }

    /// Opens a watcher on the directory at `path` only if the USN journal exists.
    ///
    /// # Errors
    /// This function requires admin privileges because it needs to open the volume to access the
    /// USN journal.
    pub fn open_if_journal_exists(path: impl AsRef<Path>) -> Result<Self> {
        open_watcher(path.as_ref(), false)
    }

    /// Captures a checkpoint of the watched directory.
    ///
    /// This scans the directory, so it costs the same as [`Checkpoint::capture`]. A watch that is
    /// already running can hand one out without scanning, see [`Watch::checkpoint`].
    pub fn checkpoint(&self) -> Result<Checkpoint> {
        let journal = self.query_journal()?;
        Ok(Checkpoint {
            inner: Arc::new(CheckpointInner {
                usn_journal_id: journal.UsnJournalID,
                next_usn: journal.NextUsn,
                volume_path: self.inner.volume_path.clone(),
                // The journal is queried first so that anything that happens during the scan is
                // replayed later instead of being lost.
                file_tree: FileTree::scan(&self.path)?,
            }),
        })
    }

    /// The changes between `since` and now.
    pub fn diff(&self, since: &Checkpoint) -> Result<Diff> {
        self.checkpoint()?.diff(since)
    }

    /// Streams the changes that happen from now on.
    pub fn watch(&self) -> Result<Watch> {
        self.start_watch(None)
    }

    /// Streams the changes that happened since `since`, and then the ones that keep happening.
    ///
    /// Unlike [`Watcher::watch`], nothing is missed between the moment `since` was taken and the
    /// moment the watch starts, which is what makes a watch resumable across restarts: persist
    /// [`Watch::checkpoint`] and hand it back here.
    ///
    /// If the journal can no longer reach back to `since`, the directory is rescanned and the
    /// first event is [`Event::Desynced`] instead of an error.
    pub fn watch_since(&self, since: &Checkpoint) -> Result<Watch> {
        self.start_watch(Some(since))
    }

    fn query_journal(&self) -> Result<USN_JOURNAL_DATA_V1> {
        let (journal, _) = query_journal(&self.inner.volume_handle)
            .map_err(|e| Error::windows_io(&self.path, e))?;
        Ok(journal)
    }

    fn start_watch(&self, since: Option<&Checkpoint>) -> Result<Watch> {
        // Queried before anything is scanned, so that a change racing with the scan is replayed
        // (and possibly reported twice) rather than dropped.
        let journal = self.query_journal()?;
        let root_id = read_root_id(&self.path)?;

        let desynced = match since {
            None => None,
            Some(since) => {
                let since = &since.inner;
                if since.file_tree.root_id() != root_id {
                    return Err(Error::RootMismatch);
                }
                if since.usn_journal_id != journal.UsnJournalID {
                    // The journal was deleted and recreated, so its ids mean nothing to us.
                    Some(UnknownReason::JournalIdMismatch)
                } else if journal.FirstUsn > since.next_usn {
                    // The records we would have to replay have already been overwritten.
                    Some(UnknownReason::JournalTruncated)
                } else if since.next_usn > journal.NextUsn {
                    return Err(Error::CheckpointOutofOrder);
                } else {
                    None
                }
            }
        };

        let (start_usn, tree) = match since {
            Some(since) if desynced.is_none() => {
                (since.inner.next_usn, since.inner.file_tree.clone())
            }
            _ => (journal.NextUsn, FileTree::scan(&self.path)?),
        };

        Ok(Watch {
            inner: WatchIter::new(
                self,
                journal.UsnJournalID,
                start_usn,
                tree,
                desynced.map(|reason| Event::Desynced { reason }),
            ),
        })
    }
}

fn open_watcher(path: &Path, may_create_journal: bool) -> Result<Watcher> {
    // A watcher outlives the working directory it was created in, so the path is made absolute
    // once here rather than resolved again on every scan.
    let path = std::path::absolute(path).map_err(|e| Error::io(path, e))?;

    let volume_path = get_volume(&path).map_err(|e| Error::windows_io(&path, e))?;
    let volume_handle =
        open_volume(&volume_path, may_create_journal).map_err(|e| Error::windows_io(&path, e))?;
    // Not for its result: this is where a volume without a usable journal is rejected, so that a
    // watcher that was handed out can be relied on afterwards.
    ensure_journal(&volume_handle, &path, may_create_journal)?;
    // The write access was only needed to create the journal; don't hold on to it.
    let volume_handle = if may_create_journal {
        open_volume(&volume_path, false).map_err(|e| Error::windows_io(&path, e))?
    } else {
        volume_handle
    };

    Ok(Watcher {
        path,
        inner: WatcherInner {
            volume_path,
            volume_handle: Arc::new(volume_handle),
        },
    })
}

fn read_root_id(path: &Path) -> Result<FileId> {
    let dir = Dir::open_ambient_dir(path, ambient_authority()).map_err(|e| Error::io(path, e))?;
    FileId::read_dir_handle(dir.raw_handle()).map_err(|e| Error::windows_io(path, e))
}

fn new_replayer(
    volume_handle: Arc<OwnedHandle>,
    volume_path: VolumePath,
    usn_journal_id: u64,
    start_usn: i64,
    tree: FileTree,
) -> Replayer {
    let volume_serial_number = tree.volume_serial_number();
    Replayer::new(
        Journal::new(volume_handle, volume_path, usn_journal_id, start_usn),
        Replay::new(tree, TypeSource::Live),
        volume_serial_number,
    )
}

/// Streams the journal as it grows.
#[derive(Debug)]
pub(crate) struct WatchIter {
    replayer: Replayer,
    volume_handle: Arc<OwnedHandle>,
    volume_path: VolumePath,
    path: PathBuf,
    usn_journal_id: u64,
    /// An event to hand out before the journal is read, used for the desync a
    /// [`Watcher::watch_since`] may start with.
    queued: Option<Event>,
    stop: Arc<Stop>,
    poll_interval: Duration,
    /// Set once the journal can no longer be trusted or read; only [`WatchIter::resync`] clears it.
    finished: bool,
}

impl WatchIter {
    fn new(
        watcher: &Watcher,
        usn_journal_id: u64,
        start_usn: i64,
        tree: FileTree,
        queued: Option<Event>,
    ) -> Self {
        let volume_handle = watcher.inner.volume_handle.clone();
        let volume_path = watcher.inner.volume_path.clone();
        Self {
            replayer: new_replayer(
                volume_handle.clone(),
                volume_path.clone(),
                usn_journal_id,
                start_usn,
                tree,
            ),
            volume_handle,
            volume_path,
            path: watcher.path.clone(),
            usn_journal_id,
            queued,
            stop: Arc::new(Stop::default()),
            poll_interval: DEFAULT_POLL_INTERVAL,
            finished: false,
        }
    }

    /// A checkpoint at the point of the journal the caller has been told about.
    ///
    /// The tree is the one the watch has been maintaining all along, so unlike
    /// [`Watcher::checkpoint`] this does not scan anything.
    pub(crate) fn checkpoint(&self) -> Checkpoint {
        Checkpoint {
            inner: Arc::new(CheckpointInner {
                usn_journal_id: self.usn_journal_id,
                next_usn: self.replayer.safe_usn(),
                volume_path: self.volume_path.clone(),
                file_tree: self.replayer.tree().clone(),
            }),
        }
    }

    /// Rescans the directory and restarts the stream from the current end of the journal.
    ///
    /// The changes that happened in between are lost by definition, which is why this is only
    /// worth doing after an [`Event::Desynced`].
    pub(crate) fn resync(&mut self) -> Result<()> {
        let (journal, _) =
            query_journal(&self.volume_handle).map_err(|e| Error::windows_io(&self.path, e))?;
        let tree = FileTree::scan(&self.path)?;
        self.usn_journal_id = journal.UsnJournalID;
        self.replayer = new_replayer(
            self.volume_handle.clone(),
            self.volume_path.clone(),
            journal.UsnJournalID,
            journal.NextUsn,
            tree,
        );
        self.queued = None;
        self.finished = false;
        Ok(())
    }

    pub(crate) fn stop(&self) -> Arc<Stop> {
        self.stop.clone()
    }

    pub(crate) fn set_poll_interval(&mut self, interval: Duration) {
        self.poll_interval = interval;
    }
}

impl Iterator for WatchIter {
    type Item = Result<Event>;

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            if let Some(event) = self.queued.take() {
                return Some(Ok(event));
            }
            if self.finished || self.stop.is_stopped() {
                return None;
            }
            match self.replayer.next_change(None) {
                Some(Ok(change)) => return Some(Ok(Event::Change(change))),
                Some(Err(err)) => {
                    self.finished = true;
                    return Some(match desync_reason(&err) {
                        Some(reason) => Ok(Event::Desynced { reason }),
                        None => Err(err),
                    });
                }
                None => {
                    // The journal has been read to its end. Close the coalescing window so that a
                    // file that is written to again while it stays open is reported again.
                    self.replayer.end_of_batch();
                    if !self.stop.wait(self.poll_interval) {
                        return None;
                    }
                }
            }
        }
    }
}

/// Whether an error means "the journal moved on without us" rather than a real failure.
fn desync_reason(err: &Error) -> Option<UnknownReason> {
    match err {
        Error::JournalTruncated => Some(UnknownReason::JournalTruncated),
        Error::JournalNotAvailable => Some(UnknownReason::JournalIdMismatch),
        _ => None,
    }
}

/// These require admin privileges like the rest of the backend, so they are ignored by default.
/// Run them manually with `cargo test -- --ignored` in an admin session.
#[cfg(test)]
mod tests {
    use super::*;

    use crate::{
        Change, ChangeKind, FileType,
        test_utils::{TestDir, create_dir, create_file, modify_file, rename_file},
    };

    /// Drains the watch until it has produced `expected` events, or until it gives up.
    fn collect(watch: &mut Watch, expected: usize) -> Vec<Event> {
        let stopper = watch.stopper();
        // The watch blocks between polls, so a timer is what ends the collection if the changes
        // never show up.
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_secs(2));
            stopper.stop();
        });
        let mut events = Vec::new();
        for event in watch.by_ref() {
            events.push(event.unwrap());
            if events.len() >= expected {
                break;
            }
        }
        events
    }

    fn changes(events: Vec<Event>) -> Vec<Change> {
        events
            .into_iter()
            .map(|event| match event {
                Event::Change(change) => change,
                other => panic!("unexpected event: {other:?}"),
            })
            .collect()
    }

    #[test]
    #[ignore = "requires admin privileges"]
    fn watch_reports_changes_as_they_happen() {
        let root = TestDir::new();
        create_dir(root.dir(), "existing_dir").unwrap();

        let watcher = Watcher::open(root.path()).unwrap();
        let mut watch = watcher.watch().unwrap();

        create_file(root.dir(), "some_file").unwrap();
        modify_file(root.dir(), "some_file").unwrap();
        rename_file(root.dir(), "some_file", "renamed_file").unwrap();

        assert_eq!(
            changes(collect(&mut watch, 3)),
            vec![
                Change::create("some_file", FileType::file()),
                Change::modify("some_file"),
                Change::rename("some_file", "renamed_file", false),
            ]
        );
    }

    #[test]
    #[ignore = "requires admin privileges"]
    fn watch_since_replays_what_was_missed() {
        let root = TestDir::new();
        let watcher = Watcher::open(root.path()).unwrap();
        let checkpoint = watcher.checkpoint().unwrap();

        // Happens while nothing is watching.
        create_file(root.dir(), "some_file").unwrap();

        let mut watch = watcher.watch_since(&checkpoint).unwrap();
        assert_eq!(
            changes(collect(&mut watch, 1)),
            vec![Change::create("some_file", FileType::file())]
        );
    }

    #[test]
    #[ignore = "requires admin privileges"]
    fn watch_checkpoint_resumes_without_losing_changes() {
        let root = TestDir::new();
        let watcher = Watcher::open(root.path()).unwrap();

        let mut watch = watcher.watch().unwrap();
        create_file(root.dir(), "first").unwrap();
        assert_eq!(
            changes(collect(&mut watch, 1)),
            vec![Change::create("first", FileType::file())]
        );

        // Take over from where the first watch stopped.
        let resume = watch.checkpoint();
        drop(watch);
        create_file(root.dir(), "second").unwrap();

        let mut watch = watcher.watch_since(&resume).unwrap();
        assert_eq!(
            changes(collect(&mut watch, 1)),
            vec![Change::create("second", FileType::file())]
        );
    }

    #[test]
    #[ignore = "requires admin privileges"]
    fn stopper_ends_the_iteration() {
        let root = TestDir::new();
        let watcher = Watcher::open(root.path()).unwrap();
        let watch = watcher.watch().unwrap();
        let stopper = watch.stopper();

        let handle = std::thread::spawn(move || watch.count());
        stopper.stop();
        assert_eq!(handle.join().unwrap(), 0);
    }

    #[test]
    #[ignore = "requires admin privileges"]
    fn a_directory_that_moves_out_of_the_root_is_a_deletion() {
        let root = TestDir::new();
        let outside = TestDir::new();
        create_dir(root.dir(), "moving").unwrap();

        let watcher = Watcher::open(root.path()).unwrap();
        let mut watch = watcher.watch().unwrap();

        root.dir().rename("moving", outside.dir(), "moved").unwrap();

        let changes = changes(collect(&mut watch, 1));
        assert!(
            matches!(
                changes.as_slice(),
                [Change {
                    kind: ChangeKind::Deleted { .. },
                    ..
                }]
            ),
            "unexpected changes: {changes:?}"
        );
    }
}
