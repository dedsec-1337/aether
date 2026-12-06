use std::path::{Path, MAIN_SEPARATOR};

use aether_core::entry::{EntryKind, NodeId};
use rusqlite::{params, Connection, OptionalExtension, Row};

use crate::error::Result;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndexedEntry {
    /// Full path of the containing directory.
    pub parent: String,
    pub name: String,
    pub node: NodeId,
    pub kind: EntryKind,
    pub size: u64,
    pub mtime_ms: Option<u64>,
    /// Lowercase hex BLAKE3 once computed.
    pub hash: Option<String>,
}

impl IndexedEntry {
    pub fn path(&self) -> String {
        join(&self.parent, &self.name)
    }
}

pub(crate) fn join(parent: &str, name: &str) -> String {
    Path::new(parent).join(name).to_string_lossy().into_owned()
}

fn kind_to_i(k: EntryKind) -> i64 {
    match k {
        EntryKind::File => 0,
        EntryKind::Dir => 1,
        EntryKind::Symlink => 2,
    }
}

fn kind_from_i(i: i64) -> EntryKind {
    match i {
        1 => EntryKind::Dir,
        2 => EntryKind::Symlink,
        _ => EntryKind::File,
    }
}

fn from_row(r: &Row<'_>) -> rusqlite::Result<IndexedEntry> {
    Ok(IndexedEntry {
        parent: r.get(0)?,
        name: r.get(1)?,
        node: NodeId(r.get::<_, i64>(2)? as u64),
        kind: kind_from_i(r.get(3)?),
        size: r.get::<_, i64>(4)? as u64,
        mtime_ms: r.get::<_, Option<i64>>(5)?.map(|v| v as u64),
        hash: r.get(6)?,
    })
}

const COLS: &str = "parent, name, node, kind, size, mtime_ms, hash";

/// Directory-keyed index: the primary key is `(parent, name)`, so listing a directory is
/// a single B-tree range scan with no sort step for name order.
pub struct IndexStore {
    conn: Connection,
}

impl IndexStore {
    pub fn open(path: &Path) -> Result<Self> {
        let conn = Connection::open(path)?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        Self::init(conn)
    }

    pub fn open_in_memory() -> Result<Self> {
        Self::init(Connection::open_in_memory()?)
    }

    fn init(conn: Connection) -> Result<Self> {
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS entries (
                parent   TEXT    NOT NULL,
                name     TEXT    NOT NULL,
                node     INTEGER NOT NULL,
                kind     INTEGER NOT NULL,
                size     INTEGER NOT NULL,
                mtime_ms INTEGER,
                hash     TEXT,
                PRIMARY KEY (parent, name)
             ) WITHOUT ROWID;
             CREATE UNIQUE INDEX IF NOT EXISTS entries_node ON entries(node);",
        )?;
        Ok(Self { conn })
    }

    pub fn count(&self) -> Result<u64> {
        let n: i64 = self.conn.query_row("SELECT COUNT(*) FROM entries", [], |r| r.get(0))?;
        Ok(n as u64)
    }

    pub fn get(&self, parent: &str, name: &str) -> Result<Option<IndexedEntry>> {
        let sql = format!("SELECT {COLS} FROM entries WHERE parent = ?1 AND name = ?2");
        Ok(self.conn.query_row(&sql, params![parent, name], from_row).optional()?)
    }

    /// Children of `parent`: directories first, then by name.
    pub fn list_dir(&self, parent: &str) -> Result<Vec<IndexedEntry>> {
        let sql = format!("SELECT {COLS} FROM entries WHERE parent = ?1 ORDER BY (kind != 1), name");
        let mut stmt = self.conn.prepare_cached(&sql)?;
        let rows = stmt
            .query_map([parent], from_row)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    /// Every row whose parent is `root` or lies beneath it. Uses a key range, not LIKE,
    /// so path characters such as `%` and `_` cannot misbehave.
    pub fn subtree(&self, root: &str) -> Result<Vec<IndexedEntry>> {
        let (lo, hi) = subtree_bounds(root);
        let sql = format!("SELECT {COLS} FROM entries WHERE parent = ?1 OR (parent >= ?2 AND parent < ?3)");
        let mut stmt = self.conn.prepare_cached(&sql)?;
        let rows = stmt
            .query_map(params![root, lo, hi], from_row)?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    pub(crate) fn next_node(&self) -> Result<u64> {
        let n: i64 = self
            .conn
            .query_row("SELECT COALESCE(MAX(node), 0) + 1 FROM entries", [], |r| r.get(0))?;
        Ok(n as u64)
    }

    /// One transaction: upserts, row removals, and subtree removals (for deleted dirs).
    pub(crate) fn apply(
        &mut self,
        upserts: &[IndexedEntry],
        removed: &[(String, String)],
        removed_trees: &[String],
    ) -> Result<()> {
        let tx = self.conn.transaction()?;
        {
            let mut up = tx.prepare_cached(
                "INSERT INTO entries (parent, name, node, kind, size, mtime_ms, hash)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
                 ON CONFLICT(parent, name) DO UPDATE SET
                    node = excluded.node, kind = excluded.kind, size = excluded.size,
                    mtime_ms = excluded.mtime_ms, hash = excluded.hash",
            )?;
            for e in upserts {
                up.execute(params![
                    e.parent,
                    e.name,
                    e.node.0 as i64,
                    kind_to_i(e.kind),
                    e.size as i64,
                    e.mtime_ms.map(|v| v as i64),
                    e.hash
                ])?;
            }
            let mut rm = tx.prepare_cached("DELETE FROM entries WHERE parent = ?1 AND name = ?2")?;
            for (p, n) in removed {
                rm.execute(params![p, n])?;
            }
            let mut rt =
                tx.prepare_cached("DELETE FROM entries WHERE parent = ?1 OR (parent >= ?2 AND parent < ?3)")?;
            for root in removed_trees {
                let (lo, hi) = subtree_bounds(root);
                rt.execute(params![root, lo, hi])?;
            }
        }
        tx.commit()?;
        Ok(())
    }
}

/// Half-open key range covering `root/…` for any depth.
fn subtree_bounds(root: &str) -> (String, String) {
    let lo = format!("{root}{MAIN_SEPARATOR}");
    let next = char::from_u32(MAIN_SEPARATOR as u32 + 1).unwrap_or('\u{10FFFF}');
    (lo, format!("{root}{next}"))
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    /// Test paths are written with `/`; convert to the platform separator.
    fn p(s: &str) -> String {
        s.replace('/', std::path::MAIN_SEPARATOR_STR)
    }

    fn e(parent: &str, name: &str, node: u64, kind: EntryKind) -> IndexedEntry {
        IndexedEntry {
            parent: p(parent),
            name: name.into(),
            node: NodeId(node),
            kind,
            size: 1,
            mtime_ms: Some(5),
            hash: None,
        }
    }

    #[test]
    fn list_orders_dirs_first_and_subtree_is_exact() {
        let mut s = IndexStore::open_in_memory().unwrap();
        s.apply(
            &[
                e("/a", "z.txt", 1, EntryKind::File),
                e("/a", "sub", 2, EntryKind::Dir),
                e("/a/sub", "deep", 3, EntryKind::File),
                e("/a_b", "decoy", 4, EntryKind::File), // shares prefix, must not match
                e("/a%", "pct", 5, EntryKind::File),
            ],
            &[],
            &[],
        )
        .unwrap();
        let names: Vec<_> = s.list_dir(&p("/a")).unwrap().into_iter().map(|x| x.name).collect();
        assert_eq!(names, ["sub", "z.txt"]);
        let sub: Vec<_> = s.subtree(&p("/a")).unwrap().into_iter().map(|x| x.name).collect();
        assert_eq!(sub.len(), 3);
        assert!(!sub.contains(&"decoy".to_string()) && !sub.contains(&"pct".to_string()));
        assert_eq!(s.next_node().unwrap(), 6);
    }

    #[test]
    fn upsert_and_remove_trees() {
        let mut s = IndexStore::open_in_memory().unwrap();
        s.apply(
            &[e("/a", "f", 1, EntryKind::File), e("/a/d", "g", 2, EntryKind::File)],
            &[],
            &[],
        )
        .unwrap();
        let mut changed = e("/a", "f", 1, EntryKind::File);
        changed.size = 99;
        s.apply(&[changed], &[], &[]).unwrap();
        assert_eq!(s.get(&p("/a"), "f").unwrap().unwrap().size, 99);
        s.apply(&[], &[(p("/a"), "f".into())], &[p("/a/d")]).unwrap();
        assert_eq!(s.count().unwrap(), 0);
    }

    #[test]
    fn on_disk_store_persists() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("idx.db");
        IndexStore::open(&p)
            .unwrap()
            .apply(&[e("/x", "y", 1, EntryKind::File)], &[], &[])
            .unwrap();
        assert_eq!(IndexStore::open(&p).unwrap().count().unwrap(), 1);
    }

    /// Run with `cargo test -p aether-index --release -- --ignored --nocapture`.
    #[test]
    #[ignore = "perf check"]
    fn list_100k_dir_under_300ms() {
        let mut s = IndexStore::open_in_memory().unwrap();
        let rows: Vec<_> = (0..100_000u64)
            .map(|i| e("/big", &format!("file-{i:06}.dat"), i + 1, EntryKind::File))
            .collect();
        s.apply(&rows, &[], &[]).unwrap();
        let t = std::time::Instant::now();
        let listed = s.list_dir(&p("/big")).unwrap();
        let dt = t.elapsed();
        println!("listed {} entries in {dt:?}", listed.len());
        assert_eq!(listed.len(), 100_000);
        assert!(dt.as_millis() < 300, "took {dt:?}");
    }
}
