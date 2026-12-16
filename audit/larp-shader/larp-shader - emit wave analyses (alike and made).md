---
crate: larp-shader
files:
  - crates/larp-shader/src/emit/alike.rs (648 lines)
  - crates/larp-shader/src/emit/made.rs (609 lines)
lines: 1257
tags: [audit, audit/larp-shader, topic/wave64, topic/uniformity-analysis, topic/group-barriers]
aliases: [alike, made, wave uniform analysis, first lane read, v_readfirstlane, values made of scalars, branches_around, half wave exchange avoidance, WaveWideMade, ALIKE list]
---
# Wave analyses: what all 64 lanes share ("alike") and values made only of scalars ("made")

**In one paragraph:** when a 64-thread console wave runs as two 32-thread halves on an NVIDIA card, every value the console treats as "one per wave" (a scalar register, the result of `v_readfirstlane`) has to be agreed between the halves, normally by writing it to shared memory and meeting at **group barriers** (all threads of the group stop until everyone arrives). Barriers are expensive and can only be placed where both halves are guaranteed to arrive. These two analyses prove, statically, when that exchange is **not needed**: `alike.rs` finds values that are already identical in all 64 lanes and blocks the whole wave reaches together; `made.rs` finds first-lane reads of values computed only from scalars, which every thread can compute for itself. Fewer exchanges = fewer barriers = less GPU time and fewer hang risks.

## At a glance
| | |
|---|---|
| Job | Static proofs over the console program (IR + structurisation) used by the lowering to skip half-wave exchanges and to decide which branches to widen |
| Runs on | Translation threads, inside `lower::lower` for wave64 compute programs on 32-lane hosts |
| Hot path? | No (translation time) |
| Depends on | [[larp-shader - structure]] (`Structured`, `Bool`, masks, guards), [[larp-shader - ir]], [[larp-shader - emit wave sections (wave.rs)]] (`wave::sections`) |
| Used by | [[larp-shader - lower]]: `alike::find` at `lower.rs:1996`, `3767`, `4003`; `made::find` at `lower.rs:3992` |

## How it works

### `alike.rs`: alike values and together blocks
Explained in its notes (`alike.rs:1-31`). Two linked questions are solved together as a **greatest fixed point** (`find`, `alike.rs:260-472`): start assuming *everything* is alike and the wave always stays together, then repeatedly strike what a rule cannot justify until nothing changes. This is sound because every rule only relies on earlier facts in the wave's execution.
- **Loops** are found first (`alike.rs:288-307`) and, for each join block, the blocks between it and its dominator (`between`, `alike.rs:311-339`).
- Initial alike set: the wave's scalar inputs (not thread ids), reached phis, and every written value except lane masks and EXEC (`alike.rs:341-369`).
- Each round recomputes `together` (a branch block whose condition is alike, or which the structuriser made wave-wide), `left_together` per loop, and `all` (blocks every lane runs) (`alike.rs:382-405`). Then strikes join values whose lanes may arrive by different edges (`alike.rs:410-434`) and instruction results that fail `rule` (`alike.rs:435-463`).
- **`rule`** (`alike.rs:477-582`): scalar ops alike if inputs are; SCC of a mask op alike only where the wave stands together; `v_readfirstlane` of an alike value is the lane's own; `v_readlane` only where all lanes run; VALU ops alike if operands (and lane-mask operands, accumulators, guards) are; buffer/image loads at alike addresses alike.
- **`alike_nowhere`** (`alike.rs:586-625`): DPP/SDWA, `v_mbcnt`, `v_cmpx`, interpolation, `movrel`, swaps, lane ops, reads of EXEC, non-load buffer ops, and image ops other than a fixed list of explicit-LOD samples/loads.
- `holds(v, at)` adds a loop-round check (`one_round`, `alike.rs:70-81`).
- **`branches_around`** (`alike.rs:92-132`) tells `widen` which per-lane branches to make wave-wide: those whose regions contain a block that needs both halves, and, through `makers` (`alike.rs:143-254`), those around where a non-alike scalar that a branch depends on is produced.

Used only for programs listed in `by_hash::ALIKE` for the `branches_around` path (`lower.rs:1995-1996`), but `find` is also called in other lowering paths (`lower.rs:3767`, `4003`) and, per its notes, to drop redundant first-lane reads when a compute wave runs natively (`alike.rs:31`).

### `made.rs`: first-lane reads of scalar-made values
Explained in its notes (`made.rs:1-39`). The console compiler often does wave-uniform float maths in vector registers (normalise a light direction, a reciprocal) and reads it back with `v_readfirstlane`. Every lane in EXEC holds the same result, a function of scalars only, so **every host thread can recompute it**, whether its own lane is active or not. Otherwise the lowering makes the halves meet twice per read (four barriers), and such reads sit inside loops over lights.
- `kind` (`made.rs:80-123`) accepts plain VALU instructions writing one VGPR dword (no DPP/SDWA/lane ops/carry/EXEC operands, not 16-bit partial writes, `partial` at `made.rs:126-137`), compares (`v_cmp_*` writing an SGPR), and `v_cndmask_b32` selects.
- `find` (`made.rs:316-539`) tags each candidate with the condition under which a lane holds the scalar-made value (`Tag::Every` or `Tag::When(guard)`), then shrinks the set to a fixed point: operands must themselves be scalar-made under the facts holding there; selects need their compare's answer to be wave-uniform; phis need every edge to agree (including the EXEC-join case for loops that narrow EXEC).
- Implication proofs use `implied` (`made.rs:237-312`) with bounded depth (`DEPTH = 6`) and steps (`STEPS = 256`, `made.rs:166-167`), unpacking joined lane masks via `copied_from` (`made.rs:183-220`) and refusing bits that may have been rewritten in a loop (`stale`).
- A read is served if a lane in EXEC ran the producing instruction and the console wave has a lane in EXEC there (no guard, or behind a wave-wide branch edge only taken with an active lane, `made.rs:505-525`), and `alike` (the local helper, `made.rs:552-609`) confirms no value in its cone was made under a per-lane branch and used outside it.
- Output `Made { needed, compares, reads }` (`made.rs:49-57`).

Used for `Rule::WaveWideMade` and `ConsoleBranches` programs ([[larp-shader - emit by_hash (per-shader fixes)]]), via `lower::with_made`.

## File by file
**`alike.rs`** – `Alike`, `find`, `rule`, `alike_nowhere`, `branches_around`, `makers`. One test (`alike.rs:627-648`): scalar maths moved through VGPRs and read back is alike; a value mixing in a per-lane input (`v0`) is not.

**`made.rs`** – `Made`, `Tag`, `Kind`, `kind`, `partial`, `operands` (includes accumulator destinations for `v_fmac`/`v_dot…c`), `select_mask`, `copied_from`, `implied`, `find`, `alike`. No tests in this file (unsure whether covered in `widen_tests.rs`).

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `Alike` | `alike.rs:47-66` | Result: alike values, together/all blocks, regions |
| `alike::find` | `alike.rs:260-472` | Greatest-fixed-point analysis |
| `Alike::holds` | `alike.rs:70-72` | Is `v` alike where read |
| `Alike::branches_around` | `alike.rs:92-132` | Branches to widen next |
| `rule`, `alike_nowhere` | `alike.rs:477-625` | Per-instruction rules |
| `Made` | `made.rs:49-57` | Values/compares/reads to serve without exchange |
| `made::find` | `made.rs:316-539` | Scalar-made fixed point |
| `implied` | `made.rs:237-312` | Bounded lane-mask implication prover |
| `partial` | `made.rs:126-137` | 16-bit partial writes (also used by lowering) |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `DEPTH` | 6 | Nested joins `implied` unpacks | `made.rs:166` |
| `STEPS` | 256 | Proof steps per question before "unknown" | `made.rs:167` |
| (env vars) | none | Enabled per program by [[larp-shader - emit by_hash (per-shader fixes)]] lists and rules | — |

## Log messages
None.

## Performance
- **GPU:** each avoided exchange removes a barrier pair and LDS traffic. `made` targets reads inside light loops (e.g. `ptfx_CS_lightAtlas_Sprite`, the deferred fallbacks, light clustering) where four barriers per read per loop iteration add up.
- **CPU:** both are fixed points over the whole program; `alike` re-scans every instruction each round until stable (worst case rounds ≈ number of values). `made` caches implication answers (`asked`, `made.rs:371-381`) and bounds each with `STEPS`. Usually fine; very large shaders (tens of thousands of instructions) may take noticeable time, unmeasured.

## Risks, bugs and oddities
- `alike::find` returns `None` with an indirect exit (`alike.rs:262`), falling back to plainer analyses (more barriers). Low.
- `implied` answers "not known" after 256 steps (`made.rs:248-251`), so complex programs silently get the slower exchange form. Correct but leaves speed on the table. Medium confidence.
- `made::find` ignores the `Err` from its `alike` helper silently (`made.rs:534`): no record of why a read was not served. Maintainability, low.
- These proofs are the correctness boundary for the wave64-on-wave32 forms: a wrong "alike" would let halves diverge (visual corruption in tiles, as the by-hash comments describe for other forms). High-stakes code with only one unit test in these files. Medium confidence that more tests are needed.

## How it could be improved
1. **Report statistics** (values proven alike, reads served by `made`, reads still exchanged) per program in a diagnostics log, so the owner can find GPU-heavy shaders that still exchange and target them. **[low-end] [maintainability]** Impact medium (guides tuning), effort small.
2. **Raise `STEPS`/`DEPTH` for programs on the `WaveWideMade` list only**, or make them adaptive, and measure how many more reads are served. **[low-end]** Impact low-medium, effort small.
3. **Enable `alike` for more one-wave programs by default** (today the `branches_around` use is per-hash, `lower.rs:1995`), after checking translations stay identical or only lose barriers. **[low-end]** Impact medium for compute-heavy frames, effort medium (needs a corpus diff).
4. **Add unit tests** built from raw GFX10 words (like `alike.rs:629-648`) for loop-carried and EXEC-join cases in `made.rs`. **[stability]** Impact low, effort small.

## Related
- [[larp-shader - emit (translation entry and form selection)]]
- [[larp-shader - emit by_hash (per-shader fixes)]]
- [[larp-shader - lower]]
- [[larp-shader - structure]]
- [[larp-shader - emit wave sections (wave.rs)]]
