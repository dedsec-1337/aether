//! Blocking operations behind the UI: listing (now and in the past), archives, search,
//! previews, settings. The GUI calls these from background tasks, never from its draw loop.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use aether_app::state::State;
use aether_core::archive::VirtualArchive;
use aether_core::entry::{EntryKind, NodeId};
use aether_core::semantic::SemanticTag;
use aether_core::settings::Settings;
use aether_core::temporal::Snapshot;
use aether_platform::sandbox::select_sandbox;
use aether_preview::preview_sandboxed;
use aether_semantic::{embed_index, Embedder, HashingEmbedder, Hit, SemanticStore};
use anyhow::{Context, Result};

use crate::model::{describe_preview, is_archive_name, Location, Row};

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

pub struct Backend {
    data: PathBuf,
    state: State,
    settings: Settings,
    archives: HashMap<PathBuf, Arc<VirtualArchive>>,
    /// Executable started as `<exe> __preview <file>` inside the sandbox.
    helper_exe: PathBuf,
}

impl Backend {
    pub fn open(data: &Path, helper_exe: PathBuf) -> Result<Self> {
        let settings = Settings::load(&data.join("settings.toml"))?;
        Ok(Self {
            data: data.to_path_buf(),
            state: State::open(data)?,
            settings,
            archives: HashMap::new(),
            helper_exe,
        })
    }

    pub fn settings(&self) -> &Settings {
        &self.settings
    }

    pub fn set_settings(&mut self, s: Settings) -> Result<()> {
        s.save(&self.data.join("settings.toml"))?;
        self.settings = s;
        Ok(())
    }

    /// Oldest recorded moment and the latest one, for the scrubber.
    pub fn timeline_bounds(&self) -> Option<(u64, u64)> {
        let first = self.state.log.earliest()?.wall_ms;
        let last = self.state.log.latest()?.wall_ms;
        Some((first, last.max(now_ms())))
    }

    pub fn event_count(&self) -> usize {
        self.state.log.len()
    }

    /// One line per recent event, newest first, for the Advanced view.
    pub fn recent_events(&self, n: usize) -> Vec<String> {
        let snap = self.state.log.current();
        self.state
            .log
            .recent(n)
            .map(|e| {
                let name = snap.path_of(e.node).unwrap_or_else(|| format!("node {}", e.node.0));
                format!("{} {:?} {}", e.id.wall_ms, e.op, name)
            })
            .collect()
    }

    pub fn list(&mut self, loc: &Location, at: Option<u64>) -> Result<Vec<Row>> {
        let mut rows = match loc {
            Location::Dir(dir) => match at {
                None => self.list_now(dir)?,
                Some(t) => self.list_at(dir, t)?,
            },
            Location::Archive { file, inner } => self.list_archive(file, inner)?,
        };
        if !self.settings.files.show_hidden {
            rows.retain(|r| !r.name.starts_with('.'));
        }
        rows.sort_by(|a, b| {
            b.is_dir()
                .cmp(&a.is_dir())
                .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
        });
        Ok(rows)
    }

    /// Bring the index up to date for `dir` (and record what changed), then read it back.
    fn list_now(&mut self, dir: &Path) -> Result<Vec<Row>> {
        // A shallow pass tracks `dir` itself too, so history can always find its node.
        self.state.sync(dir, false)?;
        let dir_s = dir
            .to_str()
            .with_context(|| format!("{} is not valid UTF-8", dir.display()))?;
        let archive_ok = self.settings.files.archive_as_folder;
        Ok(self
            .state
            .store
            .list_dir(dir_s)?
            .into_iter()
            .map(|e| Row {
                path: dir.join(&e.name),
                openable_archive: archive_ok && e.kind == EntryKind::File && is_archive_name(&e.name),
                name: e.name,
                kind: e.kind,
                size: e.size,
                node: Some(e.node),
                hash: e.hash,
            })
            .collect())
    }

    fn list_at(&self, dir: &Path, at: u64) -> Result<Vec<Row>> {
        let snap = self.state.log.scrub_to(at);
        let Some(node) = self.node_for_dir(dir, &snap) else {
            return Ok(Vec::new());
        };
        Ok(snap
            .list_dir(node)
            .into_iter()
            .map(|(id, n)| Row {
                path: dir.join(&n.name),
                openable_archive: false, // history is read-only metadata; bytes are not versioned yet
                name: n.name.clone(),
                kind: n.kind,
                size: n.size,
                node: Some(id),
                hash: n.content_hash.clone(),
            })
            .collect())
    }

    /// Resolve a filesystem directory to its node as of `snap`: find the nearest ancestor the
    /// index knows today, then walk down by name through the historical tree. This also works
    /// for directories that no longer exist.
    fn node_for_dir(&self, dir: &Path, snap: &Snapshot) -> Option<NodeId> {
        let mut tail: Vec<String> = Vec::new();
        let mut cur = dir.to_path_buf();
        let anchor = loop {
            let name = cur.file_name()?.to_str()?.to_owned();
            let parent = cur.parent()?;
            if let Ok(Some(e)) = self.state.store.get(parent.to_str()?, &name) {
                break e.node;
            }
            tail.push(name);
            cur = parent.to_path_buf();
        };
        tail.iter().rev().try_fold(anchor, |node, name| {
            snap.list_dir(node)
                .into_iter()
                .find(|(_, n)| &n.name == name)
                .map(|(id, _)| id)
        })
    }

    fn list_archive(&mut self, file: &Path, inner: &str) -> Result<Vec<Row>> {
        let arc = match self.archives.get(file) {
            Some(a) => Arc::clone(a),
            None => {
                let a = Arc::new(VirtualArchive::open(file).with_context(|| format!("opening {}", file.display()))?);
                self.archives.insert(file.to_path_buf(), Arc::clone(&a));
                a
            }
        };
        Ok(arc
            .list_dir(inner)?
            .into_iter()
            .map(|e| Row {
                name: e.name().to_owned(),
                kind: e.kind,
                size: e.size,
                path: PathBuf::from(&e.path),
                node: None,
                hash: None,
                openable_archive: false,
            })
            .collect())
    }

    /// Where activating `row` leads, if anywhere.
    pub fn open_target(&self, loc: &Location, row: &Row) -> Option<Location> {
        match loc {
            Location::Dir(_) if row.is_dir() => Some(Location::Dir(row.path.clone())),
            Location::Dir(_) if row.openable_archive => Some(Location::Archive {
                file: row.path.clone(),
                inner: String::new(),
            }),
            Location::Archive { file, .. } if row.is_dir() => Some(Location::Archive {
                file: file.clone(),
                inner: row.path.to_string_lossy().into_owned(),
            }),
            _ => None,
        }
    }

    /// Text for the preview pane. Files on disk are parsed in the sandboxed helper.
    pub fn preview(&self, loc: &Location, row: &Row) -> Result<String> {
        match loc {
            Location::Dir(_) if !row.is_dir() => {
                let sandbox = select_sandbox(self.settings.security.sandbox_previews)?;
                let p = preview_sandboxed(&*sandbox, &self.helper_exe, &row.path)?;
                Ok(describe_preview(sandbox.name(), &p))
            }
            Location::Dir(_) => Ok(format!("Folder\n{}", row.path.display())),
            Location::Archive { .. } => Ok(format!(
                "Inside an archive\n{}\n{}\n\nContents are listed without extracting; open the archive's folder to browse.",
                row.name,
                crate::model::human_size(row.size)
            )),
        }
    }

    /// Index and embed `dir` so its files become searchable by content.
    pub fn embed(&mut self, dir: &Path) -> Result<String> {
        anyhow::ensure!(
            self.settings.semantic.enabled,
            "the semantic layer is switched off in settings"
        );
        self.state.sync(dir, true)?;
        let mut sem = SemanticStore::open(&self.data.join("semantic.db"))?;
        let r = embed_index(
            &mut sem,
            &self.state.store,
            dir,
            &HashingEmbedder,
            self.settings.semantic.auto_tag,
        )?;
        Ok(format!(
            "Embedded {} files ({} unchanged, {} removed)",
            r.embedded, r.unchanged, r.removed
        ))
    }

    pub fn search(&self, query: &str, k: usize) -> Result<Vec<Hit>> {
        let sem = SemanticStore::open(&self.data.join("semantic.db"))?;
        Ok(sem.search(&HashingEmbedder.embed(query), k, HashingEmbedder.id(), None)?)
    }

    pub fn tags(&self, path: &Path) -> Result<Vec<SemanticTag>> {
        let sem = SemanticStore::open(&self.data.join("semantic.db"))?;
        Ok(sem.tags(&path.to_string_lossy())?)
    }

    pub fn add_tag(&self, path: &Path, label: &str) -> Result<()> {
        let sem = SemanticStore::open(&self.data.join("semantic.db"))?;
        Ok(sem.add_tag(&path.to_string_lossy(), &SemanticTag::user(label))?)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use std::fs;
    use std::thread::sleep;
    use std::time::Duration;

    fn rig() -> (tempfile::TempDir, tempfile::TempDir, Backend) {
        let data = tempfile::tempdir().unwrap();
        let tree = tempfile::tempdir().unwrap();
        let b = Backend::open(data.path(), PathBuf::from("/nonexistent")).unwrap();
        (data, tree, b)
    }

    fn names(rows: &[Row]) -> Vec<String> {
        rows.iter().map(|r| r.name.clone()).collect()
    }

    #[test]
    fn lists_dirs_first_and_hides_dotfiles_by_default() {
        let (_d, t, mut b) = rig();
        fs::create_dir(t.path().join("zdir")).unwrap();
        fs::write(t.path().join("b.txt"), "x").unwrap();
        fs::write(t.path().join("A.txt"), "x").unwrap();
        fs::write(t.path().join(".secret"), "x").unwrap();
        let loc = Location::Dir(t.path().to_path_buf());
        assert_eq!(names(&b.list(&loc, None).unwrap()), ["zdir", "A.txt", "b.txt"]);

        let mut s = b.settings().clone();
        s.files.show_hidden = true;
        b.set_settings(s).unwrap();
        assert!(names(&b.list(&loc, None).unwrap()).contains(&".secret".to_owned()));
    }

    #[test]
    fn scrubbing_shows_a_deleted_file_and_a_deleted_folder() {
        let (_d, t, mut b) = rig();
        let sub = t.path().join("sub");
        fs::create_dir(&sub).unwrap();
        fs::write(sub.join("old.txt"), "hello").unwrap();
        let root = Location::Dir(t.path().to_path_buf());
        let subloc = Location::Dir(sub.clone());
        b.list(&subloc, None).unwrap();
        sleep(Duration::from_millis(25));
        let before = now_ms();
        sleep(Duration::from_millis(25));

        fs::remove_dir_all(&sub).unwrap();
        assert!(names(&b.list(&root, None).unwrap()).is_empty(), "gone today");

        // The folder and its file are visible in the past, though neither exists now.
        assert_eq!(names(&b.list(&root, Some(before)).unwrap()), ["sub"]);
        assert_eq!(names(&b.list(&subloc, Some(before)).unwrap()), ["old.txt"]);
        assert!(b.list(&subloc, None).unwrap().is_empty());
    }

    #[test]
    fn history_shows_old_sizes() {
        let (_d, t, mut b) = rig();
        let f = t.path().join("f.txt");
        fs::write(&f, "123").unwrap();
        let loc = Location::Dir(t.path().to_path_buf());
        b.list(&loc, None).unwrap();
        sleep(Duration::from_millis(25));
        let before = now_ms();
        sleep(Duration::from_millis(25));
        fs::write(&f, "1234567890").unwrap();
        assert_eq!(b.list(&loc, None).unwrap()[0].size, 10);
        assert_eq!(b.list(&loc, Some(before)).unwrap()[0].size, 3);
    }

    #[test]
    fn timeline_covers_recorded_history() {
        let (_d, t, mut b) = rig();
        assert!(b.timeline_bounds().is_none());
        fs::write(t.path().join("a"), "x").unwrap();
        b.list(&Location::Dir(t.path().to_path_buf()), None).unwrap();
        let (lo, hi) = b.timeline_bounds().unwrap();
        assert!(lo <= hi && b.event_count() > 0);
        assert!(!b.recent_events(5).is_empty());
    }

    #[test]
    fn archives_open_as_folders_when_enabled() {
        use std::io::Write;
        let (_d, t, mut b) = rig();
        let zip = t.path().join("a.zip");
        let mut w = zip::ZipWriter::new(fs::File::create(&zip).unwrap());
        let o = zip::write::SimpleFileOptions::default();
        w.start_file("docs/readme.md", o).unwrap();
        w.write_all(b"hi").unwrap();
        w.finish().unwrap();

        let loc = Location::Dir(t.path().to_path_buf());
        let rows = b.list(&loc, None).unwrap();
        let row = rows.iter().find(|r| r.name == "a.zip").unwrap();
        let inside = b.open_target(&loc, row).unwrap();
        assert_eq!(names(&b.list(&inside, None).unwrap()), ["docs"]);
        let docs = b.list(&inside, None).unwrap().remove(0);
        let deeper = b.open_target(&inside, &docs).unwrap();
        assert_eq!(names(&b.list(&deeper, None).unwrap()), ["readme.md"]);

        let mut s = b.settings().clone();
        s.files.archive_as_folder = false;
        b.set_settings(s).unwrap();
        let rows = b.list(&loc, None).unwrap();
        assert!(
            b.open_target(&loc, rows.iter().find(|r| r.name == "a.zip").unwrap())
                .is_none(),
            "toggle respected"
        );
    }

    #[test]
    fn embed_then_search_and_tag() {
        let (_d, t, mut b) = rig();
        fs::write(t.path().join("notes.md"), "cargo builds rust crates in a workspace").unwrap();
        fs::write(t.path().join("food.txt"), "eggs flour sugar butter pancakes").unwrap();
        assert!(b.embed(t.path()).unwrap().starts_with("Embedded 2"));
        let hits = b.search("rust cargo", 5).unwrap();
        assert!(hits[0].path.ends_with("notes.md"));
        let p = t.path().join("notes.md");
        b.add_tag(&p, "work").unwrap();
        assert_eq!(b.tags(&p).unwrap()[0].label, "work");
    }

    #[test]
    fn settings_persist_and_embed_respects_the_switch() {
        let (d, t, mut b) = rig();
        let mut s = b.settings().clone();
        s.semantic.enabled = false;
        s.ui.mode = aether_core::settings::UserMode::Advanced;
        b.set_settings(s).unwrap();
        assert!(b.embed(t.path()).is_err());
        let again = Backend::open(d.path(), PathBuf::from("/x")).unwrap();
        assert_eq!(again.settings().ui.mode, aether_core::settings::UserMode::Advanced);
    }

    #[test]
    fn preview_without_a_helper_is_a_clean_error() {
        let (_d, t, b) = rig();
        let f = t.path().join("x.txt");
        fs::write(&f, "x").unwrap();
        let row = Row {
            name: "x.txt".into(),
            kind: EntryKind::File,
            size: 1,
            path: f,
            node: None,
            hash: None,
            openable_archive: false,
        };
        let loc = Location::Dir(t.path().to_path_buf());
        assert!(b.preview(&loc, &row).is_err());
    }
}
