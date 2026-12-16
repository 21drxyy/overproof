---
crate: larp-shader
files:
  - crates/larp-shader/src/emit/bitcode/opt.rs lines 8888-10002 (1115 lines)
lines: 1115
tags: [audit, audit/larp-shader, topic/shader-optimizer, topic/register-pressure, topic/memory-loads, topic/gpu-time]
aliases: [relieve_pressure, split_integer_lifetime, remat_last_use, schedule_reads, schedule_read_window, delay_input_casts, local_inputs, local_heap_values, bindless_wide, shadow_cs_relief, schedule_room, cheap_integer, heap_address, is_tagged_heap_shift, coalesce_raw_loads, widen_regions, split_wrapping_sum, row_aligned_address, fuse_cbuffer_rows, lane_local_use, sink_stage_inputs, raw_load_terms_offset, LARP_SHADOW_CS_RELIEF, LARP_INPUT_CASTS, LARP_LOCAL_INPUTS, LARP_BINDLESS_WIDE, LARP_REMATERIALIZE, LARP_SCHED_LOADS, LARP_ADA_FEEDBACK, LARP_ABI_WIDE_LOADS, LARP_GFX_REG_OPT, wide loads, load coalescing, constant buffer row fusion, interpolator sinking, register pressure, rematerialization, load scheduling]
---
# Shader optimizer: register-pressure relief, wide buffer loads and pixel-input sinking

**In one paragraph:** After the Xbox shader has been translated into DXIL (the bytecode format Windows D3D12 drivers accept), Overproof runs its own optimizer over it before handing it to the NVIDIA driver. This slice of `opt.rs` holds the "back half" passes that reshape where values live and how memory is read: (1) **register-pressure relief** copies cheap integer math next to its last use and moves memory reads earlier so their latency is hidden, steered by optional per-shader NVIDIA profiling numbers; (2) **wide-load coalescing** turns 2-4 neighbouring 4-byte buffer reads into one 8/12/16-byte read; (3) **constant-buffer row fusion** turns several reads of the same 16-byte constant row into one; (4) **stage-input sinking** moves pixel-shader interpolated inputs down into the branch that actually uses them; (5) small clean-ups that merge duplicate input reads and duplicate bindless-heap handle math. Fewer, wider memory requests and fewer simultaneously live registers mean more warps can run at once on the GPU (better "occupancy"), which directly cuts GPU time on a GPU-limited PC.

## At a glance
| | |
|---|---|
| Job | Late reshaping passes on the translated DXIL module: rematerialize/reschedule for register pressure, coalesce raw buffer loads, fuse constant-buffer row reads, sink pixel interpolator loads, dedup inputs and heap handles |
| Runs on | Shader translation worker threads, once per shader when it is translated (not per frame). Results are cached with the compiled shader **(unsure: caching lives outside this file)** |
| Hot path? | Not a per-frame CPU path. It is on the shader-compile path (affects hitching when a new shader appears) and its *output* is on the GPU hot path every frame |
| Depends on | [[larp-shader - bitcode opt (overview and pass pipeline)]], [[larp-shader - bitcode opt (sinking, rematerialization and register pressure)]] (liveness via `compute_liveness_info`), [[larp-shader - bitcode opt (integer ranges and idiom folding)]] (`unsigned_max`, `low_bits_zero`, `umin_limit`), [[larp-shader - bitcode opt (memory reads, descriptors and raw-load coalescing)]] (`raw_srv_load`, `split_byte_address`, `material_read`), [[larp-shader - bitcode opt (merge, CSE and control-flow cleanup)]] (`rewrite_values`, `heap_index_kinds`, `nonwrapping_max_sum`) |
| Used by | The pass pipeline in `optimise_with_profile_and_branches` (`crates/larp-shader/src/emit/bitcode/opt.rs:2107`) |

## How it works

Pass order in the pipeline that matters for this slice (all in `crates/larp-shader/src/emit/bitcode/opt.rs`):
- Inside the up-to-6-round fixpoint loop: `fuse_cbuffer_rows` (`:2125`, when the `WIDE` pass bit is set and wide loads are on) and `coalesce_raw_loads` (`:2150`).
- Once after the loop: `local_heap_values` + `coalesce_raw_loads` again (`:2256-2262`).
- At the very end, only when the `DEAD` and `REUSE` bits are set: `relieve_pressure` (`:2301-2311`), then for pixel shaders `sink_stage_inputs` and `local_inputs` (`:2315-2320`). The comment at `:2313` says this is last on purpose so no later pass undoes the moves.

### 1. Per-shader NVIDIA feedback (`AdaObservation`, read here, defined at `:889`)
Plain words: the owner (or a tool) can feed in measurements taken with an NVIDIA profiler for specific shaders: how many registers the driver used, whether it spilled, and how often the warps stalled waiting on memory ("long scoreboard" stalls). The optimizer then picks a different strategy for that one shader.

Technical: `AdaObservation::current()` (`:896`) returns `None` unless a shader hash is set and the host GPU is NVIDIA (`:900`). It parses `LARP_ADA_FEEDBACK` once, as `hash16hex=registers:spills:long_scoreboard` records separated by commas, max 256 records (`:906-934`). Registers must be 1-255, long-scoreboard 0-100 (`:919-921`). `pressure()` is true if the shader spilled or used more than 80 registers (`:941-943`). The name "Ada" points at RTX 40 measurements, but the code only checks "is NVIDIA" so it would apply on an RTX 2070 too if the variable is set.

### 2. `relieve_pressure` (`:8913`)
Plain words: a GPU core holds a fixed pool of registers shared by all warps. If one shader needs many registers at once, fewer copies of it run in parallel, so the GPU cannot hide memory waits. This pass either (a) recomputes a cheap integer value right where it is needed instead of keeping it alive for a long stretch, or (b) moves a memory read earlier in its block so the wait overlaps other work.

Technical:
- Computes the dominator tree and per-block peak live values (`:8914-8915`).
- `pressure` = feedback says this shader spills or uses >80 registers; `latency` = feedback says no pressure, long-scoreboard stalls >= 25 and the measured register count has room (`:8916-8920`).
- Blocks with fewer than 12 instructions are skipped (`:8922`).
- Rematerialization (only if `LARP_REMATERIALIZE` on, `:2305`): when the block's peak live count is at least 48 (32 under measured pressure), it calls `split_integer_lifetime` with minimum gap 16 under pressure, else `remat_last_use` (gap 24) (`:8925-8931`, `:8945-8947`).
- Scheduling (only if `LARP_SCHED_LOADS` on, `:2306`): if `schedule_room(peak)` and the measured registers (if any) also have room, it calls `schedule_read_window(b, 24, true)` when latency-bound, otherwise `schedule_reads(b)` (window 12, no material reads) (`:8932-8941`).
- `schedule_room(peak)` (`:8894`): finds the first of the register "buckets" 40, 48, 64, 80 that is >= peak and requires 5 spare slots. These look like occupancy thresholds (warps per SM step down at register-count boundaries) **(unsure: the exact NVIDIA thresholds the numbers model)**.

### 3. `split_integer_lifetime` (`:8949`)
Plain words: if a value like `a + b` is used once early and once much later, keep only the early copy and recompute `a + b` just before the late use, so the register holding it can be reused in between.

Technical: walks the block, records each operand's last use position (`:8954-8958`). At a use that is the *last* use (`last[&v] == pos`), at least `min_gap` instructions after the previous use, of a "cheap integer" source (32-bit add/sub/or/and/xor/shifts or a 32-bit compare, `cheap_integer` at `:8901`), it clones the source instruction right before this use (`:8989-8994`). It only does so if every input of the source is still live past this point (`:8979-8988`) so cloning does not extend other lifetimes, and pins those inputs so they are not cloned in turn (`:8983`). Note: the clone is pushed immediately before the user, which also shortens the original's live range.

### 4. `schedule_read_window` (`:9005`)
Plain words: move a buffer or texture read up past a few unrelated arithmetic instructions, so the GPU starts the read sooner.

Technical: for each raw SRV load (`raw_srv_load`), `dx.op.textureLoad.*`, or (with `explicit_lod`) a material read (`:9014-9019`), it walks backwards up to `window` instructions over pure `Bin/Cast/Cmp/Select` that are not its own arguments (`:9021-9032`) and rotates the load to the front of that stretch (`:9033`). `floor` stops two loads from crossing (`:9034`). It does not move a load past another load, store or call.

### 5. `delay_input_casts` (`:9039`) and `local_inputs` (`:9105`)
Plain words: pixel shaders read interpolated inputs ("varyings", e.g. texture coordinates). Reading them all at the top keeps them all alive in registers. These passes move each input read down to just before its first use, and merge duplicate reads of the same input.

Technical:
- `local_inputs` runs only if the module declares `dx.op.loadInput.*` (`:9106`) and only when `LARP_LOCAL_INPUTS` is on (`:2318`) and the module is a pixel shader with `LARP_GFX_REG_OPT` on (`gfx_reg`, `:1002`).
- If `LARP_INPUT_CASTS` is on (`:9110`) it first runs `delay_input_casts`: in blocks of >= 12 instructions, for each constant-argument `loadInput` used exactly once (`:9085`), whose only use is a `bitcast`/`zext` cast, and the cast's first use is at least 8 instructions later, in the same "epoch" (no write or cross-lane op between, `:9081-9083`) and lane-local (`:9071`), it moves the cast down to just before that use (`:9089-9100`).
- Main loop: per block, each `loadInput` with all-constant args is deduplicated against an earlier identical one (`:9124-9127`); unique ones are held in `pending` and emitted just before their first user (`:9132-9138`); unused ones go at the block end (`:9141`). Then all uses of duplicates are rewritten (`:9144`).

### 6. `sink_stage_inputs` (`:9802`)
Plain words: if an interpolated input is only used inside an `if` branch, move the read into that branch, so the register is only occupied when (and where) the branch runs.

Technical: needs >= 2 blocks and some `loadInput` (`:9803-9813`). Two rounds (`:9818`): round 0 moves `bitcast`/`zext` casts of inputs, round 1 moves the `loadInput` calls themselves (`:9823-9827`). For each candidate it computes the lowest common dominator (`tree.common`) of all its uses, counting phi uses at the incoming edge's block (`:9840-9866`). Values used by non-lane-local instructions (anything but plain math, casts, selects, extracts, demand-propagating calls or `storeOutput`, see `lane_local_use` at `:9788`) are pinned (`:9853-9860`), as are values used in unreachable blocks (`:9867-9881`). The destination is walked up the dominator tree so it never goes into a deeper loop (`:9890-9892`) and must be dominated by the original block (`:9893`). Moved instructions are prepended to the destination block (`:9904-9912`). Note `changed` is not reset per round, so round 1 runs its rewrite even if only round 0 found work — harmless.

### 7. `local_heap_values` (`:9152`)
Plain words: bindless resource access (looking up a texture/buffer in a big descriptor heap by index) generates repeated handle-creation and clamp math. This pass removes repeats within a block and drops clamps proven useless, without merging a "uniform" index with a "non-uniform" one (that merge crashed AMD's driver, per the comment at `:9153-9155`).

Technical: per block, for `createHandleFromHeap`, `annotateHandle` and `dx.op.binary.i32` calls: a `umax(x, x+k)` that cannot wrap becomes the sum (`nonwrapping_max_sum`, `:9178-9184`); a `umin(base, limit)` with `unsigned_max(base) <= limit` becomes `base` (`:9185-9193`); otherwise identical calls are deduplicated (`:9194-9205`). `index_kinds` (from `heap_index_kinds`) blocks merges between different uniformity kinds and is OR-propagated on merge (`:9156-9161`). Runs only with `LARP_BINDLESS_WIDE` and wide loads on and the `DEAD` bit (`:2257`).

### 8. `coalesce_raw_loads` / `widen_regions` (`:9282`, `:9286`) — the big one in this slice
Plain words: the translated shader often reads a structure field by field: four separate 4-byte reads at addresses X, X+4, X+8, X+12. The GPU can fetch all 16 bytes in one instruction. This pass finds such neighbours in the same block and merges them into one wide read, rewriting the uses to pick the right lane. Fewer memory instructions means less memory-pipeline traffic and fewer stalls.

Technical:
- `only_extract_uses` (`:9290-9312`): a load qualifies only if every use is an `extract` of lane 0-3 (not a phi, not a branch condition, not a whole-value use).
- Memory "regions" (`:9352-9364`): each write bumps `region_id` so loads are never merged across a store. With wide loads on (`LARP_ABI_WIDE_LOADS`), only writes that `may_change_buffers` split regions, so texture/output stores do not block merging.
- Candidates (`:9365-9431`): raw SRV loads with undefined element offset, alignment 4, mask 1/3/7 (1-3 dwords). The address is decomposed into sorted symbolic `terms` + constant byte `off` either via `heap_address` (bindless heap + `LARP_BINDLESS_WIDE`) or `raw_load_terms_offset`. Offsets >= 256 MB are rejected (`:9401`). Candidates are grouped by (region, handle, terms (+shift guard), 2 GB clamp, alignment block, function, heap shift guard) (`:9409-9419`).
- Run building (`:9442-9485`): sorted by offset; runs of non-overlapping dword-aligned pieces up to 16 bytes, allowing a gap ("hole") of 4 bytes (8 with wide loads, `:9288`). In "tight" mode (shift guard or alignment block, and not `aggressive_wide`) holes are 0 and the run's instructions must be within 48 positions (`:9450-9453`). With an alignment block, the run must not cross an aligned 8/16-byte block (`:9477`) because the guarded address math only proves alignment within it.
- The address of the merged load must be available at the earliest load position (`is_before`, `:9493-9510`). If the lowest load's address was computed later, the pass rebuilds it at the top: adds the terms and offset (`:9518-9542`), re-applies the shift guard with `umax` (dx opcode 39, `:9543-9568`) and the 2 GB clamp with `umin(…, 0x7fffffc0)` (dx opcode 40, `:9569-9589`).
- Rewrite (`:9595-9621`): the lowest load gets the new address and mask `(1<<dwords)-1` and is moved to the earliest position; others are removed; every `extract(old, k)` is redirected to `extract(wide, lane)` (`:9645-9653`).

Helpers: `heap_address` (`:9221`) strips the `umin(…, 0x7fffffc0)` clamp and a `umax(x, x+shift)` shift guard with `shift <= CONSTANTS_REACH` (or, with `LARP_NEXTGEN_CODEGEN`, a "tagged heap shift" select whose high side is 16-aligned, `is_tagged_heap_shift` at `:9211`), splits the rest into wrapping-add terms, then requires all terms to be 16- or 8-byte aligned to set an alignment block (`:9256-9274`). `raw_load_terms_offset` (`:9917`) is the non-bindless version; it also peels one `term + k` where the root is 8/16-aligned to widen the constant offset and set an alignment block (`:9954-9986`). `split_wrapping_sum` (`:9657`) splits `a + b` and `a | k` (when `k` only touches bits known zero in `a`) up to depth 6.

### 9. `fuse_cbuffer_rows` (`:9695`)
Plain words: constant buffers are read in 16-byte rows ("cbufferLoadLegacy"). When the translated code reads row `addr >> 4` several times with addresses that differ only inside the row, all those reads are the same row; keep one. It also replaces the "which dword inside the row" math with a constant when the address is known to be row-aligned plus a constant.

Technical: walks blocks in dominator order. A `cbufferLoadLegacy` whose row index is `at >> 4` or `ubfe(28, 4, at)` (dx opcode 52, `:9728-9741`) is keyed by (function, handle, row-aligned terms, `offset >> 4`); an earlier identical key in the same block, or (with `cross_block`, i.e. CSE scope `AllCrossBlock`) in a dominating block, replaces it (`:9746-9753`). `ubfe(2, 2, at)` and `(at >> 2) & 3` become the constant `(offset >> 2) & 3` (`:9714-9723`, `:9755-9770`, `:9775-9777`). `row_aligned_address` (`:9684`) requires every non-constant term to have its low 4 bits zero.

### 10. `shadow_cs_relief` (`:8888`)
A one-shader switch: true only when the shader hash is `0x922e1d0ee1e19a85` and `LARP_SHADOW_CS_RELIEF` is on. It is consumed by `simplify_select_trees` (`:10004`, see [[larp-shader - bitcode opt (late rewrites, loop hoisting and wave uniformity)]]) to turn off one select-tree rule for that (shadow compute) shader.

## Which of these matter most on an RTX 2070
1. **`coalesce_raw_loads`** — high. Turing issues one memory instruction for a 16-byte load instead of four; the NVIDIA driver compiler can sometimes vectorise adjacent loads itself, but it often cannot prove the addresses are related when they come through clamps/`umax` guards (which this pass understands). Likely survives into the driver's code.
2. **`fuse_cbuffer_rows`** — medium. NVIDIA's driver usually CSEs identical constant loads already, but it cannot see through the computed-address forms handled here.
3. **`sink_stage_inputs` / `local_inputs`** — medium for pixel-heavy scenes; the driver may also schedule interpolation, but moving it into a branch it cannot always do.
4. **`relieve_pressure`** — low-medium; the NVIDIA compiler does its own scheduling and register allocation, which largely overrides DXIL instruction order. It mostly matters when `LARP_ADA_FEEDBACK` targets a known-spilling shader.

## File by file
- `crates/larp-shader/src/emit/bitcode/opt.rs` lines 8888-10002: the pressure-relief helpers (`shadow_cs_relief` through `schedule_read_window`), pixel input passes (`delay_input_casts`, `local_inputs`), bindless helpers (`bindless_wide`, `local_heap_values`, `is_tagged_heap_shift`, `heap_address`), raw load coalescing (`coalesce_raw_loads`, `widen_regions`, `split_wrapping_sum`, `raw_load_terms_offset`), constant-row fusion (`row_aligned_address`, `fuse_cbuffer_rows`), and stage-input sinking (`lane_local_use`, `sink_stage_inputs`). Lines 10000-10002 are the doc comment of `simplify_select_trees`, covered in the next note. Tests for these passes live in [[larp-shader - bitcode opt (tests)]] (for example `coalesces_two_three_and_four_raw_dwords_with_original_extracts`, `abi_wide_fuses_same_cbuffer_row_loads`, `gfx_reg_sinks_pixel_stage_input_into_branch`).

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `shadow_cs_relief` | `opt.rs:8888` | Per-hash switch disabling one select-tree rule |
| `schedule_room` | `opt.rs:8894` | Is the peak at least 5 below the next 40/48/64/80 register bucket |
| `cheap_integer` | `opt.rs:8901` | 32-bit add/sub/logic/shift or compare: safe to recompute |
| `relieve_pressure` | `opt.rs:8913` | Chooses remat vs. load scheduling per block, using liveness and NVIDIA feedback |
| `remat_last_use` | `opt.rs:8945` | `split_integer_lifetime` with gap 24 |
| `split_integer_lifetime` | `opt.rs:8949` | Clones cheap integer defs before far last uses |
| `schedule_reads` / `schedule_read_window` | `opt.rs:9001` / `:9005` | Hoists loads above nearby pure arithmetic |
| `delay_input_casts` | `opt.rs:9039` | Moves casts of input reads down to their use |
| `local_inputs` | `opt.rs:9105` | Dedups `loadInput` and places each before first use |
| `bindless_wide` | `opt.rs:9147` | Reads `LARP_BINDLESS_WIDE` |
| `local_heap_values` | `opt.rs:9152` | Dedups heap handles and drops useless umin/umax on heap indices |
| `is_tagged_heap_shift` | `opt.rs:9211` | Recognises a select between a 16-aligned value and a small shift |
| `heap_address` | `opt.rs:9221` | Decomposes a bindless heap byte address into terms, offset, clamp, bias, alignment |
| `coalesce_raw_loads` / `widen_regions` | `opt.rs:9282` / `:9286` | Merges adjacent raw buffer dword loads into 2-4 dword loads |
| `split_wrapping_sum` | `opt.rs:9657` | Splits add/or chains into terms + constant |
| `row_aligned_address` | `opt.rs:9684` | Terms all 16-byte aligned |
| `fuse_cbuffer_rows` | `opt.rs:9695` | Dedups same-row constant buffer loads, constant-folds dword-in-row math |
| `lane_local_use` | `opt.rs:9788` | Use that only needs its own lane's value |
| `sink_stage_inputs` | `opt.rs:9802` | Moves input loads/casts to the common dominator of their uses |
| `raw_load_terms_offset` | `opt.rs:9917` | Non-bindless address decomposition for coalescing |

## Settings and environment variables
All switches use `env_switch_on` (`crates/larp-shader/src/emit/lower.rs:502`): **on when unset**; off only for `0`, `off` or `false` (case-insensitive). Each is read once per process (`OnceLock`).

| Name | Default | Effect | Read at |
|---|---|---|---|
| `LARP_ADA_FEEDBACK` | empty | Per-shader NVIDIA profile data `hash=regs:spills:longScoreboard,...` (max 256); drives `relieve_pressure` choices; NVIDIA hosts only | `opt.rs:906` |
| `LARP_REMATERIALIZE` | on | Enables integer rematerialization in `relieve_pressure` | `opt.rs:2305` |
| `LARP_SCHED_LOADS` | on | Enables load hoisting in `relieve_pressure` | `opt.rs:2306` |
| `LARP_LOCAL_INPUTS` | on | Enables `local_inputs` (pixel shaders, with `LARP_GFX_REG_OPT`) | `opt.rs:2318` |
| `LARP_INPUT_CASTS` | on | Enables `delay_input_casts` inside `local_inputs` | `opt.rs:9110` |
| `LARP_GFX_REG_OPT` | on | Gates `sink_stage_inputs` and `local_inputs` (pixel stage only) | `opt.rs:147` via `gfx_reg` `:1002` |
| `LARP_ABI_WIDE_LOADS` | on | Wider holes (8 bytes), regions split only by buffer-changing writes, enables `fuse_cbuffer_rows` | `opt.rs:111` via `abi_wide` `:996` |
| `LARP_BINDLESS_WIDE` | on | Bindless heap address decomposition in coalescing; `local_heap_values` | `opt.rs:9149` |
| `LARP_NEXTGEN_CODEGEN` | on | Allows tagged-heap shift recognition in `heap_address` | `opt.rs:120`, used `:9244` |
| `LARP_SHADOW_CS_RELIEF` | on | For hash `0x922e1d0ee1e19a85` only: disables "rule zero" of `simplify_select_trees` | `opt.rs:8891` |
| Constants | — | Remat threshold 48 (32 under pressure), gap 24 (16 under pressure); min block 12 insts; schedule windows 12 / 24; register buckets 40/48/64/80 + 5; feedback pressure >80 regs; latency >= 25% long scoreboard; coalescing max 16 bytes, hole 4/8 bytes, tight span 48; cast delay >= 8 insts | throughout |

## Log messages
None. Nothing in this range writes to launcher.log.

## Performance
- **Compile-time CPU cost:** `widen_regions` allocates per-module vectors sized to the instruction count and a `BTreeMap` keyed by `Vec<V>` per block (`:9353`), cloning term vectors per candidate (`:9404`, `:9490`). `split_integer_lifetime` and `local_inputs` use `HashMap`s per block. All linear or near-linear in block size; fine on a 6-core CPU, but they run several times (inside the 6-round loop, then again after it), adding to first-seen-shader compile time. `sink_stage_inputs` builds a dominator tree and loop depths each call.
- `relieve_pressure` recomputes full liveness (`compute_liveness_info`) once per call.
- **GPU effect:** coalesced loads and fused cbuffer rows reduce memory instruction count; sinking inputs and rematerialization lower register peaks, which raises occupancy on Turing (64K 32-bit registers per SM; occupancy steps at register counts like 32/40/48/56/64/72/80/96/128 per thread **(unsure: which buckets the code intends)**).
- No video memory impact.

## Risks, bugs and oddities
- `schedule_room` buckets (40, 48, 64, 80, `:8895`) do not cover > 80; a block peak > 75 never gets scheduling. Probably intended (no room) but undocumented. Confidence: medium.
- `LARP_ADA_FEEDBACK` keys only on shader hash and only checks "is NVIDIA" (`:900`), so measurements taken on an RTX 40 card would be applied as-is on an RTX 2070, where register file and latency behave differently. Confidence: high.
- `split_integer_lifetime` clones at the last use even when the operand is defined in another block (`V::Inst(src)` from anywhere, `:8968`); inputs are checked as "live past pos" only by their use positions *in this block* (`last.get(&input)` `:8982`). An input defined in another block and not used later in this block counts as not live, so the clone is skipped — conservative, OK. Confidence: low risk.
- `sink_stage_inputs`'s `changed` flag is shared across the two rounds (`:9817`, `:9901`), so round 1 rebuilds bodies even with nothing moved in that round. Wasted work, not a bug. Confidence: high.
- `widen_regions` does not consult `is_before` for every run member's handle, only the lowest one (`:9496`); all members share the handle by the grouping key, so OK. Confidence: low risk.
- `fuse_cbuffer_rows` with `cross_block` reuses a dominating read across blocks without checking for intervening constant buffer writes; constant buffers are read-only in shaders, so this is correct. Confidence: high (no bug).
- `local_heap_values` comment ties the uniform/non-uniform separation to an AMD driver crash (`:9153-9155`); the restriction also applies on NVIDIA where it may cost a small dedup opportunity. Confidence: medium.
- `heap_address`'s tagged-shift path returns `(vec![at], 0, false, None, None)` when alignment fails (`:9265-9267`), i.e. the load becomes a singleton group (no merge). Safe.

## How it could be improved
1. **[low-end] [stutter]** Make `LARP_ADA_FEEDBACK` architecture-aware (key by GPU family or store the measuring GPU), and ship a small default table measured on Turing for the heaviest open-world shaders. Impact: medium, effort: medium.
2. **[low-end]** Extend `schedule_room` / remat thresholds with Turing-specific buckets (Turing occupancy changes at different register counts than Ada) selected by the detected GPU. Impact: low-medium, effort: small.
3. **[low-end]** Allow `widen_regions` to merge across blocks when one block dominates the other with no buffer write in between (the same "region" idea), catching field reads split by an `if`. Impact: medium, effort: medium.
4. **[stutter]** Avoid re-running `coalesce_raw_loads` and `fuse_cbuffer_rows` in every one of the 6 fixpoint rounds when nothing load-related changed (track a dirty flag), cutting compile time of new shaders. Impact: low-medium, effort: small.
5. **[low-end]** Extend `sink_stage_inputs` to also sink texture samples whose results are only used inside a branch (with care for derivatives/helper lanes), lowering pixel-shader register peaks. Impact: medium, effort: large.
6. **[maintainability]** Replace magic dx opcodes 39/40/52 and the 0x7fffffc0 clamp with named constants shared with the lowering code. Impact: low, effort: small.

## Related
- [[larp-shader - bitcode opt (overview and pass pipeline)]]
- [[larp-shader - bitcode opt (sinking, rematerialization and register pressure)]]
- [[larp-shader - bitcode opt (memory reads, descriptors and raw-load coalescing)]]
- [[larp-shader - bitcode opt (merge, CSE and control-flow cleanup)]]
- [[larp-shader - bitcode opt (integer ranges and idiom folding)]]
- [[larp-shader - bitcode opt (late rewrites, loop hoisting and wave uniformity)]]
- [[larp-shader - bitcode opt (tests)]]
