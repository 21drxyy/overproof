---
crate: larp-gpu
files:
  - crates/larp-gpu/src/draw.rs lines 7939-9005 (of 14430)
lines: 1067
tags: [audit, audit/larp-gpu, topic/descriptors, topic/draw-binding, topic/promoted-bindings]
aliases: [promoted views, promoted SRV, promoted CBV, promoted table view, space2 views, bundles, promoted bundle, root SRV padding, null view of shape, sampler table promotion, LARP_BUNDLE_RUNS, LARP_BUNDLE_SUBRANGES, LARP_ARRAY_VIEWS, LARP_SHADOW_PAD_ELIDE, promoted_srv_gpu, promoted_table_view_slot, table_lists]
---
# Draw binding: promoted views and bundles

**In one paragraph:** An Xbox game tells the GPU where its textures and buffers are through *descriptors* (small 32-byte records the game writes into its own descriptor heap; a descriptor says "this buffer, this many bytes, this format"). Normally Overproof turns a whole descriptor *table* (an array of those records) into a list of host slots every draw (see [[larp-gpu - draw (descriptor table building)]]). That is slow for a shader that only reads one or two entries. So the shader translator "promotes" some reads: instead of reading a table, the translated shader reads a **root descriptor** (a GPU address passed directly with the draw: a root CBV for constants, a root SRV for a read-only buffer) or a **1-DWORD "space2" table** that points straight at one host descriptor slot. This range of `draw.rs` is the code that, at each draw or dispatch, finds the right GPU address or host slot for each promoted read, makes sure the bytes are actually on the card, pads short buffers with zeros so the GPU cannot read garbage, picks a correctly shaped "null" descriptor when nothing usable exists, and groups several promoted views into one consecutive run of slots (a **bundle**). It also decides whether the answer is *steady* (safe to replay next time without re-checking), which feeds the promoted stage cache in [[larp-gpu - draw (promoted stage cache and placement slabs)]].

## At a glance
| | |
|---|---|
| Job | Resolve promoted CBV / SRV / table-SRV / table-UAV / sampler-table reads to host GPU addresses or host descriptor slots, per draw |
| Runs on | The thread recording the title's command list (each `HostList` has its own `State`), at every draw/dispatch bind whose pipeline has promoted bindings and is not a promoted-stage-cache hit |
| Hot path? | Yes. Called from `State::bind` ([[larp-gpu - draw (bind)]]) at `draw.rs:5742`, `:5769`, `:5800`, `:5826`, `:5853`, `:5879`, `:6058`, and table lists at `:5645` |
| Depends on | [[larp-gpu - descriptor]] (records, `stage::quick/take`, `HostHeap`), [[larp-gpu - shadow]] (host copies of title memory), [[larp-gpu - heapfeed]] (the "fed" heap), [[larp-gpu - pieces]], [[larp-gpu - regions]], [[larp-gpu - host]] (`scratch_view`, `defer_fill`, `card_constants`, `card_srv_padded`), [[larp-gpu - pipeline (title pipelines and shader translations)]] (`BundlePlan`, `Plan`) |
| Used by | [[larp-gpu - draw (bind)]] |

## How it works

### Words used below
- **Fed heap** (`crate::heapfeed`): title memory that Overproof already keeps mirrored in a GPU buffer, so a view can point straight into it with no copy.
- **Shadow** (`crate::shadow::Shadow`): Overproof's host GPU copy of a range of title memory. `refresh` asks for it to be brought up to date before the list runs; `owned_use` is used when the GPU itself owns the bytes (the copy *is* the data).
- **Card owns** (`touches_cards_own`, `regions::owned`, `pieces`): the bytes were last written by the GPU, so the CPU-side copy is stale and the data must be copied *on the card*.
- **Scratch** (`list.scratch_view(n)`): `n` bytes of per-list upload memory (comment at `draw.rs:8160` says "mapped ... on an upload heap"), with a CPU pointer and a GPU address. `defer_fill` copies title bytes into it later, when the list is submitted (`StepFrom::FillTable` / `FillUpload`).
- **Zeros** (`crate::shadow::zeros()`): a shared GPU buffer full of zeros, the fallback address.
- **Steady** (`steady_out`): set to `false` whenever the answer depends on something that can change without the promoted stage cache noticing. A `false` means "resolve again at the next bind".
- **`PromotedNull::Described` vs `Missed`** (`draw.rs:1316`): *Described* nulls are what the game's bytes really ask for (no view there), so they are steady; *Missed* nulls mean "nothing usable right now" and clear `steady_out` (`PromotedNull::mark`, `draw.rs:1327`).

### Constants source: `promoted_constant_shadow` (`draw.rs:7939-7960`)
Picks where constant bytes come from: if the fed heap holds them and the card does not own them, return `Ok(None)` (CPU path is fine, `:7945-7948`); if fed-and-card-owned, pieces, or owned regions → card (`:7949-7951`); else ask `promoted_mirror_source` (`:7953`). It then looks up the shadow via the per-list memo (`Asker::Constants`, `:7955`) and refreshes it (`Who::TableCbv`, `:7957`). A refused upload propagates as `Err(UploadUnavailable)`.

### Promoted root CBV: `promoted_cbv_gpu_tracked` (`draw.rs:7970-8064`)
Turns "constant buffer at table slot T, entry E" into a GPU address for `Set*RootConstantBufferView`. D3D12 requires root CBV addresses to be 256-byte aligned, which drives most of the branches.
1. Read the table root; if missing, bind zeros (`:7978-7980`). Decode the 32-byte record at `table + entry*32` (`:7981-7989`); only constant views (or staged records whose view is a constant view) count. Address or size 0 → zeros (`:7990-7992`).
2. **Fed heap path** (`:7995-8019`): hold the fed copy for this list (`hold_fed_once`, `:7996`). If the GPU address is 256-aligned and there is room for the size rounded up to 256 → use it directly (`:7997-8001`). If the card owns the bytes, copy them on the card (`list.card_constants`), not steady (`:8002-8007`). Else reuse the per-list `cbv_gpu_cache` (`:8008`) or copy into scratch at submit time and cache (`:8011-8015`). Out of scratch → zeros, `Missed` (`:8017-8018`).
3. **Everything else** (`:8023-8063`): per-list cache hit (`:8023`); an upload block this list handed out, if 256-aligned (`:8027-8033`); the shadow, direct if aligned with room (`:8034-8039`); for a "pieces" buffer whose bytes the GPU has not written, copy the title bytes into scratch **right now** (`read_title`, `:8040-8050`); otherwise an on-card copy (`card_constants`), not steady, and a failure is an upload refusal (`:8051-8052`). If the range touches GPU-owned regions it is reported as refused (`regions::refused`, `:8054-8056`). Final fallback: deferred scratch copy (`:8057-8061`) or zeros/`Missed` (`:8062-8063`).
`promoted_cbv_gpu` (`:7962-7968`) is a test-only wrapper.

### Small SRV cache helpers (`draw.rs:8066-8108`)
- `cached_srv` looks in `srv_gpu_cache` then `srv_pad_gpu_cache` (`:8066-8068`).
- `cache_srv_snapshot` stores a padded copy's address in `srv_pad_gpu_cache` only when nonzero (`:8072-8078`); the comment explains a GPU write makes even a piece's system copy stale, so only direct views use the longer-lived cache.
- `bind_srv_snapshot` caches only real addresses; otherwise binds zeros as `Missed` (`:8082-8092`).
- `pad_unwritten_piece` copies title bytes into scratch now and zero-fills the tail (`:8094-8108`).

### Promoted root SRV: `promoted_srv_gpu` (`draw.rs:8110-8328`)
Turns a promoted read-only buffer read into `(gpu_va, bias)` for `Set*RootShaderResourceView`. Root SRVs have **no bounds checking** in D3D12, so the code guarantees `need = max(max_bytes, 16)` live bytes from the address (`:8133`), zero-padding short buffers (doc comment `:8115-8118`). The address is rounded down to 16 bytes and the remainder `bias` (0, 4, 8 or 12) is returned so the shader adds it back (packed into `USER_PROMOTED_SRV_SHIFTS`, `:8111-8113`). Every exit bumps a counter (`inc_promoted_srv(n)`), only when `LARP_CARD_TIMES` is on. Order of attempts:
1. No table root or no record → zeros, `Described` (`:8134-8140`).
2. **Record is a constant view** (`:8143-8168`): misaligned/empty → zeros. Big enough → reuse the root-CBV path (counter 7 "const_direct", `:8147-8151`). Else a padded on-card copy of the shadow (counter 6, `:8152-8157`) or a zero-padded deferred scratch copy (counter 8 "const_padded", `:8158-8166`).
3. **Fed heap, "carried bytes"** (`:8171-8222`): full length and in a fed copy → direct, zero copies (counter 0 "fed_direct", `:8176-8187`). Shorter: if the card does not own the bytes, reuse `fed_srv_pad_cache` or make a zero-padded deferred scratch copy (counters 2 / 1, `:8191-8206`); if it does, reuse `fed_pad_gpu_cache` or make a padded on-card copy (counters 2 / 11, `:8207-8219`).
4. **Per-list cache** keyed by the descriptor's immutable identity `(r.i, r.generation, max_bytes)` (counter 2 "cache_hit", `:8224-8228`).
5. **Upload block** this list handed out: direct if long enough (counter 3), else padded deferred copy (counter 4) (`:8232-8259`).
6. **Shadow copy** via `try_buffer_copy` (`:8260-8320`): misaligned or null-page → zeros. If not direct and the bytes are plain CPU memory, a padded deferred scratch copy (counter 10, `:8274-8287`); an unwritten piece gets an immediate padded copy (`:8288-8302`). Then the shadow is refreshed or `owned_use`d (`:8303-8307`). Direct → cached in `srv_gpu_cache` (counter 5 "shadow_direct", `:8308-8313`). Otherwise a padded on-card copy (`card_srv_padded`, counter 6, `:8317-8319`).
7. Nothing found: zeros, `Missed` if the view is a real aligned buffer whose copy is not ready yet, else `Described` (`:8323-8327`).

### Null views of the right shape (`draw.rs:8330-8399`)
Some drivers need a null descriptor to have the same *shape* (dimension: buffer, 2D texture, 2D array...) the shader declares. `null_srv_of_shape` and `null_uav_of_shape` make one per `(heap, shape)` per list, lazily, in a single dynamic slot, and remember it in `null_shape_slots` (`:8338-8344`, `:8357-8364`); UAV keys carry the `UAV_SHAPE` bit so both kinds share one map (`:8356`). `null_view_of_shape` picks between them and counts UAV nulls (`:8369-8382`). `promoted_null` also clears `steady_out` for `Missed` and returns `(slot, 0)` (`:8387-8399`).

### Bundles (`draw.rs:8401-8544`)
A *bundle* is a stage's set of promoted table SRVs or UAVs placed in consecutive host slots so one descriptor table root argument covers them all.
- `bundle_run` (`:8404-8422`) cuts `n` consecutive dynamic slots from the list's current runs (`bundle_slots`, then leftover `singles`); otherwise takes a fresh batch of at least `BUNDLE_SLOTS_AT_ONCE` = 64 slots (one allocator lock per batch, `:8413`). The larger leftover tail is kept for singles so slots are not stranded (`:8416-8418`). Batches are recorded in `self.dynamic` (released at list reset).
- `promoted_bundle_slot` (`:8431-8494`): resolves every entry with `promoted_table_view_slot` through `resolve_bundle_entries` (which also packs each raw view's bias into `shifts_out`, `draw.rs:1358-1374`). Registers the shader does not declare get a null of shape 2 (`:8460-8470`). In diagnostics builds the slots are checked for destroyed objects (`:8473-8478`). **`LARP_BUNDLE_RUNS`** (default on): if the resolved slots are already consecutive, bind them in place with no copy (`:8479-8488`). Otherwise `finish_bundle` copies them.
- `finish_bundle` (`:8496-8544`): the cache key is the slot list plus two heap/kind tag words (`:8506-8507`). A hit in `bundle_cache` reuses an earlier copy. **`LARP_BUNDLE_SUBRANGES`** (default on): if no exact hit, and the cache's capacity is at most 32, look for a cached longer bundle that contains these slots as a consecutive sub-run with the same tag, and point into it (`:8511-8526`). Otherwise copy (`host.copy_bundle`) into a new run and cache it (`:8532-8537`). Any failed entry (`all == false`) means no bundle (`None`), which drops the bind.

### Promoted sampler tables: `promoted_sampler_table_gpu` (`draw.rs:8549-8579`)
Finds the GPU handle where a promoted run of `count` samplers starts. Uses the table's own heap if it is a sampler heap, else falls back to the bound sampler heap (`self.heaps[1]`) with `first` as the index (`:8560-8573`). The index is clamped so `count` samplers fit inside the heap; a clamp is counted as `SAMPLER_MOVED` (`:8574-8578`).

### Per-list slot caches (`draw.rs:8584-8623`)
- `insert_promoted_raw_srv`: caches a raw-buffer view's slot in `table_srv_slot_cache`, but marks the stage not steady because this first bind did upload/refresh work (`:8584-8595`).
- `cached_placeholder`: returns a cached placeholder slot, always not steady (`:8597-8601`).
- `bind_promoted_held`: a *placeholder* (a stand-in view made because the real one could not be made yet) goes to `placeholder_slots` and is never steady; a real view goes to `table_srv_slot_cache`, steady only if its readiness is known and it is not a UAV (`:8605-8623`).

### Promoted 1-DWORD table views: `promoted_table_view_slot` (`draw.rs:8625-8943`)
Resolves a `space2` table SRV or UAV `(table_slot, entry, encoded_shape)` to `(host slot, raw bias)`. Shape code 11 is a raw (byte-address) buffer (`:8646`), 10 a typed buffer (`:8765`), `0x40` (`UAV_SHAPE`) marks UAV shapes (**the exact numbering is inferred from the code, unsure**).
1. Missing root, entry past the table's end, or no record → `Described` null, with UAV failure counters (`:8656-8677`).
2. **A constant record read as a raw SRV** (`:8680-8712`): GPU-owned → a raw view over an on-card copy, made fresh at every bind (`:8688-8694`); else the per-list `const_raw_srv` cache, or a raw view over a deferred scratch copy (`:8695-8709`); else `Missed`. A constant record for any other shape → shape-mismatch null (`:8713-8717`).
3. **Fast path 1, raw SRV in the fed heap** (`:8722-8747`): `fed_table_srv_cache`, else a raw view straight over the fed copy with bias (`host.raw_at`).
4. **Fast path 2, already staged and ready** (`:8753-8772`): one load (`stage::quick`) finds the staged slot; if this list already named it and it is ready (`self.seen`), and the slot's shape matches, use it as is. With **`LARP_ARRAY_VIEWS`** (default on) a 2D view where the shader wants a 2D array is adapted later (`adapt`, `:8750-8751`).
5. **Fast path 3, first use on this list** (`:8777-8846`): `stage::take` finds or makes the staged view; readiness is established with `readable` and recorded in `seen` (`:8790-8798`). Shape match → use the slot (`:8800-8807`). Typed `R32` buffers where the shader wants raw are re-made as raw views (`:8808-8822`); 2D→2D array via `array_view` (`:8823-8828`); otherwise shape-mismatch null. `Refused`/`Gone` → a shape null; `Unavailable` (upload refused) → `None`, aborting the bind (`promoted_take`, `draw.rs:1342`).
6. **Fallback** (`:8850-8942`): the per-list `table_srv_slot_cache` keyed by `(heap, r.i, r.generation, shape)` (re-making the memory readable when a texture was written since, or always for UAVs, via `PromotedTableSlot::reuse`, `draw.rs:1287`), then placeholder cache. Raw SRVs: a raw view over an upload block (`:8873-8887`) or over the shadow after refresh (`:8888-8915`). Otherwise a new held view in a single slot (`make_held` / `make_held_raw_uav`, `:8922-8928`), made readable, shape-checked and cached (`:8930-8937`). A shape mismatch after making it (for example a placeholder) → `Missed` null so it is tried again next bind (`:8938-8942`).

### Entry to the table-list builder (`draw.rs:8945-8987`)
`table_lists` wraps `stage_lists` (documented in [[larp-gpu - draw (descriptor table building)]]) with diagnostics timing spans and a dropped-list counter (`:8963-8974`). `with_table_scratch` lends the reusable `TableScratch` vectors (cleared first, twins cleared after) so building lists allocates nothing in steady state (`:8978-8987`).

## File by file
- `crates/larp-gpu/src/draw.rs` lines 7939-9005: part of `impl State`. Promoted CBV/SRV root address resolution with alignment and zero padding, null-of-shape slots, bundle allocation/caching, promoted sampler tables, promoted 1-DWORD table view slots, and the `table_lists`/`with_table_scratch` entry to the table-list builder. No tests in this range; related tests live in [[larp-gpu - draw (tests)]] (for example `promoted_cbv_gpu` is test-only, `:7964`).

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `promoted_constant_shadow` | `draw.rs:7939` | Pick CPU vs card source for constant bytes, find and refresh their shadow |
| `promoted_cbv_gpu_tracked` | `draw.rs:7970` | Promoted root CBV → 256-aligned GPU address |
| `promoted_cbv_gpu` | `draw.rs:7965` | Test-only wrapper |
| `cached_srv`, `cache_srv_snapshot`, `bind_srv_snapshot`, `pad_unwritten_piece` | `draw.rs:8066-8108` | Per-list SRV address caches and zero-padded copies |
| `promoted_srv_gpu` | `draw.rs:8119` | Promoted root SRV → `(16-aligned VA, bias)` with zero padding to `need` bytes |
| `null_srv_of_shape`, `null_uav_of_shape`, `null_view_of_shape`, `promoted_null` | `draw.rs:8332-8399` | Shape-matched null descriptors, one per shape per list |
| `bundle_run` | `draw.rs:8404` | Consecutive dynamic slots for a bundle, 64 per batch |
| `promoted_bundle_slot`, `finish_bundle` | `draw.rs:8431`, `:8496` | Resolve and copy (or reuse) a bundle of promoted views |
| `promoted_sampler_table_gpu` | `draw.rs:8549` | GPU handle of a promoted sampler run, clamped into the heap |
| `insert_promoted_raw_srv`, `cached_placeholder`, `bind_promoted_held` | `draw.rs:8584-8623` | Per-list caching of promoted table view slots |
| `promoted_table_view_slot` | `draw.rs:8630` | Promoted `space2` SRV/UAV → `(host slot, bias)` |
| `table_lists`, `with_table_scratch` | `draw.rs:8954`, `:8978` | Entry to building a stage's table lists |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `LARP_BUNDLE_RUNS` | on (`opt_flag`: only `off`/`0`/`false` disable, `draw.rs:262-266`) | Bind a bundle in place when its slots are already consecutive, skipping the copy | `draw.rs:8482` (once per process) |
| `LARP_BUNDLE_SUBRANGES` | on | Reuse a sub-run of a larger cached bundle | `draw.rs:8514` |
| `LARP_ARRAY_VIEWS` | on | Adapt a 2D view for a shader that declares a 2D array | `draw.rs:8751` |
| `LARP_SHADOW_PAD_ELIDE` | on | Bind zeros instead of padding when nothing is to be copied | `draw.rs:8314` via `host.rs:18565` |
| `LARP_CARD_TIMES` | off | Turns on the promoted-path counters (`inc_promoted_*`), reported per frame | `cardzones.rs:119` via `draw.rs:370-391` |
| Cargo feature `diagnostics` | off in release | Stale-slot checks on bundles, timing spans | `draw.rs:8473`, `:8963` |
| `BUNDLE_SLOTS_AT_ONCE` | 64 | Slots taken per bundle batch | `draw.rs:377` |
| 256-byte CBV alignment, 16-byte SRV base, `need = max(max_bytes,16)` (doc says ≤ 65536) | constants | Alignment and padding rules | `draw.rs:7998`, `:8133`, `:8115` |
| Subrange scan limit | capacity ≤ 32 | Bundle subrange search only on small caches | `draw.rs:8513` |

## Log messages
This range writes no log lines directly. It feeds:
- `promoted table view: live slot shape mismatch (fell back to null)` (info, up to 16 distinct shape pairs, only with `LARP_CARD_TIMES`), from `note_shape_mismatch` (`draw.rs:336-366`), called at `:8715`, `:8769`, `:8831`, `:8918`, `:8939`. Means a promoted table view found a descriptor of a different dimension than the shader declares, so a null was bound: likely missing or black surfaces in that draw.
- The per-frame `promoted root SRVs (LARP_CARD_TIMES)`, `promoted table SRVs space2 (LARP_CARD_TIMES)` and `promoted bundles, table UAVs and sampler tables (LARP_CARD_TIMES)` lines (`draw.rs:398-424`) are counted here. High `zeros`, `null_empty`, `shape_mismatch`, `uav_null` or `sampler_moved` numbers point at wrong or missing data in draws; high `*_pad_gpu` / `const_padded` numbers mean many per-draw copies.
- `regions::refused(Constants, ...)` (`:8055`) may log in [[larp-gpu - regions]].

## Performance
- Called for every promoted binding at every bind that is not a promoted-stage-cache hit. The fast paths are hash map lookups (`cbv_gpu_cache`, `srv_gpu_cache`, `fed_*_cache`, `table_srv_slot_cache`, `bundle_cache`, `const_raw_srv`) keyed per list; most caches are reset per list or per refresh epoch (prepared elsewhere: `prepare_srv_cache`/`prepare_cbv_cache`, [[larp-gpu - draw (dispatch and capture text)]]).
- **Not cached and done at every bind**: on-card copies for GPU-written constants (`card_constants`, `:8004`, `:8052`, `:8689`) and padded on-card SRV copies of constant records (`:8153`). Each is a GPU copy plus state changes, costing GPU time on an already GPU-bound card. These paths also mark the stage not steady, so the promoted stage cache cannot skip them.
- **UAVs are never steady** (`:8617`, `:8801`, `:8862`), so any stage with promoted table UAVs is fully resolved at every bind (CPU cost on the recording thread).
- Scratch copies live in upload memory (system RAM). The GPU reads them across PCIe. On the owner's Ryzen 5 5600G the GPU slot is PCIe 3.0, so many small reads from upload memory add latency, though constant buffers are small and cached in GPU L2 (**effect size unsure**).
- Dynamic descriptor slots are taken 64 (bundles) or 16 (singles, [[larp-gpu - draw (descriptor table building)]]) at a time with one heap allocator lock, and held until the list is reset. Busy lists can use many slots.
- Counters are atomic adds only when `LARP_CARD_TIMES` is set. With it off they cost one cached flag check.

## Risks, bugs and oddities
1. **Unreachable check** at `draw.rs:8314`: `copy_len == 0` cannot happen because `refresh_len == 0` already returned at `:8266-8268` and `need >= 16`, so `copy_len = min(refresh_len, need) >= 1`. `LARP_SHADOW_PAD_ELIDE` therefore has no effect on this path. Harmless dead code. Confidence: high.
2. **Bundle subrange search uses `capacity()`, not `len()`** (`draw.rs:8513`). A `HashMap`'s capacity does not shrink when it is cleared, so after one busy list the subrange search may stay off for the rest of that `State`'s life (depends on how `bundle_cache` is cleared or rebuilt elsewhere, **unsure**). Lost optimization, not a correctness bug. Confidence: medium.
3. **Sampler clamp hides wrong samplers** (`draw.rs:8574-8578`): if a promoted sampler run would go past the heap's end, the start is moved back, so the shader reads *different* samplers (wrong filtering or addressing, for example blurry or clamped textures) with only a counter as evidence. Confidence: medium.
4. **Sampler fallback uses `first` as an absolute heap index** (`draw.rs:8562-8571`) when the table is not in a sampler heap. Whether that matches the title's intent is unclear. Confidence: low (**unsure**).
5. **Snapshot caching of deferred fills**: `fed_srv_pad_cache`, `cbv_gpu_cache` and `const_raw_srv` cache a scratch address whose bytes are copied at *submit time* (`defer_fill`). If the title rewrites the same CPU bytes between two draws in the same list, both draws would see the final bytes. That is probably intended (it matches the deferred-fill model elsewhere), but it is worth knowing when chasing flicker. Confidence: low (**unsure**).
6. `pad_unwritten_piece`'s caller treats `sg == 0` as possible (`draw.rs:8296-8298`), but `cache_srv_snapshot` would then return `(0, 0)`, binding GPU address 0 as a root SRV, which D3D12 does not define. Probably unreachable (scratch always has a real address). Confidence: low.
7. The function is long (`promoted_table_view_slot` is about 310 lines, with 9 counter indices and magic shape numbers 2, 7, 10, 11, `0x42`, `0x47`), which makes mistakes easy. Confidence: high (maintainability).

## How it could be improved
1. **[low-end] [stutter]** Cache on-card constant copies per `(address, size, card-write epoch)` within a list instead of copying at every bind (`:8004`, `:8052`, `:8689`, `:8153`). Fewer GPU copies and barriers per frame on a GPU-bound RTX 2070. Impact medium, effort medium.
2. **[low-end]** Let read-only promoted table UAVs, or UAVs whose writes are already declared for the list, be steady so the promoted stage cache can replay them. Saves CPU on the 6-core recording threads. Impact medium, effort medium (correctness-sensitive).
3. **[visual]** Log the first few `SAMPLER_MOVED` and `UAV_NULL` / shape-mismatch events with the pipeline hash even without `LARP_CARD_TIMES`, so wrong-sampler or black-texture bugs can be traced from a normal launcher.log. Impact medium (debugging), effort small.
4. **[low-end]** Prefer the "fed direct" and "shadow direct" paths by asking the fed heap/shadow allocator to place hot constant ranges at 256-byte alignment. Fewer padded copies (counters 6, 8, 10, 11). Impact low to medium, effort medium.
5. **[maintainability]** Remove the dead `copy_len == 0` branch (`:8314`); use `len()` (or a separate counter) for the subrange limit (`:8513`); give shape codes named constants; split `promoted_table_view_slot` into one function per fast path. Impact low, effort small.
6. **[stability]** Make `promoted_sampler_table_gpu` return `None` (drop the bind) or bind a known-safe sampler run instead of silently moving the start. Impact low, effort small.

## Related
- [[larp-gpu - draw (overview)]]
- [[larp-gpu - draw (bind)]] (callers)
- [[larp-gpu - draw (promoted stage cache and placement slabs)]] (what `steady_out` feeds; `PromotedNull`, `PromotedTableSlot`, `resolve_bundle_entries`)
- [[larp-gpu - draw (descriptor table building)]] (the non-promoted path; `single`, `finish_held_view`)
- [[larp-gpu - draw (state, statistics and shadow lookup)]] (counters, `opt_flag`, `Memo`)
- [[larp-gpu - draw (dispatch and capture text)]] (`prepare_srv_cache`, `prepare_cbv_cache`)
- [[larp-gpu - draw (tests)]]
- [[larp-gpu - descriptor]], [[larp-gpu - shadow]], [[larp-gpu - heapfeed]], [[larp-gpu - host (core state, copy queue and object lifetimes)]]
