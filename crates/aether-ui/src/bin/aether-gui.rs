//! `aether-gui [--data DIR] [START_DIR]`
//!
//! This executable doubles as the sandboxed preview helper: `aether-gui __preview <file>`
//! parses one file and prints a JSON summary, exactly like `aether __preview`.

use std::path::PathBuf;

use aether_ui::gui::{run, Config};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args_os().skip(1);
    let first = args.next();
    if first.as_deref() == Some(std::ffi::OsStr::new(aether_preview::HELPER_ARG)) {
        let file = PathBuf::from(args.next().ok_or("missing file")?);
        let (json, ok) = aether_preview::helper_json(&file);
        println!("{json}");
        std::process::exit(i32::from(!ok));
    }

    let (mut data, mut start) = (None, None);
    let mut pending = first;
    while let Some(a) = pending.take().or_else(|| args.next()) {
        if a == "--data" {
            data = Some(PathBuf::from(args.next().ok_or("--data needs a directory")?));
        } else if a == "--help" || a == "-h" {
            println!("usage: aether-gui [--data DIR] [START_DIR]");
            return Ok(());
        } else {
            start = Some(PathBuf::from(a));
        }
    }
    let data = aether_app::data_dir(data)?;
    let start = std::path::absolute(start.unwrap_or(std::env::current_dir()?))?;
    let helper_exe = std::env::current_exe()?;
    run(Config {
        data,
        start,
        helper_exe,
    })?;
    Ok(())
}
