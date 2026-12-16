---
crate: larp-gpu
files:
  - crates/larp-gpu/src/draw.rs lines 6738-7938 (of 14430)
lines: 1201
tags: [audit, audit/larp-gpu, topic/draw, topic/compute, topic/diagnostics, topic/hot-path]
aliases: [dispatch, compute dispatch, DispatchMesh, mesh shader dispatch, dispatch_mesh, 65535 groups, op_text, where_text, frame listing, device removed report, draw bytes dump, LARP_DUMP_DRAW_BYTES, LARP_WATCH_PICKS, LARP_RECORD, pass recorder hook, cells probe, sampler tables, mirror_sampler_used, ray reconstruction observe, observe_rr_dispatch, promoted cache epochs, prepare_srv_cache, prepare_cbv_cache, prepare_table_srv_cache, LARP_TWIN_VERSIONING]
---
# Compute and mesh dispatches, sampler tables, and the text that describes a command

**In one paragraph:** this part of `draw.rs` runs the title's compute dispatches and mesh-shader dispatches on the PC's GPU, mirrors the sampler descriptors a shader reads, and resets three per-list caches whenever something they depend on changes. It also contains most of the code that turns "what is this draw/dispatch doing?" into text: for the crash report when the GPU is lost ("device removed"), for the frame listing and the timing run, and for several opt-in debugging dumps (`LARP_DUMP_DRAW_BYTES`, `LARP_WATCH_PICKS`, the pass recorder `LARP_RECORD`). Most of that text code is compiled only in **diagnostics** builds; release builds keep only a short "kind + pipeline name" line. One small piece observes two specific title shaders to feed DLSS Ray Reconstruction (`crate::rr`).

## At a glance
| | |
|---|---|
| Job | Run `Dispatch`/`DispatchMesh` on the host list; mirror sampler tables; invalidate promoted-argument caches; produce descriptive text for diagnostics and crash reports |
| Runs on | Title command-list recording threads, once per dispatch / mesh dispatch; text builders run lazily (only when a report or dump asks) |
| Hot path? | `dispatch`, `dispatch_mesh`, `sampler_tables`, `prepare_*_cache` yes (per command). The text builders are diagnostics-only or lazy closures, so not in release hot paths |
| Depends on | [[larp-gpu - draw (bind)]], [[larp-gpu - draw (root arguments, state setters and replay)]] (`prepare_for`, `user_value`, `host_word`, `heap_of`, `queried`), [[larp-gpu - pipeline (title pipelines and shader translations)]], [[larp-gpu - capture]], [[larp-gpu - passrec (pass recorder)]], [[larp-gpu - pickwatch]], [[larp-gpu - rr]], [[larp-gpu - descriptor]], [[larp-gpu - shadow]], [[larp-gpu - indirect]] |
| Used by | [[larp-gpu - list]] / command recording (calls `State::dispatch`, `State::dispatch_mesh`), [[larp-gpu - draw (draw calls, indirect and fixed-function state)]] (uses `op_text`, `draw_bytes`, `cells_before/after`, `record_before`), [[larp-gpu - draw (descriptor table building)]] (calls `mirror_sampler_used`) |

## How it works

### `dispatch` - a compute dispatch (`crates/larp-gpu/src/draw.rs:6738-6833`)
1. Forgets the cached rectangle-indirect state (`rect_indirect_cache = None`) (`draw.rs:6739`).
2. **Skipped pipeline** (`crate::pipeline::is_skipped`): counted in `DROPPED`, returns (`draw.rs:6740-6745`).
3. **Console ray-tracing structure builder**: the console's own BVH builder shaders are never run (Overproof builds structures on the host in [[larp-gpu - rt]]); counted as dropped with once-only warning "ray-tracing structure builder: a stage of the console's is dispatched (its calls are not hooked), not run" (`draw.rs:6748-6757`).
4. **No host pipeline yet** (not translated/compiled): once-only warning "dispatch: dropped, no host pipeline", counted (`draw.rs:6758-6771`). In diagnostics builds, the failure is counted per path/step and the roots are listed (`list_dropped_roots`).
5. A graphics pipeline used for a dispatch: once-only warning "dispatch: dropped, with a graphics pipeline", **not** counted in `DROPPED` (`draw.rs:6772-6775`).
6. `bind(list, p, true)`; failure counts as dropped (`draw.rs:6776-6781`).
7. `observe_rr_dispatch(p)` - see below (`draw.rs:6782`).
8. If the title gave **thread** counts rather than group counts (Xbox `DispatchX` with `USE_THREAD_DIMENSIONS`), they are converted to groups with `groups_of` (`draw.rs:6783-6789`, `groups_of` at `draw.rs:11111`).
9. Text for reports: diagnostics `op_text("dispatch XxYxZ")`; release `program_text("dispatch")`; both passed as closures so the text is only built if needed (`draw.rs:6790-6793`).
10. Pass recorder hook `record_before` (diagnostics) (`draw.rs:6794-6795`).
11. `list.note_gpu_commands(...)` tells the list whether this dispatch can be ignored by depth/colour "twin" tracking: with `LARP_TWIN_VERSIONING` on (default) only replaced shaders or shaders that store to images count; otherwise any shader that stores at all counts (`draw.rs:6796-6807`).
12. The indirect epoch advances (`draw.rs:6808`), so snapshots taken before the dispatch are not reused after it.
13. **Large dispatches split**: if the pipeline has a `group_base` root constant and X exceeds `crate::indirect::PART` (D3D12's 65,535 groups-per-dimension limit), the dispatch is issued in parts, writing the base group into the root constant before each, then resetting it to 0 and forgetting the dedupe record for that parameter (`draw.rs:6809-6824`). Otherwise one `Dispatch(x, y, z)` (`draw.rs:6826`).
14. Diagnostics: `passrec::after`, `note_views`; then `inc_dispatched()` (`draw.rs:6828-6832`).

### `dispatch_mesh` - mesh-shader dispatch (`draw.rs:7613-7661`)
1. Forget rect-indirect cache; return if the quad mask says this draw is masked out (`masked_out`) (`draw.rs:7616-7619`).
2. X above 65,535 is clamped to 65,535 with a one-time warning "a mesh dispatch over 65,535 groups is cut to 65,535" (`draw.rs:7620-7628`). The title's mesh programs are one-dimensional, so the excess groups are simply **not drawn** (unlike compute, there is no split).
3. `prepare_for(list, true)` (pipeline + bind + inputs, defined in [[larp-gpu - draw (root arguments, state setters and replay)]]). If it succeeds: report text, optional byte dump, cell probe and pass record (all diagnostics), `note_gpu_work`, bump indirect epoch, then `DispatchMesh(x, 1, 1)` through the `ID3D12GraphicsCommandList7` interface (`draw.rs:7631-7654`), then `inc_drawn()`.
4. `queried(list, ran)` closes any occlusion query; failed preparation counts in `DROPPED` (`draw.rs:7655-7660`).

### Sampler tables (`draw.rs:7800-7892`)
Samplers (texture filtering settings) live in a separate sampler heap. For a stage that does not read views through Overproof's "lists", only the sampler tables are mirrored: for each `UsedResource` the code finds the table's heap (caching the bound sampler heap across entries), checks it is a sampler heap and that the slot is inside the host heap's count, and calls `host.mirror_sampler_fast(index, handle)` to copy the title's sampler record into the host heap slot (`draw.rs:7848-7880`). `mirror_sampler_used` is the same loop without the sampler-heap check, used by table building (`draw.rs:9051`). In diagnostics builds both instead call `table_entry` (`draw.rs:7753-7781`), which mirrors with full null-view reasoning and texture-level tracking, skipping entries past the host heap's end (`past_host`, `draw.rs:7786-7798`).

### Cache epochs for promoted descriptors (`draw.rs:7894-7934`)
Three small functions throw away cached promoted-descriptor results when any input they depend on changes:
- `prepare_srv_cache`: key (list id, refresh epoch, staging seq, objects-emptied count) clears the SRV GPU-address cache and the fed padding cache; a second key that also includes the indirect epoch clears the padded-SRV caches (`draw.rs:7894-7907`).
- `prepare_table_srv_cache`: key adds `stage::moved()`; when the key or the published-staging counter changes, placeholder slot lookups are cleared (allocations are kept, because earlier draws still name them); when the key changes, the table SRV slot cache is cleared (`draw.rs:7909-7923`).
- `prepare_cbv_cache`: key (list, refresh, indirect epoch, seq) clears the CBV cache and the "constant record as raw SRV" cache, because a command may have written the source (`draw.rs:7925-7934`).
Lines 7936-7938 are the doc comment of `promoted_constant_shadow`, which is documented with its body in [[larp-gpu - draw (promoted views and bundles)]].

### Ray Reconstruction observation (`observe_rr_dispatch`, `draw.rs:7733-7748`)
When `crate::rr::ready()` (DLSS Ray Reconstruction is set up), every compute dispatch checks the pipeline's stage hashes against two hard-coded title shader hashes:
- `71883e40620a567a`: reads 120 dwords (480 bytes) from the view at table slot 1, dword 152 (`probe_view_words`, `draw.rs:7671-7714`) and passes them to `crate::rr::note_view` (likely camera/view constants for RR, **unsure**).
- `63381c3250b287fa`: finds the texture at table slot 1, dword 56 (`resolve_table_resource`, `draw.rs:7716-7731`) and passes it to `crate::rr::note_hit_distance` (the ray hit-distance texture RR needs).
`probe_view_words` supports constant views, placed buffer views (decoding size and address from raw descriptor words; `resource[0] == 1` means buffer) and other buffer views; it reads title memory with `crate::host::read_into` and returns empty on any bounds failure.

### Text describing a command
- `program_text` (release builds, `draw.rs:7255-7264`): "kind pipeline-name", kept per command for the device-removed report.
- `op_text` (diagnostics, `draw.rs:7266-7338`): pipeline name; for draws the render targets (address, size, format), depth, pipeline state, first scissor and viewport (added because the title draws "portal" views under a scissor); per stage every user-data word with what the heap holds at that index, each root view's title and host address; table reads; buffer placements. In a timing run, the slowest programs get a full `where_text` note (`crate::copystat`).
- `where_text` (diagnostics, `draw.rs:7408-7534`): everything a command binds for the timing run's "slowest programs" report: per stage whether it stores, root views with host copy range, placement and heap kind, table views (buffers, constants, textures with dimensions/mips/format/heap), vertex and index buffers, targets and depth.
- `placements` (diagnostics, `draw.rs:7536-7611`): de-duplicated list of where the memory a command reads lives ("dir-pc", "dir-card", "faults-pc", "strides-pc", each copy's placement, "up" for constants), for the timing run's per-placement totals.
- `strides_heap` (diagnostics, `draw.rs:7395-7406`): heap kind of the strides table.

### Opt-in debugging dumps (diagnostics builds)
- **Pass recorder** (`record_before` / `record_views`, `draw.rs:6835-6885`): when `crate::passrec::on()` (`LARP_RECORD`), before a command it gives [[larp-gpu - passrec (pass recorder)]] the pipeline, targets, depth (and whether depth is writable) and the list of views each stage's tables name, including entries picked by a root constant (`byte_offset + constant << shift`, divided by 32), limited to entries below `LIST_MOST`.
- **Cell probes** (`cells_before` / `cells_after`, `draw.rs:6887-6914`): in frames whose targets are dumped, reads a grid of pixels from the first render target before and after the draw (reusing the "after" of the previous draw on the same list and target) for `frame-<n>-cells.txt`.
- **Draw bytes** (`draw_bytes` / `bytes_of`, `draw.rs:6916-7253`): with `LARP_DUMP_DRAW_BYTES`, for stages whose hash matches, lists each view the program reads with its title address and where the host holds its bytes: root CBV/SRV/UAV (upload block, host copy, or "filled from title memory into list scratch at submission" for unaligned constants), table views, user-data heap slots. "Follows" let the user chase pointers: read a word from one view, shift/mask/scale it, and dump bytes of a target view at that offset, or a heap slot it names; limited by `crate::capture::BYTES_SLOT` (2048) per view and `FOLLOW_MOST` per follow, in 128-byte pieces. For dispatches only the indirect arguments are read.
- **Watch picks** (`watch_picks`, `draw.rs:7340-7393`): with `LARP_WATCH_PICKS`, for the watched program, reads the pick indices at given offsets in a table, reports when the host heap slot they name changes, and prints four floats of its constants (comment mentions "the glass").

## File by file
- `crates/larp-gpu/src/draw.rs` lines 6738-7938: `State::dispatch` (6738-6833), diagnostics `record_before` (6835-6848), `record_views` (6850-6885), `cells_before` (6887-6902), `cells_after` (6904-6914), `draw_bytes` (6916-6948), `bytes_of` (6950-7253), release `program_text` (7255-7264), diagnostics `op_text` (7266-7338), `watch_picks` (7340-7393), `strides_heap` (7395-7406), `where_text` (7408-7534), `placements` (7536-7611), `dispatch_mesh` (7613-7661), `roots_ref` (7663-7669), `probe_view_words` (7671-7714), `resolve_table_resource` (7716-7731), `observe_rr_dispatch` (7733-7748), `table_entry` (7749-7781), `past_host` (7783-7798), `mirror_sampler_used` (7800-7840), `sampler_tables` (7842-7892), `prepare_srv_cache` (7894-7907), `prepare_table_srv_cache` (7909-7923), `prepare_cbv_cache` (7925-7934), and the doc comment of `promoted_constant_shadow` (7936-7938). No tests in this range; see [[larp-gpu - draw (tests)]] (e.g. `promoted_cbv_scratch_expires_on_indirect_epoch_change`).

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `State::dispatch` | `draw.rs:6738` | Compute dispatch: drop checks, bind, thread-to-group conversion, split over 65,535 groups, `Dispatch` |
| `State::dispatch_mesh` | `draw.rs:7615` | Mesh dispatch, clamps X to 65,535, `DispatchMesh(x,1,1)` |
| `State::roots_ref` | `draw.rs:7663` | Graphics or compute root arguments as the title set them |
| `State::probe_view_words` | `draw.rs:7671` | Reads N dwords of title memory behind a table view |
| `State::resolve_table_resource` | `draw.rs:7716` | Texture resource behind a table view |
| `State::observe_rr_dispatch` | `draw.rs:7733` | Feeds two hard-coded title shaders' inputs to DLSS Ray Reconstruction |
| `State::table_entry` / `past_host` | `draw.rs:7753`, `7786` | Diagnostics mirroring of one table entry |
| `State::mirror_sampler_used` | `draw.rs:7805` | Mirror sampler records used by a stage (called from table building) |
| `State::sampler_tables` | `draw.rs:7842` | Mirror sampler tables for stages without lists |
| `prepare_srv_cache` / `prepare_table_srv_cache` / `prepare_cbv_cache` | `draw.rs:7894`, `7909`, `7927` | Epoch-keyed invalidation of promoted descriptor caches |
| `program_text` / `op_text` / `where_text` / `placements` | `draw.rs:7259`, `7271`, `7419`, `7544` | Command descriptions for crash/timing reports |
| `record_before` / `record_views` | `draw.rs:6840`, `6856` | Pass recorder input |
| `cells_before` / `cells_after` | `draw.rs:6892`, `6907` | Pixel-grid probes around a draw |
| `draw_bytes` / `bytes_of` | `draw.rs:6925`, `6957` | `LARP_DUMP_DRAW_BYTES` dump |
| `watch_picks` | `draw.rs:7345` | `LARP_WATCH_PICKS` trace |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `LARP_TWIN_VERSIONING` | on | Buffer-only compute dispatches do not invalidate depth/colour twins | `crates/larp-gpu/src/host.rs:18557-18560`, used `draw.rs:6799` |
| `LARP_RECORD` | unset (off) | Pass recorder (diagnostics) | `crates/larp-gpu/src/passrec.rs:109`, used via `passrec::on()` `draw.rs:6841` |
| `LARP_DUMP_DRAW_BYTES` | unset | Dump bytes of views of named programs (diagnostics) | `crates/larp-gpu/src/capture.rs:579`, used `draw.rs:6926` |
| `LARP_WATCH_PICKS` | unset | Trace heap picks of one program (diagnostics) | `crates/larp-gpu/src/pickwatch.rs:75`, used `draw.rs:7347` |
| Timing run (`crate::host::timing_run`) | off | Adds `where_text` for slowest programs | `crates/larp-gpu/src/host.rs:3555`, used `draw.rs:7332` |
| `crate::indirect::PART` | 65,535 (`D3D12_CS_DISPATCH_MAX_THREAD_GROUPS_PER_DIMENSION`) | Dispatch split size | `crates/larp-gpu/src/indirect.rs:568`, used `draw.rs:6810` |
| Mesh group clamp | 65,535 | Mesh X clamp | `draw.rs:7622` |
| `crate::capture::BYTES_SLOT` | 2048 bytes | Max bytes dumped per view | `crates/larp-gpu/src/capture.rs:693`, used `draw.rs:7102` |
| Dump piece size | 128 bytes | Follows are dumped in 128-byte pieces | `draw.rs:7111` |
| `LIST_MOST` | 16,384 entries | Upper bound of table entries recorded | `draw.rs:2827`, used `draw.rs:6877` |
| RR shader hashes | `71883e40620a567a`, `63381c3250b287fa` | Which dispatches feed Ray Reconstruction | `draw.rs:7737`, `7743` |

## Log messages
| Message (search text) | Meaning |
|---|---|
| `ray-tracing structure builder: a stage of the console's is dispatched (its calls are not hooked), not run` (warn, once) | The console's BVH builder was dispatched directly; skipped |
| `dispatch: dropped, no host pipeline` (warn, once) | A compute pipeline was not ready (still compiling or failed); the dispatch is skipped |
| `dispatch: dropped, with a graphics pipeline` (warn, once) | Title bug or mis-tracking; skipped |
| `a mesh dispatch over 65,535 groups is cut to 65,535` (warn, once) | Mesh draw truncated: some geometry may be missing |

## Performance
- `dispatch` is light around `bind`; the expensive part is `bind` itself ([[larp-gpu - draw (bind)]]). Text is built lazily through closures (`note_program`, `note_op`), so release builds pay only a closure capture.
- `observe_rr_dispatch` runs for **every** compute dispatch once RR is ready, comparing each stage hash string with two constants (`draw.rs:7737`, `7743`). String compares per dispatch are cheap but not free; on a match it reads 480 bytes of title memory.
- `sampler_tables` loops over every sampler entry used each draw and calls `mirror_sampler_fast`; the bound-sampler-heap cache avoids repeated heap lookups.
- The `prepare_*_cache` functions clear `HashMap`-like caches on epoch changes; frequent epoch changes (every draw that writes buffers bumps the indirect epoch) reduce hit rates.
- Diagnostics-only functions (`bytes_of`, `where_text`, `op_text`) allocate many `String`s; they are not in release builds.

## Risks, bugs and oddities
- **Mesh dispatches above 65,535 groups lose geometry** (`draw.rs:7622-7628`): compute dispatches are split, mesh dispatches are clamped. If the title ever exceeds this, geometry silently disappears (one warning). A split with a group-base constant like compute would fix it, if mesh pipelines had one. Confidence: high that it truncates; low that the title hits it often.
- **Hard-coded title shader hashes for Ray Reconstruction** (`draw.rs:7737-7746`): a title patch that changes these shaders silently disables RR input capture (no log in this code). Magic offsets (slot 1, dword 152 and 56, 120 words) are equally fragile. Confidence: high.
- **Graphics-pipeline dispatch not counted as dropped** (`draw.rs:6772-6775`): unlike the other drop paths, `DROPPED` is not incremented, so drop statistics under-count. Confidence: high, impact low.
- **`mirror_sampler_used` does not check the heap is a sampler heap** (`draw.rs:7815-7829`) while `sampler_tables` does (`draw.rs:7861`, `7871`). Callers pass sampler-only `used` lists (**unsure**), so probably harmless. Confidence: low.
- **Duplicated release/diagnostics code** in `mirror_sampler_used` and `sampler_tables` (`draw.rs:7806-7833`, `7848-7881`): two near-identical loops with an early `return` inside `#[cfg]` blocks; easy to fix one and not the other. Confidence: high (maintainability).

## How it could be improved
1. **Skip the RR hash compares unless RR is actually enabled for this frame, and precompute a per-pipeline flag** **[low-end]** - store "this pipeline is an RR source" on `HostPipeline` when it is created instead of comparing strings at every dispatch (`draw.rs:7737`, `7743`). Impact: low; effort: small.
2. **Log when the RR source shaders are never seen** **[visual]** **[stability]** - if RR is ready but neither hash appears for N frames, warn once; this would catch title patches that break RR input (which could explain grainy RR or wasted 11-17 ms of RR cost with bad inputs). Impact: medium for diagnosability; effort: small.
3. **Split mesh dispatches over 65,535 groups** **[visual]** - mirror the compute split (`draw.rs:6809-6824`) using a group-base user constant in translated mesh shaders. Impact: low-medium (only if the title exceeds it); effort: medium (needs translator support).
4. **Merge the two sampler mirroring loops** **[maintainability]** into one helper with a `check_sampler_heap` flag. Impact: low; effort: small.
5. **Count graphics-pipeline dispatches in `DROPPED`** **[maintainability]** for accurate drop stats. Impact: low; effort: small.

## Related
- [[larp-gpu - draw (overview)]]
- [[larp-gpu - draw (bind)]]
- [[larp-gpu - draw (draw calls, indirect and fixed-function state)]]
- [[larp-gpu - draw (root arguments, state setters and replay)]]
- [[larp-gpu - draw (promoted views and bundles)]]
- [[larp-gpu - draw (descriptor table building)]]
- [[larp-gpu - draw (tests)]]
- [[larp-gpu - passrec (pass recorder)]], [[larp-gpu - capture]], [[larp-gpu - pickwatch]], [[larp-gpu - rr]], [[larp-gpu - indirect]]
