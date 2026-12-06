//! Aether core: pure domain + infrastructure, no UI, no platform specifics.

pub mod archive;
pub mod device;
pub mod entry;
pub mod error;
pub mod semantic;
pub mod settings;
pub mod temporal;

pub use error::{Error, Result};
