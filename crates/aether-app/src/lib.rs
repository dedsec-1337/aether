//! Shared engine pieces used by the CLI and the GUI.

pub mod state;

use std::path::PathBuf;

use anyhow::{bail, Result};

/// Where the index, event log, settings and semantic store live.
pub fn data_dir(arg: Option<PathBuf>) -> Result<PathBuf> {
    if let Some(d) = arg {
        return Ok(d);
    }
    let var = |k: &str| std::env::var_os(k).map(PathBuf::from).filter(|p| p.is_absolute());
    if let Some(x) = var("XDG_DATA_HOME") {
        return Ok(x.join("aether"));
    }
    if let Some(h) = var("HOME") {
        return Ok(h.join(".local/share/aether"));
    }
    if let Some(a) = var("APPDATA") {
        return Ok(a.join("aether"));
    }
    bail!("cannot locate a data directory; pass --data")
}
