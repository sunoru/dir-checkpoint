use std::path::{Path, PathBuf};

#[non_exhaustive]
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error(
        "the checkpoints were taken on different root directories; the root may have been replaced"
    )]
    RootMismatch,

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
    pub fn io(path: impl AsRef<Path>, source: std::io::Error) -> Error {
        Error::Io {
            path: path.as_ref().to_path_buf(),
            source,
        }
    }

    #[cfg(windows)]
    pub fn windows_io(path: impl AsRef<Path>, source: windows::core::Error) -> Error {
        Error::WindowsIo {
            path: path.as_ref().to_path_buf(),
            source,
        }
    }
}
