---
crate: larp-shader
files:
  - crates/larp-shader/src/emit/bitcode/opt.rs lines 10003-13560 (3558 lines)
lines: 3558
tags: [audit, audit/larp-shader, topic/shader-optimizer, topic/wave-ops, topic/loops, topic/fast-math, topic/gpu-time]
aliases: [simplify_select_trees, simplify_legacy_muls, simplify_nextgen_idioms, fold_scaled_integer_guards, contract_non_strict_fmad, narrow_raw_loads, dominates, is_hoistable_pure, operands_outside_loop, hoist_loop_invariant, LICM, narrow_guarded_selects, emit_dx_op, wave_uniform_set, wave_uniformity, wave_uniformity_impl, is_helper_lane, fold_uniform_wave_reads, wave_rlf_arg, strip_rlf_eq, flatten_bool_and, collapse_invariant_wave_waterfalls, rewrite_interval_scan_loops, hoist_heap_handles, usage, view_id_deps, drop_unused_tables, drop_unused_functions, legacy multiply, mul_legacy, FMA contraction, fmad, waterfall loop, waveReadLaneFirst, NonUniformResourceIndex, wave uniformity, interval scan, light list scan, viewIdState, PSV0, LARP_WAVE_UNIFORM_OPT, LARP_NEXTGEN_CODEGEN, LARP_EXACT_VIEW_ID, LARP_SHADER_OPT, LARP_SHADOW_CS_RELIEF]
---
# Shader optimizer: late rewrites, loop hoisting and wave-uniformity folding

**In one paragraph:** This slice of `opt.rs` holds the "smart" rewrites the Overproof shader optimizer applies to each translated Xbox shader (DXIL) before the GPU driver sees it. In plain words: it shrinks chains of "pick A or B" choices; removes extra safety checks the translator added around multiplications (the console GPU's "0 times anything is 0" multiply) when it can prove they are not needed; fuses multiply+add pairs into one instruction; trims buffer reads that fetch data nobody uses; moves work that does not change inside a loop to before the loop; proves when a value is the same in every lane (thread) of a wave and deletes the cross-lane operations that were only needed if it was not; collapses whole "waterfall" loops that run once per distinct value; and rewrites one specific slow pattern, a per-thread linear search through 176-byte records, into a search where the 32 threads of a wave cooperate. It ends with bookkeeping the DXIL validator needs: feature flags, the exact input-to-output dependency table, and dropping unused declarations.

## At a glance
| | |
|---|---|
| Job | Algebraic/select clean-ups, legacy-multiply guard removal, FMA contraction, load trimming, loop-invariant code motion, wave-uniformity analysis and folding, waterfall and interval-scan loop rewrites, module usage flags and view-ID dependency tables |
| Runs on | Shader translation worker threads, once per shader at translation time |
| Hot path? | Not per frame on the CPU; it is part of shader compile time (new shaders = possible hitch). Its output runs on the GPU every frame |
| Depends on | [[larp-shader - bitcode opt (overview and pass pipeline)]] (pipeline, `WaveUniform`, env switches), [[larp-shader - bitcode opt (integer ranges and idiom folding)]] (`bounded`, `unsigned_max`, `collect_finite_square_terms`, `zero_when_terms_zero`, `int_k`), [[larp-shader - bitcode opt (barriers, guarded selects and branch facts)]] (`bool_not`, `propagates_demand`, `dominator_tree`), [[larp-shader - bitcode opt (memory reads, descriptors and raw-load coalescing)]] (`class`, `key_of`, `raw_read_args`, `singleton_binding`, `is_host_table_read`) |
| Used by | `optimise_with_profile_and_branches` (`crates/larp-shader/src/emit/bitcode/opt.rs:2107`); `usage()` and `view_id_deps()` are called from `crates/larp-shader/src/emit/shader.rs:1059`, `:1403`, `:1839`, `:1880`; `wave_uniformity()` is `pub(super)` for sibling modules |

## How it works

Where each pass runs in the pipeline (`crates/larp-shader/src/emit/bitcode/opt.rs`):
- In the up-to-6-round fixpoint loop: `simplify_select_trees` + `narrow_guarded_selects` (`:2132-2133`, `FOLD`), `hoist_loop_invariant` and `hoist_heap_handles` (`:2152-2158`, `REUSE`, per profile config), `fold_uniform_wave_reads` + `collapse_invariant_wave_waterfalls` (`:2160-2163`, `FOLD`), `rewrite_interval_scan_loops` (`:2164-2166`, `FOLD|WIDE`).
- After the loop: `contract_non_strict_fmad` (`:2219-2224`, fast FP + contraction allowed), `simplify_nextgen_idioms` (`:2226`, fast FP + `LARP_NEXTGEN_CODEGEN`), `simplify_legacy_muls` up to 3 times (`:2230-2236`), `fold_scaled_integer_guards` (`:2253`), `narrow_raw_loads` (`:2288`, `LOADS|DEAD`).
- `drop_unused_functions` / `drop_unused_tables` run from `drop_dead` (`:8487-8488`) and at the end (`:2325`).

The pass bits come from `LARP_SHADER_OPT` (`crates/larp-shader/src/emit/mod.rs:264-280`). On a non-AMD host like the owner's RTX 2070, the default is every pass plus `FAST_FP`, `FAST_MUL_LEGACY` and `CLASS_CONE_MUL` (`crates/larp-shader/src/emit/mod.rs:316-322`); an explicit mask is ANDed with that full set (`:322`).

### 1. `simplify_select_trees` (`:10003`)
Plain words: translated shaders are full of "if c then A else B" choices nested inside each other, often duplicated per lane. This pass rewrites them into fewer, simpler choices, so later passes can spot duplicates and the GPU does fewer instructions.

Technical: up to 4 rounds (`:10007`); counts uses of each instruction in reachable blocks (`:10009-10024`). Rules, applied per `select`:
- Rule 0 (booleans only, disabled for one shadow compute shader via `shadow_cs_relief`, `:10004`): `select(c, !a, true)` becomes `!(c & a)` and `select(c, false, !b)` becomes `!(c | b)` (`:10036-10068`).
- Rule 1: `select(c1, select(c2, a, b), b)` becomes `select(c1 & c2, a, b)` when the inner select has one use (`:10070-10088`).
- Rule 2: `select(c1, a, select(c2, a, b))` becomes `select(c1 | c2, a, b)` (`:10089-10107`).
- Rule 3: boolean `select(c1, c2 | x, x)` becomes `(c1 & c2) | x` (`:10108-10128`).
- Rule 4: factor a shared part out of both arms when at least one arm has a single use: `select(c, select(d, k, b1), select(d, k, b2))` becomes `select(d, k, select(c, b1, b2))` (and the mirrored case), and `select(c, k & o1, k & o2)` becomes `k & select(c, o1, o2)` for integer `and`/`or` (`:10129-10202`).
All rules are exact (no float assumptions). New instructions are placed directly before the rewritten one (`:10048-10049` etc.).

### 2. `simplify_legacy_muls` (`:10216`) — removing console "safe multiply" guards
Plain words: the Xbox GPU has a "legacy" multiply where 0 times anything (even infinity) is 0. The PC has no such instruction, so the translator wraps multiplies in "if either side is 0, give 0, else multiply". That is 2-3 extra instructions per multiply. This pass removes the guard when it can prove both sides are ordinary finite numbers (then a normal multiply already gives 0), and it makes `normalize(0)` safe so even more guards can go.

Technical:
- Only runs when the `FAST_MUL_LEGACY` bit (256) is in `shader_opt()` (`:10217`), and only on fast-FP modules after the fixpoint loop (`:2225-2236`).
- Protects the "backward cone" of strict outputs (for example `SV_Position`) so their bits never change: seeds are values stored by `storeOutput`/`storeVertexOutput` to a signature element in `strict_outputs` (`:10223-10246`).
- **Rsqrt clamp** (`:10266-10355`): for `rsqrt(dot)` (dx unary op 25) where `dot` is a sum of finite squares (`collect_finite_square_terms`), not already bounded away from 0, not used as a branch condition, and every user is either a multiply whose other operand is zero whenever the squares are zero (`zero_when_terms_zero`), or an `== 0.0` test, it replaces the input with `max(dot, FLT_MIN)` (dx binary op 35) (`:10327-10341`). Result: `normalize(0)` gives `0 * big = 0` instead of `0 * inf = NaN`, which lets the guards below go.
- **Guard removal** (`:10370-10438`): `select(a == 0 || b == 0, 0, a*b)` becomes `a*b` if both are finite (via `bounded` with depth 8 under `LARP_NEXTGEN_CODEGEN`, else 6, or `!may_be_non_finite`) or `a == b`; if only one is finite it either drops the guard (other side provably non-zero) or narrows it to a single test (`:10395-10422`). `select(x == 0, 0, a*b)` with `x` one of the factors is dropped when the other factor is finite, `a == b`, or `x` is provably non-zero (`:10424-10436`).

### 3. `simplify_nextgen_idioms` (`:10448`)
Plain words: small exact clean-ups of redundant math that the translation leaves behind.
Technical (only with fast FP and `LARP_NEXTGEN_CODEGEN`, `:2226`; strict-output cone protected, `:10451-10475`): `select(c, a, a)` becomes `a` (`:10488`); `select(c, k≠0, 0) != 0` and `select(c, 0, k≠0) == 0` become `c` (`:10492-10525`); `saturate(saturate x)` becomes the inner (`:10530`); `abs(abs x)` and `abs(saturate x)` become the inner (`:10536`); `max(a,a)`/`min(a,a)` become `a` (`:10544`); nested `umin(umin(x,c1),c2)` and `umax(umax(x,c1),c2)` fold to one with the combined constant (`:10548-10582`); `fmad(0, b, c)` becomes `c` when `b` is bounded (finite) and the instruction is not protected (`:10583-10594`). (The last can flip the sign of a zero result; acceptable under fast math.)

### 4. `fold_scaled_integer_guards` (`:10615`)
Plain words: when a shader unpacks an integer and converts it to a float, then guards `x == 0 ? 0 : x * scale`, the guard is pointless if `scale` is a positive normal number, because `0 * scale` is already `+0`. Found in deferred (G-buffer) shaders according to the comment (`:10611-10614`).
Technical: matches `select(uitofp/sitofp(x) == 0.0, 0.0, conv * k)` with `k > 0` and normal, replaces with the product (`:10619-10659`). Runs whenever `FOLD|DEAD` are set, not only with fast FP (`:2250-2253`). Exact.

### 5. `contract_non_strict_fmad` (`:10671`)
Plain words: fuse "multiply then add" into one fused multiply-add instruction (one instruction instead of two), except in the math that feeds the on-screen position or depth, which must stay bit-identical between passes so depth tests do not flicker (z-fighting).
Technical: for each float `add` with a single-use same-block `mul` operand outside `strict_fp_insts`, rewrite to `dx.op.tertiary.f32(46 = FMad, x, y, z)` (`:10710-10732`, `:10765-10778`); for `sub`, only when a constant can be negated: `x*y - k` becomes `fmad(x, y, -k)`, `a - k*y` becomes `fmad(-k, y, a)` (`:10733-10762`). Gated on `fast_fp && allow_fmad_contract` (`:2219-2221`).

### 6. `narrow_raw_loads` (`:10794`)
Plain words: if a buffer read fetches 4 numbers but only the first 2 are used, fetch only 2. Less memory traffic and fewer registers to receive the result.
Technical: builds a used-lane bitmask per load from `extract` uses; any other use (phi, whole value, status lane 4, branch) marks it as fully used (`:10797-10829`). Only the mask's trailing lanes are trimmed (`:10843-10848`); unused leading lanes are kept on purpose: the doc comment explains that moving a load forward to its first used lane broke auto-exposure on RTX 50 cards with 610.x drivers (`:10787-10793`).

### 7. `hoist_loop_invariant` (`:10930`) — loop-invariant code motion (LICM)
Plain words: if a loop recomputes the same thing every time round (a resource handle, a constant read, an address), compute it once before the loop.
Technical:
- Loop headers are blocks with a back edge from a block they dominate (`:10938-10945`). The preheader must be the header's immediate dominator and end with an unconditional branch to the header (`:10967-10973`), and all header predecessors must be in the loop or the preheader (`:10991`).
- Loop membership is found by walking predecessors back from the latches (`:10974-10990`). Innermost loops are processed first (reverse of reverse-postorder, `:10963`), repeated until no change (`:10961`, `:11048`).
- `LicmMode::Full` uses `is_hoistable_pure` (`:10870`): only `Pure` instructions; divisions/remainders only from the header (could fault/differ if executed when the loop body would not run); never derivatives; non-uniform heap handles never; uniform heap handles only from the header or with a constant index; host-table reads only from the header; `cbufferLoadLegacy` only from the header unless the handle is a single bound binding, because a constant read through a heap slot is only valid inside the branch that checked the slot type (comment `:10894-10901`).
- `LicmMode::CappedHeader12` (high register pressure profile): only from the header, at most 12 instructions (`MAX_HIGH_PRESSURE_HOIST`, `:11001`), and only expensive ones: divisions, `dx.op.unary.*`, and non-constant cbuffer loads (`:11007-11023`).
- Operands must all be defined outside the loop (`operands_outside_loop`, `:10914`); hoisted instructions are appended to the preheader (`:11044-11046`).

### 8. `narrow_guarded_selects` (`:11055`)
Plain words: inside the "true" side of a choice `c ? A : B`, any inner choice on the same `c` is already decided; replace it with its true side (and the same for the false side). This removes dead work.
Technical: counts uses, propagates deadness (`drop_dead_uses`, `:11090-11125`). For each live `select(cond, t, f)` (walked backwards), it walks the single-use, side-effect-free (`is_safe_passthrough`, `:11073-11088`: plain math except division, casts, compares, extracts, selects) expression trees under `t` and `f`, and replaces any operand `select(cond, t2, f2)` with `t2` (in the true tree) or `f2` (false tree) (`:11141-11188`). Single-use is required so the rewritten instruction is not shared with code outside that arm.

### 9. Wave uniformity analysis (`wave_uniformity_impl`, `:11232`)
Plain words: a GPU runs threads in groups ("waves" or "warps"; 32 threads on NVIDIA). If a value is the same in every thread of the wave ("uniform"), cross-thread operations on it are pointless and resource lookups with it are cheap. This analysis proves which values are uniform.

Technical:
- `strict` = `LARP_WAVE_UNIFORM_OPT` (or a per-module override) (`:11233`, `wave_uniform_mode` `:990`).
- In strict mode it records every natural loop (`:11250-11285`) so it can model **temporal divergence**: lanes may leave a loop at different iterations, so a value computed in such a loop is not uniform when read outside it (`WaveUniform::together`, `:180-187`). A loop becomes `apart` when any branch inside it has a non-uniform condition (`:11489-11510`).
- Optimistic fixpoint: every instruction starts "uniform" (`:11470-11486`) and is demoted until stable (`:11487-11520`).
- Rules in `op_uniform` (`:11294-11469`): math/compare/cast/extract uniform if operands are; `select` if both arms are uniform and either the condition is uniform or it is the `select(c, readFirstLane(x), x)` shape; in `active_only` mode (pixel shaders) a select on `isHelperLane` with a uniform other arm counts (`:11306-11315`). **Phis** (`:11316-11407`) need uniform incoming values and no non-uniform branch between the dominator and each incoming edge that could make lanes arrive by different paths (a region walk with "can escape" tracking). Calls: `groupId`, `waveReadLaneFirst`, `waveActiveAllEqual/Op/Bit`, `waveAnyTrue/AllTrue/ActiveBallot`, `createHandleFromBinding` are uniform; cbuffer loads, heap handles (uniform flag or uniform index), `annotateHandle`, `waveReadLaneAt` (uniform lane), raw SRV loads with uniform handle/index/offset, and unary/binary/tertiary/dot/isSpecialFloat with uniform args; strict mode adds `waveGetLaneCount`, `waveAllBitCount`, quaternary, f16 conversions and `getDimensions` (`:11408-11466`). Everything else (including plain memory loads and thread IDs) is not uniform.

### 10. `fold_uniform_wave_reads` (`:11527`)
Plain words: using the proof above: delete "read the first thread's value" operations on values that are already the same everywhere; mark resource lookups as uniform (clear `NonUniformResourceIndex`) when the index is proven uniform, so the driver can use its fast path; and in compute shaders replace wave broadcasts/reductions of uniform values with the value itself.
Technical:
- In strict pixel shaders, `select(isHelperLane, readFirstLane(t), t)` becomes `t` when `t` is uniform over active lanes (`:11577-11593`).
- `waveReadLaneFirst` (opcode 118) of a uniform value becomes the value (`:11608-11614`).
- `createHandleFromHeap` with `nonUniform = 1` and uniform index: flag cleared (`:11615-11622`); same for `createHandleFromBinding` in strict mode (`:11623-11631`). **Except** handles that feed `getDimensions` keep the flag unless strict mode is on *and* the host is NVIDIA (AMD driver crash workaround, `:11531-11566`). On the owner's RTX 2070 with defaults, flags are cleared everywhere proven safe.
- Compute (non-pixel) strict mode: `waveReadLaneAt` (117), `waveAnyTrue` (113), `waveAllTrue` (114), `waveActiveBit` AND/OR (120), `waveActiveOp` MIN/MAX (119) of a uniform value become the value; `waveActiveAllEqual` (115) becomes `true` (`:11632-11662`). Pixel shaders are excluded from this group **(unsure why; likely helper-lane semantics)**.

### 11. `collapse_invariant_wave_waterfalls` (`:11836`)
Plain words: a "waterfall loop" is how code handles a per-thread value that must be uniform: loop, pick the first thread's value, let all threads with that value do the work, repeat until every thread is done. Up to 32 (or 64 on the console) trips. If the work done does not actually depend on the picked value (only on the thread's own data), every thread would compute the same thing anyway, so the loop can be deleted and the work done once.
Technical: finds a single-block self-loop `hdr` with exactly two predecessors (preheader + itself) (`:11852-11878`), no writes and no wave ops except `waveReadLaneFirst` (`:11880-11890`). Its phis must be one counter `i = 0; i + 1` and accumulators updated as `select(match, value, acc)` all with the same `match` condition (`:11913-11966`). The exit condition must combine a counter bound of at least 64 iterations with the negation of `match` (`:11971-12059`, helpers `flatten_bool_and` `:11777`, `collect_negated_conjuncts` `:11789`). Each `match` conjunct must be `readFirstLane(x) == x` (structurally, via `strip_rlf_eq` `:11707`, which strips `readFirstLane` and matches commuted operands up to depth 16) (`:12061-12073`). No phi value may be used outside the loop (`:12075-12115`) and the payload must be pure/reads only (`:12122-12142`). Then the payload is moved to the preheader, each accumulator update is replaced by its value, the preheader jumps straight to the exit, exit phis are re-pointed, and the loop block is emptied (`:12144-12174`).

### 12. `rewrite_interval_scan_loops` (`:12193`) — wave-cooperative search
Plain words: some shaders have each thread walk a list of records (176 bytes each, starting at byte 64 of each) looking for the first one whose `[start, start + length)` range contains the thread's ID. Every thread reads every record one by one. The rewrite has the 32 threads of a wave read 32 records at once, vote on which records could matter to any thread, and then check only those. Many fewer serial memory reads.
Technical:
- Pattern (`:12283-12608`): header `hdr` branches to empty `found` / `latch`; latch exits to empty `miss` or loops back; both go to a `join` whose single phi is `found: base + idx`, `miss: -1`. Index phi `0, idx + 1` (`is_zero_inc_phi`); exit compare `idx + 1 >= count` (optionally OR `>= cap` constant); hit test is `start <= tid && tid < start + len`, where `start`/`len` are bitcasts of lanes 0 and 1 of one `rawBufferLoad` with mask 3 at `(base + idx) * 176 + 64`. `handle`, `base`, `count` must be wave-uniform (`:12509`) and the preheader must be reached without non-uniform branching that could split the wave (`:12512-12570`); loop values must not be used outside except the match (`:12580-12608`).
- Rewrite (`:12639-12811`): `limit = umin(count, cap)`; `lo/hi = waveActiveMin/Max(tid)`; outer loop steps `k` by 32, each lane loads record `base + k + lane` (clamped to 0 when out of range), computes whether that record could contain any thread's ID in `[lo, hi]`, ballots; inner loop takes each set bit with `firstbitlo` (unaryBits 32), broadcasts `start`/`end` from that lane (`waveReadLaneAt`), and lanes still unmatched whose ID is inside take `base + k + bit`. Loops stop when no lane still needs a match (`waveAnyTrue`). The old blocks are emptied and made unreachable.
- Order of bits and chunks keeps "first match wins", so results match the original loop.

### 13. `hoist_heap_handles` (`:12819`)
Plain words: when the `if` and `else` sides both build the same bindless resource handle, build it once before the branch so a later dedup can merge them.
Technical: marks uniform `createHandleFromHeap` calls, their pure operand chains, and their `annotateHandle` wrappers as candidates (`:12837-12875`). Up to 8 rounds (`:12878`): group candidates by value key (`key_of`), and for groups spread over several blocks, none of which is their lowest common dominator, move one representative to that dominator if its operands dominate it; replace the others (`:12936-12988`).

### 14. `usage` (`:12994`)
Plain words: list which special GPU features the shader uses so its header flags match (the DXIL validator rejects mismatches).
Technical: classifies each function (`:13000-13029`) and sets `Usage` fields (`:243-262`): wave ops, ROVs (annotation kind bit `0x2000`, `:13070`), 64-bit integers, typed UAV loads (bit `0x1000` with more than one component, or unknown annotation, `:13079-13082`), heap views vs samplers (`createHandleFromHeap` arg 2), 64-bit atomics, discard, UAV writes.

### 15. `view_id_deps` (`:13093`)
Plain words: builds the exact table of "which output component depends on which input component" for vertex and pixel shaders, stored in the `dx.viewIdState` and `PSV0` parts of the shader. An exact table instead of a conservative "everything depends on everything" one.
Technical: off unless `LARP_EXACT_VIEW_ID` (`:13100`) and at most 128 inputs/outputs. Computes post-dominators with bitsets (`:13138-13181`), control-dependence targets per branch (`:13183-13224`), then a fixpoint over 128-bit masks: data dependencies, control dependencies into blocks and phis, memory (any store taints all later loads, `:13336-13345`), `discard` taints everything (`:13354-13360`), cross-lane ops (`wave`, `quad`, derivatives, `sample*`, `calculateLOD`) add the control dependence of their block (`:13361-13363`). Output stores collect the masks (`:13394-13444`), which are transposed into input-to-output rows (`:13446-13457`).

### 16. `drop_unused_tables` (`:13463`) and `drop_unused_functions` (`:13511`)
Remove constant tables (globals with an initialiser) and function declarations nothing references any more, renumbering the rest, because the validator rejects unused declarations. `main` stays function 0 (`:13508-13510`). Only calls still in blocks are remapped (`:13543-13552`).

### Helpers
`dominates` (`:10854`) walks the immediate-dominator chain; `emit_dx_op` (`:11194`) declares and calls a `dx.op.*` function; `wave_uniform_set` (`:11219`) and `wave_uniformity` (`:11223`) are thin wrappers; `is_helper_lane` (`:11227`) matches `isHelperLane` (opcode 221); `wave_rlf_arg` (`:11687`) returns `x` of `waveReadLaneFirst(118, x)`.

## Which of these matter most on an RTX 2070
The NVIDIA driver re-optimises DXIL heavily, so passes that only reorder or do simple algebra mostly duplicate driver work. Passes that need knowledge the driver lacks are the ones that survive:
1. **`rewrite_interval_scan_loops`** — high where it fires (light/cluster-list style lookups). It is written for 32-wide waves, exactly NVIDIA's warp size. The driver will never do this transformation itself.
2. **`collapse_invariant_wave_waterfalls`** — high where it fires: removes a loop of up to 32 trips that the driver cannot prove redundant.
3. **`simplify_legacy_muls`** — medium-high across ALU-heavy shaders: removes compare+select per guarded multiply; the driver cannot remove these because it cannot prove finiteness from the translated code, and they are on by default on NVIDIA.
4. **`fold_uniform_wave_reads`** — medium: clearing `NonUniformResourceIndex` lets the driver use uniform descriptor access **(unsure how large the gain is on Turing)**; removing `readFirstLane` is small.
5. **`hoist_loop_invariant` / `hoist_heap_handles`** — low-medium; the driver does its own LICM but is conservative around descriptor reads.
6. `contract_non_strict_fmad`, `simplify_select_trees`, `simplify_nextgen_idioms`, `narrow_raw_loads`, `narrow_guarded_selects` — low; the NVIDIA compiler does most of these itself (the comment at `:2251-2252` notes the driver also contracts).
7. `usage`, `view_id_deps`, `drop_unused_*` — correctness/validation, no measurable GPU time.

## File by file
- `crates/larp-shader/src/emit/bitcode/opt.rs` lines 10003-13560: the rest of `impl Module` after the load-coalescing passes: select-tree and fast-math clean-ups (`simplify_select_trees` to `contract_non_strict_fmad`), `narrow_raw_loads`, LICM (`dominates`, `is_hoistable_pure`, `operands_outside_loop`, `hoist_loop_invariant`), `narrow_guarded_selects`, `emit_dx_op`, the wave-uniformity analysis and folds, the waterfall and interval-scan loop rewrites, `hoist_heap_handles`, `usage`, `view_id_deps`, `drop_unused_tables`, `drop_unused_functions`; line 13559 closes the impl and 13560 is blank. Tests for these passes are in [[larp-shader - bitcode opt (tests)]] (for example `wave32_cooperative_interval_scan_rewrites_176b_lookup`, `invariant_wave_waterfall_loop_collapses`, `uniform_wave_read_lane_first_folds`, `select_trees_collapse_and_factor_common_guards`, `raw_load_mask_narrows_trailing_lanes_and_keeps_leading_ones`, `divergent_guarded_interval_scan_is_not_rewritten`).

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `simplify_select_trees` | `opt.rs:10003` | Rules 0-4 shrinking nested selects |
| `simplify_legacy_muls` | `opt.rs:10216` | Rsqrt `FLT_MIN` clamp + removal of zero guards around multiplies |
| `simplify_nextgen_idioms` | `opt.rs:10448` | Small exact idiom folds (saturate/abs/min/max/umin/umax/fmad 0) |
| `fold_scaled_integer_guards` | `opt.rs:10615` | Drops `conv==0 ? 0 : conv*k` guards |
| `contract_non_strict_fmad` | `opt.rs:10671` | mul+add into `FMad` outside the strict position/depth cone |
| `narrow_raw_loads` | `opt.rs:10794` | Trims unused trailing lanes of raw buffer loads |
| `dominates` | `opt.rs:10854` | Dominator chain walk |
| `is_hoistable_pure` | `opt.rs:10870` | Safety rules for moving an instruction to a preheader |
| `operands_outside_loop` | `opt.rs:10914` | All operands defined outside the loop |
| `hoist_loop_invariant` | `opt.rs:10930` | LICM, `Full` or `CappedHeader12` |
| `narrow_guarded_selects` | `opt.rs:11055` | Resolves inner selects on the same condition inside each arm |
| `emit_dx_op` | `opt.rs:11194` | Declares and emits a `dx.op` call |
| `wave_uniform_set` / `wave_uniformity` | `opt.rs:11219` / `:11223` | Uniformity facts |
| `is_helper_lane` | `opt.rs:11227` | Matches `isHelperLane` |
| `wave_uniformity_impl` | `opt.rs:11232` | Loop-aware optimistic uniformity fixpoint |
| `fold_uniform_wave_reads` | `opt.rs:11527` | Deletes redundant wave reads, clears non-uniform flags, folds broadcasts |
| `wave_rlf_arg` | `opt.rs:11687` | Argument of `waveReadLaneFirst` |
| `strip_rlf_eq` | `opt.rs:11707` | Structural equality ignoring `waveReadLaneFirst` |
| `flatten_bool_and` / `collect_negated_conjuncts` | `opt.rs:11777` / `:11789` | Boolean condition decomposition |
| `collapse_invariant_wave_waterfalls` | `opt.rs:11836` | Removes waterfall loops whose payload is invariant |
| `rewrite_interval_scan_loops` | `opt.rs:12193` | 176-byte interval scan to wave32 cooperative scan |
| `hoist_heap_handles` | `opt.rs:12819` | Moves duplicate sibling heap handles to their common dominator |
| `usage` | `opt.rs:12994` | Feature-flag usage summary |
| `view_id_deps` | `opt.rs:13093` | Exact input-to-output dependency bit matrix |
| `drop_unused_tables` / `drop_unused_functions` | `opt.rs:13463` / `:13511` | Remove unreferenced globals / declarations |

## Settings and environment variables
Switches read via `env_switch_on` (`crates/larp-shader/src/emit/lower.rs:502`) are **on when unset** and off for `0`, `off`, `false` (case-insensitive); the doc comments at `opt.rs:123` and `:131` also list `no`, which the parser does **not** accept.

| Name | Default | Effect | Read at |
|---|---|---|---|
| `LARP_SHADER_OPT` | all passes (+ fast FP, legacy mul on non-AMD) | Pass bit mask; `FAST_MUL_LEGACY` (256) gates `simplify_legacy_muls`; pass bits gate every pass here | `crates/larp-shader/src/emit/mod.rs:269`, used `opt.rs:10217` |
| `LARP_AMD_FAST_FP` | unset | AMD-only fast-FP override (irrelevant on NVIDIA) | `crates/larp-shader/src/emit/mod.rs:270` |
| `LARP_WAVE_UNIFORM_OPT` | on | Strict loop-aware uniformity; compute broadcast folds; `createHandleFromBinding` flag clearing; with NVIDIA host, clears flags even on `getDimensions` handles | `opt.rs:155`, used `:11233`, `:11528` |
| `LARP_NEXTGEN_CODEGEN` | on | Enables `simplify_nextgen_idioms`; deeper finiteness proof (8 vs 6) in `simplify_legacy_muls` | `opt.rs:120`, used `:2226`, `:10391` |
| `LARP_EXACT_VIEW_ID` | on | Enables `view_id_deps` | `opt.rs:128`, used `:13100` |
| `LARP_SHADOW_CS_RELIEF` | on | Disables select-tree rule 0 for shader hash `0x922e1d0ee1e19a85` only | `opt.rs:8891`, used `:10004` |
| Constants | — | Select-tree rounds 4; legacy-mul passes 3; LICM high-pressure cap 12; waterfall bound >= 64 (or 63 inclusive); interval record 176 bytes, offset 64, chunk 32; heap-handle hoist rounds 8; view-ID max 128 inputs/outputs; `strip_rlf_eq` / condition depth 16 | throughout |

## Log messages
None. Nothing in this range logs.

## Performance
- **Compile-time cost:** `wave_uniformity_impl` is an optimistic fixpoint over all instructions; each round re-evaluates phis with a region walk allocating `visited`/`can_escape` vectors of size `blocks` per phi (`:11331-11332`), so large shaders with many phis cost O(rounds x phis x blocks). It is called by `fold_uniform_wave_reads` (once or twice) and `rewrite_interval_scan_loops` in **every** fixpoint round. `view_id_deps` is a fixpoint over all instructions with 128-bit masks; cheap. `hoist_heap_handles` rebuilds the dominator tree up to 8 times. `in_loop` in `rewrite_interval_scan_loops` uses `Vec::contains` on block bodies (`:12571-12576`), quadratic but only on matched candidates.
- **GPU effect:** see the ranking above. LICM and handle hoisting can raise register pressure (values live across the whole loop); the `CappedHeader12` mode exists for that reason.
- No video memory or per-frame CPU impact.

## Risks, bugs and oddities
- `rewrite_interval_scan_loops` does not check that the original `hdr`/`latch` blocks are free of stores or other side effects before emptying them (`:12807-12811`); only value leaks are checked (`:12593-12608`). Unlikely in the matched pattern, but unchecked. Confidence: medium.
- `rewrite_interval_scan_loops` returns `-1` without reading anything when `umin(count, cap) == 0` (`:12656`, `:12684`), while the original do-while loop tests record 0 before checking the bound. Equivalent only if the source loop was guarded by `count > 0` upstream. Confidence: low **(unsure)**.
- Interval-scan rewrite assumes 32-lane waves (step 32, ballot word 0, `:12721`, `:12770`). On 64-lane hosts lanes 32-63 do wasted loads but results stay correct; on NVIDIA it is exact. Confidence: high.
- Non-strict uniformity (`LARP_WAVE_UNIFORM_OPT=0`) ignores temporal divergence (no loop tracking, `together` always true), so a value from a divergent loop read after it can be treated as uniform. Default is strict, so only a risk if the user disables it. Confidence: medium.
- `simplify_nextgen_idioms`'s `fmad(0, b, c) -> c` and `simplify_legacy_muls`'s single-factor-finite case can change the sign of a zero result (`-0` vs `+0`) — fine under fast math, could only matter if a later step divides by it. Confidence: low.
- Doc comments for `LARP_EXACT_VIEW_ID`/`LARP_WAVE32_INTRINSICS` say `no` turns them off, but `env_switch_value` does not accept `no` (`crates/larp-shader/src/emit/lower.rs:509`). Confidence: high.
- `narrow_raw_loads` keeps leading lanes because of a reported RTX 50 driver bug (`:10787-10793`); this costs some bandwidth on other GPUs, including the 2070, where trimming leading lanes may be safe. Confidence: medium.
- `drop_unused_functions` leaves stale function numbers in instructions that are no longer in any block (`:13543-13545`); safe as long as nothing reattaches them. Confidence: low risk.
- `fold_uniform_wave_reads` excludes pixel shaders from broadcast folding without a comment. Confidence: low (likely deliberate).

## How it could be improved
1. **[low-end]** Generalise `rewrite_interval_scan_loops` beyond the exact 176-byte / +64 layout (read stride and offset from the matched multiply/add) so other list-walking shaders (light, decal, probe lists) also get the wave-cooperative rewrite. Impact: high where it applies, effort: medium.
2. **[stability]** Add an explicit "no `Writes`/`Lanes` effects in `hdr`/`latch`" check and a `count == 0` equivalence check to `rewrite_interval_scan_loops`. Impact: medium (safety), effort: small.
3. **[stutter]** Cache `wave_uniformity` results per fixpoint round and only recompute when a pass changed the module; skip `rewrite_interval_scan_loops` when no `rawBufferLoad` loop exists (already partly done) and skip `collapse_invariant_wave_waterfalls` when no `waveReadLaneFirst` exists. Cuts shader compile time and hitching on a 6-core CPU. Impact: medium, effort: small.
4. **[low-end]** Allow `narrow_raw_loads` to drop leading lanes on GPUs other than RTX 50 (gate by vendor/arch) to save bandwidth and registers on the 2070. Impact: low-medium, effort: small.
5. **[low-end]** Extend `simplify_legacy_muls` with the range facts from branch conditions (`learn`/`Facts`) so guards inside `if (x > 0)` regions are removed too. Impact: medium, effort: medium.
6. **[low-end]** Make `hoist_loop_invariant` pressure-aware using `compute_liveness_info` (hoist only while the loop's peak stays under the next occupancy bucket) instead of the fixed 12-instruction cap. Impact: low-medium, effort: medium.
7. **[maintainability]** Replace magic dx opcodes (25, 35, 46, 113-120, 139, 221) with named constants and add the pass-pipeline position to each pass's doc comment. Impact: low, effort: small.

## Related
- [[larp-shader - bitcode opt (overview and pass pipeline)]]
- [[larp-shader - bitcode opt (pressure relief, wide loads and stage inputs)]]
- [[larp-shader - bitcode opt (barriers, guarded selects and branch facts)]]
- [[larp-shader - bitcode opt (integer ranges and idiom folding)]]
- [[larp-shader - bitcode opt (simplify peephole rules)]]
- [[larp-shader - bitcode opt (memory reads, descriptors and raw-load coalescing)]]
- [[larp-shader - bitcode opt (merge, CSE and control-flow cleanup)]]
- [[larp-shader - bitcode opt (tests)]]
