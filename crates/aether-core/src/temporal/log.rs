use std::collections::BTreeMap;
use std::io::{BufRead, Write};
use std::ops::Bound;

use super::{Hlc, Snapshot, VersionEvent};
use crate::entry::NodeId;
use crate::error::{Error, Result};

/// Append-only, queryable event log. Ordered by `Hlc`.
#[derive(Debug, Clone, Default)]
pub struct EventLog {
    events: BTreeMap<Hlc, VersionEvent>,
}

impl EventLog {
    pub fn new() -> Self {
        Self::default()
    }

    /// Idempotent. Returns `true` if the event was new.
    pub fn append(&mut self, event: VersionEvent) -> bool {
        self.events.insert(event.id, event).is_none()
    }

    /// CRDT merge: set union. Returns the number of new events.
    pub fn merge(&mut self, other: &EventLog) -> usize {
        other.events.values().filter(|e| self.append((*e).clone())).count()
    }

    pub fn len(&self) -> usize {
        self.events.len()
    }

    pub fn is_empty(&self) -> bool {
        self.events.is_empty()
    }

    pub fn latest(&self) -> Option<Hlc> {
        self.events.keys().next_back().copied()
    }

    pub fn earliest(&self) -> Option<Hlc> {
        self.events.keys().next().copied()
    }

    /// The newest `n` events, newest first.
    pub fn recent(&self, n: usize) -> impl Iterator<Item = &VersionEvent> {
        self.events.values().rev().take(n)
    }

    /// Tree state as of `at`, inclusive.
    pub fn snapshot_at(&self, at: Hlc) -> Snapshot {
        Snapshot::apply(
            self.events
                .range((Bound::Unbounded, Bound::Included(at)))
                .map(|(_, e)| e),
        )
    }

    /// Scrub to a wall-clock timestamp in milliseconds since the Unix epoch.
    pub fn scrub_to(&self, wall_ms: u64) -> Snapshot {
        self.snapshot_at(Hlc::upper_bound(wall_ms))
    }

    pub fn current(&self) -> Snapshot {
        Snapshot::apply(self.events.values())
    }

    /// Per-node history, oldest first.
    pub fn history(&self, node: NodeId) -> impl Iterator<Item = &VersionEvent> {
        self.events.values().filter(move |e| e.node == node)
    }

    pub fn write_jsonl(&self, mut out: impl Write) -> Result<()> {
        for ev in self.events.values() {
            serde_json::to_writer(&mut out, ev).map_err(|e| Error::LogCorrupt {
                line: 0,
                reason: e.to_string(),
            })?;
            out.write_all(b"\n")?;
        }
        Ok(())
    }

    pub fn read_jsonl(input: impl BufRead) -> Result<Self> {
        let mut log = Self::new();
        for (i, line) in input.lines().enumerate() {
            let line = line?;
            if line.trim().is_empty() {
                continue;
            }
            let ev: VersionEvent = serde_json::from_str(&line).map_err(|e| Error::LogCorrupt {
                line: i + 1,
                reason: e.to_string(),
            })?;
            log.append(ev);
        }
        Ok(log)
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::entry::EntryKind;
    use crate::temporal::{HlcClock, Op, ReplicaId};

    fn create(clock: &mut HlcClock, ms: u64, node: u64, parent: u64, name: &str, kind: EntryKind) -> VersionEvent {
        VersionEvent {
            id: clock.tick(ms),
            node: NodeId(node),
            op: Op::Create {
                parent: NodeId(parent),
                name: name.into(),
                kind,
            },
        }
    }

    fn mv(clock: &mut HlcClock, ms: u64, node: u64, parent: u64, name: &str) -> VersionEvent {
        VersionEvent {
            id: clock.tick(ms),
            node: NodeId(node),
            op: Op::Move {
                parent: NodeId(parent),
                name: name.into(),
            },
        }
    }

    #[test]
    fn scrub_shows_past_state() {
        let mut c = HlcClock::new(ReplicaId(1));
        let mut log = EventLog::new();
        log.append(create(&mut c, 100, 1, 0, "docs", EntryKind::Dir));
        log.append(create(&mut c, 200, 2, 1, "a.txt", EntryKind::File));
        log.append(mv(&mut c, 300, 2, 1, "b.txt"));
        log.append(VersionEvent {
            id: c.tick(400),
            node: NodeId(2),
            op: Op::Delete,
        });

        assert_eq!(log.scrub_to(150).len(), 1);
        assert_eq!(log.scrub_to(250).path_of(NodeId(2)).as_deref(), Some("/docs/a.txt"));
        assert_eq!(log.scrub_to(350).path_of(NodeId(2)).as_deref(), Some("/docs/b.txt"));
        assert!(log.scrub_to(450).get(NodeId(2)).is_none());
        assert!(log.scrub_to(50).is_empty());
    }

    #[test]
    fn merge_converges_regardless_of_order() {
        let (mut ca, mut cb) = (HlcClock::new(ReplicaId(1)), HlcClock::new(ReplicaId(2)));
        let mut a = EventLog::new();
        let mut b = EventLog::new();
        a.append(create(&mut ca, 100, 1, 0, "x", EntryKind::Dir));
        b.append(create(&mut cb, 100, 2, 0, "y", EntryKind::Dir));
        a.append(mv(&mut ca, 200, 1, 2, "x2"));
        b.append(mv(&mut cb, 200, 2, 1, "y2"));

        let mut ab = a.clone();
        ab.merge(&b);
        let mut ba = b.clone();
        ba.merge(&a);
        assert_eq!(ab.current(), ba.current());
        let snap = ab.current();
        assert!(snap.path_of(NodeId(1)).is_some() && snap.path_of(NodeId(2)).is_some());
    }

    #[test]
    fn append_and_merge_are_idempotent() {
        let mut c = HlcClock::new(ReplicaId(1));
        let mut a = EventLog::new();
        let ev = create(&mut c, 1, 1, 0, "x", EntryKind::File);
        assert!(a.append(ev.clone()));
        assert!(!a.append(ev));
        let copy = a.clone();
        assert_eq!(a.merge(&copy), 0);
        assert_eq!(a.len(), 1);
    }

    #[test]
    fn deleted_parent_hides_children() {
        let mut c = HlcClock::new(ReplicaId(1));
        let mut log = EventLog::new();
        log.append(create(&mut c, 1, 1, 0, "d", EntryKind::Dir));
        log.append(create(&mut c, 2, 2, 1, "f", EntryKind::File));
        log.append(VersionEvent {
            id: c.tick(3),
            node: NodeId(1),
            op: Op::Delete,
        });
        let snap = log.current();
        assert!(snap.list_dir(NodeId(1)).is_empty());
        assert!(snap.path_of(NodeId(2)).is_none());
    }

    #[test]
    fn jsonl_roundtrip() {
        let mut c = HlcClock::new(ReplicaId(7));
        let mut log = EventLog::new();
        log.append(create(&mut c, 1, 1, 0, "d", EntryKind::Dir));
        log.append(VersionEvent {
            id: c.tick(2),
            node: NodeId(1),
            op: Op::Write {
                size: 3,
                content_hash: "ab".into(),
            },
        });
        let mut buf = Vec::new();
        log.write_jsonl(&mut buf).unwrap();
        let back = EventLog::read_jsonl(buf.as_slice()).unwrap();
        assert_eq!(back.current(), log.current());
        assert_eq!(back.len(), 2);
    }

    #[test]
    fn move_updates_listings() {
        let mut c = HlcClock::new(ReplicaId(1));
        let mut log = EventLog::new();
        log.append(create(&mut c, 1, 1, 0, "a", EntryKind::Dir));
        log.append(create(&mut c, 2, 2, 0, "b", EntryKind::Dir));
        log.append(create(&mut c, 3, 3, 1, "f", EntryKind::File));
        log.append(mv(&mut c, 4, 3, 2, "g"));
        let snap = log.current();
        assert!(snap.list_dir(NodeId(1)).is_empty());
        let moved: Vec<_> = snap.list_dir(NodeId(2)).iter().map(|(_, n)| n.name.clone()).collect();
        assert_eq!(moved, ["g"]);
        // Before the move, the file was still under "a".
        assert_eq!(log.scrub_to(3).list_dir(NodeId(1)).len(), 1);
    }

    #[test]
    fn corrupt_line_reports_position() {
        let err = EventLog::read_jsonl(&b"not json\n"[..]).unwrap_err();
        assert!(matches!(err, Error::LogCorrupt { line: 1, .. }));
    }
}
