use thiserror::Error;

#[derive(Error, Debug)]
pub enum VtermError {
    #[error("session not found: {0}")]
    SessionNotFound(String),
    #[error("session closed")]
    SessionClosed,
    #[error("timeout waiting for text")]
    WaitTimeout,
    #[error("invalid key notation: {0}")]
    InvalidKey(String),
    #[error("ghostty: {0}")]
    Ghostty(#[from] libghostty_vt::Error),
    #[error("regex: {0}")]
    Regex(#[from] regex::Error),
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("other: {0}")]
    Other(String),
}

impl From<anyhow::Error> for VtermError {
    fn from(e: anyhow::Error) -> Self {
        VtermError::Other(e.to_string())
    }
}

pub type Result<T> = std::result::Result<T, VtermError>;
