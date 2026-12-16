---
crate: larp-gpu
files:
  - crates/larp-gpu/src/draw.rs lines 1-1133 (of 14430)
lines: 1133
tags: [audit, audit/larp-gpu, topic/draw, topic/descriptors, topic/diagnostics]
aliases: [draw state, per-list draw state, State struct, Memo, shadow memo, host copy lookup, quad sample mask, quad mask stats, promoted SRV stats, LARP_CARD_TIMES promoted lines, BAKE_PIXEL_SHADERS, decoration bake, array_view, Texture2DArray adaptation, resolved_check, bind path check]
---
# Draw state, statistics and the shadow lookup memo (draw.rs part 1)

**In one paragraph:** `draw.rs` is the file that turns each draw or dispatch the game records on its (console-style) command list into real Direct3D 12 calls on the PC. This first slice holds the *foundation* the rest of the file builds on: the big `State` struct that every game command list carries (what pipeline, descriptor heaps, root arguments, vertex/index buffers, render targets the game has set, and what the real PC list was last given), a small per-list cache called `Memo` that remembers which "host copy" (the PC-side GPU buffer that mirrors a piece of game memory, see [[larp-gpu - shadow]]) answers a given address so a draw does not repeat an expensive global lookup, some helpers for converting views, and a lot of diagnostic counters (quad sample mask, "promoted" descriptor views) that only print with diagnostics features or `LARP_CARD_TIMES`.

## At a glance
| | |
|---|---|
| Job | Define the per-command-list draw `State`, root argument / vertex / index records, the per-list host-copy lookup cache (`Memo`), and stats/report helpers |
| Runs on | The game's recording threads (each command list records on whatever thread the game uses); `Memo::find_ref` runs per buffer a draw reads, many times per draw |
| Hot path? | Yes. `Memo::find_ref` (`draw.rs:917`) is called for vertex buffers, index buffers, root views, constants and indirect arguments of every draw. `State` is touched by every set/draw call. The stats functions are cold unless `LARP_CARD_TIMES` / diagnostics are on |
| Depends on | [[larp-gpu - shadow]] (`try_find_with_span`, `find`), [[larp-gpu - heapfeed]] (`copy_holding`), [[larp-gpu - descriptor]] (`stage::seq`, `View`), [[larp-gpu - cardzones]] (`draws_by_pipeline` = `LARP_CARD_TIMES`), [[larp-gpu - frame]] |
| Used by | Every other draw.rs note: [[larp-gpu - draw (bind)]], [[larp-gpu - draw (root arguments, state setters and replay)]], [[larp-gpu - draw (draw calls, indirect and fixed-function state)]], [[larp-gpu - draw (promoted views and bundles)]]; `pipeline/make.rs` (bake shaders), `pipeline.rs` (quad stats), `copystat.rs:1420` (`window_report`) |

## How it works

### Module header and imports (`draw.rs:1-35`)
The doc comment (`draw.rs:1-9`) states the design: a title (game) list keeps the state the title sets; each draw then "brings the host list up to date" (host = the real PC D3D12 list): pipeline, root signature, user data the translated shaders read, host copies of buffers and descriptors, and texture states. Fixed-function state (viewports, scissors, blend factor, stencil reference, topology, targets) is set on the host list when the title sets it (actually deferred, see `pending_replay` below). `mod water;` (`draw.rs:31`) pulls in `draw/water.rs` (documented in [[larp-gpu - draw (draw calls, indirect and fixed-function state)]] or its own note).

`Lookup<T> = Result<Option<T>, UploadUnavailable>` (`draw.rs:35`): a three-way answer. `Ok(Some)` found; `Ok(None)` missing but with a defined fallback (for example a null view); `Err(UploadUnavailable)` means an upload was refused (out of upload memory), and the bind must be **dropped** so the next draw retries (comment `draw.rs:33-34`).

### Root, VertexView, IndexView (`draw.rs:37-64`)
- `Root` (`draw.rs:39-48`): one root argument as the game set it. A *root argument* is a small value a shader gets directly from the command list rather than through a descriptor table. Variants: `None`, `Table(u64)` (address of the first descriptor of a descriptor table in a heap), `Constants(Vec<u32>)` (inline 32-bit constants), `View(address, size)` (a root buffer view's GPU address and the size captured by [[larp-gpu - rootsize]]; 0 = unknown).
- `VertexView` / `IndexView` (`draw.rs:50-64`): `#[repr(C)]` copies of D3D12 vertex/index buffer views (address, size, stride or format) so they can be compared cheaply.

### Depth view constants and thread-locals (`draw.rs:66-95`)
`DEPTH_WRITE = 0x10`, `DEPTH_READ = 0x20` (`draw.rs:69-70`): the D3D12 legacy resource states for a depth texture that is written vs only tested; computed by `depth_state` later in the file.

Thread-locals (`draw.rs:72-95`):
- `STORES` (`draw.rs:75`): while a stage's descriptor tables are walked, whether that shader can store to buffers. This matters a lot: the comment at `draw.rs:104-109` explains that any buffer exposed through an unordered access view (UAV, a view a shader may write) is snapshotted before submission, compared and written back after, *only* if the shader can store. Without this filter the game cost **3.97 GB of snapshot traffic per frame across 31 submissions, 0.49 s of snapshots and 0.28 s of comparing**. So the `STORES` flag is a big CPU/bandwidth saver.
- `CELLS_READ` (diagnostics only, `draw.rs:80`): pixel grid last read back after a draw, for draw-by-draw pixel capture.
- `CAST_USE_DIRTY` / `CAST_USE` (`draw.rs:85-94`): during bind, textures moved to unordered access and textures read through a view in another format (see [[larp-gpu - formatviews]]).

### BAKE_PIXEL_SHADERS (`draw.rs:97-102`)
Four 16-hex-digit hashes of the title's `PS_BakeDecorations_*` pixel shaders, which draw characters' skin decorations into a 256x256 corner of 2048x2048 targets while loading. Other code uses this list: `pipeline/make.rs:404` puts pipelines with these shaders into a "drawn" tier, and `pipeline/make.rs:746` marks them as `lasting` (their output must not be lost if a draw is dropped, because the bake runs once at load). This is title-specific hard-coding.

### Quad sample mask types and diagnostics (`draw.rs:111-259`)
Background: the console lets a game set a "quad sample mask" that enables only some of the 4 pixels of each 2x2 pixel quad. PC D3D12 has no equivalent, so Overproof makes "variant" pipelines whose pixel shader kills the disabled pixels (see [[larp-gpu - pipeline (title pipelines and shader translations)]]).
- `Quad` (`draw.rs:113-121`): `Whole` (pipeline's own mask on all pixels) or `Pixels(bits, partial)` where bit `(x&1)|(y&1)<<1` says which quad pixel is enabled, and `partial` means a pixel has some but not all samples (drawn as if all were - an approximation).
- `QuadN` + `QUAD` counters (`draw.rs:126-171`, diagnostics feature only): counts masks set, variants used, skipped draws, translations made.
- `quad_variant_translated` / `quad_variant_made` (`draw.rs:176-194`): called from `pipeline.rs:572` and `pipeline/make.rs:525` when a variant is translated/made.
- `quad_value_seen` (`draw.rs:199-231`): logs each distinct mask value the first time (max 1,024), using a 16-entry thread-local "recently seen" filter hashed by a Fibonacci multiply so repeats skip the global mutex.
- `quad_report` (`draw.rs:235-259`): per-frame debug line about quad masks.

### opt_flag (`draw.rs:261-266`)
`opt_flag(name)` reads an environment variable and treats it as **on unless** it is `off`, `0` or `false` (case-insensitive, trimmed). Missing = on. It "mirrors Whiskey's `optimization`" (Whiskey is the upstream project's settings). An identical copy lives in `host.rs:18548`. In this range it is only defined; it is used for `LARP_PROMOTED_STAGE_CACHE` (`draw.rs:1719`, next note) and `LARP_BUNDLE_RUNS`, `LARP_BUNDLE_SUBRANGES`, `LARP_ARRAY_VIEWS` further down.

### Promoted-view statistics (`draw.rs:268-426`)
"Promoted" views are descriptor-table views that the translated shaders read through Overproof's own root parameters / dynamic slots instead of through the game's table (see [[larp-gpu - draw (promoted views and bundles)]]). Three arrays of atomic counters:
- `PROMOTED_SRV_STATS[12]` (root SRVs: fed direct, padded on CPU/GPU, cache hits, uploads, shadows, constants, zeros).
- `PROMOTED_TABLE_SRV_STATS[10]` (table SRVs in register space 2).
- `PROMOTED_MORE_STATS[16]` with named indices `BUNDLE_HIT` ... `SRV_TYPED_RAW` (`draw.rs:274-291`): bundles bound from cache / made / views copied, table UAVs bound / null and why (no root, outside table, no record, stage failed, no view), sampler tables bound / moved, live shape mismatches.

Incrementers `inc_promoted_more`, `inc_promoted_srv`, `inc_promoted_table_srv` (`draw.rs:368-391`) only count when `crate::cardzones::draws_by_pipeline()` is true, which is just `LARP_CARD_TIMES` being set (`cardzones.rs:119,130`). With it off they cost one cached bool check.

`promoted_srv_report` (`draw.rs:393-426`) would print three `info` lines, but it is marked `#[allow(dead_code)]` and **nothing calls it** (grep of the crates finds only its definition). So the counters accumulate under `LARP_CARD_TIMES` and are never printed. See Risks.

`BUNDLE_SLOTS_AT_ONCE = 64` (`draw.rs:377`): how many consecutive dynamic descriptor slots are taken from the heap at once for bundles (a bundle longer than that gets its own run).

### contiguous_bundle and array_view (`draw.rs:293-334`)
- `contiguous_bundle(slots)` (`draw.rs:293-297`): returns the first slot if the slots are consecutive (overflow-safe), else `None`. Lets a bundle reuse already-consecutive slots instead of copying.
- `array_view(view, expected)` (`draw.rs:302-323`): D3D12 refuses to bind a plain `Texture2D` descriptor to a shader that declares `Texture2DArray`. This rewrites the descriptor words into a one-slice array view, keeping mip, plane and min-LOD (SRV: dimension word 1 changed, words 6..8 moved to 8..10, first slice 0, size 1; UAV: similar with mip slice moved to word 5). It never guesses a format for an untyped `ByteAddressBuffer`. `expected` codes: `7` = SRV Texture2DArray, `0x47` = UAV Texture2DArray. Gated by `LARP_ARRAY_VIEWS` at `draw.rs:8751` (outside this range).
- Inline test `array_adaptation_keeps_plane_and_lod_and_bundle_order` (`draw.rs:325-334`) checks both functions.

### note_shape_mismatch (`draw.rs:336-366`)
When a promoted table view's live descriptor has a different "shape" (dimension/kind) from what the shader declared, the view falls back to null (the shader reads zeros). This counts UAV null-zero vs live mismatches and SRV mismatches (including typed vs raw, `(10, 11)`), and logs the first 16 distinct `(uav, expected, actual)` combos. **It returns immediately unless `LARP_CARD_TIMES` is on** (`draw.rs:337`), so ordinary users never see these log lines even though the fallback (a black/zero read, a possible visual bug) still happens.

### window_report and UAV tracking types (`draw.rs:428-499`)
- `window_report` (diagnostics; `draw.rs:431-444`): called from `copystat.rs:1420` once per report window; prints split counts, quad report, and how many root views were served straight from the list's own upload blocks (no copy of title memory).
- `ViewKey`, `Bound`, `Views` (`draw.rs:449-499`, diagnostics): record which UAVs (by memory range or texture) are bound in a host list and the barrier epochs, so `State::note_views` can warn about missing barriers between execute-indirect and writes.

### Ignored D3D12 test (`draw.rs:501-540`)
`every_rebound_stride_table_lives_until_the_list_is_released` (ignored: needs a real D3D12 device) checks that each heap's "strides buffer" stays alive on the host list until release, and that destroying a heap removes its entries from `HEAP_PICKS`.

### The State struct (`draw.rs:542-774`)
One `State` per game command list. Grouped by purpose:
- **What the title set:** `pipeline`, `heaps` [view, sampler], `graphics`/`compute` root arguments (`Vec<Root>`), `vertex` (32 slots), `index`, `targets`, `depth`, `targets_key` (identifies the target set for GPU-time zones), `depth_state`, `topology`.
- **Deferred fixed-function state:** `pending_replay` (`draw.rs:576`): topology, targets, viewports, scissors, blend factor, stencil ref and depth bounds are only sent at the next *graphics* draw (`State::flush_replay`), avoiding COM calls and render-target-view creation on empty or compute-only lists. `dirty_targets` marks that a foreign pass may have left targets bound. `target_handles`, `target_views`, `depth_view`, `viewports`, `scissors`, `blend`, `stencil`, `depth_bounds` keep the values for replay after a "cut" (a host list split at a wait).
- **Quad mask:** `quad_mask`, `quad_classed`, `quad_bits`.
- **What the host list has:** `host_pipeline`, `host_roots` [graphics, compute], `sent` (root arguments already sent, to skip repeats), `host_heaps`, `heap_tables` (skip a lock when the same heap/table is asked again).
- **Descriptor slots and lifetimes:** `dynamic` (dynamic descriptor slots borrowed from heaps: given back at `tables_done`/reset/drop), `held` (host resources kept alive until the list runs), `live` (place in the global order of lists so staged slots stay valid), `seen` (staged slots made readable), `root_uav_slots`.
- **Table lists:** `table_slots` (per root parameter), `persistent_fast` (direct index for persistent table indices `< PERSISTENT_FAST = 256`, `draw.rs:782`) + `persistent` hash map fallback, `built_pool`, `lent`, `singles`, `list_views`, `byte_views` (comment says this cache avoids ~2,500 redundant `CreateShaderResourceView` calls per frame, `draw.rs:672-675`), `own_table_cache`, `last_list_view`, `place_slab` (scratch sub-allocator, next note), `last_staged_heap`.
- **Indirect and inputs:** `last_sig` (1-entry cache of the host command signature for execute-indirect), `rect_indirect_cache`, `input_vertex`/`input_index`/`input_copies` (skip re-recording vertex/index buffers when nothing changed).
- **Lifetime batching:** `kept_list`, `kept_ptrs`, `noted_pipelines`, `kept_unk` (COM objects to hold alive, flushed in a batch via `HostList::keep_batch`).
- **Promoted view caches:** `cbv_cache_key`/`cbv_gpu_cache`, `const_raw_srv`, `srv_cache_key`/`srv_gpu_cache`, `fed_srv_pad_cache`, `srv_pad_gpu_key`/`srv_pad_gpu_cache`/`fed_pad_gpu_cache`, `fed_table_srv_cache`, `table_srv_cache_key`/`table_srv_slot_cache`, `placeholder_slots`/`placeholder_epoch`, `null_shape_slots`, `bundle_cache`/`bundle_slots`/`bundle_scratch`, `promoted_stage_cache`. Each cache is keyed by a tuple of epochs (list id, refresh epoch, indirect epoch, global stage sequence, etc.) so a change anywhere invalidates it.
- Misc: `upload_blocks`, `part` (count of cuts), `scratch` (reused temporary vectors), `memo`, `fed_held`, `tables_gone`.

Small helper types after the struct: `KeptUnk` (`draw.rs:777-779`), `CachedSig` (`draw.rs:785-787`), `RectIndirectCache` (`draw.rs:790-803`, cached expanded indirect arguments for the zero-geometry-shader rectangle list topology 19), `InputKey` (`draw.rs:812`), `HeldResource` (`draw.rs:816-818`). All carry `unsafe impl Send` with a "D3D12 objects are free-threaded" justification.

### repeat_differs (`draw.rs:820-834`, diagnostics)
A self-check: a push skipped as "already sent" was not actually on the list. Counted; first 16 logged.

### Asker (`draw.rs:836-868`)
Who asked the Memo (vertex, index, root CBV, view bias, constants, indirect, table view, root SRV): only for diagnostics counts and wording.

### Memo: the per-list host-copy lookup cache (`draw.rs:870-1057`)
Every buffer a draw reads by GPU address must be matched to the host copy that mirrors it. The global lookup (`crate::shadow::try_find_with_span`) takes locks and searches a map. `Memo` caches answers per list:
1. **Fed heap first** (`draw.rs:925-943`): if the bytes belong to the "fed heap" ([[larp-gpu - heapfeed]]) its single permanent copy is returned without any caching.
2. **Staleness check** (`draw.rs:948-954`): the memo is emptied if the global change counter `stage::seq()` moved or the frame number changed. The counter is read *before* the lookup so a racing change is caught next time.
3. **Range fast path** (`draw.rs:958-989`): up to `MEMO_RANGES = 16` buffer spans `(from, until, entry_end)` scanned linearly; a hit anywhere inside a known buffer returns its copy and moves the hit to the front (most-recently-used). The comment claims about 3 ns per hit with no locks.
4. **Exact slots** (`draw.rs:990-1016`): a 64-entry (`MEMO_SLOTS`) direct-mapped hash table keyed by exact `(address, len)`.
5. **Miss** (`draw.rs:1017-1047`): global lookup; if the answer covers a real span (more than one byte) it is pushed to the front of the range list (the oldest of 16 is dropped), else stored in the exact-slot table.
Every hit calls `shadow.used_again()` so the copy's use is still recorded. `find` (`draw.rs:1053-1056`) is the cloning variant that maps an upload refusal to `None` (for index/indirect inputs, which drop the draw on either miss).

### resolved_check (`draw.rs:1059-1127`, diagnostics only)
In diagnostics builds every memo hit is compared against a fresh global lookup. A difference is counted as "told" (a change was announced since, so a race is plausible) or not told (a real bug: a change was not announced). The first 16 are logged.

`draw.rs:1129-1133` is the doc comment and derive for `Scratch`, which is described in [[larp-gpu - draw (promoted stage cache and placement slabs)]].

## File by file
- `crates/larp-gpu/src/draw.rs` lines 1-1133: module docs and imports; root argument and vertex/index view records; depth state constants; per-thread flags (`STORES`, `CAST_USE`); the decoration-bake shader hash list; quad sample mask classification and diagnostics; the `opt_flag` env helper; promoted-view counters and their (unused) report; `contiguous_bundle` and `array_view` with one inline unit test; shape-mismatch counting/logging; diagnostics UAV tracking types; one ignored D3D12 test about stride tables and heap picks; the full `State` struct; small Send wrappers; `Asker`; the `Memo` lookup cache; the diagnostics `resolved_check` module.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `Lookup<T>` | `draw.rs:35` | Found / missing-with-fallback / upload refused (drop the bind) |
| `Root` | `draw.rs:39` | One root argument as the game set it |
| `VertexView`, `IndexView` | `draw.rs:52,60` | Comparable copies of vertex/index buffer views |
| `STORES` | `draw.rs:75` | Whether the stage being bound can write buffers; avoids GBs of UAV snapshots |
| `BAKE_PIXEL_SHADERS` | `draw.rs:101` | Hashes of the title's decoration-bake pixel shaders (treated as lasting work) |
| `Quad` | `draw.rs:113` | How the console quad sample mask affects a draw |
| `quad_value_seen`, `quad_report` | `draw.rs:199,235` | Diagnostics for quad masks |
| `opt_flag` | `draw.rs:262` | Default-on env switch: off only for `off`/`0`/`false` |
| `PROMOTED_*_STATS`, `inc_promoted_*` | `draw.rs:268-391` | Promoted view counters (only with `LARP_CARD_TIMES`) |
| `promoted_srv_report` | `draw.rs:394` | Would print those counters; never called |
| `contiguous_bundle` | `draw.rs:293` | Are these descriptor slots consecutive? |
| `array_view` | `draw.rs:302` | Turn a 2D texture view into a 1-slice 2D array view |
| `note_shape_mismatch` | `draw.rs:336` | Count/log promoted views that fell back to null due to shape mismatch |
| `window_report` | `draw.rs:431` | Diagnostics report: splits, quad masks, upload-block root views |
| `State` | `draw.rs:544` | Everything one game command list has set and its PC list was given |
| `PERSISTENT_FAST` | `draw.rs:782` | 256: persistent tables below this index use a flat array, not a hash map |
| `RectIndirectCache` | `draw.rs:790` | Reuses an expanded indirect-argument buffer for rectangle lists |
| `InputKey` | `draw.rs:812` | What a vertex/index recording depends on (to skip re-recording) |
| `Memo`, `Memo::find_ref`, `Memo::find` | `draw.rs:886,917,1053` | Per-list cache from GPU address to host copy |
| `MEMO_SLOTS`, `MEMO_RANGES` | `draw.rs:871,875` | 64 exact slots, 16 MRU buffer spans |
| `resolved_check::compare` | `draw.rs:1076` | Diagnostics: verify memo answers against a fresh lookup |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `LARP_CARD_TIMES` | off | Turns on the promoted-view counters and the shape-mismatch log lines (via `cardzones::draws_by_pipeline`) | `cardzones.rs:119`, checked at `draw.rs:337,370,381,388` |
| `opt_flag` helper | on unless `off`/`0`/`false` | Generic default-on switch; used later for `LARP_PROMOTED_STAGE_CACHE`, `LARP_BUNDLE_RUNS`, `LARP_BUNDLE_SUBRANGES`, `LARP_ARRAY_VIEWS` | `draw.rs:262` |
| `MEMO_SLOTS` | 64 | Exact-address memo entries per list | `draw.rs:871` |
| `MEMO_RANGES` | 16 | MRU buffer spans per list | `draw.rs:875` |
| `BUNDLE_SLOTS_AT_ONCE` | 64 | Dynamic slots taken per refill for bundles | `draw.rs:377` |
| `PERSISTENT_FAST` | 256 | Flat-array size for persistent table lists | `draw.rs:782` |
| quad value log cap | 1,024 values | Distinct quad masks logged | `draw.rs:216` |
| Cargo feature `diagnostics` | build-time | Enables quad stats, UAV tracking, resolved_check, repeat_differs | throughout |

## Log messages
- `quad sample mask: first set: 0x... (by pixel of the quad ...)` (debug, diagnostics build): a new quad mask value appeared.
- `  quad sample mask, per frame: ...` (debug, diagnostics): per-frame quad mask summary.
- `promoted root SRVs (LARP_CARD_TIMES), per frame: ...`, `promoted table SRVs space2 (LARP_CARD_TIMES) ...`, `promoted bundles, table UAVs and sampler tables (LARP_CARD_TIMES) ...`: written by `promoted_srv_report`, which is currently never called, so these never appear.
- `promoted table view: live slot shape mismatch (fell back to null)` (info, only with `LARP_CARD_TIMES`, first 16 combos): a shader read a descriptor of a different kind than declared and got a null view instead (may show as missing/black texture).
- `  root views inside a block their list handed out ...` (debug, diagnostics): root views served from the list's own upload memory.
- `bind path check: ... was skipped as a repeat but its list does not have it` (warn, diagnostics): a dedup bug.
- `bind path check: ... kept for ... another host copy than a find gives now ...` (warn, diagnostics): the memo returned a stale host copy.

## Performance
- `Memo::find_ref` is the main hot path here. Hits are a linear scan of up to 16 spans plus one hash slot: cheap. Misses go to the global shadow map with locks.
- The memo is wiped whenever the **global** `stage::seq()` counter changes (`draw.rs:950`). Any change anywhere (any list, any thread) invalidates every list's memo at its next lookup. In a busy open-world frame with streaming this could make the hit rate low and push work onto the locked global lookup (unsure how often seq moves per frame; worth measuring).
- `heapfeed::copy_holding` is called first on every lookup, before the memo; its cost is outside this range.
- `State` is large (dozens of hash maps and vectors) but lives as long as the game's command list and reuses its memory; per-list memory is in the tens to hundreds of KB once the caches fill (unsure of exact figures).
- Counters are `Relaxed` atomics gated by a cached bool; negligible when `LARP_CARD_TIMES` is off.
- `STORES` saves an enormous amount of snapshot/compare work (comment: 3.97 GB per frame without it).

## Risks, bugs and oddities
1. **Promoted stats never printed** - `promoted_srv_report` (`draw.rs:394`) has no callers; with `LARP_CARD_TIMES` on the counters grow and the three report lines never appear. Confidence high.
2. **Shape-mismatch fallbacks are silent by default** - `note_shape_mismatch` returns at `draw.rs:337` unless `LARP_CARD_TIMES` is set, so a view silently becomes null (possible missing textures) without any log. Confidence high (that it is silent); impact on visuals unsure.
3. **Global invalidation of the memo** - `draw.rs:950` clears on any global change, so cache effectiveness depends on how often unrelated changes happen. Confidence medium (that it costs measurable time).
4. **Title-specific hard-coded hashes** - `BAKE_PIXEL_SHADERS` (`draw.rs:101`) only matches one build of the game's shaders; a patch changing those shaders would silently drop the "lasting" treatment. Confidence medium.
5. **Partial quad pixels drawn as whole** - `Quad::Pixels(_, true)` (`draw.rs:120`) draws a pixel with only some samples enabled as if all were. Small visual inaccuracy on MSAA-like paths. Confidence high (by design).
6. **Duplicated `opt_flag`** in `draw.rs:262` and `host.rs:18548`. Confidence high; maintainability only.
7. **Many `unsafe impl Send`** wrappers rely on D3D12 objects being free-threaded; correct per D3D12 docs. Low risk.

## How it could be improved
1. **[stutter] [low-end]** Make the memo invalidation range-aware: keep the stamp per entry and use `stage::met_since(stamp, range)` (already used in `resolved_check`, `draw.rs:1101`) instead of clearing everything when the global counter moves. Fewer global locked lookups on the 6-core CPU. Impact medium, effort medium.
2. **[maintainability]** Call `promoted_srv_report` from the same place as `window_report` (`copystat.rs:1420`) when `LARP_CARD_TIMES` is on, or delete it and its counters. Impact low, effort small.
3. **[visual]** Log the first few shape-mismatch fallbacks always (once per combo, not gated on `LARP_CARD_TIMES`), so users can report missing-texture causes. Impact low-medium, effort small.
4. **[maintainability]** Move `opt_flag` to one shared module and list every `opt_flag` switch in one table (settings UI could expose them). Impact low, effort small.
5. **[stability]** Replace `BAKE_PIXEL_SHADERS` hash matching with a detected property (e.g. targets 2048x2048 drawn only during load) or make the list configurable, so a game patch does not silently break it. Impact low, effort medium.
6. **[low-end]** Measure memo hit rates per `Asker` (counts exist under diagnostics) and size `MEMO_RANGES` to the actual working set; a 16-entry linear scan is fine, but if hit rate is low a larger table may help. Impact low, effort small.

## Related
- [[larp-gpu - draw (overview)]]
- [[larp-gpu - draw (promoted stage cache and placement slabs)]]
- [[larp-gpu - draw (descriptor walk bookkeeping, counters and heap picks)]]
- [[larp-gpu - draw (root arguments, state setters and replay)]]
- [[larp-gpu - draw (bind)]]
- [[larp-gpu - draw (promoted views and bundles)]]
- [[larp-gpu - draw (draw calls, indirect and fixed-function state)]]
- [[larp-gpu - draw (tests)]]
- [[larp-gpu - shadow]], [[larp-gpu - heapfeed]], [[larp-gpu - descriptor]], [[larp-gpu - cardzones]], [[larp-gpu - rootsize]]
- [[larp-gpu - pipeline (title pipelines and shader translations)]]
