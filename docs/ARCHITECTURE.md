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

## Next steps

1. `aether-index` follow-ups: rename detection by (size, hash), persist the event log in SQLite,
   full-text/semantic query layer.
2. `aether-platform`: traits plus Linux impl; bubblewrap launcher for previews and archive handlers.
3. `aether-ui`: iced shell, folder view, timeline scrubber, settings panel gated by `UserMode`.
4. `aether-semantic`: candle MiniLM-class model, embeddings in a flat file plus HNSW.
