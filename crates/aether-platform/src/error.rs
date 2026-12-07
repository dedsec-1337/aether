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
    #[error("sandboxing is required but no working sandbox backend was found")]
    SandboxUnavailable,
    #[error("invalid sandbox spec: {0}")]
    InvalidSpec(String),
    #[error("could not move to trash: {0}")]
    Trash(String),
    #[error("operation cancelled")]
    Cancelled,
    #[error("destination already exists: {0:?}")]
    Exists(PathBuf),
    #[error("destination {dst:?} is inside source {src:?}")]
    Nested { src: PathBuf, dst: PathBuf },
    #[error("background task panicked: {0}")]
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
