//! File operations with progress and cancellation. Copies are all-or-nothing from the
//! caller's point of view: on failure or cancel, the partial destination is removed.

use std::fs::{self, File};
use std::io::{ErrorKind, Read, Write};
use std::path::{Path, PathBuf};

use crate::error::{Error, Result};
use crate::tasks::TaskContext;

const CHUNK: usize = 1024 * 1024;

fn exists(p: &Path) -> bool {
    fs::symlink_metadata(p).is_ok()
}

/// Copy a file or directory tree to a destination that must not exist yet.
pub fn copy_tree(src: &Path, dst: &Path, ctx: &TaskContext) -> Result<()> {
    let src_abs = std::path::absolute(src).map_err(|e| Error::io(src, e))?;
    let dst_abs = std::path::absolute(dst).map_err(|e| Error::io(dst, e))?;
    let meta = fs::symlink_metadata(&src_abs).map_err(|e| Error::io(&src_abs, e))?;
    if exists(&dst_abs) {
        return Err(Error::Exists(dst_abs));
    }
    if meta.is_dir() && dst_abs.starts_with(&src_abs) {
        return Err(Error::Nested {
            src: src_abs,
            dst: dst_abs,
        });
    }
    ctx.set_total(measure(&src_abs)?);
    let result = copy_node(&src_abs, &dst_abs, ctx);
    if result.is_err() {
        // We created everything under `dst` (it did not exist), so removing it is safe.
        let _ = remove_all(&dst_abs);
    }
    result
}

/// Rename when possible, otherwise copy then remove the source.
pub fn move_path(src: &Path, dst: &Path, ctx: &TaskContext) -> Result<()> {
    if exists(dst) {
        return Err(Error::Exists(dst.to_path_buf()));
    }
    match fs::rename(src, dst) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == ErrorKind::CrossesDevices => {
            copy_tree(src, dst, ctx)?;
            remove_all(src)
        }
        Err(e) => Err(Error::io(src, e)),
    }
}

pub fn remove_all(p: &Path) -> Result<()> {
    match fs::symlink_metadata(p) {
        Ok(m) if m.is_dir() => fs::remove_dir_all(p),
        Ok(_) => fs::remove_file(p),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
    .map_err(|e| Error::io(p, e))
}

/// Total bytes of regular files under `root`.
fn measure(root: &Path) -> Result<u64> {
    let mut total = 0u64;
    let mut stack = vec![root.to_path_buf()];
    while let Some(p) = stack.pop() {
        let m = fs::symlink_metadata(&p).map_err(|e| Error::io(&p, e))?;
        if m.is_dir() {
            for entry in fs::read_dir(&p).map_err(|e| Error::io(&p, e))? {
                stack.push(entry.map_err(|e| Error::io(&p, e))?.path());
            }
        } else if m.is_file() {
            total = total.saturating_add(m.len());
        }
    }
    Ok(total)
}

fn copy_node(src: &Path, dst: &Path, ctx: &TaskContext) -> Result<()> {
    ctx.checkpoint()?;
    let meta = fs::symlink_metadata(src).map_err(|e| Error::io(src, e))?;
    if meta.is_dir() {
        fs::create_dir(dst).map_err(|e| Error::io(dst, e))?;
        let mut children: Vec<PathBuf> = Vec::new();
        for entry in fs::read_dir(src).map_err(|e| Error::io(src, e))? {
            children.push(entry.map_err(|e| Error::io(src, e))?.path());
        }
        children.sort();
        for child in children {
            let Some(name) = child.file_name() else { continue };
            copy_node(&child, &dst.join(name), ctx)?;
        }
        fs::set_permissions(dst, meta.permissions()).map_err(|e| Error::io(dst, e))
    } else if meta.file_type().is_symlink() {
        copy_symlink(src, dst)
    } else {
        copy_file(src, dst, &meta, ctx)
    }
}

fn copy_file(src: &Path, dst: &Path, meta: &fs::Metadata, ctx: &TaskContext) -> Result<()> {
    let mut input = File::open(src).map_err(|e| Error::io(src, e))?;
    let mut output = File::options()
        .write(true)
        .create_new(true)
        .open(dst)
        .map_err(|e| Error::io(dst, e))?;
    let mut buf = vec![0u8; CHUNK];
    loop {
        ctx.checkpoint()?;
        let n = input.read(&mut buf).map_err(|e| Error::io(src, e))?;
        if n == 0 {
            break;
        }
        output.write_all(&buf[..n]).map_err(|e| Error::io(dst, e))?;
        ctx.advance(n as u64);
    }
    if let Ok(modified) = meta.modified() {
        output.set_modified(modified).map_err(|e| Error::io(dst, e))?;
    }
    drop(output);
    fs::set_permissions(dst, meta.permissions()).map_err(|e| Error::io(dst, e))
}

#[cfg(unix)]
fn copy_symlink(src: &Path, dst: &Path) -> Result<()> {
    let target = fs::read_link(src).map_err(|e| Error::io(src, e))?;
    std::os::unix::fs::symlink(target, dst).map_err(|e| Error::io(dst, e))
}

#[cfg(not(unix))]
fn copy_symlink(src: &Path, _dst: &Path) -> Result<()> {
    tracing::warn!(path = %src.display(), "symlinks are skipped on this platform");
    Ok(())
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::panic)]
mod tests {
    use super::*;
    use crate::tasks::{TaskManager, TaskState};

    fn tree(root: &Path) {
        fs::create_dir_all(root.join("a/b")).unwrap();
        fs::write(root.join("a/one.txt"), vec![1u8; 3000]).unwrap();
        fs::write(root.join("a/b/two.bin"), vec![2u8; 2_500_000]).unwrap(); // spans chunks
        fs::write(root.join("top.txt"), b"hi").unwrap();
    }

    #[tokio::test]
    async fn copies_tree_with_exact_progress() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("src");
        let dst = tmp.path().join("dst");
        tree(&src);
        let m = TaskManager::new();
        let (s, d) = (src.clone(), dst.clone());
        let h = m.spawn("cp", move |ctx| copy_tree(&s, &d, ctx));
        let rx = h.subscribe();
        h.wait().await.unwrap();
        let p = *rx.borrow();
        assert_eq!(p.total, 3000 + 2_500_000 + 2);
        assert_eq!(p.done, p.total);
        assert_eq!(fs::read(dst.join("a/b/two.bin")).unwrap().len(), 2_500_000);
        assert_eq!(fs::read(dst.join("top.txt")).unwrap(), b"hi");
    }

    #[tokio::test]
    async fn refuses_existing_and_nested_destinations() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("src");
        tree(&src);
        let m = TaskManager::new();
        let (s, d) = (src.clone(), tmp.path().to_path_buf());
        assert!(matches!(
            m.spawn("a", move |c| copy_tree(&s, &d, c)).wait().await,
            Err(Error::Exists(_))
        ));
        let (s, d) = (src.clone(), src.join("a/inside"));
        assert!(matches!(
            m.spawn("b", move |c| copy_tree(&s, &d, c)).wait().await,
            Err(Error::Nested { .. })
        ));
        assert!(!src.join("a/inside").exists());
    }

    #[tokio::test]
    async fn cancel_midway_removes_partial_destination() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("src");
        fs::create_dir(&src).unwrap();
        fs::write(src.join("big.bin"), vec![7u8; 96 * 1024 * 1024]).unwrap(); // ~96 chunks
        let dst = tmp.path().join("dst");
        let m = TaskManager::new();
        let (s, d) = (src.clone(), dst.clone());
        let h = m.spawn("cp", move |ctx| copy_tree(&s, &d, ctx));
        let mut rx = h.subscribe();
        // Wait until some bytes have actually moved, then cancel.
        while rx.borrow().done == 0 {
            if rx.changed().await.is_err() {
                break;
            }
        }
        h.cancel();
        let r = h.wait().await;
        match r {
            Err(Error::Cancelled) => {
                assert!(!dst.exists(), "partial copy must be cleaned up");
                assert_eq!(rx.borrow().state, TaskState::Cancelled);
            }
            // Only if the whole copy beat the cancel; then the result must be complete.
            Ok(()) => assert_eq!(fs::metadata(dst.join("big.bin")).unwrap().len(), 96 * 1024 * 1024),
            Err(e) => panic!("unexpected: {e}"),
        }
    }

    #[tokio::test]
    async fn move_within_a_filesystem_is_a_rename() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("src");
        let dst = tmp.path().join("moved");
        tree(&src);
        let m = TaskManager::new();
        let (s, d) = (src.clone(), dst.clone());
        m.spawn("mv", move |c| move_path(&s, &d, c)).wait().await.unwrap();
        assert!(!src.exists() && dst.join("a/one.txt").exists());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn symlinks_are_copied_as_links() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("src");
        fs::create_dir(&src).unwrap();
        fs::write(src.join("real"), b"x").unwrap();
        std::os::unix::fs::symlink("real", src.join("link")).unwrap();
        let dst = tmp.path().join("dst");
        let m = TaskManager::new();
        let (s, d) = (src.clone(), dst.clone());
        m.spawn("cp", move |c| copy_tree(&s, &d, c)).wait().await.unwrap();
        assert_eq!(fs::read_link(dst.join("link")).unwrap(), Path::new("real"));
    }
}
