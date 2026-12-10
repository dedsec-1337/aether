# Aether architecture

## Crate plan

```
aether/
├─ crates/
│  ├─ aether-core        domain + infrastructure, no UI, no OS calls   (this slice)
│  ├─ aether-index       parallel scan, SQLite dir index, notify watch, event bridge
│  ├─ aether-semantic    candle embeddings, local only                  (later)
│  ├─ aether-platform    traits: Fs, Trash, Dialogs, Mounts, Sandbox    (next)
│  │                     impls: linux (bubblewrap, udisks), win, mac
│  ├─ aether-ui          iced shell; depends on core only via traits    (next)
│  └─ aether-app         `aether` CLI: index, watch, ls, scrub, archive, settings
```

Dependency direction: `app -> ui -> core`, `app -> platform -> core`, `index -> core`.
`core` depends on nothing internal.

## Data flow

```
 notify / device events ─► platform adapters ─► VersionEvent (Hlc-stamped)
                                                     │
                                  EventLog (append-only, BTreeMap<Hlc,_>)
                                     │ snapshot_at(t) / scrub_to(ms)
                                     ▼
                                  Snapshot ─► UI timeline scrubber
 archive file ─► VirtualArchive::open (central-directory / header scan, no extraction)
                     └► list_dir / read_file(limit) ─► UI folder view
 Settings (TOML) ─► toggles gate: archive_as_folder, motion, mode, sandbox, semantic, devices
```

## Core modules (this slice)

| module | contents |
|---|---|
| `entry` | `NodeId`, `EntryKind`, `FileEntry` |
| `temporal` | `Hlc`, `HlcClock`, `VersionEvent`/`Op`, `EventLog`, `Snapshot` |
| `archive` | `VirtualArchive` over zip / tar / tar.gz; zip-slip rejection; read-size cap |
| `semantic` | `SemanticTag`, `EmbeddingId`, `cosine` |
| `device` | `DeviceMount`, visible only after on-device approval |
| `settings` | all toggles; TOML load/save, atomic write |

## Temporal model

Operation-based CRDT. Each event has a hybrid logical clock stamp unique per replica.
State is a fold over events in total `Hlc` order, so replicas holding the same event set
agree. `merge` is set union. Moves that would create a cycle are rejected deterministically
at apply time. Deletes are tombstones, so scrubbing back restores the node.

## Known limits of this slice

- 7z and RAR are detected but return `UnsupportedFormat`. Next: `sevenz-rust2` for 7z; RAR needs a
  non-GPL-compatible decision (unrar licence) before adding.
- Zip entries carry no `modified_ms` yet.
- Tar needs a sequential pass per `read_file`; fine for browsing, to be cached by the index crate.
- Event log persistence is JSONL. Move to SQLite when `aether-index` lands.
- Archive and event-log work is synchronous with an async wrapper (`open_async`).

## Index (aether-index)

- `IndexStore`: SQLite (WAL), `WITHOUT ROWID` table keyed `(parent, name)`; a directory listing is one
  range scan. 100k entries in one directory list in about 50 ms (release, in-memory).
- `reconcile(store, clock, now_ms, dir, opts)`: parallel scan (jwalk + rayon), diff against the index,
  BLAKE3-hash new/changed files in parallel, apply in one transaction, return `VersionEvent`s for the
  temporal log. Shallow mode for single directories, deep mode for subtrees.
- `watch`: notify recursive watch reduced to changed directories; `next_batch` coalesces bursts.
  Intended loop: `watch` -> `next_batch` -> shallow `reconcile` per directory -> append events.
- Limits: renames are delete + create; non-UTF-8 names are skipped with a warning; symlinks are indexed
  but not followed; the index and the event log are persisted separately (log still JSONL).

## CLI (aether-app)

`State` owns the SQLite index and the event log. `sync` runs `reconcile`, appends the resulting events
to `events.jsonl` first, then to memory, so a failed write cannot hide history. On start the log is
reloaded and the hybrid clock observes the latest stamp, so new events always order after old ones.
`watch` filters out the data directory so the tool never reacts to its own writes.

## Platform layer (aether-platform)

- `sandbox`: `SandboxSpec` (program, read-only and writable paths, network, env) validated and turned into a
  command by a `Sandbox` backend. `Bubblewrap` builds an argv with every namespace unshared, capabilities
  dropped and the environment cleared. `select_sandbox(required)` fails closed. `run` enforces a deadline
  and an output cap, and cannot be hung by a descendant that keeps the pipes open.
- `tasks`: `TaskManager` runs blocking work on tokio's blocking pool; progress is a `watch` channel and
  cancellation is cooperative via `TaskContext::checkpoint`.
- `fsops`: `copy_tree` and `move_path` report byte progress and remove the partial destination on failure or
  cancel. Existing destinations and copies into the source are refused.
- `recycle`: `Trash` trait over the OS trash. `devices`: `DeviceRegistry` keeps phones invisible until the
  user approves on the device; unplugging forgets the approval.
- Not yet: macOS and Windows sandbox backends, native dialogs, a hardware device provider.

## Previews (aether-preview)

Host: `preview_sandboxed(sandbox, helper_exe, file)` canonicalises the file, builds a `SandboxSpec` that
exposes only the helper binary and the file read-only, runs it under a 10 s deadline and 1 MiB output cap,
parses the reply with `deny_unknown_fields`, then calls `Preview::sanitized`. The helper is the same
`aether` executable started as `aether __preview <file>`, so the app stays a single binary. It needs no
environment, no data directory and no network.

Helper: `generate` reads a bounded head (64 KiB) for detection, scans at most 4 MiB for the line count,
and lists only the top level of an archive through `VirtualArchive`. Detection order: archive, image
header, text (no NUL, valid UTF-8), binary. Hostile inputs (garbage zips, truncated headers, cut UTF-8,
gzip that is not a tar) yield a preview or a clean error, never a panic.

## Semantic layer (aether-semantic)

- `Embedder` trait with `HashingEmbedder` (id `hash-v1-256`): lowercase words plus character trigrams,
  FNV-1a feature hashing with signs, sublinear weighting, L2 normalisation. FNV is used because its output
  never changes across Rust versions, which stored vectors depend on; a golden test pins it.
- `SemanticStore` (SQLite): `vectors(path, hash, embedder, dim, vec)` and `tags(path, label, source, confidence)`.
  Vectors are only compared within one embedder id and dimension. Re-embedding replaces automatic tags and keeps
  the user's.
- `embed_index` reads the index's file rows, skips files whose content hash is unchanged, extracts and embeds the
  rest on the rayon pool, forgets removed files, and writes everything in one transaction.
- Search is a linear scan with cosine similarity: 50,000 vectors in about 50 ms. An in-memory cache and an
  approximate index are the next step if collections grow past a few hundred thousand files.

## Desktop app (aether-ui)

- `model`: `Location` (directory or a folder inside an archive), `Row`, `Feature` and `visible(mode, feature)` for
  progressive disclosure, `Timeline` with replay, and formatting helpers. Pure, no I/O.
- `backend`: blocking operations. Listing now syncs the directory shallowly (recording changes as events) and reads
  the index; listing in the past resolves the directory to a node by walking up to the nearest indexed ancestor and
  down through the historical tree, so folders that no longer exist can still be browsed. Search, tags, preview and
  settings live here too.
- `gui` (feature `gui`, on by default): iced 0.14 with the tiny-skia software renderer, so no GPU is required. Every
  backend call runs on the blocking pool; results carry sequence numbers so a slow, stale answer cannot overwrite a
  newer one. The accent colour feeds the theme's primary colour, so it reaches only interactive widgets.
- The `aether-gui` binary doubles as the sandboxed preview helper (`aether-gui __preview <file>`).
- Reduced motion: the setting, an optional follow-the-system switch (GNOME's animation setting on Linux, or
  `AETHER_REDUCE_MOTION=1`), and a replay that jumps instead of animating when motion is off.

Index change that came with it: a reconcile now also tracks the directory itself and any ancestors the index had
never seen, so every node sits in the true tree and history stays attached however the user arrived.

## Next steps

1. `aether-index` follow-ups: rename detection by (size, hash), persist the event log in SQLite,
   full-text/semantic query layer.
2. `aether-platform`: traits plus Linux impl; bubblewrap launcher for previews and archive handlers.
3. `aether-ui`: iced shell, folder view, timeline scrubber, settings panel gated by `UserMode`.
4. `aether-semantic`: candle MiniLM-class model, embeddings in a flat file plus HNSW.
