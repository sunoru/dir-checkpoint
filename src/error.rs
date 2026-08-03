#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error(transparent)]
    IoError(#[from] std::io::Error),

    #[error("Unknown error")]
    Unknown,
    // TODO:
}

pub type Result<T> = std::result::Result<T, Error>;
