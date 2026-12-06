use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};

use rayon::prelude::*;

pub(crate) fn hash_file(path: &Path) -> io::Result<String> {
    let mut hasher = blake3::Hasher::new();
    hasher.update_reader(File::open(path)?)?;
    Ok(hasher.finalize().to_hex().to_string())
}

/// Hash many files across the rayon pool. Unreadable files yield `None`.
pub(crate) fn hash_files(paths: &[PathBuf]) -> Vec<Option<String>> {
    paths
        .par_iter()
        .map(|p| match hash_file(p) {
            Ok(h) => Some(h),
            Err(e) => {
                tracing::warn!(path = %p.display(), error = %e, "hash failed");
                None
            }
        })
        .collect()
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn known_digest() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("f");
        std::fs::write(&p, b"").unwrap();
        // BLAKE3 of the empty input.
        assert_eq!(
            hash_file(&p).unwrap(),
            "af1349b9f5f9a1a6a0404dea36dcc9499bcb25c9adc112b7cc9a93cae41f3262"
        );
    }
}
