//! Move to the system trash instead of deleting.

use std::path::Path;

use crate::error::{Error, Result};

pub trait Trash: Send + Sync {
    fn trash(&self, path: &Path) -> Result<()>;
}

/// The operating system's own trash (freedesktop spec on Linux, Recycle Bin, Finder trash).
#[derive(Debug, Default)]
pub struct SystemTrash;

impl Trash for SystemTrash {
    fn trash(&self, path: &Path) -> Result<()> {
        // Report a missing path as such; the backend's own message is vague about it.
        std::fs::symlink_metadata(path).map_err(|e| Error::io(path, e))?;
        ::trash::delete(path).map_err(|e| Error::Trash(e.to_string()))
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn missing_path_is_an_io_error() {
        let dir = tempfile::tempdir().unwrap();
        let err = SystemTrash.trash(&dir.path().join("nope")).unwrap_err();
        assert!(matches!(err, Error::Io { .. }));
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn file_leaves_its_place_and_lands_in_trash() {
        let dir = tempfile::tempdir().unwrap();
        // Point the trash at the same filesystem as the file so the test is self-contained.
        std::env::set_var("XDG_DATA_HOME", dir.path().join("data"));
        let f = dir.path().join("gone.txt");
        std::fs::write(&f, b"x").unwrap();
        SystemTrash.trash(&f).unwrap();
        assert!(!f.exists());
        assert!(dir.path().join("data/Trash/files/gone.txt").exists());
        assert!(dir.path().join("data/Trash/info/gone.txt.trashinfo").exists());
    }
}
