use std::path::MAIN_SEPARATOR;

use aether_core::semantic::{cosine, SemanticTag, TagSource};
use rusqlite::{params, Connection, OptionalExtension};

use crate::error::Result;

/// A vector ready to be written, produced off the database thread.
#[derive(Debug, Clone)]
pub struct Prepared {
    pub path: String,
    pub hash: String,
    pub vector: Vec<f32>,
    pub tags: Vec<SemanticTag>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Hit {
    pub path: String,
    pub score: f32,
}

pub struct SemanticStore {
    conn: Connection,
}

fn encode(v: &[f32]) -> Vec<u8> {
    v.iter().flat_map(|f| f.to_le_bytes()).collect()
}

fn decode(b: &[u8]) -> Vec<f32> {
    b.chunks_exact(4)
        .map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]]))
        .collect()
}

fn source_to_i(s: TagSource) -> i64 {
    match s {
        TagSource::User => 0,
        TagSource::LocalModel => 1,
    }
}

fn source_from_i(i: i64) -> TagSource {
    if i == 0 {
        TagSource::User
    } else {
        TagSource::LocalModel
    }
}

impl SemanticStore {
    pub fn open(path: &std::path::Path) -> Result<Self> {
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
            "CREATE TABLE IF NOT EXISTS vectors (
                path     TEXT PRIMARY KEY,
                hash     TEXT NOT NULL,
                embedder TEXT NOT NULL,
                dim      INTEGER NOT NULL,
                vec      BLOB NOT NULL
             ) WITHOUT ROWID;
             CREATE TABLE IF NOT EXISTS tags (
                path       TEXT NOT NULL,
                label      TEXT NOT NULL,
                source     INTEGER NOT NULL,
                confidence REAL NOT NULL,
                PRIMARY KEY (path, label)
             ) WITHOUT ROWID;",
        )?;
        Ok(Self { conn })
    }

    pub fn count(&self) -> Result<u64> {
        let n: i64 = self.conn.query_row("SELECT COUNT(*) FROM vectors", [], |r| r.get(0))?;
        Ok(n as u64)
    }

    /// Content hash a path was embedded from, if embedded with this embedder.
    pub fn stored_hash(&self, path: &str, embedder: &str) -> Result<Option<String>> {
        let mut st = self
            .conn
            .prepare_cached("SELECT hash FROM vectors WHERE path = ?1 AND embedder = ?2")?;
        Ok(st.query_row(params![path, embedder], |r| r.get(0)).optional()?)
    }

    pub fn vector_of(&self, path: &str, embedder: &str) -> Result<Option<Vec<f32>>> {
        let mut st = self
            .conn
            .prepare_cached("SELECT vec FROM vectors WHERE path = ?1 AND embedder = ?2")?;
        Ok(st
            .query_row(params![path, embedder], |r| r.get::<_, Vec<u8>>(0))
            .optional()?
            .map(|b| decode(&b)))
    }

    /// Every embedded path at or under `root`. Key range, not LIKE.
    pub fn paths_under(&self, root: &str) -> Result<Vec<String>> {
        let lo = format!("{root}{MAIN_SEPARATOR}");
        let next = char::from_u32(MAIN_SEPARATOR as u32 + 1).unwrap_or('\u{10FFFF}');
        let hi = format!("{root}{next}");
        let mut st = self
            .conn
            .prepare_cached("SELECT path FROM vectors WHERE path = ?1 OR (path >= ?2 AND path < ?3)")?;
        let rows = st
            .query_map(params![root, lo, hi], |r| r.get(0))?
            .collect::<rusqlite::Result<Vec<String>>>()?;
        Ok(rows)
    }

    /// Write prepared vectors and drop removed paths in one transaction. Automatic tags are
    /// replaced; tags the user added are kept.
    pub fn apply(&mut self, prepared: &[Prepared], removed: &[String], embedder: &str) -> Result<()> {
        let tx = self.conn.transaction()?;
        {
            let mut put = tx.prepare_cached(
                "INSERT OR REPLACE INTO vectors (path, hash, embedder, dim, vec) VALUES (?1, ?2, ?3, ?4, ?5)",
            )?;
            let mut clear_auto = tx.prepare_cached("DELETE FROM tags WHERE path = ?1 AND source = 1")?;
            let mut put_tag = tx.prepare_cached(
                "INSERT OR IGNORE INTO tags (path, label, source, confidence) VALUES (?1, ?2, ?3, ?4)",
            )?;
            for p in prepared {
                put.execute(params![
                    p.path,
                    p.hash,
                    embedder,
                    p.vector.len() as i64,
                    encode(&p.vector)
                ])?;
                clear_auto.execute([&p.path])?;
                for t in &p.tags {
                    put_tag.execute(params![p.path, t.label, source_to_i(t.source), f64::from(t.confidence)])?;
                }
            }
            let mut rm_v = tx.prepare_cached("DELETE FROM vectors WHERE path = ?1")?;
            let mut rm_t = tx.prepare_cached("DELETE FROM tags WHERE path = ?1")?;
            for path in removed {
                rm_v.execute([path])?;
                rm_t.execute([path])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Top `k` by cosine similarity, best first. Zero-score and incomparable vectors are omitted.
    pub fn search(&self, query: &[f32], k: usize, embedder: &str, exclude: Option<&str>) -> Result<Vec<Hit>> {
        let mut st = self
            .conn
            .prepare_cached("SELECT path, vec FROM vectors WHERE embedder = ?1 AND dim = ?2")?;
        let mut hits = Vec::new();
        let mut rows = st.query(params![embedder, query.len() as i64])?;
        while let Some(row) = rows.next()? {
            let path: String = row.get(0)?;
            if exclude == Some(path.as_str()) {
                continue;
            }
            let blob: Vec<u8> = row.get(1)?;
            if let Some(score) = cosine(query, &decode(&blob)).filter(|s| *s > 0.0) {
                hits.push(Hit { path, score });
            }
        }
        hits.sort_by(|a, b| b.score.total_cmp(&a.score).then_with(|| a.path.cmp(&b.path)));
        hits.truncate(k);
        Ok(hits)
    }

    /// Add or update a tag. Re-adding an existing label replaces it.
    pub fn add_tag(&self, path: &str, tag: &SemanticTag) -> Result<()> {
        self.conn.execute(
            "INSERT OR REPLACE INTO tags (path, label, source, confidence) VALUES (?1, ?2, ?3, ?4)",
            params![path, tag.label, source_to_i(tag.source), f64::from(tag.confidence)],
        )?;
        Ok(())
    }

    pub fn tags(&self, path: &str) -> Result<Vec<SemanticTag>> {
        let mut st = self.conn.prepare_cached(
            "SELECT label, source, confidence FROM tags WHERE path = ?1 ORDER BY source, confidence DESC, label",
        )?;
        let rows = st
            .query_map([path], |r| {
                Ok(SemanticTag {
                    label: r.get(0)?,
                    source: source_from_i(r.get(1)?),
                    confidence: r.get::<_, f64>(2)? as f32,
                    embedding: None,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    pub fn paths_with_tag(&self, label: &str) -> Result<Vec<String>> {
        let mut st = self
            .conn
            .prepare_cached("SELECT path FROM tags WHERE label = ?1 ORDER BY path")?;
        let rows = st
            .query_map([label], |r| r.get(0))?
            .collect::<rusqlite::Result<Vec<String>>>()?;
        Ok(rows)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn prep(path: &str, hash: &str, v: &[f32]) -> Prepared {
        Prepared {
            path: path.into(),
            hash: hash.into(),
            vector: v.to_vec(),
            tags: vec![],
        }
    }

    #[test]
    fn search_orders_by_similarity_and_excludes() {
        let mut s = SemanticStore::open_in_memory().unwrap();
        s.apply(
            &[
                prep("/a", "h", &[1.0, 0.0]),
                prep("/b", "h", &[0.9, 0.1]),
                prep("/c", "h", &[0.0, 1.0]),
            ],
            &[],
            "e",
        )
        .unwrap();
        let hits = s.search(&[1.0, 0.0], 5, "e", None).unwrap();
        assert_eq!(
            hits.iter().map(|h| h.path.as_str()).collect::<Vec<_>>(),
            ["/a", "/b"],
            "orthogonal omitted"
        );
        assert_eq!(s.search(&[1.0, 0.0], 1, "e", Some("/a")).unwrap()[0].path, "/b");
        assert!(s.search(&[1.0, 0.0], 5, "other-embedder", None).unwrap().is_empty());
        assert!(
            s.search(&[1.0, 0.0, 0.0], 5, "e", None).unwrap().is_empty(),
            "dimension mismatch"
        );
    }

    #[test]
    fn hash_tracking_and_removal() {
        let mut s = SemanticStore::open_in_memory().unwrap();
        s.apply(&[prep("/a", "h1", &[1.0])], &[], "e").unwrap();
        assert_eq!(s.stored_hash("/a", "e").unwrap().as_deref(), Some("h1"));
        assert_eq!(s.stored_hash("/a", "e2").unwrap(), None);
        s.apply(&[], &["/a".into()], "e").unwrap();
        assert_eq!(s.count().unwrap(), 0);
    }

    #[test]
    fn paths_under_is_exact() {
        let mut s = SemanticStore::open_in_memory().unwrap();
        let sep = MAIN_SEPARATOR;
        let p = |x: &str| x.replace('/', &sep.to_string());
        s.apply(
            &[
                prep(&p("/a/x"), "h", &[1.0]),
                prep(&p("/a_b/y"), "h", &[1.0]),
                prep(&p("/a/d/z"), "h", &[1.0]),
            ],
            &[],
            "e",
        )
        .unwrap();
        let mut got = s.paths_under(&p("/a")).unwrap();
        got.sort();
        assert_eq!(got, [p("/a/d/z"), p("/a/x")]);
    }

    #[test]
    fn user_tags_survive_re_embedding_but_auto_tags_are_replaced() {
        let mut s = SemanticStore::open_in_memory().unwrap();
        s.add_tag("/a", &SemanticTag::user("taxes")).unwrap();
        let auto = |l: &str| SemanticTag {
            label: l.into(),
            source: TagSource::LocalModel,
            confidence: 0.5,
            embedding: None,
        };
        let mut p = prep("/a", "h1", &[1.0]);
        p.tags = vec![auto("old")];
        s.apply(&[p], &[], "e").unwrap();
        let mut p = prep("/a", "h2", &[1.0]);
        p.tags = vec![auto("new")];
        s.apply(&[p], &[], "e").unwrap();
        let labels: Vec<_> = s.tags("/a").unwrap().into_iter().map(|t| t.label).collect();
        assert_eq!(labels, ["taxes", "new"]);
        assert_eq!(s.paths_with_tag("taxes").unwrap(), ["/a"]);
    }

    #[test]
    fn persists_across_reopen() {
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("s.db");
        SemanticStore::open(&path)
            .unwrap()
            .apply(&[prep("/a", "h", &[0.5, 0.5])], &[], "e")
            .unwrap();
        let s = SemanticStore::open(&path).unwrap();
        assert_eq!(s.vector_of("/a", "e").unwrap(), Some(vec![0.5, 0.5]));
    }

    /// Run with `cargo test -p aether-semantic --release -- --ignored --nocapture`.
    #[test]
    #[ignore = "perf check"]
    fn search_over_50k_vectors() {
        let mut s = SemanticStore::open_in_memory().unwrap();
        let mut seed = 0x9e37_79b9_7f4a_7c15u64;
        let mut next = move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed % 2000) as f32 / 1000.0 - 1.0
        };
        let rows: Vec<Prepared> = (0..50_000)
            .map(|i| prep(&format!("/f/{i}"), "h", &(0..256).map(|_| next()).collect::<Vec<_>>()))
            .collect();
        s.apply(&rows, &[], "e").unwrap();
        let q: Vec<f32> = (0..256).map(|_| next()).collect();
        let t = std::time::Instant::now();
        let hits = s.search(&q, 10, "e", None).unwrap();
        println!("searched 50000 vectors in {:?}", t.elapsed());
        assert_eq!(hits.len(), 10);
    }
}
