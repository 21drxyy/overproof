---
crate: larp-hle
files:
  - crates/larp-hle/src/modules/xgamesave.rs (1719 lines)
  - crates/larp-hle/src/modules/xgamesave/layout.rs (217 lines)
  - crates/larp-hle/src/modules/xgamesave/order.rs (485 lines)
  - crates/larp-hle/src/modules/xgamesave/async_tests.rs (288 lines)
  - crates/larp-hle/src/modules/xgamesave/read_tests.rs (215 lines)
lines: 2924
tags: [audit, audit/larp-hle, topic/saves, topic/storage]
aliases: [saves, save games, savegame, save files, where are my saves, XGameSave, XGameSaveProvider, container, blob, manifest, save quota, save corruption, save migration, legacy saves, game save shutdown]
---
# Game saves (XGameSave): how and where saves are stored

**In one paragraph:** When the game saves, it uses the console's XGameSave API: a **provider** (per user and service configuration) contains **containers** (one save slot, for example "SARC0001"), and each container holds named **blobs** (chunks of save data). Overproof stores these as ordinary files on your PC, never in a cache folder. Every save is written as a **complete new version** in a temporary folder, flushed to disk, then committed with one folder rename, so a crash or power loss leaves either the old save or the new one, never a half-written mix. Saves are processed in strict order on a background thread, and on exit Overproof waits up to 3 seconds for pending saves to finish.

## At a glance
| | |
|---|---|
| Job | Emulate XGameSave: open provider, enumerate/read/write/delete containers and blobs, quota |
| Runs on | Title threads for reads/enumeration (synchronous or "async" that completes immediately); a background drainer on the [[larp-hle - xasync (task queues and async calls)]] pool for save commits |
| Hot path? | No, but a read or enumeration waits behind any save still being written (see Performance) |
| Depends on | [[larp-hle - xasync (task queues and async calls)]], [[larp-hle - storage]] (`disk_free`), [[larp-hle - runtime]] (`Title::saves()`), [[larp-hle - xpackage, xstore, xsystem and xuser (offline console identity)]] (`xuser::XUID`) |
| Used by | The title through `QueryApiImpl` ([[larp-hle - xgameruntime, xgame and xgameui (runtime entry, title, dialogs)]]); [[larp-hle - kernel]] (console close event), [[larp-hle - lifecycle]] (shutdown); the launcher's save import picker (`layout.rs` helpers, `layout.rs:1-2`) |

## Where saves live on disk
```
<title data dir>/saves/                     <- Title::saves(): the storage path with its last part replaced by "saves" (runtime.rs:118-122)
  0009000000000001/                         <- the one user's XUID in 16 hex digits (xgamesave.rs:416-418, xuser.rs:57)
    <service config id, or "default">/      <- provider root; the id escaped by file_name() (xgamesave.rs:415-418)
      <readable name>~<16-hex hash>/        <- one container (save slot), container_dir() (layout.rs:103-110)
        v7/                                 <- the committed version (highest complete one wins)
          0, 1, 2 ...                       <- blob i is the file "i" (raw bytes, exactly what the game wrote)
          blobs                             <- blob count, u32 little-endian
          manifest                          <- container name, display name, blob names
        v8.new/                             <- a version being written (deleted on sight if found later)
      <name>~<hash>.gone/                   <- a container being deleted (removed on sight)
      <name>~<hash>.legacy[.N]/             <- an old-format slot set aside when its container was deleted
```
- **Container folder name** (`layout.rs:101-110`): the container name with every byte that is not a letter, digit, `-` or `_` written as `%XX` (`file_name`, `layout.rs:11-20`), cut to 100 characters, then `~` and a 64-bit FNV-1a hash of the exact name. So names that differ only in upper/lower case get different folders, and forbidden characters or reserved names (like `CON`) never reach the file system.
- **Manifest format** (`layout.rs:112-121`): a list of strings, each a u32 little-endian length then UTF-8 bytes: container name, display name, then each blob name in order.
- **The blob count file** (`blobs`) is written before the manifest so a manifest truncated exactly at a string boundary (which still parses) is detected (`layout.rs:188-196`, issue #528/#5210, tests at `xgamesave.rs:1608-1719`).
- **The data itself is not transformed**: no compression, no encryption, no checksum beyond the size check on read.
- **Old ("legacy") layout** from earlier builds: `<provider root>/<escaped container name>/<escaped blob name>` plus an optional `.display` file. It is converted to the new layout automatically (see Migration).

## How it works

### Opening a provider
`initialize_async` (`xgamesave.rs:1245-1260`) gets the saves folder from the runtime, refuses if it is unset, and calls `Provider::open` (`xgamesave.rs:414-426`): creates `<saves>/<XUID>/<config>`, then, under the save lock, scans it once (`summaries`) which also **migrates** any old-layout containers. The provider handle is a boxed `Provider { root }` handed back through `finished_with`.

### Finding the current version of a container (`current`, `xgamesave.rs:177-207`)
1. List the container folder. Note the highest `v<N>` number seen. Delete any `v<N>.new` leftovers.
2. Try committed versions from highest to lowest. A version counts only if `complete_manifest` (`layout.rs:174-217`) says: it is a real folder (not a link), the manifest parses, the `blobs` count matches (or is absent, for old saves), the manifest's container name hashes to this folder's name, and every blob file exists. Blob sizes are captured at this point.
3. The first complete one wins; **older versions are deleted only after a newer complete one is found** ("VIctory's recovery rule", `xgamesave.rs:177-178`). A broken newer folder is left in place but does not win (test `xgamesave.rs:567-589`).
4. If folders exist but none is complete, the read fails (`InvalidData`) rather than silently starting empty.

### Writing a save (an "update")
1. `create_update` (`xgamesave.rs:1492-1510`) makes an `Arc<Update>` with the container name, folder and optional new display name.
2. `write_blob` copies the game's bytes into memory (`to_vec`) and appends `(name, Some(data))`; `delete_blob` appends `(name, None)` (`xgamesave.rs:1515-1552`). One blob larger than 16 MB fails at once with `UPDATE_TOO_BIG`.
3. `submit_async` (`xgamesave.rs:1554-1569`) takes an immutable snapshot (cheap `Arc` clone) and calls `SAVES.schedule`: it registers the async block as pending (`xasync::pending_status`) **and** takes a ticket in the save FIFO in the same locked step, so nothing the game does next (even a cancel callback that reads or deletes) can get ahead of this save (`order.rs:75-115`). A background drainer is started on the xasync pool if none is running.
4. The drainer (`Order::drain`, `order.rs:117-139`) runs jobs in ticket order. Each job is `Update::apply` (`xgamesave.rs:493-564`):
   - load the current version (migrating a legacy slot first if there is no current version);
   - refuse if the folder belongs to another name with the same hash (`NO_ACCESS`);
   - build the new blob list: kept blobs point at the previous version's files, changed ones carry new data, deleted ones are dropped; sort by name;
   - check: new data at most 16 MB (`MAX_UPDATE`, `xgamesave.rs:72`) else `UPDATE_TOO_BIG`; quota of **256 MB per user and title** (`QUOTA`, `layout.rs:59`), crediting bytes of blobs being replaced, else `QUOTA_EXCEEDED`; free disk space, else `OUT_OF_LOCAL_STORAGE` (`no_room`, `xgamesave.rs:461-471`);
   - `commit` (`xgamesave.rs:226-257`): create `v<N+1>.new`, write each new blob and **`sync_all` (flush to disk)**, **hard-link** each unchanged blob from the old version (or copy and flush if hard links fail, `copy_flushed`, `xgamesave.rs:261-266`), write and flush `blobs`, write and flush `manifest`, then **rename** `v<N+1>.new` to `v<N+1>` (the atomic commit);
   - delete the old version folder (a crash here just leaves it for the next scan).
5. The result (S_OK or an error code) is published to the game's async block; the completion callback is delivered on the game's completion port.

### Reading
- `read` (`xgamesave.rs:1103-1109`) takes the save lock, finds the current version and reads named blobs (or all), each with `read_payload` (`xgamesave.rs:1082-1100`): the file must still have exactly the size seen when the version was validated (reads one extra byte to detect growth).
- `read_blobs` (synchronous, `xgamesave.rs:1412-1439`) and `read_async` + `read_result` (`xgamesave.rs:1443-1490`) lay results out as the API expects: an array of 24-byte records (name pointer, u32 size, data pointer), then each name (NUL-terminated) and its data (`layout`, `xgamesave.rs:1144-1170`). The async version stores offsets and fixes them up to real pointers when the game takes the result. A too-small buffer returns `BUFFER_TOO_SMALL` and the result stays for a retry.
- **"Async" reads are actually done immediately** on the calling thread (`read_async` calls `read` then `finished_with`).

### Enumerating, info, quota
- `enumerate_containers` / `container_info` (`xgamesave.rs:1306-1334`) call `report` (`xgamesave.rs:1204-1233`): under the save lock, scan **every** container (`summaries`), then call the game's callback for each match **outside** the lock. `last_modified` is the manifest file's modification time; `needs_sync` is always false (no cloud).
- `enumerate_blobs` (`xgamesave.rs:1355-1410`) checks every matching blob's size fits in 32 bits before calling back.
- `quota_async` returns `256 MB - used`, or less if the disk is fuller (`remaining`, `xgamesave.rs:450-454`), where `used` is a full scan of all containers.

### Deleting
`delete` (`xgamesave.rs:1050-1071`): under the save lock, first set aside any old-layout folder for this name (`quarantine_legacy`, renamed to `<dir>.legacy[.N]`, `xgamesave.rs:1016-1047`), then rename the container folder to `.gone` and remove it.

### Migration of old-layout saves
`migrate` (`xgamesave.rs:331-370`) runs at provider open and before an update to a slot without a current version. Only if every blob and the display name read cleanly (`legacy_contents`, `layout.rs:68-99`: regular files, no links, total under the quota, no duplicate names) is version 1 committed in the new layout. Then only the old files whose bytes still match are deleted; unrelated files (for example the player's own `save.bak`) are never deleted, and the old folder is removed only if empty (`xgamesave.rs:356-369`). Names are matched exactly, not case-insensitively (`legacy_dir`, `xgamesave.rs:987-1010`).

### Ordering, flush and shutdown (`order.rs`)
- One global FIFO (`SAVES`, `xgamesave.rs:73`). Every synchronous operation (`enter`) and every accepted commit (`schedule`) gets a ticket; each waits until all earlier tickets have finished (`order.rs:59-73`). The mutex only guards admission, never disk I/O (`order.rs:1-2`).
- **Console close event** (from [[larp-hle - kernel]], `kernel.rs:264`): `flush_on_console_event` waits up to **3 s** for saves accepted so far, without blocking new ones (`order.rs:141-150`, `xgamesave.rs:79-83`).
- **Shutdown** (from [[larp-hle - lifecycle]], `lifecycle.rs:221`): `shutdown` seals admission (new saves fail with `E_ABORT`) and waits for accepted saves until one shared 3 s deadline (`order.rs:152-166`, `xgamesave.rs:88-97`). A stalled write leaves at most a `.new` folder; the previous version stays readable.

## File by file
- **`xgamesave.rs`** (1719 lines): API objects, version recovery, commit, migration, quota, delete, read/layout, enumeration, and the method table (`xgamesave.rs:1575-1606`). Tests: a bad newer version does not displace the last complete save; legacy tests (quota counts only complete versions; discovery warns only when nothing is readable and never logs private names; provider/update failures keep their codes and hide private data; migration waits for every blob and keeps unrelated files; coexistence with an invalid display name; deleting with partial cleanup; deleting an unmigrated slot; no probing overlong or case-folded legacy paths; a conflicting legacy path; failed quarantine on Windows; locked blob is retryable; copied blob survives source removal); a torn manifest never displaces the last complete save (every possible cut point); the blob count keeps old and empty saves readable.
- **`xgamesave/layout.rs`** (217 lines): on-disk naming (`file_name`, `decode`, `legacy_name`, `container_dir`), manifest writing and parsing, `complete_manifest` validation, `QUOTA`, link detection (reparse points), shared with the launcher's import picker. No tests of its own.
- **`xgamesave/order.rs`** (485 lines): the save FIFO (`Order`, `Turn`, `schedule`, `drain`, `flush`, `shutdown`). Tests: console signal waits only for accepted writes; a rejected drainer launch completes without a ticket; one drainer for a 512-save backlog even when callback launches fail; refused immediate callbacks can wait on later ones; refused termination callback re-enters after the backlog; a stalled commit cannot extend the shutdown deadline; shutdown drains a queued commit without waiting for its callback.
- **`xgamesave/async_tests.rs`** (288 lines): end-to-end async tests: pending snapshots commit in order before a read and before manual completion; cancellation does not undo accepted work or complete a reused block; cancellation during registration cannot read or delete ahead of the save; a failed commit (locked `.new` file) reports `NO_ACCESS` and keeps the previous version; an immediate completion can wait for another submit and a delete.
- **`xgamesave/read_tests.rs`** (215 lines): 32-bit blob size limits; reads require the size seen at discovery; an oversized match fails before any callback; duplicate names keep manifest order in sync and async reads; pointers and small-buffer retries; a failed batch leaves the output untouched.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `SAVES`, `saves_lock` | `xgamesave.rs:73-77` | The global save FIFO |
| `valid_container` | `xgamesave.rs:116-131` | Documented name rules (256 chars, allowed characters) |
| `Version`, `current`, `current_named` | `xgamesave.rs:133-217` | Find the newest complete version, prune older |
| `commit`, `copy_flushed` | `xgamesave.rs:225-266` | Atomic new version |
| `summaries`, `used_bytes`, `remaining` | `xgamesave.rs:274-454` | Scan all containers, quota |
| `migrate`, `legacy_dir`, `quarantine_legacy` | `xgamesave.rs:331-370`, `987-1047` | Old layout handling |
| `Update::apply`, `no_room` | `xgamesave.rs:456-565` | Apply one save |
| `delete` | `xgamesave.rs:1049-1071` | Delete a container |
| `read`, `read_payload`, `layout` | `xgamesave.rs:1082-1170` | Read blobs and lay them out for the game |
| `report`, `report_blobs` | `xgamesave.rs:1204-1233`, `1380-1410` | Enumeration callbacks |
| `submit_async` | `xgamesave.rs:1554-1569` | Queue a save |
| `Order::schedule/drain/flush/shutdown` | `order.rs:75-166` | FIFO and exit handling |
| `container_dir`, `manifest`, `complete_manifest` | `layout.rs:101-217` | Disk format |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `QUOTA` (const) | 256 MB | Per user and title, as documented | `layout.rs:59` |
| `MAX_UPDATE` (const) | 16 MB | Max new data in one update | `xgamesave.rs:72` |
| Flush grace (const) | 3 s | Console close event wait | `xgamesave.rs:80` |
| Shutdown grace (const) | 3 s | Exit wait for pending commits | `xgamesave.rs:89` |
| `READABLE` (const) | 100 chars | Readable part of a container folder name | `layout.rs:9` |
| Env vars | none | | |

## Log messages
All warnings use fixed labels and never include save names or paths (tests at `xgamesave.rs:672-762` check that).
| Message | Level | Meaning |
|---|---|---|
| `game save: operation failed` with `operation=` and `category=` (and sometimes `hresult=`) | warn, once per call site | Operations: `scan_provider`, `scan_provider_entry`, `discover_container`, `recheck_container`, `migrate_legacy`, `create_provider`, `query_disk_space`, `submit_update` (`quota_exceeded`, `insufficient_disk_space`, `update_too_big`), `load_update_base`, `find_legacy`, `migrate_update_base`, `commit_update`, `load_delete_base`, `quarantine_legacy`, `delete_container`, `blob_size`, `read_blob` (`size_changed`), `load_read_base`, `enumerate_blobs`, `write_blob`, `open_provider` (`missing_save_root`). Category is usually a Windows I/O error kind such as `PermissionDenied` |
| `game save: console close timed out waiting for pending updates` | warn | Saves still writing 3 s after a console close event |
| `game save: shutdown grace expired, pending updates may be lost` | warn | Saves still writing 3 s into shutdown; the previous version is kept |

## Performance
- **Disk cost per save**: every new or changed blob is written and flushed (`sync_all`) individually, plus two small files, plus a directory rename. On the owner's SATA SSD a multi-megabyte save takes a few to tens of milliseconds; flushes dominate. This runs on a background pool thread, not the game's thread.
- **Full scans**: `used_bytes` (quota) re-reads **every** container's folder and manifest and stats every blob, on every `apply`, every `quota_async`, every `enumerate_containers` and every `container_info` (`xgamesave.rs:372-374`, `450-454`, `550`, `1207`). With a handful of save slots this is cheap; with dozens of slots it is hundreds of small file operations.
- **Waiting behind saves**: synchronous calls (`read_blobs`, `enumerate_*`, `container_info`, quota, delete, provider open, and also "async" reads which run immediately) take a ticket and **wait until every earlier queued save has finished writing and flushing** (`order.rs:59-73`). If the game enumerates or reads saves on a gameplay thread right after an autosave, that thread waits for the disk.
- **Memory**: each update holds all new blob data in RAM until committed (up to 16 MB per update); `Arc::make_mut` copies it if the game edits an update that is already submitted.
- **Threads**: one drainer job at a time on the [[larp-hle - xasync (task queues and async calls)]] pool.
- **Video memory**: none.

## Risks, bugs and oddities
1. **Reads and enumeration wait for pending commits** (`order.rs:59-73`, `xgamesave.rs:1104`, `1206`, `1367`). Correct (ordering), but a possible hitch source if the title reads save info on a frame-critical thread during autosave. Medium.
2. **Repeated full scans** for quota and enumeration (see Performance). Low with few slots.
3. **Directory not flushed after rename** (`xgamesave.rs:255`): on NTFS the rename is journaled, so the commit is durable in practice; on other file systems a power cut right after commit could, in theory, lose the rename. Low.
4. **`container_info` scans everything to report one container** (`xgamesave.rs:1319`). Low.
5. **Blocking slots not implemented** (0x18 initialize, 0x38 quota, 0x50 delete, 0x78, 0x90, 0xd8 submit, `xgamesave.rs:1579-1603`): a title using the blocking forms gets `E_NOTIMPL`. Low for this title.
6. **`last_modified` is seconds since 1970** (`xgamesave.rs:1211-1215`); if the API expects a different epoch, save dates shown in menus could be wrong **(unsure)**. Low.
7. **Single user**: everything is under XUID `0009000000000001` (`xgamesave.rs:417`). Saves are not separated by Windows user beyond the data directory. Low.

## How it could be improved
1. **[stutter]** Cache container summaries (name, display, count, bytes, modified) in memory, invalidated by our own commits and deletes, so quota and enumeration do not rescan the disk each time. Impact low to medium, effort medium.
2. **[stutter]** Let read-only operations (read, enumerate, info) run against the last committed state without waiting for queued commits when they do not touch the container being written, keeping ordering only per container. Impact medium if the title enumerates on a hot thread, effort medium.
3. **[stability]** Flush the container directory after the rename (open the folder and `FlushFileBuffers`) for full durability. Impact low, effort small.
4. **[stability]** Add a simple user-visible backup: keep the previous version (`v<N-1>`) as `v<N-1>.bak` for one generation instead of deleting it immediately (`xgamesave.rs:560-562`). Helps if the game itself writes a bad save. Impact medium for players, effort small.
5. **[maintainability]** Implement the blocking slots by calling the async versions and waiting. Impact low, effort small.

## Related
- [[larp-hle - xasync (task queues and async calls)]]
- [[larp-hle - storage]]
- [[larp-hle - runtime]]
- [[larp-hle - lifecycle]]
- [[larp-hle - kernel]]
- [[larp-hle - xpackage, xstore, xsystem and xuser (offline console identity)]]
