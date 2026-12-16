---
crate: larp-shader
files:
  - crates/larp-shader/src/emit/lower.rs lines 18467-19945 (of 19945)
  - crates/larp-shader/src/emit/lower/join_tests.rs (166 lines)
  - crates/larp-shader/src/emit/lower/translation_tests.rs (367 lines)
lines: 2012
tags: [audit, audit/larp-shader, topic/shader-translation, topic/tests]
aliases: [interp_mode, is_type_neutral_passthrough, is_int_only_consumer, integer texture detection, RCP_QUANTIZERS, RCP_CARRIERS, RCP_EXP_MAX, rcp tests, color output tests, int_image_load_tests, dxil_records, dxil_names, user_zero_tests, worker_unwind, s_buffer_load_tests, Blackwell 2 GiB clamp, join_tests, translation_tests, descriptor join tests, water ray tests, heap_load_kind tests, round_rpi tests, cube gradient tests]
---
# Shader lowering, part 13: small helpers, constant tables and all the tests

**In one paragraph:** The end of `lower.rs` holds a few free-standing helpers (interpolation mode numbers and the rules that decide whether a texture's values are used as integers), the tables that decide where the exact reciprocal fix is applied, and most of the lowering's unit tests. Two more test files sit in `lower/`. The tests build tiny console programs from hand-assembled machine words, run them through the whole translation, and then inspect the produced DXIL bitcode to check that the right operations were emitted. None of this runs in the game; it protects against regressions.

## At a glance
| | |
|---|---|
| Job | Helper predicates and constant tables; unit tests of lowering |
| Runs on | Helpers: compile workers. Tests: `cargo test` only |
| Hot path? | No |
| Depends on | everything in `lower.rs`; [[larp-shader - ir]], [[larp-shader - structure]], [[larp-shader - resource]], [[larp-shader - io]], [[larp-shader - emit container and validator]] (optional DXIL validation) |
| Used by | parts 6, 10, 11 (helpers) |

## How it works

### Helpers (`lower.rs:18467-18714`)
- `interp_mode` (`lower.rs:18467-18477`): console barycentric kinds to DXIL interpolation modes (perspective centre 2, centroid 3, sample 6, linear centre 4, centroid 5, sample 7; pull model none).
- `operand_has_reg` (`lower.rs:18479-18489`).
- `is_type_neutral_passthrough` (`lower.rs:18494-18550`): instructions that move bits without saying "float" or "int" (moves, selects, bitwise ops, `v_readfirstlane`, lane shuffles on src0, `ds_swizzle`/`ds_bpermute` data, scalar moves and logic).
- `is_int_only_consumer` (`lower.rs:18554-18671`): instructions that clearly use a value as an integer: integer-suffixed ops (`INT_SUFFIXES`), shifts, bit ops, integer scalar ops, and addresses/coordinates of memory instructions. Together these drive `image_load_read_as_int` (part 11) and `rcp_quantized` (part 6).
- `RCP_EXP_MAX = 251`, `RCP_QUANTIZERS` (ceil, floor, trunc, rndne, fract, float-to-int converts), `RCP_QUANT_DEPTH = 1`, `RCP_CARRIERS` (multiplies, mads, fmas, adds, min/max) (`lower.rs:18673-18714`).

### Tests inside `lower.rs`
- `rcp_rounded_bits` and `rcp_tests` (`lower.rs:18716-18778`): a CPU reference of `rcp_rounded`; checks 20,000 random values plus edge cases that any host quotient within 2.5 ULP is moved to the correctly rounded reciprocal, and that zeros, denormals, infinities and NaN are left alone.
- `color_output_tests` (`lower.rs:18780-18853`): all 256 render-target masks for compact and direct export numbering; ambiguous exports keep direct rows; dual-source blending; repeated exports.
- `mod translation_tests` and `mod join_tests` declarations (`lower.rs:18855-18859`).
- `int_image_load_tests` (`lower.rs:18861-19258`): instruction encoders (`s_mov_b32`, `s_load_dwordx4/x8`, `vop1/2/3`, `s_cmp_eq_u32`, `s_cbranch_scc0`, `image_load_2d`, `image_load_mip_2d`, `buffer_store_dword`), a fixture compute program (`image_program`), `emit_program` (structure, resources, I/O, lower), a minimal LLVM bitcode reader (`dxil_records`) and symbol-name extractor (`dxil_names`). Ten tests check `textureLoad.i32` for integer uses (unsigned/signed convert, mip, sparse dmask, bitwise mask, `v_permlanex16` wave OR as in the deferred PBR light grid, phi through a branch) and `textureLoad.f32` for float uses (float add, abs bit hack, copysign via `v_bfi`/`v_and_or`, mixed shift and float).
- `user_zero_tests` (`lower.rs:19260-19272`): only NVIDIA graphics stages add the host zero.
- `worker_unwind` (`lower.rs:19274-19337`): after a panic inside nested `with_*` modes, every thread-local mode is restored, and `host_uses_wave32` returns to normal after `with_lane_pairs` unwinds (compile workers catch panics and continue).
- `s_buffer_load_tests` (`lower.rs:19339-19945`): builds compute programs with `s_buffer_load_dword[x2..x16]` at dynamic, shifted, masked and constant offsets, emits through the full `emit`, optionally runs the DXIL validator, then parses the bitcode (`inspect_raw_f32_loads`) to check the `rawBufferLoad` masks (1, 3 or 15), constant offsets, the "Blackwell 2 GiB" `UMin(..., 0x7fffffc0)` clamp and the view-shift `UMax` wrap guard. Notably, an unconstrained dynamic offset must stay four single-dword loads so per-lane 32-bit wraparound matches the console (`lower.rs:19915-19932`).

### `lower/join_tests.rs` (166 lines)
Descriptor joins after a per-lane skip (VODKA #455, larp-amd #419). `check_phi` (`join_tests.rs:15-99`) builds a program where lane 0 loads a different image descriptor inside an EXEC-masked region, then all lanes read the image. It checks, for wave32/wave64 programs on 32/64-lane hosts with group sizes 32/64, whether the first lowering asks for a retry (`LANE_MASK` with one needed block), how many heap handles are non-uniform before and after `emit`'s retry (`WIDENED`), and that `with_split_joins` never re-queues. Test `only_a_native_single_wave_retries_the_descriptor_phi` (`join_tests.rs:101-107`). `check_select` (`join_tests.rs:111-160`) checks `split_join` on `Source::Select` with a waterfall operand: alike selects stay uniform; split ones are per-lane under lane pairs, local waves and split joins, and otherwise request a retry. Test `select_only_requests_a_retry_for_a_split_operand` (`join_tests.rs:162-166`).

### `lower/translation_tests.rs` (367 lines)
`scalar_bits` (`translation_tests.rs:14-55`) is a tiny interpreter for straight-line DXIL so float edge cases can be checked without a GPU. Tests:
- `water_fallback_uses_the_guided_taps_ray_flag` (`:57-73`): the water reject bit.
- `heap_load_kind_guards_raw_and_constant_reads_on_radeon` (`:75-102`): AMD vs non-AMD slot classification.
- `explicit_format_buffer_loads_use_the_raw_heap_guard` (`:104-133`).
- `ray_start_clamps_before_validation_and_preserves_nan_bits` (`:135-156`): `rayquery::clamp_tmin`.
- `round_rpi_handles_both_sides_of_ties_and_large_odd_integers` (`:158-181`).
- `move_and_select_modifiers_match_integer_masks` (`:183-213`): `-abs(x)` on moves and selects equals AND then XOR.
- `modifiers_follow_sdwa_and_dpp_and_keep_output_clamp` (`:215-233`).
- `cube_gradient_sampling_clamps_the_level_only_for_image_sample_d_cl` (`:235-317`): hodenbaer #1498; the `SampleLevel` LOD is `log2` of the longer gradient, clamped only for `_cl`, with and without `a16`; validated if a validator is present.
- `array_lod_reads_only_spatial_vgprs` (`:319-367`): `image_get_lod` on arrays reads no phantom slice register; emits `calculateLOD`.

## File by file
- **`crates/larp-shader/src/emit/lower.rs` lines 18467-19945**: helper predicates and RCP tables (lines 18467-18714), then test modules (18716-19945) as described above.
- **`crates/larp-shader/src/emit/lower/join_tests.rs`**: two tests of descriptor-join uniformity and retry behaviour.
- **`crates/larp-shader/src/emit/lower/translation_tests.rs`**: a DXIL mini-evaluator and nine tests of small translations and image LOD handling.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `interp_mode` | `lower.rs:18467` | Barycentric kind to DXIL mode |
| `is_type_neutral_passthrough` | `lower.rs:18494` | Bit-moving instructions |
| `is_int_only_consumer` | `lower.rs:18554` | Integer uses |
| `RCP_QUANTIZERS` / `RCP_CARRIERS` | `lower.rs:18678` / `lower.rs:18694` | Where exact rcp applies |
| `dxil_records` / `dxil_names` | `lower.rs:19037` / `lower.rs:19112` | Test bitcode readers |
| `inspect_raw_f32_loads` | `lower.rs:19410` | Test analysis of raw loads |
| `check_phi` / `check_select` | `join_tests.rs:15` / `join_tests.rs:111` | Join retry tests |
| `scalar_bits` | `translation_tests.rs:14` | Mini DXIL evaluator |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `RCP_EXP_MAX` | 251 | Largest exponent `rcp_rounded` corrects | `lower.rs:18674` |
| `RCP_QUANT_DEPTH` | 1 | Carriers allowed between rcp and rounding | `lower.rs:18691` |
| Test overrides `TEST_HOST_WAVE32`, `TEST_USER_ZERO`, `TEST_HOST_FLOAT_BITS` | none | Tests only | various |
| DXIL validator path | `Validator::default_path()` | Tests validate if found | `lower.rs:19794`, `translation_tests.rs:247` |

## Log messages
None (tests use assertions).

## Performance
Not applicable at runtime. The tests document some performance-relevant behaviour: `s_buffer_load_dwordx4` becomes one 16-byte load when the offset is known not to wrap, but four separate loads for an unconstrained dynamic offset (`lower.rs:19915-19944`), and every raw load carries a `UMin` clamp to just under 2 GiB (the comment calls it the "Blackwell 2 GiB clamp", a workaround for newer NVIDIA cards, added outside this file).

## Risks, bugs and oddities
- `is_int_only_consumer` treats any memory address use as integer; a float used both as an address and as data would be judged by its other uses (fine).
- Several tests depend on `promote_bindings_enabled()` and `abi::promote_table_uavs()` (`join_tests.rs:57-65`), so results change with environment variables set during testing (low).
- Tests that call the validator silently skip validation if `dxil.dll` is not found (`lower.rs:19794-19799`) (low).
- Test helpers duplicate bitcode readers (`dxil_records` and `inspect_raw_f32_loads` each define `Bits`) (maintainability, low).

## How it could be improved
1. **Share one bitcode reader** between the test modules. **[maintainability]** impact low, effort small.
2. **Add tests that count emitted instructions for hot ops** (`v_mad_f32`, `v_pk_fma_f16`, `v_med3_f32`) so performance regressions in the translation are caught. **[low-end] [maintainability]** impact medium, effort small.
3. **Add a test for the per-stage loop limits** (128/256/4,096) so changes are deliberate. **[visual] [maintainability]** impact low, effort small.

## Related
- [[larp-shader - lower 01 (overview, entry and retry loop)]] (index of all parts)
- [[larp-shader - lower 06 (operands and float helpers)]], [[larp-shader - lower 09 (descriptors, constant buffers and binding promotion)]], [[larp-shader - lower 11 (interpolation, images and buffers)]]
- [[larp-shader - emit container and validator]], [[larp-shader - ray queries and triangle intersection (rayquery.rs, intersect.rs)]]
