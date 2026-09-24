use std::{os::windows::io::OwnedHandle, path::PathBuf, sync::Arc};

use crate::{
    Change, Diff, Error, ExactDiff, Result,
    backend::{
        CheckpointInner,
        windows::{
            checkpoint::{VolumePath, open_volume, query_journal},
            replay::{Replayer, TypeSource},
        },
    },
    diff::{ExactDiffInner, UnknownReason},
};

#[derive(Debug, Clone)]
pub(crate) struct DiffIter {
    replayer: Replayer,
    /// The final USN of the newer checkpoint.
    target_usn: i64,
    done: bool,
}

impl Iterator for DiffIter {
    type Item = Result<Change>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.done {
            return None;
        }
        match self.replayer.next_change(Some(self.target_usn)) {
            Some(Ok(change)) => Some(Ok(change)),
            Some(Err(err)) => {
                self.done = true;
                Some(Err(err))
            }
            None => {
                self.done = true;
                None
            }
        }
    }
}

fn validate_journal_data(
    volume_handle: &OwnedHandle,
    volume_path: &VolumePath,
    old_usn: i64,
    expected_journal_id: u64,
) -> Result<Option<UnknownReason>> {
    let (journal, _) = query_journal(volume_handle)
        .map_err(|e| Error::windows_io(PathBuf::from(volume_path), e))?;
    if journal.FirstUsn > old_usn {
        return Ok(Some(UnknownReason::JournalTruncated));
    }
    if journal.UsnJournalID != expected_journal_id {
        return Ok(Some(UnknownReason::JournalIdMismatch));
    }
    Ok(None)
}

pub(crate) fn diff(old: Arc<CheckpointInner>, new: Arc<CheckpointInner>) -> Result<Diff> {
    if new.usn_journal_id != old.usn_journal_id {
        return Ok(Diff::Unknown {
            reason: UnknownReason::JournalIdMismatch,
        });
    }
    if new.next_usn < old.next_usn {
        return Err(Error::CheckpointOutofOrder);
    }
    if new.file_tree.root_id() != old.file_tree.root_id() {
        return Err(Error::RootMismatch);
    }

    let volume_handle = Arc::new(
        open_volume(&new.volume_path, false)
            .map_err(|e| Error::windows_io(PathBuf::from(&new.volume_path), e))?,
    );
    if let Some(reason) = validate_journal_data(
        &volume_handle,
        &new.volume_path,
        old.next_usn,
        new.usn_journal_id,
    )? {
        return Ok(Diff::Unknown { reason });
    }

    let target_usn = new.next_usn;
    let replayer = Replayer::new(
        volume_handle,
        new.volume_path.clone(),
        new.usn_journal_id,
        old.next_usn,
        // The diff is replayed on top of the tree of the old checkpoint.
        old.file_tree.clone(),
        TypeSource::Checkpoint(new),
    );

    Ok(Diff::Exact(Box::new(ExactDiff(ExactDiffInner::Platform(
        DiffIter {
            replayer,
            target_usn,
            done: false,
        },
    )))))
}

/// Like the tests of the module above, these are ignored because they require admin privileges.
/// Run them manually with `cargo test -- --ignored` in an admin session.
#[cfg(test)]
mod tests {
    use super::*;

    use std::path::Path;

    use crate::{
        Checkpoint,
        test_utils::{
            EXAMPLE_CHANGES, Scenario, TestCheckpoint, example_setup, make_changes, run_scenario,
        },
    };

    impl TestCheckpoint for Checkpoint {
        fn capture(path: impl AsRef<Path>) -> Result<Self> {
            Checkpoint::capture(path)
        }

        fn diff(&self, since: &Self) -> Result<ExactDiff> {
            match Checkpoint::diff(self, since)? {
                Diff::Exact(diff) => Ok(*diff),
                Diff::Unknown { reason } => panic!("the diff should be exact, got {reason:?}"),
            }
        }
    }

    #[test]
    #[ignore = "requires admin privileges"]
    fn checkpoint_example() {
        run_scenario::<Checkpoint>(
            Scenario {
                setup: |dir| {
                    example_setup(dir).unwrap();
                },
                ops: |dir| {
                    make_changes(dir, EXAMPLE_CHANGES.iter()).unwrap();
                },
                // Unlike the stat checkpoint, the journal has every change one by one and in the
                // order they happened.
                expected_changes: EXAMPLE_CHANGES.to_vec(),
            },
            false,
        );
    }
}
