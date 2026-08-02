use std::{collections::HashMap, path::Path};

use crate::{
    backend::{FileId, RawMtime},
    diff::Diff,
    error::Result,
};

#[derive(Debug, Clone)]
struct StatEntry {
    file_id: FileId,
    mtime: RawMtime,
}

#[derive(Debug, Clone)]
pub struct StatCheckpoint {
    entries: HashMap<FileId, StatEntry>,
}

impl StatCheckpoint {
    pub fn to_bytes(&self) -> Vec<u8> {
        todo!()
    }

    pub fn from_bytes(_bytes: &[u8]) -> Result<Self> {
        todo!()
    }

    pub fn capture(_path: impl AsRef<Path>) -> Result<Self> {
        todo!()
    }

    pub fn diff(&self, _since: &Self) -> Result<Diff> {
        todo!()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::test_utils::{EXAMPLE_CHANGES, Scenario, example_setup, make_changes, run_scenario};

    #[test]
    fn test_checkpoint() {
        run_scenario::<StatCheckpoint>(Scenario {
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
