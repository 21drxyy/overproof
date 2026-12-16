---
crate: larp-shader
files:
  - crates/larp-shader/src/emit/wave.rs (825 lines)
  - crates/larp-shader/src/emit/partial_wave_tests.rs (260 lines)
  - crates/larp-shader/src/emit/widen_tests.rs (199 lines)
lines: 1284
tags: [audit, audit/larp-shader, topic/waves, topic/shader-translation]
aliases: [whole-wave section, wave reduction, prefix sum, WaveActiveSum, WavePrefixSum, s_or_saveexec -1, DPP, v_permlanex16, v_readlane, buddies, balanced tree, half-float wave sum, decision 0003, widen retry, SCC join, lane pairs, LARP_PAIRED_SHADOWS]
---
# Whole-wave sections: translating the console's hand-expanded wave reductions

**In one paragraph:** A GPU runs threads in groups called **waves** (32 or 64 "lanes" that execute together). When the game's HLSL says "sum this value over the wave" or "running total up to my lane", the console compiler does not emit one instruction: it switches on *every* lane (even inactive ones, by `s_or_saveexec -1`), puts a neutral value in inactive lanes, and does a chain of lane-shuffling steps (DPP, `v_permlanex16`, `v_readlane`). A PC lane that is elsewhere in the program cannot take part in that, so `wave.rs` **simulates** the section symbolically on all console lanes and, for each value the section leaves, works out what it really is ("the sum over all lanes of x where mask", "the inclusive prefix minimum"...). The lowering then emits a single DXIL wave operation (`WaveActiveSum`, `WavePrefixSum`, etc.) over the host's active lanes. No instruction pattern is hard-coded; anything the simulation cannot model becomes "unknown" and the translation falls back elsewhere. The two test files check a tricky 16-bit wave sum from the game and the "widen" retry for scalar-condition joins.

## At a glance
| | |
|---|---|
| Job | Recognise whole-wave reductions/prefixes by symbolic simulation |
| Runs on | Shader translation threads, per block, once per translation |
| Hot path? | No (translation time). The result replaces long shuffle chains with one wave op on the GPU |
| Depends on | `crate::gfx10` (`Dpp`, `Fields`, `Operand`), `crate::ir`, `crate::resource::inline` |
| Used by | [[larp-shader - lower]] (calls `wave::sections` and lowers each `Shape`) |

## How it works

### Finding sections (`sections`, `wave.rs:149-188`)
A section starts at `s_or_saveexec_b32/b64` with source `-1` (inline constant 193) or `s_nand_saveexec` with `0` (constant 128), which make EXEC all lanes and save the old mask in an SGPR (`wave.rs:156-171`). It ends at the first later instruction that writes EXEC and reads that saved value (`wave.rs:176-179`). If there is no end, the scan of the block stops (`wave.rs:180-182`).

### Simulating (`simulate`, `wave.rs:271-668`)
Each lane's value is a `Sym` (`wave.rs:100-124`): `Unknown`, `K(constant)`, `Own(value)` (the lane's own pre-section value), `Uni(value)` (uniform), `Red{op, src, mask, ident, lanes}` ("op over these lanes of `mask ? src : ident`"), or `Red64F` (a 64-bit float sum split in two dwords).
- EXEC changes inside the section are followed only if they set constant lane sets (`s_mov`), as prefix sums do; anything else ends the simulation (`wave.rs:284-311`).
- `s_and` with the saved mask produces another "masked" SGPR (`wave.rs:313-318`); `s_mov_b32` tracks uniform values (`wave.rs:319-333`).
- `v_readlane_b32` with a constant lane copies that lane's symbol into a uniform (`wave.rs:368-387`).
- `v_add_f64` of two halves is followed for 64-bit float sums (`wave.rs:388-511`).
- DPP source fetches are modelled per lane by `dpp_lane` (`wave.rs:202-232`): quad permutes, row shifts right/left, row rotate, row mirror/half-mirror, row broadcast, row xor; bound-control and row/bank masks; only when EXEC is all lanes (`wave.rs:533-537`).
- `v_cndmask_b32 ident, own, masked` starts a one-lane `Red` (`wave.rs:567-587`); `v_permlanex16_b32` with constant selects models the cross-row swap (`wave.rs:588-609`); `v_sub_nc_u32` of a prefix minus the lane's own term gives an exclusive prefix (`wave.rs:610-647`); any associative op from `Op::of` (`wave.rs:40-58`: add u32/f32/f16, min/max u/i/f, or/and/xor) combines two `Red`s with the same source/mask/identity (`combine`, `wave.rs:234-269`). For counting ops (add, xor) lane sets must not overlap.
- **Half-float sums** (`Op::AddH`) are not associative (each add rounds to 16 bits), so they are only accepted if joined in the exact balanced tree the console uses, lanes 2k and 2k+1, then pairs of pairs (`buddies`, `wave.rs:83-96`).
- Instruction modifiers (abs/neg/clamp/omod/SDWA) make the result unknown (`wave.rs:367`, `558`).

### Result shapes (`shapes`, `per_lane`, `wave.rs:692-825`)
Each value whose lanes agree becomes a `Shape` (`wave.rs:128-139`): `K`, `Value`, `Masked` (the lane's own masked term), `Active(op…)` (reduction over all lanes), `ActiveF64`, or `Prefix(op…, inclusive)` (lane l holds lanes 0..l or 0..=l, lane 0 of an exclusive prefix holds the identity).

### Tests
- **`partial_wave_tests.rs`** (adapted from LarpCity #5459 / vodka-rdna #51): the game's wave sum of 16-bit floats from program `b22a16a178976e1b` at 0x19c-0x1e8 (`partial_wave_tests.rs:49-75`). Test 1 (`partial_wave_tests.rs:161-212`) checks with 2000 random lane masks that the lowering's method (each lane adds the partial sum of the first active lane of its partner's run) gives *bit-identical* results to the console's balanced tree. Test 2 (`partial_wave_tests.rs:217-260`) translates the sum with all lanes (uses `waveReadLaneAt`, no ballot) and behind a bound check (uses `waveActiveBallot`, `waveReadLaneAt`, `unaryBits`) on a 64-lane host.
- **`widen_tests.rs`**: the "widen" retry for an SCC (scalar condition "some lane is left") of a mask operation read after a per-lane skip (`widen_tests.rs:25-55`). In a group of one console wave the skip is taken wave-wide, barrier or not (`123-130`); several waves without a barrier: wave-wide (`134-140`); barrier after the join: wave-wide (`144-152`); barrier *inside* the skipped region in multi-wave groups: **refused** (`ShaderError::Unsupported`) rather than risk a barrier only some waves reach, which would hang (`158-167`). It validates the DXIL with `dxil.dll` when available (`widen_tests.rs:95-98`). Two rule-table tests check by-hash rules: local-shadow tile classifier `0x2620618869072a85` uses lane pairs (reversible via `LARP_PAIRED_SHADOWS=0`), screen-space trace `0xeb9a057a81d18c42` is wave-wide with the idle-LDS-read guard (VODKA #468) (`widen_tests.rs:172-185`); reflection prepasses keep wave exchange and guard idle reads (`widen_tests.rs:187-199`).

## File by file
- **`wave.rs`**: `Op`, `Sym`, `Shape`, `Section`; `sections`, `simulate`, `dpp_lane`, `combine`, `buddies`, `constant`, `shapes`, `per_lane`. No tests inside.
- **`partial_wave_tests.rs`**: hand-encoded console instructions and a wave64 compute program builder (`translated`, forcing a 64-lane host via `lower::TEST_HOST_WAVE32`); the two tests above.
- **`widen_tests.rs`**: builders `scc_after_skip` and `emitted`; six tests above.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `sections` | `wave.rs:149` | All whole-wave sections of a block |
| `simulate` | `wave.rs:271` | Symbolic run over console lanes |
| `dpp_lane` | `wave.rs:202` | Which lane a DPP read fetches |
| `combine` | `wave.rs:234` | Merge two partial reductions |
| `buddies` | `wave.rs:83` | Balanced-tree check for f16 sums |
| `per_lane` | `wave.rs:735` | Recognise reductions and prefixes |
| `Shape` | `wave.rs:128` | What the lowering emits |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `LARP_PAIRED_SHADOWS` | on | Mentioned in a test: `=0` reverses lane pairs for the local-shadow classifier (read elsewhere) | `widen_tests.rs:169` |
None read in `wave.rs`.

## Log messages
None.

## Performance
- Translation: simulation stores a `Vec<Sym>` of 32/64 entries per value written in a section; sections are short (tens of instructions). Negligible.
- GPU: a recognised section becomes one hardware wave op instead of ~10 shuffles. Unrecognised sections are handled by slower paths in the lowering (**unsure** of the exact fallback, it lives in `lower.rs`).
- On NVIDIA (wave32) a console wave64 reduction needs lane pairs or a two-wave combination; the f16 tree-order trick keeps results bit-exact.

## Risks, bugs and oddities
- A section without an EXEC restore stops the scan for the rest of the block (`wave.rs:180-182`), so a later valid section in the same block is missed. Low.
- `v_readlane` with a non-constant lane gives `Unknown` (`wave.rs:374-385`); fine, conservative.
- DPP with EXEC not all lanes gives `Unknown` (`wave.rs:534-536`), conservative.
- Float add (`AddF`) is treated as associative (`wave.rs:45`, `Op::counts`), so a 32-bit float wave sum is lowered to the host's `WaveActiveSum`, whose order may differ from the console's tree: last-bit differences are possible (medium confidence it is intentional; only f16 is order-checked).

## How it could be improved
1. **[visual]** Apply the same tree-order check to `AddF` (f32) when bit-exactness matters (e.g. exposure/histogram sums that feed temporal effects and can cause flicker). Impact low, effort small.
2. **[maintainability]** Continue scanning after a section with no restore instead of `break` (`wave.rs:181`). Impact low, effort small.
3. **[low-end]** Recognise more patterns (e.g. `WaveActiveCountBits` via `s_bcnt1` on ballots) so fewer sections fall back to slower lane-by-lane paths. Impact low-medium, effort medium.

## Related
- [[larp-shader - lower]]
- [[larp-shader - shader module builder (shader.rs)]] (`pair_lanes`)
- [[larp-shader - emit (by_hash rules)]]
- [[larp-shader - structure]]
