use std::fs::{self, File, OpenOptions};
use std::io::{BufReader, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use aether_core::temporal::{EventLog, HlcClock, ReplicaId};
use aether_index::{reconcile, IndexStore, ReconcileOptions, ReconcileReport};
use anyhow::{Context, Result};

/// Single local replica. Multi-device sync will assign distinct ids.
const LOCAL_REPLICA: ReplicaId = ReplicaId(1);

pub struct State {
    pub store: IndexStore,
    pub log: EventLog,
    clock: HlcClock,
    log_path: PathBuf,
}

impl State {
    pub fn open(data: &Path) -> Result<Self> {
        fs::create_dir_all(data).with_context(|| format!("creating {}", data.display()))?;
        let store = IndexStore::open(&data.join("index.db"))?;
        let log_path = data.join("events.jsonl");
        let log = match File::open(&log_path) {
            Ok(f) => {
                EventLog::read_jsonl(BufReader::new(f)).with_context(|| format!("reading {}", log_path.display()))?
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => EventLog::new(),
            Err(e) => return Err(e).with_context(|| format!("opening {}", log_path.display())),
        };
        let mut clock = HlcClock::new(LOCAL_REPLICA);
        if let Some(latest) = log.latest() {
            clock.observe(latest);
        }
        Ok(Self {
            store,
            log,
            clock,
            log_path,
        })
    }

    /// Reconcile `dir`, then append the new events to disk and memory. Events are written
    /// before the in-memory log is updated so a failed write cannot hide history.
    pub fn sync(&mut self, dir: &Path, deep: bool) -> Result<ReconcileReport> {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as u64);
        let opts = ReconcileOptions { deep, hash_files: true };
        let report = reconcile(&mut self.store, &mut self.clock, now, dir, opts)?;
        if !report.events.is_empty() {
            let file = OpenOptions::new().create(true).append(true).open(&self.log_path)?;
            let mut w = BufWriter::new(file);
            for ev in &report.events {
                serde_json::to_writer(&mut w, ev)?;
                w.write_all(b"\n")?;
            }
            w.flush()?;
            for ev in &report.events {
                self.log.append(ev.clone());
            }
        }
        Ok(report)
    }

    /// True if `dir` already has a row in the index (so a shallow pass is enough).
    pub fn is_indexed_dir(&self, dir: &Path) -> Result<bool> {
        let (Some(parent), Some(name)) = (
            dir.parent().and_then(Path::to_str),
            dir.file_name().and_then(|n| n.to_str()),
        ) else {
            return Ok(false);
        };
        Ok(self.store.get(parent, name)?.is_some())
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn events_survive_restart_and_clock_continues() {
        let data = tempfile::tempdir().unwrap();
        let tree = tempfile::tempdir().unwrap();
        fs::write(tree.path().join("a"), b"1").unwrap();

        let first = {
            let mut st = State::open(data.path()).unwrap();
            st.sync(tree.path(), true).unwrap();
            st.log.len()
        };
        assert!(first >= 3);

        fs::write(tree.path().join("b"), b"2").unwrap();
        let mut st = State::open(data.path()).unwrap();
        assert_eq!(st.log.len(), first, "log reloaded from disk");
        let before = st.log.latest().unwrap();
        st.sync(tree.path(), true).unwrap();
        assert!(st.log.latest().unwrap() > before);
        assert!(st.log.len() > first);
    }
}
