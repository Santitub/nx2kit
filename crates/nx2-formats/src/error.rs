pub type Result<T, E = Error> = std::result::Result<T, E>;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{0}")]
    Format(&'static str),

    #[error("{0}")]
    Invalid(String),

    #[error("truncated data: {len} bytes at {offset:#x}")]
    Truncated { offset: usize, len: usize },

    #[error("zstd dictionary {0:#x} is not loaded: it comes from the game's Pack/ZsDic.pack.zs (open the .nup once, keep the extracted romfs tree, or pass --zsdic)")]
    UnknownDictionary(u32),

    #[error("unsupported: {0}")]
    Unsupported(String),

    #[error(transparent)]
    Io(#[from] std::io::Error),
}
