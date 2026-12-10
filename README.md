<div align="center">

# Aether

**A file manager that remembers.**
Temporal. Semantic. Zero-trust. Written in Rust.

[![check](https://github.com/dedsec-1337/aether/actions/workflows/check.yml/badge.svg)](https://github.com/dedsec-1337/aether/actions/workflows/check.yml)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)
[![Rust](https://img.shields.io/badge/rust-1.85%2B-orange.svg)](https://www.rust-lang.org)
[![Status](https://img.shields.io/badge/status-early%20alpha-yellow.svg)](#roadmap)

[Why](#why-aether) · [Try it](#try-it) · [Commands](#commands) · [Architecture](#architecture) · [Roadmap](#roadmap)

</div>

---

## Why Aether

Every file manager shows you a tree **as it is right now**. Aether treats your filesystem as a
**versioned graph**: every change is an event, every folder has a past, and you can scrub back
through it.

- **Temporal.** Each create, write, move and delete is recorded as a CRDT-ordered event. Scrub any
  folder to any moment, including files you have since deleted.
- **Semantic.** Files will be linked by what they contain, not only where they sit. Embeddings run
  locally; nothing leaves your machine.
- **Zero-trust.** Previews, archive handlers and remote mounts are designed to run sandboxed.
- **Archives are folders.** Open a ZIP or TAR as a read-only directory. Nothing is extracted.
- **Calm by default.** Beginner, Intermediate and Advanced modes. One accent colour. Motion is
  optional and respects the system *reduce motion* setting.

> **Status: early alpha.** The core engine and a command-line front end work today. The graphical
> shell, sandboxing and semantic layer are on the [roadmap](#roadmap), not in this release.

## The desktop app

<p align="center">
  <img src="docs/screenshots/files.png" width="49%" alt="Folder view with a sandboxed text preview and the history bar">
  <img src="docs/screenshots/history.png" width="49%" alt="Scrubbed 19 seconds into the past: a since-deleted file is back, with node ids, hashes and the event log">
</p>
<p align="center"><sub>Left: folders, sandboxed preview, history bar. Right: Advanced mode, scrubbed 19 seconds back, showing a file that has since been deleted.</sub></p>

```bash
cargo run --release -p aether-ui -- ~/some/folder     # the aether-gui binary
```

- **Folder view** lists a directory from the index and refreshes itself every few seconds. Double-click a folder or an archive to open it; archives open as read-only folders without extracting.
- **Preview** shows text, image dimensions, archive contents or a hex head. Parsing runs in the sandboxed helper; the window itself never reads the file.
- **History** is a scrubber over everything Aether has recorded. Drag it back and the folder shows what it held then, including files and folders you have since deleted. *Replay* animates it; with reduced motion on, the button becomes *Jump to start* and nothing animates.
- **Search** finds files by meaning. Press *Index this folder* once, then search in plain words.
- **Three modes** reveal more as you grow into it. Beginner: folders, search, preview. Intermediate: history and tags. Advanced: node ids, content hashes and the live event log.
- **One accent colour** (set in Settings) is used only for buttons, sliders and toggles.

The window's logic is unit tested without a display; the screenshots above are of the real app, run under a virtual display.

## What works today

| Capability | State |
|---|---|
| Event-sourced history with CRDT merge and scrub-to-timestamp | Working |
| Parallel indexer with a directory-keyed SQLite index | Working |
| Live filesystem watching, changes recorded as events | Working |
| Virtual archive browsing: ZIP, TAR, TAR.GZ | Working |
| Path-escape protection and read-size limits for archives | Working |
| Settings model: motion, accent, user mode, archive-as-folder, sandbox switches | Working |
| Sandboxed process launcher (bubblewrap): no network, no home, clean environment, time and output limits | Working on Linux |
| Fail-closed sandbox policy: if isolation is required and unavailable, untrusted content is refused | Working |
| Background tasks with progress and cancellation; file copy and move with all-or-nothing cleanup | Working |
| System trash | Working |
| Device registry: phones stay hidden until approved on the device, forgotten on unplug | Working (no hardware backend yet) |
| 7z and RAR browsing | Planned |
| Desktop app (iced): folder view, history scrubber with replay, search, preview, settings, three user modes | Working on Linux; macOS and Windows untested |
| Sandboxed previews: text, images, archives and binaries are parsed in an isolated helper; output is sanitised | Working on Linux |
| Local semantic search: files found by content, similar-file lookup, automatic and user tags (no network) | Working, with a hashing embedder |
| Neural embeddings (candle) behind the same `Embedder` trait | Planned |

## Try it

You need Rust 1.85 or newer.

```bash
git clone https://github.com/dedsec-1337/aether
cd aether
cargo build --release -p aether-app
```

The binary is `target/release/aether`. Install it with `cargo install --path crates/aether-app`.

```console
$ aether index ~/projects/demo
added 4  changed 0  removed 0  events 6

$ rm -r ~/projects/demo/docs        # ...time passes, you delete a folder
$ aether index ~/projects/demo
added 0  changed 2  removed 2  events 3

$ aether scrub --ago 60 --depth 3   # the tree as it was a minute ago
demo/
  b.txt
  docs/
    a.txt

$ aether archive backup.zip         # browse an archive without extracting it
          11  b.txt
$ aether archive backup.zip b.txt   # stream one file out
```

Keep it live with `aether watch ~/projects/demo`. Every change is recorded until you press Ctrl-C.

## Commands

| Command | What it does |
|---|---|
| `aether index <dir>` | Scan a directory, update the index, record changes as events |
| `aether watch <dir>` | Index once, then record changes live until Ctrl-C |
| `aether ls <dir>` | List a directory from the index, without touching the disk tree |
| `aether scrub [--at <ms> \| --ago <secs>] [--depth N]` | Print the recorded tree at a past moment |
| `aether archive <file> [inner]` | List an archive folder, or write one file to stdout |
| `aether settings` | Print the effective settings as TOML |
| `aether doctor` | Report sandbox backend, settings state and platform |
| `aether cp <src> <dst>` | Copy with live progress; Ctrl-C cancels and cleans up |
| `aether trash <path>` | Move to the system trash |
| `aether preview <file> [--json]` | Preview an untrusted file; parsing runs inside the sandbox |
| `aether embed <dir>` | Index a folder, then embed its files locally for content search |
| `aether search <words...> [-k N]` | Find files by meaning |
| `aether similar <file> [-k N]` | Find files whose content resembles this one |
| `aether tag <file> <label>` / `aether tags <file>` | Add your own tag; list yours and the automatic ones |

Global flag: `--data <dir>` sets where the index, event log and settings live. The default is
`$XDG_DATA_HOME/aether`, falling back to `~/.local/share/aether`, or `%APPDATA%\aether` on Windows.
Set `RUST_LOG=debug` for diagnostics.

## Architecture

```mermaid
flowchart LR
    FS[(Filesystem)] -->|notify| W[Watcher]
    FS -->|jwalk + rayon| S[Scanner]
    W --> R[Reconcile]
    S --> R
    R -->|BLAKE3| H[Hasher]
    R -->|rows| I[(SQLite index)]
    R -->|VersionEvent| L[(Event log)]
    L -->|scrub_to| T[Snapshot]
    A[Archive file] -->|header scan| V[VirtualArchive]
    T --> CLI[aether CLI]
    P[Platform layer] --> CLI
    P -->|bubblewrap| X[Sandboxed child]
    I --> CLI
    V --> CLI
```

| Crate | Role |
|---|---|
| [`aether-core`](crates/aether-core) | Domain types, hybrid-logical-clock event log, snapshots, virtual archives, settings. No UI, no OS calls. |
| [`aether-index`](crates/aether-index) | Parallel scanner, SQLite directory index, filesystem watcher, and the bridge that turns disk changes into events. |
| [`aether-platform`](crates/aether-platform) | OS-facing layer behind traits: sandboxed launcher, trash, device registry, task manager, file operations. |
| [`aether-preview`](crates/aether-preview) | Sandboxed preview pipeline: helper protocol, text, image and archive summaries, output sanitising. |
| [`aether-semantic`](crates/aether-semantic) | Local embeddings, vector store, search, automatic and user tags. No network code. |
| [`aether-ui`](crates/aether-ui) | The desktop app. A GUI-free model and backend (tested headlessly) plus a thin iced front end. |
| [`aether-app`](crates/aether-app) | The `aether` command-line front end, and the shared `State` that both front ends use. |

<details>
<summary><b>How the temporal model works</b></summary>

Each event carries a hybrid logical clock stamp that is unique per replica. State is a fold over
events in total stamp order, so any two replicas holding the same set of events build the same tree.
Merging two logs is a set union, which is commutative, associative and idempotent. A move that would
create a cycle is rejected the same way on every replica. Deletes are tombstones, so scrubbing back
restores the node. See [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md).

</details>

<details>
<summary><b>How the sandbox works</b></summary>

Untrusted work runs through a `Sandbox`. The bubblewrap backend starts the child in fresh user, mount,
pid, IPC, UTS and network namespaces with all capabilities dropped and a cleared environment. Only
the system directories needed to run a program, plus the exact files you expose, are visible, and
the network stays off unless a spec asks for it. The child dies with its parent, runs under a
deadline, and has its output capped. If isolation is required and no working backend exists, Aether
refuses the work instead of falling back. Turning sandboxing off is an explicit setting. bubblewrap is
Linux only; macOS and Windows backends are not written yet, so on those systems sandboxed features
stay disabled.

</details>

<details>
<summary><b>How semantic search works</b></summary>

`aether embed` indexes a folder, then turns each file into a 256-number vector from its name and
content: words plus three-letter fragments, hashed into fixed slots. Files that share vocabulary end
up close together, and typos and word forms still match (`compilr` finds `compiler`). Vectors are
stored in SQLite and recomputed only when a file's content hash changes. Searching 50,000 vectors takes
about 50 ms. This is honest lexical-semantic matching, not a neural model: it will not know that
"automobile" means "car". The `Embedder` trait is the seam for a local neural model. Nothing in this
crate can make a network call. It only reads plain text; richer formats must go through the sandboxed
preview helper before they are indexed.

</details>

<details>
<summary><b>How previews stay safe</b></summary>

`aether preview` never parses a file in its own process. It starts a copy of itself as a helper inside
the sandbox. The helper sees only its own binary and the one file, read-only, with no network and no
environment. It replies with a small JSON summary. The host treats that reply as untrusted as well: it
is parsed strictly (unknown fields are rejected), every string is sanitised, and every list is capped.
Terminal escape sequences and bidirectional-override characters are replaced, so a hostile file name
or text body cannot rewrite your screen. If the sandbox is required but unavailable, the preview is
refused. A preview costs roughly 15 ms of overhead.

</details>

<details>
<summary><b>Security notes for archives</b></summary>

Archive entries whose paths try to leave the archive root (`../`, absolute paths, drive letters) are
dropped and counted. Reads are capped by a configurable size limit, which guards against
decompression bombs. Entry counts are capped too.

</details>

## Performance

Listing a single directory of **100,000** entries takes about **50 ms** from the SQLite index
(release build, in-memory database). The design target is under 300 ms for cached directories. The
check runs in CI:

```bash
cargo test -p aether-index --release -- --ignored --nocapture
```

Scanning and hashing run on the rayon thread pool; nothing blocks on a single core.

## Develop

```bash
cargo test --workspace                       # 121 tests
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all --check
```

CI runs the same checks on every push and pull request. Linux gates the build; macOS and Windows
report results without failing it yet.

## Roadmap

- [x] Event-sourced temporal log with CRDT merge and scrub
- [x] Virtual archives: ZIP, TAR, TAR.GZ
- [x] Parallel indexer, SQLite index, live watcher
- [x] Command-line front end
- [ ] Rename detection by size and content hash
- [ ] Event log in SQLite instead of JSONL
- [x] Platform layer: sandboxed launcher, trash, tasks, file operations, device registry
- [ ] Native dialogs and a real device backend (udev / MTP)
- [x] Previews routed through the sandbox (CLI)
- [ ] Rich previews: thumbnails, documents, audio and video metadata
- [ ] 7z support
- [x] iced GUI: folder view, history scrubber, search, settings gated by user mode
- [ ] GUI polish: drag and drop, rename, tags editor, task panel, keyboard navigation
- [x] Local semantic layer: content search, similar files, tags
- [ ] Neural embedding model (candle) and an in-memory vector cache
- [ ] Phone and device mounts with on-device approval
- [ ] Windows and macOS builds, AUR package

## License

[MIT](LICENSE)
