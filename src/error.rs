#![expect(missing_docs)]
// TODO: Add docstring to every error variant (#4).

use std::path::{Path, PathBuf};

use crate::format::header::{EncodingKind, Platform};

/// Errors that are raised from the public checkpoint APIs.
#[non_exhaustive]
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error(
        "the checkpoints were taken on different root directories; the root may have been replaced"
    )]
    RootMismatch,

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
        Self::Io {
            path: path.as_ref().to_path_buf(),
            source: source.into(),
        }
    }
}

/// Errors that are involved in encode/decode.
#[non_exhaustive]
#[derive(Debug, thiserror::Error)]
pub enum DecodeError {
    #[error("not a checkpoint")]
    NotACheckpoint,

    #[error("unknown {name} value in the checkpoint header : {value}")]
    UnknownHeaderFlag { name: &'static str, value: u8 },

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
