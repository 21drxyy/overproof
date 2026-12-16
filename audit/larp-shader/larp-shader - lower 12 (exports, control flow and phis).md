---
crate: larp-shader
files:
  - crates/larp-shader/src/emit/lower.rs lines 17561-18466 (of 19945)
lines: 906
tags: [audit, audit/larp-shader, topic/shader-translation, topic/control-flow, topic/exports]
aliases: [export, storeOutput, colour export, depth export, conditional export, discard, clip distance, mesh export, emitIndices, primitive culling, exit, branch translation, loop limit, loop iteration cap, count_iteration, LARP_LOOP_LIMIT, loop report, abort block, critical edges, phis, fill_phis, live_edges, join values]
---
# Shader lowering, part 12: exports, branches, loop limits and joins (phis)

**In one paragraph:** At the end of a console shader, `exp` instructions hand results to the next stage: colours and depth for a pixel shader, positions and attributes for a vertex or mesh shader, triangle indices for a mesh shader. This part turns those into DXIL output stores. It also translates every block's ending (jump, two-way branch, end of program), adds the safety counter that stops runaway loops from freezing the GPU, and finally fills in the "phi" joins: the places where two code paths meet and a register's value depends on which path was taken. Important for the owner: the loop safety cap is much tighter than its name suggests (128 iterations in pixel shaders), and the comments describe it as a temporary measure against GPU hangs.

## At a glance
| | |
|---|---|
| Job | Outputs (`export`, `emit_indices`), block terminators (`exit`), loop counters, phi filling |
| Runs on | Compile worker threads |
| Hot path? | Generated branch/loop code runs per thread; loop counters add work per iteration |
| Depends on | parts 2 (`LOOP_LIMIT`), 5 (`mask_dword`), 7 (`gone_site`, `wave_wide`, guards), [[larp-shader - mesh shader exact output counts (meshexact.rs, meshcounts.rs)]], `super::loop_limit()` / `super::loop_report()` in [[larp-shader - emit (translation entry and form selection)]] |
| Used by | `inst` (export), `run` (exit, fill_phis) |

## How it works

### `export` (`lower.rs:17561-17836`)
- Compressed exports refused. A guarded (conditional) export is allowed only in pixel shaders for the final export (or one before it under the same guard): lanes outside the guard are `discard`ed (`lower.rs:17572-17592`). Otherwise "a conditional export".
- Mesh primitive exports go to `emit_indices`.
- Target mapping: colours through `color_outputs` (part 1), position 0 to `SV_Position`, depth/stencil/coverage to their system values, parameters by row/column, `pos1`/`pos2` to clip then cull distances (render-target/viewport index exports refused) (`lower.rs:17657-17706`).
- 16-bit outputs: each half widened with `legacyF16ToF32` and written as a 32-bit float (`lower.rs:17614-17649`, `lower.rs:17777-17789`).
- Mesh: each lane writes its own vertex/primitive; guarded against the declared maxima and, with `LARP_MESH_EXACT=1` live, against the program's own counts (`lower.rs:17724-17769`). Uses `storeVertexOutput`/`storePrimitiveOutput`; linked vertices skip unread columns.
- `emit_indices` (`lower.rs:17840-17907`): unpacks three 10-bit indices (mask from `corner_index_mask`), culls the primitive (all indices 0) if bit 31 is set or an index names a vertex no lane writes, then `emitIndices`.
- `unnamed_row` (`lower.rs:17911-17932`): the 2020 compiler's zeroed mesh output entry.

### `exit`: block terminators (`lower.rs:17934-18083`)
- **Jump**: to a loop header backwards: count the iteration, go to the header if under the limit, else to the abort block. Forward: plain branch, starting a loop counter at 0 if entering a loop.
- **Branch**: condition from `wave_wide` (branches the wave takes together), a single atom (with negation folded), or the full lane boolean. Behind a stripped branch, a gone wave (or lone lane) is forced out of the region's loops via `ir::ways`, and a scalar SCC test is overwritten to match (`lower.rs:17973-18034`). Refused: "a loop a lane outside its masks cannot leave by them". Back edges AND/OR the condition with the iteration counter test. The comment notes an XOR of a compare in a loop exit hung the AMD driver (`lower.rs:18038-18039`). Critical edges get their own blocks, as DXC emits them (`edge`).
- **End**: a pixel lane leaving without its final export is discarded (it was killed).
- **Indirect**: refused.

### Loop counters and the real limits (`lower.rs:18085-18153`)
`enter_loop` starts a counter at 0; `count_iteration` adds 1 and compares with the limit:
| Stage | Default limit (`LOOP_LIMIT` unchanged) |
|---|---|
| Pixel | **128** iterations (`1 << 7`) |
| Vertex or mesh (no thread group) | **256** (`1 << 8`) |
| Compute | **4,096** (`1 << 12`) |
| Any, when `super::loop_limit()` returns another value | that value |

The comment (`lower.rs:18102-18112`) explains: a loop that never meets its exit (data the host has not mirrored yet) ran a million iterations per pixel and hung the GPU until Windows reset it (PS_Textured_Eight). Earlier limits (1,024 / 4,096 / 65,536) still lost the card in the opening cutscene; with 64 it ran. They are marked to be raised "once shaders stop reading data that is not there yet". With the loop report on (`super::loop_report()`), stopped lanes report program hash and loop offset through `report_loop`. `abort_block` discards (pixel) and returns.

### `edge` (`lower.rs:18156-18171`)
Splits critical edges (target with two or more predecessors, forward edge) with an empty block.

### Joins: `live_edges`, `fill_phis`, `fill_round` (`lower.rs:18173-18462`)
- `live_edges` (`lower.rs:18187-18252`): which incoming edges of a phi can actually reach a read, tracking up to 4 (`MAX_KNOWN`) branch conditions per path and discarding contradictory paths. Per-shader `unread` rules mark edges dead.
- `fill_phis` (`lower.rs:18254-18282`): rounds of `fill_round` until no new joins appear; if a join was first read during filling, re-checks zeroed edges and retries if one became live; finally fills loop counter phis.
- `fill_round` (`lower.rs:18287-18462`): mask joins (with stripped-form `stays` for EXEC), made-value joins, data joins and free joins. For data joins, an incoming value that is missing becomes 0 if the edge is dead or the register is "dead" (never read as a number); a lane mask joined with numbers becomes its ballot (compute); an SCC "some lane" joined with a scalar test is the wave's answer only if the branch is wave-wide, else retry with `need`. Live but missing values cause `Stop::Retry(value)` so the next attempt marks that value missing.

### `interp_mode` start (`lower.rs:18465-18466`)
The doc comment and signature of `interp_mode` begin here; the function is described in part 13.

## File by file
- **`crates/larp-shader/src/emit/lower.rs` lines 17561-18466**: `export`, `emit_indices`, `unnamed_row`, `exit`, `enter_loop`, `count_iteration`, `abort_block`, `edge`, `live_edges`, `fill_phis`, `fill_round`, and the first lines of `interp_mode`. No tests in this range.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `export` | `lower.rs:17561` | All exports |
| `emit_indices` | `lower.rs:17840` | Mesh triangle indices with culling |
| `exit` | `lower.rs:17934` | Block terminators |
| `count_iteration` | `lower.rs:18097` | Loop counter and limit |
| `abort_block` | `lower.rs:18140` | Where stopped lanes go |
| `edge` | `lower.rs:18156` | Critical edge splitting |
| `live_edges` | `lower.rs:18187` | Which phi edges matter |
| `fill_phis` / `fill_round` | `lower.rs:18254` / `lower.rs:18287` | Join filling |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| Loop limits | 128 pixel, 256 vertex/mesh, 4,096 compute | Iterations before a lane is stopped | `lower.rs:18113-18118` |
| `super::loop_limit()` | `LOOP_LIMIT` (2^20) means "use the per-stage defaults" | An explicit value overrides all stages (env var name defined in `emit/mod.rs`, **(unsure)**) | `lower.rs:18113` |
| `super::loop_report()` | off **(unsure)** | Report stopped loops by shader hash | `lower.rs:18077`, `lower.rs:18121` |
| `LARP_MESH_EXACT` | see meshexact | Guards exports by real counts | `lower.rs:17749-17761` |
| `MAX_KNOWN` | 4 | Branch conditions tracked per path in `live_edges` | `lower.rs:18188` |
| by_hash `unread` | none | Dead phi edges per shader | `lower.rs:18213-18220` |

## Log messages
No direct log writes; the loop report emits records through `report_loop` that the host logs (name of the log line is outside this file, **(unsure)**). Refusals: "an export I/O raising did not see", "a compressed export", "a conditional export", "render-target or viewport index exports", "clip, cull or point-size exports", "a primitive export", "a 16-bit output the stage data does not mark", "a primitive export without its indices", "a loop a lane outside its masks cannot leave by them", "an indirect jump", "a lane-mask join of an untracked mask", "a join of values made of scalars without a number", "a join of values made of scalars that did not lower"; retries "an SCC joined with SGPR values", "a join of mismatched values".

## Performance
- **Loop counters** add a phi, an add and a compare to every loop iteration (and an AND/OR into the branch). Negligible per iteration, but they are in every loop of every shader except literal-count loops.
- **Critical edge blocks** are free after the driver's compiler.
- **Mesh culling by degenerate triangles** costs rasteriser setup for every culled primitive slot (see part 7).
- `live_edges` is a worklist over paths with condition sets; with many joins it can be slow to compile but is bounded by `MAX_KNOWN`.

## Risks, bugs and oddities
- **Pixel loops are cut at 128 iterations** (`lower.rs:18114`). Any console pixel shader that legitimately loops more (for example ray marching for volumetric fog, screen-space reflections, parallax occlusion, or light lists with many lights per tile) will stop early: lanes past the cap are discarded (pixel) and simply vanish. This could show as missing pixels, holes or flicker in effects. Medium confidence that some effect is affected; the comment calls it a "shortcut" to be revisited (`lower.rs:18107-18112`).
- Compute loops past 4,096 (for example light culling over many lights, BVH builders) are cut short too; work is silently dropped (medium).
- The loop report exists to find such cases; it should be run once on the owner's machine.
- Conditional exports in non-pixel stages are refused (shader fallback).

## How it could be improved
1. **Run with the loop report enabled** through a play session and list which shaders hit the cap; raise limits per shader (by hash) where the loop is legitimate. **[visual] [stability]** impact high for correctness, effort small.
2. **Make the per-stage limits configurable** by environment variable or settings.ini separately for pixel/vertex/compute, so the owner can trade hang safety for correctness. **[visual]** impact medium, effort small.
3. **Count iterations only in loops that read memory-dependent exit conditions** (a loop whose trip count depends only on constants or uniform constant-buffer values cannot run forever on missing data). Saves the counter and avoids false cuts. **[low-end] [visual]** impact medium, effort medium.
4. **Pass exact mesh counts** (see part 7) so culled slots are not processed. **[low-end]** impact medium, effort medium.

## Related
- [[larp-shader - lower 02 (lane, wave and LDS analysis)]] (`LOOP_LIMIT`)
- [[larp-shader - lower 04 (setup, sections and the run loop)]] (counter creation, `fill_phis` call)
- [[larp-shader - lower 07 (cross-lane, guards and LDS)]] (stripped forms)
- [[larp-shader - lower 13 (helpers and tests)]]
- [[larp-shader - mesh shader exact output counts (meshexact.rs, meshcounts.rs)]], [[larp-shader - emit (translation entry and form selection)]]
