use std::fmt::Display;

pub type Result<T, E = Error> = std::result::Result<T, E>;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{path}: {source}")]
    Io {
        path: String,
        #[source]
        source: std::io::Error,
    },

    #[error(
        "read of {len} bytes at {offset:#x} is outside the source ({available} bytes available)"
    )]
    OutOfRange {
        offset: u64,
        len: u64,
        available: u64,
    },

    #[error("short read at {offset:#x}: wanted {wanted} bytes, got {got}")]
    ShortRead {
        offset: u64,
        wanted: usize,
        got: usize,
    },

    #[error("HTTP: {0}")]
    Http(String),

    #[error("RAR: {0}")]
    Rar(String),

    #[error("invalid NUP: {0}")]
    InvalidNup(String),

    #[error("{0}")]
    Other(String),
}

impl Error {
    pub fn io(path: impl Display, source: std::io::Error) -> Self {
        Error::Io {
            path: path.to_string(),
            source,
        }
    }
}
