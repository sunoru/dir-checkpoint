use std::{
    os::windows::io::OwnedHandle,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use cap_std::{ambient_authority, fs::Dir};

use crate::{
    Checkpoint, Error, Result, Watcher, WatcherEvent,
    backend::{
        CheckpointInner, FileId,
        scan::FileTree,
        windows::{
            checkpoint::{VolumePath, ensure_journal, get_volume, open_volume, query_journal},
            replay::{Replayer, TypeSource},
            utils::DirExt,
        },
    },
    diff::UnknownReason,
    watcher::Stop,
};

/// How often the journal is polled while nothing is happening.
const DEFAULT_POLL_INTERVAL: Duration = Duration::from_millis(100);

/// A watcher, which on Windows is a cursor into the USN journal of the volume plus the tree the
/// records are replayed onto.
#[derive(Debug)]
pub(crate) struct WatcherInner {
    path: PathBuf,
    volume_path: VolumePath,
    volume_handle: Arc<OwnedHandle>,
    usn_journal_id: u64,
    replayer: Replayer,
    /// An event to hand out before the journal is read, used for the desync that
    /// [`WatcherInner::open_since`] may start with.
    queued: Option<WatcherEvent>,
    stop: Arc<Stop>,
    poll_interval: Duration,
    /// Set once the journal can no longer be read at all.
    finished: bool,
}

impl WatcherInner {
    pub(crate) fn open(path: impl AsRef<Path>) -> Result<Self> {
        open_watcher(path.as_ref(), true, None)
    }

    pub(crate) fn open_since(path: impl AsRef<Path>, since: &Checkpoint) -> Result<Self> {
        open_watcher(path.as_ref(), true, Some(since))
    }

    /// A checkpoint at the point of the journal the caller has been told about.
    ///
    /// The tree is the one the watcher has been maintaining all along, so nothing is scanned.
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

    pub(crate) fn stop(&self) -> Arc<Stop> {
        self.stop.clone()
    }

    pub(crate) fn set_poll_interval(&mut self, interval: Duration) {
        self.poll_interval = interval;
    }

    /// Rescans the directory and restarts the stream from the current end of the journal.
    ///
    /// The changes that happened in between are lost by definition, which is why this only runs
    /// after the journal has already told us it can no longer answer for our cursor.
    fn restart(&mut self) -> Result<()> {
        let (journal, _) =
            query_journal(&self.volume_handle).map_err(|e| Error::windows_io(&self.path, e))?;
        let tree = FileTree::scan(&self.path)?;
        self.usn_journal_id = journal.UsnJournalID;
        self.replayer = Replayer::new(
            self.volume_handle.clone(),
            self.volume_path.clone(),
            journal.UsnJournalID,
            journal.NextUsn,
            tree,
            TypeSource::Live,
        );
        Ok(())
    }
}

impl Watcher {
    /// Opens a watcher on the directory at `path` only if the USN journal exists.
    ///
    /// Unlike [`Watcher::open`], this never creates the journal, so it leaves the volume alone.
    /// The changes are reported from this moment on; there is no `_since` counterpart because a
    /// checkpoint to resume from can only have been taken while the journal existed.
    ///
    /// # Errors
    /// This function requires admin privileges because it needs to open the volume to access the
    /// USN journal.
    pub fn open_if_journal_exists(path: impl AsRef<Path>) -> Result<Self> {
        Ok(Watcher {
            inner: open_watcher(path.as_ref(), false, None)?,
        })
    }
}

fn open_watcher(
    path: &Path,
    may_create_journal: bool,
    since: Option<&Checkpoint>,
) -> Result<WatcherInner> {
    // A watcher outlives the working directory it was created in, so the path is made absolute
    // once here rather than resolved again on every scan.
    let path = std::path::absolute(path).map_err(|e| Error::io(path, e))?;

    let volume_path = get_volume(&path).map_err(|e| Error::windows_io(&path, e))?;
    let volume_handle =
        open_volume(&volume_path, may_create_journal).map_err(|e| Error::windows_io(&path, e))?;
    // This is also where a volume without a usable journal is rejected, so that a watcher that was
    // handed out can be relied on afterwards.
    let journal = ensure_journal(&volume_handle, &path, may_create_journal)?;
    // The write access was only needed to create the journal; don't hold on to it.
    let volume_handle = Arc::new(if may_create_journal {
        open_volume(&volume_path, false).map_err(|e| Error::windows_io(&path, e))?
    } else {
        volume_handle
    });

    // `journal` was read before anything is scanned, so that a change racing with the scan below
    // is replayed (and possibly reported twice) rather than dropped.
    let root_id = read_root_id(&path)?;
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
        Some(since) if desynced.is_none() => (since.inner.next_usn, since.inner.file_tree.clone()),
        _ => (journal.NextUsn, FileTree::scan(&path)?),
    };

    Ok(WatcherInner {
        path,
        replayer: Replayer::new(
            volume_handle.clone(),
            volume_path.clone(),
            journal.UsnJournalID,
            start_usn,
            tree,
            TypeSource::Live,
        ),
        volume_path,
        volume_handle,
        usn_journal_id: journal.UsnJournalID,
        queued: desynced.map(|reason| WatcherEvent::Desynced { reason }),
        stop: Arc::new(Stop::default()),
        poll_interval: DEFAULT_POLL_INTERVAL,
        finished: false,
    })
}

fn read_root_id(path: &Path) -> Result<FileId> {
    let dir = Dir::open_ambient_dir(path, ambient_authority()).map_err(|e| Error::io(path, e))?;
    FileId::read_dir_handle(dir.raw_handle()).map_err(|e| Error::windows_io(path, e))
}

impl Iterator for WatcherInner {
    type Item = Result<WatcherEvent>;

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            if let Some(event) = self.queued.take() {
                return Some(Ok(event));
            }
            if self.finished || self.stop.is_stopped() {
                return None;
            }
            match self.replayer.next_change(None) {
                Some(Ok(change)) => return Some(Ok(WatcherEvent::Change(change))),
                Some(Err(err)) => {
                    let Some(reason) = desync_reason(&err) else {
                        self.finished = true;
                        return Some(Err(err));
                    };
                    // The journal moved on without us. Pick the directory back up so that the
                    // caller only has to deal with the gap, not with restarting the watch.
                    return Some(match self.restart() {
                        Ok(()) => Ok(WatcherEvent::Desynced { reason }),
                        Err(err) => {
                            self.finished = true;
                            Err(err)
                        }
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

    use std::{ops::ControlFlow, sync::mpsc};

    use crate::{
        Change, ChangeKind, FileType,
        test_utils::{TestDir, create_dir, create_file, modify_file, rename_file},
    };

    /// Drains the watcher until it has produced `expected` events, or until it gives up.
    fn collect(watcher: &mut Watcher, expected: usize) -> Vec<WatcherEvent> {
        let stopper = watcher.stopper();
        // The watcher blocks between polls, so a timer is what ends the collection if the changes
        // never show up.
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_secs(2));
            stopper.stop();
        });
        let mut events = Vec::new();
        for event in watcher.by_ref() {
            events.push(event.unwrap());
            if events.len() >= expected {
                break;
            }
        }
        events
    }

    fn changes(events: Vec<WatcherEvent>) -> Vec<Change> {
        events
            .into_iter()
            .map(|event| match event {
                WatcherEvent::Change(change) => change,
                other => panic!("unexpected event: {other:?}"),
            })
            .collect()
    }

    #[test]
    #[ignore = "requires admin privileges"]
    fn reports_changes_as_they_happen() {
        let root = TestDir::new();
        create_dir(root.dir(), "existing_dir").unwrap();

        let mut watcher = Watcher::open(root.path()).unwrap();

        create_file(root.dir(), "some_file").unwrap();
        modify_file(root.dir(), "some_file").unwrap();
        rename_file(root.dir(), "some_file", "renamed_file").unwrap();

        assert_eq!(
            changes(collect(&mut watcher, 3)),
            vec![
                Change::create("some_file", FileType::file()),
                Change::modify("some_file"),
                Change::rename("some_file", "renamed_file", false),
            ]
        );
    }

    #[test]
    #[ignore = "requires admin privileges"]
    fn open_since_replays_what_was_missed() {
        let root = TestDir::new();
        let checkpoint = Checkpoint::capture(root.path()).unwrap();

        // Happens while nothing is watching.
        create_file(root.dir(), "some_file").unwrap();

        let mut watcher = Watcher::open_since(root.path(), &checkpoint).unwrap();
        assert_eq!(
            changes(collect(&mut watcher, 1)),
            vec![Change::create("some_file", FileType::file())]
        );
    }

    #[test]
    #[ignore = "requires admin privileges"]
    fn checkpoint_resumes_without_losing_changes() {
        let root = TestDir::new();

        let mut watcher = Watcher::open(root.path()).unwrap();
        create_file(root.dir(), "first").unwrap();
        assert_eq!(
            changes(collect(&mut watcher, 1)),
            vec![Change::create("first", FileType::file())]
        );

        // Take over from where the first watcher stopped.
        let resume = watcher.checkpoint();
        drop(watcher);
        create_file(root.dir(), "second").unwrap();

        let mut watcher = Watcher::open_since(root.path(), &resume).unwrap();
        assert_eq!(
            changes(collect(&mut watcher, 1)),
            vec![Change::create("second", FileType::file())]
        );
    }

    #[test]
    #[ignore = "requires admin privileges"]
    fn stopper_ends_the_iteration() {
        let root = TestDir::new();
        let watcher = Watcher::open(root.path()).unwrap();
        let stopper = watcher.stopper();

        let handle = std::thread::spawn(move || watcher.count());
        stopper.stop();
        assert_eq!(handle.join().unwrap(), 0);
    }

    #[test]
    #[ignore = "requires admin privileges"]
    fn spawn_runs_the_handler_and_hands_the_checkpoint_back() {
        let root = TestDir::new();
        let (tx, rx) = mpsc::channel();
        let handle = Watcher::open(root.path()).unwrap().spawn(move |event| {
            let _ = tx.send(event.unwrap());
            ControlFlow::Continue(())
        });

        create_file(root.dir(), "some_file").unwrap();
        let event = rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(
            event,
            WatcherEvent::Change(Change::create("some_file", FileType::file()))
        );

        // The handler has seen everything the watcher produced, so this is exact.
        let resume = handle.stop().unwrap();
        create_file(root.dir(), "after").unwrap();

        let mut watcher = Watcher::open_since(root.path(), &resume).unwrap();
        assert_eq!(
            changes(collect(&mut watcher, 1)),
            vec![Change::create("after", FileType::file())]
        );
    }

    #[test]
    #[ignore = "requires admin privileges"]
    fn a_directory_that_moves_out_of_the_root_is_a_deletion() {
        let root = TestDir::new();
        let outside = TestDir::new();
        create_dir(root.dir(), "moving").unwrap();

        let mut watcher = Watcher::open(root.path()).unwrap();

        root.dir().rename("moving", outside.dir(), "moved").unwrap();

        let changes = changes(collect(&mut watcher, 1));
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
