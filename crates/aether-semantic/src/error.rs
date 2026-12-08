pub type Result<T, E = SemanticError> = std::result::Result<T, E>;

#[derive(Debug, thiserror::Error)]
pub enum SemanticError {
    #[error("sqlite: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("index: {0}")]
    Index(#[from] aether_index::IndexError),
    #[error("path is not valid UTF-8: {0:?}")]
    NonUtf8(std::path::PathBuf),
}
