---
crate: larp-gpu
files:
  - crates/larp-gpu/src/draw.rs lines 1134-2463 (of 14430)
lines: 1330
tags: [audit, audit/larp-gpu, topic/draw, topic/descriptors, topic/caching]
aliases: [promoted stage cache, PromotedStageCache, LARP_PROMOTED_STAGE_CACHE, PlaceSlab, place slab, scratch sub-allocator, choose_target_chunk, tables_done, descriptor tables given back, Built, table list, BuiltPool, TableSnapshot, PromotedSource, SingleSlots, placeholder slot, bundle slots]
---
# Promoted stage cache, placement slabs and table-list storage (draw.rs part 2)

**In one paragraph:** This slice holds the caches and small allocators that make binding descriptor tables cheap. A *descriptor table* is a block of descriptors (small records that tell the GPU where a texture or buffer is and how to read it) that a shader reads. The game fills tables in console format; Overproof must translate each into a "list" of PC descriptor slots before a draw. Here live: the **promoted stage cache** (remembers, per shader stage, the exact root arguments it resolved last time so an unchanged stage can be re-bound without re-resolving anything), the **placement slab** (a tiny bump allocator inside the host list's upload scratch memory that holds those lists), the `Built` structure that is one translated table list, the pool that recycles them, and `State::tables_done`, which hands borrowed descriptor slots back after a list has run on the GPU.

## At a glance
| | |
|---|---|
| Job | Per-list caches and storage for translated descriptor tables; stage-level replay cache; release of descriptor slots after execution |
| Runs on | Game recording threads (bind path, per draw/dispatch); `tables_done` on the submit/queue thread after a submission completes (`queue.rs:294,849`, `list.rs:201-208`, `list/thin.rs:4200`) |
| Hot path? | Yes. `PromotedStageCache::lookup` and `PlaceSlab::place_with` run per stage per draw; `TableSnapshot::capture` per table bind |
| Depends on | [[larp-gpu - descriptor]] (`stage::moved`, `stage::seq`, `release_dynamic`, `record_words`), [[larp-gpu - tablefill]] (`Described`, `writes`, `INDEX`), [[larp-gpu - host]] (`HostList::scratch_words`, `defers_gpu_write`, `flights_write`, `late`, `Reuse`), [[larp-gpu - shadow]] |
| Used by | [[larp-gpu - draw (bind)]], [[larp-gpu - draw (promoted views and bundles)]], [[larp-gpu - draw (descriptor table building)]] |

## How it works

### Scratch and TableScratch (`draw.rs:1134-1161`)
`Scratch` holds temporary vectors a bind fills and empties again (`values`, `made`, `addresses`, `constants`, `rtvs`, and a boxed `TableScratch`), kept on the `State` so later binds reuse the memory. The doc comment (`draw.rs:1129-1132`, in the previous note's range) says heap allocation was 6% of recording-thread samples before this. `TableScratch` (`draw.rs:1152-1161`) has the per-stage table temporaries: words, placement starts, selected slots, twin views, viewed kinds, and a `TableSnapshot`. It is boxed so a stage can move just one pointer out of `State` while borrowing the rest (`draw.rs:1146-1148`). `Scratch::clear` (`draw.rs:2037-2057`) calls `Reuse::reuse` on each vector (empty but keep capacity).

### TableSnapshot (`draw.rs:1163-1231`)
While the game's descriptor bytes are protected by a "rewrite guard", the records a bind needs are copied into `entries` (one 32-byte record per layout entry) and `halves` (records for "half" views that may sit outside the layout). `capture` either reads every entry (`all`), or, for a list that already stands, only the entries that are named/picked by the stage **and** either owed work or in the stage's byte-view slot mask (`draw.rs:1196-1226`). If the table's `lasts_mask` intersects the dirty mask, every named entry is captured. Unvisited entries in a sparse capture are stale scratch and must never satisfy a later bind (`draw.rs:1164-1165`).

### Record helpers (`draw.rs:1233-1258`)
- `decoded_view` turns a decoded record (constant view or staged record) into a `View`.
- `table_record(table, in_heap, k)` reads the 32-byte record at `table + k*32`, or zeros past the heap's end.
- `bind_record` takes the captured copy if present, else reads live. `#[inline(always)]` to keep the 32 bytes in registers (comment `draw.rs:1250-1251`).

### Slot bookkeeping types (`draw.rs:1260-1306`, `1767-1796`)
- `SingleSlots { heap, remaining }`: a run of dynamic descriptor slots taken from a heap and not used yet. `run(heap, n)` cuts `n` consecutive slots; `take(heap)` takes one, and **forgets the whole run if the heap changed** (`draw.rs:1789-1795`). Test `descriptor_tails_are_disjoint_and_heap_local` (`draw.rs:1767-1777`) checks this.
- `PlaceholderSlot { slot, bias }`: a stand-in slot used until a view is published.
- `PromotedTableSlot` (`draw.rs:1273-1306`): a cached promoted table view's slot and bias, plus how long its "readiness" lasts (`Steady`). `reuse` re-runs `make_readable` when the view is a UAV (writes must be declared every bind) or when readiness expired (for textures: when the global texture write count moved).

### PromotedNull and PromotedTake (`draw.rs:1308-1353`)
`PromotedNull::Described` = the descriptor bytes really ask for nothing of this shape (stable, cacheable). `PromotedNull::Missed` = nothing usable *right now* (refused, gone, out of scratch, no shadow copy): bind null for this draw but mark the stage not steady so it is resolved again next time (`draw.rs:1326-1331`). This prevents caching a temporary failure such as a mip view refused before first publication (`draw.rs:1310-1314`). `promoted_take` maps a staging answer (`Got`) to `Staged`/`Direct`/`Null`, or `None` for `Unavailable` (abort the bind without publishing a slot).

### Bundles (`draw.rs:1355-1374`)
`BundleSlots` is a `SmallVec<[u32; 10]>` (8 views plus two tag words inline, no heap allocation). `resolve_bundle_entries` resolves each entry of a pipeline's `BundlePlan` into a slot, writes it at its position, and packs each view's raw-buffer shift (bias >> 2, 2 bits each) into `shifts_out`. Fails the whole bundle if any entry fails.

### The promoted stage cache (`draw.rs:1376-1720`)
Purpose: a shader stage that reads "promoted" views (views the translated shader reads through Overproof root parameters, see [[larp-gpu - draw (promoted views and bundles)]]) has to resolve each one: find the descriptor, find/create the PC view, make memory readable. When nothing it depends on changed since last draw, the result is identical. The cache remembers the final root arguments and replays them.

- **Key (`PromotedStageEpoch`, `draw.rs:1423-1433`):** list id, refresh epoch, indirect epoch, global stage sequence (`stage::seq`), `stage::moved`, texture write count, objects emptied count, live serial, heap key. If any differs from the cache's stored epoch, `sync_epoch` bumps the generation (`draw.rs:1601-1606`), invalidating every entry in O(1).
- **Per-table snapshot (`PromotedTableSnapshot`, `draw.rs:1436-1443`):** root slot, persistent flag/index, table address, and for persistent tables their write count (`tablefill::writes`). `snapshot_table_slot` (`draw.rs:1508-1534`) builds it from the current root and slot table; `collect_promoted_table_slots` (`draw.rs:1536-1582`) collects up to `PROMOTED_STAGE_MAX_TABLES = 4` distinct tables referenced by the stage's promoted SRVs, table SRVs, bundle and CBVs (more than 4: not cacheable).
- **Entry (`PromotedStageEntry`, `draw.rs:1459-1470`):** generation, packed SRV shifts, stage pointer, raw PSO pointer, compute flag, table snapshots and up to `PROMOTED_STAGE_MAX_ARGS = 24` arguments (`PromotedStageArg { value, param, kind }`). `PendingStage::push` (`draw.rs:1407-1414`) records arguments while resolving, SRVs/tables before CBVs, and tracks `all_steady`.
- **Shape:** `PROMOTED_STAGE_SETS = 64` sets x `PROMOTED_STAGE_WAYS = 2` ways, set chosen by a Fibonacci hash of the stage pointer (`draw.rs:1502-1505`). Allocated lazily on first insert (`draw.rs:1683-1685`). Roughly 64 x 2 x ~0.5 KB, so about 65 KB per command-list `State` once used (estimate, unsure of exact padding).
- **lookup** (`draw.rs:1630-1654`): a hit needs same generation, stage, PSO, compute flag and all table snapshots still equal (persistent tables compared by write count). Sets the hit way as MRU.
- **finish** (`draw.rs:1664-1714`): inserts only if every argument was steady **and** texture writes / stage moves did not change during resolution **and** persistent tables were not written meanwhile. Victim: a matching entry, else a stale-generation way, else the non-MRU way (live entries are never moved, `draw.rs:1497`).
- **Generation wrap** (`draw.rs:1615-1627`): on wrap to 0 the generation becomes 1 and every way's generation is zeroed so no ancient entry can match.
- `begin_stage` (`draw.rs:1594-1598`) samples `stage::moved` immediately before lookup, since resolving an earlier stage can move a staged view.
- `invalidate` resets the epoch (used by `tables_done`, clear, reset).
- `promoted_stage_cache_enabled()` (`draw.rs:1717-1720`): read once from `LARP_PROMOTED_STAGE_CACHE` via `opt_flag` (on unless `off/0/false`). At `draw.rs:5607` it is also disabled while `shows::stale_any()` (outside this range).

### PromotedSource (`draw.rs:1722-1765`)
Where a promoted view's bytes can be read when making a padded or CPU snapshot:
- `Card` - the same host list writes those bytes on the GPU (`list.defers_gpu_write`): a GPU copy must be used; a missing covering copy is an upload failure (`draw.rs:1740`).
- `Flight` - a submitted but unfinished GPU write (`host::late() && host::flights_write`) may change the bytes: use the shadow copy if any.
- `Cpu` - nothing in flight writes them: read CPU memory directly, no shadow needed.

### PlaceSlab: scratch sub-allocator (`draw.rs:1798-1983`)
Table lists (arrays of descriptor slot numbers the translated shader indexes) are written into the host list's mapped upload scratch memory. Asking `HostList::scratch` for each small piece took a mutex lock and left 256-byte alignment gaps. `PlaceSlab` reserves a bigger slab once and carves 16-byte-aligned pieces from it without locks (`draw.rs:1810-1814`).
- Slab size grows geometrically per refill on the same list: 256 words (1 KiB), 512, 1024, then capped at `PLACE_SLAB_MAX_WORDS = 2048` (8 KiB) (`draw.rs:1800-1801,1882-1885`).
- `place_with` (`draw.rs:1945-1982`): (1) if the active slab on this list has room and its chunk has a descriptor view, take from it; (2) else, if the request is at most half a slab and refilling is allowed, allocate a new slab; if that fails (out of memory) fall back to the exact size; (3) larger requests, or `PlaceRequest::Converge` (moving a stage's tables into one chunk, where a new slab could leave too little room), allocate exactly. Direct allocations only note the latest chunk.
- `retire` drops the slab's tail but keeps the list/refills/latest-chunk; `clear` resets everything. The raw pointer is only valid while the host list's scratch is mapped; the list id guards against reuse across cuts/resets (`draw.rs:1847-1852`).

### choose_target_chunk (`draw.rs:1985-2035`)
When a stage's table lists landed in different scratch chunks, they must be copied into one chunk (the shader reads them through one view). Order of preference: everything already in one chunk; the active slab's chunk if it is already used and the remaining pieces fit; the most recently allocated chunk (scratch advances forward, so tables there need no copy); a chunk holding a `Source::Own` table; else the chunk holding the most words.

### UploadBlock and Drop (`draw.rs:2059-2083`)
`UploadBlock` is memory the list handed to the game for CPU-write/GPU-read at the same address (`list.rs` `allocate_upload`). A root view inside it is shown from the host list's upload memory with no copy of title memory; `copy` holds the upload buffer/offset/GPU address made on first bind. `UPLOAD_VIEWS` counts such views (diagnostics). `Drop for State` gives back all dynamic descriptor slots.

### State::tables_done (`draw.rs:2085-2149`)
Called after the list's submission has completed on the GPU (`list::tables_done`, from `queue.rs:294,849` and `list/thin.rs:4200`). It clears the memo and vertex/index recording keys, ends the `live` registration, releases every dynamic descriptor slot run, drops held resources and root UAV slots, empties every table list (they named the returned slots; tables stay *described* so they are rebuilt at the next bind), recycles persistent lists into `built_pool`, and clears every promoted cache (CBV, SRV, padded, fed, table SRV, placeholder, null shape, bundle), invalidates the promoted stage cache, and clears the place slab. If the list had already given its tables back and still holds dynamic slots, it logs a warning once (`draw.rs:2101-2104`). The comment at `draw.rs:2089-2090` notes a shortcut: a list the game executes twice without reset reads slots that may have been reused.

### Built: one translated table list (`draw.rs:2151-2274`)
The long doc comment (`draw.rs:2151-2210`) is the best explanation of the design:
- A list is built once, at the first draw that reads the table, from its description ([[larp-gpu - tablefill]]). A transient table is not written after its fill, so later binds reuse the list without reading the table again.
- A list stays valid while: same part of the game's list (no cut), same host list, same live serial, same view heap, and for persistent tables no write since (`tablefill::writes`). Otherwise rebuilt.
- Per entry, it records whether "making memory readable" work is owed, and how long the work lasts (`Lasts`): until the list's buffer/texture view bits are emptied, until a buffer object is opened for write, until a staged slot moves, or for the whole list.
- For transient tables re-filled every draw, a new list is built from the previous one at the same root slot (`State::stand`): entries whose 32-byte record is unchanged keep their word and owed work.
Fields: `made`, `part`, `list`, `live`, `heap`, `writes`, `counts`, `count`, `entries` (packed index/class/lasts/owed/own bits), `owed`, `lasts_mask`, `owing` (bit per slot), `at` (slot -> entry index + 1, u16), `words` (the list itself), `bytes` (slots naming fed-heap bytes), `shifted` (non-zero raw buffer shifts; empty for over 99.9% of tables), `chunk`/`offset` (where the words lie), `prior`/`layout`/`records` (previous fill's records), `before`/`before_bytes`/`found`.

`Counts` (`draw.rs:2279-2293`): moved/buffers/textures/objects counters; `dirty_mask` returns which `Lasts` classes were invalidated since.

`Reads` (`draw.rs:2298-2332`): what entries a stage reads (named, bits, picks, slot bits needing a real view instead of a byte address); `needs_byte_views` checks whether any fed-heap byte slot is both read and needs a view.

`SlotTable` (`draw.rs:2342-2365`): per root parameter, the table address, its description, a `used` flag (so emptying at list end skips untouched slots) and its boxed `Built`.

### BuiltPool and memory caps (`draw.rs:2367-2454`)
- `BUILT_KEEP_BYTES = 4 KiB`: a vector in a recycled `Built` keeps its capacity only if under 4 KiB, else it is freed (`reuse_built_vec`).
- `BUILT_POOL_MOST = 16` boxes and `BUILT_POOL_BUDGET_BYTES = 256 KiB` total per `State`.
- `recycle` resets and keeps a box if under both limits; `take` pops or makes a new default.
- `Built::retained_bytes` sums capacities of the ten vectors; `Built::reuse` empties them.

`draw.rs:2456-2463` is the doc comment and attributes of `enum Own`, which continues in [[larp-gpu - draw (descriptor walk bookkeeping, counters and heap picks)]].

## File by file
- `crates/larp-gpu/src/draw.rs` lines 1134-2463: bind scratch vectors; table record snapshots; record helpers; single-slot runs, placeholder and promoted-table slot records; null/take classification; bundle entry resolution; the promoted stage cache (types, hashing, lookup, insert, generation handling, env switch); promoted source selection; one inline unit test (`descriptor_tails_are_disjoint_and_heap_local`); the `PlaceSlab` scratch allocator and `choose_target_chunk`; `Scratch::clear`; upload blocks; `Drop for State`; `State::tables_done`; `Built`, `Counts`, `Reads`, `SlotTable`; the `BuiltPool` and its limits.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `Scratch`, `TableScratch` | `draw.rs:1134,1153` | Reused temporary vectors for binds |
| `TableSnapshot::capture` | `draw.rs:1174` | Copy the descriptor records a bind needs, sparse when possible |
| `table_record`, `bind_record` | `draw.rs:1242,1253` | Read a 32-byte descriptor record (live or captured) |
| `SingleSlots::run/take` | `draw.rs:1780,1789` | Cut dynamic descriptor slots from a held run |
| `PromotedTableSlot::reuse` | `draw.rs:1287` | Reuse a cached promoted slot, re-making it readable when needed |
| `PromotedNull`, `promoted_take` | `draw.rs:1316,1342` | Separate stable nulls from temporary misses |
| `resolve_bundle_entries` | `draw.rs:1358` | Fill a bundle's slots and pack shifts |
| `PendingStage` | `draw.rs:1378` | Arguments a stage resolved, to be cached if all steady |
| `PromotedStageCache::lookup/finish/invalidate` | `draw.rs:1630,1664,1609` | 64x2 cache replaying a stage's promoted root arguments |
| `collect_promoted_table_slots` | `draw.rs:1536` | The up-to-4 tables a cached stage depends on |
| `promoted_stage_cache_enabled` | `draw.rs:1717` | `LARP_PROMOTED_STAGE_CACHE` switch |
| `PromotedSource`, `promoted_mirror_source` | `draw.rs:1725,1760` | Read snapshot bytes from CPU, in-flight shadow, or GPU copy |
| `PlaceSlab::place_with` | `draw.rs:1945` | Lock-free scratch sub-allocation with geometric slabs |
| `choose_target_chunk` | `draw.rs:1996` | Pick the chunk to converge a stage's tables into |
| `UploadBlock` | `draw.rs:2064` | Game-visible upload memory bound as root views without copies |
| `State::tables_done` | `draw.rs:2091` | Give back descriptor slots and clear caches after the list ran |
| `Built` | `draw.rs:2212` | One translated table list and its per-entry bookkeeping |
| `Counts::dirty_mask` | `draw.rs:2288` | Which readiness classes expired |
| `Reads` | `draw.rs:2299` | What a stage reads of a table |
| `SlotTable` | `draw.rs:2343` | Per-root-parameter table and its list |
| `BuiltPool` | `draw.rs:2387` | Bounded recycling of `Built` boxes |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `LARP_PROMOTED_STAGE_CACHE` | on (off with `off`/`0`/`false`) | Enables the per-stage promoted argument replay cache | `draw.rs:1719` |
| `PROMOTED_STAGE_SETS` / `_WAYS` | 64 / 2 | Cache geometry per list | `draw.rs:1417-1418` |
| `PROMOTED_STAGE_MAX_TABLES` | 4 | Stages referencing more tables are never cached | `draw.rs:1419` |
| `PROMOTED_STAGE_MAX_ARGS` | 24 | Max cached arguments per stage | `draw.rs:1420` |
| `PLACE_SLAB_MIN_WORDS` / `_MAX_WORDS` | 256 / 2048 (1 KiB / 8 KiB) | Scratch slab size range | `draw.rs:1800-1801` |
| `BUILT_KEEP_BYTES` | 4 KiB | Max kept capacity per vector in a recycled list | `draw.rs:2368` |
| `BUILT_POOL_MOST` | 16 | Max pooled list boxes per `State` | `draw.rs:2370` |
| `BUILT_POOL_BUDGET_BYTES` | 256 KiB | Max pooled bytes per `State` | `draw.rs:2372` |

## Log messages
- `descriptor tables: a list ran again after they were given back` (warn, once per process): `tables_done` ran for a list that had already given its slots back yet held new dynamic slots. Indicates a command list reused without reset; descriptor slots may be stale.

## Performance
- The promoted stage cache turns a per-stage resolve (many hash lookups, staging calls, possible copies) into a handful of comparisons. But its key includes the **global** `stage::seq` and `stage::moved` counters and the global texture write count, so any change anywhere wipes it. In a streaming open world those counters may move very often, which limits hit rates (unsure; no hit-rate stats are printed for it).
- Memory: about 65 KB per `State` for the stage cache (estimate) once used, plus up to 256 KiB pooled `Built`s per `State`. With many game command lists this is a few to tens of MB of system RAM - irrelevant on 64 GB.
- `PlaceSlab` removes a mutex lock per table list and packs lists, reducing upload memory waste (fewer 256-byte gaps). Upload scratch is in the GPU-visible upload heap; less waste helps the near-full 8 GB card slightly (upload heaps are usually system memory, so the VRAM effect is small).
- `tables_done` is O(caches) per list per submission; fine.
- `TableSnapshot::capture` sparse mode avoids reading entire large tables when only a few entries are owed.

## Risks, bugs and oddities
1. **`choose_target_chunk` panics on an empty `starts`** - `starts[0]` at `draw.rs:2005` when `len == 0`. Callers presumably never pass empty (unsure). Confidence low.
2. **Re-executed lists read reused slots** - documented shortcut at `draw.rs:2089-2090`: a list run twice without reset reads descriptor slots that may have been handed to others. The warning at `draw.rs:2103` only fires when new dynamic slots were taken after the give-back, so a plain re-execution is silent (unsure whether the title ever does this). Possible flicker/garbage textures if it does. Confidence medium.
3. **Raw pointer in `PlaceSlab`** - correctness depends on the list id guard and explicit clears at `clear`/`tables_done`/`replay` (`draw.rs:1847-1852`). A missed clear would write into unmapped or reused memory. Confidence low (code looks careful).
4. **Stage cache cap of 4 tables / 24 args** - stages above this are silently never cached (`draw.rs:1549-1551`). Confidence high; impact unknown without stats.
5. **No hit/miss statistics for the stage cache** - you cannot tell from logs whether it helps. Confidence high.

## How it could be improved
1. **[stutter] [low-end]** Add hit/miss/insert-refused counters for the promoted stage cache (under `LARP_CARD_TIMES`), then narrow the epoch key: replace the global `stage_seq` component with range-checked staleness (`stage::met_since` on the views actually used) so unrelated streaming does not flush it. Fewer re-resolves per draw on the 6-core CPU. Impact medium, effort medium.
2. **[low-end]** Raise `PROMOTED_STAGE_MAX_TABLES` / `MAX_ARGS` if counters show many stages exceed them. Impact low-medium, effort small.
3. **[stability]** Make `choose_target_chunk` return early (or `debug_assert`) on empty input. Impact low, effort small.
4. **[stability] [visual]** When a list is executed again after `tables_done`, either rebuild its tables or log loudly once, so stale descriptor reads are visible. Impact low-medium, effort medium.
5. **[maintainability]** Document `Own`/`Lasts` bit packing in one place next to `Built::entries` (currently spread over two notes' ranges). Impact low, effort small.

## Related
- [[larp-gpu - draw (overview)]]
- [[larp-gpu - draw (state, statistics and shadow lookup)]]
- [[larp-gpu - draw (descriptor walk bookkeeping, counters and heap picks)]]
- [[larp-gpu - draw (bind)]]
- [[larp-gpu - draw (promoted views and bundles)]]
- [[larp-gpu - draw (descriptor table building)]]
- [[larp-gpu - draw (tests)]]
- [[larp-gpu - descriptor]], [[larp-gpu - tablefill]], [[larp-gpu - host]], [[larp-gpu - list]], [[larp-gpu - queue]]
