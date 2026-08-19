use std::path::{Path, PathBuf};

use crate::format::header::{CheckpointKind, EncodingKind, Platform};

#[non_exhaustive]
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error(
        "the checkpoints were taken on different root directories; the root may have been replaced"
    )]
    RootMismatch,

    #[error("checkpoint is not supported on the current platform.")]
    UnsupportedPlatform(Platform),

    #[error("checkpoint is not supported on the current file system.")]
    UnsupportedFileSystem,

    #[error("the USN journal is not available")]
    JournalNotAvailable,

    #[error("the USN journal is corrupted")]
    JournalCorrupted,

    #[error("the USN journal is truncated")]
    JournalTruncated,

    #[error("the checkpoints are out of order")]
    CheckpointOutofOrder,

    #[error("the watch handler panicked")]
    WatchPanicked,

    #[error("too many nested directories. limit: {limit}")]
    TooDeep { limit: usize },

    #[error(transparent)]
    Decode(#[from] DecodeError),

    #[error("failed to read {path}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },

    #[cfg(windows)]
    #[error("failed to read {path}")]
    WindowsIo {
        path: PathBuf,
        #[source]
        source: windows::core::Error,
    },
}

pub type Result<T> = std::result::Result<T, Error>;

impl Error {
    pub(crate) fn io(path: impl AsRef<Path>, source: std::io::Error) -> Self {
        Self::Io {
            path: path.as_ref().to_path_buf(),
            source,
        }
    }

    #[cfg(windows)]
    pub(crate) fn windows_io(path: impl AsRef<Path>, source: windows::core::Error) -> Self {
        Self::WindowsIo {
            path: path.as_ref().to_path_buf(),
            source,
        }
    }
}

#[non_exhaustive]
#[derive(Debug, thiserror::Error)]
pub enum DecodeError {
    #[error("not a checkpoint")]
    NotACheckpoint,

    #[error("unknown {name} value in the checkpoint header : {value}")]
    UnknownHeaderFlag { name: &'static str, value: u8 },

    #[error("unexpected checkpoint kind (expected: {expected:?}, actual: {actual:?})")]
    UnexpectedKind {
        expected: CheckpointKind,
        actual: CheckpointKind,
    },

    #[error("unexpected checkpoint platform (expected: {expected:?}, actual: {actual:?})")]
    UnexpectedPlatform {
        expected: Platform,
        actual: Platform,
    },

    #[error("unsupported checkpoint version (max supported: {max_supported}, decoded: {decoded})")]
    UnsupportedVersion { max_supported: u8, decoded: u8 },

    #[error("the {kind:?} encoding is not supported by this build")]
    UnsupportedEncoding { kind: EncodingKind },

    #[error("corrupted")]
    Corrupted,

    #[error("unexpected trailing data after the checkpoint payload")]
    TrailingData,

    #[error(transparent)]
    Io(#[from] std::io::Error),
}
