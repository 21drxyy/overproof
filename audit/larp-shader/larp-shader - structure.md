---
crate: larp-shader
files:
  - crates/larp-shader/src/structure.rs (1892 lines)
lines: 1892
tags: [audit, audit/larp-shader, topic/shader-translation, topic/control-flow]
aliases: [structurisation, structurization, lane masks, EXEC guards, per-lane booleans, BDD, binary decision diagram, Bools, Structured, structure_wide, wide branches, live quads, QuadLive, whole quad mode, s_wqm, kill, helper lanes, lane conditions too large, lane conditions do not settle, LARP_NO_LIVE_QUADS]
---
# Structurisation: from "wave with an EXEC mask" to "one lane's view" (structure.rs)

**In one paragraph:** The console GPU runs 32 or 64 threads ("lanes") together and switches lanes on and off with a bit mask called EXEC; its code branches on things like "is any lane still active?". A PC shader (DXIL/HLSL) is instead written as if for **one** thread, with ordinary `if`s. This module translates the first view into the second: every lane mask becomes a per-lane true/false value, every "if no lane wants this, jump" becomes "if *this* lane does not want this, jump", and for every vector instruction it tries to **prove** that the lane would have been active there anyway. Where the proof fails, the instruction keeps a **guard** (an extra per-lane `if` around it). Fewer guards means simpler, faster PC shaders. The proofs are done with a compact logic structure (a reduced ordered binary decision diagram, "BDD") over "atoms" such as "this lane's bit of that compare result".

## At a glance
| | |
|---|---|
| Job | `ir::Program` -> `Structured`: per-lane branch conditions, per-instruction EXEC guards, what holds on block entry, mask meanings, plus data for wide (whole-wave) branches, pixel kills and stripped-form marks |
| Runs on | Shader translation workers; once per translation attempt and again for each retry form (`structure`, `structure_wide`) |
| Hot path? | No for frames. It is the most CPU- and memory-hungry analysis of first-time translation (BDDs up to 2 million nodes). |
| Depends on | [[larp-shader - ir]], [[larp-shader - gfx10]] (`Fields`, `Operand`), `larp-tracy` zone "shader: structurise" (`structure.rs:762`) |
| Used by | [[larp-shader - resource]] (`Bools::meet`, `reach`, `guards`, `exits`, `masks`), the emitter and lowering ([[larp-shader - emit (mod)]], [[larp-shader - lower 07 (cross-lane, guards and LDS)]], [[larp-shader - lower 12 (exports, control flow and phis)]]) |

Words used below:
- **Lane mask**: a 32- or 64-bit register value with one bit per lane (EXEC, VCC, compare results, saved copies).
- **Guard**: per-lane condition kept around an instruction because the pass could not prove the lane is active there.
- **BDD**: a canonical graph for a true/false function; two equal functions are the same node, so "is A implied by B" is cheap.
- **Atom**: a basic unknown the BDD talks about (`Atom`, `structure.rs:43-70`).
- **Reach**: what is known to hold for every lane entering a block.

## How it works

### 1. Atoms and the BDD engine (`Bools`)
Atoms (`structure.rs:44-70`): `Lane(v)` (this lane's bit of a compare/carry result), `Uniform(v)` (an SCC value, same for all lanes), `Phi(v)` (a mask joined at a block entry), `Quad(v)` (`s_wqm`: some lane of my 2x2 quad has the bit), `QuadLive(v)` (pixel kill, see 6), `Opaque(lo, hi)` (a mask the pass cannot see into: loaded, built from scalars...), `Constant(bits)`.

`Bools` (`structure.rs:86-584`) is a hand-written BDD package: node table with an intrusive hash chain and power-of-two buckets (`mk`, `structure.rs:303-331`; `grow_buckets`, `285-301`), a direct-mapped CUDD-style `ite` cache (`ite`, `341-365`; 2,048 slots growing to 524,288 = 8 MiB, `150-151`), `and`/`or`/`not`/`xor`/`implies` (`367-485`), quantification (`forget`, `forget_where`, `489-566`), substitution (`restrict`, `compose`, `508-546`), simplification under a known condition (`given`, `569-583`). A fast FxHash hasher replaces SipHash because "SipHash dominated run time" (`structure.rs:103-133`).

Limits: at most 2^21 nodes (`MAX_NODES`, `structure.rs:136`); past that `overflow` is set, every later result is wrong and the caller fails with "lane conditions too large" (`317-321`, `1852-1855`).

`meet(conditions)` (`structure.rs:384-480`) asks "can some lane satisfy all of these at once?" by case-splitting on the top variable. It gives up after 65,536 splits (`MAX_MEET`, `138`) and then answers **yes** (the safe answer: "maybe possible"). `Meets` (`142-147`) remembers condition sets proven impossible (up to 262,144, `MAX_MEETS`, `140`) so repeated questions from [[larp-shader - resource]] are free.

`Reordered` (`structure.rs:586-641`) copies a result into a table with the opposite variable order before lowering, so a nested guard becomes "parent guard plus one test" instead of repeating the parent's whole test tree in the generated code. Diagnostics builds import each result back and assert it is the same function (`625-633`).

### 2. The main loop (`structure_wide`, `structure.rs:761-784`)
`structure(p)` = `structure_wide(p, {})` (`749-751`). Steps:
1. `Lanes::new` (`877-929`): RPO order, check the graph is reducible (`check_reducible`, `1859-1867`; error "irreducible control flow"), predecessor edges, definitions of values and phis, and the pixel kill sources (section 6).
2. Repeat until stable: `masks_in_order` -> `paths` -> `check_joins`; if some joined masks were assumed wrong or turned out to derive from EXEC, record them and start over with a cleared table (`reset`, `931-947`; `770-783`). Then `finish`.

### 3. Mask meanings block by block (`masks_in_order`, `structure.rs:951-1011`)
In RPO order: the entry EXEC is "all lanes" (`954-962`); a block's first-entry condition is the OR of its forward edges narrowed by the predecessors' branch conditions (`966-975`, `edge` `1014-1027`). Then each instruction:
- **Scalar mask operations** (`sop`, `1465-1539`; `step`, `1605-1687`): `s_and/or/xor/andn2/orn2/andn1/orn1/nand/nor/xnor` (`combine`, `1566-1602`), `s_not`, `s_mov`, `s_wqm` (adds a `Quad` atom), `s_cselect` (if-then-else on a `Uniform` SCC atom, or the false side when SCC is provably clear after a `do {...} while (EXEC)` loop, `clear_after_loop` `1546-1564`), and `*_saveexec` / `*_wrexec` (new EXEC and the saved old one). SCC of a mask operation is recorded as "this lane's bit" for branches (`1633-1635`); `s_cmp_eq/lg_u64` of two masks gives "no lane differs" (`1647-1669`); `s_bcnt1` of a uniform mask likewise (`1670-1686`).
- **Vector compares** (`1688-1731`): a compare or carry writes `Lane(v) AND EXEC` (`1690-1696`); `v_cmpx` writes it to EXEC.
- **Joins** of masks at block entries (`join`, `1368-1434`): if every forward edge brings the same mask, that mask; if every lane arriving so far has the mask set (or clear), the constant true/false (to be re-checked once back edges are known, `check_joins` `1031-1084`); otherwise a `Phi` atom.
- Branch conditions per block (`branch`, `1758-1793`): `execz` = NOT exec, `execnz` = exec, `vccz/vccnz` from VCC AND exec, `scc0/scc1` from the recorded SCC meaning or a `Uniform` atom. `wave_kind` records whether the console takes the branch when *any* lane's condition holds or when *every* lane's does (`1743-1756`).
- A block ending in a left-out `s_cbranch_execz` mark (see [[larp-shader - ir]] stripped forms) records the lane's own "I would have left" condition (`1001-1008`).

### 4. Path conditions (`paths`, `structure.rs:1797-1850`)
A fixpoint over blocks: each block's reach is the OR over incoming edges of (predecessor reach AND edge condition). On a back edge (into a loop header), atoms born inside the loop are existentially forgotten (`forget`) because the loop redefines them (`1821-1826`). Changed-stamps skip unchanged blocks. At most 256 rounds (`MAX_ROUNDS`, `875`); otherwise "lane conditions do not settle" (`1845-1848`).

### 5. Producing the result (`finish`, `structure.rs:1086-1291`)
- **Guards** (`1121-1145`): for each vector instruction, if the block's reach implies EXEC there, no guard (`None`); else the EXEC condition simplified under the reach (`given`). Scalar instructions never get guards.
- **Lane exits** (`1146-1165`): per-lane branch conditions, simplified under the reach.
- **Mask exports** (`1169-1182`): masks by low dword; a low dword seen with two different high dwords is dropped so the lowering refuses it instead of using the wrong upper 32 lanes.
- **Stripped-form marks** (`1186-1260`): for each left-out branch region, which instructions might run with lanes that were *not* active at the branch (`revived`) and which regions may hand on EXEC with extra lanes (`leaks`). The lowering uses these to keep a wave the console would have skipped from doing work.
- `Structured` (`659-707`) carries `bools`, `exits`, `guards`, `reach`, `masks`, `paired_masks`, `highs`, `active`, `phi_masks`, `wide`, `wave_any`, `scc_some`, `left`, `revived`, `leaks`.

### 6. Pixel kills and "live quads"
In a pixel shader, a `discard` clears lanes from the live mask; the console then continues in whole-quad mode (`s_wqm`), so a killed lane whose 2x2 quad still has a live lane keeps running (its values are read by derivatives and quad swizzles) (`structure.rs:19-25`, `719-734`). `live_quad_sources` finds the masks `s_wqm` reads; a kill's SCC branch then uses a `QuadLive` atom ("no lane of my quad is live") instead of the lane's own bit (`1636-1644`, `1779`). `without_live_quads` turns this off for a program whose live-quad form does not translate (`736-746`; thread-local, restored on panic; test `structure.rs:1869-1892`). The fallback decision is in `emit::translate_built` (`crates/larp-shader/src/emit/mod.rs:786-811`), which also reads `LARP_KILLS_GO_ON` / `no_live_quads`.

### 7. Wide branches (`structure_wide`)
For a console wave of 64 run as two host waves of 32 that must meet at a group barrier inside a branch, selected branches are kept as **one decision for the whole wave** (`structure.rs:753-760`). For those blocks the edge says nothing about the lane's own bit (`1015-1018`), so EXEC stays a guard on every vector instruction behind them, exactly as on the console.

## File by file
- **`structure.rs`** - the BDD package (`Bools`, `Meets`, `Reordered`), the atoms, the per-lane form (`Structured`, `LaneExit`), the analysis (`Lanes`: masks, joins, paths, finish), pixel live-quad handling, and one unwind test.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `Bool`, `Atom`, `Bools` | `structure.rs:34-584` | Per-lane booleans as BDD nodes |
| `Bools::meet`, `meet_seen`, `Meets` | `structure.rs:384-480`, `142-147` | "Can some lane satisfy these?" with memo |
| `Reordered` | `structure.rs:599-641` | Variable order for lowering |
| `LaneExit`, `Structured` | `structure.rs:643-717` | The result |
| `live_quad_sources`, `without_live_quads` | `structure.rs:726-746` | Pixel kill / whole-quad mode |
| `structure`, `structure_wide` | `structure.rs:749-784` | Entry points |
| `Lanes::masks_in_order`, `join`, `check_joins`, `paths`, `finish` | `structure.rs:951-1849` | The analysis |
| `Lanes::sop`, `step`, `branch`, `wave_kind` | `structure.rs:1465-1793` | Meaning of mask instructions and branches |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| none (environment) | | No environment variable read in this file. Live-quad behaviour is chosen by the emitter (`LARP_NO_LIVE_QUADS`, `LARP_KILLS_GO_ON`, see [[larp-shader - emit (mod)]]). | |
| `MAX_NODES` | 2,097,152 nodes | BDD size cap; above: "lane conditions too large" | `structure.rs:136` |
| `MAX_MEET` | 65,536 splits | `meet` gives up (answers "possible") | `structure.rs:138` |
| `MAX_MEETS` | 262,144 sets | Memo cap of impossible condition sets | `structure.rs:140` |
| `ITE_INIT_LEN` / `ITE_MAX_LEN` | 2,048 / 524,288 slots | `ite` cache size | `structure.rs:150-151` |
| `MAX_ROUNDS` | 256 | Path fixpoint rounds | `structure.rs:875` |

## Log messages
No direct logging; a profiler zone "shader: structurise" (Tracy). Failures surface in larp-gpu's `shader: does not translate, its pipelines' draws are dropped` (`crates/larp-gpu/src/pipeline.rs:392-397`) and in `killed lanes: leave at the kill in this program, which does not translate with them going on with their quad` (`pipeline.rs:399-405`):
| Text | Meaning |
|---|---|
| `GFX10 code at 0x0: lane conditions too large` | BDD exceeded 2M nodes |
| `GFX10 code at 0x0: lane conditions do not settle` | Path fixpoint did not converge in 256 rounds |
| `GFX10 code at 0x..: irreducible control flow is not supported` | Reducibility check failed |

## Performance
- **Memory per structurisation** (worst case): node table 2M x 12 bytes + chain 2M x 4 bytes = 32 MiB, buckets up to 8 MiB, `ite` cache 8 MiB, plus `Reordered` copies and `Meets`. Up to ~50 MiB per worker thread, freed afterwards. With several pipeline workers on a 6-core CPU that is a few hundred MB of short-lived RAM: harmless with 64 GB.
- `Bools::new` allocates fresh tables every call (`170-184`), and each retry form structurises again.
- The Fx hasher's `write` mixes **byte by byte** (`structure.rs:116-120`). `Meets::none` keys are `Box<[u32]>`; Rust hashes integer slices as raw bytes, so each key costs 4 mix steps per dword instead of 1. Small but in the inner loop of `meet`. Confidence: medium.
- `given` calls `implies` twice per variable of the function (`569-583`); results are cached per (guard, reach) pair (`1120`, `1146`).
- **GPU side**: every guard this pass cannot remove becomes an `if` in the PC shader. On an RTX 2070 that is mostly a little extra branching, but in hot pixel/compute shaders it adds up; better proofs mean slightly faster shaders.

## Risks, bugs and oddities
1. **`meet` answers "possible" when its budget runs out** (`structure.rs:443-446`). That is safe for correctness (it keeps guards and refuses risky descriptor forms) but silently makes code slower or makes [[larp-shader - resource]] refuse a descriptor ("does not translate") in very large programs. Confidence: high on the behaviour.
2. **Overflow is checked only at certain points** (`774`, `838`, `1166`, `1261`): between, results computed after overflow are wrong (by design they are discarded). OK, but any new code using `Bools` must check `overflowed()`. Confidence: medium (maintainability).
3. **Restarts from scratch** on every wrong join (`780-782`); many wrong joins mean many full passes. Bounded by the number of phis. Confidence: medium (cost only).
4. Masks with a low dword seen with two high dwords are dropped (`1169-1182`) and the lowering then refuses what reads them: a source of "does not translate". Confidence: medium.

## How it could be improved
1. **Reuse the BDD tables across translations on a worker** (thread-local `Bools` with `clear()`, which already exists, `186-199`) instead of allocating up to ~50 MB per attempt. **[stutter]** Impact: low-medium. Effort: small.
2. **Hash 8 bytes at a time in `Fx::write`** (or hash `Box<[u32]>` keys with `write_u32` per element). **[stutter]** Impact: low. Effort: small.
3. **Spend more `meet` budget only where it removes a guard in a hot shader**: when a guard survives because the budget ran out, retry once with a larger budget, or log the count per program. Fewer guards = less GPU branching. **[low-end]** Impact: low-medium. Effort: small.
4. **Incremental re-check instead of full restart** after `check_joins` finds wrong joins (`770-783`). **[stutter]** Impact: low-medium on big programs. Effort: large.
5. **Report how many vector instructions keep a guard** per program (diagnostics) to find the shaders where better proofs would pay off on a GPU-limited PC. **[low-end] [maintainability]** Impact: medium. Effort: small.

## Related
- [[larp-shader - crate overview]]
- [[larp-shader - ir]]
- [[larp-shader - resource]]
- [[larp-shader - emit (mod)]]
- [[larp-shader - lower 07 (cross-lane, guards and LDS)]]
- [[larp-shader - lower 12 (exports, control flow and phis)]]
