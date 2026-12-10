use std::collections::HashMap;
use std::path::Path;

use aether_core::entry::{EntryKind, NodeId};
use aether_core::temporal::{HlcClock, Op, VersionEvent};

use crate::error::{IndexError, Result};
use crate::hash::hash_files;
use crate::scan::{scan, to_entry, ScanEntry};
use crate::store::{join, IndexStore, IndexedEntry};

#[derive(Debug, Clone, Copy)]
pub struct ReconcileOptions {
    /// Recurse into subdirectories. The directory itself is always tracked.
    pub deep: bool,
    /// BLAKE3-hash new and changed files; without it no `Write` events are emitted.
    pub hash_files: bool,
}

impl Default for ReconcileOptions {
    fn default() -> Self {
        Self {
            deep: true,
            hash_files: true,
        }
    }
}

#[derive(Debug, Default)]
pub struct ReconcileReport {
    pub added: usize,
    pub changed: usize,
    pub removed: usize,
    /// Ready to append to an `EventLog`.
    pub events: Vec<VersionEvent>,
}

type Key = (String, String);

fn key(e: &IndexedEntry) -> Key {
    (e.parent.clone(), e.name.clone())
}

/// Bring the index in line with disk for `dir` and return the resulting version events.
/// Renames appear as delete + create; move detection is a later refinement.
pub fn reconcile(
    store: &mut IndexStore,
    clock: &mut HlcClock,
    now_ms: u64,
    dir: &Path,
    opts: ReconcileOptions,
) -> Result<ReconcileReport> {
    let dir_s = dir
        .to_str()
        .ok_or_else(|| IndexError::NonUtf8(dir.to_path_buf()))?
        .to_owned();
    let scanned = scan(dir, opts.deep)?;
    let existing = load_existing(store, dir, &dir_s, opts.deep)?;

    let seen: HashMap<Key, &ScanEntry> = scanned
        .iter()
        .map(|s| ((s.parent.clone(), s.name.clone()), s))
        .collect();

    let mut removed: Vec<IndexedEntry> = existing
        .values()
        .filter(|e| seen.get(&key(e)).is_none_or(|s| s.kind != e.kind))
        .cloned()
        .collect();
    let ancestors = missing_ancestors(store, dir)?;
    let mut added: Vec<&ScanEntry> = Vec::new();
    let mut changed: Vec<(&ScanEntry, &IndexedEntry)> = Vec::new();
    for s in &scanned {
        match existing.get(&(s.parent.clone(), s.name.clone())) {
            None => added.push(s),
            Some(old) if old.kind != s.kind => added.push(s),
            Some(old) if old.size != s.size || old.mtime_ms != s.mtime_ms => changed.push((s, old)),
            Some(_) => {}
        }
    }
    // Ancestors the index has never seen join the tree too, so history has the true shape.
    added.extend(ancestors.iter());
    removed.sort_by_cached_key(IndexedEntry::path);
    added.sort_by_key(|s| s.abs.components().count()); // parents before children

    // Hash new and modified files in one parallel batch.
    let to_hash: Vec<_> = added
        .iter()
        .copied()
        .chain(changed.iter().map(|(s, _)| *s))
        .filter(|s| s.kind == EntryKind::File)
        .collect();
    let hashes: HashMap<&Path, Option<String>> = if opts.hash_files {
        let paths: Vec<_> = to_hash.iter().map(|s| s.abs.clone()).collect();
        to_hash
            .iter()
            .map(|s| s.abs.as_path())
            .zip(hash_files(&paths))
            .collect()
    } else {
        HashMap::new()
    };

    let mut next = store.next_node()?;
    let mut node_of: HashMap<String, NodeId> = existing.values().map(|e| (e.path(), e.node)).collect();
    let mut events = Vec::new();
    let mut upserts = Vec::new();

    for e in &removed {
        events.push(VersionEvent {
            id: clock.tick(now_ms),
            node: e.node,
            op: Op::Delete,
        });
    }
    for s in &added {
        let node = NodeId(next);
        next += 1;
        let parent_node = resolve_parent(store, &node_of, &s.parent)?;
        node_of.insert(join(&s.parent, &s.name), node);
        events.push(VersionEvent {
            id: clock.tick(now_ms),
            node,
            op: Op::Create {
                parent: parent_node,
                name: s.name.clone(),
                kind: s.kind,
            },
        });
        let hash = hashes.get(s.abs.as_path()).cloned().flatten();
        if let Some(h) = &hash {
            events.push(write_event(clock, now_ms, node, s.size, h));
        }
        upserts.push(row(s, node, hash));
    }
    for (s, old) in &changed {
        let new_hash = hashes.get(s.abs.as_path()).cloned().flatten();
        if let Some(h) = new_hash.as_ref().filter(|h| old.hash.as_ref() != Some(h)) {
            events.push(write_event(clock, now_ms, old.node, s.size, h));
        }
        upserts.push(row(s, old.node, new_hash.or_else(|| old.hash.clone())));
    }

    let removed_keys: Vec<Key> = removed.iter().map(key).collect();
    let removed_trees: Vec<String> = removed
        .iter()
        .filter(|e| e.kind == EntryKind::Dir)
        .map(IndexedEntry::path)
        .collect();
    store.apply(&upserts, &removed_keys, &removed_trees)?;

    Ok(ReconcileReport {
        added: added.len(),
        changed: changed.len(),
        removed: removed.len(),
        events,
    })
}

/// Directories above `dir` that the index has no row for yet, nearest first. Walking stops at
/// the first one it already knows, because everything above that was added with it.
fn missing_ancestors(store: &IndexStore, dir: &Path) -> Result<Vec<ScanEntry>> {
    let mut out = Vec::new();
    for anc in dir.ancestors().skip(1) {
        let (Some(name), Some(parent)) = (
            anc.file_name().and_then(|n| n.to_str()),
            anc.parent().and_then(Path::to_str),
        ) else {
            break;
        };
        if store.get(parent, name)?.is_some() {
            break;
        }
        match to_entry(anc) {
            Some(e) => out.push(e),
            None => break,
        }
    }
    Ok(out)
}

fn write_event(clock: &mut HlcClock, now_ms: u64, node: NodeId, size: u64, hash: &str) -> VersionEvent {
    VersionEvent {
        id: clock.tick(now_ms),
        node,
        op: Op::Write {
            size,
            content_hash: hash.to_owned(),
        },
    }
}

fn row(s: &ScanEntry, node: NodeId, hash: Option<String>) -> IndexedEntry {
    IndexedEntry {
        parent: s.parent.clone(),
        name: s.name.clone(),
        node,
        kind: s.kind,
        size: s.size,
        mtime_ms: s.mtime_ms,
        hash,
    }
}

fn load_existing(store: &IndexStore, dir: &Path, dir_s: &str, deep: bool) -> Result<HashMap<Key, IndexedEntry>> {
    let mut rows = if deep {
        store.subtree(dir_s)?
    } else {
        store.list_dir(dir_s)?
    };
    // The directory's own row is tracked in both modes, so it always has a node.
    if let (Some(parent), Some(name)) = (
        dir.parent().and_then(Path::to_str),
        dir.file_name().and_then(|n| n.to_str()),
    ) {
        rows.extend(store.get(parent, name)?);
    }
    Ok(rows.into_iter().map(|e| (key(&e), e)).collect())
}

/// Node of the directory at `path`: newly assigned this pass, already indexed, or the
/// virtual root if the index has never seen it.
fn resolve_parent(store: &IndexStore, assigned: &HashMap<String, NodeId>, path: &str) -> Result<NodeId> {
    if let Some(n) = assigned.get(path) {
        return Ok(*n);
    }
    let p = Path::new(path);
    if let (Some(parent), Some(name)) = (
        p.parent().and_then(Path::to_str),
        p.file_name().and_then(|n| n.to_str()),
    ) {
        if let Some(e) = store.get(parent, name)? {
            return Ok(e.node);
        }
    }
    Ok(NodeId::ROOT)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use aether_core::temporal::{EventLog, ReplicaId};
    use std::fs;

    struct Rig {
        store: IndexStore,
        clock: HlcClock,
        log: EventLog,
    }

    impl Rig {
        fn new() -> Self {
            Self {
                store: IndexStore::open_in_memory().unwrap(),
                clock: HlcClock::new(ReplicaId(1)),
                log: EventLog::new(),
            }
        }
        fn run(&mut self, dir: &Path, ms: u64, opts: ReconcileOptions) -> ReconcileReport {
            let r = reconcile(&mut self.store, &mut self.clock, ms, dir, opts).unwrap();
            for e in &r.events {
                self.log.append(e.clone());
            }
            r
        }
    }

    #[test]
    fn full_lifecycle_feeds_the_temporal_log() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let rname = root.file_name().unwrap().to_str().unwrap().to_owned();
        fs::create_dir(root.join("sub")).unwrap();
        fs::write(root.join("sub/a.txt"), b"one").unwrap();

        let mut rig = Rig::new();
        let r1 = rig.run(root, 1_000, ReconcileOptions::default());
        let anc = root.ancestors().skip(1).filter(|p| p.file_name().is_some()).count();
        assert_eq!((r1.added, r1.changed, r1.removed), (3 + anc, 0, 0)); // root, sub, a.txt, and ancestors
        let node = rig
            .store
            .get(root.join("sub").to_str().unwrap(), "a.txt")
            .unwrap()
            .unwrap()
            .node;
        assert_eq!(
            rig.log.current().path_of(node).unwrap(),
            format!("{}/sub/a.txt", root.display())
        );
        let _ = rname;

        // Nothing changed: no events.
        assert!(rig.run(root, 2_000, ReconcileOptions::default()).events.is_empty());

        // Modify content with a different size, then delete.
        fs::write(root.join("sub/a.txt"), b"three").unwrap();
        let r2 = rig.run(root, 3_000, ReconcileOptions::default());
        assert_eq!((r2.added, r2.changed, r2.removed), (0, 1, 0));
        assert_eq!(rig.log.current().get(node).unwrap().size, 5);
        assert_eq!(rig.log.scrub_to(1_500).get(node).unwrap().size, 3, "history preserved");

        fs::remove_dir_all(root.join("sub")).unwrap();
        let r3 = rig.run(root, 4_000, ReconcileOptions::default());
        assert_eq!(r3.removed, 2);
        assert_eq!(
            rig.store.count().unwrap() as usize,
            1 + anc,
            "only the root row and its ancestors remain"
        );
        assert!(rig.log.current().get(node).is_none());
        assert!(rig.log.scrub_to(2_500).get(node).is_some(), "scrub back restores it");
    }

    #[test]
    fn shallow_reconcile_tracks_one_level_and_cleans_removed_dirs() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        fs::create_dir_all(root.join("d/inner")).unwrap();
        fs::write(root.join("d/inner/f"), b"x").unwrap();

        let mut rig = Rig::new();
        rig.run(root, 1, ReconcileOptions::default());
        let anc = root.ancestors().skip(1).filter(|p| p.file_name().is_some()).count() as u64;
        assert_eq!(rig.store.count().unwrap(), 4 + anc);

        fs::remove_dir_all(root.join("d")).unwrap();
        let r = rig.run(
            root,
            2,
            ReconcileOptions {
                deep: false,
                hash_files: true,
            },
        );
        assert_eq!(r.removed, 1);
        assert_eq!(
            rig.store.count().unwrap(),
            1 + anc,
            "subtree rows purged with the directory"
        );
    }

    #[test]
    fn hashing_can_be_disabled() {
        let tmp = tempfile::tempdir().unwrap();
        fs::write(tmp.path().join("f"), b"x").unwrap();
        let mut rig = Rig::new();
        let r = rig.run(
            tmp.path(),
            1,
            ReconcileOptions {
                deep: true,
                hash_files: false,
            },
        );
        assert!(r.events.iter().all(|e| !matches!(e.op, Op::Write { .. })));
        let anc = tmp
            .path()
            .ancestors()
            .skip(1)
            .filter(|p| p.file_name().is_some())
            .count();
        assert_eq!(r.added, 2 + anc);
    }

    #[test]
    fn same_size_edit_is_caught_by_hash_when_mtime_moves() {
        let tmp = tempfile::tempdir().unwrap();
        let f = tmp.path().join("f");
        fs::write(&f, b"aaa").unwrap();
        let mut rig = Rig::new();
        rig.run(tmp.path(), 1, ReconcileOptions::default());
        // Force an mtime change with identical size.
        let later = std::time::SystemTime::now() + std::time::Duration::from_secs(5);
        fs::write(&f, b"bbb").unwrap();
        fs::File::options()
            .write(true)
            .open(&f)
            .unwrap()
            .set_modified(later)
            .unwrap();
        let r = rig.run(tmp.path(), 2, ReconcileOptions::default());
        assert_eq!(r.changed, 1);
        assert!(r.events.iter().any(|e| matches!(e.op, Op::Write { .. })));
    }
}
