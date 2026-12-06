# Aether architecture

## Crate plan

```
aether/
├─ crates/
│  ├─ aether-core        domain + infrastructure, no UI, no OS calls   (this slice)
│  ├─ aether-index       notify watcher + SQLite/tantivy index          (next)
│  ├─ aether-semantic    candle embeddings, local only                  (later)
│  ├─ aether-platform    traits: Fs, Trash, Dialogs, Mounts, Sandbox    (next)
│  │                     impls: linux (bubblewrap, udisks), win, mac
│  ├─ aether-ui          iced shell; depends on core only via traits    (next)
│  └─ aether-app         binary: wiring, config paths, tracing init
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

## Next steps

1. `aether-index`: `notify` + `jwalk`/`rayon` scanner writing `VersionEvent`s and a SQLite
   (`rusqlite`, WAL) table of live entries with a directory-keyed index. Target: cached
   100k-entry directory under 300 ms.
2. `aether-platform`: traits plus Linux impl; bubblewrap launcher for previews and archive handlers.
3. `aether-ui`: iced shell, folder view, timeline scrubber, settings panel gated by `UserMode`.
4. `aether-semantic`: candle MiniLM-class model, embeddings in a flat file plus HNSW.
