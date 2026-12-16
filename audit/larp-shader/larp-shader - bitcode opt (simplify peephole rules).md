---
crate: larp-shader
files:
  - crates/larp-shader/src/emit/bitcode/opt.rs lines 4818-5982 (1165 lines)
lines: 1165
tags: [audit, audit/larp-shader, topic/shader-optimizer, topic/peephole, topic/constant-folding]
aliases: [simplify, peephole, constant folding, algebraic simplification, instruction combining, instcombine, fold constants, x*1, x+0, saturate fold, clamp fold, med3, fmad fold, umin fold, ubfe fold, countbits fold, unary_float_arg, is_unit_interval, fast_fp, FAST_FP]
---
# Shader optimizer: the "simplify" peephole rules (one instruction at a time)

**In one paragraph:** When Overproof translates a console (AMD GCN/RDNA) shader into DXIL (the shader language Windows' DirectX 12 drivers accept), the straight translation is full of small wasted steps: multiplying by 1, adding 0, clamping a value that is already inside the clamp range, shifting left and then right again, masking bits that are already zero, comparing two constants, and so on. `simplify` is a big list of "if you see this pattern, replace it with that smaller thing" rules, called once per instruction by the main merge pass. Each rule either says "this instruction is equal to that other value, delete it" or rewrites the instruction into a cheaper form. On its own each rule saves a cycle or two, but because they run over every instruction of every shader, and because removing one instruction often lets the next pass remove another, they shrink shaders noticeably and help the later passes (CSE, dead-code removal, loop hoisting) do more.

## At a glance
| | |
|---|---|
| Job | Algebraic and constant simplification of a single instruction (a "peephole" optimiser) |
| Runs on | Shader-translation worker threads, once per instruction per round of the merge pass, at shader-compile time (not per frame) |
| Hot path? | Not a per-frame cost. It runs while shaders are translated, so it adds to shader compile time (first-time stutter), not to frame time. The *output* runs on the GPU every frame |
| Depends on | Integer range helpers (`u32_upper_bound`, `int_k`, `low_zero_bits`, `split_add_sub_k`, `negated_float`, `bounded`, mbcnt matchers) in [[larp-shader - bitcode opt (integer ranges and idiom folding)]] |
| Used by | `merge` in [[larp-shader - bitcode opt (merge, CSE and control-flow cleanup)]] (`opt.rs:7165`) |

## How it works

### Entry point and contract
`fn simplify(&mut self, i: u32, changed: &mut bool) -> Option<V>` (`crates/larp-shader/src/emit/bitcode/opt.rs:4818`).
- Returns `Some(v)`: "instruction `i` always equals `v`" — the caller (`merge`, `opt.rs:7165`) records a replacement and every use of `i` is redirected to `v`; `i` then becomes dead.
- Returns `None` with `*changed = true`: the instruction was rewritten in place into a cheaper op (e.g. a multiply became a shift). The caller loops again so the new form can be simplified further.
- Returns `None` with no change: nothing to do.

`fast_fp` (a per-module flag, set from the `FAST_FP` bit of the shader-option mask in `crates/larp-shader/src/emit/shader.rs:1021`, on by default per `crates/larp-shader/src/emit/mod.rs:339`) unlocks float rules that are not bit-exact for every possible input (negative zero, NaN). Without it, float rules are restricted to the exact ones.

### 1. Float binary operations (`Op::Bin` on a float type) — only with fast_fp
Plain words: arithmetic on two known numbers is done now instead of on the GPU, and obvious identities disappear.
- Both operands finite constants: `+ - *` and `/` (by non-zero) are computed at translation time if the result is finite (`opt.rs:4822-4836`).
- Identities: `x+0 → x`, `0+x → x`, `0-x → -x` (via `negated_float`), `x-0 → x`, `x-x → 0`, `x*1 → x`, `x*0 → 0`, `x/1 → x` (`opt.rs:4838-4865`).
- `(-a) * k → a * (-k)`: moves a negation into the constant so the negate instruction can die (`opt.rs:4847-4864`).
- `x / k → x * (1/k)` when `k` and `1/k` are normal floats (`opt.rs:4866-4874`). Division is several instructions on NVIDIA (reciprocal + multiply, or a precise sequence), multiply is one.
- Without fast_fp the code falls through to the integer rules, which bail out because the type has no integer width (`opt.rs:4878-4880`). The comment explains why: `x+0.0` is not `x` when `x` is `-0.0`.

### 2. Integer binary operations (`Op::Bin` on iN)
- Both constant: fold `add sub mul and or xor shl lshr ashr udiv urem` (shifts only if amount < width; division only by non-zero, so undefined behaviour is left alone) (`opt.rs:4883-4902`).
- Identities and absorbers: `x+0, x-0, x|0, x^0, x<<0, x>>0 → x`; `x*1, x/1 → x`; `x*0, x&0 → 0`; `x & all-ones → x`; `x | all-ones → all-ones`; `x&x, x|x → x`; `x-x, x^x → 0` (`opt.rs:4904-4915`, `5014-5016`, `5037`).
- Booleans: `b & !b → false`, `b | !b → true` (`opt.rs:5018-5022`); absorption `a & (a & b) → a & b` (`opt.rs:5023-5035`).
- `and((x << k) >> k, m)` where the mask has no bits in the top `k` positions → `and(x, m)` (removes a shift pair the GCN translator emits to clear high bits) (`opt.rs:4916-4932`).
- `and(Ubfe(w, off, x), (1<<k)-1)` → `Ubfe(k, off, x)` if `k < w`, or just the Ubfe if `k >= w` (Ubfe = unsigned bit-field extract, DXIL op 52) (`opt.rs:4933-4956`).
- `and(x, low-mask)` → `x` when range analysis proves `x` already fits under the mask (`opt.rs:4957-4959`). This is the classic "mask that cannot change anything" removal.
- `and(x + y, low-mask)` where one addend has enough trailing zero bits → mask just the other addend, or drop the mask entirely if that addend fits (`opt.rs:4960-4979`). Typical for address math `base*16 + (lane & 15)`.
- Strength reduction: `x * 2^n → x << n`, `x / 2^n → x >> n`, `x % 2^n → x & (2^n - 1)` (32-bit only) (`opt.rs:4982-5013`). On NVIDIA integer divide/modulo are long multi-instruction sequences; shifts and ANDs are one cycle.
- `add(mbcnt_clamped(x), mbcnt_excess(x)) → x`: undoes a lane-counting pattern the translator emits for `v_mbcnt` when the host wave is 32 lanes (`opt.rs:5038-5050`). See matchers in [[larp-shader - bitcode opt (integer ranges and idiom folding)]].
- `countbits(select(c, 0, x)) + countbits(select(c, x, 0)) → countbits(x)` (`opt.rs:5051-5088`).
- `(x << k1) >> k2`: if `x` provably has no bits that would be shifted out, becomes `x >> (k2-k1)` or `x`; if `k1 == k2` without the proof, becomes `x & (all >> k)` (`opt.rs:5092-5117`).
- Chains of constant adds/subs: `(x + k1) + k2 → x + (k1+k2)`, `(x ± k1) - k2` likewise, and to `x` if the net is zero (`opt.rs:5118-5147`).
- Reassociate constant bit ops: `(x & k1) & k2 → x & (k1&k2)`, same for `|` and `^`, with the trivial results (`x`, `0`) handled (`opt.rs:5148-5185`).

### 3. Comparisons
- Float compare of two float constants (predicates 0..=TRUE): evaluated now, including the unordered (NaN) bit (`opt.rs:5188-5209`). The comment notes this exists for `v_mul_legacy`, which asks whether its constant factor is zero.
- Integer compares of two constants, or of a value with itself, fold (`opt.rs:5210-5220`).
- `x < k` style compares against a constant `k` above the proven upper bound of `x` fold to true/false (`opt.rs:5221-5230`).
- `zext(b) != 0 → b` (`opt.rs:5231-5239`).
- `countbits(x) ==/!= 0 → x ==/!= 0` (`opt.rs:5241-5252`); `umin(x, k≠0) ==/!= 0 → x ==/!= 0` (`opt.rs:5253-5271`).
- `select(c, kt, kf) == k` → `c`, `!c`, or a constant (`opt.rs:5272-5302`). This kills the "bool → int → compare back to bool" round trips GCN code is full of (GCN keeps booleans as 0/1 or 0/-1 in registers).

### 4. Selects (`select c, t, f`, the branch-free "c ? t : f")
- Constant condition → pick an arm (`opt.rs:5308-5310`).
- `select(!c, t, f) → select(c, f, t)`, repeatedly (`opt.rs:5312-5325`).
- Nested select on the same condition collapses (`select(c, select(c, a, _), f) → select(c, a, f)`): the comment explains this is "two guarded writes of one register in a row" (`opt.rs:5326-5339`).
- `t == f → t` (`opt.rs:5340-5342`).
- A hand-written unsigned clamp `x >= k ? k : x` where `x` is already ≤ `k` → `x` (`opt.rs:5343-5356`).
- Boolean selects become logic: `c?1:0 → c`, `c?0:1 → !c`, `c?t:0 → c&t`, `c?1:f → c|f` (`opt.rs:5357-5380`).

### 5. Casts
- `bitcast`: folded via `fold_bitcast` (cast of a cast, of a constant) and pushed into both arms of a select only when that removes the casts entirely, never adding new ones (`opt.rs:5396-5410`).
- `zext/sext/trunc` of a constant fold; `trunc(zext/sext(z)) → z` when the types match (`opt.rs:5411-5429`).

### 6. Extract from a wave ballot
`extract(waveActiveBallot(...), idx)`: if `wave32_intrinsics()` is on and the ballot's condition is constant false, the word is 0; if the host wave size (`crate::emit::lower::host_max_wave()`) is ≤ 32, words 1+ are 0; if ≤ 64, words 2+ are 0 (`opt.rs:5433-5448`). On an RTX 2070 the wave (NVIDIA "warp") is always 32 lanes, so the upper ballot words are always zero and this folds every time (assuming `host_max_wave` reports 32 for NVIDIA — **(unsure)**, see [[larp-shader - lower]]).

### 7. DXIL intrinsic calls
- `Countbits`(31)/`FirstbitLo`(32) of a constant fold (`opt.rs:5451-5469`).
- `countbits((1 << s) - 1) → s` when `s < 32` is proven (or `s` is `x & 31`) (`opt.rs:5470-5497`).
- `countbits(x >= 32 ? 0xFFFFFFFF : (1<<x)-1)` → `x >= 32 ? 32 : x` (`opt.rs:5498-5535`). This is a lane-mask idiom from emulating 64-wide masks.
- `Bfrev`(30) of a constant folds (`opt.rs:5538-5544`).
- `createHandleFromHeap(..., nonUniform=true)` with an index proven wave-uniform → flips the `NonUniformResourceIndex` flag to false (`opt.rs:5545-5557`). **This one matters for GPU time:** a non-uniform descriptor index forces the NVIDIA compiler to emit a "waterfall" loop that runs once per distinct index in the warp. Telling it the index is uniform removes that loop.
- Integer `IMax/IMin/UMax/UMin` (37-40): `max(x,x) → x`, identity/absorbing constants (e.g. `umin(x, 0xFFFFFFFF) → x`, `umin(x, 0) → 0`, `imax(x, INT_MIN) → x`), and two-constant folding (`opt.rs:5558-5588`).
- `IMad/UMad` (48/49): fold constants, `0*b+c → c`, `1*b+c → b+c`, `a*b+0 → a*b` (`opt.rs:5594-5611`).
- `Ubfe(w, off, x)`: `w == 0 → 0`, constant fold, and `Ubfe(w, off, x << off) → x & ((1<<min(w,32-off))-1)` (`opt.rs:5612-5642`).
- `FMax/FMin` (35/36):
  - Two finite constants fold (without fast_fp only if it is not the `+0`/`-0` tie case) (`opt.rs:5649-5657`).
  - `max(x,x) → x` with fast_fp, or when `x` is a bounded (non-NaN) value (`opt.rs:5658-5660`).
  - fast_fp only: `max(x, k≤0)` / `min(x, k≥1)` where `x` is known to be in [0,1] → `x` (`opt.rs:5661-5669`).
  - fast_fp only: `min(max(x,0),1)` and `max(min(x,1),0)` → `Saturate(x)` (one free instruction modifier on NVIDIA instead of two ops); clamps that always give the outer constant fold to it (`opt.rs:5685-5725`).
  - fast_fp only: the GCN `v_med3_f32(x, lo, hi)` expansion `max(min(x,lo), min(max(x,lo),hi))` → `min(max(x,lo),hi)` (`opt.rs:5726-5755`), and its post-saturate variant (`opt.rs:5756-5777`). The console has a single 3-operand median instruction; its literal translation is four min/max ops, and this cuts it to two (or to one saturate).
  - Absorption: `max(max(a,b), b) → max(a,b)` (`opt.rs:5779-5802`); nested constants merge: `max(max(x,k1),k2) → max(x, max(k1,k2))` (`opt.rs:5803-5830`).
- `FMad` (46): fast_fp folds constants and `0*b+c → c`, `1*b+c → b+c`, `a*b+0 → a*b`, `(-a)*(-b) → a*b`, `(-a)*k → a*(-k)` (`opt.rs:5837-5894`). Without fast_fp only three-constant folding with a careful signed-zero check (`opt.rs:5895-5908`).
- fast_fp `Saturate`(7): constant fold, `sat(sat(x)) → sat(x)`, `sat(max(x, k≤0)) → sat(x)` (`opt.rs:5911-5933`). `FAbs`(6): constant fold, `abs(abs(x))`, `abs(-x) → abs(x)` (`opt.rs:5934-5945`).

### 8. Helpers at the end of the range
- `unary_float_arg(v, opcode)` returns `x` if `v` is `dx.op.unary.f32(opcode, x)` (`opt.rs:5953-5958`).
- `is_unit_interval(v, depth)` proves `v` is in [0,1]: a constant in range, a saturate, or a select/phi (≤4 inputs) of such values, up to `depth` levels (`opt.rs:5960-5980`).
- `class(...)` begins at `opt.rs:5982` (doc comment); the function body is documented in [[larp-shader - bitcode opt (memory reads, descriptors and raw-load coalescing)]].

## File by file
- `crates/larp-shader/src/emit/bitcode/opt.rs` lines 4818-5982: the `simplify` method (one big `match` on instruction kind, `4818-5951`) and two small float helpers (`5953-5980`). Tests for these rules live in the test module, see [[larp-shader - bitcode opt (tests)]] (for example `constants_and_identities_fold`, `folds_binary_i32_identities_pow2_mul_and_ubfe_of_shl`, `folds_and_of_ubfe_and_med3_constant_clamp`, `fast_fp_folds_identities_fmad_and_legacy_f16_mask`).

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `simplify` | `opt.rs:4818` | Per-instruction peephole: returns a replacement value or rewrites in place |
| `fast_fp` (field) | `opt.rs:298` (KeyCtx), set via `bitcode.rs:556` | Enables non-bit-exact float folds |
| `unary_float_arg` | `opt.rs:5953` | Matches `dx.op.unary.f32(op, x)` |
| `is_unit_interval` | `opt.rs:5961` | Proves a float is in [0,1] |
| DXIL opcodes used | throughout | 6 FAbs, 7 Saturate, 30 Bfrev, 31 Countbits, 32 FirstbitLo, 35 FMax, 36 FMin, 37 IMax, 38 IMin, 39 UMax, 40 UMin, 46 FMad, 48 IMad, 49 UMad, 52 Ubfe |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `FAST_FP` bit of the shader option mask (`shader_opt()`) | on (see `emit/mod.rs:339`) | Turns on the non-exact float rules (`fast_fp`) | `crates/larp-shader/src/emit/shader.rs:1021` |
| `wave32_intrinsics()` | see [[larp-shader - bitcode opt (overview and pass pipeline)]] | Lets an always-false ballot fold to 0 | `opt.rs:5437` |
| `host_max_wave()` | from host GPU (unsure of source) | Upper ballot words fold to 0 on 32/64-lane hosts | `opt.rs:5442` |

No environment variables are read directly in this range.

## Log messages
None.

## Performance
- **Compile-time cost:** `simplify` is called for every instruction in every merge round. Each call is a `match` plus a few lookups; the deepest helpers (`u32_upper_bound(…, 4)`, `bounded(…, 4)`, `is_unit_interval(…, 3)`) recurse with a small fixed depth, so the cost is bounded. Allocations happen only when a rewrite creates new constants (`self.k`, `self.f32`, `self.i32`) or a new function declaration (Saturate, `opt.rs:5704`).
- **GPU-time value on an RTX 20 card:** NVIDIA's driver compiler already does most textbook constant folding and identity removal on DXIL, so many of these rules mainly shrink the DXIL (faster driver compile, smaller pipelines) rather than change the final machine code. The rules that the driver often *cannot* do on its own, because they need knowledge about the console translation, are the valuable ones:
  1. Flipping `NonUniformResourceIndex` to false for provably uniform heap indices (`opt.rs:5545`) — avoids per-warp waterfall loops around texture/buffer access. **High value.**
  2. Masks and clamps removed by range proofs (`opt.rs:4957`, `5353`, `5221`) — the driver does not know these value ranges.
  3. Ballot high words folded to 0 and the lane-count idioms (`opt.rs:5038`, `5433`, `5470-5535`) — the 64-lane console wave emulated on a 32-lane warp produces lots of dead 64-bit mask arithmetic.
  4. `v_med3` and min/max-to-saturate (`opt.rs:5685-5777`) — saturate is a free output modifier on NVIDIA.
  5. Integer divide/mod by powers of two to shifts/masks — the driver usually does this too, low extra value.

## Risks, bugs and oddities
- `x * 0 → 0` for floats under fast_fp (`opt.rs:4845-4846`) is wrong for `x = NaN` or `±Inf` (real result NaN). Intentional under "fast math", but a console shader that relies on NaN propagation (rare) would change. Confidence: high that it is non-exact; low that it causes visible bugs.
- `x - x → 0` for floats (`opt.rs:4842`) same NaN/Inf caveat. Medium.
- `x / k → x * (1/k)` (`opt.rs:4866`) can differ in the last bit from a real divide. With fast_fp this matches what the console's own compiler usually does, so low risk.
- `FMad` fast_fp `0*b+c → c` (`opt.rs:5847`) drops NaN from `b`. Low risk.
- `(Bin::Mul | Bin::And, _, Some(0)) => return Some(b)` (`opt.rs:4912`) returns the zero constant operand itself — correct, just reads oddly.
- `Bin::Shl/LShr/AShr` with a constant 0 shift amount returns `a` (`opt.rs:4905-4908`) — correct.
- The `Op::Cmp(p, a, b) if a == b` rule (`opt.rs:5218-5219`) evaluates `holds(0,0,32)`, which is correct for all integer predicates. Fine.
- The ballot word fold (`opt.rs:5443`) depends on `host_max_wave()` being right. If it ever reported 32 on a GPU that actually runs 64-lane waves (AMD wave64 mode), lanes 32-63 of ballots would be lost. Medium risk if run on AMD with wave64; none on NVIDIA.
- The function is ~1,130 lines in one `match`; adding a rule in the wrong arm silently never fires. Maintainability.

## How it could be improved
1. **Count rule hits** behind a debug env var (one counter per rule, dumped once at exit). That would show which rules actually fire on the title's shaders, so dead rules can be removed and missing patterns found. **[maintainability] [low-end]** Impact medium, effort small.
2. **Prove more indices uniform** so more `createHandleFromHeap` calls lose the non-uniform flag (feed `wave_uniformity_impl` results into `is_wave_uniform_handle_index`). Directly cuts GPU waterfall loops on texture-heavy shaders. **[low-end]** Impact high, effort medium.
3. **Fold `(x*k1)*k2` and `x*k + y*k` for floats under fast_fp** (constant reassociation is missing for floats; only integer bit ops reassociate at `opt.rs:5149`). Small ALU win in lighting code. **[low-end]** Impact low, effort small.
4. **Split `simplify` into per-op functions** (`simplify_int_bin`, `simplify_minmax`, …) with a test per rule. **[maintainability]** Impact medium, effort medium.
5. **Recognise `select(c, x, 0) * y → select(c, x*y, 0)`-style patterns that the console compiler uses for predication**, so the later select passes can remove whole computations. **[low-end]** Impact low-medium, effort medium. (unsure how common this is in the title's shaders)

## Related
- [[larp-shader - bitcode opt (overview and pass pipeline)]]
- [[larp-shader - bitcode opt (merge, CSE and control-flow cleanup)]] (calls `simplify`)
- [[larp-shader - bitcode opt (integer ranges and idiom folding)]] (range helpers, `fold_idiom`)
- [[larp-shader - bitcode opt (memory reads, descriptors and raw-load coalescing)]]
- [[larp-shader - bitcode opt (tests)]]
