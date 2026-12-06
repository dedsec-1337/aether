pub type Result<T, E = IndexError> = std::result::Result<T, E>;

#[derive(Debug, thiserror::Error)]
pub enum IndexError {
    #[error("sqlite: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("watcher: {0}")]
    Notify(#[from] notify::Error),
    #[error("path is not valid UTF-8: {0:?}")]
    NonUtf8(std::path::PathBuf),
    #[error("path must be absolute: {0:?}")]
    NotAbsolute(std::path::PathBuf),
}
