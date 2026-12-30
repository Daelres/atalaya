use std::io;

pub type Result<T, E = Error> = std::result::Result<T, E>;

/// Errors carry a stable machine readable `code` so scripts can rely on it.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{0}")]
    Invalid(String),
    #[error("{0}")]
    NotFound(String),
    #[error("{0}")]
    Conflict(String),
    #[error("{0}")]
    Git(String),
    #[error("authentication failed: {0}")]
    Auth(String),
    #[error("protocol error: {0}")]
    Protocol(String),
    #[error("{message}")]
    Remote { code: String, message: String },
    #[error("i/o error: {0}")]
    Io(#[from] io::Error),
    #[error("state error: {0}")]
    State(#[from] rusqlite::Error),
    #[error("invalid data: {0}")]
    Json(#[from] serde_json::Error),
}

impl Error {
    pub fn code(&self) -> &str {
        match self {
            Error::Invalid(_) => "invalid",
            Error::NotFound(_) => "not_found",
            Error::Conflict(_) => "conflict",
            Error::Git(_) => "git",
            Error::Auth(_) => "auth",
            Error::Protocol(_) => "protocol",
            Error::Remote { code, .. } => code,
            Error::Io(_) => "io",
            Error::State(_) => "state",
            Error::Json(_) => "data",
        }
    }

    pub fn invalid(message: impl Into<String>) -> Self {
        Error::Invalid(message.into())
    }
}
