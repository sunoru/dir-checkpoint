use std::{
    io::{BufRead, BufReader, BufWriter, Read, Write},
    path::Path,
    sync::Arc,
};

use crate::{
    CheckpointKind, Diff, Encoding, backend,
    error::DecodeError,
    format::{
        EncodableCheckpoint,
        cursor::{Reader, Writer},
    },
};

#[derive(Debug, Clone)]
pub struct Checkpoint {
    // Use Arc to make it easily cloneable when diffing.
    pub(crate) inner: Arc<backend::CheckpointInner>,
}

impl Checkpoint {
    /// Captures a checkpoint of the directory at `path`.
    ///
    /// # Platform-specific behaviors
    /// - **Linux**: not supported since there is no "journal" on Linux. Use
    ///   [`StatCheckpoint::capture`](crate::StatCheckpoint::capture) or
    ///   [`Watcher::checkpoint`](crate::Watcher::checkpoint) instead.
    /// - **Windows**: requires administrator privileges to open the volume handle for USN journal
    ///   access. If the USN journal does not exist, it will be automatically created. This is a
    ///   persistent operation on the volume and may affect other software that interacts with it.
    ///   See [`Checkpoint::capture_if_journal_exists`] if you want to avoid such behavior.
    /// - **macOS**: unimplemented yet.
    pub fn capture(path: impl AsRef<Path>) -> crate::Result<Self> {
        let inner = Arc::new(backend::CheckpointInner::capture(path)?);
        Ok(Self { inner })
    }

    pub fn diff(&self, since: &Self) -> crate::Result<Diff> {
        backend::diff(since.inner.clone(), self.inner.clone())
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        self.to_bytes_with(Encoding::default())
    }

    pub fn to_bytes_with(&self, encoding: Encoding) -> Vec<u8> {
        let mut writer = Writer::new(Vec::new());
        self.encode(&mut writer, encoding)
            .expect("writing to Vec should be safe");
        writer.into_inner()
    }

    pub fn write_to(&self, writer: impl Write) -> std::io::Result<()> {
        self.write_to_with(writer, Encoding::default())
    }

    pub fn write_to_with(&self, writer: impl Write, encoding: Encoding) -> std::io::Result<()> {
        let buffered_writer = BufWriter::new(writer);
        let mut writer = Writer::new(buffered_writer);
        self.encode(&mut writer, encoding)?;
        writer.flush()
    }

    pub fn from_bytes(bytes: &[u8]) -> Result<Self, DecodeError> {
        let mut reader = Reader::new(bytes);
        Self::decode(&mut reader)
    }

    pub fn from_reader(reader: impl Read) -> Result<Self, DecodeError> {
        let buffered_reader = BufReader::new(reader);
        let mut reader = Reader::new(buffered_reader);
        Self::decode(&mut reader)
    }
}

impl EncodableCheckpoint for Checkpoint {
    const KIND: CheckpointKind = CheckpointKind::Checkpoint;

    fn encode_payload(&self, writer: &mut Writer<impl Write>) -> std::io::Result<()> {
        writer.encode(&*self.inner)
    }

    fn decode_payload_v0(reader: &mut Reader<impl BufRead>) -> Result<Self, DecodeError> {
        let inner = Arc::new(reader.decode_v0()?);
        Ok(Self { inner })
    }
}

// TODO: tests
