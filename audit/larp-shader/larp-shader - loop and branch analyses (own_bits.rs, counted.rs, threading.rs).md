---
crate: larp-shader
files:
  - crates/larp-shader/src/emit/own_bits.rs (774 lines)
  - crates/larp-shader/src/emit/counted.rs (234 lines)
  - crates/larp-shader/src/emit/threading.rs (148 lines)
lines: 1156
tags: [audit, audit/larp-shader, topic/control-flow, topic/shader-translation]
aliases: [scalarised light loop, WaveActiveBitOr, own bits, light mask loop, counted loops, LOOP_LIMIT, iteration limit, loop report, jump threading, uniform diamond, constant_edges, 1024 samples]
---
# Loop and branch analyses: light loops, counted loops and jump threading

**In one paragraph:** Three proofs the translator runs on a console program's control flow before lowering it. **`own_bits.rs`** handles the game's "scalarised" light loops (OR every lane's light mask across the wave, then walk the set bits together): when a console wave of 64 is split into two PC waves of 32, each half can use its own OR instead of exchanging with the other half, if and only if the code really just loops over bits; this file proves that. **`counted.rs`** finds loops that count from a constant to a constant, so the lowering does not put its safety iteration limit on them (that limit had cut 1 024-sample pixel loops off at 128). **`threading.rs`** finds uniform if/else "diamonds" where one arm sets a flag that decides the next branch, so the lowering can jump straight to the right place.

## At a glance
| | |
|---|---|
| Job | Prove three control-flow patterns safe to lower more simply |
| Runs on | Translation threads, once per program form |
| Hot path? | No at translation; affects GPU correctness/speed of light loops and long sample loops |
| Depends on | [[larp-shader - wave and lane helpers (wave.rs, partial_wave_tests.rs, widen_tests.rs)]] (`wave::sections`), `crate::structure` (lane conditions), `crate::ir` (dominators) |
| Used by | [[larp-shader - lower]] |

## How it works

### own_bits.rs: wave ORs that only steer a loop over each lane's own bits
Pattern (`own_bits.rs:3-14`): `merged = WaveActiveBitOr(mask); while (merged) { bit = firstbitlow(merged); if (mask & (1<<bit)) body; merged ^= 1<<bit; }`. A thread only acts at its own bits, so any `merged` that contains its own bits gives the same result; the host wave's own OR is enough.
`find` (`own_bits.rs:745-774`) takes every whole-wave section whose result is `Shape::Active(Or, x, mask, 0)` and runs `Ctx::site` (`own_bits.rs:348-740`), which proves, refusing with a named reason (`own_bits.rs:50-59`):
- every running lane is one of the ORed lanes (`MASK`);
- the OR and its copies are read only by the loop's steps: empty test, `s_ff1_i32_b32` (lowest bit), `s_xor`/`s_andn2` removing the bit, the end test (`USED`, `SHAPE`); the bit is `1 << idx` (or `idx & 31`) (`own_bits.rs:491-505`);
- lanes test their own bit of the very value ORed (`v_and_b32 bit, x` then `v_cmp_ne ... 0`) (`TEST`, `own_bits.rs:600-622`);
- outside the body, a round has no side effects (`EFFECT`), no cross-lane step (`CROSS`), writes nothing read after the loop (`LEAVES`) and exits only on "no bits left" (`EXIT`) (`own_bits.rs:641-694`);
- no lane mask depending on the test is used outside its round (`STALE`, `own_bits.rs:696-738`).
Result `OwnBits { totals, alike }` (`own_bits.rs:63-69`): ORs a host wave may take over its own lanes, and VGPR values all lanes hold alike (so a first-lane read is the lane's own value). Otherwise the program falls back to "a wave reduction where not every lane runs" handling via emit's retries.

### counted.rs: loops that count to a literal
`Counted::passes` (`counted.rs:181-233`): header with exactly one back edge from a block ending in `s_cbranch_scc0/1`, SCC from `s_cmp_*`/`s_cmpk_*` (32-bit) of a counter with a constant; the counter is the header's phi plus a constant (through `s_add`/`s_sub`/`s_addk` and copies, so unrolled loops work, `plus`, `counted.rs:157-165`); the phi takes the same constant from every entry. It then simply simulates up to `FOLLOWED = 2^20` passes (`counted.rs:30`, `226-231`) and returns the pass count. Such loops skip `lower::LOOP_LIMIT` (`counted.rs:4-8`).

### threading.rs: jump threading for uniform diamonds
`constant_edges` (`threading.rs:27-148`): collects unguarded `v_mov_b32 v, constant`; for every join block that ends in a lane branch, contains only scalar ALU, `s_cbranch_*` and `v_cmp_*` (no memory or wave ops, `threading.rs:58-65`), has two predecessors forming a triangle or diamond from one fork whose branch condition is uniform (`threading.rs:66-94`): for each incoming edge, evaluates the join's branch condition using the constants that edge brings (`v_cmp_eq/ne` only, `threading.rs:104-136`). If decided, returns `(pred, join, target)` so the lowering can send that predecessor straight to the target. The comment explains the purpose: registers recycled on one arm then never reach the other successor through an SSA phi (`threading.rs:1-3`).

## File by file
- **`own_bits.rs`**: helper functions (`used`, `args`, `other`, `result`, `effect`), `Ctx` with dominators, natural loops, boolean implication, branch decoding, the `site` proof, and `find`. No tests.
- **`counted.rs`**: compare/step decoders, `Counted` with `source`, `plus`, `constant`, `passes`. No tests.
- **`threading.rs`**: `plain`, `immediate`, `constant_edges`. No tests.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `own_bits::find` | `own_bits.rs:745` | Proven per-wave ORs for light loops |
| `Ctx::site` | `own_bits.rs:348` | The proof for one OR |
| `OwnBits` | `own_bits.rs:63` | Result: totals and alike values |
| `Counted::passes` | `counted.rs:181` | Pass count of a constant-count loop |
| `FOLLOWED` | `counted.rs:30` | 2^20 max passes simulated |
| `threading::constant_edges` | `threading.rs:27` | Decided join edges |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `FOLLOWED` (constant) | 1 048 576 | Loops counting further keep the iteration limit | `counted.rs:30` |
| `lower::LOOP_LIMIT` (elsewhere) | (see lower note) | Safety limit skipped for counted loops | `counted.rs:5` |
None read here directly.

## Log messages
None. Refusal reasons from own_bits (`a wave OR used as data`, `a loop over a wave OR's bits of another shape`, ...) appear in translation-failure text when a program cannot be translated at all (**unsure** whether they reach launcher.log).

## Performance
- own_bits lets console wave64 light loops run as two independent host waves without a group-barrier exchange: important for lighting shaders on NVIDIA (wave32). Without it, those programs need a slower whole-wave form.
- counted.rs prevents wrong early exits (visual) and removes a per-iteration counter check from long sample loops (small GPU saving). The simulation loop can cost up to 2^20 iterations at translation for long counts (microseconds to ~ms). Fine.
- threading.rs removes a branch and reduces register pressure in uniform diamonds.
- own_bits `Ctx::new` recomputes `wave::sections` for every block (`own_bits.rs:220`) although `find` already computed them per block (`own_bits.rs:749`): duplicated work at translation, small.

## Risks, bugs and oddities
- `counted::passes` returns `None` (keeps the limit) for loops over 2^20 passes; correct but those loops still get the limit (low).
- threading.rs only evaluates `eq`/`ne` compares; other compares stop the proof (conservative, low).
- own_bits is long and proof-based; a missed case means a refusal, not wrong output (by design).

## How it could be improved
1. **[maintainability]** Reuse the sections computed in `find` inside `Ctx` (`own_bits.rs:220`, `749`). Impact low, effort small.
2. **[low-end]** Extend threading to `lt/gt` compares and to scalar `s_cmp` conditions, removing more branches in uniform code. Impact low, effort small-medium.
3. **[stutter]** Compute `counted` pass counts in closed form (arithmetic) instead of simulating up to 2^20 passes. Impact low, effort small.

## Related
- [[larp-shader - lower]]
- [[larp-shader - wave and lane helpers (wave.rs, partial_wave_tests.rs, widen_tests.rs)]]
- [[larp-shader - structure]]
