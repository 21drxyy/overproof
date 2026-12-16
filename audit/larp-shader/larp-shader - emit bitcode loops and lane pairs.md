---
crate: larp-shader
files:
  - crates/larp-shader/src/emit/bitcode/loops.rs (860 lines)
  - crates/larp-shader/src/emit/bitcode/pairs.rs (1195 lines)
  - crates/larp-shader/src/emit/buffer_tests.rs (382 lines)
lines: 2437
tags: [audit, audit/larp-shader, topic/wave64, topic/lane-pairs, topic/linux-proton, topic/loops]
aliases: [lane pairs, pair_lanes, two console lanes per thread, wave64 on wave32, LARP_LOOP_SHAPE, LARP_LOOP_SHAPE_OFF, LARP_LOOP_SHAPE_DEMOTE, DXC loop shape, vkd3d-proton loops, dxil-spirv, LarpCity 6131]
---
# Lane pairs (wave64 programs on 32-lane GPUs) and DXC-shaped loops

**In one paragraph:** two rewrites of the finished DXIL module. **Lane pairs** (`pairs.rs`) solve the biggest problem of running Xbox compute shaders on NVIDIA: the console runs a "wave" of 64 threads in lock step, an NVIDIA GPU only 32. Instead of splitting a console wave into two 32-thread halves that must constantly swap data through shared memory and wait for each other (group barriers), lane pairs make **each GPU thread do the work of two console threads** (console lanes *n* and *n + 32*). One 32-thread host wave then *is* the whole console wave, so "is any lane set", "sum over the wave", "value of the first lane" are computed inside one wave with no waiting. **Loop shaping** (`loops.rs`) is only for Linux/Proton: it rewrites loops into the shape Microsoft's compiler produces, because vkd3d-proton's DXIL-to-SPIR-V converter mishandles other shapes. `buffer_tests.rs` checks that the translator picks lane pairs exactly when the split form would race.

## At a glance
| | |
|---|---|
| Job | `Module::pair_lanes`: rewrite a 64-lane-wave module for 32-lane hosts, two console lanes per thread. `Module::shape_loops`: one return, one latch, one exit per loop |
| Runs on | Translation threads, per emitted form (lane pairs only for programs that choose that form) |
| Hot path? | No (translation). The chosen form affects GPU cost every frame |
| Depends on | [[larp-shader - emit bitcode (DXIL module writer)]], [[larp-shader - emit bitcode optimiser (opt.rs)]] (`effect`, `map_operands`) |
| Used by | [[larp-shader - shader]] (`Shader::pair_lanes`, `shader.rs:526-543`; `shape_loops` at `shader.rs:1528`), [[larp-shader - lower]] (`lower.rs:4986`), [[larp-shader - emit (translation entry and form selection)]] (`lane_pairs`) |

## How it works

### Lane pairs (`pairs.rs`)
Background in the module notes (`pairs.rs:1-39`). The input must be the program "as the console runs it", with every branch on a lane mask taken by the whole wave (built with `structure_wide`, see `mod.rs:1789-1800`), so the only per-lane branches left are small `if`s around guarded instructions.

`pair_lanes(counter)` (`pairs.rs:202-507`):
1. **Group memory rule** (`pairs.rs:204-208`): with a `counter` (thread group of several console waves) no group memory except the counter dword and no barriers are allowed (`MEMORY`). Without one (group = one console wave = one host wave) group memory and barriers are carried.
2. **Post-dominators** via a reversed graph (`pairs.rs:209-223`; `idoms` at `pairs.rs:89-155`).
3. **Fixpoint of "varying" values and per-lane regions** (`pairs.rs:225-314`): a value varies if it depends on the lane index, thread id, a prefix op, a varying operand, or has a side effect; reductions and ballots are uniform. Each branch on a varying condition must form a single-entry, single-join region (else `LEAVES`, `LOOPS`, `ENTERED`, `JOINED`).
4. **What cannot be carried** (`pairs.rs:316-422`): writes to non-group memory (`OTHER_MEMORY` – both lanes would write the thread's one variable), a waiting barrier inside a per-lane region (`WAIT_IN_REGION`), a region that both reads and writes group memory with different instructions (`ORDER_IN_REGION` – the region runs once per lane in sequence, so lane A's read would come before lane B's write), unknown wave ops (`NOT_KNOWN`), wave ops inside a region (`IN_REGION`), products in reductions (`REDUCTION`), a ballot used other than by its dwords (`BALLOT_USE`).
5. **Prologue** (`pairs.rs:424-466`): lane A = `WaveGetLaneIndex`, lane B = A + 32. With a counter, waves number themselves: zero the dword, barrier, first lane adds 64 atomically, `WaveReadLaneFirst` gives the base (a GPU need not give a wave consecutive thread ids, `pairs.rs:192-197`).
6. **Rewrite** (`Pairing::block`, `region`, `inst`, `wave_op`, `pairs.rs:650-935`): uniform effect-free instructions run once; others twice (once per lane). A per-lane region is cloned: run for lane A, joined in a new block, then branch for lane B into the copy. Wave operations become 64-lane equivalents:
   - ballot: lane-A ballot (dword 0) and lane-B ballot (dword 1)
   - any/all: OR/AND of both lanes' conditions first
   - read-first: lane A's value
   - read-at-lane: read both halves at `lane & 31`, select by `lane < 32`
   - sum/min/max/and/or/xor: reduce each half, combine
   - prefix sum: lane B gets the total of all A lanes plus its own prefix
7. `well_formed` (`pairs.rs:571-636`) checks dominance and phi correctness of the result; a failure is `MALFORMED`, so a bad rewrite is never written out.

### DXC loop shapes (`loops.rs`), Linux/Proton only
Enabled only by `LARP_LOOP_SHAPE=1` (`loops.rs:31-34`). `shape_loops_now` (`loops.rs:236-308`):
1. `local_geps` – recompute address calculations in each using block so no pointer needs a phi (`loops.rs:395-459`).
2. `one_return` if there are several returns or a loop left only by returning (`loops.rs:244-265`, `loops.rs:463-486`).
3. `split_exit_tails` – duplicate small "discard and finish" blocks reached from 2-4 places (`loops.rs:497-557`).
4. Repeat, innermost loop first, one change per round: `one_latch` for loops with several back edges or do-while latches (`loops.rs:560-596`); else `one_exit` (route all exits through one block with a `sel` phi and a branch chain, carrying escaping values through phis, `loops.rs:668-859`) or `join_latch_exits` (`loops.rs:601-664`). Bounded by `4 * blocks + 16` rounds (`loops.rs:269`).
5. Optional `demote_phis` (`LARP_LOOP_SHAPE_DEMOTE=1`): every scalar phi becomes a private variable (`loops.rs:304-306`, `loops.rs:316-389`).

`LARP_LOOP_SHAPE_OFF` can skip the `join` and `do-while` rules (`loops.rs:42-53`). On Windows (the owner's setup) none of this runs.

### Selection tests (`buffer_tests.rs`)
Synthetic wave64 compute programs (adapted from LarpCity #6131) run through the real lowering on a simulated 32-lane host (`lower::TEST_HOST_WAVE32`), checking whether `emit` chose the split form or lane pairs, and validating the DXIL with `dxil.dll` when available (`buffer_tests.rs:75-83`).

## File by file
**`bitcode/loops.rs`** – `Graph` (successors, predecessors, RPO, dominators, `loops.rs:55-174`), natural `Loop` discovery innermost-first (`loops.rs:177-224`) and the loop-shape rewrites above. No tests in this file.

**`bitcode/pairs.rs`** – `pair_lanes` and `Pairing`; refusal constants (`pairs.rs:73-85`); `dx.op` codes it understands (`pairs.rs:48-71`); `dx_code` helper also used by `bitcode.rs` (`pairs.rs:180-187`). Tests (`pairs.rs:937-1195`): one console wave keeps its group memory with one store/load per lane; barriers of a one-wave group keep their mode; a waiting barrier in a per-lane branch is refused (a pure fence is fine); read+write of group memory in a per-lane branch is refused (two writes, one atomic, or two atomics on a byte are fine); writes to non-group memory refused; group memory with several console waves refused.

**`buffer_tests.rs`** – `compute()` builds a one-wave program around a body of raw GFX10 words (`buffer_tests.rs:20-73`). Tests: a divergent slot-ring loop with LDS (from program `ae0deeafe219c15c`) takes lane pairs; straight-line LDS keeps two host waves; a lane-count loop and a loop with an explicit `s_barrier` take lane pairs; `refused_pairing_fails_on_wave32_but_preserves_the_wave64_retry` (refusal text contains hash, "loop", "32-lane", the reason); masked peer exchanges keep LDS; **two returning LDS counter atomics** (as in CS_Visibility `369cbe906ea72764`) take lane pairs because two 32-lane halves can interleave differently; a single returning atomic keeps two host waves.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `Module::pair_lanes` | `pairs.rs:202-507` | Lane-pair rewrite |
| `Pairing::wave_op` | `pairs.rs:830-934` | 64-lane wave ops from two 32-lane halves in one thread |
| `Pairing::region` | `pairs.rs:693-772` | Run a per-lane region twice |
| `Module::well_formed` | `pairs.rs:571-636` | Self-check of the rewrite |
| `Module::shape_loops` | `loops.rs:229-234` | Loop shaping (if enabled) |
| `one_exit`, `one_latch`, `join_latch_exits` | `loops.rs:560-859` | The loop rules |
| `demote_phis` | `loops.rs:316-389` | Phis to memory |
| `check_selection` | `buffer_tests.rs:94-129` | Test helper: split vs. paired |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `LARP_LOOP_SHAPE` | off | `1`: DXC-shaped loops (for vkd3d-proton) | `loops.rs:33` |
| `LARP_LOOP_SHAPE_OFF` | empty | Comma list of rules to skip: `join`, `do-while` | `loops.rs:45` |
| `LARP_LOOP_SHAPE_DEMOTE` | off | `1`: turn phis into private variables | `loops.rs:304` |
| `LARP_DXIL` | Windows SDK `dxil.dll` | Validator for tests | `buffer_tests.rs:80` (and `validator.rs`) |
| loop-shape round bound | `4*blocks+16` | Safety bound | `loops.rs:269` |

## Log messages
The lane-pair refusal reasons become part of the `program <hash>: … lane pairs refused: <why>` error from [[larp-shader - emit (translation entry and form selection)]]: `lane pairs: a wave or thread operation the pairing does not know`, `… a wave operation inside a per-lane branch`, `… a lane leaving the program inside a per-lane branch`, `… a per-lane branch entered from elsewhere`, `… a per-lane branch joining other paths`, `… a per-lane loop`, `… thread-group memory`, `… a write to memory other than the thread group's`, `… a group barrier inside a per-lane branch`, `… a per-lane branch that reads and writes group memory`, `… a ballot read other than by its dwords`, `… a wave reduction the pairing does not combine`, `… the paired module is not well formed` (`pairs.rs:73-85`).

## Performance
- **GPU (important for the RTX 2070):** lane pairs remove the per-exchange group barriers and LDS round trips of the split form. Cost: half as many threads, each doing roughly twice the arithmetic and holding two lanes' registers, which can lower occupancy (fewer waves resident to hide memory latency). For barrier-heavy shaders (tiled shadows: 144 barriers a pass down to 1, see [[larp-shader - emit by_hash (per-shader fixes)]]) it is a clear win.
- A per-lane region is duplicated, so code size grows (more instruction cache pressure) in programs with many guarded stores.
- `loops.rs` adds a few branches per loop on Linux only.
- `LARP_LOOP_SHAPE_DEMOTE` is read with `std::env::var` on every call, not cached (`loops.rs:304`); negligible.

## Risks, bugs and oddities
- Float reductions and prefix sums are computed in a different order (half + half) than on the console, so results can differ in the last bits (`pairs.rs:889-929`). Low impact, high confidence.
- `wave_op` for `WAVE_PREFIX_OP` reads the sign argument from `args.get(3)` and errors if missing (`pairs.rs:925`); fine for DXIL's signature, fragile if an op form changes. Low.
- `loops.rs` uses `Vec::contains` searches in nested loops (`loops.rs:338-345`, `loops.rs:676-683`): quadratic but only on Linux and small graphs.
- The `group_memory_in_a_group_of_several_console_waves_is_refused` test expects a refusal text (`pairs.rs:1154`) produced by the `Shader` wrapper, not by `pair_lanes` itself; the two refusal paths must stay in sync. Maintainability, low.

## How it could be improved
1. **Let lane pairs carry more programs**: today a group of several console waves may not use group memory at all (`pairs.rs:204-208`, `336`, `361`). Allowing LDS + barriers when every host wave of the group reaches each barrier (barriers outside per-lane regions) would let multi-wave compute (light culling, tile classification) use lane pairs instead of barrier-heavy split forms. **[low-end]** Impact medium-high on GPU-limited compute passes, effort large.
2. **Support product reductions and `WaveActiveCountBits`/`WavePrefixCountBits`** (`pairs.rs:365-366`, `384-391`): currently refused, forcing a slower form. **[low-end]** Impact low-medium, effort small.
3. **Occupancy-aware choice**: when lane pairs and a cheap split form both work, compare register count (from the driver or a static estimate) before choosing, since doubled registers can hurt a 2070. **[low-end]** Impact unknown (needs measurement), effort medium.
4. **Make `buffer_tests` cover NVIDIA-specific refusal cases with real program dumps** from the owner's runs. **[stability]** Impact low, effort small.

## Related
- [[larp-shader - emit (translation entry and form selection)]]
- [[larp-shader - emit bitcode (DXIL module writer)]]
- [[larp-shader - emit by_hash (per-shader fixes)]] (`Rule::LanePairs` table)
- [[larp-shader - lower]]
- [[larp-shader - shader]]
