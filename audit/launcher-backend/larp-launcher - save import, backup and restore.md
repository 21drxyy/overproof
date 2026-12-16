---
crate: larp-launcher
files:
  - launcher/src-tauri/src/save_import.rs (1022 lines)
  - launcher/src-tauri/src/save_import/backup.rs (281 lines)
  - launcher/src-tauri/src/save_import/commands.rs (118 lines)
  - launcher/src-tauri/src/save_import/tests/page.rs (271 lines)
lines: 1692
tags: [audit, audit/larp-launcher, topic/launcher, topic/saves]
aliases: [saves, save import, import saves, save backup, restore saves, saves-backup-v1, backup.json, story slots, SARC0001, Player, 7952987A saves, ImportPreview, import_save_slots, current_saves, before update backup, save retention]
---
# Save import, backup and restore

**In one paragraph:** The game's saves live in `<data folder>/7952987A/saves/<profile>/<title>/…`. This feature lets a player bring in saves from another install (for example a LarpCity or older VODKA data folder), back up the current saves, and restore a backup. It is built to never lose progress: everything is first copied into a hidden staging folder on the **same drive**, checked, and only then swapped in with two quick renames; the previous saves are always kept as a backup, and a failed swap is rolled back. Backups are also taken automatically before every update.

## At a glance
| | |
|---|---|
| Job | Discover story saves; preview, import (whole tree or per slot), back up, restore, prune old backups |
| Runs on | Background threads (`spawn_blocking`) for every command |
| Hot path? | No |
| Depends on | `crates/larp-hle/src/modules/xgamesave/layout.rs` (the runtime's save layout parser, compiled in with `#[path]`, `save_import.rs:12-15`) ([[larp-hle - xgamesave]]), [[larp-launcher - config and settings.ini]] |
| Used by | The Saves page; [[larp-launcher - updater]] (`before_update`, `updater.rs:803`) |

## How it works

### What counts as a story save (`story`, `inventory`)
- **Legacy** slot: a plain folder named `SARC…` (no `~`), with non-empty blobs; display name from its `.display` file. Ignored if a committed versioned container for the same name exists (`save_import.rs:85-117`).
- **Versioned** slot: folder `<name>~<16 hex hash>` containing `v1`, `v2`, … versions; the newest *complete* version (manifest + all blobs) is used; a torn (half-written) version falls back to an older one, but a read error stops (`current_version`, `save_import.rs:129-151`). Needs at least one blob and a non-empty blob `0`.
- `inventory` (`save_import.rs:170-198`) walks profile/title folders, records each slot by (profile, title, name), the newest modification time and the label of the newest slot (no label if two are equally new).

### Import (`import`, `save_import.rs:489-537`)
1. Resolve the data folder; the active `saves` must be a real folder or absent.
2. `separate_source` (`save_import.rs:382-403`): the source must contain `7952987A/saves` and must not be the same as, inside, or contain the destination (checked by real file identity, so drive aliases and junctions cannot trick it).
3. Copy the whole source tree into a temp folder inside `7952987A` (`copy_tree`, `save_import.rs:329-378`): refuse links/special files; write fresh writable files (so a read-only backup does not make the game unable to save); verify byte counts; keep original modification dates.
4. `validate_staged_saves` (`save_import.rs:287-327`): any container the runtime could not use (torn with no good version, a file sitting where a container folder must go, broken legacy folder) rejects the whole import: "Unusable save containers: …. Choose another backup."
5. Must contain at least one story slot.
6. **Per-slot import from the Saves page**: the UI first calls `preview_save_import` (`preview`, `save_import.rs:439-449`) which returns slots, newest dates, whether the import is **older** than current saves, and which slots would be replaced. On confirm, the preview is recomputed and must be identical ("Saves changed. Review the import again."), then current slots not in the import are copied in too (`keep_other_slots`, `save_import.rs:463-487`).
7. `backup::install` swaps trees (below). Message: "Imported N save files. Your previous VODKA saves were kept in …".

### Backups (`backup.rs`)
- Layout: `<data>/7952987A/saves-backup-v1-<unix nanoseconds>/{backup.json, saves/}`; older `saves-backup-<nanos>` folders (tree directly inside) are still listed and restorable (`backup.rs:1-13`).
- `install` (`backup.rs:192-224`): create the backup record, **rename** active `saves` into it, rename staged into `saves`; if the second rename fails, rename the backup back (`install_or_restore`, `save_import.rs:543-556`).
- `snapshot` (`backup.rs:155-165`): copy (not move) current saves into a new backup — used for manual backups and `before_update` (`backup.rs:167-180`, "Before update to vX").
- `restore` (`backup.rs:226-244`): validate the id (never a path from the UI), copy the backup to staging, validate, check slot count matches the record, then `install` with reason "Before restore" (so a restore can itself be undone).
- **Retention** (`prune`, `backup.rs:97-115`): after success, keep the newest **10** v1 backups; older ones are deleted only if older than **1 day**, not the one just made, and containing exactly the two expected entries. Legacy and foreign folders are never pruned.

### Commands (`commands.rs`)
Read-only ones (`current_saves`, `list_save_backups`, `preview_save_import`, `open_saves_folder`) just run on a background thread. Changing ones (`backup_saves`, `restore_saves`, `import_save_slots`, `import_saves`) take the operations lock, refuse while the game runs, and hold the updater's file-transaction gate so the launcher cannot close mid-swap (`commands.rs:14-29`).

## File by file
- **`save_import.rs`** — slot discovery, validation, copy, import, swap/rollback, and 13 tests (broken siblings, torn versions, blocking files, verbatim copies of unrelated entries, live-slot detection, read-only sources, repeated imports, overlapping sources, failed install/rollback, locked source on Windows, symlinked source) (`save_import.rs:558-1022`).
- **`save_import/backup.rs`** — backup ids, list/lookup, prepare/snapshot/install/restore, pruning, `before_update`, and a retention test.
- **`save_import/commands.rs`** — the eight Tauri commands and their guards.
- **`save_import/tests/page.rs`** — Saves page tests: overview/preview are read-only and use real display names; confirmed per-slot import plus undo via restore; stale confirmation rejected; first import has no undo id; manual and update backups keep dates and never migrate config; restore rejects path-like ids and partial trees; locked files abort backups/restores on Windows.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `TITLE` | `save_import.rs:17` | `7952987A` |
| `Slot`, `Inventory`, `CurrentSaves`, `ImportPreview`, `Imported` | `save_import.rs:155-458` | Data types |
| `inventory`, `story`, `current_version` | `save_import.rs:85-198` | Discovery |
| `separate_source`, `copy_tree`, `validate_staged_saves` | `save_import.rs:287-403` | Import safety |
| `import`, `keep_other_slots`, `install_or_restore` | `save_import.rs:463-556` | Import and swap |
| `Backup`, `lookup`, `list`, `prune`, `snapshot`, `install`, `restore`, `before_update` | `backup.rs` | Backups |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `paths.dataDir` | — | Where saves live | `commands.rs:31-33` |
| `KEEP` | 10 | Backups kept before pruning | `backup.rs:12` |
| `DAY` | 24 h | Minimum age before pruning | `backup.rs:13` |

## Log messages
Printed only to stderr: "Could not remove old save backups: …" (`backup.rs:151`). UI messages: "Imported N save files.", "No story saves in …", "Unusable save containers: …", "Choose a save folder separate from the current VODKA saves.", "Choose a plain copy of your saves without links or special files.", "Save changed while copying …", "Saves changed. Review the import again.", "Backup already exists. Please retry.", "Backup at … is incomplete. Expected N slots, found M.", "Restore your previous saves from …", "Stop the current operation before importing saves."

## Performance
Saves are small; copying is quick on a SATA SSD. The update backup copies all saves every update (bounded by retention). No game impact.

## Risks, bugs and oddities
1. **Legacy `saves-backup-<nanos>` folders are never pruned** (`backup.rs:100-103`), so very old installs keep growing. Low.
2. **Backups taken within one day are never pruned**, so many manual backups in one session can pile up until the next day. Low.
3. **`before_update` failure blocks updating** (`updater.rs:803-804`), e.g. if a save file is locked. Intentional and safe. Low.

## How it could be improved
1. **[stability]** Show total backup size and offer "delete backups older than…" with confirmation. Impact low, effort small.
2. **[maintainability]** Log backup/prune actions to `launcher.log` instead of stderr. Impact low, effort small.

## Related
- [[larp-hle - xgamesave]]
- [[larp-launcher - updater]]
- [[larp-launcher - app shell, locks and command table]]
