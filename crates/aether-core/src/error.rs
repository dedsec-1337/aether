use std::path::PathBuf;

pub type Result<T, E = Error> = std::result::Result<T, E>;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("io error on {path:?}: {source}")]
    Io {
        path: Option<PathBuf>,
        #[source]
        source: std::io::Error,
    },
    #[error("unsupported archive format: {0}")]
    UnsupportedFormat(String),
    #[error("archive error: {0}")]
    Archive(String),
    #[error("path not found in archive: {0}")]
    NotFound(String),
    #[error("not a directory: {0}")]
    NotADirectory(String),
    #[error("entry exceeds read limit ({size} > {limit} bytes)")]
    TooLarge { size: u64, limit: u64 },
    #[error("invalid settings: {0}")]
    Settings(String),
    #[error("event log corrupt at line {line}: {reason}")]
    LogCorrupt { line: usize, reason: String },
    #[error("background task failed: {0}")]
    Join(String),
}

impl Error {
    pub fn io(path: impl Into<PathBuf>, source: std::io::Error) -> Self {
        Self::Io {
            path: Some(path.into()),
            source,
        }
    }
}

impl From<std::io::Error> for Error {
    fn from(source: std::io::Error) -> Self {
        Self::Io { path: None, source }
    }
}
