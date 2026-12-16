---
crate: larp-shader
files:
  - crates/larp-shader/src/emit/lower.rs lines 3636-5114 (of 19945)
lines: 1479
tags: [audit, audit/larp-shader, topic/shader-translation, topic/wave-size, topic/compute]
aliases: [Lower::new, Lower::run, wave size choice, WaveSize, split_lds, exchange slots, ping-pong exchange, code table, code_dword, global_load, flat load, whole-wave sections, wave reductions, WaveActiveSum, WavePrefixSum, half_sum, f16 wave sum, loop_barriers, split_lds_atomics, write DXIL]
---
# Shader lowering, part 4: setting up an attempt, wave reductions and the main run loop

**In one paragraph:** Before translating any instruction, `Lower::new` decides the big questions for a program: should the pixel shader test depth before it runs, what wave size must the PC run it at, and if a console 64-lane compute wave has to run as two 32-lane NVIDIA warps, how much extra groupshared memory to reserve for the two halves to swap values. `run()` then walks every block in order, translates each instruction, closes loops and joins, and packs the result with the binding lists the host needs. This part also contains the translation of the console compiler's "whole-wave sections" (hand-written loops that compute a sum or minimum over a wave) into single DXIL wave operations, the special bit-exact 16-bit float wave sum, and loads from constant tables embedded in the shader code.

## At a glance
| | |
|---|---|
| Job | Choose wave size and LDS layout; walk blocks and emit; gather results into `Lowered` |
| Runs on | Compile worker threads, once per attempt |
| Hot path? | Not per frame. The wave size and exchange choices made here decide much of the GPU cost of compute shaders on NVIDIA |
| Depends on | parts 2 and 3; [[larp-shader - shader module builder (shader.rs)]] (`Shader::new`, `finish`, `pair_lanes`, `kill_by_quad_mask`), [[larp-shader - emit bitcode (DXIL module writer)]] (`coalesce_exchanges`, `ping_pong_exchanges`), [[larp-shader - loop and branch analyses (own_bits.rs, counted.rs, threading.rs)]], [[larp-shader - wave and lane helpers (wave.rs, partial_wave_tests.rs, widen_tests.rs)]], [[larp-shader - mesh shader exact output counts (meshexact.rs, meshcounts.rs)]] |
| Used by | `lower()` (part 1) |

## How it works

### `Lower::new`: per-attempt setup (`lower.rs:3636-4182`)
1. **Shader builder**: `Shader::new(pixel)`, copies the DXIL signature (`lower.rs:3647-3649`).
2. **Quad mask variant** (`lower.rs:3650-3667`): if `with_quad_mask` is on for a pixel shader, adds an `SV_Position` input row if missing.
3. **Early depth** (`lower.rs:3668-3670`): sets `EARLY_DEPTH` unless the quad-mask variant is used (a killed pixel must not write depth).
4. **Ordered views** from by-hash rules (`lower.rs:3671`); **coherent views** for compute on AMD (`lower.rs:3672-3678`): only if the program has `s_barrier`, a memory load and a memory store/atomic.
5. **Compute wave size decision** (`lower.rs:3704-3917`). In plain words:
   - "Console lanes" are needed if the program samples with implicit derivatives, swizzles, permutes, counts lanes, reads/writes specific lanes, uses DPP, reads masks as numbers, uses lane-constant masks, has wave-wide branches, or is in lane-pairs mode (`lower.rs:3718-3731`).
   - If the console program is wave64 and the host is 32-wide (your RTX 2070) and it needs console lanes (or is a single-wave group using LDS): check whether its cross-lane code "crosses halves" (`v_mbcnt`, `v_readlane`, `v_writelane`, `ds_permute`, masks as data, wide branches) (`lower.rs:3744-3752`).
   - **Cheap case**: nothing crosses halves and (no LDS, or the group is 32 threads or fewer) - run directly as wave32, exact (`lower.rs:3753-3754`). DPP rows, `ds_swizzle`, `v_permlane16` and `ds_bpermute` stay inside 32-lane halves on the console too (`lower.rs:3735-3743`).
   - **Expensive case**: otherwise the wave is split (`lower.rs:3755-3891`):
     - LDS accesses each get a group barrier (`split_lds`), unless they sit in blocks not every lane runs - then `lds_meetings` places barriers around those regions. Loops each lane leaves on its own are excluded from barrier placement (a real bug was seen on an RTX 5090: CS_SortRayTiles lost tiles, `lower.rs:3783-3796`).
     - If nothing can order the LDS accesses, the blocks are recorded with `need()` so a retry can take branches wave-wide (`lower.rs:3815-3823`).
     - If cross-half ops exist, `exchange` is set and LDS dwords are reserved after the program's own: 2 per console wave, or with ping-pong banks 8 or 16 per wave (so consecutive exchanges alternate memory and need fewer barriers), as long as the total stays under 8000 dwords (`lower.rs:3837-3859`).
     - Batched lane reads: if a block has several `v_readlane_b32`, reserve slots to fetch them all with one exchange (auto mode caps at 8 reads and 4096 dwords; `lower.rs:3860-3888`).
   - A split wave64 program also reserves one dword for `wave_base` (a counter that assigns console threads to host waves in arrival order, `lower.rs:3894-3898`), and stripped forms reserve one or two dwords per host wave for "is any lane left" votes (`lower.rs:3899-3913`).
   - Declares the required wave size (`WaveSize` attribute) when console lanes are needed or a single-wave group uses LDS (`lower.rs:3914-3916`).
6. **Mesh shaders** (`lower.rs:3918-3974`): optional `LARP_MESH_EXACT` plan; copies primitive signature, thread count, LDS size, limits; marks blocks whose `s_barrier` is skipped: all blocks if the mesh uses no LDS, and blocks dominated by the output-allocation `s_sendmsg` (only one lane runs there, so a barrier would hang).
7. **Exchange helpers** (`lower.rs:3975-4004`): `own_bits` (wave ORs used only to loop over each lane's own bits), `made_of` via `scalar_made` (console-branches mode), `scalars` via `made::find` (made mode), and `alike` for compute programs with `v_readfirstlane` even without exchange.
8. `has_class_check` (`lower.rs:4005-4010`) and the big struct initialiser (`lower.rs:4011-4181`). Note the `interps` map adds the first half of an f16 interpolation pair whose result is read as data (approximate for the other bits, PS_DeferredTextured, `lower.rs:4058-4072`).

### `code_dword`: constant tables inside the shader code (`lower.rs:4184-4264`)
Console compilers append constant tables after the last instruction and read them through `s_getpc_b64` (the program counter). The translator copies those dwords into a DXIL constant global array named `code` and indexes it with `(byte - base) >> 2`, clamped to the last element (`lower.rs:4254-4263`). The table starts at the first address read, or at the code end if that is later (`lower.rs:4216-4230`). The comment records that without trimming, two shaders carried 4432 and 4592 dwords (the instructions too); NVIDIA keeps such arrays per thread in local memory (17,744 and 18,384 bytes per thread), and times the resident threads that passed 4 GB. Now they keep 165 and 158.

### `flat`: global memory loads (`lower.rs:4266-4361`)
`global_load_dword[x2|x3|x4]`, `ubyte`, `sbyte`, `ushort`, `sshort`. Addresses in "memory" go to `memory_flat` (part 5). Otherwise the address is the code table or a root SRV (`Source::Built`, `handle(..., (11, 0))`). Each dword is a separate `rawBufferLoad` with mask 1 (`lower.rs:4323-4331`). Sub-dword loads read the dword and shift (shortcut: the field must not cross a dword, `lower.rs:4344`).

### Whole-wave sections and wave reductions (`lower.rs:4363-4600`)
The console compiler expands HLSL wave operations (`WaveActiveSum`, `WaveActiveMin`, `WavePrefixSum`...) into loops over the active lanes. [[larp-shader - wave and lane helpers (wave.rs, partial_wave_tests.rs, widen_tests.rs)]] recognises those loops ("sections") and simulates what they compute (`Shape`). Here:
- `find_sections` (`lower.rs:4364-4398`) records sections per block and which values escape them.
- `section_inst` (`lower.rs:4402-4418`) replaces each escaping value by `shape()`; other values become `Missing("a whole-wave section step the simulation does not follow")`.
- `shape` (`lower.rs:4428-4600`) emits one DXIL op: `waveActiveOp` (sum/min/max, opcode 119), `waveActiveBit` (and/or/xor, 120), `wavePrefixOp` (prefix sum, 121). Lanes outside the mask contribute the identity value (`lower.rs:4478`). Mesh shaders allow only min/max (no host wave size can be declared there, `lower.rs:4459-4467`).
- **Split wave**: each warp reduces its 32 lanes, then the two halves swap results through LDS (`exchange_halves`) and combine (add/or/and/xor or `binary` max/min ops 35-40). A prefix sum in the upper half adds the lower half's total (`lower.rs:4555-4570`). Requires every lane to run that block, else `need()` and refuse (`lower.rs:4549-4552`).
- Local waves and groups of 32 or fewer keep the warp's own result (`lower.rs:4539-4543`).

### `active_f64_sum` (`lower.rs:4604-4667`)
`WaveActiveSum` of doubles: build a double from two dwords (`makeDouble`, 101), `waveActiveOp.f64`, `splitDouble` (102). With a split wave, exchanges both words and adds the halves in double.

### `half_sum`: bit-exact 16-bit float wave sum (`lower.rs:4669-4792`)
Because each f16 addition rounds, the order matters. The console adds in a balanced tree (lanes 2k and 2k+1, then pairs of pairs...). This reproduces it: 5 steps (split wave) or 6 (wave64 host) of "read the partner lane's partial sum with `WaveReadLaneAt`, widen both halves to f32 (`legacyF16ToF32`), add, narrow back to f16" (`lower.rs:4769-4778`). If not every lane runs, it uses a ballot to find the first present lane of each partner run (`lower.rs:4738-4767`). Split waves then exchange halves for the final add. Refused outside compute, in non-full waves and in local mode.

### `run`: the main loop (`lower.rs:4794-5113`)
1. Plans which bindings to promote (`plan_unified`, or the three `plan_promoted_*`; part 9) (`lower.rs:4796-4804`).
2. Creates one DXIL block per reachable IR block in reverse postorder (`lower.rs:4805-4815`).
3. **Loop counters**: every loop header gets an `i32` phi counting iterations for `LOOP_LIMIT`, except loops that count to a literal (`super::counted`), which end on their own (`lower.rs:4816-4829`).
4. Stripped-form regions (`inner`, `ways`) (`lower.rs:4830-4842`).
5. `find_sections`, `inputs` (part 5), quad-mask kill at entry, mesh prologue (`lower.rs:4843-4855`).
6. For each block (`lower.rs:4856-4942`): make phis (SCC as `i1`, others `i32`; EXEC phis are missing; values known bad are missing), place an LDS meeting at block start if planned and not left out, translate instructions one by one (tracking the 16-bit round mode and jumping over whole-wave sections), close any span, mesh counts, LDS meeting before exit, then `exit(b)` (part 12).
7. `fill_phis`, `settle_left` (part 12). Refuses if a join was created after joins were filled (`lower.rs:4950-4956`).
8. Exchange bank post-processing: `coalesce_exchanges` and `ping_pong_exchanges` rewrite the DXIL so alternating exchanges use different LDS banks and drop redundant barriers (`lower.rs:4958-4984`).
9. Lane-pairs rewrite (`pair_lanes`) (`lower.rs:4985-4987`).
10. Flags for the host: `loop_barriers` (split console wave with barriers inside loops each lane leaves on its own: the two halves could wait forever, LarpCity #6131, `lower.rs:4988-4994`) and `split_lds_atomics` (two or more returning LDS counter atomics: the halves may interleave differently, `lower.rs:4995-5010`).
11. Collects root CBV/SRV/UAV registers and keeps only promoted bindings actually emitted (`lower.rs:5011-5059`).
12. Writes DXIL under Tracy zone "shader: write DXIL": for linked pixel shaders, drops input columns that are not read and remaps; for linked vertex/mesh outputs, trims columns (`lower.rs:5060-5084`).

`exported_out` / `has_done_export` (`lower.rs:5115-5122`) track blocks behind a final (`done`) export.

## File by file
- **`crates/larp-shader/src/emit/lower.rs` lines 3636-5114**: `Lower::new`, `code_dword`, `flat`, `find_sections`, `section_inst`, `shape`, `active_f64_sum`, `add_halves`, `half_sum`, `run`, `exported_out`, `has_done_export`. No tests in this range.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `Lower::new` | `lower.rs:3636` | Per-attempt setup and wave size choice |
| `code_dword` | `lower.rs:4188` | Reads the shader's embedded constant table |
| `flat` | `lower.rs:4268` | `global_load_*` translation |
| `find_sections` / `section_inst` | `lower.rs:4364` / `lower.rs:4402` | Replace expanded wave loops |
| `shape` | `lower.rs:4428` | Emit DXIL wave reduction/prefix |
| `active_f64_sum` | `lower.rs:4604` | Double-precision wave sum |
| `half_sum` | `lower.rs:4700` | Bit-exact f16 wave sum |
| `run` | `lower.rs:4794` | Main block/instruction loop and result assembly |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| Exchange LDS budget | 8000 dwords | Ping-pong banks only if total LDS stays under this | `lower.rs:3848`, `lower.rs:3852`, `lower.rs:3879`, `lower.rs:3906` |
| Auto batch cap | 8 reads, 4096 dwords | Batched `v_readlane` slots in auto mode | `lower.rs:3871`, `lower.rs:3875` |
| Ping-pong exchange | see `ping_pong_exchange_enabled` (part 7) | Bank alternation | `lower.rs:3844` |
| `LARP_MESH_EXACT` | via `super::mesh_exact()` | Exact mesh counts | `lower.rs:3921` |
| by_hash `LDS_BYTES`, `OWN_BARRIERS`, `ALIKE`, `BATCHED_LANE_READS`, `ordered_views` | off | Per-shader overrides | `lower.rs:3707-3714`, `lower.rs:3766`, `lower.rs:3860`, `lower.rs:3671` |
| `LARP_COHERENT_VIEWS` | AMD only | Coherent UAVs | `lower.rs:3672` |

## Log messages
None written here. Refusals: "a wave reduction in a mesh shader", "a wave reduction where not every lane runs", "a wave prefix of an operation other than a sum", "a wave sum of 16-bit floats ..." (five variants), "a code table", "a code table past the code", "a global memory write", "an untracked global address", "a join made after the joins were filled", "mesh link would remove a pixel input read". Tracy zones "shader: lower" and "shader: write DXIL".

## Performance
- **Split console waves on NVIDIA are the main cost.** On an RTX 2070 any wave64 compute shader whose lanes cross halves becomes two warps that swap values through groupshared memory. Each `exchange_halves` costs two group barriers plus LDS stores/loads; wave reductions in split mode add one exchange each. Every LDS access in `split_lds` programs gets a barrier unless left out. Barriers stall all warps of the thread group, and reduce latency hiding on a GPU that is already the bottleneck. Ping-pong banks and batching reduce, but do not remove, this.
- **Extra LDS reduces occupancy**: reserving 8 or 16 dwords per console wave for ping-pong banks is small (64 bytes per wave), so occupancy impact is low.
- **Code table in local memory**: a dynamically indexed constant array lives per thread in local memory on NVIDIA (the comment in `lower.rs:4212-4215`). Each read is a memory access, and big tables waste memory. A constant buffer or root SRV would be faster (constant cache, shared by all threads).
- **`flat` loads one dword at a time** (`lower.rs:4336-4359`): `global_load_dwordx4` becomes 4 `rawBufferLoad` ops with mask 1 instead of one with mask 0xF. The NVIDIA compiler may merge them, **(unsure)**; explicit vector loads are safer.
- **Wave reductions become single DXIL wave ops** instead of the console's loops: a big win (`shape`).
- **`half_sum` is heavy**: 5-6 rounds of lane read + 2 widenings + add + f16 narrowing (which may be emulated, part 6). Only for shaders that sum halves over a wave.
- `active_f64_sum` uses doubles: Turing GeForce runs FP64 at 1/32 rate. Rare.
- `loop_barriers` and `split_lds_atomics` flags let the host choose safer handling; costs are elsewhere.

## Risks, bugs and oddities
- `code_dword` clamps an out-of-range index to the last dword (`lower.rs:4186-4187`, `lower.rs:4259-4261`); the console would read whatever memory follows. Rarely matters (medium confidence).
- `flat` sub-dword loads assume the field does not cross a dword (`lower.rs:4344`); an unaligned `ushort` at byte 3 would read wrong data (low risk).
- Mixed-language interpolation approximation for f16 pairs (`lower.rs:4060-4063`): "approximate for those other bits". Could cause tiny shading differences (low).
- LDS reservation can grow past the console's allocation; the 8000-dword guard keeps it under D3D's 32 KB (8192 dwords) limit for ping-pong but the base `+2 * n_waves` path has no such check here (low confidence it can overflow; a too-big shader would fail to compile).
- `split_lds_atomics`: two halves race on returning LDS atomics, so slot order differs from the console. The comment cites CS_Visibility sort keys (`lower.rs:4995-4998`). Possible ordering artifacts (medium).

## How it could be improved
1. **Load `global_load_dwordxN` with one masked `rawBufferLoad`** (mask 0x3/0x7/0xF) instead of N single-dword loads. **[low-end]** impact low-medium, effort small.
2. **Put the code table in a small root SRV or constant buffer** instead of a per-thread constant array, so NVIDIA reads it from the constant/L1 cache rather than local memory. **[low-end]** impact medium for the shaders that use it, effort medium.
3. **Prefer wave32 by default for compute on NVIDIA where `crosses` is only caused by `v_mbcnt` in the allocation idiom** (use local waves automatically when `wave_local` passes instead of only as a fallback). Saves barriers. **[low-end]** impact medium-high, effort medium (needs correctness testing).
4. **Report per shader**: chosen wave size, split or not, number of exchanges, number of LDS meetings kept/left out (`lds_counts`). **[maintainability]** impact medium, effort small.
5. **Skip loop counters for loops whose trip count is bounded by a uniform constant buffer value** (extend `super::counted`), saving a phi, add and compare per iteration. **[low-end]** impact low, effort medium.

## Related
- [[larp-shader - lower 02 (lane, wave and LDS analysis)]], [[larp-shader - lower 03 (host switches and translation modes)]]
- [[larp-shader - lower 05 (inputs, user data and memory addresses)]]
- [[larp-shader - lower 07 (cross-lane, guards and LDS)]] (`exchange_halves`, `read_lane`, `lds_meeting`)
- [[larp-shader - lower 09 (descriptors, constant buffers and binding promotion)]] (`plan_*`)
- [[larp-shader - lower 12 (exports, control flow and phis)]] (`exit`, `fill_phis`, `settle_left`)
- [[larp-shader - wave and lane helpers (wave.rs, partial_wave_tests.rs, widen_tests.rs)]], [[larp-shader - shader module builder (shader.rs)]], [[larp-shader - emit bitcode (DXIL module writer)]]
