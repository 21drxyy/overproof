---
crate: larp-shader
files:
  - crates/larp-shader/src/emit/bitcode/opt.rs lines 2329-3152 (824 lines)
  - crates/larp-shader/src/emit/bitcode/opt/guarded.rs (718 lines)
  - crates/larp-shader/src/emit/bitcode/opt/amd_branches.rs (339 lines)
lines: 1881
tags: [audit, audit/larp-shader, topic/shader-optimizer, topic/control-flow, topic/wave-ops, topic/amd-workarounds]
aliases: [guarded selects, remove_guarded_selects, guard_implies, guards_imply, record_demand, Demand, GuardSet, collect_conjuncts, propagates_demand, branch facts, learn, fold_with_facts, Facts, dominator tree, dominator_tree, reached, bool_not, barriers, dedup_barriers, narrow_barrier_modes, barrier_mode, UAV fence, relax_class_products, class products, lighting gates, material gates, guard_material_work, guard_material_work_with, split_material_arm, private_material_arm, safe_speculative_op, wave fast skip, waveAnyTrue skip, LARP_LIGHTING_GATES, LARP_WAVE_FAST_SKIP, LARP_LOOP_LIGHTING_GATES, LARP_PIXEL_WAVE_SKIP, AmdBranches, branch_on_plain_conditions, fold_ped_search, RX 7800 XT workaround, RDNA 3 workaround, Whiskey]
---
# Shader optimizer: barriers, guarded selects, branch facts and lighting gates

**In one paragraph:** The console's GPU runs 64 threads in lock-step and switches threads off with an execution mask instead of really branching, so the translated shader is full of per-thread "select" instructions ("if this thread is active take the new value, else keep the old one"). This part of the optimiser removes selects whose answer is already known from the conditions under which their result is used, works out what a taken branch proves about its condition, removes duplicate or over-strong memory barriers, and (in `guarded.rs`) rebuilds real "skip this expensive lighting/shadow/material work" branches that the console code had flattened into selects. `amd_branches.rs` holds two narrow workarounds for two specific shaders on Radeon cards; they never run on your NVIDIA card.

## At a glance
| | |
|---|---|
| Job | Remove redundant per-lane selects; derive branch facts; clean barriers; re-create skip branches around expensive work; AMD-only branch workarounds |
| Runs on | Shader translation threads, once per shader. `remove_guarded_selects` at `opt.rs:2194-2206` and `opt.rs:2237-2248`; barriers at `opt.rs:2292-2293`; `guard_material_work` after `optimise`, from `crates/larp-shader/src/emit/shader.rs:1052-1058` |
| Hot path? | No (compile time). Output affects GPU time every frame |
| Depends on | `merge` (uses `learn`/`fold_with_facts`), `wave_uniformity` ([[larp-shader - bitcode opt (late rewrites, loop hoisting and wave uniformity)]]), `material_read` ([[larp-shader - bitcode opt (merge, CSE and control-flow cleanup)]]), `int_k` ([[larp-shader - bitcode opt (integer ranges and idiom folding)]]) |
| Used by | [[larp-shader - bitcode opt (overview and pass pipeline)]], [[larp-shader - shader module builder (shader.rs)]] (`finish()` calls `guard_material_work`) |

## How it works

### `relax_class_products` (`opt.rs:2329-2364`)
Plain words: the lowering wraps some multiplications in "if (flag) 0.0 else a*b" guards and notes them in `class_products` (**unsure** of the exact console semantics being emulated; the `CLASS_CONE_MUL` pass bit in `emit/mod.rs:316` controls it). If the product is not part of a "strict float" cone (values that must be bit-exact, found by `strict_fp_insts` and `backward_cone` from `class_inputs`), the guard is dropped and the product used directly (`opt.rs:2339-2356`). Runs first in the pipeline, only with `DEAD` (`opt.rs:2113-2115`). Saves a compare+select per noted product.

### Barriers
- **`barrier_mode`** (`opt.rs:2366-2377`): the constant mode bits of a `dx.op.barrier` call (1 = sync thread group, 2 = UAV fence global, 4 = UAV fence thread group, 8 = group-shared memory fence).
- **`dedup_barriers`** (`opt.rs:2381-2434`): within one block, two barriers with only plain ALU between them: drop the one whose flags are covered by the other (`opt.rs:2394-2403`). Any load, store, atomic, reading/writing call or another barrier resets the tracker (`opt.rs:2408-2421`). Plain words: "wait for everyone" twice in a row is one wait.
- **`narrow_barrier_modes`** (`opt.rs:2438-2508`): if no UAV-writing call can reach a barrier along any path (forward data-flow over the CFG, `opt.rs:2469-2482`), strip the UAV fence bits (2 and 4) from it (`opt.rs:2484-2507`). A barrier whose only bits are UAV fences is left alone (`opt.rs:2490-2493`). Plain words: no need to flush global memory writes if this shader has written none yet. A UAV fence forces the GPU to wait for outstanding memory writes, so this can shorten group-sync stalls in compute shaders.
- **`effects`** (`opt.rs:2511-2513`): the per-function `Effect` table (see the overview note).

### Guarded selects (`GUARDS` pass)
Plain words: if a value `v = select(c, x, y)` is only ever used by instructions that themselves only matter when `c` is true, `v` can just be `x`. The lowering produces this pattern constantly: every console instruction executed under an execution mask becomes "new = select(active, computed, old)", and the result is then only used under the same mask.

- **`Demand`** / **`GuardSet`** (`opt.rs:720-787`): for each instruction, "never used", "used only when these (up to 4) conditions hold", or "always used".
- **`guard_implies`** (`opt.rs:2515-2594`): does guard `g == holds` force `target` to a known value? Follows `and` (when true), `or` (when false), `xor x, true` (negation), and i1 selects with a constant arm, up to a depth limit; also tries the negation of the target.
- **`guards_imply`** (`opt.rs:2626-2666`): the same for a whole `GuardSet`, also splitting `and`/`or` targets.
- **`propagates_demand`** (`opt.rs:2598-2624`): which instructions pass "only needed when…" through to their operands: binary ops, casts, compares, extracts, and per-lane math calls (unary opcodes 6-29, binary, tertiary, bit ops, dot products, float class tests, half conversions). Loads, handles and wave/quad operations make their operands "always needed", because they read memory or other lanes.
- **`collect_conjuncts`** (`opt.rs:2668-2715`) and **`record_demand`** (`opt.rs:2717-2757`): when a value has two users with different guards, keep only the conditions both guards imply (the weaker, safe combination); fall back to splitting guards into their conjuncts; else "always".
- **`remove_guarded_selects`** (`opt.rs:2762-2931`): walks blocks in reverse dominator order and instructions backwards. Branch conditions and phis of loop headers (blocks with a back edge) are "always" (`opt.rs:2790-2801`). For a select whose guard set decides its condition, replace it with the chosen arm (`opt.rs:2811-2818`); otherwise push "needed when c" to the true arm and "needed when not c" to the false arm (`opt.rs:2820-2830`). `and`/`or` of booleans are simplified the same way (`opt.rs:2833-2876`). Phi operands of non-loop blocks inherit the demand, keeping only guards computed in a strict dominator of the phi's block (`opt.rs:2887-2921`). Replaced selects are removed and uses rewritten (`opt.rs:2924-2929`). Runs up to 3 rounds (`opt.rs:2197`) and up to 2 more after legacy-multiply rewriting (`opt.rs:2239`).

Why faster: each removed select is one less instruction, and more importantly the "old" value (`y`) no longer has to stay alive in a register just in case, which lowers register pressure.

### Dominator tree and branch facts
- **`reached`** (`opt.rs:2934-2950`): blocks reachable from the entry.
- **`dominator_tree`** (`opt.rs:2952-3033`): reverse post-order, predecessor lists, immediate dominators by the Cooper-Harvey-Kennedy iterative algorithm, children and depth. Used by nearly every pass; rebuilt each time it is needed.
- **`bool_not`** (`opt.rs:3035-3047`): recognises `x xor true`.
- **`learn`** (`opt.rs:3051-3119`): the `FACTS` pass core. Given "`v` is true/false in this block", record it and what follows: both terms of a true `and`, both terms of a false `or`, "at least one of a,b" for a true `or` (`record_or_pair`), through negation and i1 selects, and that the opposite comparison of the same operands has the opposite result (`opt.rs:3110-3116`). Called by `merge` when walking into a block that only one side of a branch reaches ([[larp-shader - bitcode opt (merge, CSE and control-flow cleanup)]]).
- **`fold_with_facts`** (`opt.rs:3122-3143`): uses the "one of a,b holds" pairs to fold `a or b` to true and two select shapes the lowering emits for execution-mask chains.
- **`int_bits`** (`opt.rs:3145-3150`): width of an integer type.

### Lighting / material gates (`guarded.rs`)
Plain words: console shaders often compute an expensive shadow, lighting or material term for every pixel/thread and then throw it away with a select (because on the console's execution-mask model that was cheap). On a PC GPU that work still costs full price. This pass finds such a group of selects, collects the "private" instructions that only feed the thrown-away side, and moves them into a real branch so the work is skipped when not needed. Adapted from the Whiskey fork (`guarded.rs:4`).

Steps:
1. **Enable checks** (`guard_material_work`, `guarded.rs:95-115`): on unless `LARP_LIGHTING_GATES` is `0/off/false` (when unset it follows `LARP_WAVE_FAST_SKIP`, default on) (`guarded.rs:57-71`). Shaders with more than 2048 blocks are skipped (`guarded.rs:37`, `guarded.rs:98`). **Pixel shaders are skipped entirely unless `LARP_PIXEL_WAVE_SKIP=1`** (`guarded.rs:102-104`). "Uniform" gates need `LARP_WAVE_UNIFORM_OPT` on *and* an NVIDIA host (`guarded.rs:110`, `wave_uniform_mode() == (true, true)`); "dynamic" (per-lane) gates need `LARP_WAVE_FAST_SKIP` and a non-pixel shader (`guarded.rs:108`, `guarded.rs:123`). Called only for compute and pixel shaders (not mesh/geometry) with `GUARDS` set (`shader.rs:1052-1058`).
2. **Find candidates** (`guard_material_work_with`, `guarded.rs:117-214`): in each block (loop blocks only if `LARP_LOOP_LIGHTING_GATES`, default on), find runs of up to 16 consecutive selects on the same condition with i32/i1/f32 results (`guarded.rs:158-175`). The condition is "uniform" if the wave-uniformity analysis proves every lane has the same value (`guarded.rs:177`); otherwise it is a "dynamic" gate. Try both polarities and keep the costliest cone per block (`guarded.rs:180-204`). At most 16 gates per shader (`guarded.rs:36`, `guarded.rs:146`).
3. **Collect the private cone** (`private_material_arm`, `guarded.rs:298-374`): scan back at most 192 instructions (`guarded.rs:35`) from the selects; stop at the first instruction that is not safe to move (`guarded.rs:334-338`). An instruction is moved only if *every* use in the whole function is inside the cone (`guarded.rs:341-343`). Cost weights come from `safe_speculative_op` (`guarded.rs:219-295`): explicit-LOD texture loads/samples/gathers 10, raw/typed buffer loads 4, cbuffer loads 2, divisions 2, transcendental unary math (opcodes 12-25) 2, dots/FMA 2, most ALU 1. Implicit-LOD sampling, derivatives (83-86), wave/quad ops, stores, atomics, barriers and discard are fences. Worth it only if: uniform gate cost ≥ 16 and (≥1 memory op or ≥10 instructions); dynamic gate cost ≥ 24 and (≥1 texture op, ≥3 memory ops or ≥18 instructions) (`guarded.rs:360-368`).
4. **Split the block** (`split_material_arm`, `guarded.rs:376-465`): new `arm` and `join` blocks; instructions after the selects move to `join`; the cone moves to `arm`; successors' phis are retargeted from the old block to `join`, including self-loops (`guarded.rs:387-400`). Uniform gate: branch on the condition; the selects become phis of (cone value from `arm`, bypass value from the original block) (`guarded.rs:453-463`). Dynamic gate: branch on `WaveAnyTrue(condition)` (or its negation), and inside `arm` keep the original per-lane select so mixed waves stay exact (`guarded.rs:404-452`).

Why faster: when the whole warp (32 threads on NVIDIA) does not need the result, the texture fetches and math are skipped completely. On a GPU-limited RTX 2070 this is one of the few passes that removes real *work* rather than instructions, and helps most in shadow/light-culling compute shaders.

### AMD-only workarounds (`amd_branches.rs`)
`AmdBranches::for_shader` (`amd_branches.rs:16-22`) returns `Classifier` for hash `0x9991e29feaa26e3e` and `Skinning` for `0xdd24ff46af3ae6ee`, only on AMD hosts; `Off` everywhere else, including your NVIDIA card.
- **`branch_on_plain_conditions`** (`amd_branches.rs:29-46`): for the shadow classifier, branch on `c` with swapped targets instead of on `xor c, true`; an RX 7800 XT driver otherwise lost direct light. Runs inside the main loop (`opt.rs:2135-2137`).
- **`fold_ped_search`** (`amd_branches.rs:55-142`): for the skinning shader, RDNA 3 could take the wrong side of a repeated `count == 0` test after a record search. When a join's phi is compared with -1 and the "found" side re-tests the same count, the repeated branch is folded to a constant, keeping the skip edge into the join so CSE cannot share a handle out of a divergent loop. Runs once inside the main loop when `FACTS` is set (`opt.rs:2117`, `opt.rs:2127-2130`).

## File by file
- **`opt.rs` lines 2329-3152**: class-product relaxation, barrier dedup and narrowing, the `effects` table, the guarded-select demand machinery and pass, reachability, the dominator tree, boolean negation, branch-fact learning and folding, and `int_bits`.
- **`opt/guarded.rs`** (718 lines): the lighting/material gate pass with its four env switches, and 7 tests (`guarded.rs:468-718`): dynamic gate emits `WaveAnyTrue` and keeps per-lane selects; inverted polarity emits an `xor`; loop gates retarget self-loop phis; a store fences motion; a gated compute shader passes `dxil.dll` validation when the validator is found; pixel shaders never get a dynamic gate; derivative opcodes are never moved.
- **`opt/amd_branches.rs`** (339 lines): the two Radeon program workarounds and 7 tests (`amd_branches.rs:145-339`) covering the fold on AMD only, other hosts unchanged, no fold without the repeated test, per-hash/per-vendor scoping, target exchange keeping loop phis, an empty search that can still supply a record keeps its test, and exit phis preserved.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `relax_class_products` | `opt.rs:2329` | Drop noted 0.0-guards on non-strict products |
| `dedup_barriers` | `opt.rs:2381` | Merge back-to-back barriers |
| `narrow_barrier_modes` | `opt.rs:2438` | Drop UAV fences no write reaches |
| `guard_implies` / `guards_imply` | `opt.rs:2515` / `opt.rs:2626` | Logical implication over i1 expressions |
| `record_demand` | `opt.rs:2717` | Combine "needed when" conditions |
| `remove_guarded_selects` | `opt.rs:2762` | The GUARDS pass |
| `dominator_tree` | `opt.rs:2952` | Dominators, RPO, preds |
| `learn` / `fold_with_facts` | `opt.rs:3051` / `opt.rs:3122` | FACTS pass core |
| `guard_material_work` | `guarded.rs:95` | Entry point of lighting gates |
| `private_material_arm` | `guarded.rs:298` | Cone collection and cost model |
| `split_material_arm` | `guarded.rs:376` | Builds arm/join blocks |
| `AmdBranches::for_shader` | `amd_branches.rs:16` | Per-hash AMD workaround switch |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `LARP_LIGHTING_GATES` | follows `LARP_WAVE_FAST_SKIP` (on) | `0/off/false` disables all gates; any other value enables | `guarded.rs:57-71` |
| `LARP_WAVE_FAST_SKIP` | on | Dynamic `WaveAnyTrue` gates (non-pixel only) | `guarded.rs:73-76` |
| `LARP_LOOP_LIGHTING_GATES` | on | Allow gates inside loops | `guarded.rs:78-81` |
| `LARP_PIXEL_WAVE_SKIP` | off (`1/on/true` enables) | Allows gates in pixel shaders (uniform gates only, in practice) | `guarded.rs:83-92` |
| `LARP_WAVE_UNIFORM_OPT` | on | Needed (with an NVIDIA host) for uniform gates | `guarded.rs:110` via `opt.rs:990-993` |
| Gate constants | 16 / 10 / 24 / 18 / 16 / 192 / 16 / 2048 | Uniform min cost, uniform min insts, dynamic min cost, dynamic min insts, max selects per group, scan-back limit, gates per shader, max blocks | `guarded.rs:30-37` |
| Guarded-select rounds | 3 (+2) | Iteration caps | `opt.rs:2197`, `opt.rs:2239` |
| AMD hashes | `0x9991e29feaa26e3e`, `0xdd24ff46af3ae6ee` | Radeon-only workarounds | `amd_branches.rs:18-19` |

## Log messages
None.

## Performance
- **GPU, RTX 2070:** lighting gates are the highest-value item here, because they skip texture fetches and ALU for whole warps. Today they mostly apply to compute shaders; pixel shaders (most of the frame on a 1080p GPU-limited PC) get none by default. Guarded-select removal is the second most valuable: fewer selects and fewer live registers in every translated shader. Barrier narrowing helps compute shaders with group barriers but no UAV writes before them. Branch facts mainly simplify code; the NVIDIA compiler would find some of this itself.
- **Wave size:** dynamic gates vote over the host wave (32 lanes on NVIDIA), which is better than AMD wave64 for skipping: a 32-lane group is more often entirely "not needed".
- **CPU:** `guard_implies` and `guards_imply` are recursive with depth 4-5 and are called many times per select; `record_demand` may call them on every pair of guards. Shaders with thousands of selects can make this noticeable at compile time but it is bounded. The dominator tree is rebuilt in every pass call.

## Risks, bugs and oddities
- `guarded.rs` module docs say `LARP_PIXEL_WAVE_SKIP=1` enables `WaveAnyTrue` skipping for pixel regions (`guarded.rs:9-14`), but the code never allows dynamic gates in pixel shaders (`guarded.rs:108`, `guarded.rs:123`). With the switch on, pixel shaders only get *uniform* gates. Confidence: high (doc/behaviour mismatch).
- Uniform gates only run when the host is NVIDIA (`guarded.rs:110`). On your card that is fine; it means AMD users only get dynamic gates. Confidence: high.
- `narrow_barrier_modes` removes UAV fences when no UAV write *precedes* the barrier, but a UAV fence also orders this thread's earlier UAV *reads* against other threads' later writes. Without the fence the driver may legally move a UAV read past the barrier and see a write made after it (a write-after-read hazard). Rare in practice. Confidence: low-medium.
- `narrow_barrier_modes` treats every `Writes` call (output stores, discard) as a UAV write (`opt.rs:2444-2450`). Conservative, so some fences are kept unnecessarily. Confidence: high (harmless).
- `GuardSet` drops the 4th+ condition by overwriting slot 3 (`opt.rs:757-759`); this only weakens the guard (safe) but loses optimisation opportunities in deeply nested masks. Confidence: high.
- `relax_class_products` changes results for `inf`/`NaN` products by design; the safety relies on the lowering's strictness analysis. Confidence: low risk **(unsure)**.

## How it could be improved
1. **[low-end] [visual]** Enable uniform gates in pixel shaders by default (they cannot break derivatives because implicit-LOD sampling and derivatives are fences and the condition is wave-uniform), keeping dynamic gates off for pixels. Pixel shading is where a 1080p RTX 2070 spends most time. Impact high where it fires, effort small (flip default, then test with screenshots).
2. **[low-end]** Allow dynamic gates in pixel shaders when the gated cone has no derivative, quad op or implicit-LOD sample, and the condition does not depend on helper lanes (use `WaveActiveAnyTrue` over non-helper lanes and keep helpers on the bypass). Impact medium-high, effort medium.
3. **[low-end]** Tune the cost model for Turing: texture ops cost far more than 10 ALU ops when the GPU is memory-bound; lowering the dynamic threshold for cones with 2+ texture ops would gate more shadow/material work. Impact medium, effort small.
4. **[stability]** Keep the UAV fence bits when the block before the barrier contains UAV *reads* that another thread might later overwrite, or document why that hazard cannot occur in console code. Impact low, effort small.
5. **[stutter]** Cache `guards_imply` results per (guard set, target) in `remove_guarded_selects` to cut compile time on select-heavy shaders. Impact low, effort small.
6. **[maintainability]** Fix the `LARP_PIXEL_WAVE_SKIP` doc comment and log, per shader, how many gates were inserted (useful when chasing a visual bug or a perf win). Impact low, effort small.

## Related
- [[larp-shader - bitcode opt (overview and pass pipeline)]]
- [[larp-shader - bitcode opt (merge, CSE and control-flow cleanup)]] (uses `learn`, `fold_with_facts`, `dominator_tree`)
- [[larp-shader - bitcode opt (late rewrites, loop hoisting and wave uniformity)]] (`wave_uniformity`, `narrow_guarded_selects`)
- [[larp-shader - bitcode opt (integer ranges and idiom folding)]]
- [[larp-shader - bitcode opt (tests)]]
- [[larp-shader - shader module builder (shader.rs)]]
