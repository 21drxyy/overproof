---
crate: larp-shader
files:
  - crates/larp-shader/src/emit/lower.rs lines 9039-9946 (of 19945)
lines: 908
tags: [audit, audit/larp-shader, topic/shader-translation, topic/scalar-alu]
aliases: [Lower::inst, instruction dispatch, side effects, s_barrier, barrier translation, LDS barrier, memory_fence, make, scalar made values, uniform_test, sop, scalar ALU, s_add, s_cmp, s_bfe, s_bcnt1, s_ff1, s_lshl_b64, s_getpc_b64, SCC, carry, add_sub_carry]
---
# Shader lowering, part 8: instruction dispatch and the scalar ALU

**In one paragraph:** For every console instruction, `inst()` decides which translator handles it, adds any barrier the split-wave scheme needs before LDS accesses, and decides what happens if translation fails: an instruction with a visible effect (a store, an export, a barrier) fails the whole shader, while a pure computation just marks its result as missing (it only fails if something important later uses it). This part also translates the console's scalar ALU instructions (the ones that compute one value for the whole wave: address arithmetic, loop counters, bit tricks) into DXIL integer operations, including the scalar condition flag SCC (carry, compare result, "result is non-zero").

## At a glance
| | |
|---|---|
| Job | Route each instruction; place LDS barriers; translate `s_*` scalar ALU ops and `s_barrier` |
| Runs on | Compile worker threads |
| Hot path? | Generated scalar code is cheap on NVIDIA (it becomes uniform registers or ordinary per-thread integer ops); barriers are expensive |
| Depends on | parts 5, 6, 7; [[larp-shader - ray query sites (sites.rs)]] (`Synthetic`), [[larp-shader - spill]] |
| Used by | `run` (part 4) |

## How it works

### `inst(b, i)`: the dispatcher (`lower.rs:9039-9194`)
1. Records position; decides whether this instruction may read lane masks as numbers (`local_ok`, `mask_ok`) by mask policy: console compute (always), pixel/vertex (only bit counts, first bit, `v_mbcnt`, and scalar equality compares), mesh (only the `uniform_test` idiom) (`lower.rs:9045-9062`).
2. `effect` = export, global store/atomic, any store/atomic, `s_barrier`, LDS writes (`lower.rs:9063-9071`).
3. Behind a stripped branch, loads go into a span that a gone wave skips (`lower.rs:9072-9087`, part 7).
4. **LDS barrier** for split waves (`split_lds`): before every LDS access in an all-lane block, unless `lds_left_out` proved no write happened since the last meeting (`lower.rs:9088-9108`). Counted in `lds_counts`.
5. **AMD BVH fences**: on AMD with `LARP_BVH_FENCES`, a device memory fence before buffer/global atomics in spilled programs (`lower.rs:9109-9117`).
6. Synthetic sites (ray queries from [[larp-shader - ray query sites (sites.rs)]]) (`lower.rs:9138-9140`).
7. Dispatch (`lower.rs:9141-9182`): scalar-made evaluations (`make`), `sop`, `s_barrier`, other `sopp` (no-ops: branches are handled by `exit`), `smem`, `v_interp_*`/`vintrp` to `interp`, other VALU to `valu`, `image_bvh*` to `bvh` (refused immediately on failure, since two trace programs once silently lost their ray test, `lower.rs:9167-9175`), `image`, `buffer`, `export`, `ds`, `global_*` to `flat`; other flat memory refused.
8. On error: refuse the program if `effect`, else mark written values missing (`lower.rs:9183-9193`).

### `s_barrier` (`lower.rs:9144-9161`)
Becomes a DXIL group barrier with groupshared fence (mode `1|8`), plus a UAV fence (`|2`) if the program writes UAVs anywhere. Mesh blocks in `no_barrier` drop it (part 4). The comment notes NVIDIA waits for every thread of the group, while the console's barrier ignores waves that have ended.

### `make` (`lower.rs:9200-9272`)
For values computed only from scalars (part 2, `scalar_made`): the instruction is evaluated unguarded in every lane with its VGPR operands replaced by their scalar-made numbers; the result goes to `made`, and the register keeps its old value outside the guard.

### Fences (`lower.rs:9274-9288`)
`memory_fence` (UAV fence, mode 2, no wait) and `lds_meeting` (group barrier for LDS meetings).

### `dead` and `uniform_test` (`lower.rs:9290-9381`)
`dead(v)`: a register no program reads as a number (stale descriptor dword, a lane mask outside compute, or a phi of only those). `uniform_test(inst)` recognises the compiler's "is this value the same in all lanes" idiom (`v_readfirstlane`, `v_cmp_eq`, `s_xor` with EXEC, `s_bcnt1`), which each host wave can answer for itself; the only mask-as-number use allowed in mesh shaders.

### `sop`: scalar ALU (`lower.rs:9383-9896`)
- Writes to EXEC or to a lane mask: refused here with `LANE_MASK`; masks are handled by the structuriser, not as numbers (`lower.rs:9394-9396`).
- `s_setreg*`, `s_swappc_b64` (the vertex fetch call; its results arrive as inputs), `s_version`, `s_waitcnt*`: "a register the emitter does not model" (`lower.rs:9397-9406`).
- `s_getpc_b64`: becomes the constant offset of the next instruction (tables in code are read by tracked address) (`lower.rs:9407-9419`).
- `s_bitcmp0/1` (32/64), 64-bit `s_cmp_eq/lg_u64`, 32-bit `s_cmp_*` and `s_cmpk_*` with signed/unsigned predicates (`lower.rs:9446-9519`).
- 64-bit ops (`lower.rs:9520-9654`): `s_bcnt0/1_i32_b64` (two `Countbits`), `s_ff1_i32_b64` (two `FirstbitLo`), bitwise and/or/xor/andn2/orn2/nand/nor/xnor/not on both halves, 64-bit shifts using `i64` (sets the `INT64` flag), `s_mov_b64` (each half may be missing alone), `s_cselect_b64`.
- 32-bit ops (`lower.rs:9657-9871`): mov, movk, cselect, sign-extend, `s_brev_b32` (`Bfrev`), not, add/sub (unsigned carry or signed overflow into SCC), addc/subb, mul, `mul_hi` (part 6), `s_flbit` (`FirstbitHi`/`FirstbitSHi`), bcnt0/bcnt1/ff1, `s_bfe_u32/i32` (via `bfe`), logic ops, shifts (masked to 5 bits), `s_lshl1..4_add_u32` with correct carry-out, min/max (SCC = src0 won), `s_abs_i32`, `s_bitset0/1`, `s_bfm_b32`.
- SCC result (`lower.rs:9872-9895`): carry where defined, nothing for moves/selects/muls, otherwise "result != 0".
- `sign_set`, `add_sub_carry`, `scc_in` (`lower.rs:9898-9937`).

The doc comment of `raw_buffer_load_dwords` starts at `lower.rs:9939-9946`; the function is described in part 9.

## File by file
- **`crates/larp-shader/src/emit/lower.rs` lines 9039-9946**: `inst`, `make`, `memory_fence`, `lds_meeting`, `dead`, `uniform_test`, `is_mask`, `sop`, `sign_set`, `add_sub_carry`, `scc_in`, and the doc comment of `raw_buffer_load_dwords`. No tests in this range.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `inst` | `lower.rs:9039` | Dispatch one instruction; effect vs missing policy |
| `make` | `lower.rs:9200` | Evaluate scalar-made instructions in every lane |
| `memory_fence` / `lds_meeting` | `lower.rs:9275` / `lower.rs:9283` | Fences and meetings |
| `dead` | `lower.rs:9296` | Registers never read as numbers |
| `uniform_test` | `lower.rs:9324` | "Same in every lane" idiom |
| `sop` | `lower.rs:9383` | Scalar ALU translation |
| `add_sub_carry` | `lower.rs:9908` | Add/sub with carry in/out |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `LARP_BVH_FENCES` | AMD only | Device fence before atomics in spilled programs | `lower.rs:9114` |
| Barrier modes | `1|8`, `1|2|8` with UAV writes | DXIL barrier flags | `lower.rs:9154` |

## Log messages
None. Refusals: "flat memory", "a register the emitter does not model", "a 64-bit scalar compare", "a scalar compare", "a missing operand", "a special operand", "an unread SCC", "SCC without a value", "a value made of scalars without a number", and the instruction name itself for unknown ops.

## Performance
- Scalar ALU translations are nearly one-to-one; 64-bit shifts use `i64` (several 32-bit instructions on Turing, but rare).
- **Split-wave LDS barriers** (`lower.rs:9088-9108`) are the main cost in this range: one full group barrier per LDS access in all-lane blocks of split wave64 compute shaders on NVIDIA, minus those `lds_left_out` removes.
- `s_barrier` adds a UAV fence whenever the program writes any UAV (`lower.rs:9154`), even if the barrier only protects LDS. A UAV fence forces memory writes to be visible, which costs more than an LDS fence (medium confidence for measurable cost).
- The "missing unless needed" policy avoids failing shaders over unused results, so fewer shaders fall back.

## Risks, bugs and oddities
- `s_barrier` with ended waves: on NVIDIA every thread must reach it; console ignores finished waves (`lower.rs:9149-9153`). Code where some waves end early and others hit a barrier can hang on PC (the stripped form and `no_barrier` handle known cases) (medium).
- `s_getpc_b64` gives a code offset, not an address (`lower.rs:9407-9419`); arithmetic expecting a real address would be wrong (low, by design).
- Unknown scalar ops return their name as the reason; fine.

## How it could be improved
1. **Only add the UAV fence to `s_barrier` when a UAV write can reach it** (a write before the barrier in the same path), not whenever the program writes UAVs. **[low-end]** impact low-medium, effort medium.
2. **Log each refused instruction name with frequency** across all shaders, to prioritise missing translations that cause fallbacks. **[maintainability]** impact medium, effort small.
3. **Report `lds_counts` (barriers kept vs left out) per shader** in the translation log. **[low-end] [maintainability]** impact medium, effort small.

## Related
- [[larp-shader - lower 07 (cross-lane, guards and LDS)]]
- [[larp-shader - lower 09 (descriptors, constant buffers and binding promotion)]] (`smem`, `raw_buffer_load_dwords`)
- [[larp-shader - lower 10 (vector ALU, 16-bit, 64-bit and compares)]] (`valu`)
- [[larp-shader - lower 11 (interpolation, images and buffers)]]
- [[larp-shader - lower 12 (exports, control flow and phis)]]
