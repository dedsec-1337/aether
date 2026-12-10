//! Aether desktop UI.
//!
//! Everything that is not drawing lives here without any GUI dependency, so it can be unit
//! tested: the `model` (navigation, progressive disclosure, timeline, formatting) and the
//! `backend` (listing, history, search, previews). The `gui` module is a thin iced layer.

pub mod backend;
pub mod model;

#[cfg(feature = "gui")]
pub mod gui;
