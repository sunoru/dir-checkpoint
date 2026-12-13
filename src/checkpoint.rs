use std::{
    io::{BufReader, BufWriter, Read, Write},
    path::Path,
    sync::Arc,
};

use crate::{
    Diff, Encoding, FileType, backend,
    error::DecodeError,
    format::cursor::{Reader, Writer},
    stat::StatSnapshot,
};

/// A checkpoint that represents the captured state of a directory.
#[derive(Debug, Clone)]
pub struct Checkpoint {
    pub(crate) snapshot: Arc<StatSnapshot>,
    pub(crate) cursor: Option<backend::Cursor>,
}

// Public APIs
impl Checkpoint {
    /// Captures the current state of a directory.
    pub fn capture(path: impl AsRef<Path>) -> crate::Result<Self> {
        Ok(Self {
            snapshot: Arc::new(StatSnapshot::capture(path)?),
            cursor: None, // #3
        })
    }

    /// Captures the current state of a directory and calculates the diff from a previously captured
    /// checkpoint.
    pub fn capture_since(path: impl AsRef<Path>, since: &Self) -> crate::Result<(Self, Diff)> {
        // #3
        let new_checkpoint = Self::capture(path)?;
        let diff = new_checkpoint.diff(since)?;
        Ok((new_checkpoint, diff))
    }

    /// Calculates the diff between two checkpoints.
    ///
    /// # Known issues
    /// 1. The order of the changes is not guaranteed.
    /// 2. If a file ID is reused for a different file (with the same file type), it could be
    ///    incorrectly detected as a `Renamed`.
    /// 3. Entries modified within ~2s before `since` was captured are always reported as modified,
    ///    since a change right after the capture may not alter their mtime or size.
    pub fn diff(&self, since: &Self) -> crate::Result<Diff> {
        StatSnapshot::diff(since.snapshot.clone(), self.snapshot.clone())
        // #3
    }

    /// Iterates over all files stored in the checkpoint.
    pub fn iter_files(&self) -> impl Iterator<Item = (&Path, &FileType)> {
        self.snapshot.iter_files()
    }

    /// Serializes the checkpoint as bytes with the default encoding (raw).
    pub fn to_bytes(&self) -> Vec<u8> {
        self.to_bytes_with(Encoding::default())
    }

    /// Serializes the checkpoint as bytes with a given encoding.
    pub fn to_bytes_with(&self, encoding: Encoding) -> Vec<u8> {
        let mut writer = Writer::new(Vec::new());
        self.encode(&mut writer, encoding)
            .expect("writing to Vec should be safe");
        writer.into_inner()
    }

    /// Serializes the checkpoint into an existing `Write` object with the default encoding (raw).
    pub fn write_to(&self, writer: impl Write) -> std::io::Result<()> {
        self.write_to_with(writer, Encoding::default())
    }

    /// Serializes the checkpoint into an existing `Write` object with a given encoding.
    pub fn write_to_with(&self, writer: impl Write, encoding: Encoding) -> std::io::Result<()> {
        let buffered_writer = BufWriter::new(writer);
        let mut writer = Writer::new(buffered_writer);
        self.encode(&mut writer, encoding)?;
        writer.flush()
    }

    /// Deserializes the given bytes into a checkpoint.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, DecodeError> {
        let mut reader = Reader::new(bytes);
        Self::decode(&mut reader)
    }

    /// Deserializes the content of a `Read` object into a checkpoint.
    pub fn from_reader(reader: impl Read) -> Result<Self, DecodeError> {
        let buffered_reader = BufReader::new(reader);
        let mut reader = Reader::new(buffered_reader);
        Self::decode(&mut reader)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::{
        Change, Error,
        test_utils::{TestDir, check_changes, collect_changes, create_file},
    };

    #[test]
    fn capture_since() {
        let root = TestDir::new();
        let (dir, path) = (root.dir(), root.path());
        // Empty, so that nothing is racy
        let since = Checkpoint::capture(path).unwrap().to_bytes();
        let since = Checkpoint::from_bytes(&since).unwrap();
        create_file(dir, "a").unwrap();
        let (checkpoint, diff) = Checkpoint::capture_since(path, &since).unwrap();
        check_changes(
            collect_changes(diff),
            [Change::create("a", FileType::file())],
            false,
        );
        let paths: Vec<_> = checkpoint.iter_files().map(|(path, _)| path).collect();
        assert_eq!(paths, [Path::new("a")]);
    }

    #[test]
    fn root_mismatch() {
        let (a, b) = (TestDir::new(), TestDir::new());
        let since = Checkpoint::capture(a.path()).unwrap();
        assert!(matches!(
            Checkpoint::capture_since(b.path(), &since),
            Err(Error::RootMismatch)
        ));
    }
}
