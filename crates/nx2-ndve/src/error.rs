pub type Result<T, E = Error> = std::result::Result<T, E>;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("NDVE model: {0}")]
    Model(&'static str),

    #[error("GPU: {0}")]
    Gpu(String),

    #[error("video: {0}")]
    Video(String),

    #[error(transparent)]
    Io(#[from] std::io::Error),
}
