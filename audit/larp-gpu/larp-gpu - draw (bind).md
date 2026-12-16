---
crate: larp-gpu
files:
  - crates/larp-gpu/src/draw.rs lines 5448-6737 (of 14430)
lines: 1290
tags: [audit, audit/larp-gpu, topic/draw, topic/descriptors, topic/root-signature, topic/hot-path]
aliases: [bind, State::bind, binding a draw, root arguments per draw, root UAV, root SRV, view shifts, heap buffers pass, buffer views picked by index, SM 6.6 dynamic resources, heap pass, HeapPass, promoted SRVs, promoted CBVs, promoted stage cache use, LARP_DROP_UNBUILT_RT, LARP_PROMOTED_STAGE_CACHE, note_views, view_keys, list_dropped_roots]
---
# Binding a draw or dispatch to the host GPU (`State::bind` and helpers)

**In one paragraph:** before every draw, mesh dispatch or compute dispatch the title records, Overproof has to tell the PC's GPU (through Direct3D 12) everything the translated shaders will read: which pipeline (a PSO, the bundle of shaders and fixed settings the GPU needs before it can draw), which root signature (the "argument list layout" a shader expects), which descriptor heaps (big arrays of "views", small records that tell the GPU where a texture or buffer is and how to read it), and every root argument (constants, buffer addresses, table pointers). `State::bind` is the function that does that, once per command, per stage (vertex/mesh + pixel, or compute). It also handles Overproof's own extra inputs that the console never had: the "directory of title memory" for shaders that read memory by raw address, the ray-tracing structures, the stride and shift tables for shaders that pick buffers from the heap by an index they compute, and the "fault" buffer. If anything a shader needs cannot be provided, `bind` returns `false` and the command is **dropped** (not drawn) rather than drawn with garbage. This is the single hottest per-draw function in the GPU layer.

## At a glance
| | |
|---|---|
| Job | Bring the host command list's pipeline, root signature, heaps and every root parameter up to date for one draw/dispatch; make the memory the shaders read ready; decide whether the command must be dropped |
| Runs on | The title's command-list recording threads (one `State` per recording list), once per draw, mesh dispatch, dispatch and indirect execution |
| Hot path? | **Yes** - called for every command; tens of thousands per frame. Its cost is pure CPU on the recording threads |
| Depends on | [[larp-gpu - draw (root arguments, state setters and replay)]] (`Sent`, `Had`, `once!`, `root_uav_slot`, `root_srv_at`, `user_value`, `host_word`, `memory_ready`), [[larp-gpu - draw (promoted stage cache and placement slabs)]], [[larp-gpu - draw (promoted views and bundles)]], [[larp-gpu - draw (descriptor table building)]] (`table_lists`), [[larp-gpu - draw (descriptor walk bookkeeping, counters and heap picks)]] (`Picks`, `HEAP_PICKS`, `joined`, `meets`), [[larp-gpu - descriptor]], [[larp-gpu - shadow]], [[larp-gpu - rt]], [[larp-gpu - pipeline (title pipelines and shader translations)]], [[larp-gpu - cardzones]] |
| Used by | [[larp-gpu - draw (dispatch and capture text)]] (`dispatch`), [[larp-gpu - draw (draw calls, indirect and fixed-function state)]] (`draw`, `draw_indexed`, `execute_indirect`, via `prepare_with`) |

## How it works

### 1. Entry and housekeeping (`bind`, `crates/larp-gpu/src/draw.rs:5448-5469`)
- A Tracy profiler zone "draw: bind (pipeline, roots, tables)" is opened (`draw.rs:5449`).
- If a depth/twin pass left its own state on the list (`list.pass_state_left()`), the cached fixed-function state is marked for replay (`draw.rs:5452-5454`). For graphics, `flush_replay` re-applies viewports, scissors, etc. if needed (`draw.rs:5455-5457`).
- A GPU timing marker ("card zone") is placed per pipeline (compute, or when per-pipeline timing is on) or per render-target set (`draw.rs:5458-5462`).
- The per-thread `CAST_USE` record (textures read through a differently formatted view) is cleared if dirty (`draw.rs:5464-5467`).
- Diagnostics builds only: `watch_picks` for `LARP_WATCH_PICKS` (`draw.rs:5468-5469`).

### 2. Heaps, root signature, pipeline (`draw.rs:5470-5552`)
- **Heaps first**, because a root signature with directly indexed heaps (SM 6.6) must be set after them. Only when the title's bound heaps differ from what the host list has: each heap's host heap is held by the list (`list.keep`) and `SetDescriptorHeaps` is called; changing heaps also forgets the root signature that was set (`host_roots = [0; 2]`) (`draw.rs:5472-5489`). In D3D12, changing heaps invalidates root tables, so this is correct.
- **Root signature** only when it changed for that pipe (graphics or compute) (`draw.rs:5490-5511`). Setting it resets the dedupe record `Sent` for that pipe (`self.sent.begin`), because D3D12 clears all root arguments when the signature changes. The root signature COM object is kept alive by the list (`keep_unk`), with the "already kept" sets cleared when the recording list changes.
- **Pipeline** only when the host PSO pointer changed (`draw.rs:5514-5552`). Comparing by host object, not title address, means a title pipeline freed and a new one made at the same address is still re-set. If a pipeline has a `bind_trace`, `SetPipelineState` is timed; binds slower than `trace.threshold_us` log `PSO bind: SetPipelineState` with the time, whether the PSO was prewarmed, the blob and shader names (`draw.rs:5524-5542`). Each new pipeline on a list is reported once with `list.used_pipeline(&p.name)` and its COM object is held so the title can release it before submission.

### 3. Work hoisted once per command (`draw.rs:5553-5609`)
The code first scans all stages to learn whether any uses table "lists", promoted SRVs, promoted table views, or promoted CBVs (`draw.rs:5555-5565`). Then, only if needed:
- `list_ctx`: the bound view heap, its host heap, a key for it, which part of the staging region it covers (cached in `last_staged_heap`), and the "live" serial; it also begins the per-list `seen` bookkeeping (`draw.rs:5566-5588`).
- `hoisted_epochs`: the list's refresh key, its indirect epoch and the descriptor staging sequence; `seen` is told about refreshes, texture writes and emptied objects; promoted SRV/CBV caches are invalidated if any epoch moved (`prepare_srv_cache`, `prepare_cbv_cache`) (`draw.rs:5589-5605`).
- Whether the per-stage promoted-argument cache is on: `LARP_PROMOTED_STAGE_CACHE` (default on), and in diagnostics builds off while any "stale" display is active (`draw.rs:5606-5609`).
The code comment says this hoisting removed 2-3x repeated setup per draw.

### 4. Per stage (`draw.rs:5612-6128`)
For each stage of the pipeline:
1. **Ray tracing gates** (`draw.rs:5623-5636`): walkers are noted; a stage that picks ray-tracing structures from the view heap returns false if `crate::rt::heap_structures` cannot ready them; a stage that reads title memory by address but traces no host structure (it would walk console-built structures nothing builds) is dropped unless `crate::rt::walks_unbuilt` lets it run. That is governed by `LARP_DROP_UNBUILT_RT`; per `crates/larp-gpu/src/rt.rs:2324-2329` the default is "drop on AMD, run on others", so on the owner's NVIDIA card these run by default (the comment at `draw.rs:5631-5633` describes the drop as if it were always the default - **the comment is out of date for NVIDIA**).
2. **Descriptor tables** (`draw.rs:5637-5664`): `STORES` (a thread-local "this shader may store") is set around the table work. If the stage reads views through tables, `table_lists` builds the stage's "lists" (Overproof's per-draw copies of the title's descriptor tables, read by the shader as `t<SLOT_TABLES>`). Otherwise only sampler tables are mirrored (`sampler_tables`). If lists were needed and could not be made, the draw is dropped with the once-only warning "draw: dropped, its tables' lists could not be made ...".
3. **Title memory by address** (`draw.rs:5665-5683`): for shaders that read raw addresses, `memory_ready` prepares the directory of title memory. The "writes" flag is narrowed to shaders that really store by address, because otherwise every list compared GBs a frame on the CPU (comment `draw.rs:5671-5673`). Failure drops the draw ("its shader reads title memory by address and no view heap holds its views").
4. **Promoted arguments, cache lookup** (`draw.rs:5684-5736`). "Promoted" means the translator moved a descriptor the title kept in a table into its own root argument (a direct SRV/CBV or a one-slot table), which is cheaper for the GPU. If the stage is read-only, has 1..=24 promoted arguments (`PROMOTED_STAGE_MAX_ARGS`) and the cache is on, the `promoted_stage_cache` is asked (keyed by the stage object, PSO, root arguments and table slots, and validated against list id, refresh epoch, indirect epoch, staging seq, texture writes, emptied objects, live serial and heap). On a hit, the cached SRV/table arguments are replayed directly (`draw.rs:5719-5730`); on a miss a `PendingStage` is started to fill the cache later.
5. **Promoted arguments, slow path** (`draw.rs:5737-5875`): if there was no hit:
   - each promoted root SRV gets its GPU address from `promoted_srv_gpu`; the low address bits (`bias`) are packed into `promoted_srv_shifts` (2 bits per SRV) so the shader can correct for 16-byte alignment (`draw.rs:5738-5755`);
   - promoted table SRVs, a promoted SRV bundle, promoted table UAVs and a promoted UAV bundle each take dynamic slots in the bound view heap (`promoted_table_view_slot`, `promoted_bundle_slot`) and are bound as one-entry tables. No free slot drops the draw with a once-only warning naming the kind (`draw.rs:5756-5874`).
   - "steady" flags tell the cache whether the value can be reused.
6. **Promoted sampler tables** (`draw.rs:5876-5886`): bound at the title's own slots in the bound sampler heap; no sampler heap drops the draw.
7. **User data constants** (`draw.rs:5887-5941`): the translated shader receives a block of 32-bit "user data" words (Xbox shaders get their resource pointers this way). Each word is computed: the promoted SRV shift mask, the raw view bias (`view_bias`), Overproof's own words (`host_word`), a list offset for a table (`made`), or the title's own value (`user_value`). Up to 64 words use a stack array; more use a reusable scratch vector. They are sent with `Sent::constants`, which only uploads the changed sub-range.
8. **Root CBVs and SRVs** (`draw.rs:5943-6044`), per slot:
   - `SLOT_MEMORY`: the directory of title memory;
   - RT structure slots: the host top-level acceleration structure for that structure view (`crate::rt::structure`), plus its instance array for later UAVs; missing drops the draw;
   - `SLOT_TABLES`: the table-list view built in step 2;
   - `SLOT_STRIDES`: the strides table from `heap_buffers` (below);
   - `SLOT_SHIFTS`: the raw-view shift table from `view_shifts`;
   - otherwise the title's root view: unset views log "root view: a shader reads one the title did not set" and bind zeros (SRV). SRVs go through `root_srv`. CBVs first try a list upload block (only if 256-byte aligned) then `root_view` (another note), and are set with `SetGraphicsRootConstantBufferView`/compute equivalent.
9. **Promoted CBVs** (`draw.rs:6045-6068`): from the cache entry if hit, else `promoted_cbv_gpu_tracked`. Then `promoted_stage_cache.finish` stores the pending entry (`draw.rs:6069-6079`).
10. **Root UAVs** (`draw.rs:6080-6127`): RT positions/instance arrays, RT comparison counters, the faults buffer, or the title's root UAV through `root_uav`. Unset UAV slots log "root view: a shader writes through one the title did not set".

### 5. After all stages (`draw.rs:6129-6140`)
If any stage stores into buffers and this is a draw (not compute), the list's indirect epoch advances so snapshots taken for this draw are not reused by the next (`list.bump_indirect_epoch`). Dispatch bumps it itself. In diagnostics builds, a pipeline that read a texture both ways (cast use) is reported to `formatviews`.

### Every bind is deduplicated
All root arguments go through `Sent::set` / `Sent::constants` (defined at `draw.rs:4024-4103`), which skip the D3D12 call when the list already has the same value. So "bind everything every draw" is cheap on the GPU side; the CPU still computes every value.

### `root_uav` (`draw.rs:6142-6202`)
Binds a title root UAV (a writable raw buffer) as a one-slot table. It needs a bound view heap ("draw: dropped, a root UAV without a bound view heap"). `root_uav_slot` caches a dynamic heap slot per (heap, address) so repeated binds of the same address reuse the slot; on a miss it takes one dynamic slot (`host.dynamic(1)`), records it in `self.dynamic` for release, and writes a raw UAV starting at the 16-byte boundary below the address and covering everything to the end of the title buffer (`s.left(a)`), or a null UAV. Then the host copy is refreshed (sizeless ask) and, if the shader writes, marked as GPU-written so it is copied back to title memory after the list runs.

### `root_srv` (`draw.rs:6204-6261`)
Returns the GPU address to bind for a title root SRV. Addresses in the null page read zeros. Inside a list upload block the block's own upload memory is used (no copy). Otherwise the host copy (`Shadow`) is found via the memo, refreshed (`refresh_root_srv`) and its GPU address returned. If the shader adds a bias, the address is rounded down to 16 bytes; if it does not and the address is not 16-byte aligned, the view reads zeros and "root SRV: not on 16 bytes, it reads zeros" is logged once. The long comment explains why root views are refreshed to the end of their buffer: when they were assumed to be 1 MiB, 1,452 of 2,021 mesh vertex streams of a cutscene frame reached further, giving "meshes without bodies, exploded triangles".

### `view_shifts` (`draw.rs:6263-6288`)
For shaders reading raw buffers via descriptors: returns the GPU address of the bound view heap's table of per-slot byte shifts (how far before the title's view the host's 16-byte aligned view begins). Remembered per (list, address) in `heap_tables[1]`; the buffer is kept alive by the list on first use.

### `heap_buffers` - the "heap pass" (`draw.rs:6290-6585`)
For SM 6.6-style shaders that pick any buffer from the view heap by a computed index, Overproof cannot know which buffers will be read, so it makes **all** buffer views in the heap ready.
- Per list, remembered in `heap_tables[0]`; the strides buffer is kept alive per list (`draw.rs:6311-6320`).
- Once per list (`list.first_use(ONCE)`) and, more importantly, **once per frame globally** via `HeapPass` (`draw.rs:6334-6357`): a frame stamp in an atomic plus a mutex (`WHOLE_PASS`). The comment records why: per list it used to run up to 51 times a frame over 81,000 views and 4,100 host copies, "18 s of every frame" (`draw.rs:6326-6328`). The stamp is only published after all refresh requests are queued, so another recording thread cannot skip the pass before refreshes exist (larp #5504).
- Incremental: per host heap a `Picks` record (in the global `HEAP_PICKS` mutex) remembers what each slot's view read. A pass only re-examines slots that the title wrote (`host.buffer_changes()`), whose view was released (`descriptor::ended_in`), or whose memory copies changed (`stage::changes_in` + `picks.slots_meeting`). On the first pass, or when the change logs overflowed, all slots are examined (`draw.rs:6377-6412`). Counts per reason go to `HEAP_PASS_WHY`.
- Diagnostics only: a "sweep" checks 1/16 of slots every pass regardless, to catch changes no event reported; if it finds one it logs "buffer views picked by index: the sweep found a slot changed that no event had named (the first 32 are said)" (`draw.rs:6413-6437`, `6487-6527`). The comment records that one run found none in 45 reports.
- For each slot: the view is mirrored into the host heap (`mirror_for_heap_pass`), the host copy it shows is found (`buffer_copy_watched`) and stored as a `Picked` (`draw.rs:6445-6530`). Every 64 slots the device-removed state is polled; if the device was removed while making these views, an error "host device: removed while buffer views of the heap were made; one of: ..." lists the last 64 views and `log_removal_context` runs.
- Then each host copy's covered span is refreshed once in a deferred batch (`list.defer_refresh_batch`), or, for copies that are "only held" and fed/uploaded, `owned_use` is called after the batch (`draw.rs:6531-6563`).
- Statistics (`HEAP_PASS_VIEWS`, `HEAP_BUFFER_PASSES`, `HEAP_BUFFER_MICROS`) and a debug log "buffer views picked by index: those of the heap made ready" whenever the view count grows by half (`draw.rs:6564-6583`).

### Diagnostics helpers (`draw.rs:6587-6733`, diagnostics builds only)
- `list_dropped_roots`: after a dropped dispatch in the frame listing, writes its group counts and compute root arguments (constants as hex, views with the title buffer they fall in).
- `note_views` + `view_keys`: keep, per list, the UAVs each command binds (by address range or texture) and compare them with earlier commands, to count (in `crate::barriers`) cases where two writers or an indirect argument record are not separated by a title barrier. Root UAVs use the title's size, or 4 bytes when unknown.

## File by file
- `crates/larp-gpu/src/draw.rs` lines 5448-6737: `State::bind` (5448-6140), `root_uav` (6142-6202), `root_srv` (6204-6261), `view_shifts` (6263-6288), `heap_buffers` with its local `HeapPass` type (6290-6585), diagnostics-only `list_dropped_roots` (6587-6623), `note_views` (6625-6682), `view_keys` (6684-6733), and the doc comment of `dispatch` (6735-6737; the function itself is in [[larp-gpu - draw (dispatch and capture text)]]). No tests in this range; the related tests are in [[larp-gpu - draw (tests)]] (for example the upload-refusal and promoted-stage-cache tests).

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `State::bind` | `draw.rs:5448` | Sets heaps, root signature, PSO and every root argument for one command; returns false to drop it |
| `HostPipeline::bind_trace` use | `draw.rs:5524-5542` | Times `SetPipelineState` and logs slow binds |
| `list_ctx` | `draw.rs:5566` | Per-command tuple (heap, host heap, key, staged region, list id, live serial) hoisted across stages |
| `hoisted_epochs` | `draw.rs:5589` | (refresh key, indirect epoch, staging seq) used to validate caches |
| `promoted_srv_shifts` | `draw.rs:5699` | 2 bits per promoted SRV: the address's (bias>>2)&3, passed to the shader as `USER_PROMOTED_SRV_SHIFTS` |
| `PendingStage` / `promoted_stage_cache` | `draw.rs:5701-5736`, `6069-6079` | Per-stage cache of all promoted root arguments |
| `State::root_uav` | `draw.rs:6150` | Root UAV as a one-slot dynamic table covering the rest of the buffer; marks GPU writes for copy-back |
| `State::root_srv` | `draw.rs:6224` | GPU address for a root SRV: upload block, or refreshed host copy; alignment rules |
| `State::view_shifts` | `draw.rs:6267` | Address of the heap's raw-view shift table (`SLOT_SHIFTS`) |
| `State::heap_buffers` | `draw.rs:6301` | Once-per-frame incremental "heap pass" readying every buffer view for index-picking shaders (`SLOT_STRIDES`) |
| `HeapPass` | `draw.rs:6334-6351` | Frame stamp + mutex gate so only one recorder runs the pass per frame |
| `State::list_dropped_roots` | `draw.rs:6593` | Diagnostics text for a dropped dispatch |
| `State::note_views` / `view_keys` | `draw.rs:6640`, `6692` | Diagnostics: unordered-access hazard counting for `crate::barriers` |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `LARP_PROMOTED_STAGE_CACHE` | on (anything except `off`/`0`/`false`) | Enables reuse of a stage's promoted root arguments between draws | `draw.rs:1717-1720` via `opt_flag`, used `draw.rs:5607-5609` |
| `LARP_DROP_UNBUILT_RT` | drop on AMD, run on other vendors | Whether shaders walking console-built RT structures are dropped | `crates/larp-gpu/src/rt.rs:2316-2329`, used `draw.rs:5634` |
| `LARP_WATCH_PICKS` | unset | Diagnostics: trace picks of one program (see [[larp-gpu - draw (dispatch and capture text)]]) | `crates/larp-gpu/src/pickwatch.rs:75`, called `draw.rs:5469` |
| Per-pipeline timing (`crate::cardzones::draws_by_pipeline`) | off | GPU timing markers per pipeline instead of per target set | `crates/larp-gpu/src/cardzones.rs:130`, used `draw.rs:5458` |
| `trace.threshold_us` | from the pipeline's bind trace (another module) | Only slower `SetPipelineState` calls are logged | `draw.rs:5530` |
| `PROMOTED_STAGE_MAX_ARGS` | 24 | Max promoted args for a cacheable stage | `draw.rs:1420`, used `draw.rs:5696` |
| Stack user-data words | 64 | Above this the scratch vector is used | `draw.rs:5889` |
| `ONCE` key | `usize::MAX - 0x5e` | Per-list first-use key of the heap pass | `draw.rs:6322` |
| `SWEEP_PASSES` | 16 | Diagnostics sweep covers 1/16 of slots per pass | `draw.rs:3299`, used `draw.rs:6425` |
| Device-removed poll | every 64 slots | During the heap pass | `draw.rs:6459` |
| Debug log growth threshold | +50% views | When "buffer views picked by index" is logged | `draw.rs:6572` |

## Log messages
All `once!` messages are `warn` level and printed only the first time each site fires (`draw.rs:4106-4111`).
| Message (search text) | Meaning |
|---|---|
| `PSO bind: SetPipelineState` (info) | Setting a pipeline on the host list took at least the bind-trace threshold; includes `elapsed_us`, `prewarmed`, `blob`, `shaders`. Slow binds usually mean the driver finished compiling the PSO lazily: a stutter source |
| `draw: dropped, its tables' lists could not be made (...)` | A stage's descriptor table copies could not be built; the draw is skipped (missing geometry/effects) |
| `draw: dropped, its shader reads title memory by address and no view heap holds its views` | Raw-address shader without a usable heap |
| `draw: dropped, a stage binds promoted table SRVs without a bound view heap` | Promoted views need a view heap |
| `draw: dropped, no free dynamic descriptor slot for promoted table SRV` / `...UAV` | Host heap's dynamic region exhausted |
| `draw: dropped, no free dynamic descriptor slots for a bundle of promoted table SRVs` / `...UAVs` | Same, for a bundle |
| `draw: dropped, a stage binds a promoted sampler table without a bound sampler heap` | No sampler heap bound |
| `view heap: a shader picks buffers from one that is not set` | Strides table missing (binding skipped, draw still runs) |
| `view heap: a shader reads buffers through one that is not set` | Shifts table missing |
| `root view: a shader reads one the title did not set` | Unset root SRV/CBV: zeros |
| `root view: a shader writes through one the title did not set` | Unset root UAV: null view |
| `dispatch: dropped, its shader reads positions the host side does not have (or its structure view is not bound)` | RT position pool / instance array missing |
| `draw: dropped, a root UAV without a bound view heap` | Root UAV needs a view heap slot |
| `root SRV: not on 16 bytes, it reads zeros` | Misaligned root SRV for a shader that cannot add a bias |
| `host device: removed while buffer views of the heap were made; one of: ...` (error) | GPU device removed (crash/TDR) during the heap pass; lists the last 64 views as suspects |
| `buffer views picked by index: the sweep found a slot changed that no event had named (the first 32 are said)` (warn, diagnostics) | Incremental tracking missed a change |
| `buffer views picked by index: those of the heap made ready` (debug) | Heap pass size: slots, views, copies, MB, ms |

## Performance
- **CPU per draw.** `bind` is called for every command. The expensive parts are the descriptor table lists and the promoted view slots (other notes); here the costs are the per-stage loops, user-data assembly (an up-to-64-word stack array per stage), and the dedupe compares in `Sent`. Hoisting at `draw.rs:5553-5605` already avoids repeating epoch queries per stage.
- **Promoted stage cache** turns the promoted-argument work into a lookup plus replay when nothing changed. It is limited to read-only stages with at most 24 promoted args (`draw.rs:5688-5697`); stages with promoted UAVs always take the slow path.
- **Dedupe** (`Sent::set`) means the GPU command stream is not flooded by redundant `SetGraphicsRoot*` calls; constants send only the changed range.
- **Heap pass:** potentially the most expensive single step in the GPU layer. Fixed historically from "18 s of every frame" by gating to once per frame and making it incremental. It still holds two global mutexes (`WHOLE_PASS` and `HEAP_PICKS`) for the whole pass. A second recording thread that reaches `heap_buffers` while the pass runs blocks on `WHOLE_PASS` until it finishes (`draw.rs:6345`), then returns. On a 6-core CPU with several recording threads, this can serialize recording during that window. The pass also re-mirrors every changed slot and refreshes each copy's full covered span (from the lowest to highest picked address), which can be large uploads.
- **Video memory:** root UAVs and promoted views consume dynamic descriptor slots (`host.dynamic(1)`); running out drops draws (log above). Root views refresh to the end of the title buffer, which can upload more than the shader reads (deliberate, for correctness).
- Device-removed polling every 64 slots is cheap.

## Risks, bugs and oddities
- **Out-of-date comment on dropping unbuilt RT walkers** (`draw.rs:5631-5633`): says the dispatch is dropped and `LARP_DROP_UNBUILT_RT=0` runs it, but the default is vendor dependent (`rt.rs:2324-2329`: drop only on AMD). On NVIDIA these shaders run by default. Confidence: high.
- **Cross-list staleness in the heap pass** (`draw.rs:6326-6331`, comment): title writes between lists of one frame are seen a frame late, and the refresh batch is queued on whichever list ran the pass first. If another list of the same frame that also picks by index is submitted earlier than that list, it may read the previous frame's data (**unsure** whether submission order can invert; depends on [[larp-gpu - host (core state, copy queue and object lifetimes)]]). Confidence: low-medium.
- **Writes through index-picked UAVs are not copied back** (`draw.rs:6297-6300`, stated shortcut): shader writes through a picked UAV stay in the host copy only. Confidence: high (documented).
- **Blocking wait on `WHOLE_PASS`** (`draw.rs:6345`): a thread that arrives mid-pass waits for the whole pass even though it will then do nothing. Confidence: high that it waits; impact depends on pass length.
- **Promoted UAV stages never cached** (`draw.rs:5688`): by design, but compute-heavy passes with promoted UAVs pay the full slow path every dispatch. Confidence: high.
- **Root CBV in upload block only when 256-aligned** (`draw.rs:6028-6032`): otherwise falls back to `root_view`, which may fill scratch at submission. Correct, just slower. Confidence: high.
- **Silent continue on `root_view` `Ok(None)`** (`draw.rs:6037`): the CBV parameter is left at whatever the list had from an earlier draw (not zeroed). If the previous value belonged to another draw, the shader reads stale constants instead of zeros (**unsure** whether `root_view` ever returns `None` in practice; see `draw.rs:3824`). Confidence: low-medium.
- **Diagnostics-only `#[cfg]` behaviour change**: in diagnostics builds the promoted stage cache is turned off while any stale display is on (`draw.rs:5607`), so timing in diagnostics builds may differ from release.

## How it could be improved
1. **Do not block other recorders on the heap pass** **[stutter]** **[low-end]** - replace `lock()` in `HeapPass::begin` (`draw.rs:6345`) with `try_lock()`: a thread that finds the pass already running can proceed (its list does not need to run the pass; the refresh is queued on the running list) or wait only if correctness requires that its own list be ordered after the refresh. Impact: medium on a 6-core CPU when several lists record in parallel; effort: small-medium (must preserve the #5504 ordering guarantee).
2. **Shrink the `HEAP_PICKS` lock scope** **[stutter]** - the mutex is held through mirroring of every changed slot (`draw.rs:6369-6534`). Mirroring could be done with the picks for this heap taken out of the map and put back after. Impact: low-medium; effort: medium.
3. **Extend the promoted stage cache to stages with UAVs** **[low-end]** - UAV slots could be cached if writes are tracked by the existing `texture_writes`/epoch keys, cutting CPU per compute dispatch. Impact: medium for compute-heavy frames; effort: medium-large.
4. **Refresh only the bytes index-picking shaders can reach** **[low-end]** **[stutter]** - per copy the pass refreshes the full min-max span of picked views (`draw.rs:6544-6554`). Refreshing per-view ranges (merged) would cut CPU-to-GPU upload traffic over PCIe and copy work on the GPU. Impact: medium; effort: medium.
5. **Log a once-per-run count of dropped draws by reason** **[visual]** **[maintainability]** - `once!` hides how often each drop happens. A periodic counter per reason (like the existing `HEAP_PASS_WHY`) would show the owner which missing-geometry causes matter. Impact: low (diagnostic); effort: small.
6. **Update the `LARP_DROP_UNBUILT_RT` comment** **[maintainability]** at `draw.rs:5631-5633` to say the default is vendor dependent. Impact: low; effort: small.
7. **Zero an unbound CBV explicitly** **[stability]** **[visual]** - on `root_view` returning `Ok(None)` (`draw.rs:6037`), bind a known zero buffer instead of leaving the previous argument. Impact: low; effort: small.

## Related
- [[larp-gpu - draw (overview)]]
- [[larp-gpu - draw (root arguments, state setters and replay)]]
- [[larp-gpu - draw (promoted stage cache and placement slabs)]]
- [[larp-gpu - draw (promoted views and bundles)]]
- [[larp-gpu - draw (descriptor table building)]]
- [[larp-gpu - draw (descriptor walk bookkeeping, counters and heap picks)]]
- [[larp-gpu - draw (dispatch and capture text)]]
- [[larp-gpu - draw (draw calls, indirect and fixed-function state)]]
- [[larp-gpu - draw (tests)]]
- [[larp-gpu - rt]], [[larp-gpu - shadow]], [[larp-gpu - descriptor]], [[larp-gpu - cardzones]]
