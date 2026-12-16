---
crate: larp-gpu
files:
  - crates/larp-gpu/src/draw.rs lines 3917-5447 (of 14430)
lines: 1531
tags: [audit, audit/larp-gpu, topic/draw, topic/root-arguments, topic/render-targets, topic/fixed-function-state]
aliases: [Sent, Had, root argument dedup, SetGraphicsRoot32BitConstants, once macro, root_uav_slot, GraphicsBindMarker, VPSOBND1, State::clear, State::reset, upload_block, upload_view, set_topology, triangle fan, quads, line loop, quad sample mask, set_quad_mask, quad_pipeline, set_heaps, set_table, set_table_noted, set_view, set_constants, set_vertex_buffers, set_index_buffer, set_targets, render targets, OMSetRenderTargets, viewports, scissors, blend factor, stencil ref, depth bounds, replay, after_foreign, flush_replay, list cut, user_value, host_word, USER_VIEW_ADDRESS, memory_ready, direct_pipeline, prepare_for, prepare_with, input_buffers, vertex buffers, index buffer, targets_used, check_targets]
---
# Root arguments, state setters and replay (draw.rs part 4)

**In one paragraph:** The game records its drawing commands into console-style command lists. Each command list has a `State` (defined in [[larp-gpu - draw (state, statistics and shadow lookup)]]) that remembers what the game set: the pipeline (a PSO, the bundle of shaders and settings the GPU needs before it can draw), descriptor heaps, root arguments (small values and addresses handed straight to shaders), vertex and index buffers, render targets, viewports and so on. This slice of `draw.rs` contains the **setters** the translated command stream calls to update that state, the code that **avoids sending the PC driver the same value twice** (`Sent`), the **lazy replay** of fixed-function state when a host command list is split or after DLSS recorded into it, the values the layer computes for translated shaders (`user_value`, `host_word`), and the **per-draw preparation** that binds the pipeline, vertex/index buffers and render target usage before a draw is recorded.

## At a glance
| | |
|---|---|
| Job | Store what the title sets on a list; mirror it onto the host D3D12 command list only when it changes; prepare each direct draw |
| Runs on | The list-recording worker threads; every setter call and every draw |
| Hot path? | Yes. `Sent::set`/`Sent::constants`, `set_*`, `input_buffers`, `targets_used` and `prepare_with` run per draw |
| Depends on | [[larp-gpu - host (core state, copy queue and object lifetimes)]] (`HostList`, scratch, `defer_fill`, `uses_key`), [[larp-gpu - pipeline (title pipelines and shader translations)]] (`host_pipeline`, `quad_pipeline`, `is_skipped`), [[larp-gpu - descriptor]] (`rtv_record`, `dsv_record`, heaps), [[larp-gpu - shadow]], [[larp-gpu - memory]], [[larp-gpu - rr]] (G-buffer detection for Ray Reconstruction), [[larp-gpu - primitive]] |
| Used by | `list.rs` / list translation (calls the `pub(crate)` setters), [[larp-gpu - draw (bind)]], [[larp-gpu - draw (draw calls, indirect and fixed-function state)]], `crate::rt`, `crate::dlss` (`host_compute_lost`, `after_foreign`), `crate::list::cut` (`replay`) |

## How it works

### 1. Not resending root arguments (`Arg`, `Had`, `Sent`)
D3D12 "root arguments" are the per-draw values bound to the root signature (the layout of shader inputs): root views (a buffer address), descriptor tables (a handle into a heap) and root constants (raw 32-bit numbers). The code notes that vkd3d-proton (the D3D12-on-Vulkan layer some setups use) and drivers mark a parameter dirty on every set, equal or not (`draw.rs:3976-3982`), so skipping equal sets saves driver work.
- `Arg` (`draw.rs:3917-3923`): Srv, Cbv, Uav, Table, Constants.
- `Had` (`draw.rs:3928-3972`): what the host list currently has at one root parameter: kind, a view address or table handle, and up to 32 constant dwords inline (`HAD_INLINE_WORDS = 32`, `draw.rs:3925`) with a `Vec` overflow for larger blocks.
- `Sent` (`draw.rs:3990-4104`) keeps `Had`s for graphics and compute. `begin` forgets everything when a root signature is set (`draw.rs:3997-3999`); `forget` drops one parameter (`draw.rs:4001-4005`).
- `Sent::set` (`draw.rs:4024-4049`) skips the call when kind and value match; otherwise calls `SetGraphics/ComputeRootShaderResourceView`, `...ConstantBufferView`, `...UnorderedAccessView` or `...DescriptorTable`. It counts same/different in `crate::tablefill` stats (`RootTablesSame`, `RootViewsSame`, `RootTables`, `RootViews`).
- `Sent::constants` (`draw.rs:4058-4103`) compares the new block to the old one, and when only part changed sends only the changed span from the first to the last differing dword (`SetGraphicsRoot32BitConstants(param, span, ..., lo)`, `draw.rs:4072-4087`). Equal blocks are skipped (`RootConstantsSame`).

### 2. One-time warnings (`once!`)
`once!` (`draw.rs:4106-4111`) wraps `tracing::warn!` in a per-call-site `std::sync::Once`, so each warning appears at most once per run. Used for most of the messages listed below.

### 3. Root UAV slots (`root_uav_slot`)
`root_uav_slot` (`draw.rs:4116-4149`) gives a root UAV (a writeable buffer view bound at root level) a dynamic descriptor slot, cached per (heap, address). It looks the copy up first: a refused upload returns `None` and leaves the cache entry empty so the next draw retries (`draw.rs:4127-4130`); a copy whose host buffer lacks `ALLOW_UNORDERED_ACCESS` is treated as missing, warns once, and gets a null view (`draw.rs:4133-4140`). Diagnostics builds count null views by reason (`draw.rs:4142-4147`).

### 4. Helpers
- `set` (`draw.rs:4151-4157`): put a `Root` into a growable vector of root slots.
- `same_target_views` (`draw.rs:4161-4170`): whether a new render target binding names the same recorded views as before. It also requires the previous handle count to equal the views count, because a missing record compacts the view list and a shorter binding must still be published in full to the Ray Reconstruction G-buffer probe (`draw.rs:4159-4160`).

### 5. Crash marker for PSO binds (`GraphicsBindMarker`, `trace_graphics_bind`)
When graphics PSO bind tracing is active, `trace_graphics_bind` (`draw.rs:4196-4226`) places a fixed-layout `#[repr(C)]` record tagged `VPSOBND1` on the stack (`draw.rs:4177-4191`) with the shader blob name, list, PSO and root signature pointers and flags, times the `SetPipelineState` call (`trace.measure`), then wipes the tag. If the driver crashes inside the call, a minidump's stack still shows which PSO was being bound. It is `#[inline(never)]` so the untraced path pays nothing.

### 6. Resetting a state (`reset`, `clear`)
- `reset(pipeline)` (`draw.rs:4229-4232`) = `clear` plus the initial pipeline.
- `clear` (`draw.rs:4240-4436`) destructures every field of `State` (so adding a field without handling it fails to compile) and resets it while keeping container capacity (`crate::host::Reuse`). Order matters: dynamic descriptor slots are released first (`crate::descriptor::release_dynamic`, `draw.rs:4334-4336`), then fields in declaration order. Persistent table lists go back to the `built_pool` (`draw.rs:4382-4389`), `pending_replay` is set to true (`draw.rs:4351`), and the promoted stage cache is invalidated (`draw.rs:4435`).

### 7. Keeping COM objects alive (`flush_kept`, `keep_unk`)
`keep_unk` (`draw.rs:4447-4457`) makes sure a COM object (PSO, root signature) used by the list is kept alive until the list finishes on the GPU; the first time per id it is buffered in `kept_unk` (same list) or handed directly to `list.keep`. `flush_kept` (`draw.rs:4440-4444`) moves the buffered holds into the list under one lock before the list is checked or closed.

### 8. Upload blocks (`upload_block`, `upload_view*`)
A list can hand the title blocks of upload memory (`list.rs` `allocate_upload`). `upload_block` records each block (`draw.rs:4461-4465`). When a root view points into one, `upload_view` / `upload_view_left` / `upload_view_resource` (`draw.rs:4475-4525`) reserve host scratch memory for the **whole block** the first time, schedule a fill from title memory at submission (`StepFrom::FillUpload`), and return the offset/GPU address (and bytes left, or the buffer) inside it. `in_upload_block` (`draw.rs:4468-4470`) is the lookup. Diagnostics count views and bytes (`UPLOAD_VIEWS`).

### 9. Topology (`set_topology`, `apply_topology`)
`set_topology` (`draw.rs:4529-4537`) records the title's primitive topology; if a replay is pending it defers. `apply_topology` (`draw.rs:4539-4557`) maps console-only topologies to a host one: rectangle lists (`RECTANGLES`) become triangle lists (value 4; the rectangle's fourth corner is made by a geometry stage or on the CPU, [[larp-gpu - primitive]]); triangle fans, line loops, quads and quad strips also become **triangle lists** with a once-only warning. It skips the D3D12 call when unchanged.

### 10. Pipeline and quad sample mask
- `set_pipeline` (`draw.rs:4559-4569`) records the pipeline and clears any quad mask (a pipeline set restores its own sample mask).
- `set_quad_mask` (`draw.rs:4577-4589`): the console's per-2x2-pixel-quad sample mask (16 bits per pixel of the quad, four pixels). Diagnostics count sets and values.
- `quad_class` / `quad_class_of` (`draw.rs:4592-4618`) classify the mask against the pipeline's sample count and mask: `Quad::Whole` (no effect) or `Quad::Pixels(bits, partial)`; cached per pipeline pointer until the mask or pipeline changes.
- `masked_out` / `masked_out_with` (`draw.rs:4623-4643`): a draw whose mask enables no pixel and whose first shader stage stores nothing is skipped entirely (`skip_masked_draw`).
- `quad_pipeline` (`draw.rs:4650-4679`): when the mask leaves out pixels, use the pipeline's "quad variant" (a pixel shader that discards by the mask, built on first use by [[larp-gpu - pipeline (title pipelines and shader translations)]]), and pass the pixel bits to the shader via `quad_bits` (`USER_QUAD_MASK`). While the variant is still being built, the draw runs **whole**, as if there were no mask (`draw.rs:4673-4677`).
- `quad_used` (`draw.rs:4683-4687`, diagnostics).

### 11. Heaps, tables, views and constants
- `set_heaps` (`draw.rs:4689-4697`): slot 0 = view (CBV/SRV/UAV) heap, slot 1 = sampler heap.
- `roots` (`draw.rs:4699-4705`): graphics or compute root vector.
- `set_table` / `set_table_noted` (`draw.rs:4716-4745`): binds a descriptor table at a root slot. If the thread just filled that table ("transient", `crate::tablefill::noted`), the slot gets the fill's layout and the **promoted stage cache's generation is bumped** (a ring refill may overwrite a table still bound elsewhere, `draw.rs:4736-4738`); otherwise if the handle changed or nothing described the slot, it looks up `tablefill::unfilled`. In both cases a previously built list is kept as `prior` so it can be reused (`draw.rs:4735`, `4741`).
- `set_view` (`draw.rs:4747-4749`): root view address and size. `set_constants` (`draw.rs:4751-4764`): writes `values` at `offset` into the slot's constants, growing it.

### 12. Vertex and index buffers
`set_vertex_buffers` / `clear_vertex_buffers` (`draw.rs:4766-4793`) update up to 32 slots and clear the "already recorded" key `input_vertex` only if something changed; `set_index_buffer` (`draw.rs:4795-4801`) likewise for `input_index`.

### 13. Render targets (`set_targets`, `targets_viewed`, `targets_name`)
- `set_targets` (`draw.rs:4804-4840`) resolves the depth handle to its recorded view and checks whether the binding is the same as before; if so it only stores the handles. Otherwise it resolves each colour target's recorded view (warning once for a handle with no record, which is then **left out**), notes depth textures that also allow unordered access (`DEPTH_UNORDERED`), and applies now or defers if a replay is pending.
- `targets_viewed` (`draw.rs:4844-4915`) makes host RTVs/DSV (render target and depth views) and calls `OMSetRenderTargets`. A target without a host copy still gets a typed null RTV so later targets keep their slot numbers (`draw.rs:4861-4873`). It computes the depth layout (`depth_state`), reports the binding to the Ray Reconstruction G-buffer detector (`crate::rr::gbuffer::bound`, flagged incomplete if slots shifted, `draw.rs:4898-4903`) and builds `targets_key`, a hash of the bound textures.
- `targets_name` (`draw.rs:4920-4933`): a label like "draws 1920x1080, 3 targets and depth" for GPU timing zones ([[larp-gpu - cardzones]]).

### 14. Fixed-function state (`set_viewports`, `set_scissors`, `set_blend_factor`, `set_stencil_ref`, `set_depth_bounds`)
Each (`draw.rs:4938-4990`) skips the call when the value is bit-identical to what is bound, stores it, and calls the free functions `crate::draw::viewports` etc. ([[larp-gpu - draw (draw calls, indirect and fixed-function state)]]) unless a replay is pending.

### 15. Replay after a list cut or foreign recording
- `host_compute_lost` (`draw.rs:4994-4997`): the layer's own compute work (ray tracing, `crate::rt`) changed the compute root signature/pipeline; the next dispatch rebinds.
- `replay` (`draw.rs:5005-5014`): the title's list was cut into a new host list (at a wait on a memory value, `crate::list::cut`). It starts a new GPU timing zone, increments `part`, clears the placement slab and promoted stage cache, forgets upload-block copies (they are refilled in the new list), and marks replay needed.
- `after_foreign` (`draw.rs:5021-5023`): NGX/DLSS recorded into the list ([[larp-gpu - dlss]]); same, plus `dirty_targets`.
- `mark_replay_needed` (`draw.rs:5027-5037`) invalidates the host pipeline, root signatures, heaps, inputs and topology and sets `pending_replay`.
- `flush_replay` (`draw.rs:5041-5072`) runs just before a graphics draw or mesh dispatch: topology, targets (or clears foreign targets if the title set none), viewports, scissors, blend factor, stencil reference and depth bounds. Compute-only and empty list parts pay nothing.

### 16. Values the layer computes for translated shaders
- `user_value` (`draw.rs:5076-5102`): what a translated shader reads as "user data" for a root slot: a table's **byte offset in its heap**, or a constant dword. A table outside the bound heaps reads 0 (warning once); an unset argument reads 0 (warning once).
- `structure_view_address` (`draw.rs:5106-5111`): title address of a ray-tracing structure named by a table entry.
- `host_word` (`draw.rs:5115-5181`): layer-computed dwords: `USER_GROUP_BASE` and `USER_ZERO` are 0; `USER_QUAD_MASK` is `quad_bits`; `USER_MEMORY_BASE` from `memory_ready`; `USER_VIEW_BIAS` via `view_bias`; ray-query structure sites read 0; `USER_VIEW_ADDRESS` (+1 for the high half) is the title address of a buffer view (or structure view) in a table. Unknown kinds read 0 with a once warning.
- `memory_ready` (`draw.rs:5186-5211`): for shaders that read title memory by address ([[larp-gpu - memory]]); gathers the root view addresses and constants (reusing scratch vectors) and asks `crate::memory::ready`.
- `heap_of` (`draw.rs:5214-5220`): which bound heap holds a handle.

### 17. Preparing a direct draw
- `direct_pipeline` (`draw.rs:5224-5240`): returns `None` (the draw is **dropped**) if the pipeline is marked skipped, if its host PSO is **not ready yet** (`pipeline::host_pipeline` returns `None` while it is still being built, see `pipeline.rs:956-964`), or if the pipeline kind does not match (compute pipeline for a draw, mesh vs non-mesh).
- `prepare_for` (`draw.rs:5244-5254`) and `prepare_with` (`draw.rs:5258-5289`): warn if a rectangle pipeline is drawn with another topology, choose the quad variant, call `bind` ([[larp-gpu - draw (bind)]]), then `input_buffers`, then `targets_used`. Diagnostics builds hash the targets for barrier checks.
- `input_buffers` (`draw.rs:5298-5377`): vertex buffers the input layout reads (`slots` bitmask) and, for indexed draws, the index buffer. The "already recorded" key is (list refresh key, global staged-descriptor sequence `descriptor::stage::seq`, frame number, slots) (`draw.rs:5301-5305`). If it still stands, the draw only notes use of the existing copies (release builds only for copies that were uploaded). Otherwise it looks up each buffer's host copy, refreshes it, and calls `IASetVertexBuffers` / `IASetIndexBuffer`. A vertex buffer without a copy is left as an empty view and the key is not stored, so the next draw tries again (`draw.rs:5336-5339`, `5354-5356`); a refused upload or an index buffer without a copy **drops the draw** (`draw.rs:5333-5335`, `5362-5364`).
- `targets_used` (`draw.rs:5383-5405`): tells the list the targets are used as render targets and depth in its layout (`crate::list::uses`), unless nothing changed since the last note (`uses_key`). Diagnostics builds verify the skip with `check_targets` (`draw.rs:5411-5439`).
- Lines 5441-5447 are the doc comment of `bind`, whose body is in [[larp-gpu - draw (bind)]].

## File by file
- `crates/larp-gpu/src/draw.rs` lines 3917-5447: the root-argument de-duplication (`Arg`, `Had`, `Sent`), the `once!` macro, `root_uav_slot`, `set`, `same_target_views`, the crash marker for PSO binds, and the first `impl State` block: reset/clear, COM holds, upload blocks, topology, pipeline and quad mask, heaps/tables/views/constants, vertex/index buffers, render targets, fixed-function setters, replay, user data, memory readiness, and direct draw preparation (pipeline, input buffers, target usage). No tests in this range; related tests (`fixed_function_state_equality_checks_exact_bits`, `state_clear_and_replay_flags_behave_consistently`, `set_table_noted_preserves_prior_and_resets_clears_slab_and_views`, `graphics_bind_marker_matches_the_dump_layout`, `complete_binding_after_a_missing_target_must_refresh_the_gbuffer`, `upload_refusal_leaves_root_uav_vacant_and_an_ordinary_null_cached`) are in [[larp-gpu - draw (tests)]].

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `Arg`, `Had`, `HAD_INLINE_WORDS` | `draw.rs:3917-3972` | Per-parameter record of what the host list has |
| `Sent::set` | `draw.rs:4024` | Set a root view or table only if it changed |
| `Sent::constants` | `draw.rs:4058` | Set root constants, only the changed span |
| `once!` | `draw.rs:4106` | Warn once per call site |
| `root_uav_slot` | `draw.rs:4116` | Cached dynamic slot for a root UAV; null if not writable |
| `same_target_views` | `draw.rs:4161` | Is a target binding unchanged |
| `GraphicsBindMarker`, `trace_graphics_bind` | `draw.rs:4177-4226` | Crash forensics around a PSO bind |
| `State::clear` / `reset` | `draw.rs:4229-4436` | Reset a list state keeping capacity |
| `flush_kept`, `keep_unk` | `draw.rs:4440-4457` | Keep COM objects alive for the list |
| `upload_block`, `upload_view`, `upload_view_left`, `upload_view_resource` | `draw.rs:4461-4525` | Root views into list upload blocks |
| `set_topology`, `apply_topology` | `draw.rs:4529-4557` | Topology, console types mapped to triangle list |
| `set_pipeline`, `set_quad_mask`, `quad_class`, `masked_out`, `quad_pipeline` | `draw.rs:4559-4679` | Pipeline and quad sample mask handling |
| `set_heaps`, `set_table`, `set_table_noted`, `set_view`, `set_constants` | `draw.rs:4689-4764` | Root argument setters |
| `set_vertex_buffers`, `clear_vertex_buffers`, `set_index_buffer` | `draw.rs:4766-4801` | Input buffer setters |
| `set_targets`, `targets_viewed`, `targets_name` | `draw.rs:4804-4933` | Render target binding |
| `set_viewports` ... `set_depth_bounds` | `draw.rs:4938-4990` | Fixed-function state, deduplicated |
| `host_compute_lost`, `replay`, `after_foreign`, `mark_replay_needed`, `flush_replay` | `draw.rs:4994-5072` | Lazy state replay after cuts and DLSS |
| `user_value`, `structure_view_address`, `host_word` | `draw.rs:5076-5181` | User-data dwords for translated shaders |
| `memory_ready`, `heap_of` | `draw.rs:5186-5220` | Address-reading shaders; heap lookup |
| `direct_pipeline`, `prepare_for`, `prepare_with` | `draw.rs:5224-5289` | Per-draw preparation |
| `input_buffers` | `draw.rs:5298` | Vertex/index buffer binding with re-use key |
| `targets_used`, `check_targets` | `draw.rs:5383-5439` | Note target layouts for the list's barriers |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| (no environment variables or settings.ini keys are read in this range) | | | |
| `HAD_INLINE_WORDS` | 32 | Root constant dwords stored inline per parameter | `draw.rs:3925` |
| Vertex buffer slots | 32 | Max vertex buffer slots tracked | `draw.rs:4341`, `5323` |
| `check_targets` warnings | first 16 | Diagnostics only | `draw.rs:5428` |
| `diagnostics` cargo feature | off in release | Enables counters, `check_targets`, barrier hashing | throughout |

## Log messages
All but the last are `warn` level and appear **once per run** (`once!`).
- `root UAV: of a buffer whose host copy shaders cannot write` (`draw.rs:4136`): a root UAV points at memory whose host copy is not writable; the shader gets a null view and its writes are lost.
- `topology: a console topology is drawn as a triangle list` (`draw.rs:4543`, with the topology number): triangle fan (6), line loop (18), quads (19) or quad strip (20) is drawn as a plain triangle list; shapes may be wrong.
- `render target: no recorded view` (`draw.rs:4825`, with the handle): a render target handle has no recorded view; it is left out of the binding.
- `descriptor table: outside the bound heaps, read as 0` (`draw.rs:5083`).
- `root argument: a shader reads one the title did not set, it reads 0` (`draw.rs:5097`).
- `host value: a shader reads one this build does not know, it reads 0` (`draw.rs:5155`).
- `buffer view address: a shader takes it of a view that is not there, it reads 0` (`draw.rs:5174`).
- `draw: a draw or mesh dispatch with another kind of pipeline is dropped` (`draw.rs:5236`).
- `rectangle pipeline: drawn with another topology` (`draw.rs:5267`).
- `bind path check: a draw skipped the note of its targets with a target last used otherwise (the first 16 are said)` (`draw.rs:5434`, diagnostics builds only).

## Performance
- **Root argument de-duplication** (`Sent`) saves driver calls and driver-side dirty work per draw. Partial constant updates reduce bytes sent. Cost: a small compare per argument. `Had` is about 170 bytes per parameter (128 inline bytes), fine.
- **Fixed-function de-duplication** and **lazy replay** avoid re-sending viewports/scissors/targets after list cuts; compute-only parts pay nothing.
- **`input_buffers` key includes the global `descriptor::stage::seq` and the frame number** (`draw.rs:5301-5303`). Any staged-descriptor change anywhere (any thread, any heap) invalidates every list's recorded vertex/index buffers, so the next draw redoes the shadow lookups, refreshes and `IASetVertexBuffers`. In a busy open world this probably happens often **(unsure how often; the diagnostics `input_report` line measures it)**. CPU cost, not GPU.
- **Upload blocks** are copied whole at submission and again in every list part after a cut (`draw.rs:4477-4480`, `5010-5012`). Large blocks with small use waste upload bandwidth.
- **Quad mask variant**: the first time a masked pipeline is seen, the variant PSO is built in the background and the draw runs whole meanwhile (no hitch, but briefly wrong pixels).
- **Dropped draws while PSOs build** (`direct_pipeline`): avoids stalls (no hitch) at the price of missing objects for a few frames, which is one source of the **pop-in** the owner sees while driving. See [[larp-gpu - pipeline (title pipelines and shader translations)]] for build/caching.
- `set_table_noted` bumps the promoted stage cache generation on every transient table fill (`draw.rs:4738`), which can lower that cache's hit rate in heavy scenes **(unsure of the size of the effect)**.

## Risks, bugs and oddities
- Console triangle fans, line loops, quads and quad strips are drawn as triangle lists with no index conversion in this code (`draw.rs:4542-4545`); [[larp-gpu - primitive]] only converts rectangle lists. Any title draw using these renders wrong triangles. Confidence medium that it is wrong if used; low that the title uses them often.
- A render target handle with no recorded view is dropped from the list and later targets shift down a slot (`draw.rs:4822-4829`), sending pixel shader outputs to the wrong targets. Only targets **with** a record but no host copy keep their slot via a null RTV. The code flags the binding as incomplete for RR, but not for drawing. Confidence medium.
- `root_uav_slot` cache key has a constant third element `0` (`draw.rs:4123`) **(unsure what it was meant for)**. Harmless.
- `upload_view_resource` does not count `UPLOAD_VIEWS` while its siblings do (`draw.rs:4514-4525`); the three functions duplicate the same block-copy logic. Diagnostics inconsistency. Confidence high.
- `user_value` / `host_word` silently return 0 after the first warning, so later different occurrences are invisible in the log (`once!` is per call site, not per value). Confidence high (by design).
- While a quad variant builds, the draw ignores the mask and writes all pixels (`draw.rs:4673-4677`): brief visual artefacts on first use. Confidence high.
- A vertex buffer without a host copy is bound as an empty view and the draw still runs (`draw.rs:5336-5339`): the geometry reads zeros, which can produce collapsed or flickering objects for a frame. Confidence medium.

## How it could be improved
1. **[stutter] [low-end]** Narrow the `input_buffers` re-use key: replace the global `descriptor::stage::seq` with a check of only the copies the recorded vertex/index buffers depend on (they are listed in `input_copies`), and drop `frame::current()` if `used_by` can be noted without re-recording. Fewer redundant lookups and `IASetVertexBuffers` calls per draw on the 6-core CPU. Impact medium, effort medium.
2. **[visual]** Convert triangle fans, quads and quad strips to triangle lists with a generated index buffer (as is done for rectangles on the CPU path in [[larp-gpu - primitive]]), or log the topology with a counter in release builds first to see whether the title uses them. Impact unknown (low to high), effort medium.
3. **[visual]** In `set_targets`, keep the slot for a handle without a record by binding a null RTV of the pipeline's expected format instead of compacting the list. Prevents outputs landing in the wrong G-buffer target. Impact medium if it happens, effort small.
4. **[pop-in] [low-end]** When `direct_pipeline` finds the PSO still building, consider drawing with a cheap fallback pipeline for opaque geometry (same vertex shader, simple pixel shader) or prioritising builds for PSOs that were dropped in the current frame, so objects appear sooner while driving. Impact medium, effort large; coordinate with [[larp-gpu - pipeline (title pipelines and shader translations)]].
5. **[low-end]** For upload blocks, copy only the part from the first used offset to the end (or the bytes actually referenced) instead of the whole block, and keep the copy across list cuts when the list's upload memory survives. Impact low to medium, effort medium.
6. **[maintainability]** Merge `upload_view`, `upload_view_left` and `upload_view_resource` into one function returning a small struct, fixing the missing diagnostics count. Impact low, effort small.
7. **[maintainability]** Add a release-build counter (not only diagnostics) of draws dropped because a PSO was not ready, shown in the overlay, so the owner can see how much pop-in comes from PSO builds versus streaming. Impact medium for tuning, effort small.

## Related
- [[larp-gpu - draw (overview)]]
- [[larp-gpu - draw (state, statistics and shadow lookup)]]
- [[larp-gpu - draw (descriptor walk bookkeeping, counters and heap picks)]]
- [[larp-gpu - draw (bind)]]
- [[larp-gpu - draw (draw calls, indirect and fixed-function state)]]
- [[larp-gpu - draw (promoted stage cache and placement slabs)]]
- [[larp-gpu - draw (tests)]]
- [[larp-gpu - pipeline (title pipelines and shader translations)]]
- [[larp-gpu - primitive]]
- [[larp-gpu - host (core state, copy queue and object lifetimes)]]
- [[larp-gpu - rr]]
- [[larp-gpu - dlss]]
