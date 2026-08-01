#[derive(Debug, Clone, thiserror::Error)]
pub enum Error {
    #[error("Unknown error")]
    Unknown, // TODO:
}

pub type Result<T> = std::result::Result<T, Error>;
