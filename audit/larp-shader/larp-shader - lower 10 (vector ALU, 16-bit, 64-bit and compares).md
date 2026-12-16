---
crate: larp-shader
files:
  - crates/larp-shader/src/emit/lower.rs lines 13163-15665 (of 19945)
lines: 2503
tags: [audit, audit/larp-shader, topic/shader-translation, topic/vector-alu, topic/float-exactness, topic/gpu-cost]
aliases: [valu, valu_op, vector ALU, DPP, data parallel primitives, v_mad_f32, v_mac_f32, unfused multiply add, FMad, SV_Position invariance, Z-fighting, v_fma_f32, v_rcp_f32, v_div_scale, v_div_fixup, v_cube, cube map, v_movrels, v_permlane16, v_readlane, v_readfirstlane, v_writelane, LARP_LOCAL_LANE_READS, v_cndmask, v_mbcnt, f64 to f32, valu16, f16 math, half precision, packed math, v_pk_, v_cvt_norm, v_perm_b32, integer ops, v_cmp, compare, v_cmp_class, fcmp one AMD]
---
# Shader lowering, part 10: vector ALU, 16-bit and 64-bit maths, and compares

**In one paragraph:** Most console shader instructions are vector ALU operations: each lane adds, multiplies, compares, converts or shuffles its own values. This part translates all of them into DXIL arithmetic. For 32-bit floats and integers this is mostly one-to-one. Three areas cost much more on the PC: (1) console multiply-adds `v_mad_f32`/`v_mac_f32` are deliberately split into a separate multiply and add, because fusing them changed vertex positions by one last bit and caused depth-test flicker on characters; (2) 16-bit float maths (very common in the console's pixel shaders) is done in 32-bit then rounded to 16 bits with a long exact rounding sequence; (3) some rare instructions (indexed register moves, division helpers, computed byte permutes) expand into dozens of operations.

## At a glance
| | |
|---|---|
| Job | Translate `v_*` vector instructions, DPP lane shuffles, 16-bit and packed 16-bit ops, 64-bit helpers, and all `v_cmp*` |
| Runs on | Compile worker threads |
| Hot path? | Generated code runs in every lane of every shader: yes on the GPU |
| Depends on | parts 6 (helpers), 7 (lane reads, exchanges), [[larp-shader - 16-bit float handling (f16native.rs, halves.rs, interphigh.rs)]] (`EXACT_KINDS`), [[larp-shader - emit wave analyses (alike and made)]] |
| Used by | `inst` (part 8) |

## How it works

### `valu` (`lower.rs:13163-13226`)
- Waterfall-loop compares become "true in every lane" (each lane's own descriptor) (`lower.rs:13168-13173`).
- `v_cmp*`/`v_cmpx*` go to `compare` (DPP compares refused), possibly in "free" (scalar-made) mode; failures are remembered in `lane_fail`.
- Otherwise: guard, DPP source fetch (`dpp`), scalar-made mode, then `valu_op`.

### `dpp` (`lower.rs:13230-13365`)
DPP ("data parallel primitives") lets an instruction read src0 from another lane. Translated to `waveReadLaneAt` with a computed source lane (or quad ops in pixel shaders): quad permutes, row shifts left/right with bounds, row rotates, row mirror/half-mirror, row broadcast, row xor, and DPP8 (`Dpp::Lanes`). Row and bank write masks become an extra guard. `bound_ctrl` zeroes out-of-row sources.

### `valu_op` main table (`lower.rs:13367-14331`)
| Console instruction | PC translation | Cost note |
|---|---|---|
| `v_mad_u64_u32` | 64-bit multiply-add with carry | i64, several instructions on Turing |
| `v_lshlrev_b64` etc. | i64 shifts | |
| `v_cubeid/sc/tc/ma_f32` | abs, compares, selects (AMD cube face maths) | about 10-15 ops each |
| `v_movrels/movreld/movrelsd_b32` | M0-indexed register move: a chain of compare+select over every register from the base up to 255 (`lower.rs:13502-13547`) | **very expensive**: up to hundreds of selects |
| `v_swap_b32`, `v_ffbh_*`, `v_mov_b32` | direct | |
| `v_add/sub/mul_f32` | direct | |
| `v_mul_legacy_f32` | `legacy_mul` (part 6) | +0 to 4 ops |
| `v_max/min_f32` | plain `FMax/FMin` when an operand is a normal constant, else `max_min` (+6 ops) | |
| `v_fma_f32` (and `fmaak/fmamk`) | DXIL `FMad` ("lets the driver fuse", shortcut, `lower.rs:13614`) | |
| `v_div_scale_f32`, `v_div_fmas_f32`, `v_div_fixup_f32` | full RDNA 2 semantics in integer and float ops (`lower.rs:13619-13767`) | about 40, 12, 30 ops |
| **`v_fmac_f32`** | `FMad` | |
| **`v_mac_f32`, `v_mad_f32`, `v_madak/madmk`, legacy forms** | separate `fmul` + `fadd`, never fused (`lower.rs:13783-13810`) | **2 instructions instead of 1 FFMA** |
| `v_max3/min3/med3_f32` | 2x `max_min` or `med3` | up to about 13 ops for med3 |
| `v_rcp_f32` | `1.0 / x` (float division), plus `rcp_rounded` where the result feeds a whole-number rounding (fixes "4x4 SSR squares", `lower.rs:13828-13829`) | division compiles to several ops |
| `v_rsq/sqrt/log/exp/trunc/floor/ceil/rndne` | DXIL unary | |
| `v_sin/cos_f32` | `trig_turns` | about 9 ops |
| `v_fract_f32` | `fract` | 3 ops |
| `v_cvt_i32/u32_f32`, `flr`, `rpi` | saturating `fptosi/fptoui` (D3D saturates, NaN gives 0, as RDNA 2) | |
| `v_permlane16/x16_b32` | `waveReadLaneAt` within the 32-lane half (no exchange needed) | |
| `v_cvt_f32_f64` | `f64_to_f32_bits`: pure 32-bit integer emulation (about 60 ops) so no double support is needed | |
| `v_cvt_f32_i32/u32/ubyteN` | casts | |
| `v_fma_mix*` | f16 sources widened, `FMad`, narrowed for mixlo/mixhi | f16 narrowing cost |
| `v_cvt_pkrtz_f16_f32` | two `f16_bits` toward zero | about 40 ops |
| `v_cvt_f16_f32` | `f16_narrow` | about 20 ops |
| `v_pack_b32_f16`, `v_cvt_f32_f16` | bit ops / `legacyF16ToF32` | cheap |
| `v_cndmask_b32` | select on the lane's mask bit; constant masks in compute use `lane_bit` | |
| `v_add/sub_co[_ci]_u32` | `add_sub_carry`; carry becomes a lane bit | |
| `v_readlane_b32` | `waveReadLaneAt`; in split waves: local read if same half (`LARP_LOCAL_LANE_READS`, default on) or alike value; else batched reads or store-barrier-load-barrier exchange (`lower.rs:14138-14210`) | split mode: 2 barriers |
| `v_writelane_b32` | select on `console_lane == lane` | |
| `v_readfirstlane_b32` | waterfall reads, own-bits, scalar-made and alike values need nothing; else `first_lane` (ballot + first bit + lane read); in split waves an exchange of "has a lane" and the value (`exchange_halves_2`), or with the `FIRST` option only the lower half's value (`lower.rs:14230-14325`); helper lanes read their own (`helper_reads_own`) | split mode: 1-2 barriers |
| everything else | `integer()` | |

### 64-bit helpers (`lower.rs:14333-14539`)
`src64` (register pair or sign-extended inline constant), `f64_pair` (with inline f64 constants and the GFX10 rule that a 32-bit literal is the high word), `f64_to_f32_bits` (round-to-nearest-even with subnormal, underflow, overflow and NaN ranges), `join64`, `split64`.

### 16-bit operations (`lower.rs:14541-15124`)
- `half_src`, `half_fsrc` (widen with `legacyF16ToF32`, apply abs/neg), `write_half` (write one half, keep or zero the other, SDWA aware).
- `valu16` / `valu16_op` (`lower.rs:14639-14914`): f16 add/sub/mul/min/max, fma/mad/mac (as `FMad` in f32; "the sum rounds twice", shortcut `lower.rs:14775-14776`), max3/min3/med3, rcp (division), sqrt/rsq/log/exp/fract/trunc/floor/ceil/rndne/sin/cos, int-to-f16; every float result goes through `f16_narrow` unless its kind is in `EXACT_KINDS` and no output modifier is used. f16-to-int conversions clamp in f32 then convert. 16-bit integer ops on the low halves.
- `cvt_norm16` (`lower.rs:14922-14986`): f16 to snorm/unorm 16 in exact integer arithmetic (about 35 ops).
- `packed_src`, `packed16` (`lower.rs:14992-15124`): `v_pk_*` packed ops computed as two separate halves, each with widening and `f16_narrow`.

### `integer` (`lower.rs:15126-15500`)
Bitwise ops, adds, `mul_lo`, shifts (masked to 5 bits), three-operand combos (`lshl_add`, `add3`, `and_or`, `or3`, `xor3`, `xad`), 24-bit multiplies (`v_mul_u32_u24`: shift left 8 and back on both operands, then multiply), `v_bfe` (part 6), `v_bfi`, integer min/max, `mul_hi`, `v_alignbit/alignbyte` (funnel shift), `v_bfrev`, `v_bcnt`, `v_mad_u32_u24`/`i24` (`UMad`/`IMad` or plain with `LARP_PLAIN_INTS`), min3/max3/med3 ints, `v_perm_b32` (constant selector: per byte extract; computed selector: about 60 ops), `v_bfm`, `v_cvt_pk_u8_f32`, `v_ffbl`, `v_mbcnt_lo/hi` (count of mask bits below the console lane; in pixel/vertex only for ballots).

### `compare` (`lower.rs:15502-15637`)
- `v_cmp_class_f32/f16`: `emit_float_class` (part 1) on the raw bits.
- Float compares: always-false/true become constants (WARP removes the device on `fcmp false/true`); `lg` is `olt | ogt` because "the AMD D3D12 driver runs `fcmp one` as unordered" (`lower.rs:15553-15560`); others map to ordered/unordered predicates. f16 compares widen first.
- 64-bit and 32/16-bit integer compares.
- `lane`/`lane_bits_for` (`lower.rs:15639-15664`): the result is stored as this lane's bit of the destination mask (or EXEC for `v_cmpx`); the mask value itself is "a lane mask read as data" (missing) unless a ballot is needed.

The `interp` function begins at `lower.rs:15666` (part 11).

## File by file
- **`crates/larp-shader/src/emit/lower.rs` lines 13163-15665**: `valu`, `dpp`, `valu_op`, `src64`, `f64_pair`, `f64_to_f32_bits`, `join64`, `split64`, `half_src`, `half_fsrc`, `write_half`, `valu16`, `valu16_op`, `cvt_norm16`, `packed_src`, `packed16`, `integer`, `compare`, `lane`, `lane_bits_for`. No tests in this range.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `valu` | `lower.rs:13163` | Vector instruction entry |
| `dpp` | `lower.rs:13230` | DPP lane shuffles |
| `valu_op` | `lower.rs:13367` | Main vector op table |
| `f64_to_f32_bits` | `lower.rs:14421` | Double to float without doubles |
| `valu16_op` | `lower.rs:14700` | f16 and i16 ops |
| `cvt_norm16` | `lower.rs:14922` | f16 to norm16 exact |
| `packed16` | `lower.rs:15016` | `v_pk_*` packed ops |
| `integer` | `lower.rs:15126` | 32-bit integer ops |
| `compare` | `lower.rs:15502` | `v_cmp*` |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `LARP_LOCAL_LANE_READS` | on | Split waves: same-half `v_readlane` without exchange | `lower.rs:14163-14165` |
| `LARP_PLAIN_INTS` | AMD only | Plain multiply-add for 24-bit mads | `lower.rs:15294` |
| `FIRST` optimiser option | from `shader_opt()` | Cheaper `v_readfirstlane` exchange when all lanes active | `lower.rs:14301` |
| `IDIOMS` optimiser option | from `shader_opt()` | Native class test on f32 | `lower.rs:15510` |
| `LARP_F16_NATIVE` / `FAST_FP` | see part 6 | f16 narrowing form | via `f16_narrow` |

## Log messages
None. Refusals: "a compare with DPP", "a DPP operand", "a DPP lane pattern", "a 64-bit result", "an M0-relative move", "v_div_fmas_f32 without VCC", "an accumulator", "a mixed-precision result", "a 16-bit result outside a VGPR", "a select on an untracked mask", "a constant lane mask in a half-wave", "a carry-in from an untracked mask", "a lane read in a half-wave", "a lane read where not every lane runs", "a lane write in a half-wave", "64-bit operand modifiers", "a 64-bit float operand", "a byte select on a 16-bit operation", "an SDWA destination of a 16-bit operation", "modifiers on a 16-bit integer operation", "a packed 16-bit operation", "modifiers on a packed integer operation", "v_mbcnt of a mask that is no ballot (console lane layout)", "a 64-bit compare", "an integer compare".

## Performance
What produces slow code on an RTX 2070 (Turing) in this range, roughly by likely impact:
1. **16-bit float maths.** Turing has fast native FP16 (packed half2 at double rate). Here each f16 op becomes widen (1-2 ops per source) + f32 op + exact f16 rounding (about 20 ops), and each packed `v_pk_*` op does that twice. A single console `v_pk_fma_f16` (1 instruction) becomes roughly 50 PC instructions. Console pixel shaders use packed half maths heavily for lighting and post-processing, so this is likely a significant ALU cost (medium-high confidence that it matters in ALU-bound passes; the `f16_sites` counters can confirm).
2. **Unfused `v_mad_f32`/`v_mac_f32`.** These are among the most common console instructions. Splitting into `fmul` + `fadd` doubles their cost on NVIDIA (FFMA is one instruction). The reason (`lower.rs:13783-13787`, `lower.rs:13802-13803`) is that depth prepass and G-buffer passes must compute bit-identical positions or `DepthFunc EQUAL` fails ("Z-fighting spots on skinned characters below the neck").
3. **Split-wave lane reads** (`v_readlane`, `v_readfirstlane`) cost one or two group barriers each in wave64 compute on NVIDIA.
4. **Exact min/max/med3** adds 6 to 11 ops each (part 6).
5. **`v_rcp_f32` as division**: DXIL `fdiv` lets the driver use its reciprocal approximation plus refinement; costlier than the console's single `v_rcp`.
6. **Rare but huge**: `v_movrels*` (select chain over up to 256 registers), computed `v_perm_b32` (about 60 ops), `v_div_*` (about 80 ops for a full division sequence), `v_cvt_f32_f64` (about 60 ops), cube coordinates.

## Risks, bugs and oddities
- `v_fma_f16`/`v_pk_fma_f16` as `FMad` in f32: "the sum rounds twice" (`lower.rs:14775-14776`, `lower.rs:15058`): tiny differences from the console (low).
- `v_fma_f32` as `FMad`: the driver may or may not fuse (`lower.rs:13614`), so results can differ in the last bit between drivers (low).
- `v_permlane16` shortcut: inactive source lanes read as the host gives (`lower.rs:13888-13890`) (low).
- `v_readfirstlane` shortcut in split waves where not all lanes run: takes this warp's own first lane (`lower.rs:14294-14298`); exact only if the value is the same across the wave (medium, used for BVH builder scans).
- `v_movrels` reads registers "up to the program's VGPR count" via `inst.read` until one is missing (`lower.rs:13517-13520`); correct but generates large code.

## How it could be improved
1. **Fuse `v_mad_f32`/`v_mac_f32` where invariance cannot matter**: only shaders that feed `SV_Position` (vertex/mesh) or depth need the unfused form. Pixel and compute shaders could use `FMad`, halving the cost of the most common float op. A dependency check from the instruction to the position output would make it safe even in vertex shaders. **[low-end]** impact high, effort medium.
2. **Native 16-bit maths**: compute f16 ops in DXIL `half` (SM 6.2 native 16-bit) where the result is only used as a float (not as raw bits) and the rounding mode is nearest-even, letting Turing use packed HFMA2. Gate per shader with image checks. **[low-end]** impact high, effort large.
3. **Skip `f16_narrow` when the value is immediately widened again** by another f16 op (chains like add then mul): keep f32 inside a chain and round once at the end, where allowed by exactness requirements (needs per-shader opt-in, since rounding each step is console-exact). **[low-end] [visual]** impact medium-high, effort medium.
4. **Lower `v_movrels` with a local array** (indexable temp) instead of a select chain when the range is large. **[low-end]** impact low (rare), effort small.
5. **Use `rcp` approximation (`1/x` with fast flag) where `rcp_quantized` is false**, matching the console's 1 ULP behaviour more cheaply. **[low-end]** impact low-medium, effort small.

## Related
- [[larp-shader - lower 06 (operands and float helpers)]] (`f16_narrow`, `max_min`, `med3`, `trig_turns`, `legacy_mul`)
- [[larp-shader - lower 07 (cross-lane, guards and LDS)]] (`first_lane`, `read_lane`, `exchange_halves`)
- [[larp-shader - lower 08 (instruction dispatch and scalar ALU)]]
- [[larp-shader - lower 13 (helpers and tests)]] (`INT_SUFFIXES`, `is_int_only_consumer`)
- [[larp-shader - 16-bit float handling (f16native.rs, halves.rs, interphigh.rs)]], [[larp-shader - emit wave analyses (alike and made)]]
