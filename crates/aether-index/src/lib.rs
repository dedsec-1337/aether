//! Aether index: keeps a SQLite directory index in step with the real filesystem and
//! translates observed differences into `aether-core` version events.

mod error;
mod hash;
mod reconcile;
mod scan;
mod store;
pub mod watch;

pub use error::{IndexError, Result};
pub use reconcile::{reconcile, ReconcileOptions, ReconcileReport};
pub use store::{IndexStore, IndexedEntry};
