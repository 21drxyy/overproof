---
crate: larp-gpu
files:
  - crates/larp-gpu/src/tablefill.rs (623 lines)
  - crates/larp-gpu/src/tablefill/replay.rs (502 lines)
  - crates/larp-gpu/src/slotfree.rs (638 lines)
  - crates/larp-gpu/src/tableslots.rs (230 lines)
lines: 1993
tags: [audit, audit/larp-gpu, topic/descriptors, topic/descriptor-tables, topic/diagnostics]
aliases: [descriptor tables, table fill, descriptor_table_fill, persistent tables, transient tables, table layout, Described, dropped draws, table replay, LARP_TABLE_REPLAY_CAPTURE, LARP_TABLE_REPLAY_AFTER, vkt trace, slotfree, desc_view_pool_free, freed view slots, view pool, held back slots, material tables, tableslots, texture index table]
---
# Descriptor tables and freed view slots

**In one paragraph:** A "descriptor table" is the short list of views (textures, buffers, constants) a single draw reads. The game builds tables in two ways: **transient** tables filled from scratch right before a bind, and **persistent** tables made once at startup and updated by descriptor copies. `tablefill.rs` learns what each table holds by hooking the game's fill function and reading its startup table objects, so `crate::draw` can build PC-side lists for each table; a draw whose table nothing describes is dropped. `tablefill/replay.rs` is a developer tool that records table layouts to a file and replays the decoder for benchmarking. `slotfree.rs` delays the game returning freed view slots to its pool until the GPU can no longer read them (the console has only one frame in flight; the PC has several). `tableslots.rs` is a diagnostic that checks material texture-index tables for slots that no longer hold a texture.

## At a glance
| | |
|---|---|
| Job | Describe tables for list building; protect freed view slots from reuse while in flight; diagnose stale material slots |
| Runs on | Game threads (fill detour, `desc_view_pool_free` detour, table binds), recording threads (`entries`), submit thread (`slotfree::send`) |
| Hot path? | `tablefill::noted`/`entries`/`written` yes (every table bind and descriptor copy); `slotfree::defer` per freed slot (up to ~2,800 a frame); `tableslots` and `replay` only when enabled |
| Depends on | [[larp-gpu - descriptor (view records and title heaps)]], `crate::list` (rewrite guard), `crate::frame`, `crate::host` (submission counters), `crate::texevents`, `crate::cardzones` |
| Used by | `crate::draw` (`State::table_lists`), the front end's hooks in `apps/larp`, [[larp-gpu - descriptor host (host view heaps)]] |

## How it works

### Transient tables (`tablefill.rs`)
- The game allocates a table in a transient page, fills it whole with `descriptor_table_fill` (the table address and a layout), and binds it in the same call on the same thread (`crates/larp-gpu/src/tablefill.rs:4-13`).
- The front end's detour calls `filled(table, layout)` after the game's fill returns (`:79-97`). It leaves a thread-local note; the bind of the same address on the same thread takes it (`noted`, `:102-108`).
- `filled` also checks layout bytes +10 and +12, which the transient fill does not read; if set, it counts an "odd layout" and warns once (`:81-95`).

### Persistent tables
- `persistent_tables` (`:284-288`) is called by the front end with the address of the game's array of table objects, its count, the "made" flag byte and the field offsets.
- `persistent()` (`:320-361`) reads that array once the flag byte is set: for each object, the layout pointer (low two bits masked off) and the table address; tables are sorted by address.
- `unfilled(table)` (`:112-114`) describes a table bound without a fill as persistent table *i*, or as nothing.
- Descriptor copies into persistent tables call `will_write` before (to keep the table from draws during a rewrite, `:371-388`, via `crate::list::table_writing`) and `written` after (bumping that table's write count, `:392-407`). `writes(i)` (`:364-366`) lets lists know if their copy is stale.

### Decoding a layout (`entries`, `decode`)
- A layout has a slot count at +8 and run lengths at +10/+11 (SRVs), +12/+13 (UAVs), +15 (CBVs); transient layouts ignore +10 and +12 (`:156-174`). Entry words start at +24; each word's bits 16-25 are the entry's index in the table (`:199`).
- `decode` (`:177-211`) writes all entries in one pass into reserved space, tagging each with its class at bit 16 (`CLASS_SHIFT`). Only if an index is past the table size does it take the slow path that drops invalid entries and warns once (`append_valid_entries`, `:215-236`).
- **A draw whose table is described as `None` is dropped** by `crate::draw` and counted as `N::Dropped` (`:476-477`), always counted even in release builds (`add`, `:507-511`).

### Counting (`N`, `add`, `report`)
- 30-odd counters (`N`, `:412-480`) are kept per thread and merged every 256 additions (`TOGETHER`, `:498`), and only when a report is printed (diagnostics build or `LARP_CARD_TIMES`). `Dropped` and `OddLayouts` are always counted.
- `report` (`:617-623`) prints the info line under `LARP_CARD_TIMES`; `line` (`:610-613`) is the diagnostics line.

### Table replay tool (`tablefill/replay.rs`, feature `replay` only)
- With `LARP_TABLE_REPLAY_CAPTURE=<absolute path>.vkt`, the next 65,536 layout decodes (after skipping `LARP_TABLE_REPLAY_AFTER`, default 0) are recorded into a "VKTABLE1" file, at most 32 MiB, with a BLAKE3 checksum (`crates/larp-gpu/src/tablefill/replay.rs:1-5`, `Recorder::request` `:29-51`, `Batch::append` `:75-109`). Only index bits and sizes leave the process, no addresses (`:54-56`, `INDEX_BITS` `:19`).
- The file is written on a separate thread so the recording thread never waits for disk, and published atomically with a hard link (`record`, `:112-157`; `publish`, `:161-170`).
- `run` (`:378-437`) replays a trace on 1-32 worker threads in alternating ABBA/BAAB order and writes `run.json` with decode timings. It measures decoder throughput only, never frame rate (`:376-377`). Capture runs must not be used for timing (`:5`).

### Freed view slots (`slotfree.rs`)
- The game returns a view slot with `desc_view_pool_free`, a lock-free last-in-first-out push with no frame count: the slot freed last is handed out next (`crates/larp-gpu/src/slotfree.rs:4-6`). Two game paths (material parameter change, mip record release) free slots that lists still in flight may read by index (`:7-11`). On the console only one frame is in flight so nothing shows; on PC the reused slot can show the wrong texture in an older list (`:12-17`).
- The detour calls `defer(slot)` (`:233-254`): it clears the record's first word (so the layer reads "no view"), registers a hold (AMD or diagnostics only, `track_holds`, `:194-196`), and queues the slot with the current frame.
- A queued slot is stamped once **3 frames** have begun since its free (`FRAMES`, `:63`) with the last submission started then; it is pushed back to the pool once that submission has finished (`Queue::take_ready`, `:101-132`). `send` (`:260-280`) runs after each submission.
- Before each push, the slot's registry hold is ended and its host slot made null (`finish_send`, `:282-313`), so the next view written there starts clean.
- If more than 65,536 slots wait (`LIMIT`, `:67`), the oldest are pushed early and a warning is logged once (`:286-294`). The pool holds 327,680 slots and a driven run frees up to about 2,800 a frame (`:65-66`).
- An O(1) stamping cursor (`stamped`, `:80-85`) replaced a full rescan; a benchmark test documents the speed-up.

### Material table check (`tableslots.rs`, diagnostics)
- The game names a material's texture-index table at a draw's bind and in a ray-tracing hit record (`crates/larp-gpu/src/tableslots.rs:13-17`). `table` (`:122-160`) classifies every slot named (texture, null texture, UAV, buffer, constant, held back, ended, empty, other word, outside the heap), logs the first 80 non-texture finds per kind, and keeps up to 65,536 seen entries with first/last frames (`KEPT`, `:70`).
- `line` (`:165-230`) reports per-frame counts and the 8 longest-lived bad entries. This explains wrong textures on surfaces caused by slot reuse.

## File by file
- **`tablefill.rs`**: transient fill notes, persistent table discovery, write counting for persistent tables, the layout decoder and the table counters. Test: bulk decode appends entries and the fallback omits invalid slots (`:238-269`).
- **`tablefill/replay.rs`**: capture of layouts to a `.vkt` file and an offline multi-threaded benchmark. Tests: an unaligned layout keeps duplicates and skips invalid slots; trace round-trip checks sequence and checksum; alternating order math.
- **`slotfree.rs`**: the delay queue for freed view slots and its diagnostics line. Tests: a cleared record stays held until return; forced return releases only the oldest; frame and submission gates; the stamping cursor matches a full scan including limit eviction; a benchmark (ignored).
- **`tableslots.rs`**: diagnostics of material texture-index tables. No tests.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `filled` / `noted` | `tablefill.rs:79`, `:102` | Fill detour note and its pickup at bind |
| `persistent_tables` / `persistent` | `tablefill.rs:284`, `:320` | Locate and read the game's persistent tables |
| `Described` | `tablefill.rs:38` | None / Transient(layout) / Persistent(i) |
| `entries` / `decode` | `tablefill.rs:120`, `:177` | Layout -> list of (index, class) |
| `will_write` / `written` / `writes` | `tablefill.rs:371`, `:392`, `:364` | Persistent table rewrite tracking |
| `replay::record` / `replay::run` | `replay.rs:112`, `:378` | Capture and offline benchmark |
| `slotfree::defer` / `send` | `slotfree.rs:233`, `:260` | Delay and later return freed slots |
| `slotfree::waits` / `active` | `slotfree.rs:204`, `:199` | Whether a slot is held back / detour placed |
| `tableslots::table` | `tableslots.rs:122` | Classify a material table's slots |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `LARP_TABLE_REPLAY_CAPTURE` | unset | Absolute `.vkt` path; records 65,536 layout decodes (feature `replay` builds only) | `replay.rs:30` |
| `LARP_TABLE_REPLAY_AFTER` | 0 | Decodes to skip before capture | `replay.rs:35` |
| `LARP_CARD_TIMES` | off (read in `crate::cardzones`) | Turns on table counters and their info line | `tablefill.rs:512` |
| `TOGETHER` | 256 | Per-thread count batching | `tablefill.rs:498` |
| `CALLS` / `MAX_BYTES` | 65,536 / 32 MiB | Replay capture size | `replay.rs:17-18` |
| `FRAMES` | 3 | Frames before a freed slot may be stamped | `slotfree.rs:63` |
| `LIMIT` | 65,536 | Max slots held back before early return | `slotfree.rs:67` |
| `KEPT` / `SAID` | 65,536 / 80 | tableslots memory and log limits | `tableslots.rs:70-72` |

## Log messages
- `descriptor tables: a transient table's layout has bytes +10 or +12 set, which its fill does not read (said once; counted)` (warn): a layout the decoder may read differently from the game.
- `descriptor tables: a layout names an entry past the table's size; left out (said once)` (warn): a malformed layout.
- `descriptor tables: the persistent ones read from the title's table objects, 0x.. to 0x..` (debug): persistent tables found.
- `descriptor tables from the title's fills (LARP_CARD_TIMES), per frame over N frames: ...` (info): includes **"draws or dispatches dropped for a table nothing described"**. A non-zero number means missing geometry or effects.
- `freed view slots: more than 65536 wait to go back to the title's pool; the oldest go back before their lists have finished` (warn once): possible wrong textures for a moment.
- `table replay capture saved` / `table replay capture failed` / `table replay exceeded 32 MiB, no trace written` / `table replay needs an absolute .vkt path` / `invalid LARP_TABLE_REPLAY_AFTER` / `table replay writer unavailable` (replay builds).
- Diagnostics only: `freed view slots per frame: ...`, `material tables: ...`, `material tables at ...`.

## Performance
- `noted` is a thread-local read; `entries` reads the layout from game memory every bind and decodes it with no allocation in the common case.
- `written` / `will_write` do a binary search over persistent tables per descriptor copy only when the copy touches their address range (cheap early-out on `low`/`high`).
- `slotfree::defer` takes one global mutex per freed slot (up to ~2,800 a frame) and pushes ready slots outside the lock. `send` returns immediately when nothing waits (`HAS_WAITING`). On NVIDIA release builds no hold set is kept.
- Holding freed slots for 3 frames plus GPU completion is cheap in memory (a 24-byte entry each).
- `tableslots` takes a global mutex per non-texture slot it sees; diagnostics only.

## Risks, bugs and oddities
- **Dropped draws are silent in normal play** (`tablefill.rs:476-477`): they are counted but only printed with `LARP_CARD_TIMES` or diagnostics. Missing objects would have no log line. Confidence medium.
- **Persistent tables are read once** (`PERSISTENT` `OnceLock`, `:316-361`): if the game ever made more table objects later, they would not be found and their draws would be dropped. Confidence low (the comment says all are made at init).
- **slotfree early return** (`slotfree.rs:118-124`): past 65,536 waiting, slots go back before lists finish, which can show a wrong texture briefly. Confidence low that it triggers.
- **slotfree relies on frame counts from the submit thread** (`:21-31`); if the game's threading changes (a different title), three frames may not be enough. Confidence low.
- **The layout's +10/+12 assumption** (`:74-78`) is inferred from the game's code; odd layouts are counted, not handled differently.

## How it could be improved
1. **Log dropped draws in release builds** [visual] [stability]. A once-per-minute warning when `N::Dropped` is non-zero, naming the program, would show missing-object bugs without `LARP_CARD_TIMES`. Impact medium, effort small.
2. **Re-read persistent tables if a bind misses** [stability]. On a `Described::None` bind whose address lies in the persistent range, re-scan the game's array once. Impact low, effort small.
3. **Use `HAS_WAITING`-style fast path in `defer`** [stutter]. Batch frees per thread and push to the shared queue once per frame to avoid a global mutex per free during streaming. Impact low, effort small.
4. **Make `slotfree::FRAMES` an environment option** [stability]. Helps testing other titles or frame pacing modes (frame generation). Impact low, effort small.

## Related
- [[larp-gpu - descriptor (view records and title heaps)]]
- [[larp-gpu - descriptor host (host view heaps)]]
- [[larp-gpu - descriptor stage (staged views)]]
- [[larp-gpu - draw]], [[larp-gpu - list]], [[larp-gpu - texevents]], [[larp-gpu - cardzones]]
