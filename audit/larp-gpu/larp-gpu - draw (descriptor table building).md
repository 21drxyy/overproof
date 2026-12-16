---
crate: larp-gpu
files:
  - crates/larp-gpu/src/draw.rs lines 9006-10510 (of 14430)
lines: 1505
tags: [audit, audit/larp-gpu, topic/descriptors, topic/draw-binding, topic/table-lists]
aliases: [table lists, descriptor table lists, stage_lists, stand, standing list, Built list, list_entry, owed work, carried entries, converge scratch chunk, single slots, dynamic descriptor slots, SINGLES_AT_ONCE, LIST_MOST, null slot, byte views, unsigned twins, half views, draw dropped no scratch memory, descriptor table nothing described]
---
# Draw binding: building descriptor table lists

**In one paragraph:** Xbox shaders read textures and buffers through *descriptor tables*: arrays of 32-byte records (descriptors) that the game writes in its own memory. A PC GPU cannot read those records. So before each draw or dispatch, Overproof turns every table a shader stage reads into a **list**: one 32-bit word per table entry, usually the number of a host descriptor slot that shows the same texture or buffer (a "bindless" index into the big host heap), or a special word for constants, nulls and raw bytes. The lists are written into the command list's scratch upload memory, and the translated shader reads them through one raw buffer view (`t<SLOT_TABLES>`). Building a list means finding or creating a host descriptor for every entry *and* making sure the memory behind it is up to date on the card ("made readable"). That is expensive, so a built list is kept ("**standing**") and reused at later draws until something it depends on changes, and only the work still **owed** for entries the stage actually reads is redone. This range is that machinery: `stage_lists` (all tables of one stage), `stand` (build or revalidate one table's list), `list_entry` (one entry's word), and the single-slot allocator with its roll-back on failure.

## At a glance
| | |
|---|---|
| Job | Produce, for each shader stage at each draw/dispatch, the host-slot lists of every descriptor table it reads, and the GPU handle of the raw view they are read through |
| Runs on | The thread recording the title's command list (one `State` per `HostList`), at every bind of a stage that reads view tables and is not served by the promoted path |
| Hot path? | Yes, among the hottest CPU code: it runs per stage per draw. The standing-list fast path is designed so that most binds do almost nothing |
| Depends on | [[larp-gpu - descriptor]] (records, `stage::quick/take/find/moved`, `HostHeap`), [[larp-gpu - tablefill]] (`Described`, layouts, counters, `table_reading` guard), [[larp-gpu - halves]], [[larp-gpu - shadow]], [[larp-gpu - host (core state, copy queue and object lifetimes)]] (`scratch_words`), `readable()` and `Seen` ([[larp-gpu - draw (descriptor walk bookkeeping, counters and heap picks)]]), `Built` and `PlaceSlab` ([[larp-gpu - draw (promoted stage cache and placement slabs)]]) |
| Used by | `table_lists` ([[larp-gpu - draw (promoted views and bundles)]]), called from `State::bind` at `draw.rs:5645` ([[larp-gpu - draw (bind)]]); `single`/`held_view`/`finish_held_view` are also used by the promoted paths |

## How it works

### Words used below
- **Word** (one per entry): a host view slot index; `host.title_null()` (the null slot); `CONSTANTS_IN_HEAP | units` (constants the shader reads raw from the heap view); a raw view slot over copied constants; or flags like `BYTES_IN_HEAP` and a packed shift (`larp_shader::emit`).
- **`Built`**: one cached list (its words, entries, records, owed bits, scratch chunk/offset). Kept per root slot for *transient* tables (`At::Slot`) or per persistent table (`At::Persistent`; the first 256 in a vector, `PERSISTENT_FAST`, the rest in a map) (`built_mut`, `draw.rs:9853-9874`).
- **Transient vs persistent table** (`Described`, from [[larp-gpu - tablefill]]): transient = the table the recording thread last filled; persistent = a long-lived table the game rewrites, protected by a read guard and a `writes` count.
- **Counts** (`Counts`): `moved` (staged slots moved), `buffers`, `textures`, `objects` (times the list's "ready" bits were emptied or a buffer-object write lock opened). A list stands only under the counts it was built with; when a count moves, the work whose **`Lasts`** depended on it is owed again.
- **Staged view**: a host descriptor already made for a game descriptor and kept in a shared "stage" so the same record maps to the same slot; `stage::quick` finds it with one memory load.
- **Single slot**: a host descriptor slot private to this command list, for a view not staged here; held until the list's submission has run.

### `stage_lists`: all tables of one stage (`draw.rs:8989-9396`)
1. No view heap bound or no list context → drop the draw (warning once if no view heap, `:9019-9024`).
2. Snapshot the counts `now` *before* reading any record, because earlier stages may have moved slots or written textures (`:9027-9035`). Count binds with half views (`:9036-9038`).
3. For each table in the stage's plan (`:9040`):
   - Skip roots that are not tables. A table outside the bound view heap is a sampler table: mirror its samplers instead (`mirror_sampler_used`, `:9050-9053`).
   - Look up how the table was described. **Nothing described → the whole draw is dropped** with a warning once and a `tablefill` Dropped count (`:9060-9070`).
   - Work out the extra entries read besides the named ones: entries selected by a root constant (`byte_offset + (constant << shift)) / 32`, `:9081-9085`) and "halves" entries; sort, dedup, and cut anything at or past `LIST_MOST` = 16384 with a warning once (`:9077-9094`).
   - Fast reuse check (`:9134-9150`): if the existing `Built` is made, from the same part of the title's list, same host list, same live serial, same heap, same write count, and `reuse_standing` agrees (`Built` impl, outside this range), use it with no further work. Otherwise swap the list out (using a spare boxed `Built` in `self.lent` so nothing is allocated, `:9152-9153`) and call `stand` inside `try_stand` (`:9154-9160`).
   - Decide whether the stage needs **its own copy** of the list (`:9166-9208`): when it must see the *unsigned twin* of a view (`half_twins`, `crate::halves`), reads entries by byte position as standalone slots (`needs_byte_views`), or needs per-entry shifts packed (`packed_shifts`). The own copy is the table's words padded with null words up to `reach`, with packed shifts OR-ed in (`:9189-9200`). A per-list `own_table_cache` (reset when the host list changes, `:9108-9111`) lets single-table stages with no picks reuse an earlier own copy (`:9130`, `:9143-9146`, `:9173-9175`, `:9262-9270`).
   - Put the `Built` back (`:9209-9211`); if `stand` failed, drop the draw (`stood?`, `:9212`).
   - If the list can be read in place, record its placement (`:9213-9214`). Otherwise warn once if the stage reads past the table's size (`:9216-9224`), then fill the twin words (`twin_entry`) and byte-view words (`view_entry`, using the persistent snapshot's record or the live record) inside `try_table_slots` so a failure rolls back (`:9229-9260`), and record an own placement (`:9261`).
   - Diagnostics builds: check constant reads past their size (`constcheck::read_past`, `:9274-9298`).
4. A stage that reads no view table still gets one null word so its view exists (`:9301-9305`).
5. Write all own words into scratch in one `put` and fix up their chunk and offset (`:9307-9320`).
6. **Converge into one chunk** (`:9321-9365`): the shader reads all lists through one raw view, so they must lie in one scratch chunk. If they don't, pick a target (`choose_target_chunk`, preferring the active placement slab or newest chunk), then up to 3 rounds copy the lists that lie elsewhere into a fresh run in the target and update each `Built`'s location (`tablefill` Copied). It never allocates back into an older slab chunk (`:9337-9340`).
7. Diagnostics: check list slots for destroyed objects (`shows::listed`, `:9368-9377`).
8. Find the raw view of the target chunk (`last_list_view` one-entry cache, then `list_views` map). If the lists could not be put in one chunk → drop the draw with a warning once (`:9378-9391`).
9. Report each table's user-data dword (byte offset × 8) into `made` and return the GPU handle of the chunk's raw view (`:9392-9395`).

### `stand`: build or revalidate one table's list (`draw.rs:9398-9743`)
1. For a persistent table, take the table's read guard and its write count (`:9434-9437`). The list "stands" if made under the same part, list, live serial, heap and write count (`:9438-9443`).
2. If it does not stand: remember whether the previous fill's list can be used as a base (`prior`), swap the old entries into `before`, and get the new layout's entries from `tablefill::entries` (`:9444-9456`).
3. For a persistent table, capture a snapshot of the records under the guard (all records if not standing or slots moved, else only dirty and read ones) (`:9457-9461`), then **drop the guard** before any driver calls or uploads (`:9462-9464`).
4. **Build** (`:9478-9604`), when not standing:
   - `from_before`: the previous list can be carried if the same transient layout, part, list, serial, heap, `moved` count, entry count, and every entry's index and class match (`:9485-9501`). Otherwise reset words to null and clear snapshots (`:9502-9508`).
   - For each entry: if the record is byte-identical to the one before and the old word is carriable (a staged slot or null, a byte-place word, or in-heap constants), **carry** it with no work (`carry_entry`, diagnostics cross-check `carry_checked`) (`:9529-9552`). A single slot the list owns for the same record is passed as `kept` so it is reused rather than reallocated (`:9556`).
   - Otherwise, if the record is a fed-heap byte view, write a bytes word (`bytes_word_from_record`, `:9567-9578`); else call `list_entry` (`:9579`). Note owed work and lifetimes per entry (`:9581-9582`).
   - Recompute shifts and, if any word changed, write the list to a new place in scratch (`put`), so draws already recorded keep reading the old words (`:9585-9588`). Save the identity fields and counters (`:9589-9594`). Carry statistics: Carries, Carried, CarriesInPlace (`:9598-9600`).
5. **Slots moved** since the list was built (`:9605-9650`): retake every entry except byte-place ones with `list_entry` (keeping owned single slots), rewrite the list to new scratch if any word changed.
6. **Other counts changed** (`:9651-9668`): mark entries whose `Lasts` matches the dirty mask as owed again.
7. **Nothing owed → done** (`:9670-9677`; counted as Found/Skipped).
8. **Do the owed work for the entries this stage reads** (`:9680-9728`): walk `owing & reads.bits` 64 bits at a time with `trailing_zeros`, then the picked entries. A deferred entry (a null kept because its upload failed while unread) is now made for real (`resolve_deferred`); others call `read_entry` to make memory readable again and clear their owed bit. If a word changed, write the list anew (`:9729-9733`). Count Found/Worked/WorkedEntries.

### `list_entry`: one entry's word (`draw.rs:9973-10228`)
In order:
1. Past the heap's end → null slot (`:10036-10039`). A kept deferred entry that is still not read stays deferred (`Entry::keep_deferred`, `:10040-10042`).
2. **Already named by this list and ready** (or not read now): one load via `stage::quick`; owed if not ready (`:10049-10066`).
3. **Staged view** (`stage::take`, `:10083-10128`): count how it was found (made, table, carried, fallback, first or repeat; `Sight`), mark it named, make it readable if read, record readiness in `Seen` (only if the making noted nothing, `why == 0`), and return the staged slot.
4. **Refused view** (`Got::Refused`): a null for that view in a single slot (reusing a kept one), made readable (`:10130-10144`). **Unavailable** (upload refused): a deferred null if not read, else `None` aborting the bind (`Entry::unavailable`, `:10145`, `draw.rs:2543`). **Gone**: no view (`:10146`).
5. Not staged here: decode the record's view directly (`:10148-10154`).
6. **Constant view** (`:10159-10207`): a kept place is reused; zero address or size → the list's shared zero raw view (`null_constants`); else `table_constants` decides: in the heap view (`CONSTANTS_IN_HEAP | units`), or copied somewhere and shown through a raw view in a single slot sized to a 256-byte multiple, or nothing (null). An upload refusal makes the entry deferred/unavailable.
7. **Any other view** (`:10208-10221`): reuse a kept own slot or make a held view in a new single slot (`held_view`), make it readable, owed if readiness is not steady.
8. No view at all → null slot with a warning once (`:10222-10226`).

### `read_entry`: redo the owed work of a standing entry (`draw.rs:9802-9848`)
For a staged record whose slot still equals the list's word: ready in `Seen` → done (`Sight::Repeat`); else find (not make) the staged view and run `readable`, recording steady readiness. Otherwise decode the view: constants or none last for the list; other views run `readable`.

### `view_entry`, `twin_entry` (`draw.rs:10230-10283`)
- `view_entry`: a single slot showing the view named by a 32-byte record, for entries the program reads by byte position. Cached per list in `byte_views` by `(heap, record words, kind)` (`:10251-10262`).
- `twin_entry`: a single slot showing the *unsigned twin* of a view (for shaders that move 16-bit halves, `crate::halves`), made readable as the original view (`:10270-10283`).

### Slot allocation and roll-back (`draw.rs:10315-10436`)
- `null_constants`: one zero-reading raw view per list per heap, stored in `list_views` under chunk 0 (`:10319-10327`).
- `held_view` / `finish_held_view`: take a single slot, make the view; on upload refusal give the slot back (`return_single`) so it is not published; keep any extra resource alive in `self.held` (`:10331-10356`).
- `return_single`: undo the last single taken from either the singles batch or the bundle batch; `debug_assert` if it came from neither (`:10361-10369`).
- `try_stand`: on failure, mark the `Built` unmade and not a prior so the next bind rebuilds it cleanly (`:10374-10381`).
- `try_table_slots` / `rollback_table_slots`: snapshot the single/bundle batches, dynamic batch count and held count; on failure restore them, forget `list_views`/`byte_views` entries that point at unpublished slots, reset the one-entry view cache, and release dynamic batches taken during the attempt (`:10387-10418`).
- `single`: a single dynamic slot from the current singles batch, then the bundle batch, else a new batch of `SINGLES_AT_ONCE` = 16 from the heap (`host.dynamic_batch`), remembered in `self.dynamic` for release at reset (`:10423-10436`).

### Placement in scratch memory (`draw.rs:9892-9971`)
- `has_list_view`: whether a chunk already has its raw view, with a one-entry cache (`:9893-9905`).
- `place`: asks the placement slab (`PlaceSlab::place_with`) for room for `n` words in the list's scratch memory (`list.scratch_words`), and when a chunk is first used makes its raw view over the whole buffer (`host.raw_at(view, buffer, 0, width)`) in a single slot (`:9913-9955`). No scratch memory → warning once and the draw is dropped.
- `put`: `place` then copy the words in (`:9959-9971`).

### Diagnostics-only helpers
- `carry_checked` (`:9745-9800`): rebuilds a carried entry and compares; warns for the first 8 differences.
- `repeat_checked` (`:10285-10313`): checks that a staged buffer view skipped as ready really has its refresh and buffer-object lock noted.
- `trace` (`:10438-10482`): at debug level, logs the first 64 draws (or every draw of a captured frame) with topology, pipeline, targets, vertex buffer and what each shader reads; also keeps up to `FRAME_LIMIT` lines for the frame capture.
- `reads` (`:10484-10509`): one line per resource each stage of the current pipeline reads.

## File by file
- `crates/larp-gpu/src/draw.rs` lines 9006-10510: part of `impl State`. `stage_lists`, `stand`, `carry_checked`, `read_entry`, `built_mut`/`built_ref`, `has_list_view`, `place`, `put`, `list_entry`, `view_entry`, `twin_entry`, `repeat_checked`, `null_constants`, `held_view`, `finish_held_view`, `return_single`, `try_stand`, `try_table_slots`, `rollback_table_slots`, `single`, `trace`, `reads`. (The doc comment of `stage_lists` starts at `:8989`, in the range of [[larp-gpu - draw (promoted views and bundles)]].) Tests for this code (for example `upload_refusal_discards_partial_retake_and_restores_unused_slots`, `refused_single_returns_to_the_batch_it_came_from`, `standing_snapshot_*`, `incremental_owing_carry_and_dirty_mark_match_full_owe`) are in [[larp-gpu - draw (tests)]].

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `stage_lists` | `draw.rs:9006` | All table lists of one stage; returns the chunk's raw view handle and per-table offsets |
| `stand` | `draw.rs:9414` | Build, carry, retake or revalidate one table's `Built` list |
| `list_entry` | `draw.rs:10001` | The word (and owed/lasts/own flags) for one entry |
| `read_entry` | `draw.rs:9811` | Redo owed "make readable" work for a standing entry |
| `built_mut` / `built_ref` | `draw.rs:9853`, `:9878` | Where a table's `Built` lives (root slot or persistent) |
| `place` / `put` / `has_list_view` | `draw.rs:9913`, `:9959`, `:9893` | Scratch placement of list words and per-chunk raw views |
| `view_entry` / `twin_entry` | `draw.rs:10237`, `:10270` | Own-slot views for byte-addressed entries and unsigned twins |
| `null_constants` | `draw.rs:10319` | Per-list zero raw view for null constant views |
| `held_view` / `finish_held_view` / `return_single` | `draw.rs:10331-10369` | Make a view in a single slot, unpublish on refusal |
| `try_stand` / `try_table_slots` / `rollback_table_slots` | `draw.rs:10374-10418` | Transactional slot allocation for a table |
| `single` | `draw.rs:10423` | One dynamic slot, batched 16 at a time |
| `carry_checked`, `repeat_checked`, `trace`, `reads` | `draw.rs:9752`, `:10293`, `:10441`, `:10487` | Diagnostics-build checks and draw tracing |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `SINGLES_AT_ONCE` | 16 | Single slots taken per heap allocator call | `draw.rs:2823`, used `:10430` |
| `LIST_MOST` | 16384 (`1 << 14`) | Highest entry index a list holds; picks past it are not written | `draw.rs:2827`, used `:9077`, `:9089` |
| `PERSISTENT_FAST` | 256 | Persistent tables below this index use a vector, others a map | `draw.rs:782`, used `:9125`, `:9862` |
| Converge rounds | 3 | Max rounds to gather lists into one chunk | `draw.rs:9332` |
| Constant raw view size | multiple of 256 bytes | Room a copied constant view is shown with | `draw.rs:10198` |
| `carry_checked` warning cap | 8 | Diagnostics warnings for carried-word differences | `draw.rs:9788` |
| `trace` cap | 64 draws, `FRAME_LIMIT` lines | Debug trace volume | `draw.rs:10447`, `:10474` |
| Cargo feature `diagnostics` | off in release | Enables `carry_checked`, `repeat_checked`, `trace`, `reads`, constcheck, drawstat counters | throughout |
No environment variables are read in this range.

## Log messages
All `once!` warnings fire **only the first time** in the whole run (one `std::sync::Once` per call site, `draw.rs:4106-4111`), so later occurrences are silent.
- `draw: dropped, a stage reads its tables through lists without a bound view heap` (`:9021`): the game drew without setting a descriptor heap; the draw is skipped (missing object).
- `descriptor table: a draw or dispatch reads one nothing described (not the table of its thread's last fill, not a persistent table), it is dropped` (`:9062-9067`): the table's contents are unknown to Overproof; the draw is skipped. A likely cause of missing objects or effects.
- `table entry: one selected past the most a list holds is not written` (`:9090`): a root constant selected an entry index ≥ 16384.
- `table entry: a stage names or selects one at or past the table's size, it reads the null slot` (`:9217-9223`): the shader reads past the table; those reads see null (black or zero).
- `draw: dropped, a stage's table lists could not be put in one scratch chunk` (`:9387`): the draw is skipped.
- `draw: dropped, no scratch memory for a stage's table lists` (`:9952`): scratch upload memory ran out; the draw is skipped.
- `table entry: one its layout names holds no view, it is given the null slot` (`:10223`).
- Diagnostics only: `table lists: a list carries for a record another word than a build finds (the first 8 are said)` (`:9797`), the `repeat_differs` messages (`:10303`, `:10311`), and `draw ...` debug trace lines (`:10472`).

## Performance
- **Fast path**: a standing list with nothing owed costs a handful of field compares plus `reuse_standing`, no locks and no allocation (`:9134-9150`, `:9670-9677`). That is the common case for static scenery.
- **Persistent tables** take a read guard (`crate::list::table_reading`) only while snapshotting records; the guard is dropped before any driver calls (`:9462-9464`). Good for 6-core contention.
- **Rebuilds** (new fill, moved slots) walk every entry and may make new host descriptors (`CreateShaderResourceView`-class work in `make_held`) and refresh shadows. Each changed list is rewritten to new scratch space rather than in place (`:9587`, `:9646`, `:9732`), so scratch use grows with churn within a list.
- **Converge copies** (`:9332-9363`) cost CPU copies and scratch space whenever a stage's lists sit in different chunks; `tablefill` Copied counts them.
- **Owed work loop** uses 64-bit masks with `trailing_zeros` (`:9702-9727`): cheap.
- Allocation: scratch vectors (`TableScratch`), spare `Built` boxes (`lent`, `built_pool`) avoid steady-state heap allocation. `own_table_cache`, `byte_views`, `list_views` are hash maps per list.
- **GPU side**: lists live in upload memory (system RAM), so every shader descriptor lookup first reads a word over PCIe (cached in GPU L2 after the first touch). On the owner's PCIe 3.0 platform this adds some latency per wave (**size unsure**). Descriptor slots taken as singles are held until the list's submission completes, so heavy churn uses more of the host heap.
- Dropped draws (the warnings above) save GPU time but show up as missing objects; because warnings fire once, a frame with many drops looks normal in the log.

## Risks, bugs and oddities
1. **Silent repeated drops**: every drop path uses `once!`, so after the first, missing draws leave no trace in launcher.log (`:9021`, `:9062`, `:9387`, `:9952`). Only `tablefill::N::Dropped` counts the "nothing described" case. Makes pop-in or missing-object reports hard to diagnose. Confidence: high.
2. **`own_start.unwrap()`** at `:9225`: relies on `placed.is_none()` implying `own_start.is_some()`. True today because `stood?` at `:9212` returns first when `stood` is `None`, and `own_start` is set whenever `stood.is_some() && placed.is_none()` (`:9188`). Correct but fragile under refactoring. Confidence: high (correct now).
3. **`return_single` in release builds** silently does nothing if the slot came from neither batch (`:10368`), leaking that slot until list reset. Probably unreachable. Confidence: low.
4. **Rewrite-to-new-scratch on every change** (`:9587`, `:9646`, `:9732`) is required for correctness (earlier draws read the old words) but means a table rewritten many times in one list consumes scratch linearly, raising the chance of hitting "no scratch memory" on very busy lists. Confidence: medium.
5. **Index 0 sentinel**: `null_constants` stores its slot in `list_views` under chunk 0 (`:10320-10325`), and `has_list_view` treats chunk 0 as "no chunk" (`:9894-9896`). Works because real chunks are buffer pointers (never 0), but it overloads one map. Confidence: high (works), maintainability only.
6. The picks computation `index.byte_offset.wrapping_add(constant << index.shift) / 32` (`:9084`) uses wrapping arithmetic on game-supplied constants; a negative offset wraps to a huge index, which is then cut by `LIST_MOST`, so it is safe but silently reads null. Confidence: medium.

## How it could be improved
1. **[stutter] [pop-in]** Replace the `once!` drop warnings with per-frame counters (dropped draws by reason) reported in the existing per-second/frame lines. Missing geometry while driving could then be tied to a cause. Impact high for diagnosis, effort small.
2. **[low-end]** Keep table lists in a default-heap (VRAM) ring copied once per list, or at least for persistent tables that stand across many draws, instead of upload memory read over PCIe. Fewer PCIe reads per shader wave on a GPU-bound RTX 2070. Impact medium (**unsure, needs measuring**), effort medium.
3. **[stutter]** Reduce rebuilds caused by `moved` counts: retake only entries whose staged slot actually moved (track moved slot ranges) instead of all entries (`:9605-9650`). Lower CPU spikes on the recording threads when the stage reshuffles. Impact medium, effort medium to large.
4. **[low-end]** Allocate lists for all of a stage's tables from one slab request up front so `stage_lists` rarely needs the converge copy (`:9321-9365`). Saves CPU copies and scratch space. Impact low to medium, effort medium.
5. **[stability]** Turn the `own_start.unwrap()` (`:9225`) into a pattern match, and make `return_single` log in release when the slot is not found. Impact low, effort small.
6. **[maintainability]** `stand` is about 330 lines with four phases (build/carry, retake, dirty, owed work); splitting it into named functions per phase would make the invalidation rules easier to audit. Impact low, effort medium.

## Related
- [[larp-gpu - draw (overview)]]
- [[larp-gpu - draw (bind)]] (caller via `table_lists`)
- [[larp-gpu - draw (promoted views and bundles)]] (`table_lists`, `with_table_scratch`, the promoted alternative)
- [[larp-gpu - draw (promoted stage cache and placement slabs)]] (`PlaceSlab`, `choose_target_chunk`, `TableScratch`, `TableSnapshot`, `Built` storage and pool)
- [[larp-gpu - draw (descriptor walk bookkeeping, counters and heap picks)]] (`Own`, `Lasts`, `Entry`, `Seen`, `Sight`, `table_constants`, `SINGLES_AT_ONCE`, `LIST_MOST`)
- [[larp-gpu - draw (draw calls, indirect and fixed-function state)]] (`Built` methods `reuse_standing`, `placement`, `carry_entry`, `readable`, `half_twins`, `bytes_word_from_record`)
- [[larp-gpu - draw (tests)]]
- [[larp-gpu - descriptor]], [[larp-gpu - tablefill]], [[larp-gpu - halves]], [[larp-gpu - shadow]]
