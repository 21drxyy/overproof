---
crate: larp-shader
files:
  - crates/larp-shader/src/emit/bitcode/opt.rs lines 946-1859 (914 lines)
lines: 914
tags: [audit, audit/larp-shader, topic/shader-optimizer, topic/register-pressure, topic/occupancy]
aliases: [register pressure, occupancy, liveness, live values, sinking, code sinking, rematerialization, remat, sink_and_rematerialize, compute_liveness_info, peak_live_scalars, count_invariant_heap_handles, loop_depths, is_counted_scalar, is_sinkable_pure, is_remat_cheap, is_remat_zero_or_one_cycle, is_pressure_local_op, is_const_cbuf_load, may_change_buffers, is_bound_handle, SinkRematMode, SINK_THRESHOLD, REMAT_THRESHOLD]
---
# Shader optimizer: register pressure, code sinking and rematerialisation

**In one paragraph:** A GPU runs a shader on many groups of threads at once and hides slow memory reads by switching between them. How many groups fit depends on how many registers each thread needs, which is driven by how many values are "alive" (computed but still needed later) at the busiest point of the shader. This part of the optimiser measures that number ("liveness", "peak live scalars") and, for shaders that are register-heavy, moves cheap calculations closer to where they are used ("sinking") or simply recomputes them next to each use instead of keeping the result alive across the shader ("rematerialisation"). The measurement also drives which optimisation profile a shader gets (see [[larp-shader - bitcode opt (overview and pass pipeline)]]). On a GPU-limited RTX 2070 these are the levers that trade a few extra cheap instructions for more threads in flight.

## At a glance
| | |
|---|---|
| Job | Estimate register pressure; sink and rematerialise cheap pure instructions in high-pressure shaders |
| Runs on | Shader translation threads, once per shader (profile choice at start; `sink_and_rematerialize` near the end of the pipeline, `opt.rs:2294-2300`) |
| Hot path? | No (compile time). Its output affects GPU time every frame |
| Depends on | `dominator_tree` ([[larp-shader - bitcode opt (barriers, guarded selects and branch facts)]]), `class`/`effects`, `is_host_table_read`, `is_promoted_root_srv_load`, `descriptor_op`, `key_of` ([[larp-shader - bitcode opt (memory reads, descriptors and raw-load coalescing)]]), `int_k`/`int_bits` ([[larp-shader - bitcode opt (integer ranges and idiom folding)]]) |
| Used by | `opt_config_for` (profile choice, `opt.rs:1869-1870`), `optimise_with_profile_and_branches` (`opt.rs:2298`), `merge`'s `LocalPressureOps` CSE scope (`is_pressure_local_op`), `relieve_pressure` ([[larp-shader - bitcode opt (pressure relief, wide loads and stage inputs)]]) |

## How it works

### Small helpers
- **`loop_depths`** (`opt.rs:948-986`): for every block, how many natural loops contain it. It finds back edges (a predecessor dominated by the header, `opt.rs:952-958`) and walks predecessors back from each tail to the header to collect loop bodies (`opt.rs:961-983`). Cost: O(loops × blocks).
- **`wave_uniform_mode`**, **`abi_wide`**, **`gfx_reg`** (`opt.rs:990-1004`): per-module overrides of the global switches. `gfx_reg` is only true for pixel shaders (`opt.rs:1003`).
- **`is_bound_handle`** (`opt.rs:1009-1020`): a handle from `createHandleFromBinding` (or annotation of one) names a root-signature slot and takes no thread register, so with `LARP_GFX_REG_OPT` on it is not counted as live (`opt.rs:1050-1052`).
- **`may_change_buffers`** (`opt.rs:1023-1044`): whether a write can change what a buffer read returns. Plain `Store` (to the shader's own local/group memory) and texture stores, output stores, mesh outputs and `discard` cannot; everything else is assumed to. Used by the wide-load passes.
- **`is_counted_scalar`** (`opt.rs:1046-1057`): what counts as a live register: any non-void, non-struct value, plus `dx.types.Handle` values (except bound handles when gfx-reg is on). Struct results of calls (e.g. the 4-component result of a buffer load before `extractvalue`) are not counted. **(unsure)** whether that under-counts: a live load result struct holds up to 4 registers until its extracts happen.
- **`is_sinkable_pure`** (`opt.rs:1059-1091`): pure, not a phi/load/store/atomic, extracts only from host-table or cbuffer loads, and not `loadInput` (interpolators are handled separately by `sink_stage_inputs`) or derivatives (unary opcodes 83-86, `DerivCoarseX/Y`, `DerivFineX/Y`, which must stay in uniform control flow).
- **`is_remat_zero_or_one_cycle`** (`opt.rs:1096-1139`): address arithmetic (`getelementptr`), casts (not to/from i1), float negation `0 - x`, integer add/sub/or/and/xor/shift with a constant, and `IMax/IMin/UMax/UMin` with a constant. These cost about one cycle to redo.
- **`is_remat_cheap`** (`opt.rs:1141-1162`): the above plus any float add/sub/mul, any integer ALU op, and non-bool selects.
- **`is_host_table_or_extract`**, **`is_const_cbuf_load`**, **`is_pressure_local_op`** (`opt.rs:1811-1858`): what the `Balanced` profiles keep block-local instead of reusing across blocks: heap handles (and their annotations), host-table reads, constant-row cbuffer loads, promoted root SRV loads and their extracts, and integer ops with a constant. These are all cheap to redo and would otherwise stay alive for the whole shader.

### Liveness (`compute_liveness_info`, `opt.rs:1166-1392`)
Plain words: for every block, which values are still needed when the block starts and ends, and the highest number alive at any point.
1. Record each counted value's defining block (`opt.rs:1172-1179`).
2. Give a compact bit index only to values used outside their own block or by a phi ("cross-block" values) (`opt.rs:1180-1213`). Values used only inside their block are tracked with a small hash set later, which keeps the bit vectors small.
3. Per block, compute use/def/phi-def bit sets and per-edge phi inputs (`opt.rs:1215-1268`).
4. Backward data-flow: `live_out = ∪ (succ.live_in minus succ phi defs) ∪ phi inputs on that edge`; `live_in = use ∪ (live_out − def) ∪ phi defs` (`opt.rs:1270-1317`). Iterates in reverse dominator order, **at most 16 rounds** (`opt.rs:1274`).
5. Walk each block backwards from `live_out`, adding operands and removing definitions, and record the maximum count (`opt.rs:1319-1390`). Instructions that are dead and have no effect are skipped (`opt.rs:1366-1368`).
Returns `(cross_idx, words, live_in, live_out, peak_in_blk, peak)`.

`peak_live_scalars` (`opt.rs:1753-1759`) is the peak alone; it is what `Auto` compares with 56/64/84.

### `count_invariant_heap_handles` (`opt.rs:1763-1809`)
Value-numbers every descriptor operation (via `descriptor_op` and `key_of`) whose operands are constants or other draw-invariant descriptor values, and counts distinct `createHandleFromHeap` among them. ≥10 of these plus a peak ≥64 pushes a shader into `Balanced` (`opt.rs:1872`), because hoisting that many handles would hold that many registers for the whole shader.

### `sink_and_rematerialize` (`opt.rs:1398-1750`)
Runs only for profiles with `sink_remat != None` (the `*Remat*` profiles, or `Auto`→`Balanced` pixel shaders with `LARP_GFX_REG_OPT`), and only if the starting peak is at least `SINK_THRESHOLD = 48` (`opt.rs:1402-1408`).

**Phase 1, cross-block sinking (up to 4 rounds, `opt.rs:1412-1514`).** For each pure instruction, find the nearest common dominator of all its uses (phi uses count at the end of the incoming block, `opt.rs:1429-1435`). If that block is dominated by the current one and different, move the instruction to the start of that block, provided:
- it would not move into a deeper loop, unless the target block is very high pressure (≥ `REMAT_THRESHOLD = 64`) and the op costs ~1 cycle (`opt.rs:1457-1463`);
- moving it makes at most one operand newly live at the target (zero if the result isn't a counted value or it goes into a deeper loop) (`opt.rs:1464-1495`). In plain words: only move it if it does not drag more live values along than it frees.
Repeats so chains of instructions can follow each other down.

**Phase 2, selective rematerialisation (up to 2 rounds, `opt.rs:1516-1653`)**, only when peak ≥ 64. For each cheap, cross-block value not used by a phi:
- it must be live into some block whose peak is ≥ 64 (`opt.rs:1575-1580`);
- it is used in at most 48 other blocks if ~1-cycle, 12 otherwise (`opt.rs:1566-1572`);
- in every using block its operands must already be live there (so the copy adds no new live values), and it must not go into a deeper loop unless tiny and the block is high pressure (`opt.rs:1581-1606`).
Then a clone is placed at the start of each using block and that block's uses are redirected to the clone (`opt.rs:1607-1651`). The original becomes dead if no use remains in its own block, and `drop_dead` removes it (`opt.rs:2299`).

**Phase 3, intra-block sink to first use (`opt.rs:1655-1749`)**, only for `*SinkRemat*` profiles. In blocks with ≥12 instructions, walk backwards; move each pure instruction down to just before its first use in the block (or to the end, if only used later), when this ends the life of at most one operand early (zero if its own result isn't counted).

## File by file
- **`opt.rs` lines 946-1859**: start of `impl Module`: loop depths, per-module switch helpers, what counts as a register, which ops are cheap to move or redo, liveness, the sink/remat pass, peak estimate, invariant heap handle count, and the block-local CSE predicates used by `Balanced` profiles. (`opt_config_for` starts at `opt.rs:1860` and is in [[larp-shader - bitcode opt (overview and pass pipeline)]].)

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `loop_depths` | `opt.rs:948` | Natural loop nesting depth per block |
| `is_bound_handle` | `opt.rs:1009` | Root-signature handle, costs no register |
| `may_change_buffers` | `opt.rs:1023` | Can a write affect buffer reads |
| `is_counted_scalar` | `opt.rs:1046` | Does a value occupy a register in the estimate |
| `is_sinkable_pure` | `opt.rs:1059` | Safe to move |
| `is_remat_zero_or_one_cycle` / `is_remat_cheap` | `opt.rs:1096` / `opt.rs:1141` | Cheap to recompute |
| `compute_liveness_info` | `opt.rs:1166` | Liveness bit sets and peak |
| `sink_and_rematerialize` | `opt.rs:1398` | The three-phase pressure pass |
| `peak_live_scalars` | `opt.rs:1753` | Peak live estimate for `Auto` |
| `count_invariant_heap_handles` | `opt.rs:1763` | Hoistable heap handle count |
| `is_pressure_local_op` | `opt.rs:1830` | Ops kept block-local in `Balanced` |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `LARP_GFX_REG_OPT` | on | Bound handles not counted as live (`is_counted_scalar`); pixel-only `gfx_reg()` | `opt.rs:1003`, `opt.rs:1051` |
| `SINK_THRESHOLD` | 48 live values | Below this, `sink_and_rematerialize` does nothing | `opt.rs:1402` |
| `REMAT_THRESHOLD` | 64 live values | Phase 2 threshold; also "high pressure block" for deeper-loop moves | `opt.rs:1403` |
| Phase rounds | 4 (sink), 2 (remat) | Max iterations | `opt.rs:1413`, `opt.rs:1517` |
| Clone caps | 48 tiny / 12 cheap | Max other using blocks to clone into | `opt.rs:1567` |
| Phase 3 min block | 12 instructions | Smaller blocks are skipped | `opt.rs:1662` |
| Liveness rounds | 16 | Data-flow iteration cap | `opt.rs:1274` |

## Log messages
None.

## Performance
- **GPU:** these passes only run on shaders the heuristics or the per-hash profile table call high-pressure; there they cut live values, which on Turing directly lifts occupancy when it crosses the 32/40/48/64/80/96/128 register steps (NVIDIA allocates registers in fixed granules). The estimate counts SSA values, not real registers after the NVIDIA compiler's own scheduling, so it is a proxy. The NVIDIA compiler also does its own rematerialisation; the gain here is mainly in giving it a shape where long-lived values don't exist in the first place.
- **CPU:** `compute_liveness_info` is called up to 4 + 2 + 1 = 7 times per `sink_and_rematerialize`, plus `peak_live_scalars` from `opt_config_for`. Phase 3 is quadratic per block: for each instruction it scans forward for the first use and then again for later uses of each operand (`opt.rs:1678-1689`, `opt.rs:1728-1736`), so very large straight-line blocks (thousands of instructions, common in big pixel shaders) cost noticeable compile time. `live_local` is a `std::HashSet` with the default SipHash (`opt.rs:1323`), slower than the `Fx` hashers used elsewhere.

## Risks, bugs and oddities
- Liveness stops after 16 rounds (`opt.rs:1274`). Deeply nested loops may not converge, making the peak an under-estimate. Low impact since it's only a heuristic. Confidence: medium.
- Phase 1 checks only loop *depth*, not loop identity (`opt.rs:1457`). An instruction could sink from one loop into a different, sibling loop of equal depth that runs more iterations. Correct results, but potentially more work. Confidence: low.
- `is_counted_scalar` ignores struct-typed results (`opt.rs:1053-1054`), so a 4-wide load result kept alive is counted as its extracts, which happen later. Peak may be under-estimated near wide loads. Confidence: low **(unsure)**.
- Phase 2 clones are appended to `self.insts` without updating `cross_idx`; the next round recomputes liveness, so this is fine, but the clone's own operands are only redirected to clones in the same block (`opt.rs:1622-1632`), relying on dominance order of `tree.order`. Appears correct. Confidence: low risk.
- Phase 3 is the only phase limited to `*SinkRemat*` profiles; no `Auto` path ever enables it (`opt.rs:1886-1891` only enables phases 1-2). Confidence: high (by design).

## How it could be improved
1. **[low-end]** Count registers the way Turing allocates them: map the peak to NVIDIA's allocation steps and only spend extra instructions when it would cross a step that changes occupancy (e.g. from 72 to ≤64). Impact medium, effort medium.
2. **[low-end]** Let `Auto` enable Phase 3 for pixel shaders whose peak is well above 84 (most heavy open-world material shaders), measured with `LARP_ADA_FEEDBACK`-style data on a Turing card. Impact medium, effort small.
3. **[stutter]** Make Phase 3 linear: precompute, per block, the position of each value's first and last use in one pass, instead of rescanning. Impact low-medium (compile time for huge shaders), effort small.
4. **[stutter]** Reuse one liveness computation per phase round and update it incrementally; switch `live_local` to `FxHashSet` or a bit vector. Impact low, effort small.
5. **[maintainability]** Expose the estimated peak and chosen profile per shader in a debug dump so profiles can be tuned against real register counts (from Nsight or driver stats). Impact medium for tuning, effort small.

## Related
- [[larp-shader - bitcode opt (overview and pass pipeline)]]
- [[larp-shader - bitcode opt (pressure relief, wide loads and stage inputs)]] (`relieve_pressure`, `sink_stage_inputs`, `local_inputs`)
- [[larp-shader - bitcode opt (late rewrites, loop hoisting and wave uniformity)]] (LICM, which raises pressure)
- [[larp-shader - bitcode opt (merge, CSE and control-flow cleanup)]] (`LocalPressureOps` scope)
- [[larp-shader - bitcode opt (tests)]]
