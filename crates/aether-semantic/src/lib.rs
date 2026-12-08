//! Semantic layer: files are linked by content, not only by path. Everything here is local;
//! there is no network code in this crate.
//!
//! The shipped `HashingEmbedder` is a deterministic feature-hashing text embedder (words plus
//! character trigrams). It captures shared vocabulary and tolerates typos and word forms, but it
//! is not a neural model. The `Embedder` trait is the seam where a local candle model plugs in.

mod embed;
mod error;
mod extract;
mod pipeline;
mod store;

pub use embed::{Embedder, HashingEmbedder, DIM};
pub use error::{Result, SemanticError};
pub use extract::{auto_tags, category};
pub use pipeline::{embed_index, EmbedReport};
pub use store::{Hit, Prepared, SemanticStore};
