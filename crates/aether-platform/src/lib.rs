//! Aether platform layer. Everything that touches the operating system sits behind a trait
//! here so the core and the UI stay portable and testable.

pub mod a11y;
pub mod devices;
mod error;
pub mod fsops;
pub mod recycle;
pub mod sandbox;
pub mod tasks;

pub use error::{Error, Result};
