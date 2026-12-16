---
crate: larp-shader
files:
  - crates/larp-shader/src/emit/bitcode/opt.rs lines 3153-4817 (1665 lines)
lines: 1665
tags: [audit, audit/larp-shader, topic/shader-optimizer, topic/wave-ops, topic/address-math, topic/fast-math]
aliases: [INT_RANGE, IDIOMS, integer ranges, value bounds, unsigned_max, u32_upper_bound, low_bits_zero, low_zero_bits, add_cannot_wrap, raw_chunk_cannot_wrap, aligned_const_offset, share_view_shift_bounds, view shift bounds, simplify_integer, nonwrapping_max_sum, address clamp removal, cast chains, bounded, float bounds, finiteness, fold_idiom, bitfield_extract, ubfe, ibfe, countbits, lane_count_pair, mbcnt, countbits_clamp, quad_lane_pattern, quadReadLaneAt, quadOp, waveReadLaneFirst, waveReadLaneAt, is_first_active_lane_wave32, waveAnyTrue, waveAllTrue, ballot, fold_quad_derivatives, quad derivatives, ddx ddy, DerivFineX, retype_float_joins, float joins, bitcast removal, f16 round trip, legacyF16ToF32, legacyF32ToF16, replace_with_umin, int_k, fold_bitcast, instruction_uses]
---
# Shader optimizer: integer ranges and console idiom folding

**In one paragraph:** Two families of rewrites live here. The first works out the largest value an integer can possibly have and whether its low bits are zero; with that it deletes the safety clamps and masks the translator puts on every memory address when they provably cannot change anything, proves that a group of dword reads can be fetched as one vector read, and collapses chains of integer casts. The second family recognises tricks the console shader compiler used (because GCN/RDNA has no single instruction for them, or because the console runs 64 threads per wave) and rewrites them into the native DXIL instruction: bitfield extract, lane counts, "read the first active lane", quad (2×2 pixel) shuffles, screen-space derivatives, wave votes, and float values that were being shuttled through integer registers. Fewer and more native instructions are easier for the NVIDIA compiler to schedule and map onto its own hardware ops.

## At a glance
| | |
|---|---|
| Job | Integer bound reasoning; address clamp/mask removal; cast chain collapse; native wave/quad/bitfield idioms; float join retyping; quad derivative recovery |
| Runs on | Shader translation threads. `simplify_integer` and `fold_idiom` run per instruction inside `merge` (`opt.rs:7178-7193`); `retype_float_joins` and `fold_quad_derivatives` at `opt.rs:2213-2218`; `share_view_shift_bounds` at `opt.rs:2273-2276`. `raw_chunk_cannot_wrap` is also called by the lowering (`crates/larp-shader/src/emit/lower.rs:9969-9971`) |
| Hot path? | No (compile time). Output affects GPU time every frame |
| Depends on | `host_max_wave`, `host_nvidia` ([[larp-shader - lower 01 (overview, entry and retry loop)]]), `uniform_value`/`uniform_inst` ([[larp-shader - bitcode opt (memory reads, descriptors and raw-load coalescing)]]), `host_table_dword`, `is_heap_view_offset` (same note), float helpers `float_k`, `min_positive_bound`, `is_nonneg_not_nan`, `may_be_non_finite` ([[larp-shader - bitcode opt (simplify peephole rules)]]) |
| Used by | `merge` ([[larp-shader - bitcode opt (merge, CSE and control-flow cleanup)]]), `simplify` ([[larp-shader - bitcode opt (simplify peephole rules)]]), `simplify_legacy_muls`/`simplify_nextgen_idioms` ([[larp-shader - bitcode opt (late rewrites, loop hoisting and wave uniformity)]]), the lowering |

## How it works

### Constants and small matchers (`opt.rs:3153-3163`, `opt.rs:3406-3665`)
- `int_k` (`opt.rs:3153-3160`): width and value of an integer constant. Used everywhere.
- `split_add_sub_k` (`opt.rs:3406-3433`): `x + k` / `x - k` → `(x, k)`.
- `low_zero_bits` (`opt.rs:3435-3451`): cheap count of guaranteed-zero low bits (shifts, multiply/and by a constant).
- `is_wave_uniform_handle_index` (`opt.rs:3453-3464`): a constant or `waveReadLaneFirst` result, i.e. obviously the same in every lane; lets `simplify` clear the "non-uniform resource index" flag (`opt.rs:5549`).
- `k` (`opt.rs:3468-3470`), `fold_bitcast` (`opt.rs:3472-3495`: cast to same type, cast of a cast back, or constant reinterpretation), `negated_float` (`opt.rs:3497-3502`), `binary_i32_operands` (`opt.rs:3504-3511`), `umin_limit` (`opt.rs:3514-3519`: `UMin(x, K)`), `and_mask`, `unary_arg` (`opt.rs:3521-3535`).
- `replace_with_umin` (`opt.rs:3649-3663`): turn the instruction into `UMin(x, limit)`, or into `x` if `x` already can't exceed the limit.

### Float magnitude bounds: `bounded` (`opt.rs:3164-3269`)
Plain words: "this float is always a finite number smaller than 2^N". It lets `simplify` fold things like `x - x = 0` or `x * 0 = 0` without fast math (those are only exact if `x` is never infinity/NaN) (`opt.rs:5658`), and feeds `simplify_legacy_muls` (`opt.rs:10392-10393`, `opt.rs:10588-10589`).
Rules: integer-to-float is < 2^32; multiply adds exponents, add/sub takes the max + 1; division uses a lower bound on the divisor; selects/phis (≤4 inputs) take the max; DXIL calls: saturate (7) → 1, abs (6) passes through, frac/cos/sin (22/12/13) → 1, exp2 (21) ≤ 1 for non-positive input or ≤ 2^64 for |x| ≤ 64 (nextgen), log2 (23), sqrt (24), rsqrt (25), rounding (26-29), FMax/FMin (35/36) including clamp shapes, FMad (46), dot2/3/4 (54-56, nextgen) and some lane/quad read opcodes (118, 123-125; nextgen) **(unsure of the exact opcode names for 123-125)**. Any result ≥ 2^126 counts as unbounded (`opt.rs:3172`).

### Integer upper bounds
- **`u32_upper_bound`** (`opt.rs:3337-3404`): a quick bound for and/shift/add/zext/select/`UMin` and `waveGetLaneIndex` (≤ host wave size − 1, `opt.rs:3394-3400`). Knows the console's "lane count above 32" pattern (`match_mbcnt_excess_32`, `opt.rs:3309-3335`). Used by `simplify` for division/remainder and shift folds (`opt.rs:4957-4972`, `opt.rs:5101`, `opt.rs:5222`, `opt.rs:5353`, `opt.rs:5494`).
- **`unsigned_max`** (`opt.rs:4428-4535`): the more careful bound used for addresses. Handles and/or/xor (as bit masks, `opt.rs:4445-4454`), add/mul (saturating, capped at the width), shifts by constants, zext, selects (a heap view offset select is capped at `CONSTANTS_REACH`, `opt.rs:4475-4479`), phis (cycles give up to the full range unless a clamp bounds them), the host table's view-shift dword (assumed ≤ 12, `opt.rs:4498-4503`), half-float packing (≤ 0xFFFF), `Ubfe` (≤ 2^width − 1), `UMad`, `UMin`, `UMax`.
- **`add_cannot_wrap`** (`opt.rs:4537-4541`), **`low_bits_zero`** (`opt.rs:4543-4593`, including loop phis that only add aligned amounts), **`aligned_const_offset`** (`opt.rs:4599-4620`: `base + K` or `base | K` with disjoint bits).
- **`raw_chunk_cannot_wrap`** (`opt.rs:4629-4650`): may `n` consecutive dwords starting at a byte address be read with one `rawBufferLoad` and give exactly what `n` separate 32-bit-wrapping reads would? Yes if the address is small enough, is 8/16-byte aligned, or `base + K` stays inside an aligned block of up to 4 KiB. The lowering calls this to choose 4- or 2-dword loads (`lower.rs:9969-9971`), so this check directly decides how many memory instructions a buffer read costs.

### `share_view_shift_bounds` (`opt.rs:4674-4721`)
The lowering clamps a shifted view offset as `UMin(UMax(off + shift, off), 0x7fffffc0)`. When `shift ≤ L` this equals `UMin(off, L − shift) + shift` (proof in the comment, `opt.rs:4670-4673`). The rewrite moves the clamp before the add so several reads of the same view can share the `L − shift` bound and the per-read work shrinks. Only fires when the add and max have exactly one use each (`opt.rs:4701-4704`, using `instruction_uses`, `opt.rs:4652-4667`). Runs with `GUARDS` + `INT_RANGE` + `REUSE` (`opt.rs:2273-2276`).

### `simplify_integer` (`INT_RANGE`, `opt.rs:4738-4813`)
- `(a + b) <u a` is `false` when the add cannot wrap (the overflow check the translator emits) (`opt.rs:4741-4750`).
- `UMax(a + b, a)` is `a + b` when the add cannot wrap (`opt.rs:4724-4735`, `opt.rs:4752-4754`).
- `UMin(x, K)` is `x` when `x ≤ K`; a constant `x` folds; nested `UMin(UMin(x, K1), K2)` applies the outer clamp to `x` directly (`opt.rs:4755-4774`).
- `x & K` is `x` when every bit `K` clears is already zero in `x` (`opt.rs:4776-4786`).
- Cast chains: `trunc(ext(x))`, `sext(zext(x))`, `zext(zext(x))`, `sext(sext(x))` become one cast or nothing (`opt.rs:4787-4810`).
Plain words: the translator protects every buffer address with clamps and masks so a bad console address can't crash the PC GPU; where the math proves the address is already in range, the protection is removed.

### `fold_idiom` (`IDIOMS`, `opt.rs:3955-4211`)
Each rule replaces a console pattern with one native DXIL op:
1. **Bitfield extract** (`bitfield_extract`, `opt.rs:3667-3705`): `(x >> off) & (2^w − 1)` → `Ubfe(w, off, x)` (only if `off ≤ 31`, since `Ubfe` takes the offset mod 32); `(x << l) >> r` → `Ubfe`/`Ibfe(32 − r, r − l, x)`.
2. **Lane count pair** (`lane_count_pair`, `opt.rs:3616-3647`): the console's split 64-lane `mbcnt` low/high halves added together → `UMin(x, 64)` (`opt.rs:3969-3973`).
3. **f16 round trip** (fast math only): `f16tof32(f32tof16(x))` → `x` when only the low half is consumed (`widened_half_source`, `opt.rs:3542-3569`; `opt.rs:3975-3979`). Note this keeps full precision where the console rounded to half.
4. **countbits**: of a constant → popcount; of a "≥32 ? all-ones : (1<<n)−1" mask → `UMin(x, 32)`; of `(1<<n)−1` → `n` (`opt.rs:3980-3989`, `countbits_clamp` `opt.rs:3599-3614`, `low_ones_width` `opt.rs:3571-3579`, `at_least_32` `opt.rs:3583-3597`).
5. **First active lane** (wave ≤ 32 hosts only): `WaveReadLaneAt(x, firstbitlow(ballot(true)))` → `WaveReadLaneFirst(x)`, or `x` itself if `x` is wave-uniform (`is_first_active_lane_wave32`, `opt.rs:3915-3953`; `opt.rs:3990-4008`).
6. **Quad shuffles** (`quad_lane_pattern`, `opt.rs:3707-3811`): lane `(laneIdx & ~3) + k` → `QuadReadLaneAt(x, k)`; lane `laneIdx ^ 1/2/3` or a console DPP `quad_perm` byte (177, 78, 27 = swap X, swap Y, diagonal; 0, 85, 170, 255 = broadcast lane 0-3) → `QuadOp`/`QuadReadLaneAt` (`opt.rs:4009-4049`). Uniform inputs just return `x`.
7. **Wave votes** (`LARP_WAVE32_INTRINSICS`, wave ≤ 32 hosts): `ballot(c).x != 0` → `WaveAnyTrue(c)`; `ballot(!c).x == 0` → `WaveAllTrue(c)`; votes on constants fold; float `WaveReadLaneAt` gets the same first-lane/quad treatment; reads of a uniform value through `WaveReadLaneFirst`/`QuadReadLaneAt`/`QuadOp` return the value (`opt.rs:4051-4201`).
8. Integer `WaveReadLaneFirst`/`WaveReadLaneAt` of a uniform value → the value (`opt.rs:4202-4210`).

Why it matters on an RTX 2070: NVIDIA warps are 32 lanes, so console wave64 tricks that need two halves become single native warp operations (`SHFL`, `VOTE`), and a read of a value already uniform disappears entirely.

### `fold_quad_derivatives` (`opt.rs:4213-4296`)
In blocks where all four pixels of a 2×2 quad are known to be running (`whole_quad`), `float(QuadReadLaneAt(x, 1)) − float(QuadReadLaneAt(x, 0))` (or lanes 3−2) becomes `DerivFineX(x)` read from that pair with one `QuadReadLaneAt`; lanes 2−0 / 3−1 become `DerivFineY` (`quad_difference`, `opt.rs:4229-4248`). A `discard` forgets earlier reads (`opt.rs:4289`). Plain words: the console computed ddx/ddy by hand with lane swaps; the GPU has a native instruction for it.

### `retype_float_joins` (`opt.rs:4301-4424`)
Console registers have no type, so a float that goes through a phi (loop/branch join) or select is carried as `i32` with bitcasts on both sides. This finds connected groups of i32 phis/selects whose inputs are all float bitcasts (or constants/undef) and whose only outside uses are casts back to float, and makes the whole group `float` (`opt.rs:4325-4398`), then rewrites inputs (`opt.rs:4399-4423`). Metadata uses block the conversion (`opt.rs:4367-4371`). Fewer bitcasts, and float-only optimisations in the NVIDIA compiler can see through the joins.

## File by file
- **`opt.rs` lines 3153-4817**: `int_k`, float `bounded`, mbcnt matchers, `u32_upper_bound`, small matchers and constant builders, half-float helpers, countbits/lane-count matchers, `replace_with_umin`, `bitfield_extract`, `quad_lane_pattern`, finite-square-term helpers for `simplify_legacy_muls` (`collect_finite_square_terms` `opt.rs:3813-3879`, `zero_when_terms_zero` `opt.rs:3881-3913`: "a sum of squares of finite values is zero only when each term is zero", used at `opt.rs:10282-10304`), `is_first_active_lane_wave32`, `fold_idiom`, quad derivative recovery, float join retyping, `unsigned_max` and alignment helpers, `raw_chunk_cannot_wrap`, `instruction_uses`, `share_view_shift_bounds`, `nonwrapping_max_sum`, `simplify_integer`. (`simplify` starts at `opt.rs:4818`, see [[larp-shader - bitcode opt (simplify peephole rules)]].)

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `int_k` | `opt.rs:3153` | Integer constant value |
| `bounded` | `opt.rs:3164` | Float magnitude bound (log2) |
| `u32_upper_bound` | `opt.rs:3337` | Quick u32 bound |
| `bitfield_extract` | `opt.rs:3667` | Shift/mask → Ubfe/Ibfe |
| `quad_lane_pattern` | `opt.rs:3707` | Lane index → quad op |
| `is_first_active_lane_wave32` | `opt.rs:3915` | firstbitlow(ballot(true)) detection |
| `fold_idiom` | `opt.rs:3955` | All IDIOMS rewrites |
| `fold_quad_derivatives` | `opt.rs:4250` | Hand-made ddx/ddy → native |
| `retype_float_joins` | `opt.rs:4301` | i32 joins carrying floats → float |
| `unsigned_max` | `opt.rs:4428` | Careful integer bound |
| `low_bits_zero` | `opt.rs:4543` | Alignment proof |
| `raw_chunk_cannot_wrap` | `opt.rs:4629` | Can n dwords be one load |
| `share_view_shift_bounds` | `opt.rs:4674` | Shared bound for shifted views |
| `simplify_integer` | `opt.rs:4738` | INT_RANGE folds |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `LARP_NEXTGEN_CODEGEN` | on | Extra float bound rules (exp, log, min/max clamps, dots, lane reads) | `opt.rs:3200` |
| `LARP_WAVE32_INTRINSICS` | on | Ballot→vote, constant votes, float lane/quad folds | `opt.rs:4051` |
| `LARP_SHADER_OPT` bits `INT_RANGE` (128), `IDIOMS` (1024), fast FP (512) | on | Enable these rewrites | `opt.rs:7178-7193`, `opt.rs:2213`, `opt.rs:3975` |
| Host max wave | from the lowering (32 on NVIDIA) | Wave32-only folds and lane-index bound | `opt.rs:3395`, `opt.rs:3916`, `opt.rs:4053` |
| Depth limits | 4-8 | Recursion depth for bound proofs | throughout |
| `CONSTANTS_REACH`, view shift ≤ 12 | constants | Assumed bounds for heap view offsets and host shift table | `opt.rs:4475-4503` |

## Log messages
None.

## Performance
- **GPU:** wave/quad idiom folding is the most valuable part on NVIDIA: it turns multi-instruction lane emulation into single warp shuffles/votes, and removes reads of already-uniform values. Address clamp removal and `raw_chunk_cannot_wrap` reduce per-memory-access ALU and let reads be vectorised, which helps memory-heavy compute and lighting shaders. Bitfield extract and countbits folds save a few ALU each; the NVIDIA compiler might find some of them itself (`BFE` exists on Turing).
- **CPU:** all bound proofs are recursive with small depth limits (4-8) and no caching; `unsigned_max` with depth 8 on a deep add chain can branch 2-ways per level (up to 256 visits). Called per instruction in each `merge` round, so this adds up on huge shaders, but stays bounded.

## Risks, bugs and oddities
- `quad_lane_pattern` accepts `laneIdx & 28` as a quad base (`opt.rs:3718`) without checking the host wave size. On a 64-lane host that mask maps lanes 32-63 to the wrong quad. On NVIDIA (32 lanes) it is correct. Confidence: low (depends on whether the lowering only emits `& 28` for wave32 hosts).
- The f16 round-trip fold keeps full float precision where the console rounded to half (`opt.rs:3975-3979`). Only under fast math, and the visual effect is normally invisible, but it can change equality tests on packed values. Confidence: medium.
- `unsigned_max` trusts the host table: view shifts ≤ 12 (`opt.rs:4502`) and heap view offsets ≤ `CONSTANTS_REACH`. If the host ever writes larger values, removed clamps would allow out-of-range addresses. Confidence: low (by design, depends on [[larp-gpu]] host tables).
- `share_view_shift_bounds` only matches the exact limit `0x7fffffc0` (`opt.rs:4679`); a change in the lowering's constant silently disables it. Confidence: high (fragile coupling).
- No result caching in the recursive bound functions; pathological shaders could spend noticeable compile time. Confidence: medium.

## How it could be improved
1. **[low-end]** Extend `raw_chunk_cannot_wrap` with facts from dominating branch conditions (e.g. a preceding `if (off < size)`), so more buffer reads become 4-dword vector loads. Impact medium for memory-bound compute shaders, effort medium.
2. **[low-end]** Add a `WavePrefixCountBits`/`WaveActiveCountBits` idiom for the console's `mbcnt(ballot)` + popcount allocation pattern on wave32 hosts (currently only clamps are folded). Impact medium in particle/compaction shaders, effort medium.
3. **[stutter]** Memoise `unsigned_max`/`low_bits_zero` per `(value, bits)` within one `merge` round. Impact low-medium compile time, effort small.
4. **[stability]** Gate the `& 28` quad-base pattern on `host_max_wave() <= 32`. Impact low, effort small.
5. **[maintainability]** Name the DXIL opcode numbers (52 Ubfe, 85/86 DerivFine, 113/114 votes, 117/118 lane reads, 122/123 quad ops) as constants. Impact low, effort small.

## Related
- [[larp-shader - bitcode opt (overview and pass pipeline)]]
- [[larp-shader - bitcode opt (simplify peephole rules)]]
- [[larp-shader - bitcode opt (merge, CSE and control-flow cleanup)]]
- [[larp-shader - bitcode opt (memory reads, descriptors and raw-load coalescing)]]
- [[larp-shader - bitcode opt (late rewrites, loop hoisting and wave uniformity)]]
- [[larp-shader - bitcode opt (tests)]]
- [[larp-shader - lower 01 (overview, entry and retry loop)]]
