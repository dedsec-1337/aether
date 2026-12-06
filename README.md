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

## What works today

| Capability | State |
|---|---|
| Event-sourced history with CRDT merge and scrub-to-timestamp | Working |
| Parallel indexer with a directory-keyed SQLite index | Working |
| Live filesystem watching, changes recorded as events | Working |
| Virtual archive browsing: ZIP, TAR, TAR.GZ | Working |
| Path-escape protection and read-size limits for archives | Working |
| Settings model: motion, accent, user mode, archive-as-folder, sandbox switches | Working |
| Phone and device model (hidden until approved on the device) | Types only |
| 7z and RAR browsing | Planned |
| GUI shell (iced) | Planned |
| Sandboxed previews (bubblewrap) | Planned |
| Local semantic search (candle) | Planned |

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
    I --> CLI
    V --> CLI
```

| Crate | Role |
|---|---|
| [`aether-core`](crates/aether-core) | Domain types, hybrid-logical-clock event log, snapshots, virtual archives, settings. No UI, no OS calls. |
| [`aether-index`](crates/aether-index) | Parallel scanner, SQLite directory index, filesystem watcher, and the bridge that turns disk changes into events. |
| [`aether-app`](crates/aether-app) | The `aether` command-line front end. |

<details>
<summary><b>How the temporal model works</b></summary>

Each event carries a hybrid logical clock stamp that is unique per replica. State is a fold over
events in total stamp order, so any two replicas holding the same set of events build the same tree.
Merging two logs is a set union, which is commutative, associative and idempotent. A move that would
create a cycle is rejected the same way on every replica. Deletes are tombstones, so scrubbing back
restores the node. See [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md).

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
cargo test --workspace                       # 43 tests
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
- [ ] Platform traits: filesystem, trash, dialogs, mounts
- [ ] Sandboxed previews and archive handlers (bubblewrap)
- [ ] 7z support
- [ ] iced GUI: folder view, timeline scrubber, settings gated by user mode
- [ ] Local semantic layer: embeddings, tags, similarity search
- [ ] Phone and device mounts with on-device approval
- [ ] Windows and macOS builds, AUR package

## License

[MIT](LICENSE)
