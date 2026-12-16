---
crate: larp-shader
files:
  - crates/larp-shader/src/emit/bitcode/opt.rs lines 13561-19308 (5748 lines)
lines: 5748
tags: [audit, audit/larp-shader, topic/shader-optimizer, topic/tests]
aliases: [shader optimizer tests, opt.rs tests, pr3145_tests, every_pass_leaves_what_random_programs_store, random program interpreter, validate_audit_shaders, LARP_AUDIT_DIR, LARP_AUDIT_OUT, LARP_AUDIT_MAX_WAVE, benchmark_bitcode_opt_and_write, optimise_usage_and_write_are_deterministic_across_random_modules, ped_searches, PED_VELOCITY, inst_set_backward_shift_matches_hashmap_across_stress_ops, shader optimiser regression tests]
---
# Shader optimizer tests (what protects each optimization pass)

**In one paragraph:** Overproof turns console shaders into DXIL, the shader format a Windows D3D12 driver accepts. Before writing the DXIL out, `opt.rs` runs many cleanup passes ("optimisations") that remove or rewrite wasted work so the GPU runs less code. A wrong rewrite shows up in game as broken visuals (red smoke, wrong skinning, black pixels) or a crash. The last 5,748 lines of `opt.rs` are the automated tests that check these passes. Almost all build a tiny fake shader by hand, run one pass or a set of passes, and check the result. Others check that random programs still store the same values after every pass, that the output bytes are the same on every run, and (only when run by hand) that real game shaders still pass Microsoft's DXIL validator. This note lists every test, the pass it protects and the passes that have no tests.

## At a glance
| | |
|---|---|
| Job | Unit, regression, differential and determinism tests for the DXIL bitcode optimizer |
| Runs on | `cargo test` only (developer machine or CI). Never runs in the game |
| Hot path? | No. Test code is not built into the shipped DLL (`#[cfg(test)]`, `opt.rs:13561`, `opt.rs:15599`) |
| Depends on | [[larp-shader - bitcode opt (overview and pass pipeline)]] and every pass note below; `crate::emit::shader::Shader` (the test helper that builds DXIL-style modules); `crate::emit::lower::emit_float_class`; `crate::emit::validator` (dxil.dll) |
| Used by | Developers. Nothing in the game |

## How it works

### 1. Two test modules
- `mod tests` (`opt.rs:13562`-`15597`): 38 tests, mostly built with `Shader::new(pixel)` (a module that already has DXIL handle helpers such as `root_srv_handle`, `heap_handle`, `user_data_handle`) or a bare `Module::default()`.
- `mod pr3145_tests` (`opt.rs:15600`-`19308`): 53 tests. The name points at the upstream pull request that added them **(unsure: the PR itself is not in this repo)**. They use a `Kit` (`opt.rs:15604`-`15632`): a module with a `main` function and three stand-in DXIL functions, one for each kind of effect: `pure` (`dx.op.binary.i32`, read-none), `reads` (`dx.op.bufferLoad.i32`, read-only) and `writes` (`dx.op.bufferStore.i32`, has side effects). Many tests call `m.write()` at the end so the bitcode writer also runs without panicking.

In total: **91 tests, 2 of them `#[ignore]`** (only run when asked for by name or with `--ignored`).

### 2. Hand-built "before and after" tests (most tests)
Pattern: build a few blocks of instructions, call `m.optimise(FLAGS)` with only the pass flags under test (for example `GUARDS | DEAD`, `LOADS`, `INT_RANGE | DEAD`), then check:
- the exact shape of the result (which instruction an operand now points at, how many loads are left, the byte mask on a raw load), and/or
- that the values are still right, using a small evaluator.

Helpers:
- `instruction`, `calls` (`opt.rs:13566`-`13581`): fetch the op behind a value; list the calls to a named DXIL function in a block.
- `eval_integer` (`opt.rs:13698`-`13765`): computes a 32-bit integer expression for one input value. It knows add, sub, mul, and/or/xor, shifts, four compares, select, bitcast and a few DXIL calls (isNaN/isInf/isFinite/isNormal opcodes 8-11, countbits 31, umax 39, umin 40, ibfe/ubfe 51/52). Tests compute expected values on the original graph and compare after the pass, so a rewrite that changes any answer fails.
- `raw` (`opt.rs:14330`-`14353`): emits a `rawBufferLoad` (opcode 139) of one dword.
- `stores`, `body`, `diamond` (`opt.rs:15724`, `15634`, `15981`): read the store operands left in a block, count a block, build an if/else "diamond" (`entry: c = x < y; then | other; join`).

### 3. The random-program differential test (strongest safety net)
`every_pass_leaves_what_random_programs_store` (`opt.rs:17247`-`17301`):
1. `random_program(seed)` (`opt.rs:17170`-`17214`) generates a structured program in the style the shader lowering makes: 5 "registers" read from `loadInput`, nested if/else and small loops up to depth 3 (`Gen::code/branch/repeat`, `opt.rs:17083`-`17167`), every register joined with a phi at every join, guarded writes as `select(cond, new, old)`, conditions reused behind their own branch, repeated reads of the same place, stores, float math read back as bits, bool-to-int casts and bitcast round trips (`Gen::statement`, `opt.rs:17003`-`17081`).
2. `run` (`opt.rs:16741`-`16928`) is a tiny interpreter. It executes the module on given inputs and records every store (name and operands) plus how it ended (`ret` or "still running" after 4,000 blocks). It models 16 words of memory, integer and float maths, ordered/unordered float compares, casts, and the DXIL calls the generator uses (`loadInput`, countbits, ubfe/ibfe, `binary.i32` as min, `cbufferLoadLegacy` as a rotation of an input, `bufferLoad` from memory, `waveReadLaneFirst` as a plain function of its arguments). Reading a value before its definition ran panics, which catches passes that move code to the wrong place.
3. For 400 seeds and 6 input sets each, it runs the original and the program after each of 11 pass sets (`DEAD`, `FOLD`, `REUSE`, `FACTS`, `LOADS`, `FIXED`, `DOM_LOADS`, `WIDE`, `FOLD|FACTS`, `FOLD|REUSE|DEAD`, `ALL`) and requires the same store trace. It also requires `ALL` to remove more than 4,000 instructions in total (`opt.rs:17300`), so a pass that silently stops working fails the test.

Limits (important): the interpreter models one lane (one GPU thread), so wave operations and uniformity rewrites are only checked as "same answer on one thread". The generator never emits `rawBufferLoad`, heap handles, cbuffer row loads, barriers or pixel inputs, so the memory passes (`LOADS`, `WIDE`, `FIXED`, `DOM_LOADS`) run but find almost nothing to do. `INT_RANGE`, `IDIOMS` and `GUARDS` are only tested as part of `ALL`, never alone.

### 4. Determinism and bitcode output
- `optimise_usage_and_write_are_deterministic_across_random_modules` (`opt.rs:18767`-`18784`): builds 50 seeded modules twice with `build_random_module` (`opt.rs:18576`-`18764`: entry loads from a fixed table slot, two branches of 24 random ops, duplicate phis, an optional constant branch, a loop with an invariant table read, a UAV store, an unused function and an unused constant table). Runs `optimise(ALL)`, `usage()`, `single_latches()` and `write()`, and requires the same `usage()` and byte-identical output starting with the LLVM bitcode magic `BC\xC0\xDE`. It also checks that the unused helper and the `dead_tbl` global were removed. This matters because the shader cache keys on output: non-deterministic output would cause cache misses, recompiles and stutter (see [[larp-shader - bitcode opt (overview and pass pipeline)]]).
- `inst_set_backward_shift_matches_hashmap_across_stress_ops` (`opt.rs:15435`-`15556`): checks the custom open-addressing hash set `InstSet` (used to find duplicate instructions for CSE, "common subexpression elimination": computing the same thing once) against Rust's `HashMap` over 2,000 random insert, look-up, remove and clear steps, including commutative integer ops written both ways and float adds that must not be treated as commutative.

### 5. Hand-run tests (ignored by default)
- `validate_audit_shaders` (`opt.rs:15558`-`15596`, `#[ignore]`): translates every `*.cdxil` file in a folder with the full translator `crate::emit::translate` and runs the real Microsoft validator (`dxil.dll`, loaded through `Validator::default_path()`) on each result. It panics on the first failure and requires at least one file. Optional: writes each `.dxil` to an output folder; overrides the host wave size. This is the only test that touches real game shaders. It checks that they are valid, not that they are correct or fast.
- `benchmark_bitcode_opt_and_write` (`opt.rs:18786`-`18869`, `#[ignore = "release microbenchmark"]`): (1) prints a blake3 digest over 50 optimized random modules, so two branches can be compared for bit-exact output; (2) times build + `optimise(ALL)` + `usage` + `write` for 2,000 random modules; (3) times 200 large compute shaders (400 unrolled raw-load steps each) through `Shader::finish()`. It only prints timings and has no limits that can fail. This is the only measure of optimizer CPU time, and that time is spent while shaders compile, which is a cause of stutter.

### 6. Test-only switches
- `crate::emit::lower::TEST_HOST_WAVE32` (`opt.rs:18069`, `18146`): forces "host runs 32-wide waves" for one test, restored even if the test panics (`catch_unwind`). RTX 20 cards run 32-wide waves ("warps"), so this is the setting that matches the owner's GPU.
- Module setters used to switch features per test without env vars: `set_fast_fp`, `set_allow_fmad_contract`, `set_strict_outputs`, `set_abi_wide`, `set_gfx_reg`, `set_wave_uniform`, `mark_whole_quad`, and `optimise_with_profile(.., OptProfile::{WideLoads, Balanced, Auto})`, `optimise_with_branches(.., AmdBranches::for_shader(amd, hash))`.

## Test map (every test, grouped by the pass it protects)

Pass flag names are the constants at `opt.rs:70`-`102` (see [[larp-shader - bitcode opt (overview and pass pipeline)]]).

### Whole pipeline and infrastructure -> [[larp-shader - bitcode opt (overview and pass pipeline)]]
| Test | Line | Checks |
|---|---|---|
| `every_pass_leaves_what_random_programs_store` | `opt.rs:17247` | 400 random programs x 11 pass sets keep the same stores; `ALL` removes >4,000 instructions |
| `optimise_usage_and_write_are_deterministic_across_random_modules` | `opt.rs:18767` | Same output bytes and `usage()` twice; dead function and table dropped |
| `inst_set_backward_shift_matches_hashmap_across_stress_ops` | `opt.rs:15435` | CSE hash set agrees with `HashMap` |
| `validate_audit_shaders` (ignored) | `opt.rs:15560` | Real `.cdxil` corpus passes dxil.dll |
| `benchmark_bitcode_opt_and_write` (ignored) | `opt.rs:18788` | Prints digests and timings only |
| `every_f32_class_mask_matches_the_gcn_bits` | `opt.rs:13768` | Not an optimizer test: checks `lower::emit_float_class` for all 1,024 class masks, native and emulated (see [[larp-shader - lower 01 (overview, entry and retry loop)]]) |

### Guarded selects, branch facts, barriers, AMD branch gate -> [[larp-shader - bitcode opt (barriers, guarded selects and branch facts)]]
| Test | Line | Checks |
|---|---|---|
| `guarded_selects_fold_through_shared_arithmetic_in_either_arm` | `opt.rs:13584` | `GUARDS` folds `select(g, x, 1)` inside an arm already guarded by `g`, values preserved |
| `guarded_selects_preserve_different_demands_effects_and_loop_edges` | `opt.rs:13628` | Fold is refused when another use needs the other arm, another guard, an unguarded use, a wave op, a derivative or a loop back edge |
| `a_branch_taken_says_what_its_condition_is` | `opt.rs:16041` | `FACTS`: behind `if (c)`, `c` is true, `!c` false, and both halves of `a && b` hold; nothing known after the join |
| `select_facts_and_or_pairs_collapse_exec_chains` | `opt.rs:18288` | Facts learned from select-encoded `or`/`and` exits collapse an exec-mask chain to `select(flag, x, 0)` |
| `ped_searches_fold_facts_eq` / `_ne` / `ped_searches_all_eq` / `_ne` | `opt.rs:15848`-`15865` | With the AMD branch gate on for hash `PED_VELOCITY` (`opt.rs:15740`), the impossible "wrong arm" store goes away but both non-uniform heap handles stay separate (upstream AMD skinning bug) |
| `ped_searches_keep_both_successors_without_the_gate_or_proof` | `opt.rs:15868` | Without AMD, wrong hash, hash 0, no `FACTS`, a different test or a bypass edge, all three stores stay |
| `redundant_barriers_collapse_unless_separated_by_memory_ops` | `opt.rs:17217` | `dedup_barriers`/`narrow_barrier_modes`: barriers mode 1, 9, 9, store, 9 become 9, 9 |
| `bitcast_select_and_guarded_select_chains_collapse` | `opt.rs:17432` | Three selects on the same guard through float bitcasts become one, values preserved (also uses narrowing, see note 9) |

### Integer ranges and idioms -> [[larp-shader - bitcode opt (integer ranges and idiom folding)]]
| Test | Line | Checks |
|---|---|---|
| `f16_round_trip_folds_only_the_widening_use_and_only_with_fast_fp` | `opt.rs:13807` | `f16ToF32(f32ToF16(x))` becomes `x` only with fast float math and only through safe bit packing |
| `countbits_lane_masks_fold_at_every_boundary` | `opt.rs:13872` | `countbits((1<<n)-1)` lane-mask patterns become `min(n, 32/64)` at bounds 31, 63, 64, unbounded |
| `countbits_mask_lt_pair_folds_to_console_lane` | `opt.rs:17304` | 64-lane "lanes below me" countbits pair becomes `lane & 63` (console 64-wide waves) |
| `uniform_lane_reads_drop_with_their_ballot_and_helper_fallback` | `opt.rs:13921` | Lane reads of a value that is the same on all lanes are dropped, and the ballot and helper-lane fallback with them; varying values keep them |
| `group_id_broadcast_folds_but_a_potentially_mutable_buffer_does_not` | `opt.rs:14000` | `waveReadLaneFirst(groupId*128)` folds; a read from a writable UAV does not |
| `quad_differences_keep_the_exact_pair_and_require_a_whole_pixel_quad` | `opt.rs:14046` | Quad-lane subtractions become ddx/ddy-fine only in pixel shaders with a whole 2x2 quad, in one block |
| `float_phi_removes_round_trip_bitcasts_and_preserves_integer_consumers` | `opt.rs:14113` | `retype_float_joins` turns int phis of float bits into float phis, keeping a NaN payload exact; not when an integer use exists |
| `float_join_cycles_preserve_exact_bits_and_propagate_integer_uses` | `opt.rs:14165` | Same for loop cycles with selects, `-0.0` and `undef` |
| `bitfield_extract_folds_signed_unsigned_and_bounded_dynamic_offsets` | `opt.rs:14279` | Shift-and-mask patterns become `ubfe`/`ibfe` for all widths 1-31; noncontiguous masks and unbounded shifts are not folded |
| `shifted_reads_share_one_bound_and_keep_per_lane_wrap` | `opt.rs:14713` | `share_view_shift_bounds`: 8 clamped view-shift addresses share one bound, exact for wrap cases |
| `shifted_reads_preserve_unbounded_shifts_and_shared_intermediates` | `opt.rs:14770` | That pass leaves unbounded shifts and values with other uses alone |
| `proves_overflow_guards_with_bounded_phi_and_variable_arithmetic` | `opt.rs:14891` | `simplify_integer` proves `sum < base` false only when the add cannot wrap |
| `preserves_overflow_fallback_only_when_it_can_change_the_address` | `opt.rs:14937` | `umax(x, x+12)` dropped only if `x` is bounded |
| `removes_alignment_masks_only_from_aligned_offsets` | `opt.rs:14981` | `& ~3` dropped only on provably 4-aligned addresses |
| `removes_descriptor_clamps_and_masks_that_cannot_change_the_address` | `opt.rs:15012` | Redundant `umin` clamps and masks on descriptor indices are removed |
| `keeps_bounds_that_can_change_a_value_and_handles_wrapping_arithmetic` | `opt.rs:15058` | Clamps that can matter (wrapping add or mul, umax) are kept |
| `drops_unused_intrinsic_declaration_with_integer_folding_alone` | `opt.rs:15101` | A folded constant `umin` also removes its declaration without `DEAD` (`opt.rs:2322`-`2326`) |
| `composes_integer_casts_without_changing_sign_bits` | `opt.rs:15120` | zext/sext/trunc chains compose correctly **(unsure whether this rule is in note 4 or note 5)** |

### Peephole simplification (FOLD) -> [[larp-shader - bitcode opt (simplify peephole rules)]]
| Test | Line | Checks |
|---|---|---|
| `constants_and_identities_fold` | `opt.rs:15889` | `x+0`, `-1&x`, `x>>0`, `x*1`, `x\|x`, bitcast round trip, constant shifts; a shift by 32 is left alone |
| `float_arithmetic_is_not_folded` | `opt.rs:15937` | Without fast math, `x+0.0` and `x*1.0` stay and `x+y` is not merged with `y+x`; constant float compares (with NaN) do fold |
| `fast_fp_folds_identities_fmad_and_legacy_f16_mask` | `opt.rs:15156` | Fast math: `/4` becomes `*0.25`, `fmad(x,1,k)` becomes `x+k`, `f32ToF16 & 0xffff` becomes the call itself |
| `fast_float_peep_holes_keep_strict_operations_and_nontrivial_clamps` | `opt.rs:15339` | `-(-x)`, `abs(abs)`, saturate with max/min clamps fold only with fast math; `min(sat, 0.5)` kept |
| `fast_fp_preserves_unfused_mul_add_for_depth_invariance` | `opt.rs:15401` | Never fuses `a*b+c` into FMad by default, so depth pre-pass and G-buffer positions stay bit-identical (prevents z-fighting) |
| `retypes_selects_without_fast_math_or_changing_constant_bits` | `opt.rs:15208` | Selects of bitcast floats become float selects; `-0.0` and NaN payload bits exact |
| `binary_umin_and_const_heap_handle_fold` | `opt.rs:16467` | Constant `umin` folds and a constant heap index clears the non-uniform flag |
| `folds_add_sub_shift_mask_bfrev_float_ops_and_uniform_heap_nu` | `opt.rs:17822` | `(x+k)-k`, shift pairs, `bfrev(1)`, nested fmax/fmin, constant fmad, and non-uniform flag cleared on a uniform heap index |
| `folds_urem_pow2_add_low_mask_umin_cmp0_and_bool_selects` | `opt.rs:17996` | `% 32` becomes `& 31`, bool selects simplify, `umin(x,4096) != 0` folds behind `x != 0` |
| `folds_pow2_udiv_xor_select_unary_bits_and_wave32_ballot` | `opt.rs:18068` | In wave32 mode: `/8` becomes `>>3`, ballot word 1 is 0, countbits of half-ballots fold, constant `firstbitlo` folds |
| `folds_binary_i32_identities_pow2_mul_and_ubfe_of_shl` | `opt.rs:18872` | Identity umax/umin/imax/imin clamps vanish, `*128` becomes `<<7`, `ubfe(4,24,x<<24)` becomes `x&15`, plus WIDE coalescing to 2 loads |
| `folds_and_of_ubfe_and_med3_constant_clamp` | `opt.rs:19101` | `ubfe(16,8,x)&255` becomes `ubfe(8,8,x)`; `med3(x,0,1)` becomes `saturate(x)` |

### Memory reads, descriptors, raw-load coalescing -> [[larp-shader - bitcode opt (memory reads, descriptors and raw-load coalescing)]]
| Test | Line | Checks |
|---|---|---|
| `hoists_shared_table_reads_and_uniform_heap_handles_out_of_a_loop` | `opt.rs:14356` | `FIXED`: user-data row, table read, shift read and the uniform heap handle move to the preheader; varying ones stay |
| `coalesces_two_three_and_four_raw_dwords_with_original_extracts` | `opt.rs:14452` | `LOADS`: 2-4 adjacent dword loads become one load with mask 3, 7 or 15 |
| `raw_widening_accepts_or_offsets_only_when_they_cannot_overlap` | `opt.rs:14496` | `base \| 8` counts as `base + 8` only when `base` is 16-aligned |
| `raw_widening_can_continue_through_a_linear_edge_until_a_barrier` | `opt.rs:14539` | Coalescing across a fall-through block, stopped by a barrier |
| `joins_adjacent_masked_reads_and_offsets_each_extract` | `opt.rs:14571` | Two 2-dword loads become one 4-dword load with extracts renumbered |
| `late_reuse_requires_a_dominating_immutable_load` | `opt.rs:14609` | A later read reuses an earlier wider one only if it dominates, the table is immutable and `GUARDS` is on |
| `raw_coalescing_respects_stores_atomics_barriers_and_status` | `opt.rs:14677` | Store, atomic, barrier or a read of the status word blocks coalescing |
| `raw_coalescing_does_not_assume_wrapping_or_saturating_adds_are_affine` | `opt.rs:14814` | No coalescing when `+4` could wrap |
| `coalesces_guarded_offsets_from_tagged_heap_entries_and_view_shifts` | `opt.rs:14836` | Four overflow-guarded offsets from a tagged heap entry merge into one mask-15 load |
| `raw_srv_reuse_requires_dominance_and_an_unbroken_memory_region` | `opt.rs:16221` | `DOM_LOADS`: reuse across blocks only with no write, back edge, UAV or different offset |
| `host_table_raw_srv_reads_are_reused_across_writes_and_back_edges` | `opt.rs:16277` | Host tables (strides, shifts, tables, memory slots in the root CBV space) count as never-written; the UAV at 253 and other slots do not |
| `fixed_reuses_reads_across_blocks_only_without_buffer_stores` | `opt.rs:18441` | `FIXED` reuses a read across blocks only if the shader has no buffer stores |
| `post_shift_fixed_table_offset_hoists_duplicate_t252_loads` | `opt.rs:18981` | Two identical t252 loads in sibling branches become one |

### Merge, CSE and control-flow cleanup -> [[larp-shader - bitcode opt (merge, CSE and control-flow cleanup)]]
| Test | Line | Checks |
|---|---|---|
| `unread_results_without_effect_are_dropped` | `opt.rs:15639` | `DEAD` removes unused pure and read-only calls; keeps stores and their inputs |
| `branch_conditions_and_phi_cycles` | `opt.rs:15662` | A phi that only feeds itself round a loop is removed; the loop counter stays |
| `wave_operations_have_no_effect_of_their_own` | `opt.rs:15694` | An unused `waveReadLaneFirst` is removed, the barrier stays, unused declarations go and function numbers are fixed |
| `a_value_is_reused_below_its_block_and_not_beside_it` | `opt.rs:16004` | `REUSE` (CSE) only reuses a value in blocks it dominates |
| `a_read_is_reused_within_its_block_until_a_store` | `opt.rs:16165` | Buffer reads reused until a store; cbuffer reads reused across blocks |
| `a_branch_on_a_constant_goes_one_way` | `opt.rs:16122` | Repeated branch test: the dead side is pruned, the chain merged and phis fixed |
| `a_join_of_one_value_and_two_equal_joins` | `opt.rs:16703` | Phi with equal inputs becomes the value; two equal phis (inputs in another order) merge |
| `linear_block_merging_preserves_store_order_and_loop_phi_edges` | `opt.rs:14226` | `merge_linear_blocks` keeps store order and fixes loop phi edges |
| `late_reuse_requires_a_dominating_immutable_load` | `opt.rs:14609` | (also listed above) |

### Pressure relief, wide loads, stage inputs -> [[larp-shader - bitcode opt (pressure relief, wide loads and stage inputs)]]
| Test | Line | Checks |
|---|---|---|
| `contiguous_scalar_raw_srv_loads_coalesce_unless_separated_by_write` | `opt.rs:16346` | `WIDE`: out-of-order x+12/0/8/4 become one mask-15 load; a write between splits; a 1-dword gap gives mask 7 |
| `profile_wide_loads_coalesces_aligned_add_or_offsets` | `opt.rs:19151` | `OptProfile::WideLoads` re-associates `(aligned+16)\|4/8/12` so four loads become one |
| `abi_wide_fuses_same_cbuffer_row_loads` | `opt.rs:19202` | `fuse_cbuffer_rows`: two row indices proved equal become one cbuffer load |
| `gfx_reg_sinks_pixel_stage_input_into_branch` | `opt.rs:19240` | `sink_stage_inputs`: a pixel input read is moved into the only branch that uses it |

### Late rewrites, loop hoisting, wave uniformity -> [[larp-shader - bitcode opt (late rewrites, loop hoisting and wave uniformity)]]
| Test | Line | Checks |
|---|---|---|
| `loop_invariant_handles_and_host_table_reads_hoist_to_preheader` | `opt.rs:16507` | LICM ("loop-invariant code motion": moving work that gives the same answer every iteration out of the loop) for handles and table reads; a non-uniform handle stays |
| `a_constant_read_from_a_heap_slot_stays_in_its_branch_of_a_loop` | `opt.rs:16600` | A read through a heap handle is not hoisted out of its guarding branch; the bound CBV read is |
| `shared_sibling_heap_handles_hoist_to_lca` | `opt.rs:17368` | `hoist_heap_handles`: the same handle in both branches is created once in the common dominator |
| `narrow_guarded_selects_skips_dead_select_sharing_operand_with_live_arm` | `opt.rs:17481` | Regression for "red smoke / explosions" (commit `6a17862db2c70793`): a dead inner select must not rewrite a shared operand |
| `scaled_integer_guard_requires_the_same_conversion_and_positive_scale` | `opt.rs:15254` | `x==0 ? 0 : x*k` becomes `x*k` only for a positive finite normal `k` and the same int-to-float conversion |
| `scaled_integer_guard_does_not_introduce_explicit_fmad` | `opt.rs:15310` | That fold must not create an FMad |
| `selective_fast_fp_preserves_sv_position_and_contracts_shading` | `opt.rs:18931` | `contract_non_strict_fmad`: position math stays strict and unfused; TEXCOORD math becomes FMad |
| `select_trees_collapse_and_factor_common_guards` | `opt.rs:19034` | `simplify_select_trees`: 7 nested selects become 2 |
| `raw_load_mask_narrows_trailing_lanes_and_keeps_leading_ones` | `opt.rs:19066` | `narrow_raw_loads`: unused trailing dwords dropped from the mask; leading ones kept so the address does not move |
| `uniform_wave_read_lane_first_folds` | `opt.rs:17535` | `waveReadLaneFirst(groupId<<5)` removed |
| `wave_uniform_folds_uniform_read_lane_first_only` | `opt.rs:19278` | With `set_wave_uniform`: the cbuffer-fed one folds, the thread-id-fed one stays |
| `wave_uniform_tracks_srv_loads_and_uniform_phis_and_rejects_divergent_phis` | `opt.rs:18151` | Uniformity flows through SRV loads and phis of uniform branches; a phi after a per-thread branch stays non-uniform |
| `wave_uniform_and_rlf_fold_collapse_helper_lane_select` | `opt.rs:18242` | `select(isHelperLane, idx, readFirst(idx))` in a uniform loop folds away |
| `reconvergent_divergent_branch_in_loop_preserves_uniform_counter_phi` | `opt.rs:18351` | A per-thread if/else inside the loop does not stop the counter being uniform |
| `divergent_cbuffer_load_keeps_wave_read_lane_first` | `opt.rs:18411` | A cbuffer row indexed by thread id is not uniform |
| `invariant_wave_waterfall_loop_collapses` | `opt.rs:17679` | A "waterfall" loop (one pass per distinct descriptor value across the wave) whose key is loop-invariant is removed |
| `empty_wave_waterfall_spinloop_collapses` | `opt.rs:17788` | An empty waterfall spin loop is removed |
| `wave32_cooperative_interval_scan_rewrites_176b_lookup` | `opt.rs:17574` | A per-thread linear search over 176-byte records becomes a wave-cooperative scan (uses `waveActiveBallot`) |
| `divergent_guarded_interval_scan_is_not_rewritten` | `opt.rs:18476` | Same loop behind a per-thread branch is left alone |
| `drops_unused_intrinsic_declaration_with_integer_folding_alone` | `opt.rs:15101` | (also listed above; uses `drop_unused_functions`) |

## File by file
- **`crates/larp-shader/src/emit/bitcode/opt.rs` lines 13561-19308**: the two `#[cfg(test)]` modules described above: shared helpers (`instruction`, `calls`, `eval_integer`, `count_low_ones`, `raw`, `Kit`, `diamond`, `stores`, `ped_searches`, `ped_writes`, `check_ped_searches`), the `run` interpreter, the `Gen` random program generator, `build_random_module`, 89 normal tests and 2 ignored ones. The implementation is in lines 1-13560, covered by notes 1-9.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `eval_integer` | `opt.rs:13698` | Evaluates a small integer graph for one input value |
| `raw` | `opt.rs:14330` | Emits a one-dword `rawBufferLoad` |
| `Kit` / `kit()` | `opt.rs:15604` / `15612` | Module with `main` and a pure, a read-only and a side-effect function |
| `Diamond` / `diamond()` | `opt.rs:15971` / `15981` | If/else shape used by many CSE and facts tests |
| `ped_searches` | `opt.rs:15744` | Reduced fixture of an AMD skinning shader (from upstream vodka#1489) |
| `run` | `opt.rs:16741` | Single-lane interpreter producing a store trace |
| `Gen` | `opt.rs:16933` | Random structured program generator (xorshift RNG) |
| `random_program` | `opt.rs:17170` | Builds a program from a seed |
| `build_random_module` | `opt.rs:18576` | Different random module used for determinism and the benchmark |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `LARP_AUDIT_DIR` | `F:\Temp\shader-audit` | Folder of `*.cdxil` shaders for `validate_audit_shaders` | `opt.rs:15562` |
| `LARP_AUDIT_OUT` | unset | If set, writes each translated `.dxil` there | `opt.rs:15563` |
| `LARP_AUDIT_MAX_WAVE` | unset | Overrides host max wave size (e.g. `32` for RTX 20) via `set_host_max_wave` | `opt.rs:15564` |
| `TEST_HOST_WAVE32` (thread-local, not env) | `None` | Forces wave32 host behaviour for one test | `opt.rs:18069` |
| Optimizer env switches (`LARP_ABI_WIDE_LOADS`, `LARP_NEXTGEN_CODEGEN`, `LARP_GFX_REG_OPT`, `LARP_WAVE_UNIFORM_OPT`, `LARP_REMATERIALIZE`, `LARP_SCHED_LOADS`, `LARP_LOCAL_INPUTS`, `LARP_FORWARD_RAW_LANES`, `LARP_MATERIAL_READS`, `LARP_EXEC_CLEANUP`, ...) | as the pipeline sets them | Not set by the tests. They are read once per process (`OnceLock`, e.g. `opt.rs:2281`-`2320`), so tests run with whatever the developer's shell has and can never test the "off" side. See [[larp-shader - bitcode opt (overview and pass pipeline)]] | n/a |

External needs: `validate_audit_shaders` needs `dxil.dll` and a corpus of `.cdxil` files (not in the repo; the default path is a developer's own drive). The benchmark needs the `blake3` crate (dev dependency **(unsure)**).

## Log messages
None go to launcher.log. Ignored tests print to stdout: `OK "<file>" (<n> bytes DXIL)`, `Validated <n> real title shaders with dxil.dll!`, `50-module blake3=<hex>`, `large-shader blake3=<hex>`, `2000 complex modules (build+opt+usage+write): <ms>`, `200 large shaders (Shader::op+opt+write+md5): <ms>`.

## Performance
Tests do not affect the game. The random tests are the slow part: 400 seeds x 11 pass sets x 6 input runs (`opt.rs:17249`-`17297`), about 26,000 interpreter runs, plus 50 x 2 determinism builds. The benchmark is the only place that measures optimizer CPU cost. On a 6-core CPU, optimizer time is part of shader-compile time and so of first-time stutter. It has no budget that can fail.

## Risks, bugs and oddities
- **Default env switches are cached per process, so the "off" paths are never tested** (`opt.rs:2281`-`2320` and similar). If a developer's shell sets for example `LARP_GFX_REG_OPT=0`, `gfx_reg_sinks_pixel_stage_input_into_branch` may fail or test nothing **(unsure whether `set_gfx_reg` overrides the env switch; see `opt.rs:1002`)**. Confidence medium.
- **The differential interpreter is single-lane** (`opt.rs:16898`: `waveReadLaneFirst` modelled as `a[0]^a[1]`). Uniformity, waterfall, interval-scan and helper-lane rewrites, which are the riskiest for GPU correctness, are only checked by shape on hand-built cases. Confidence high.
- **The random generator never creates raw buffer loads, heap handles, cbuffer rows or barriers**, so `LOADS`, `WIDE`, `FIXED` and `DOM_LOADS` get almost no random coverage (`opt.rs:17003`-`17081`). Confidence high.
- **`INT_RANGE`, `IDIOMS` and `GUARDS` are not in the per-pass list** of the differential test (`opt.rs:17274`-`17286`), only inside `ALL`. Confidence high.
- `validate_audit_shaders` defaults to `F:\Temp\shader-audit` (`opt.rs:15562`), a path on one developer's machine; it checks only validity, not equivalence. Confidence high.
- Benchmark text oddities: the comment `200 shaders Г— 400` has a broken character (`opt.rs:18825`, meant `x`) and the print says `md5` although blake3 is used (`opt.rs:18866`). Cosmetic. Confidence high.
- `a_branch_taken_says_what_its_condition_is` builds `both` and then discards it (`let _ = both;`, `opt.rs:16083`), and `uniform_wave_read_lane_first_folds` has an odd tuple destructure for one function (`opt.rs:17555`-`17561`). Harmless leftovers. Confidence high.
- Several `ALL` tests assert only that something disappeared (for example `wave32_cooperative_interval_scan_rewrites_176b_lookup` only checks that a `waveActiveBallot` declaration exists, `opt.rs:17672`), not that the result computes the same thing. Confidence high.
- `wave32_cooperative_interval_scan_rewrites_176b_lookup` does not set `TEST_HOST_WAVE32`, so its result may depend on the default host wave setting **(unsure)**.

## Passes with weak or no coverage
Nothing in lines 13561-19308 asserts on these passes. Some run inside `ALL` on toy modules and so get only the "same stores" check from the random test, and only if their env switch is on:
- **Register-pressure passes**: `sink_and_rematerialize` (`opt.rs:1398`), `relieve_pressure`/`remat_last_use`/`split_integer_lifetime`/`schedule_read_window` (`opt.rs:8913`-`9038`; `LARP_REMATERIALIZE`, `LARP_SCHED_LOADS`, `LARP_SHADOW_CS_RELIEF`), `delay_input_casts` (`LARP_INPUT_CASTS`), `local_inputs` (`LARP_LOCAL_INPUTS`), `local_heap_values`. These decide how many registers each GPU thread uses, which decides how many threads fit on an SM (occupancy). This matters a lot on Turing, yet no test checks that peak live registers go down or that results stay correct with raw loads.
- `simplify_legacy_muls`, `simplify_nextgen_idioms` (`LARP_NEXTGEN_CODEGEN`), `relax_class_products`, `fuse_same_cond_diamonds`, `fold_simple_diamonds`: no direct tests **(unsure: some may be hit indirectly by `ALL` tests)**.
- `reuse_material_reads` (`LARP_MATERIAL_READS`), `forward_raw_lanes` (`LARP_FORWARD_RAW_LANES`), `bindless_wide` (`LARP_BINDLESS_WIDE`), `same_half` (`LARP_HALF_INDEX`), `fold_exec_masks` (`LARP_EXEC_EDGES`; maybe hit by `select_facts_and_or_pairs_collapse_exec_chains` **(unsure)**).
- `view_id_deps` (`LARP_EXACT_VIEW_ID`), `usage()` details (only tested for determinism), `place_descriptors` modes other than the default, `AdaObservation` (`LARP_ADA_FEEDBACK`), `OptProfile` values other than `WideLoads`, `Balanced`, `Auto`.
- `guarded.rs` lighting gates and `amd_branches.rs` have their own test modules (8 `#[test]`/`cfg(test)` markers each); see [[larp-shader - bitcode opt (barriers, guarded selects and branch facts)]].

## How it could be improved
1. **Make the random interpreter multi-lane (32 and 64 lanes)** and add raw loads, heap handles, ballots and helper lanes to the generator. Wave-uniformity, waterfall and interval-scan rewrites can cause visible corruption, and are the passes that most help an RTX 20 card (they turn 32 per-thread lookups into one). **[stability] [visual]** Impact high, effort medium.
2. **Add register-pressure tests**: assert that `peak_live_scalars()` (`opt.rs:1753`) drops on fixtures from real shaders, and run the differential test with `LARP_REMATERIALIZE`/`LARP_SCHED_LOADS` on and off by injecting the switch instead of reading a `OnceLock`. Fewer registers means more warps in flight on a GPU-limited 2070. **[low-end] [stability]** Impact high, effort medium.
3. **Turn the hand-run audit into a measured corpus test**: for a checked-in or downloadable set of real shaders, record DXIL instruction counts, load counts and estimated registers per pass, and fail on regressions. Today a pass can quietly stop firing on real shaders and only the >4,000 removed instructions check on toy programs would notice. **[low-end] [maintainability]** Impact high, effort medium.
4. **Make env switches injectable** (pass a config struct instead of process-wide `OnceLock`s) so tests can cover both sides of every `LARP_*` switch and do not depend on the developer's shell. **[maintainability] [stability]** Impact medium, effort medium.
5. **Give the benchmark a budget** (for example ms per 1,000 modules in release mode, checked in CI) so optimizer CPU time, which adds to compile stutter on a 6-core CPU, cannot grow unnoticed. **[stutter]** Impact medium, effort small.
6. Add `INT_RANGE`, `IDIOMS` and `GUARDS` alone, and the `WideLoads`/`Balanced`/other profiles, to the per-pass list at `opt.rs:17274`. **[stability]** Impact medium, effort small.
7. Run the wave32 tests with `TEST_HOST_WAVE32 = Some(true)` and again with `Some(false)`, since the owner's NVIDIA card is wave32-only and the console shaders assume 64-wide waves. **[low-end] [stability]** Impact medium, effort small.
8. Fix the cosmetic issues (`opt.rs:18825` broken character, `md5` label at `opt.rs:18866`) and change the `LARP_AUDIT_DIR` default to a repo-relative path. **[maintainability]** Impact low, effort small.

## Related
- [[larp-shader - bitcode opt (overview and pass pipeline)]]
- [[larp-shader - bitcode opt (sinking, rematerialization and register pressure)]]
- [[larp-shader - bitcode opt (barriers, guarded selects and branch facts)]]
- [[larp-shader - bitcode opt (integer ranges and idiom folding)]]
- [[larp-shader - bitcode opt (simplify peephole rules)]]
- [[larp-shader - bitcode opt (memory reads, descriptors and raw-load coalescing)]]
- [[larp-shader - bitcode opt (merge, CSE and control-flow cleanup)]]
- [[larp-shader - bitcode opt (pressure relief, wide loads and stage inputs)]]
- [[larp-shader - bitcode opt (late rewrites, loop hoisting and wave uniformity)]]
- [[larp-shader - lower 01 (overview, entry and retry loop)]]
