//! Event-sourced, operation-based CRDT over the filesystem tree.
//!
//! Every event carries a hybrid logical clock stamp, unique per replica. Events are
//! applied in total `Hlc` order, so any two replicas holding the same event set
//! derive the same tree. Merge is set union keyed by `Hlc`: commutative, associative,
//! idempotent.

mod clock;
mod event;
mod log;
mod snapshot;

pub use clock::{Hlc, HlcClock, ReplicaId};
pub use event::{Op, VersionEvent};
pub use log::EventLog;
pub use snapshot::{NodeState, Snapshot};
