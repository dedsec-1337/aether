use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use aether_core::entry::EntryKind;
use jwalk::WalkDir;
use rayon::prelude::*;

use crate::error::{IndexError, Result};

#[derive(Debug, Clone)]
pub(crate) struct ScanEntry {
    pub parent: String,
    pub name: String,
    pub abs: PathBuf,
    pub kind: EntryKind,
    pub size: u64,
    pub mtime_ms: Option<u64>,
}

/// Walk `root` in parallel. Always includes `root` itself. `deep = false` adds only its direct
/// children; `deep = true` adds the whole subtree. Unreadable or non-UTF-8 entries
/// are skipped with a warning rather than failing the scan.
pub(crate) fn scan(root: &Path, deep: bool) -> Result<Vec<ScanEntry>> {
    if !root.is_absolute() {
        return Err(IndexError::NotAbsolute(root.to_path_buf()));
    }
    if std::fs::symlink_metadata(root).is_err() {
        return Ok(Vec::new());
    }
    let walker = WalkDir::new(root)
        .skip_hidden(false)
        .follow_links(false)
        .min_depth(0)
        .max_depth(if deep { usize::MAX } else { 1 });

    let dirents: Vec<_> = walker
        .into_iter()
        .filter_map(|r| match r {
            Ok(d) => Some(d),
            Err(e) => {
                tracing::warn!(error = %e, "scan error");
                None
            }
        })
        .collect();

    // Metadata calls dominate on large trees; fan them out.
    Ok(dirents.par_iter().filter_map(|d| to_entry(&d.path())).collect())
}

pub(crate) fn to_entry(path: &Path) -> Option<ScanEntry> {
    let meta = match std::fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(e) => {
            tracing::warn!(path = %path.display(), error = %e, "stat failed");
            return None;
        }
    };
    let (Some(name), Some(parent)) = (
        path.file_name().and_then(|n| n.to_str()),
        path.parent().and_then(|p| p.to_str()),
    ) else {
        tracing::warn!(path = %path.display(), "skipping non-UTF-8 or rootless path");
        return None;
    };
    let ft = meta.file_type();
    let kind = if ft.is_dir() {
        EntryKind::Dir
    } else if ft.is_symlink() {
        EntryKind::Symlink
    } else {
        EntryKind::File
    };
    let mtime_ms = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as u64);
    Some(ScanEntry {
        parent: parent.to_owned(),
        name: name.to_owned(),
        abs: path.to_path_buf(),
        kind,
        size: if kind == EntryKind::File { meta.len() } else { 0 },
        mtime_ms,
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn deep_vs_shallow() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("a/b")).unwrap();
        std::fs::write(dir.path().join("a/b/f"), b"x").unwrap();
        std::fs::write(dir.path().join("top"), b"y").unwrap();
        assert_eq!(scan(dir.path(), true).unwrap().len(), 5); // root, a, a/b, a/b/f, top
        assert_eq!(scan(dir.path(), false).unwrap().len(), 3); // root, a, top
    }

    #[test]
    fn missing_root_is_empty_and_relative_rejected() {
        let dir = tempfile::tempdir().unwrap();
        assert!(scan(&dir.path().join("nope"), true).unwrap().is_empty());
        assert!(matches!(scan(Path::new("rel"), true), Err(IndexError::NotAbsolute(_))));
    }
}
