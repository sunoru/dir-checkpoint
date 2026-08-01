use crate::{Watcher, diff::DiffKind, error::Result};

#[derive(Debug, Clone)]
pub struct StatCheckpoint {}

impl StatCheckpoint {
    pub fn to_bytes(&self) -> Vec<u8> {
        todo!()
    }

    pub fn from_bytes(_bytes: &[u8]) -> Self {
        todo!()
    }
}

impl Watcher {
    pub fn stat_checkpoint(&self) -> StatCheckpoint {
        todo!()
    }

    pub fn stat_diff(&self, _checkpoint: &StatCheckpoint) -> Result<StatDiff> {
        todo!()
    }
}

#[derive(Debug)]
pub struct StatDiff {
    pub kind: DiffKind,
    pub new_checkpoint: StatCheckpoint,
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;

    use crate::{
        Change,
        test_utils::{
            EXAMPLE_CHANGES, Scenario, TestWatcher, example_setup, make_changes, run_scenario,
        },
    };

    #[derive(Debug)]
    struct TestStatWatcher(Watcher);

    impl TestWatcher for TestStatWatcher {
        type Checkpoint = StatCheckpoint;
        type Diff = StatDiff;

        fn open(path: impl AsRef<Path>) -> Result<Self> {
            Ok(TestStatWatcher(Watcher::open(path)?))
        }

        fn checkpoint(&self) -> Self::Checkpoint {
            self.0.stat_checkpoint()
        }

        fn diff(&self, checkpoint: &Self::Checkpoint) -> Result<Self::Diff> {
            self.0.stat_diff(checkpoint)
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

    #[test]
    fn test_watcher() {
        println!("test_watcher");
        run_scenario::<TestStatWatcher>(Scenario {
            setup: || {
                example_setup().unwrap();
            },
            ops: || {
                make_changes(EXAMPLE_CHANGES.iter()).unwrap();
            },
            expected_changes: EXAMPLE_CHANGES.to_vec(),
        });
    }
}
