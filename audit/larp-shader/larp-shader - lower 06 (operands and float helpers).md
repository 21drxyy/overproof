---
crate: larp-shader
files:
  - crates/larp-shader/src/emit/lower.rs lines 6038-7008 (of 19945)
lines: 971
tags: [audit, audit/larp-shader, topic/shader-translation, topic/float-exactness, topic/gpu-cost]
aliases: [operands, SDWA, abs neg modifiers, f16 conversion, f32 to f16, f16_bits, f16_short, f16_emulated, LARP_F16_NATIVE, FAST_FP, med3, clamp, max_min, minus zero, bfe, bitfield extract, is_nan, rcp_rounded, reciprocal rounding, fract, sin cos turns, mul_hi, legacy_mul, FAST_MUL_LEGACY, lane booleans, wave_base, console_thread, console_lane]
---
# Shader lowering, part 6: operands, exact float helpers and lane booleans

**In one paragraph:** The console GPU and a PC GPU agree on most maths, but not on the edges: how a tiny negative number rounds in `fract`, whether `max(-0, +0)` gives -0 or +0, how a 32-bit float is rounded to 16 bits, what `sin` of exactly half a turn is, and what the "median of three" does with NaN. A game can depend on those edges (for example, a lighting value that becomes exactly zero, or a rounding that decides which tile a pixel lands in). This part holds the helpers that reproduce the console's exact answer, usually by adding several integer operations around the PC instruction. Most have a fast switch that skips the exactness. It also reads instruction operands (with their bit-select and sign modifiers) and turns the structuriser's per-lane conditions into DXIL booleans.

## At a glance
| | |
|---|---|
| Job | Read operands; exact float conversions and maths; build lane booleans; console thread numbering |
| Runs on | Compile worker threads (code generation). The generated code runs per shader invocation on the GPU |
| Hot path? | The generated maths runs in every pixel/vertex/compute thread: yes on the GPU |
| Depends on | [[larp-shader - emit bitcode (DXIL module writer)]], [[larp-shader - 16-bit float handling (f16native.rs, halves.rs, interphigh.rs)]], [[larp-shader - structure]] (`Reordered`, `Bool`, `Atom`), `super::shader_opt()` in [[larp-shader - emit (translation entry and form selection)]] |
| Used by | `valu_op`, `valu16_op`, `sop`, `interp`, `image` and others |

## How it works

### Operands (`lower.rs:6038-6219`)
- `operand` (`lower.rs:6038-6055`): scalar register, vector register, inline constant (`resource::inline`), literal. Special operands (vccz, execz, scc, lds_direct) and attribute operands are refused.
- `f16_operand` (`lower.rs:6061-6066`): inline float constants 240-248 as f16 bits in the low half.
- `as_float` / `as_int`: bitcasts (free on the GPU).
- `modified_src_bits` (`lower.rs:6078-6094`): applies `abs` (AND 0x7FFFFFFF) and `neg` (XOR sign) on the bits, preserving NaN payloads and denormals.
- `sdwa_src` / `select_bits` (`lower.rs:6098-6121`): SDWA ("sub-dword addressing") lets an instruction read one byte or 16-bit word of a register, zero- or sign-extended. Lowered as shift left then shift right (2 ops).
- `fsrc` (`lower.rs:6124-6137`): float source with modifiers: `abs` via DXIL `FAbs` (unary 6) and `neg` as `-0.0 - x`.
- `unmodified_fsrc` (`lower.rs:6139-6178`): reuses cached float forms (`floats`) and the DPP-fetched `src0`.
- `same_fsrc` (`lower.rs:6183-6195`): detects `x * x` for the legacy multiply.
- `src` refuses integer operand modifiers (`lower.rs:6197-6206`).

### Exact float helpers
| Helper | Console behaviour reproduced | Ops emitted (exact) | Fast form |
|---|---|---|---|
| `max_min` (`lower.rs:6251-6268`) | -0 orders below +0 | `FMax/FMin` + 6 integer ops + select | just `FMax/FMin` with `FAST_FP` or `LARP_HOST_FLOAT` bit 0 |
| `fmad` (`lower.rs:6270-6279`) | `v_mad` | DXIL `FMad` (tertiary 46) | - |
| `f16_narrow`/`f16_bits` (`lower.rs:6292-6323`) | f32 to f16 with the shader's rounding mode (nearest even or toward zero) | `f16_short`: 19-24 ops; `f16_emulated`: about 43 ops | `legacyF32ToF16` (1 op) with `FAST_FP` |
| `bfe` (`lower.rs:6473-6540`) | bitfield extract, widths >= 32 take every bit, signed fields past bit 31 extend from bit 31 | `Ubfe`/`Ibfe` (ops 52/51) or a mask; generic form about 15 ops | `LARP_PLAIN_INTS` forces the generic form |
| `is_nan_f32` (`lower.rs:6544-6551`) | NaN test | 2 integer ops (avoids NVIDIA fast-math folding `fcmp uno`) | - |
| `med3` (`lower.rs:6556-6611`) | median of three; with a NaN, the minimum | 5 min/max + 3 NaN tests + 2 ORs + select (about 13 ops) | `FAST_FP`: `saturate` for [0,1] clamps or 2 ops; `LARP_HOST_FLOAT` bit 2: 2 ops when two bounds are constants |
| `rcp_rounded` (`lower.rs:6670-6713`) | reciprocal rounded to nearest (console is exact; PC `rcp` is within a few ULP) | about 35 integer and float ops | only applied where `rcp_quantized` says the result feeds a floor/ceil/round after at most 1 multiply/add (`lower.rs:6618-6666`) |
| `fract` (`lower.rs:6721-6728`) | never returns 1.0 | `Frc` + compare + select | - |
| `trig_turns` (`lower.rs:6739-6759`) | `v_sin/v_cos` take turns, not radians; whole turns removed first; sin of half turn and cos of quarter turn exactly 0 | round, sub, zero check, mul, sin/cos, abs, compare, select (about 9 ops) | `FAST_FP`: 4 ops |
| `mul_hi` (`lower.rs:6762-6788`) | high 32 bits of 32x32 product | DXIL `IMul`/`UMul` with two outputs | `LARP_PLAIN_INTS`: 64-bit multiply (sets `INT64`) |
| `legacy_mul` (`lower.rs:6798-6831`) | D3D9 rule 0 * anything = 0 | see below | see below |

**f16 conversion in detail.** `f16_bits` (`lower.rs:6301-6323`):
- `FAST_FP` (from `super::shader_opt()`) uses DXIL `legacyF32ToF16` (op 130). The comment says D3D lets this round toward zero and NVIDIA's, AMD's and WARP's do (`lower.rs:6393-6395`), so results can differ in the last bit from the console.
- Otherwise `LARP_F16_NATIVE` (default "live") picks `f16_short` (`lower.rs:6331-6390`): rebases the exponent, rounds the mantissa with integer adds, handles overflow, denormals (by scaling the exponent field by 24 and using `Round_ne`/`Round_z` plus `fptoui`), and NaN payloads. `exact` (the value is known to already be a half) skips rounding.
- `LARP_F16_NATIVE=0` uses `f16_emulated` (`lower.rs:6397-6467`), 43 pure-integer ops.
- Each use is counted per producing operation in `f16_sites` for reporting.

**Legacy multiply in detail** (`lower.rs:6798-6831`): `x * x` is the plain product. With the shader option `FAST_MUL_LEGACY` and both factors proven finite by `may_be_non_finite` (depth 3), and no `v_cmp_class` in the shader, it is a plain multiply. If only one factor may be non-finite, it checks just the finite one against zero. Otherwise `legacy_product` (part 1). With `CLASS_CONE_MUL`, the product is marked so a later clean-up pass can use the plain multiply where no class check reads it.

### Lane booleans (`lower.rs:6833-6942`)
The structuriser represents "is this lane active here" as a decision diagram over atoms (a tree of if-then-else on simple facts). `boolean` imports it into a reordered table (so nested guards share their parent's code), and `lowered` (`lower.rs:6848-6885`) emits it node by node as AND, OR, XOR or select, cached per DXIL block. `atom` (`lower.rs:6887-6942`):
- `Lane(v)`: a per-lane compare result recorded when the compare was lowered (`lane_bits`).
- `Uniform(v)`: a scalar condition, compared with 0.
- `Phi(id)`: an `i1` phi at a mask join, filled later.
- `Quad(_)`: "some lane of the quad is set" is taken as true (shortcut: those lanes only feed derivatives, `lower.rs:6917-6920`).
- `QuadLive(v)`: pixel kill liveness (part 7).
- `Opaque`/`Constant` masks: only with console lanes, each lane tests its own bit (`lane_bit`), else refused ("an opaque lane mask", "a constant lane mask").

### Console thread numbering for split waves (`lower.rs:6944-7006`)
- `wave_base` (`lower.rs:6949-6971`): NVIDIA does not guarantee a warp gets consecutive thread indices (for 8x8 groups it does not), so each warp takes the next 32 console threads from an LDS counter: every thread zeroes it, a group barrier, the first lane of each warp adds 32 atomically, and the warp reads the old value. Done once in the entry block.
- `console_thread` (`lower.rs:6975-6987`): `wave_base + lane`, or without split, the wave's first flat thread index rounded down plus the lane.
- `console_lane` (`lower.rs:6991-7006`): `console_thread & 63`.

## File by file
- **`crates/larp-shader/src/emit/lower.rs` lines 6038-7008**: operand readers, the exact float/int helper set, the f16 narrowing paths, the reciprocal rounding, trig in turns, high multiply, legacy multiply, lane boolean lowering, and console thread numbering. No tests in this range (rcp tests are at `lower.rs:18735-18779`, part 13).

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `operand` | `lower.rs:6038` | Read any operand as `i32` |
| `fsrc` | `lower.rs:6124` | Float operand with abs/neg |
| `max_min` | `lower.rs:6251` | Console-exact float max/min |
| `f16_bits` | `lower.rs:6301` | f32 to f16 conversion choice |
| `f16_short` / `f16_emulated` | `lower.rs:6331` / `lower.rs:6397` | Exact f16 rounding |
| `bfe` | `lower.rs:6473` | Bitfield extract |
| `med3` | `lower.rs:6556` | Median of three (clamp) |
| `rcp_quantized` / `rcp_rounded` | `lower.rs:6618` / `lower.rs:6670` | Exact reciprocal where it matters |
| `trig_turns` | `lower.rs:6739` | Console sin/cos |
| `legacy_mul` | `lower.rs:6798` | D3D9 multiply rule |
| `boolean` / `lowered` / `atom` | `lower.rs:6838` / `6848` / `6887` | Lane conditions to DXIL |
| `wave_base` | `lower.rs:6949` | Assign console threads to NVIDIA warps |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `FAST_FP` shader option | off (from `super::shader_opt()`, env var name defined in `emit/mod.rs`, **(unsure)**) | Use native forms: 1-op f16 conversion, plain max/min, fast med3, 4-op sin/cos | `lower.rs:6244-6246` |
| `FAST_MUL_LEGACY` shader option | off **(unsure)** | Plain multiply when both factors are proven finite | `lower.rs:6803` |
| `CLASS_CONE_MUL` shader option | off **(unsure)** | Mark legacy products for later clean-up | `lower.rs:6827` |
| `LARP_F16_NATIVE` | live | `0`: 43-op emulation; live: 19-24-op exact sequence | `lower.rs:6309` (via `f16native::f16_native`) |
| `LARP_HOST_FLOAT` | 0 | bit 0 max/min, bit 2 med3 (NVIDIA only) | `lower.rs:6253`, `lower.rs:6582` |
| `LARP_PLAIN_INTS` | AMD only | Generic `bfe`, 64-bit `mul_hi` | `lower.rs:6475`, `lower.rs:6764` |
| `RCP_QUANT_DEPTH` | 1 | Multiplies/adds allowed between `rcp` and the rounding | `lower.rs:6653` (const at `lower.rs:18691`) |

## Log messages
None. Refusals: "a special operand (vccz, execz, scc, lds_direct)", "an attribute operand", "a missing operand", "an unread operand", "integer operand modifiers", "a lane mask from a carry", "a lane-mask join without a phi", "an unreachable join", "an opaque lane mask", "a constant lane mask".

## Performance
This is where most of the per-instruction GPU overhead of exactness is decided. On an RTX 2070 (Turing: 64 FP32 + 64 INT32 lanes per SM partition-set, integer ops run concurrently with float ops but still cost issue slots):
- **f16 narrowing is the heaviest common item**: every console instruction that produces a 16-bit float (`v_add_f16`, `v_mul_f16`, `v_fma_f16`, `v_cvt_f16_f32`, packed math, interpolation to f16) gets about 20 extra integer ops by default, versus 1 hardware conversion. The title uses a lot of half precision in pixel shaders. This likely costs a noticeable share of ALU time in shading passes (medium confidence; depends on how much f16 the hot shaders use, which `f16_sites` records).
- **`med3` (clamp) exact form is about 13 ops** versus 2; clamps are very common in lighting and post-processing.
- **`max_min` adds 6 integer ops** to every float min/max by default.
- **`trig_turns` doubles the cost of sin/cos**; `rcp_rounded` is about 35 ops but only where needed.
- `legacy_mul` adds 4 ops unless proven unnecessary.
- `is_nan_f32` uses integer compares on purpose; NVIDIA's compiler otherwise removes NaN checks under fast-math.
- `wave_base` adds one group barrier and one LDS atomic per warp at the start of every split wave64 compute shader.
- Booleans are cached per block, so guard conditions are not recomputed.

## Risks, bugs and oddities
- `f16_short`/`f16_emulated` round toward +/-infinity modes as nearest-even (shortcut, `lower.rs:6287-6289`); the title does not use them per the comment.
- `trig_turns` shortcut: below 2^-12 turns the console scales slightly differently (last-place difference, `lower.rs:6737-6738`).
- `Atom::Quad` is always true (`lower.rs:6917-6920`); wrong if a quad-only section has side effects (low).
- `fract` relies on comparing with a threshold distinct from the result constant to avoid NVIDIA folding into `FMNMX` that swallows NaN (`lower.rs:6715-6720`): fragile against future driver changes (low).
- Mojibake in comments (`Ã—`, `Ï€`, `Â±`) at `lower.rs:6737`, `lower.rs:6761`, `lower.rs:6790-6797`: cosmetic.

## How it could be improved
1. **Per-shader "fast float" profile for the hottest shaders**: measure which shaders spend most GPU time (with a capture) and allow `FAST_FP` just for them where it causes no visible difference (the by-hash rule system already exists). **[low-end]** impact high in ALU-bound passes, effort medium.
2. **Use SM 6.2 native 16-bit types** (`fptrunc` to `half`) for f16 results where the rounding mode is nearest-even and the value is not used as raw bits: the hardware conversion rounds to nearest even on Turing **(unsure: needs a test against `f16_short` across all inputs)**. Would remove about 20 ops per f16 result. **[low-end]** impact high, effort medium-large.
3. **Turn on `LARP_HOST_FLOAT=7` by default on NVIDIA** after an image comparison; it removes 6 ops per min/max and 11 per constant clamp. **[low-end]** impact medium, effort small.
4. **Skip the -0/+0 fix in `max_min` when an operand is a non-zero constant** (common: `max(x, 0.001)`), since then two zeros cannot meet. **[low-end]** impact low-medium, effort small.
5. **Skip the NaN branch of `med3` when the operands are proven finite** (reuse `may_be_non_finite` as `legacy_mul` does). **[low-end]** impact low-medium, effort small.

## Related
- [[larp-shader - lower 01 (overview, entry and retry loop)]] (`legacy_product`, `emit_float_class`)
- [[larp-shader - lower 03 (host switches and translation modes)]] (`LARP_HOST_FLOAT`)
- [[larp-shader - lower 10 (vector ALU, 16-bit, 64-bit and compares)]] (callers)
- [[larp-shader - lower 13 (helpers and tests)]] (rcp tables and tests)
- [[larp-shader - 16-bit float handling (f16native.rs, halves.rs, interphigh.rs)]], [[larp-shader - emit (translation entry and form selection)]]
