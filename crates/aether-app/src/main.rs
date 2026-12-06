mod state;

use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use aether_core::archive::VirtualArchive;
use aether_core::entry::{EntryKind, NodeId};
use aether_core::settings::Settings;
use aether_core::temporal::Snapshot;
use aether_index::watch::{next_batch, unbounded_channel, watch};
use anyhow::{bail, Context, Result};
use clap::{Parser, Subcommand};

use state::State;

#[derive(Parser)]
#[command(name = "aether", version, about = "Temporal semantic file manager (CLI slice)")]
struct Cli {
    /// Where the index, event log and settings live.
    #[arg(long, global = true)]
    data: Option<PathBuf>,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand)]
enum Cmd {
    /// Scan a directory, update the index and record changes as versioned events.
    Index { dir: PathBuf },
    /// Index once, then keep recording changes until Ctrl-C.
    Watch { dir: PathBuf },
    /// List a directory from the index (no disk walk).
    Ls { dir: PathBuf },
    /// Show the recorded tree as it was at a past moment.
    Scrub {
        /// Unix time in milliseconds.
        #[arg(long, conflicts_with = "ago")]
        at: Option<u64>,
        /// Seconds before now.
        #[arg(long)]
        ago: Option<u64>,
        #[arg(long, default_value_t = 4)]
        depth: usize,
    },
    /// Browse an archive as a folder. With a file inside, write its bytes to stdout.
    Archive { file: PathBuf, inner: Option<String> },
    /// Print the effective settings as TOML.
    Settings,
}

fn data_dir(arg: Option<PathBuf>) -> Result<PathBuf> {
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

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

fn abs(p: &Path) -> Result<PathBuf> {
    std::path::absolute(p).with_context(|| format!("resolving {}", p.display()))
}

fn print_tree(snap: &Snapshot, parent: NodeId, level: usize, max: usize) {
    for (id, n) in snap.list_dir(parent) {
        let is_dir = n.kind == EntryKind::Dir;
        println!(
            "{:indent$}{}{}",
            "",
            n.name,
            if is_dir { "/" } else { "" },
            indent = level * 2
        );
        if is_dir && level + 1 < max {
            print_tree(snap, id, level + 1, max);
        }
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .with_writer(std::io::stderr)
        .init();
    let cli = Cli::parse();
    let data = data_dir(cli.data)?;

    match cli.cmd {
        Cmd::Index { dir } => {
            let mut st = State::open(&data)?;
            let r = st.sync(&abs(&dir)?, true)?;
            println!(
                "added {}  changed {}  removed {}  events {}",
                r.added,
                r.changed,
                r.removed,
                r.events.len()
            );
        }
        Cmd::Watch { dir } => run_watch(&data, &abs(&dir)?).await?,
        Cmd::Ls { dir } => {
            let st = State::open(&data)?;
            let dir = abs(&dir)?;
            let key = dir.to_str().context("path is not UTF-8")?;
            let rows = st.store.list_dir(key)?;
            if rows.is_empty() {
                eprintln!("nothing indexed under {key}; run `aether index` first");
            }
            for e in rows {
                let mark = if e.kind == EntryKind::Dir { "/" } else { "" };
                println!("{:>12}  {}{mark}", e.size, e.name);
            }
        }
        Cmd::Scrub { at, ago, depth } => {
            let st = State::open(&data)?;
            let t = match (at, ago) {
                (Some(t), _) => t,
                (None, Some(s)) => now_ms().saturating_sub(s.saturating_mul(1000)),
                (None, None) => now_ms(),
            };
            let snap = st.log.scrub_to(t);
            eprintln!("{} entries at {t} ms", snap.len());
            print_tree(&snap, NodeId::ROOT, 0, depth);
        }
        Cmd::Archive { file, inner } => {
            let settings = Settings::load(&data.join("settings.toml"))?;
            if !settings.files.archive_as_folder {
                bail!("archive-as-folder is disabled in settings");
            }
            let arc = VirtualArchive::open(&file)?;
            let path = inner.unwrap_or_default();
            match arc.stat(&path).filter(|e| e.kind == EntryKind::File) {
                Some(_) => {
                    let bytes = arc.read_file(&path, settings.files.archive_read_limit_bytes())?;
                    std::io::stdout().write_all(&bytes)?;
                }
                None => {
                    for e in arc.list_dir(&path)? {
                        let mark = if e.kind == EntryKind::Dir { "/" } else { "" };
                        println!("{:>12}  {}{mark}", e.size, e.name());
                    }
                    if arc.skipped_unsafe() > 0 {
                        eprintln!("{} unsafe entries were hidden", arc.skipped_unsafe());
                    }
                }
            }
        }
        Cmd::Settings => {
            print!("{}", Settings::load(&data.join("settings.toml"))?.to_toml_string()?);
        }
    }
    Ok(())
}

async fn run_watch(data: &Path, root: &Path) -> Result<()> {
    let mut st = State::open(data)?;
    let r = st.sync(root, true)?;
    println!(
        "initial: added {}  changed {}  removed {}",
        r.added, r.changed, r.removed
    );

    let (tx, mut rx) = unbounded_channel();
    let _guard = watch(root, tx)?;
    println!("watching {} (Ctrl-C to stop)", root.display());
    loop {
        tokio::select! {
            _ = tokio::signal::ctrl_c() => break,
            batch = next_batch(&mut rx, Duration::from_millis(200)) => {
                let Some(batch) = batch else { break };
                // Reconcile is blocking; acceptable for a CLI. A UI would use spawn_blocking.
                for dir in batch.iter().filter(|d| d.starts_with(root) && !d.starts_with(data)) {
                    let known = st.is_indexed_dir(dir)?;
                    let r = st.sync(dir, !known)?;
                    if !r.events.is_empty() {
                        println!("{}: +{} ~{} -{}", dir.display(), r.added, r.changed, r.removed);
                    }
                }
            }
        }
    }
    println!("stopped");
    Ok(())
}
