use serde::{Deserialize, Serialize};

use super::Hlc;
use crate::entry::{EntryKind, NodeId};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Op {
    Create {
        parent: NodeId,
        name: String,
        kind: EntryKind,
    },
    Write {
        size: u64,
        content_hash: String,
    },
    Move {
        parent: NodeId,
        name: String,
    },
    Delete,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VersionEvent {
    /// Globally unique and totally ordered.
    pub id: Hlc,
    pub node: NodeId,
    pub op: Op,
}
