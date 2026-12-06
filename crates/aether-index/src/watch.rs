//! Filesystem watching. Raw notify events are reduced to "this directory changed"; the
//! consumer batches them and calls `reconcile` shallowly on each.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::Duration;

use notify::{recommended_watcher, EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use tokio::sync::mpsc::UnboundedReceiver;
pub use tokio::sync::mpsc::{unbounded_channel, UnboundedSender};

use crate::error::Result;

/// Dropping this stops the watch.
pub struct FsWatcher {
    _inner: RecommendedWatcher,
}

/// Recursively watch `root`, sending the parent directory of every changed path.
pub fn watch(root: &Path, tx: UnboundedSender<PathBuf>) -> Result<FsWatcher> {
    let mut w = recommended_watcher(move |res: notify::Result<notify::Event>| match res {
        Ok(ev) if !matches!(ev.kind, EventKind::Access(_)) => {
            for p in ev.paths {
                if let Some(dir) = p.parent() {
                    // Receiver gone means the app is shutting down.
                    let _ = tx.send(dir.to_path_buf());
                }
            }
        }
        Ok(_) => {}
        Err(e) => tracing::warn!(error = %e, "watcher error"),
    })?;
    w.watch(root, RecursiveMode::Recursive)?;
    Ok(FsWatcher { _inner: w })
}

/// Wait for a first change, then keep collecting until `quiet` passes with no new ones.
/// Returns `None` when the channel closes with nothing pending.
pub async fn next_batch(rx: &mut UnboundedReceiver<PathBuf>, quiet: Duration) -> Option<BTreeSet<PathBuf>> {
    let mut batch = BTreeSet::new();
    batch.insert(rx.recv().await?);
    while let Ok(Some(p)) = tokio::time::timeout(quiet, rx.recv()).await {
        batch.insert(p);
    }
    Some(batch)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn batches_coalesce_duplicates() {
        let (tx, mut rx) = unbounded_channel();
        for _ in 0..3 {
            tx.send(PathBuf::from("/a")).unwrap();
        }
        tx.send(PathBuf::from("/b")).unwrap();
        let batch = next_batch(&mut rx, Duration::from_millis(20)).await.unwrap();
        assert_eq!(batch.len(), 2);
    }

    #[tokio::test]
    async fn closed_channel_ends_stream() {
        let (tx, mut rx) = unbounded_channel::<PathBuf>();
        drop(tx);
        assert!(next_batch(&mut rx, Duration::from_millis(5)).await.is_none());
    }

    #[tokio::test]
    async fn real_fs_change_is_reported() {
        let dir = tempfile::tempdir().unwrap();
        let (tx, mut rx) = unbounded_channel();
        let _w = watch(dir.path(), tx).unwrap();
        std::fs::write(dir.path().join("new.txt"), b"hi").unwrap();
        let batch = tokio::time::timeout(Duration::from_secs(5), next_batch(&mut rx, Duration::from_millis(100)))
            .await
            .expect("watcher produced nothing in 5s")
            .unwrap();
        assert!(batch.iter().any(|p| p == dir.path()));
    }
}
