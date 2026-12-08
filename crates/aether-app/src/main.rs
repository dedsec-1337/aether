mod state;

use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use aether_core::archive::VirtualArchive;
use aether_core::entry::{EntryKind, NodeId};
use aether_core::semantic::{SemanticTag, TagSource};
use aether_core::settings::Settings;
use aether_core::temporal::Snapshot;
use aether_index::watch::{next_batch, unbounded_channel, watch};
use aether_platform::fsops::copy_tree;
use aether_platform::recycle::{SystemTrash, Trash};
use aether_platform::sandbox::select_sandbox;
use aether_platform::tasks::{TaskManager, TaskState};
use aether_preview::{helper_json, preview_sandboxed, Preview};
use aether_semantic::{embed_index, Embedder, HashingEmbedder, SemanticStore};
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
    /// Report what this machine supports: sandbox backend, trash, data location.
    Doctor,
    /// Copy a file or folder with live progress. The destination must not exist.
    Cp { src: PathBuf, dst: PathBuf },
    /// Move a file or folder to the system trash.
    Trash { path: PathBuf },
    /// Index a directory, then embed its files locally so they can be searched by content.
    Embed { dir: PathBuf },
    /// Find files by meaning. Run `aether embed <dir>` first.
    Search {
        /// What you are looking for, in plain words.
        #[arg(required = true)]
        query: Vec<String>,
        /// How many results to show.
        #[arg(short, default_value_t = 10)]
        k: usize,
    },
    /// Find files whose content resembles this one.
    Similar {
        file: PathBuf,
        #[arg(short, default_value_t = 10)]
        k: usize,
    },
    /// Add your own tag to a file.
    Tag { file: PathBuf, label: String },
    /// Show a file's tags: yours first, then automatic ones.
    Tags { file: PathBuf },
    /// Preview an untrusted file. Parsing runs in a sandboxed helper.
    Preview {
        file: PathBuf,
        /// Print the result as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Internal: the sandboxed preview helper. Not meant to be run by hand.
    #[command(name = "__preview", hide = true)]
    PreviewHelper { file: PathBuf },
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
    // The helper runs inside the sandbox with no environment: it must not need a data dir.
    if let Cmd::PreviewHelper { file } = &cli.cmd {
        let (json, ok) = helper_json(file);
        println!("{json}");
        std::process::exit(i32::from(!ok));
    }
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
        Cmd::Doctor => doctor(&data)?,
        Cmd::Embed { dir } => {
            let settings = Settings::load(&data.join("settings.toml"))?;
            anyhow::ensure!(
                settings.semantic.enabled,
                "the semantic layer is switched off in settings"
            );
            let dir = abs(&dir)?;
            let mut st = State::open(&data)?;
            st.sync(&dir, true)?;
            let mut sem = SemanticStore::open(&data.join("semantic.db"))?;
            let r = embed_index(&mut sem, &st.store, &dir, &HashingEmbedder, settings.semantic.auto_tag)?;
            println!(
                "embedded {}  unchanged {}  removed {}",
                r.embedded, r.unchanged, r.removed
            );
        }
        Cmd::Search { query, k } => {
            let sem = SemanticStore::open(&data.join("semantic.db"))?;
            let q = HashingEmbedder.embed(&query.join(" "));
            print_hits(&sem.search(&q, k, HashingEmbedder.id(), None)?);
        }
        Cmd::Similar { file, k } => {
            let file = abs(&file)?;
            let key = file.to_string_lossy().into_owned();
            let sem = SemanticStore::open(&data.join("semantic.db"))?;
            let v = sem
                .vector_of(&key, HashingEmbedder.id())?
                .with_context(|| format!("{key} has not been embedded; run `aether embed` on its folder"))?;
            print_hits(&sem.search(&v, k, HashingEmbedder.id(), Some(&key))?);
        }
        Cmd::Tag { file, label } => {
            let key = abs(&file)?.to_string_lossy().into_owned();
            SemanticStore::open(&data.join("semantic.db"))?.add_tag(&key, &SemanticTag::user(label))?;
        }
        Cmd::Tags { file } => {
            let key = abs(&file)?.to_string_lossy().into_owned();
            for t in SemanticStore::open(&data.join("semantic.db"))?.tags(&key)? {
                let who = if t.source == TagSource::User { "you" } else { "auto" };
                println!("{:<6} {:>4.0}%  {}", who, t.confidence * 100.0, t.label);
            }
        }
        Cmd::Preview { file, json } => {
            let settings = Settings::load(&data.join("settings.toml"))?;
            let sandbox = select_sandbox(settings.security.sandbox_previews)?;
            let exe = std::env::current_exe().context("locating the aether executable")?;
            let preview = preview_sandboxed(&*sandbox, &exe, &abs(&file)?)?;
            if json {
                println!("{}", serde_json::to_string_pretty(&preview)?);
            } else {
                print_preview(sandbox.name(), &preview);
            }
        }
        Cmd::PreviewHelper { .. } => unreachable!("handled before the data directory is resolved"),
        Cmd::Cp { src, dst } => run_copy(abs(&src)?, abs(&dst)?).await?,
        Cmd::Trash { path } => {
            let path = abs(&path)?;
            SystemTrash.trash(&path)?;
            println!("moved to trash: {}", path.display());
        }
    }
    Ok(())
}

fn print_hits(hits: &[aether_semantic::Hit]) {
    if hits.is_empty() {
        println!("no matches");
    }
    for h in hits {
        println!("{:.3}  {}", h.score, h.path);
    }
}

fn print_preview(sandbox: &str, p: &Preview) {
    println!("sandbox: {sandbox}");
    match p {
        Preview::Text {
            size,
            lines,
            truncated,
            text,
        } => {
            println!(
                "text  {size} bytes  {lines} lines{}",
                if *truncated { "  (truncated)" } else { "" }
            );
            println!("---\n{text}");
        }
        Preview::Image {
            size,
            format,
            width,
            height,
        } => println!("image ({format})  {width}x{height}  {size} bytes"),
        Preview::Archive {
            size,
            format,
            entries,
            truncated,
            listing,
        } => {
            println!("archive ({format})  {entries} entries  {size} bytes");
            for i in listing {
                println!("  {}{}", i.name, if i.is_dir { "/" } else { "" });
            }
            if *truncated {
                println!("  ...");
            }
        }
        Preview::Binary { size, magic, head_hex } => {
            println!("binary  {size} bytes  {}", magic.as_deref().unwrap_or("unknown type"));
            println!("{head_hex}");
        }
    }
}

fn doctor(data: &Path) -> Result<()> {
    let settings = Settings::load(&data.join("settings.toml"))?;
    println!("data dir        {}", data.display());
    println!("platform        {} {}", std::env::consts::OS, std::env::consts::ARCH);
    let required = settings.security.sandbox_previews;
    match select_sandbox(required) {
        Ok(sb) if sb.is_isolating() => println!("sandbox         {} (working)", sb.name()),
        Ok(_) => println!("sandbox         disabled in settings; untrusted content would run unisolated"),
        Err(e) => println!("sandbox         UNAVAILABLE ({e}); previews would be refused"),
    }
    println!(
        "archive folders {}",
        if settings.files.archive_as_folder { "on" } else { "off" }
    );
    println!(
        "devices         {}",
        if settings.devices.enabled { "on" } else { "off" }
    );
    Ok(())
}

async fn run_copy(src: PathBuf, dst: PathBuf) -> Result<()> {
    let mgr = TaskManager::new();
    let handle = mgr.spawn("copy", move |ctx| copy_tree(&src, &dst, ctx));
    let mut last = String::new();
    loop {
        let p = handle.progress();
        let line = format!("{:>3.0}%  {} / {} bytes", p.fraction() * 100.0, p.done, p.total);
        if line != last {
            eprint!("\r{line}");
            last = line;
        }
        if p.state != TaskState::Running {
            break;
        }
        tokio::select! {
            () = tokio::time::sleep(Duration::from_millis(100)) => {}
            _ = tokio::signal::ctrl_c() => handle.cancel(),
        }
    }
    eprintln!();
    handle.wait().await?;
    println!("copied");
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
