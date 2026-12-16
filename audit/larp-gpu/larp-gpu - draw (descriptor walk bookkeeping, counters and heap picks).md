---
crate: larp-gpu
files:
  - crates/larp-gpu/src/draw.rs lines 2464-3916 (of 14430)
lines: 1453
tags: [audit, audit/larp-gpu, topic/draw, topic/descriptors, topic/root-arguments, topic/statistics]
aliases: [Own, Lasts, Entry, Seen, Steady, Bits, table_constants, constant view, CBV in table, draw counters, drawn, dispatched, take_dropped, dropped draws, WorldDraws, world_drawn_for, presented, 500 draws world frame, Picks, WatchSlots, HEAP_PICKS, forget_heap, heap buffer pass, root_view, root CBV, view_bias, USER_VIEW_BIAS, refresh_root_srv, root_srv_at]
---
# Descriptor walk bookkeeping, draw counters and heap picks (draw.rs part 3)

**In one paragraph:** When the game ("the title") draws, the layer has to turn the console's descriptor tables (lists of "views": small records telling a shader where a texture or buffer is) into tables the PC GPU understands, and make sure the memory each view points at has been copied to the graphics card first. This slice of `draw.rs` holds the small building blocks for that work: the bit-packed flags stored with every table entry (who owns it, whether a copy is still owed, how long a "ready" answer stays true), per-list bitsets that remember which views were already made readable so repeat draws skip the work, the code that decides where a table's **constant buffer view** (CBV, a view onto a block of numbers a shader reads, like matrices) reads from, the global draw/dispatch counters, the "is the game drawing its world right now?" detector, the bookkeeping for shaders that pick buffers out of the heap by index ("heap picks"), and helpers for root views (buffer addresses bound directly, not through a table).

## At a glance
| | |
|---|---|
| Job | Bookkeeping types and helper functions the bind path ([[larp-gpu - draw (bind)]], [[larp-gpu - draw (descriptor table building)]]) calls per draw; global counters read by the frame report |
| Runs on | The list-recording worker threads (`larp-list-*`) for every draw and dispatch; counters are read on the present/queue thread once per frame |
| Hot path? | Yes. `Seen::ready`, `Bits::test`, `table_constants`, `root_view`, the counter increments and `Picks` updates run for every draw or every descriptor |
| Depends on | [[larp-gpu - shadow]] (host copies of title memory), [[larp-gpu - descriptor]] (heaps, staged slots), [[larp-gpu - heapfeed]], [[larp-gpu - pieces]], [[larp-gpu - regions]], [[larp-gpu - host (core state, copy queue and object lifetimes)]] (`HostList`, scratch memory, `defer_fill`), [[larp-gpu - bufobj]], [[larp-gpu - rootsize]] |
| Used by | [[larp-gpu - draw (bind)]], [[larp-gpu - draw (descriptor table building)]], [[larp-gpu - draw (promoted views and bundles)]], `queue.rs` (present: `presented`, `take_frame`), `host.rs` (report lines), `list/thin.rs`, `overlay/advisor.rs`, `larp-hle/src/settings.rs` (`world_drawn_for`), `descriptor.rs` (`forget_heap`) |

## How it works

### 1. What each table entry word carries (`Own`, `Lasts`, `Entry`)
A table that has been converted ("a list" in the code's words, [[larp-gpu - draw (descriptor table building)]]) stores one `u32` per entry. The top bits are flags:
- Bits 29-31: `Own` (`draw.rs:2464-2472`, decoded at `draw.rs:2508-2518`): `None` (a staged slot found again at every walk), `View` (a single slot the list made itself), `Refused` (a single slot holding the null view because staging refused), `Place` (the place of constants or bytes), `Deferred` (a temporary null for an entry nobody reads yet whose upload failed).
- Bit 28: `OWED` (`draw.rs:2477`): making this entry's memory readable is still owed at its next read.
- Bits 26-27: `Lasts` (`draw.rs:2479-2506`): how long the "made readable" work stays valid: `Buffers` (until the list's refresh counter moves), `Opening` (until a write lock on a buffer object opens), `List` (as long as the list exists), `Textures` (until a texture of the list is written).
- `Entry` (`draw.rs:2523-2546`) is the unpacked form. `Entry::keep_deferred` keeps a deferred null for an unread entry so a retry does not spend the last free slot on a view nobody reads (`draw.rs:2531-2540`); `Entry::unavailable` makes such a deferred null, marked owed, only when the entry is not read (`draw.rs:2542-2545`).
- `At` (`draw.rs:2551-2554`) says where a table's list lives (in a root slot, or in the persistent map by key); `Placed` and `Source` (`draw.rs:2560-2573`) say where a stage's bind reads a list's words (the table's own, or the stage's copy in scratch) and where they sit in GPU memory (chunk and offset).

### 2. Remembering what is already readable (`Seen`, `Steady`, `Bits`)
"Staged slots" are the host descriptor slots the descriptor module made for title views. `Seen` (`draw.rs:2591-2619`) has one bit per staged slot in several bitsets:
- `named`: the state's tables named this slot since the state went live.
- `read`, `write`, `texture`: buffer views ready for reads, for writes (unordered access, "UAV": a view a shader may write), and texture views ready for reads.
- `owned_read` / `owned_write`: views of copies whose GPU buffer belongs to the layer and is held by the list: ready for the life of the list.
- `object_read`: views of a buffer object's copy, ready until a write lock opens.

Validity is tracked by comparing counters, never by walking all bits:
- `Seen::begin` (`draw.rs:2671-2683`) clears everything when the state gets a new live serial, and the "made readable" bits when the host list changes.
- `refreshes_now` (`draw.rs:2740-2748`) clears `read`/`write` when the list's refresh epoch (`HostList::refresh_key`) moves (the title copied memory).
- `textures_now` (`draw.rs:2750-2757`) clears `texture` when the list's texture-write counter moves.
- `objects_now` (`draw.rs:2761-2768`) clears `object_read` when `crate::bufobj::opened()` moves; it is called only before a bind's first entry.
- `ready` (`draw.rs:2688-2711`) answers "is slot n ready for this use, and how long does that stand?"; `made_ready` (`draw.rs:2714-2738`) records a success. A `Steady::Any` (a view of nothing) sets read, write and texture together (`draw.rs:2723-2731`).
- `Steady` (`draw.rs:2631-2648`) is the answer `readable` gives; `Steady::lasts` maps it to `Lasts`.
- `Bits` (`draw.rs:2794-2820`) is a growable bitset that remembers which 64-bit words it touched, so `clear` only zeroes those words (cheap even for large slot numbers).
- The `*_emptied` counters (`draw.rs:2616-2618`) are generation numbers used by `Counts` (another range) to know which entries may be carried forward.

`Sight` and `count_view` (`draw.rs:2777-2790`) only count, in diagnostics builds, how a staged entry's slot was found (table, carried, fallback, made, first, repeat).

### 3. Small constants for table lists
- `SINGLES_AT_ONCE = 16` (`draw.rs:2823`): how many single dynamic descriptor slots a list grabs at once.
- `LIST_MOST = 1 << 14` (`draw.rs:2827`): the most entries one table list has; an entry selected past it (an index from a root constant) is not written.
- `entries_in` (`draw.rs:2836-2838`) computes once per table how many 32-byte entries lie inside the heap, so per-entry checks need no division.

### 4. Where a table's constant view reads its bytes (`table_constants`)
A CBV inside a descriptor table must, on PC Direct3D 12, start on a 256-byte boundary; the console only needs 16. `table_constants` (`draw.rs:2922-3058`) picks the cheapest valid source, in this order:
1. **Fed heap in GPU memory** (`crate::heapfeed`): if the memory is part of the heap fed into card memory and the host heap has a "heap view" covering it, the shader reads it in place by offset (`Constants::InHeap`, `draw.rs:2937-2947`). Otherwise if 256-aligned with room, bind the card buffer directly (`draw.rs:2951-2956`).
2. **Memory the GPU writes** ("flights", late in the run, `crate::host::late()`), or **memory the GPU owns** (`regions::owned`, `pieces::holds`): the `on_card` closure (`draw.rs:2968-3031`) refreshes the copy and binds it in place if 256-aligned with room; if inside a "piece" (a placed buffer whose system copy is final) and not aligned, reads the bytes on the CPU into scratch (`piece_constants`, `draw.rs:2863-2879`); otherwise asks the list to copy the bytes on the GPU into its constants buffer (`list.card_constants_at`, `draw.rs:3030`). The first 32 distinct 64 KiB regions that need a GPU copy are logged at debug level (`draw.rs:2998-3029`).
3. **Anything else**: reserve list scratch (upload) memory and fill it from title memory when the list is submitted (`list.defer_fill`, `draw.rs:3051-3057`). If the memory touches GPU-owned regions this is reported as refused (`draw.rs:3048-3050`).

`hold_fed_once` (`draw.rs:2899-2920`) notes the fed copy's use once per (list, copy) in release builds; diagnostics builds note it every time. `inc_constants_in_place` / `inc_card_constants` (`draw.rs:2850-2861`) count outcomes into `crate::host::CONSTANTS_IN_PLACE` / `CARD_CONSTANTS[idx]` only in diagnostics builds or when DEBUG tracing is on. Index meanings: 0/3 bound in place (flights / owned), 1/4 copied because unaligned, 2/5 no room, 6 root CBV copied on card, 7 GPU address unaligned though title address aligned, 8 inside a piece, 9 piece read on CPU, 10 piece not readable, 11 no scratch.

### 5. Draw and dispatch counters
- `DrawCounterShard` (`draw.rs:3070-3094`): 16 cache-line-aligned (128-byte) shards of `drawn` / `dispatched` counters so the worker threads never fight over one cache line. Each thread picks a shard round-robin on first use (`my_counter_shard`, `draw.rs:3099-3113`). Diagnostics builds also keep failure counts per path (direct/indirect) and step (pipeline, bind, geometry, setup) (`PrepPath`, `PrepFailure`, `draw.rs:3203-3224`).
- `drawn()` and `dispatched()` sum the shards (`draw.rs:3126-3128`, `draw.rs:3813-3815`); the host report, the queue and `list/thin.rs` read them.
- `DROPPED` (`draw.rs:3799`) counts draws/dispatches not run; `take_dropped` (`draw.rs:3228-3245`) swaps it to zero once per report and, in diagnostics builds, logs the failure breakdown; `dropped_now` reads it without resetting. `dropped(pipeline)` (diagnostics, `draw.rs:3803-3810`) also tells `pipeline::note_drop` and appends " DROPPED" to the last traced draw line.

### 6. "Is the world being drawn?" (`WorldDraws`)
`WorldDraws::presented` (`draw.rs:3148-3160`) runs once per present (from `queue.rs:1170`). If at least **500 host draws** happened since the previous present, the frame counts as a "world" frame; the moment world drawing starts is stored as milliseconds since a process epoch (+1 so 0 means "no world"). `world_drawn_for()` (`draw.rs:3176-3178`) returns how long the world has been drawn continuously. Users: the HDR/settings logic in `larp-hle/src/settings.rs:1537` waits for 2 seconds of world, and `overlay/advisor.rs:952`.

### 7. Per-frame draw trace (diagnostics only)
`FRAME`, `FRAME_LEN`, `FRAME_LIMIT = 256` and `take_frame` (`draw.rs:3182-3196`) keep up to 256 traced draw lines per frame, logged by the queue when a frame comes out black (`queue.rs:1237`).

### 8. Report statics
- `HEAP_VIEWS_ELSEWHERE` (diagnostics, `draw.rs:3260`), `INPUT_SETS` and `input_report` (diagnostics, `draw.rs:3264-3276`; called from `copystat.rs:1426`): how many draws re-recorded vertex/index buffers vs found them already recorded.
- `HEAP_BUFFER_PASSES`, `HEAP_BUFFER_MICROS` (`draw.rs:3279-3280`), `HEAP_PASS_VIEWS` (`draw.rs:3282`), `HEAP_PASS_WHY` (`draw.rs:3288`): always-on counters for the heap-picks pass (below), printed by `host.rs:16092-16164`.
- `HEAP_SWEEP_FOUND` and `SWEEP_PASSES = 16` (diagnostics, `draw.rs:3295-3299`): what a slow background sweep found that the change events missed (should stay 0).

### 9. Heap picks: buffers that shaders choose by index (`Picked`, `WatchSlots`, `Picks`, `Span`)
Some shaders index straight into the whole view heap ("bindless"). For those, `State::heap_buffers` ([[larp-gpu - draw (bind)]]) must keep the host copies of every buffer view in the heap up to date. Doing that from scratch every pass was expensive (a comment cites some 80,000 slots for 6,400 copies, `draw.rs:3455-3459`), so this range keeps the answer per slot and only re-examines slots named by events:
- `Picked` (`draw.rs:3303-3324`): per slot, the host copy and byte range its view reads, the title memory range ("watch") whose copies decide that, and the view-table entry it names. `same` compares by pointer identity.
- `WatchSlots` (`draw.rs:3329-3432`): the set of slots sharing one watched range, stored three ways by size: up to 7 inline, a sorted `Vec` up to 64, then a `BTreeSet`. It drops back to inline only when one slot remains (hysteresis to avoid allocating trees repeatedly, `draw.rs:3410-3415`).
- `Picks` (`draw.rs:3437-3487`): per host heap: slot map, `by_entry` (entry to slot), `by_watch`, a spatial index `by_bucket` of watches up to 4 MiB in 1 MiB buckets (`WATCH_BUCKET_SHIFT = 20`, `WATCH_LARGE = 4 MiB`, `draw.rs:3526-3527`), `large_watches` for bigger ranges, and `spans` (per host copy, the union of ranges views read, with reference-counted begin/end points, `Span`, `draw.rs:3492-3498`).
- `index_watch` / `unindex_watch` (`draw.rs:3530-3561`) maintain the bucket index. `slots_meeting` (`draw.rs:3564-3619`) finds every slot whose watch overlaps a sorted list of changed ranges, with a fast path for a single change inside one bucket and careful de-duplication across buckets.
- `take` / `put` (`draw.rs:3621-3708`) remove/add a slot and keep spans, min/max endpoints and the index right. `update` (`draw.rs:3726-3736`) skips all work when nothing changed. `refresh` (`draw.rs:3712-3722`) only updates when the descriptor's mirror is resolved (a held descriptor still reads its old span).
- `published_spans` (`draw.rs:3741-3748`) returns a cached `Arc` slice of (copy, min, max), rebuilt only when a span appears, disappears or changes its outer ends.
- `unheard` (diagnostics, `draw.rs:3754-3765`) classifies what the sweep found that events missed.
- `HEAP_PICKS` (`draw.rs:3505-3506`): one global `Mutex<HashMap<heap address, Picks>>`. `forget_heap` / `forget_heap_at` (`draw.rs:3510-3524`) remove a heap's entry when the heap is destroyed (called from `descriptor.rs:360`) and drop it outside the lock, fixing a bug where a recycled heap address reused stale data.
- `joined` (`draw.rs:3769-3790`) sorts and merges overlapping ranges in place; `meets` (`draw.rs:3793-3798`) binary-searches whether any merged range overlaps one range.

### 10. Root views
- `root_view` (`draw.rs:3824-3856`): the GPU address for a **root CBV**. Null-page addresses get the shared zero buffer. Otherwise it finds the host copy (via the per-state `Memo`, [[larp-gpu - draw (state, statistics and shadow lookup)]]), takes **up to 64 KiB** from the address (cut at the copy's end), and: if the host address is 256-aligned, refreshes and binds it in place; if the memory is GPU-owned, copies it on the card (`list.card_constants`); else reserves scratch memory and fills it from title memory at submission (`FillRoot`).
- `view_bias` (`draw.rs:3864-3877`): the `USER_VIEW_BIAS` user-data value, i.e. how many bytes past a 16-byte boundary a root SRV/UAV starts in its host copy (or in a list upload block), so the translated shader can add it back.
- `refresh_root_srv` (`draw.rs:3884-3899`): refreshes a root **SRV** (shader resource view: a read-only view) either exactly `size` bytes when the engine's setter size is known ([[larp-gpu - rootsize]]; `refresh_exact`, copied whole at submission without asking the guards) or `len` bytes the old way.
- `root_srv_at` (`draw.rs:3904-3912`): binds an SRV address (or the zero buffer for a missing one) through `Sent::set` (de-duplicated, see [[larp-gpu - draw (root arguments, state setters and replay)]]).
- `RootSlot` type (`draw.rs:3253`): a root UAV's dynamic slot and its copy.
- The `Arg` enum starts at `draw.rs:3915-3916` (its body is in the next note).

## File by file
- `crates/larp-gpu/src/draw.rs` lines 2464-3916: the entry-word flags and their decoders, the `Seen` readiness bitsets and `Bits`, two list constants, `entries_in`, the table-CBV source chooser `table_constants` with `piece_constants` and `hold_fed_once`, diagnostics `program_of`, sharded draw/dispatch counters, `WorldDraws`, the diagnostics frame trace and preparation-failure counters, `take_dropped`/`dropped_now`, report statics for the heap pass, the heap-picks data structures (`Picked`, `WatchSlots`, `Picks`, `Span`, `HEAP_PICKS`, `forget_heap`, `joined`, `meets`), and the root view helpers. No tests live in this range (tests are in [[larp-gpu - draw (tests)]]; `Picks` is tested by the `picks_tests` module there).

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `Own`, `OWN_SHIFT`, `OWED`, `LASTS_SHIFT` | `draw.rs:2464-2479` | Flag bits packed into each table-list entry word |
| `Lasts` | `draw.rs:2490-2506` | How long an entry's readiness stays valid |
| `Entry` | `draw.rs:2523-2546` | Unpacked entry; deferred-null helpers |
| `At`, `Placed`, `Source` | `draw.rs:2551-2573` | Where a table's list lives and where a stage reads it |
| `Seen` | `draw.rs:2591-2769` | Per-state bitsets of already-readable staged slots, invalidated by counters |
| `Steady` | `draw.rs:2631-2648` | How long a "made readable" answer stands |
| `Bits` | `draw.rs:2794-2820` | Sparse-clear growable bitset |
| `entries_in` | `draw.rs:2836` | Entries of a table that lie inside its heap |
| `piece_constants` | `draw.rs:2863` | CPU-read an unaligned CBV from a piece's system copy into scratch |
| `Constants` | `draw.rs:2883-2890` | Where a table CBV reads: in heap view, or a host buffer + offset |
| `hold_fed_once` | `draw.rs:2899` | Note a fed-heap copy's use once per list (release builds) |
| `table_constants` | `draw.rs:2922-3058` | Chooses the source for a table CBV |
| `DrawCounterShard`, `my_counter_shard`, `drawn`, `dispatched` | `draw.rs:3070-3128`, `3813` | Contention-free draw/dispatch counts |
| `WorldDraws`, `presented`, `world_drawn_for` | `draw.rs:3133-3178` | World-frame detector (500 draws per frame) |
| `take_frame` | `draw.rs:3191` | Diagnostics per-frame draw trace |
| `take_dropped`, `dropped_now`, `dropped` | `draw.rs:3228-3250`, `3803` | Dropped draw counting |
| `Picked`, `WatchSlots`, `Picks`, `Span` | `draw.rs:3303-3766` | Incremental index of heap buffer views for bindless shaders |
| `HEAP_PICKS`, `forget_heap` | `draw.rs:3505-3524` | Global per-heap `Picks` map and its cleanup |
| `joined`, `meets` | `draw.rs:3769-3798` | Merge ranges; overlap test |
| `root_view` | `draw.rs:3824` | GPU address for a root CBV (in place, card copy or scratch fill) |
| `view_bias` | `draw.rs:3864` | Sub-16-byte offset of a root view for the shader |
| `refresh_root_srv`, `root_srv_at` | `draw.rs:3884-3912` | Refresh and bind a root SRV |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| (no environment variables or settings are read in this range) | | | |
| `SINGLES_AT_ONCE` | 16 | Single dynamic slots a list takes at a time | `draw.rs:2823` |
| `LIST_MOST` | 16384 | Max entries per table list | `draw.rs:2827` |
| `DRAW_COUNTER_SHARDS` | 16 | Counter shards (threads beyond 16 share) | `draw.rs:3070` |
| World-frame threshold | 500 draws per present | What counts as a world frame | `draw.rs:3150` |
| `FRAME_LIMIT` | 256 (diagnostics) | Traced draws kept per frame | `draw.rs:3187` |
| `SWEEP_PASSES` | 16 (diagnostics) | Passes for the sweep to visit every heap view | `draw.rs:3299` |
| `WATCH_BUCKET_SHIFT`, `WATCH_LARGE` | 1 MiB buckets, 4 MiB | Spatial index granularity for heap picks | `draw.rs:3526-3527` |
| Root CBV length | 64 KiB | Bytes refreshed/filled for a root CBV | `draw.rs:3833` |
| Named constant regions | 32 | How many 64 KiB regions get a debug log line | `draw.rs:3012-3016` |
| `diagnostics` cargo feature | off in release | Enables many counters, the frame trace and checks here | throughout |

## Log messages
- `constant view: copied on the card (<reason>): title 0x..., N bytes, 0x... bytes into the copy of 0x...+0x...` (debug level, `draw.rs:3023`): a table CBV could not be bound in place and is copied on the GPU each use; reasons are "not on 256 bytes of the host buffer", "no room for the view in the host buffer", "not on 256 bytes of the host buffer's own bytes". Logged for the first 32 distinct 64 KiB regions only.
- `draw preparation: observed failures this interval` (debug, diagnostics builds, `draw.rs:3240`): counts of direct/indirect draws that failed at pipeline, bind, geometry or setup.
- `vertex and index buffers per frame: draws that recorded them on their host list N, draws that found them as recorded N` (debug, diagnostics, `draw.rs:3271`).
- Debug-level messages may only reach launcher.log when debug logging is enabled **(unsure how the logger filters)**.

## Performance
- **Counters**: sharded and `Relaxed`, essentially free. Threads beyond 16 share shards (harmless). The 5600G runs far fewer recording threads than 16.
- **`Seen` / `Bits`**: O(1) per check; clearing only touches words set since, so the per-draw cost stays low even with big heaps. Counter-based invalidation means one title copy (`refresh_key` moving) clears all buffer readiness for the list, and the next draws redo the readiness work for every view.
- **`table_constants`**: the cheap cases (in heap view, in place) do no copying. The expensive cases are (a) a GPU copy into the constants buffer (`card_constants_at`), which per the comment involves a copy between two transitions behind a wait for every earlier store (`draw.rs:2964-2966`) and so can serialize GPU work, and (b) a CPU fill of scratch at submission. On a GPU-limited RTX 2070 the GPU-side copies and their barriers are the ones that cost frame time.
- **`root_view`**: when the root CBV is not 256-aligned and not GPU-owned, it reserves and CPU-copies **up to 64 KiB per draw** (`draw.rs:3833`, `3851-3854`) even if the engine said the buffer is smaller (`size` is only used for the `Ask`, not for `len`). That is upload-heap bandwidth and CPU memcpy on the submit path.
- **`HEAP_PICKS`**: one process-wide `Mutex` around every heap's `Picks` (lock use is in `heap_buffers`, other note). If several recording threads run bindless passes at once they serialize here **(unsure how often in practice)**. `forget_heap` drops large maps outside the lock, which is good.
- **`Picks`**: uses `BTreeMap`s and hash maps per slot change, allocation-heavy only on churn; `published_spans` caching avoids rebuilding per pass.
- **`WorldDraws`**: one atomic swap per present.

## Risks, bugs and oddities
- `root_view` ignores the known `size` when choosing how much to fill, copying 64 KiB (or to the end of the copy) every time a root CBV is unaligned (`draw.rs:3833`). Wasteful, not incorrect. Confidence high.
- `hold_fed_once` behaves differently in diagnostics and release builds (release refreshes once per (list, copy), keyed without address or length, `draw.rs:2914-2918`). The comment says the fed refresh moves no bytes, so this is likely fine, but a diagnostics build may not reproduce a release bug. Confidence medium.
- The world detector uses a fixed 500 draws per present (`draw.rs:3150`). A busy loading screen or menu could count as "world", a very simple outdoor view at low settings might not; it feeds HDR/settings decisions. Confidence medium.
- `Seen::empty_list_bits` bumps all three `*_emptied` generations together (`draw.rs:2665-2667`), so a list change invalidates carried entries of all kinds; correct but conservative. Confidence low (intended).
- `WatchSlots::remove` on `Shared` never reports "empty" (`draw.rs:3397-3406`); this is correct only because a `Shared` set always has 2 or more entries (it demotes at 1). Fine today, fragile if the thresholds change. Confidence low.
- `table_constants`' debug naming keeps a global `Mutex<Vec>` of up to 32 keys and stops logging forever once full (`draw.rs:3001-3020`), so later regions with the same problem are never named. Diagnostic gap only. Confidence high.
- `HEAP_PICKS` is a single global map; a bug in `forget_heap` call sites would again reuse stale picks on a recycled heap address (the comment at `draw.rs:3500-3504` records this happened before). Confidence low.

## How it could be improved
1. **[low-end] [stutter]** In `root_view`, cap `len` at `size` (rounded up to 256) when the engine's setter gave a size, instead of always 64 KiB. Cuts CPU memcpy and upload memory per unaligned root CBV. Impact medium, effort small.
2. **[low-end]** Track how often `table_constants` falls to the GPU copy path (`card_constants_at`) in release builds (cheap counter is already there behind DEBUG) and, for hot regions, keep a per-list cache of already-copied (address, size) so the same CBV used by many draws in one list is copied on the GPU once. Each copy adds a barrier pair on a GPU-limited card. Impact medium, effort medium.
3. **[low-end]** Make the 500-draw world threshold relative (for example, a fraction of the running average draws per frame) or configurable, so HDR/settings timing behaves the same at low settings where fewer draws happen. Impact low, effort small.
4. **[stutter]** Shard `HEAP_PICKS` per heap (store the `Picks` next to the `HostHeap` or use one mutex per heap) so two recording threads doing bindless passes on different heaps never wait on each other. Impact low to medium on a 6-core CPU, effort medium.
5. **[maintainability]** Replace the hand-packed `Own`/`OWED`/`Lasts` bit fields with a small `bitfield`-style wrapper type with named accessors and a unit test of round-tripping (one exists in tests for compact entries; extending it is cheap). Impact low, effort small.
6. **[maintainability]** Make `hold_fed_once` do the same thing in both build types (or document why diagnostics must refresh every time), so diagnostics builds reproduce release behaviour. Impact low, effort small.

## Related
- [[larp-gpu - draw (overview)]]
- [[larp-gpu - draw (state, statistics and shadow lookup)]]
- [[larp-gpu - draw (promoted stage cache and placement slabs)]]
- [[larp-gpu - draw (root arguments, state setters and replay)]]
- [[larp-gpu - draw (bind)]]
- [[larp-gpu - draw (descriptor table building)]]
- [[larp-gpu - draw (promoted views and bundles)]]
- [[larp-gpu - draw (tests)]]
- [[larp-gpu - shadow]]
- [[larp-gpu - descriptor]]
- [[larp-gpu - rootsize]]
- [[larp-gpu - host (core state, copy queue and object lifetimes)]]
