use std::collections::HashSet;
use std::path::Path;

use aether_core::entry::EntryKind;
use aether_index::{IndexStore, IndexedEntry};
use rayon::prelude::*;

use crate::embed::Embedder;
use crate::error::{Result, SemanticError};
use crate::extract::{auto_tags, text_for};
use crate::store::{Prepared, SemanticStore};

#[derive(Debug, Default, PartialEq, Eq)]
pub struct EmbedReport {
    pub embedded: usize,
    pub unchanged: usize,
    pub removed: usize,
}

/// Embed every hashed file under `root` whose content changed since it was last embedded, and
/// forget files that left the index. Extraction and embedding run on the rayon pool; the
/// database is written once, in a single transaction.
pub fn embed_index(
    sem: &mut SemanticStore,
    idx: &IndexStore,
    root: &Path,
    embedder: &dyn Embedder,
    auto_tag: bool,
) -> Result<EmbedReport> {
    let root_s = root
        .to_str()
        .ok_or_else(|| SemanticError::NonUtf8(root.to_path_buf()))?;
    let files: Vec<IndexedEntry> = idx
        .subtree(root_s)?
        .into_iter()
        .filter(|e| e.kind == EntryKind::File && e.hash.is_some())
        .collect();
    let live: HashSet<String> = files.iter().map(IndexedEntry::path).collect();

    let mut todo = Vec::new();
    for e in &files {
        if sem.stored_hash(&e.path(), embedder.id())? != e.hash {
            todo.push(e);
        }
    }
    let removed: Vec<String> = sem
        .paths_under(root_s)?
        .into_iter()
        .filter(|p| !live.contains(p))
        .collect();

    let prepared: Vec<Prepared> = todo
        .par_iter()
        .filter_map(|e| {
            let path = e.path();
            match text_for(Path::new(&path), &e.name) {
                Ok(text) => Some(Prepared {
                    tags: if auto_tag {
                        auto_tags(&e.name, &text)
                    } else {
                        Vec::new()
                    },
                    vector: embedder.embed(&text),
                    hash: e.hash.clone().unwrap_or_default(),
                    path,
                }),
                Err(err) => {
                    tracing::warn!(path, error = %err, "skipping unreadable file");
                    None
                }
            }
        })
        .collect();

    sem.apply(&prepared, &removed, embedder.id())?;
    Ok(EmbedReport {
        embedded: prepared.len(),
        unchanged: files.len() - todo.len(),
        removed: removed.len(),
    })
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::embed::HashingEmbedder;
    use aether_core::temporal::{HlcClock, ReplicaId};
    use aether_index::{reconcile, ReconcileOptions};
    use std::fs;

    struct Rig {
        idx: IndexStore,
        clock: HlcClock,
        sem: SemanticStore,
    }

    impl Rig {
        fn new() -> Self {
            Self {
                idx: IndexStore::open_in_memory().unwrap(),
                clock: HlcClock::new(ReplicaId(1)),
                sem: SemanticStore::open_in_memory().unwrap(),
            }
        }
        fn run(&mut self, root: &Path) -> EmbedReport {
            reconcile(&mut self.idx, &mut self.clock, 1, root, ReconcileOptions::default()).unwrap();
            embed_index(&mut self.sem, &self.idx, root, &HashingEmbedder, true).unwrap()
        }
        fn search(&self, q: &str) -> Vec<String> {
            let v = HashingEmbedder.embed(q);
            self.sem
                .search(&v, 10, HashingEmbedder.id(), None)
                .unwrap()
                .into_iter()
                .map(|h| h.path)
                .collect()
        }
    }

    fn corpus(root: &Path) {
        fs::write(
            root.join("build_notes.md"),
            "cargo build compiles the rust crates in the workspace; cargo test runs the rust tests; cargo clippy and cargo fmt check the rust code",
        )
        .unwrap();
        fs::write(
            root.join("pancakes.txt"),
            "whisk eggs and milk, fold in flour and sugar, then fry the pancakes in butter",
        )
        .unwrap();
        fs::write(root.join("holiday_budget.csv"), "flights,hotel,food\n400,900,250\n").unwrap();
    }

    #[test]
    fn finds_files_by_content_not_by_name() {
        let d = tempfile::tempdir().unwrap();
        corpus(d.path());
        let mut rig = Rig::new();
        assert_eq!(
            rig.run(d.path()),
            EmbedReport {
                embedded: 3,
                unchanged: 0,
                removed: 0
            }
        );
        let hits = rig.search("how do I compile a rust crate with cargo");
        assert!(hits[0].ends_with("build_notes.md"), "{hits:?}");
        assert!(rig.search("breakfast recipe with eggs and flour")[0].ends_with("pancakes.txt"));
        assert!(rig.search("hotel and flights for the trip")[0].ends_with("holiday_budget.csv"));
    }

    #[test]
    fn similar_files_link_up() {
        let d = tempfile::tempdir().unwrap();
        corpus(d.path());
        fs::write(
            d.path().join("ci.md"),
            "the rust workspace builds with cargo in continuous integration",
        )
        .unwrap();
        let mut rig = Rig::new();
        rig.run(d.path());
        let notes = d.path().join("build_notes.md").to_string_lossy().into_owned();
        let v = rig.sem.vector_of(&notes, HashingEmbedder.id()).unwrap().unwrap();
        let hits = rig.sem.search(&v, 3, HashingEmbedder.id(), Some(&notes)).unwrap();
        assert!(hits[0].path.ends_with("ci.md"), "{hits:?}");
    }

    #[test]
    fn incremental_edit_delete_and_tags() {
        let d = tempfile::tempdir().unwrap();
        corpus(d.path());
        let mut rig = Rig::new();
        rig.run(d.path());
        assert_eq!(
            rig.run(d.path()),
            EmbedReport {
                embedded: 0,
                unchanged: 3,
                removed: 0
            }
        );

        fs::write(
            d.path().join("pancakes.txt"),
            "now about quantum physics and particle detectors only",
        )
        .unwrap();
        fs::remove_file(d.path().join("holiday_budget.csv")).unwrap();
        assert_eq!(
            rig.run(d.path()),
            EmbedReport {
                embedded: 1,
                unchanged: 1,
                removed: 1
            }
        );
        assert!(rig.search("particle physics")[0].ends_with("pancakes.txt"));
        assert!(rig
            .search("hotel flights")
            .iter()
            .all(|p| !p.ends_with("holiday_budget.csv")));

        let notes = d.path().join("build_notes.md").to_string_lossy().into_owned();
        let labels: Vec<_> = rig.sem.tags(&notes).unwrap().into_iter().map(|t| t.label).collect();
        assert!(
            labels.contains(&"document".to_string()) && labels.contains(&"cargo".to_string()),
            "{labels:?}"
        );
    }

    #[test]
    fn auto_tagging_can_be_switched_off() {
        let d = tempfile::tempdir().unwrap();
        corpus(d.path());
        let mut idx = IndexStore::open_in_memory().unwrap();
        let mut clock = HlcClock::new(ReplicaId(1));
        reconcile(&mut idx, &mut clock, 1, d.path(), ReconcileOptions::default()).unwrap();
        let mut sem = SemanticStore::open_in_memory().unwrap();
        embed_index(&mut sem, &idx, d.path(), &HashingEmbedder, false).unwrap();
        let notes = d.path().join("build_notes.md").to_string_lossy().into_owned();
        assert!(sem.tags(&notes).unwrap().is_empty());
    }
}
