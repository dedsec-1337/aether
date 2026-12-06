use std::collections::HashMap;

use super::{Op, VersionEvent};
use crate::entry::{EntryKind, NodeId};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NodeState {
    pub parent: NodeId,
    pub name: String,
    pub kind: EntryKind,
    pub size: u64,
    pub content_hash: Option<String>,
    pub deleted: bool,
}

/// Tree state at a point in time.
#[derive(Debug, Clone, Default)]
pub struct Snapshot {
    nodes: HashMap<NodeId, NodeState>,
    /// Child index so listing a directory does not scan every node.
    children: HashMap<NodeId, Vec<NodeId>>,
}

/// Equality is over the tree itself; the child index is derived data.
impl PartialEq for Snapshot {
    fn eq(&self, other: &Self) -> bool {
        self.nodes == other.nodes
    }
}
impl Eq for Snapshot {}

impl Snapshot {
    /// Apply events; callers must supply them in `Hlc` order.
    pub(super) fn apply<'a>(events: impl IntoIterator<Item = &'a VersionEvent>) -> Self {
        let mut snap = Self::default();
        for ev in events {
            snap.apply_one(ev);
        }
        snap
    }

    fn apply_one(&mut self, ev: &VersionEvent) {
        match &ev.op {
            Op::Create { parent, name, kind } => {
                if self.nodes.contains_key(&ev.node) || ev.node == NodeId::ROOT {
                    return;
                }
                self.nodes.insert(
                    ev.node,
                    NodeState {
                        parent: *parent,
                        name: name.clone(),
                        kind: *kind,
                        size: 0,
                        content_hash: None,
                        deleted: false,
                    },
                );
                self.children.entry(*parent).or_default().push(ev.node);
            }
            Op::Write { size, content_hash } => {
                if let Some(n) = self.nodes.get_mut(&ev.node).filter(|n| !n.deleted) {
                    n.size = *size;
                    n.content_hash = Some(content_hash.clone());
                }
            }
            Op::Move { parent, name } => {
                // Moving a node under itself or a descendant would orphan a subtree.
                if self.nodes.get(&ev.node).is_none_or(|n| n.deleted) || self.is_self_or_descendant(*parent, ev.node) {
                    return;
                }
                if let Some(n) = self.nodes.get_mut(&ev.node) {
                    let old = n.parent;
                    n.parent = *parent;
                    n.name = name.clone();
                    if let Some(siblings) = self.children.get_mut(&old) {
                        siblings.retain(|c| *c != ev.node);
                    }
                    self.children.entry(*parent).or_default().push(ev.node);
                }
            }
            Op::Delete => {
                if let Some(n) = self.nodes.get_mut(&ev.node) {
                    n.deleted = true;
                }
            }
        }
    }

    /// True if `candidate` is `ancestor` or sits beneath it.
    fn is_self_or_descendant(&self, candidate: NodeId, ancestor: NodeId) -> bool {
        let mut cur = candidate;
        // Depth bound guards against any pre-existing malformed chain.
        for _ in 0..=self.nodes.len() {
            if cur == ancestor {
                return true;
            }
            match self.nodes.get(&cur) {
                Some(n) => cur = n.parent,
                None => return false,
            }
        }
        true
    }

    pub fn get(&self, node: NodeId) -> Option<&NodeState> {
        self.nodes.get(&node).filter(|n| !n.deleted)
    }

    /// True if `node` and every ancestor up to the root are live.
    fn is_live(&self, node: NodeId) -> bool {
        let mut cur = node;
        for _ in 0..=self.nodes.len() {
            if cur == NodeId::ROOT {
                return true;
            }
            match self.get(cur) {
                Some(n) => cur = n.parent,
                None => return false,
            }
        }
        false
    }

    /// Live children of `parent`, sorted by name.
    pub fn list_dir(&self, parent: NodeId) -> Vec<(NodeId, &NodeState)> {
        if !self.is_live(parent) {
            return Vec::new();
        }
        let mut out: Vec<_> = self
            .children
            .get(&parent)
            .into_iter()
            .flatten()
            .filter_map(|id| self.get(*id).map(|n| (*id, n)))
            .collect();
        out.sort_by(|a, b| a.1.name.cmp(&b.1.name).then(a.0.cmp(&b.0)));
        out
    }

    /// Slash-joined path from the root, or `None` if the node or an ancestor is gone.
    pub fn path_of(&self, node: NodeId) -> Option<String> {
        let mut parts = Vec::new();
        let mut cur = node;
        for _ in 0..=self.nodes.len() {
            if cur == NodeId::ROOT {
                parts.reverse();
                return Some(format!("/{}", parts.join("/")));
            }
            let n = self.get(cur)?;
            parts.push(n.name.as_str());
            cur = n.parent;
        }
        None
    }

    pub fn len(&self) -> usize {
        self.nodes.values().filter(|n| !n.deleted).count()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}
