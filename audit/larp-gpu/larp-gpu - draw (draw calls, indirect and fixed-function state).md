---
crate: larp-gpu
files:
  - crates/larp-gpu/src/draw.rs lines 10511-12029 (of 14430)
lines: 1519
tags: [audit, audit/larp-gpu, topic/draw-calls, topic/indirect, topic/rectangles, topic/descriptors]
aliases: [DrawInstanced, DrawIndexedInstanced, ExecuteIndirect, indirect draw, indirect dispatch, rectangle list, RECTANGLES topology, rect expansion, command signature, host signature, readable, depth bounds, viewports, scissors, stencil ref, blend factor, LARP_GUARD_RT_DISPATCH, dropped draws, split dispatch, group base]
---
# Draw calls, indirect execution and fixed-function state

**In one paragraph:** This is the end of the draw pipeline: the code that actually tells the PC's graphics card "draw this" or "run this compute job". When the game (the "title") issues a draw on its Xbox command list, `State::draw` / `State::draw_indexed` first get everything ready (via `prepare_for`/`prepare_with`, documented in [[larp-gpu - draw (bind)]]) and then call the real Direct3D 12 function. Indirect draws and dispatches (where the GPU reads the draw size out of a buffer instead of the CPU giving it) go through `State::execute_indirect`, which has several rescue paths: expanding the Xbox-only "rectangle" primitive into triangles, splitting compute jobs too big for a PC GPU, clamping ray-traced lighting jobs, and redirecting the water-reflection job. The same range also holds `readable`, the function that makes each buffer or texture a shader reads actually present and in the right state on the PC GPU, some per-descriptor-table bookkeeping on `Built`, and the thin wrappers that set viewports, scissors, blend factor, stencil reference and depth bounds.

## At a glance
| | |
|---|---|
| Job | Issue host draws, indexed draws and indirect executions; expand rectangles; make every read view resident and in the right state; set fixed-function state |
| Runs on | The recording threads (one per title command list being recorded), once per draw / dispatch / indirect call. `readable` runs once per descriptor a shader reads that is not already known to be ready. |
| Hot path? | **Yes.** Every draw of every frame passes through `draw`, `draw_indexed` or `execute_indirect`; `readable` is the per-view inner loop of descriptor table building. |
| Depends on | [[larp-gpu - draw (bind)]] (`prepare_for`, `prepare_with`, `bind`, `masked_out`), [[larp-gpu - indirect]] (clamps, splits, rect expansion), [[larp-gpu - draw water (full-resolution water reflection resolve)]], [[larp-gpu - shadow]] (host copies of title buffers), [[larp-gpu - pieces]], [[larp-gpu - descriptor]], [[larp-gpu - query]], [[larp-gpu - root signature and samplers]] (`primitive::expand_rects`), [[larp-gpu - host (core state, copy queue and object lifetimes)]] |
| Used by | [[larp-gpu - list]] (`list.rs:2479`, `list.rs:2533`, `list.rs:2669`, `list/thin.rs:2778`, `list/thin.rs:2791`), [[larp-gpu - draw (descriptor table building)]] (`readable`, `half_twins`, `bytes_word`), [[larp-gpu - draw (root arguments, state setters and replay)]] (`depth_state`, fixed-function free functions) |

## How it works

### 1. A plain draw (`State::draw`, `draw.rs:10511-10583`)
1. **Quad-mask skip.** `self.masked_out()` (`draw.rs:10519`) returns early if the title's quad mask says no pixels of this draw will be kept and nothing in it stores to memory (see [[larp-gpu - draw (root arguments, state setters and replay)]]). Nothing is drawn and nothing is counted as dropped.
2. **Prepare.** `prepare_for(list, false)` (`draw.rs:10524`) binds the PC pipeline, root signature, descriptors, vertex buffers and targets. It returns the pipeline's *rectangle mode* (`RectMode`), or `None` if anything failed.
3. **Rectangles.** The Xbox GPU has a primitive called a *rectangle list* (topology 17, `RECTANGLES`, `draw.rs:11892`): three corners per rectangle, the fourth is implied. PC GPUs have no such thing. Three ways out:
   - `RectMode::ExpandTriangles`: a pipeline whose vertex shader was rewritten to emit 6 vertices per rectangle (two triangles) from the vertex number. Here the vertex count and first vertex are just scaled `3 -> 6` with `indirect::expand_rect_vertices` (`draw.rs:10544-10548`; that function is `(count/3)*6`, `indirect.rs:615`).
   - `RectMode::GeometryShader`: the pipeline has a geometry shader that makes the fourth corner; the title's 3 vertices are drawn as-is.
   - `RectMode::None` ("cpu_rects", `draw.rs:10530`): the CPU builds triangle vertices itself in `rectangles()` (below), and the draw uses `count = expand_rect_vertices(vertices)` starting at 0 (`draw.rs:10542-10543`). After that, `self.input_vertex = None` (`draw.rs:10539`) because the expansion replaced the vertex buffers on the host list, so the next draw must rebind them.
4. **Record.** In normal builds `list.note_program` (`draw.rs:10555`) stores a lazily-built description of the program for crash/hang reports. In `diagnostics` builds it also writes an op line, a byte capture, a pass record and a "cells" pixel probe (`draw.rs:10552-10574`; these features are in [[larp-gpu - draw (dispatch and capture text)]] and [[larp-gpu - passrec and passes]] (unsure of name)).
5. **Draw.** `list.note_gpu_work()` then `DrawInstanced(count, instances, from, first_instance)` (`draw.rs:10563-10568`), then `inc_drawn()` (`draw.rs:10575`).
6. **Queries and drops.** `self.queried(list, ran)` (`draw.rs:10577`) tells any open occlusion query whether the draw really happened. If it did not, the global `DROPPED` counter goes up (`draw.rs:10579`) and, in diagnostics builds, the pipeline is noted (`dropped`, defined at `draw.rs:3803`).

### 2. Occlusion query note (`State::queried`, `draw.rs:10589-10602`)
Only does anything if the list has an open query (`list.queries().open()`). It calls `crate::query::drawn` with a closure that describes the host pipeline's state string, the number of colour targets and whether a depth target is bound, or `"not drawn"`. Used for diagnosing occlusion-query mismatches (objects that vanish or pop in because the title's visibility test came back wrong). See [[larp-gpu - query]].

### 3. CPU rectangle expansion (`State::rectangles`, `draw.rs:10606-10690`)
For each of the 32 vertex-buffer slots the pipeline actually reads (`p.input_ranges[slot]` non-empty, `draw.rs:10611-10615`):
1. Checks the bound vertex buffer covers `first..first+count` and that a host copy ("shadow") exists for the range (`draw.rs:10619-10626`). Failure logs once and drops the draw.
2. Refuses memory the GPU owns (`regions::touches_owned`, `draw.rs:10629-10632`): title memory there has no meaningful data.
3. Takes list scratch memory twice the size (6 vertices per 3) with `list.scratch(rects*6*stride)` (`draw.rs:10633`).
4. Handles *pieces* (`crate::pieces`, title buffers whose contents live in a separate system copy): `pieces::readable` maps the address to the copy, and `pieces::holds` catches an address with no live piece (`draw.rs:10636-10644`).
5. **Defers the actual work to submission time** with `list.defer_host_read(...)` (`draw.rs:10653-10680`): when the list is submitted, the closure reads the title's vertices (under `watch::title_memory_reading` so mappings cannot change mid-read) and calls `crate::primitive::expand_rects` to write the 6-vertex form into the scratch memory. For pieces it first copies with `safecopy::copy_known`, a read that fails instead of crashing if the memory has been decommitted; if it fails, the vertices are all zeros (zero-area triangles, nothing visible) and `pieces::rects_gone()` counts it (`draw.rs:10661-10674`).
6. Binds the scratch memory as the vertex buffer for that slot (`IASetVertexBuffers`, `draw.rs:10681-10687`).

### 4. Indexed draw (`State::draw_indexed`, `draw.rs:10692-10775`)
1. Quad-mask skip as for `draw`.
2. `resolve_indexed(topology, || direct_pipeline(...))` (`draw.rs:10706`, function at `draw.rs:11910-11925`) asks for the pipeline *first* (which also queues a lazily-built pipeline) and then classifies:
   - no pipeline yet → `Unavailable` (draw dropped this time);
   - rectangles with `RectMode::None` → `Unsupported`: indexed rectangles cannot be CPU-expanded, warned once `"rectangles: indexed ones not drawn"` (`draw.rs:10714`);
   - rectangles with `ExpandTriangles` → draw *non-indexed* with scaled counts (`draw.rs:10748-10754`; the comment at `draw.rs:11919-11920` says only zero-GS replacements discard the index buffer);
   - anything else → normal `DrawIndexedInstanced` (`draw.rs:10756-10757`).
3. If a quad mask is set and the just-made pipeline is masked out, return without drawing (`draw.rs:10720-10721`).
4. `prepare_with(list, pipeline, !expand_rects, ...)` binds everything; `!expand_rects` tells it whether to bind the index buffer.
5. Same recording, counting, query and drop logic as `draw`.

### 5. Indirect execution (`State::execute_indirect`, `draw.rs:10785-11105`)
"Indirect" means the GPU reads the draw/dispatch arguments from a buffer. The title's signature `kind` uses PC numbering: 0 draw, 1 indexed draw, 2 dispatch, 10 mesh dispatch (`draw.rs:10800-10803`). Steps:
1. **Skip lists.** If the pipeline is on the skip list (`pipeline::is_skipped`) or is a "builder" pipeline, return `false` before anything touches the argument buffer (`draw.rs:10792-10799`). A `false` return makes the caller in `list.rs:2669-2683` count the call in its `INDIRECT` fallback counter (what happens after that is in [[larp-gpu - list]]).
2. **Quad mask**: non-dispatch kinds that are masked out return `true` ("done, nothing exists") (`draw.rs:10805-10807`).
3. **Pipeline match.** Gets the host pipeline (`draw.rs:10817`) and checks the kind matches: draws need a graphics non-mesh pipeline, mesh needs mesh, dispatch needs compute (`draw.rs:10842-10860`). Rectangles without a rect mode are allowed only for `made_rects`: indirect plain draws with no vertex inputs, which are drawn as just their first triangle (warned once, `draw.rs:10835-10841`). **This is a visual compromise**: half of each rectangle is missing in that case.
4. **Find the argument buffer.** `self.memo.find(arguments, len, Asker::Indirect)` finds the host copy (shadow) of the title buffer holding the records, and the optional count buffer (4 bytes) (`draw.rs:10862-10875`). Missing → fail.
5. **Water redirect.** For a single-record dispatch with no count buffer, `water_arguments` may substitute the full-resolution water record (`draw.rs:10877-10882`). See [[larp-gpu - draw water (full-resolution water reflection resolve)]].
6. **Alignment.** `indirect::aligned_offsets` checks both host offsets are 4-byte aligned (`draw.rs:10883-10887`).
7. **Group-base split.** Some console compute programs receive "the number of their first group" (`p.group_base`). If such a dispatch might ask for more than 65,535 thread groups in one dimension (the PC limit, `D3D12_CS_DISPATCH_MAX_THREAD_GROUPS_PER_DIMENSION`), it is run in `SPLIT` = 6 parts (`indirect.rs:567`) through a clamp pass. `indirect::bounded(hash)` names programs that are known never to exceed the limit ("exempt"); the water record forces a split if `needs_split` (`draw.rs:10892-10901`). Splitting also needs a host command signature of stride `PART_BYTES` (12 bytes).
8. **Refresh.** `args.refresh(...)` and `counter.refresh(...)` (`draw.rs:10903-10906`) make sure the host copies of the argument and count buffers will be up to date at submission.
9. **Choose the argument source** (`draw.rs:10908-10974`), one of:
   - **Rect expansion** (`expand_rects`, indirect draws with `ExpandTriangles`): a small GPU compute pass `indirect::expand_rect_draw` rewrites the records `3 -> 6` vertices into scratch memory followed by a barrier. A one-entry cache `rect_indirect_cache` (`draw.rs:10910-10952`) reuses the result when the same list, indirect epoch, kind, stride, max, argument address and count address come again.
   - **Split** (`parts`): `indirect::bound_split` writes 6 clamped records into scratch (`draw.rs:10953-10956`).
   - **RT lighting guard** (`LARP_GUARD_RT_DISPATCH=1` only, `indirect.rs:803-806`): for dispatches of known ray-traced lighting programs (`indirect::guarded`), `bound_guarded` copies and bounds the records first (`draw.rs:10957-10971`). Logs once `"RT lighting dispatch guard recorded (LARP_GUARD_RT_DISPATCH=1)"`.
   - **As made**: use the host copy directly (`draw.rs:10972-10973`).
   Any of the first three binds its own compute pipeline/root signature, so `self.host_pipeline = 0` and `self.host_roots[1] = 0` (`draw.rs:10992-10995`) force the next bind to set them again.
10. **Command signature.** D3D12 needs an `ID3D12CommandSignature` describing the record layout. One per `(kind, stride)` is cached on `self.last_sig` and fetched with `host_signature_cloned` (`draw.rs:11003-11011`; see section 7).
11. **Bind.** Graphics/mesh kinds go through `prepare_with` (with `exec_kind == INDEXED` deciding the index buffer), dispatch through `bind(list, p, true)` (`draw.rs:11012-11031`). Dispatches also call `observe_rr_dispatch` (Ray Reconstruction bookkeeping, `draw.rs:11032-11034`, documented in [[larp-gpu - draw (dispatch and capture text)]]).
12. **Invalidate.** Any dispatch, mesh dispatch, or draw whose shaders store to memory may write argument buffers read later, so `list.bump_indirect_epoch()` and the rect cache is cleared (`draw.rs:11035-11039`).
13. **Execute.** Split: for each of the 6 parts set the group-base root constant to `part * PART` and `ExecuteIndirect` one record, then reset the constant to 0 and tell `sent` to forget that root slot (`draw.rs:11071-11080`). Otherwise one `ExecuteIndirect(signature, max, buffer, offset, count buffer, count offset)` (`draw.rs:11082-11091`).
14. Count as drawn or dispatched (`draw.rs:11099-11103`).

### 6. Thread groups from thread counts (`groups_of`, `draw.rs:11111-11122`)
Some console dispatches are given in *threads* instead of *groups*. This divides each count by the program's thread-group size and rounds up. If the program has no group size, the counts are dispatched as groups and a warning is logged once. Called from `State::dispatch` (`draw.rs:6784`).

### 7. Host command signatures (`draw.rs:11194-11260`)
- `HOST_SIGNATURES` is a per-thread `Vec<((kind, stride), signature)>` (`draw.rs:11198-11200`), so the global lock is only taken the first time a thread meets a `(kind, stride)`.
- `has_host_signature` checks/creates without cloning (`draw.rs:11204-11213`); `host_signature_cloned` returns a COM clone (`draw.rs:11217-11222`).
- `host_signature_made` (`draw.rs:11225-11260`) looks in the global `MADE` list under a mutex and otherwise calls `CreateCommandSignature` with one argument of that type and no root signature. Failure warns once `"host command signature: refused"`. In diagnostics builds it registers the signature with `crate::passes::signature`.

### 8. Diagnostics counters for split dispatches (`draw.rs:11124-11192`, diagnostics builds only)
`BASED[4]` counts group-base dispatches executed as made, by the reason they are safe (`Bound`: CPU caps, writer's groups, screen tiles, unread). `SPLIT_BY` is one mutex-protected map per recording shard counting split dispatches by shader hash (`note_based`, `draw.rs:11139-11154`). `split_report` (`draw.rs:11160-11192`, called from `window_report` at `draw.rs:432`) prints two debug lines per report window and resets the counters; the second must show 0 records over 65,535 groups.

### 9. Half-format twins (`half_twins`, `draw.rs:11266-11298`)
For each "half place" in a shader's table (dwords where the shader reads 16-bit values, `HostShader::half_views`), it decodes the descriptor record (from a snapshot, or live with `descriptor::record_words`), resolves staged records through `descriptor::stage::find`, and asks `crate::halves::looked` whether the view has an *unsigned twin* view. Unique (entry, view, twin) triples are pushed. Used by table building at `draw.rs:9168` ([[larp-gpu - draw (descriptor table building)]]). See [[larp-gpu - halves]].

### 10. Small table helpers (`draw.rs:11302-11347`)
- `entry_kind` reads the SRV/UAV/CBV class out of a packed table-layout entry (`tablefill::CLASS_SHIFT`).
- `bytes_word` (diagnostics) / `bytes_word_from_record`: when a descriptor actually carries raw bytes of the *fed heap* (`descriptor::stage::carried_bytes`), the table word becomes `BYTES_IN_HEAP | units` (a position in the heap view) instead of a view, after holding the heap-feed copy once per list via `hold_fed_once` (`draw.rs:11325-11337`).
- `walked` packs what a walk found (`Own`, `OWED`, `Lasts`) back into the entry word (`draw.rs:11342-11347`). The bit layout is in [[larp-gpu - draw (descriptor walk bookkeeping, counters and heap picks)]].

### 11. `impl Built` bookkeeping (`draw.rs:11349-11542`)
`Built` is a descriptor table the layer built for a shader stage (see [[larp-gpu - draw (promoted stage cache and placement slabs)]]). Methods here:
- `placement` (`draw.rs:11352-11366`): where the stage can read the list without a fresh copy.
- `reuse_standing` (`draw.rs:11372-11408`): reuse a previously built ("standing") table only if the moved-count is unchanged, no persistent half views, it reaches far enough, none of its entry classes were invalidated (`lasts_mask & dirty_mask`), nothing it reads is owed, and byte views are already cached. Updates `tablefill` counters `Emptied`, `Opened`, `Found`, `Skipped`.
- `ready_for` (`draw.rs:11411-11416`): no owed entries the stage reads (by bitmask and picked slots).
- `resolve_deferred` (`draw.rs:11420-11430`): replaces a temporary null entry.
- `refresh_shifts` (`draw.rs:11434-11444`): collects slots whose host raw-buffer view needs a byte shift of 4, 8 or 12 (packed into bits 28-29 for `packed_shifts` shaders).
- `prepare_snapshots`, `write_entry`, `mark_found`, `reset_owing`, `carry_entry`, `note_owed`, `mark_dirty_owed`, `owes` (`draw.rs:11448-11541`): bit-set maintenance of which entries still owe work. `owe` (`draw.rs:11522-11536`) is a test-only full rescan used to check the incremental versions.
- `lasts_of` (`draw.rs:11546-11548`): no `Steady` answer means "owed at every buffer change".

### 12. Depth view state (`depth_state`, `draw.rs:11554-11575`)
Returns `DEPTH_READ` if the depth-stencil view is read-only for every plane the format has (D16_UNORM = 55 and D32_FLOAT = 40 have no stencil plane), else `DEPTH_WRITE`. Used by `targets_viewed` (`draw.rs:4893`) so the depth texture is moved to the correct state.

### 13. Making a view readable (`readable`, `draw.rs:11595-11840`)
This is the per-view core of descriptor handling. Given a view the shader reads, it makes sure the PC GPU has the data and returns how long that answer stays valid (`Steady`), so later uses in the same list can skip the work.
1. A view of nothing → `Steady::Any` (always fine) (`draw.rs:11618-11622`).
2. Uses what the staged view already resolved (`Taken::texture`, `Taken::answer`) when available, else resolves now (`placed_texture`, `try_buffer_copy`) (`draw.rs:11625-11675`).
3. **Buffers** (`draw.rs:11676-11726`): if the host copy is one the layer itself owns (`only_held`: fed heap, pieces, GPU-owned memory, buffer objects), it only needs holding by the list (`owned_use`) and stays valid for the list (`Steady::Held`) or until a buffer object's write lock opens (`Steady::Object`). Otherwise `shadow.refresh` schedules a copy of title memory at submission (`Steady::Read`). Unordered-access (UAV) views of copies whose writes do not stay are "declared" every use (`steady = None`), and `gpu_writes` is noted so the data is copied back to title memory after — but only if the current shader stores at all (`STORES`, set during bind at `draw.rs:5637`).
4. **Textures read** (`View::Shader` + SRV, `draw.rs:11735-11800`): finds the host side (`TextureSide`: host copy, alias, cast). An *alias* (the title placed a view in another format over a texture the host writes) is copied via `texture::alias`. A *cast* read by a command that also writes the texture (example given: `CS_ScreenProbes_PrefilterRadianceMips`) is treated as the write, using the thread-local `CAST_USE` record (`draw.rs:11770-11773`). Otherwise `list.uses(this, copy, SHADER_READ)` (`0x40|0x80`, non-pixel + pixel shader resource) moves the texture into a readable state. Steady (`Steady::Texture`) unless the view was title-placed, an alias, or a depth texture.
5. **Textures written** (`View::Unordered` + UAV, `draw.rs:11801-11834`): `list.uses(..., UNORDERED_ACCESS)`. A depth texture's UAV goes to its colour *twin* (`holds_twin`). Otherwise the write is recorded in `CAST_USE`.

### 14. Describing a view (`describe`, `draw.rs:11844-11888`, diagnostics only)
Short text for logs: texture size/format/flags, ray-tracing structure address (dimension 11), buffer range, placed view fields, the first four floats of a constant buffer (read through `host::read_into`, not in place), or a 60-char Debug fallback.

### 15. Topology constants and indexed-draw resolution (`draw.rs:11890-11925`)
Console-only topologies: `TRIANGLE_FAN` 6, `RECTANGLES` 17, `LINE_LOOP` 18, `QUADS` 19, `QUAD_STRIP` 20. `IndexedDraw` and `resolve_indexed` are described in section 4. `skip_masked_draw(class, first_stage_stores)` (`draw.rs:11904-11906`): skip only when the quad class is `Pixels(0, _)` (no pixels survive) and the first stage does not store.

### 16. `CastUse` (`draw.rs:11929-11969`)
Per-thread list of textures the current command moved to unordered access (`written`), plus in diagnostics builds those read through a format cast and whether one was both (`both`, reported at `draw.rs:6136`). Cleared at each bind (`draw.rs:5465`).

### 17. Fixed-function state (`draw.rs:11971-12028`)
- `viewports_eq`, `rects_eq`, `f32_array_eq` compare bit-exactly (so `-0.0` vs `0.0` or NaN payloads count as different) — used by the setters in [[larp-gpu - draw (root arguments, state setters and replay)]] to skip redundant host calls.
- `viewports`, `scissors`, `blend_factor`, `stencil_ref` call the matching D3D12 `RS*`/`OM*` function directly.
- `depth_bounds` calls `OMSetDepthBounds` on the already-held `ID3D12GraphicsCommandList7` only if the device supports depth-bounds testing (`host::depth_bounds()`, checked once via `D3D12_OPTIONS2`, `host.rs:8146`). Otherwise it is silently ignored.

## File by file
**`crates/larp-gpu/src/draw.rs` lines 10511-12029.** The tail of the `State` draw impl (`draw`, `queried`, `rectangles`, `draw_indexed`), a second `impl State` with `execute_indirect`, then free functions: `groups_of`, the diagnostics split counters and `split_report`, the host command-signature caches, `half_twins`, `entry_kind`, `bytes_word`/`bytes_word_from_record`, `walked`, `impl Built` bookkeeping (including the test-only `owe`), `lasts_of`, `depth_state`, `readable`, `describe`, the console topology constants, `IndexedDraw`/`skip_masked_draw`/`resolve_indexed`, `CastUse`, and the fixed-function helpers. No tests live in this range; the tests for it are at the end of draw.rs (for example `indexed_rectangles_request_a_lazy_pipeline_before_classifying_it`, `resolved_quad_mask_suppresses_only_empty_draws_without_stage_stores`, `incremental_owing_carry_and_dirty_mark_match_full_owe`, `fixed_function_state_equality_checks_exact_bits`), see [[larp-gpu - draw (tests)]].

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `State::draw` | `draw.rs:10511` | Non-indexed draw: mask check, prepare, rectangle handling, `DrawInstanced`, counters |
| `State::queried` | `draw.rs:10589` | Tells open occlusion queries whether the draw ran |
| `State::rectangles` | `draw.rs:10606` | CPU expansion of rectangle lists into triangles, done at submission |
| `State::draw_indexed` | `draw.rs:10692` | Indexed draw; indexed rectangles only via a zero-GS pipeline |
| `State::execute_indirect` | `draw.rs:10785` | Indirect draw/dispatch/mesh with rect expansion, split, RT guard, water redirect |
| `groups_of` | `draw.rs:11111` | Thread counts to group counts |
| `BASED`, `SPLIT_BY`, `note_based`, `split_report` | `draw.rs:11127-11192` | Diagnostics counts of group-base dispatches |
| `has_host_signature`, `host_signature_cloned`, `host_signature_made` | `draw.rs:11204-11260` | Two-level cache of `ID3D12CommandSignature` per (kind, stride) |
| `half_twins` | `draw.rs:11266` | Finds 16-bit-read views with an unsigned twin |
| `entry_kind`, `bytes_word`, `bytes_word_from_record`, `walked` | `draw.rs:11302-11347` | Table-entry helpers |
| `impl Built` | `draw.rs:11349-11542` | Owed/standing bookkeeping of built descriptor tables |
| `lasts_of` | `draw.rs:11546` | Default validity class |
| `depth_state` | `draw.rs:11554` | Read-only vs writing depth view |
| `readable` | `draw.rs:11595` | Make a read view resident and in the right state; returns `Steady` |
| `describe` | `draw.rs:11844` | Diagnostics text for a view |
| `RECTANGLES` etc. | `draw.rs:11891-11895` | Console topology numbers |
| `IndexedDraw`, `resolve_indexed`, `skip_masked_draw` | `draw.rs:11898-11925` | Indexed-draw classification |
| `CastUse` | `draw.rs:11929` | Per-command record of textures written via UAV vs read through a cast |
| `viewports_eq`, `rects_eq`, `f32_array_eq` | `draw.rs:11972-11993` | Bit-exact equality for redundant-state skipping |
| `viewports`, `scissors`, `blend_factor`, `stencil_ref`, `depth_bounds` | `draw.rs:11995-12028` | Direct host list calls |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `LARP_GUARD_RT_DISPATCH` | off (must be exactly `1`) | Copies and bounds the indirect records of known ray-traced lighting dispatches before `ExecuteIndirect` (an extra compute pass + barrier each) | `indirect.rs:805`, used at `draw.rs:10959` |
| Cargo feature `diagnostics` | off in release (unsure) | Enables op text, captures, pass records, split counters, `describe`, `bytes_word`, drawstat | throughout |
| `indirect::SPLIT` | 6 | Parts a group-base dispatch is split into | `indirect.rs:567` |
| `indirect::PART` | 65,535 | Max groups per dimension per part | `indirect.rs:568` |
| `ONE_PLANE` | `[55, 40]` | Depth formats without stencil | `draw.rs:11556` |
| `split_report` top list | 16 programs | How many hashes listed | `draw.rs:11172` |

No `opt_flag` calls and no `std::env` reads in this range.

## Log messages
| Message | Level | Meaning |
|---|---|---|
| `rectangles: vertices outside their buffer, not drawn` | warn, once | A CPU-expanded rectangle draw read past its vertex buffer or had no host copy; the draw was dropped (`draw.rs:10624`) |
| `rectangles: vertices at a piece's address with no piece, not drawn` | warn, once | Vertices in a streamed "piece" that is not resident (`draw.rs:10642`) |
| `rectangles: indexed ones not drawn` | warn, once | Indexed rectangle draw on a pipeline with no rect replacement; dropped (`draw.rs:10714`) |
| `rectangles: indirect ones without vertex inputs drawn as their first triangle` | warn, once | Visual compromise: half of each rectangle missing (`draw.rs:10840`) |
| `RT lighting dispatch guard recorded (LARP_GUARD_RT_DISPATCH=1)` | info, once | The RT guard is active (`draw.rs:10969`) |
| `dispatch: counted in threads, of a program without a thread-group size; ...` | warn, once | Thread counts dispatched as groups (`draw.rs:11114`) |
| `host command signature: refused` | warn, once | `CreateCommandSignature` failed; indirect calls of that kind/stride fail (`draw.rs:11252`) |
| `indirect dispatches of programs that take their first group's number, per frame: ...` | debug (diagnostics) | Split statistics (`draw.rs:11173`) |
| `indirect records executed as made that asked more than 65,535 groups ...` | debug (diagnostics) | Must be 0; else a program needs adding to `indirect.rs` `OVER` (`draw.rs:11185`) |
| `texture read: a shader reads a texture the title fills` | trace (diagnostics) | (`draw.rs:11796`) |
| `indirect kind N: pipeline mismatch ...`, `arguments outside title buffers`, `count outside title buffers`, `unaligned host argument or count offset`, `not bounded (no clamp, or arguments not 4-byte aligned)`, `no host signature`, `prepare failed` | via `pipeline::note_why` (diagnostics) | Why an indirect call was not run on the host (`draw.rs:10809-11029`); where `note_why` writes is in [[larp-gpu - pipeline (title pipelines and shader translations)]] |

Note: `once!` (`draw.rs:4106-4111`) is one `std::sync::Once` per **call site**, so each of these warns only the first time ever, even when it includes a `slot` field.

## Performance
- **Per draw (non-diagnostics):** a mask check, `prepare_*` (the real cost, in [[larp-gpu - draw (bind)]]), a lazy `note_program` closure, `note_gpu_work`, the D3D12 call, and `inc_drawn` (a sharded atomic). Cheap by itself.
- **CPU rectangle expansion** runs at *submission* on the submitting thread, not the recording thread (`defer_host_read`), touching `rects*3*stride` bytes and writing double that into upload scratch. The pieces path allocates a temporary `Vec` per slot per draw (`draw.rs:10667`). Scratch is CPU-visible upload memory that the GPU reads over PCIe (unsure of the heap type; see [[larp-gpu - host (core state, copy queue and object lifetimes)]]).
- **Indirect paths add GPU work:** rect expansion, split and RT guard each record a small compute pass plus a barrier before the real `ExecuteIndirect`, then force the pipeline and root signature to be set again for the next draw (`draw.rs:10992-10995`). Barriers between passes drain the GPU, which matters on a GPU-limited RTX 2070. The rect expansion cache holds only one entry and is cleared by any dispatch or storing draw (`draw.rs:11037-11038`), so how often it hits is **(unsure)**; the comment says tiled lighting issues 256 indirect rectangle draws a frame (`draw.rs:10825-10826`).
- **Splits:** 6 `ExecuteIndirect` calls instead of 1, with root-constant changes between. At 1920x1080 the water resolve does *not* need splitting (see the water note).
- **Command signatures:** created once per (kind, stride) under a global mutex the first time; after that a thread-local linear search over a tiny Vec and a COM `AddRef` clone when `last_sig` changes.
- **`readable`** is called per read view per table build when the cached answer is not steady. Buffer copies that are not layer-owned cost a refresh (a copy of title memory at submission); UAV buffers whose writes do not stay are never steady, so every use repeats the work.
- `split_report` allocates and sorts strings, but only in diagnostics builds once per report window.

## Risks, bugs and oddities
1. **`once!` hides repeats.** Rectangle and signature warnings fire only once per process, so a log with one line may hide thousands of dropped draws. The `DROPPED` counter is the real measure. (high confidence, `draw.rs:4106-4111`, `draw.rs:10624`)
2. **u32 overflow in the rectangle bounds check.** `u64::from(first + count)` adds two `u32` before widening (`draw.rs:10621`); a huge `first` could wrap in release builds (panic in debug). `shadow::find` on the computed range still protects most cases. (medium confidence, low impact)
3. **Indirect rectangles without vertex inputs are drawn as one triangle**, so half the rectangle is missing (`draw.rs:10835-10841`). If this is the tiled lighting path, missing light tiles are possible. Whether the tiled lighting takes this path or the `ExpandTriangles` one depends on pipeline translation (unsure). (medium)
4. **Indexed rectangles with `RectMode::None` are dropped entirely** (`draw.rs:10711-10716`). (high confidence that they are dropped; how common is unknown)
5. **Rect expansion cache key is the argument address**, not content. It relies on `indirect_epoch` being bumped by every GPU write to the arguments; this function bumps it for dispatches and storing draws (`draw.rs:11036-11037`), but copies into the argument buffer would have to bump it elsewhere (unsure if they do). (low)
6. **Zero-filled vertices when a piece vanished** (`draw.rs:10671-10672`): silent missing geometry, counted by `pieces::rects_gone`. A shader that positions by `SV_VertexID` would still draw, with zero attributes. (medium)
7. **Depth bounds silently ignored** on devices without support (`draw.rs:12022`). The RTX 2070 supports it, so no issue for the owner. (high)
8. **`depth_state` with a format-less DSV** reads the texture's own format; a typeless format (for example R32_TYPELESS) is not in `ONE_PLANE`, so a read-only-depth-only view would be classed as writing. D3D12 normally requires a typed DSV format, so this is probably unreachable. (low)
9. `execute_indirect` returns `false` when the pipeline is skipped or is a builder, which sends the call to the caller's fallback path rather than treating it as "done"; this is deliberate per the comment at `draw.rs:10791` but means skipped pipelines still cost the fallback work (unsure what the fallback does). (low)

## How it could be improved
1. **Batch indirect rectangle expansion per list** **[low-end] [stutter]**: instead of one compute pass + barrier + pipeline rebind per indirect rectangle draw, expand all of a list's indirect rectangle records in one pass at the first use (or once per indirect epoch), and keep a small multi-entry cache keyed by argument address. Fewer GPU drains on a GPU-limited card. Impact medium-high if the 256 tiled-lighting draws miss the cache (unsure), effort medium.
2. **Pre-create the common command signatures at start-up** **[stutter]**: (0,16), (1,20), (2,12), (10,12) and the split stride, so no driver call happens under a global lock mid-frame. Impact low, effort small.
3. **Move CPU rectangle expansion to the GPU** **[low-end]**: make more rectangle pipelines use the zero-GS `ExpandTriangles` replacement so `rectangles()` (submission-thread CPU copy + upload bandwidth) is rarely needed, and so indexed rectangles are drawn instead of dropped. Impact medium (unknown frequency), effort large (shader translation).
4. **Restore only what a clamp pass changed** **[low-end]**: after a clamp/expansion, the code zeros `host_pipeline` and `host_roots[1]`, forcing a full re-set. Tracking the clamp pipeline as the "current" one and switching back lazily is already what happens; a cheaper alternative is to record clamp passes for the whole list before the main draws (needs reordering support). Impact low-medium, effort large.
5. **Count, don't just warn once** **[stability] [maintainability]**: give the `once!` sites per-reason counters reported in the per-window report (like `DROPPED`), so the owner can see whether rectangles are being dropped every frame. Impact low, effort small.
6. **Use checked arithmetic** for `first + count` (`draw.rs:10621`) **[stability]**. Impact low, effort small.
7. **Avoid the temporary `Vec` in the pieces path** of `rectangles` (`draw.rs:10667`) by copying straight into the scratch tail or a thread-local buffer **[low-end]**. Impact low, effort small.
8. **Make declared UAV buffer uses steady until the next barrier** in `readable` (`draw.rs:11686-11704`) so repeated uses in one list skip the re-declaration **[low-end]**. Needs care for correctness. Impact low-medium (unsure), effort medium.
9. **Split `execute_indirect`** (320 lines, five argument paths) into "resolve argument source" and "execute" functions **[maintainability]**. Impact low, effort small.

## Related
- [[larp-gpu - draw (overview)]]
- [[larp-gpu - draw (bind)]]
- [[larp-gpu - draw (dispatch and capture text)]]
- [[larp-gpu - draw (descriptor table building)]]
- [[larp-gpu - draw (descriptor walk bookkeeping, counters and heap picks)]]
- [[larp-gpu - draw (promoted stage cache and placement slabs)]]
- [[larp-gpu - draw (root arguments, state setters and replay)]]
- [[larp-gpu - draw (tests)]]
- [[larp-gpu - draw water (full-resolution water reflection resolve)]]
- [[larp-gpu - indirect]]
- [[larp-gpu - root signature and samplers]]
- [[larp-gpu - list]]
- [[larp-gpu - query]]
