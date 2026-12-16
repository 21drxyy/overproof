---
crate: larp-shader
files:
  - crates/larp-shader/src/emit/bitcode/opt.rs lines 1-945 (945 lines)
  - crates/larp-shader/src/emit/bitcode/opt.rs lines 1860-2328 (469 lines)
lines: 1414
tags: [audit, audit/larp-shader, topic/shader-optimizer, topic/shader-translation, topic/register-pressure]
aliases: [shader optimizer, DXIL optimizer, bitcode opt, optimise, optimise_with_profile_and_branches, opt_config_for, OptConfig, OptProfile, shader profiles, LARP_SHADER_OPT, LARP_ABI_WIDE_LOADS, LARP_NEXTGEN_CODEGEN, LARP_EXACT_VIEW_ID, LARP_WAVE32_INTRINSICS, LARP_GFX_REG_OPT, LARP_WAVE_UNIFORM_OPT, LARP_ADA_FEEDBACK, LARP_EXEC_CLEANUP, LARP_MATERIAL_READS, LARP_FORWARD_RAW_LANES, LARP_REMATERIALIZE, LARP_SCHED_LOADS, LARP_LOCAL_INPUTS, pass flags, DEAD FOLD REUSE FACTS LOADS FIXED INT_RANGE IDIOMS GUARDS WIDE DOM_LOADS, InstSet, value numbering, Effect, AdaObservation]
---
# Shader optimizer: overview, pass flags and the pass pipeline

**In one paragraph:** Overproof translates every console (Xbox Series, AMD GCN/RDNA) shader into DXIL, the bitcode format the Windows graphics driver accepts. The translator ("lowering") writes one DXIL instruction after another, exactly as the console instruction stream says, so the raw result is bloated: it computes every dword of every register, re-reads the same constants, re-creates the same resource handles in every block, and guards every instruction with the same per-lane condition. `opt.rs` is the clean-up stage that runs on that finished module just before it is written to bytes. It removes dead work, folds constants, reuses values, merges memory reads into wider ones, hoists work out of loops, and rewrites console idioms into native DXIL ones. The NVIDIA driver will optimise again, but it cannot know what this code knows (which tables never change, which values are the same in every lane, which reads cannot overlap), so the passes that use that knowledge are the ones that make the GPU faster. This note is the map: what each pass flag means, which profile runs which variant, and the exact order things run in.

## At a glance
| | |
|---|---|
| Job | Clean up and speed up every translated shader before it goes to the driver |
| Runs on | The shader translation threads (pipeline/shader compile workers), once per shader translation. Results are cached in the shader cache, so it runs once per shader per cache key |
| Hot path? | Not per frame. It is on the compile path: a slow optimiser means longer first-time hitches when a new shader appears (pop-in / compile stutter), not lower fps |
| Depends on | [[larp-shader - emit bitcode (DXIL module writer)]] (the `Module`, `Inst`, `Op` IR), [[larp-shader - emit by_hash (per-shader fixes)]] (per-shader profile and hash), [[larp-shader - lower 01 (overview, entry and retry loop)]] (`env_switch_on`, `host_nvidia`, `host_max_wave`) |
| Used by | [[larp-shader - emit (translation entry and form selection)]] (`shader_opt()` picks the pass mask and calls `Module::optimise`) |

## How it works

### The pass flags (what each bit of `LARP_SHADER_OPT` turns on)
The module doc comment at `crates/larp-shader/src/emit/bitcode/opt.rs:1-51` lists them; the constants are at `opt.rs:69-102`. `LARP_SHADER_OPT` is parsed in `crates/larp-shader/src/emit/mod.rs:264-323`; on a non-AMD host (your RTX 2070) the default is "everything", including fast-math (`mod.rs:316-322`).

| Flag | Bit | Plain words | Main code | Note |
|---|---|---|---|---|
| `DEAD` | 1 | Throw away instructions whose result nobody reads and that have no side effect | `drop_dead`, `drop_dead_insts` | [[larp-shader - bitcode opt (merge, CSE and control-flow cleanup)]] |
| `FOLD` | 2 | Do constant integer math now; remove identities like `x+0`, `x & -1`, select between the same value | `simplify` | [[larp-shader - bitcode opt (simplify peephole rules)]] |
| `REUSE` | 4 | "Common sub-expression elimination" (CSE): if the same calculation was already done on every path here, reuse its result | `merge` | [[larp-shader - bitcode opt (merge, CSE and control-flow cleanup)]] |
| `FACTS` | 8 | After `if (c)`, inside the branch `c` is known true; fold everything made from it | `learn`, `fold_with_facts` | [[larp-shader - bitcode opt (barriers, guarded selects and branch facts)]] |
| `LOADS` | 16 | Reuse a memory read within a block while nothing writes; join adjacent dword reads | `coalesce_raw_reads` | [[larp-shader - bitcode opt (memory reads, descriptors and raw-load coalescing)]] |
| `FIRST` | 32 | Not an optimiser pass: a lowering shortcut for wave64 first-lane reads (`lower.rs`) | `opt.rs:81-85` | [[larp-shader - lower 01 (overview, entry and retry loop)]] |
| `FIXED` | 64 | Reads of tables the shader can never change (host tables, read-only buffers) are reused across blocks; descriptor setup is moved to a common dominator / out of loops | `merge` (FIXED part), `place_descriptors` | [[larp-shader - bitcode opt (memory reads, descriptors and raw-load coalescing)]] |
| `INT_RANGE` | 128 | Remove address clamps and masks that integer bounds prove cannot change anything; collapse cast chains | `simplify_integer`, `unsigned_max` | [[larp-shader - bitcode opt (integer ranges and idiom folding)]] |
| `IDIOMS` | 1024 | Recognise console bit tricks and turn them into native DXIL ops (bitfield extract, quad reads, derivatives, float joins) | `fold_idiom`, `retype_float_joins`, `fold_quad_derivatives` | [[larp-shader - bitcode opt (integer ranges and idiom folding)]] |
| `GUARDS` | 2048 | A value used only on one side of a per-lane select does not have to be correct on the other side | `remove_guarded_selects`, `narrow_guarded_selects` | [[larp-shader - bitcode opt (barriers, guarded selects and branch facts)]] |
| `WIDE` | 4096 | Join contiguous raw buffer loads into 2-4 dword vector loads; rewrite the 176-byte interval-scan loop into a cooperative wave32 scan | `coalesce_raw_loads`, `rewrite_interval_scan_loops` | [[larp-shader - bitcode opt (pressure relief, wide loads and stage inputs)]], [[larp-shader - bitcode opt (late rewrites, loop hoisting and wave uniformity)]] |
| `DOM_LOADS` | 8192 | Reuse a raw buffer load in later blocks it dominates, if no write can happen in between | `merge` | [[larp-shader - bitcode opt (merge, CSE and control-flow cleanup)]] |

`MODULE` is all module passes (`opt.rs:99-100`); `ALL` adds `FIRST` (`opt.rs:102`). The mask is part of the shader-cache key (`opt.rs:50-51`), so changing it invalidates cached shaders.

### Global on/off switches (read once per process)
Each switch is a `OnceLock<bool>` filled by `lower::env_switch_on`, which is "on unless set to `0`, `off` or `false`" (`opt.rs:104-156`):
- `LARP_ABI_WIDE_LOADS` (`opt.rs:109-112`): widen raw buffer reads across stores that cannot touch buffers, and fuse same-row constant-buffer reads (`fuse_cbuffer_rows`).
- `LARP_NEXTGEN_CODEGEN` (`opt.rs:118-121`): stronger float bounds (dot, wave, quad, min/max, exp, log), aligned 16-byte tagged-heap widening, extra algebraic reductions.
- `LARP_EXACT_VIEW_ID` (`opt.rs:126-129`): exact input-to-output dependency tables for VS/PS (`view_id_deps`).
- `LARP_WAVE32_INTRINSICS` (`opt.rs:135-138`): ballot-against-zero becomes native `WaveAnyTrue`/`WaveAllTrue`, constant votes fold, quad/uniform shuffle folding extended to floats.
- `LARP_GFX_REG_OPT` (`opt.rs:145-148`): pixel-shader register relief (sink interpolators to first use, don't count bound handles as live registers, auto-remat when a pixel shader is Balanced).
- `LARP_WAVE_UNIFORM_OPT` (`opt.rs:153-156`): loop-aware "same value in every lane" analysis and broadcast folding.

A `Module` can override some of these per module for tests (`wave_uniform`, `abi_wide`, `gfx_reg` fields, used at `opt.rs:990-1004`).

### Shared infrastructure in lines 1-945
- **`WaveUniform`** (`opt.rs:161-197`): the result of the wave-uniformity analysis. `together()` (`opt.rs:180-187`) says a value made inside a loop where lanes may iterate different numbers of times ("divergent loop") is *not* the same across lanes once read outside that loop. `at()` (`opt.rs:191-196`) is the query used by later passes.
- **Profile knobs** `CseScope`, `LicmMode`, `DescMode`, `SinkRematMode`, `OptConfig` (`opt.rs:199-238`): see "Profiles" below.
- **`Usage`** (`opt.rs:243-262`): which shader feature flags the final code really uses (wave ops, ROVs, int64, typed UAV loads, heap views/samplers, 64-bit atomics, discard, UAV writes). The DXIL validator requires the declared flags to match.
- **Value numbering keys**: `Key` (`opt.rs:266-276`) describes what makes two side-effect-free instructions "the same value". `InstSet` (`opt.rs:337-556`) is a hand-written open-addressing hash set of instruction indices with no heap allocation per lookup and backward-shift deletion (no tombstones). `inst_key_hash`/`inst_key_eq` (`opt.rs:343-458`) hash and compare instructions structurally, treating `a+b` and `b+a` as equal for integer add/mul/and/or/xor, and for floats only under fast math (`opt.rs:303-307`). DXIL calls `IMax/IMin/UMax/UMin` (opcodes 37-40) and `IMad/UMad` (48/49) commute; float `FMax/FMin` (35/36) and `FMad` (46) only with fast math (`opt.rs:310-330`). Load factor 70% (`opt.rs:488`).
- **`FixedFuncs`, `UsageCall`** (`opt.rs:560-577`): precomputed per-function categories so hot loops compare integers, not `dx.op.*` strings.
- **`Tree`** (`opt.rs:581-636`): dominator tree. `common()` is the nearest common dominator; `loop_preheaders()` (`opt.rs:604-635`) finds, for every block in a natural loop, the block that dominates the outermost loop from outside (the "preheader", the spot just before the loop where loop-invariant work can go).
- **`RawRead`, `DescriptorValue`** (`opt.rs:638-654`): records for the raw-load coalescer and descriptor placement.
- **`opposite()`** (`opt.rs:658-672`): the negated comparison predicate (float predicates use `15 - p`, which matches LLVM's numbering; integer ones are paired explicitly).
- **`Facts`** (`opt.rs:680-718`): what is known in the block being walked (bits known true/false, comparisons with known outcome, "at least one of a,b holds" pairs), with undo stacks so the dominator-tree walk doesn't allocate per block.
- **`QuadLanePat`, `GuardSet`, `Demand`** (`opt.rs:720-787`): used by quad-read folding and guarded-select removal. `GuardSet` holds at most 4 conditions; a fifth overwrites slot 3 (`opt.rs:757-759`), which only weakens the guard, so it stays safe.
- Helpers `mask`, `signed`, `integer_compare`, `resolve`, `map_operands` (`opt.rs:789-850`).
- **`Effect`** (`opt.rs:854-886`): classifies every DXIL call. `Pure` (readnone, plus constant-buffer loads and `getDimensions` because a shader cannot change those), `Reads` (buffer/texture reads), `Lanes` (wave and quad ops: they depend on which lanes are running, so they can't be moved across branches freely), `Writes` (stores, atomics, barriers, outputs, discard).
- **`AdaObservation`** (`opt.rs:888-944`): reads `LARP_ADA_FEEDBACK`, a comma list (up to 256) of `<16-hex-digit shader hash>=<registers>:<spills>:<long_scoreboard%>` measured on a real NVIDIA GPU. `pressure()` is true when the shader spilled or used more than 80 registers (`opt.rs:941-943`). Only used when the host GPU is NVIDIA (`opt.rs:900`), by `relieve_pressure` (`opt.rs:8916`, see [[larp-shader - bitcode opt (pressure relief, wide loads and stage inputs)]]).

### Choosing a profile (`opt_config_for`, `opt.rs:1860-1893`)
Every shader gets an `OptProfile` from [[larp-shader - emit by_hash (per-shader fixes)]] (`by_hash.rs:363-411`: a per-hash table `PROFILES` or `LARP_SHADER_PROFILES`; adapted from the "Whiskey" fork). The default is `Auto`, which measures the shader:
1. `peak_live_scalars()` estimates the most values alive at once (roughly, registers needed). See [[larp-shader - bitcode opt (sinking, rematerialization and register pressure)]].
2. `count_invariant_heap_handles()` counts descriptor handles that would be hoisted.
3. Peak ≥ 84, or peak ≥ 64 with ≥ 10 hoistable heap handles → **Balanced** (keep things local to save registers). Peak < 56 → **WideLoads** (plenty of registers, so make loads wider). Otherwise → **Standard** (`opt.rs:1864-1882`).
4. If `Auto` picked `Balanced` for a pixel shader with `LARP_GFX_REG_OPT` on, it also turns on cross-block sinking and rematerialisation (`opt.rs:1886-1891`).

Why this matters: a GPU core runs many groups of 32 threads ("warps") at once and switches between them to hide memory latency. Each warp needs its registers. The more registers a shader uses, the fewer warps fit ("occupancy"), and the worse the GPU hides texture/memory waits. Aggressive reuse and hoisting save instructions but keep more values alive, so for register-heavy shaders the optimiser deliberately does *less*.

`opt_config_of` (`opt.rs:1896-2080`) maps all 21 profiles to six knobs:
| Knob | Meaning |
|---|---|
| `cse` | `AllCrossBlock` (reuse anywhere dominated), `NoFixedCrossBlock`, `LocalPressureOps` (handles/table reads/constant-row cbuffer loads stay block-local), `AllBlockLocal` |
| `dom_loads` | raw buffer load reuse across blocks |
| `hoist_heap_handles` | move uniform heap handles to a common dominator |
| `licm` | loop-invariant code motion: `Full`, `CappedHeader12` (at most 12 per loop header), `None` |
| `descriptors` | `place_descriptors`: `Full`, `LoopOnly`, `CappedLoop4_2` (4 handles + 2 table reads per loop), `None` |
| `sink_remat` | none / phases 1+2 / phases 1+2+3 of `sink_and_rematerialize` |
| `wide_shifted_loads` | reassociate and coalesce shifted/OR'd offsets into 128-bit loads |

### The pipeline (`optimise_with_profile_and_branches`, `opt.rs:2107-2327`)
`optimise` (`opt.rs:2083-2090`) fetches the per-shader profile and, on AMD hosts only, an `AmdBranches` mode ([[larp-shader - bitcode opt (barriers, guarded selects and branch facts)]]). On your NVIDIA card `AmdBranches` is `Off`, so `fold_ped_search` and `branch_on_plain_conditions` never run.

Order:
1. `relax_class_products` (if `DEAD`) – drop `select(cond, 0.0, a*b)` guards noted by the lowering when the product isn't in a strict-float cone (`opt.rs:2113-2115`, body `opt.rs:2329-2364`).
2. Pick `OptConfig` (`opt.rs:2116`).
3. **Main fixpoint loop, up to 6 rounds** (`opt.rs:2122-2170`), stopping early when a round changes nothing:
   - `merge` (CSE, folding, facts, loads, fixed reads) (`opt.rs:2123`)
   - `fuse_cbuffer_rows` if `WIDE` and ABI-wide (`opt.rs:2124-2126`)
   - AMD-only `fold_ped_search` once (`opt.rs:2127-2130`)
   - if `FOLD`: `simplify_select_trees`, `narrow_guarded_selects`, `prune`, AMD-only `branch_on_plain_conditions`, `drop_dead_insts`, `simplify_cfg` (`opt.rs:2131-2145`)
   - if `WIDE`: `reassociate_aligned_add_or` (wide profiles), `coalesce_raw_loads` (`opt.rs:2146-2151`)
   - if `REUSE`: `hoist_loop_invariant` (LICM), `hoist_heap_handles` (`opt.rs:2152-2159`)
   - if `FOLD`: `fold_uniform_wave_reads`, `collapse_invariant_wave_waterfalls` (`opt.rs:2160-2163`)
   - if `FOLD|WIDE`: `rewrite_interval_scan_loops` (`opt.rs:2164-2166`)
   If no module pass but `WIDE` is set, only the wide-load passes run once (`opt.rs:2171-2179`).
4. Branch clean-up (`FOLD|DEAD`): `fold_exec_masks` for non-pixel shaders when `LARP_EXEC_CLEANUP` is on, then `fuse_same_cond_diamonds` (two `if`s on the same condition become one) (`opt.rs:2180-2193`).
5. Guarded selects (`GUARDS|DEAD`): `drop_dead`, then up to 3 rounds of `remove_guarded_selects`, then `merge` again if anything changed (`opt.rs:2194-2206`).
6. `place_descriptors` (`FIXED`, unless profile says `None`) (`opt.rs:2207-2209`).
7. `fold_simple_diamonds` (`opt.rs:2210-2212`).
8. Idioms (`IDIOMS|DEAD`): `retype_float_joins`, `fold_quad_derivatives` for blocks running a whole quad (`opt.rs:2213-2218`).
9. Fast-math only: `contract_non_strict_fmad` (if the lowering allows contraction) (`opt.rs:2219-2224`); `simplify_nextgen_idioms`; up to 3 rounds of `simplify_legacy_muls`, then up to 2 more guarded-select rounds and `simplify_select_trees` (`opt.rs:2225-2249`).
10. `fold_scaled_integer_guards`, `merge_linear_blocks` (`opt.rs:2250-2255`).
11. `WIDE` again: `local_heap_values` (bindless wide + ABI wide), `reassociate_aligned_add_or`, `coalesce_raw_loads` (`opt.rs:2256-2262`).
12. `LOADS`: `coalesce_raw_reads`; `reuse_material_reads` if `LARP_MATERIAL_READS` (`opt.rs:2263-2272`).
13. `share_view_shift_bounds` and a last `merge` restricted to `REUSE|FIXED` (`opt.rs:2273-2279`).
14. `forward_raw_lanes` (`LARP_FORWARD_RAW_LANES`, ABI wide), `narrow_raw_loads` (`opt.rs:2280-2289`).
15. Final (`DEAD`): `drop_dead`, `dedup_barriers`, `narrow_barrier_modes`; `sink_and_rematerialize` if the profile asks; `relieve_pressure` if `LARP_REMATERIALIZE` or `LARP_SCHED_LOADS`; and, last of all for pixel shaders with `LARP_GFX_REG_OPT`, `sink_stage_inputs` and `local_inputs` (`LARP_LOCAL_INPUTS`) (`opt.rs:2290-2321`).
16. Without `DEAD`, `drop_unused_functions` still runs because an unused intrinsic declaration is invalid DXIL (`opt.rs:2322-2326`).

## File by file
- **`opt.rs` lines 1-945**: module documentation, pass-flag constants, the global env switches, shared data structures (`WaveUniform`, the profile knob enums, `Usage`, `Key`, `InstSet`, `Tree`, `Facts`, `GuardSet`, `Demand`, `Effect`, `AdaObservation`) and small helpers. The `impl Module` block starts at `opt.rs:946`.
- **`opt.rs` lines 1860-2328**: profile selection (`opt_config_for`, `opt_config_of`) and the pass driver (`optimise`, the two test-only entry points `optimise_with_profile`/`optimise_with_branches` at `opt.rs:2092-2105`, and `optimise_with_profile_and_branches`).
The rest of `opt.rs` is covered by the other notes listed under Related; tests are in [[larp-shader - bitcode opt (tests)]].

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `DEAD`..`DOM_LOADS`, `MODULE`, `ALL` | `opt.rs:69-102` | Pass bits of `LARP_SHADER_OPT` |
| `abi_wide_loads` … `wave_uniform_opt` | `opt.rs:109-156` | Process-wide env switches |
| `WaveUniform::together/at` | `opt.rs:176-197` | Is a value the same in all lanes where it is read |
| `OptConfig` | `opt.rs:230-238` | What one profile runs |
| `Usage` | `opt.rs:243-262` | Feature flags actually used |
| `Key`, `InstSet`, `KeyCtx` | `opt.rs:266-556` | Allocation-free value numbering table |
| `Tree`, `loop_preheaders` | `opt.rs:581-636` | Dominator tree and loop preheaders |
| `Facts` | `opt.rs:680-718` | Known conditions in the current block |
| `effect` | `opt.rs:869-886` | Side-effect class of a DXIL function |
| `AdaObservation::current` | `opt.rs:896-939` | Per-shader NVIDIA measurements from `LARP_ADA_FEEDBACK` |
| `opt_config_for` | `opt.rs:1860-1893` | `Auto` profile heuristic |
| `opt_config_of` | `opt.rs:1896-2080` | Profile → knobs table |
| `optimise` | `opt.rs:2083-2090` | Entry point |
| `optimise_with_profile_and_branches` | `opt.rs:2107-2327` | The pass order |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `LARP_SHADER_OPT` | all passes + fast FP on NVIDIA | Bit mask of passes (see table above); decimal or `0x` hex | `emit/mod.rs:264-323` |
| `LARP_ABI_WIDE_LOADS` | on | Wider raw reads across non-buffer stores, cbuffer row fusion | `opt.rs:109-112` |
| `LARP_NEXTGEN_CODEGEN` | on | Stronger bounds and extra reductions | `opt.rs:118-121` |
| `LARP_EXACT_VIEW_ID` | on | Exact view-ID dependency tables | `opt.rs:126-129` |
| `LARP_WAVE32_INTRINSICS` | on | Native wave32 vote/shuffle folding | `opt.rs:135-138` |
| `LARP_GFX_REG_OPT` | on | Pixel shader register relief | `opt.rs:145-148` |
| `LARP_WAVE_UNIFORM_OPT` | on | Wave-uniformity analysis and folds | `opt.rs:153-156` |
| `LARP_ADA_FEEDBACK` | empty | Per-shader `hash=regs:spills:scoreboard` list (max 256 entries), NVIDIA only | `opt.rs:906` |
| `LARP_EXEC_CLEANUP` | on | `fold_exec_masks` on non-pixel shaders | `opt.rs:2183` |
| `LARP_MATERIAL_READS` | on | `reuse_material_reads` | `opt.rs:2268` |
| `LARP_FORWARD_RAW_LANES` | on | `forward_raw_lanes` | `opt.rs:2283` |
| `LARP_REMATERIALIZE` | on | rematerialisation in `relieve_pressure` | `opt.rs:2305` |
| `LARP_SCHED_LOADS` | on | load scheduling in `relieve_pressure` | `opt.rs:2306` |
| `LARP_LOCAL_INPUTS` | on | `local_inputs` for pixel shaders | `opt.rs:2318` |
| Per-shader profile (`PROFILES` table / `LARP_SHADER_PROFILES`) | `Auto` | Chooses `OptConfig` | `by_hash.rs:358-411` |
| Auto thresholds | 64 / 10 / 84 / 56 | Live-value thresholds for Balanced / WideLoads | `opt.rs:1864-1867` |
| Fixpoint rounds | 6 | Max rounds of the main loop | `opt.rs:2122` |

All `LARP_*` switches above are read once per process (`OnceLock`); changing them needs a restart and, because the pass mask is part of the cache key, possibly a shader cache rebuild (**unsure** whether every switch, not only `LARP_SHADER_OPT`, is in the cache key; if not, a stale cache can hide a switch change).

## Log messages
None. This file writes nothing to launcher.log.

## Performance
- **CPU (compile time):** the main loop can run 6 rounds, and each round recomputes dominator trees, effects tables and several analyses from scratch (`merge` alone is called from up to 5 places). On a 6-core CPU this only matters during shader compiles (loading screens, first time a new material/effect appears), where it lengthens hitches. The `InstSet` design (`opt.rs:333-556`) shows the authors already optimised the hottest table.
- **GPU (what you feel in fps):** the profile choice is the single most important knob for an RTX 2070. Turing has 64K 32-bit registers per SM; a shader using more than 64 registers per thread starts to lose occupancy, and above ~128 it halves it again. `Auto`'s thresholds (64/84 live values) are counted in SSA values *before* the NVIDIA compiler allocates registers, so they are a rough proxy.
- Which passes matter most on RTX 20 (summary across all notes): wave-uniform folds and heap-handle uniformity (scalarisation of descriptor loads), raw-load coalescing into vector loads (fewer memory instructions), guarded-select removal (fewer live values), the interval-scan rewrite (big win in light/decal list loops), and the pressure-aware profile selection. Pure integer folding and dead-code removal mostly shrink the DXIL; the NVIDIA compiler would do most of that itself.

## Risks, bugs and oddities
- `LARP_EXACT_VIEW_ID` and `LARP_WAVE32_INTRINSICS` doc comments say `no` turns them off (`opt.rs:123`, `opt.rs:131`), but `env_switch_on` only accepts `0`, `off`, `false` (`lower.rs:502`). Confidence: high (comment/behaviour mismatch).
- `AdaObservation` only checks "is NVIDIA" (`opt.rs:900`), not which generation. Measurements taken on an RTX 40 ("Ada") card would be applied on your RTX 20 card, where register file size and latency differ. Confidence: high.
- `LARP_ADA_FEEDBACK` entries with more than 255 registers or a scoreboard above 100 are silently dropped (`opt.rs:919-921`). Confidence: high (by design, but silent).
- The fixpoint loop stops after 6 rounds even if passes still change things (`opt.rs:2122`). Safe, just possibly less optimised. Confidence: high.
- The `Auto` heuristic is computed before any optimisation has run (`opt.rs:2116`), so a shader that would shrink a lot may be classified as high-pressure and get the more conservative profile. Confidence: medium.

## How it could be improved
1. **[low-end] [visual-neutral]** Make the `Auto` thresholds GPU-aware: Turing (RTX 20) has a 64-register occupancy cliff. Re-run `peak_live_scalars` after the first `merge` round and re-pick the profile. Impact medium, effort small.
2. **[low-end]** Make `LARP_ADA_FEEDBACK` keyed by GPU architecture (or rename it and add a Turing table) and ship measured entries for the heaviest open-world shaders. Impact medium-high for the hot shaders, effort medium.
3. **[stutter]** Cache the dominator tree, effects vector and def-block tables across passes inside one round and only rebuild when the CFG changes. Shorter compiles mean shorter first-encounter hitches on a 6-core CPU. Impact medium, effort medium.
4. **[stutter]** Add a cheap "nothing to do" pre-check per pass (e.g. skip `rewrite_interval_scan_loops` and `collapse_invariant_wave_waterfalls` when the shader has no loops or no wave ops). Impact low-medium, effort small.
5. **[maintainability]** Fix the `no` comment mismatch, and log the chosen profile and peak-live estimate per shader hash at debug level so the owner can see which shaders are register-limited. Impact low, effort small.

## Related
- [[larp-shader - bitcode opt (sinking, rematerialization and register pressure)]]
- [[larp-shader - bitcode opt (barriers, guarded selects and branch facts)]]
- [[larp-shader - bitcode opt (integer ranges and idiom folding)]]
- [[larp-shader - bitcode opt (simplify peephole rules)]]
- [[larp-shader - bitcode opt (memory reads, descriptors and raw-load coalescing)]]
- [[larp-shader - bitcode opt (merge, CSE and control-flow cleanup)]]
- [[larp-shader - bitcode opt (pressure relief, wide loads and stage inputs)]]
- [[larp-shader - bitcode opt (late rewrites, loop hoisting and wave uniformity)]]
- [[larp-shader - bitcode opt (tests)]]
- [[larp-shader - emit by_hash (per-shader fixes)]], [[larp-shader - lower 01 (overview, entry and retry loop)]], [[larp-shader - emit bitcode (DXIL module writer)]]
