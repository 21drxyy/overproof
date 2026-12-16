---
crate: larp-shader
files:
  - crates/larp-shader/src/emit/lower.rs lines 7009-9038 (of 19945)
lines: 2030
tags: [audit, audit/larp-shader, topic/shader-translation, topic/wave-size, topic/lds, topic/pixel-quads]
aliases: [group barrier, group_sync, exchange_halves, LARP_PINGPONG_EXCHANGE, ping-pong exchange, wave-wide branch, waveAnyTrue, guard, EXEC guard, stripped form, gone, span, settle_left, write_f, omod, clamp, SDWA destination, begin_guarded, thread_id, mesh_prologue, LARP_MESH_THREAD_BOUNDS, mesh culling, quad reads, quadReadLaneAt, derivatives in compute, quad_live, discard, helper lanes, DEVICE_HUNG, first_lane, waveReadLaneFirst, batched lane reads, ds_swizzle, ds_bpermute, LDS read write, LDS atomics, ds_max_f32]
---
# Shader lowering, part 7: cross-lane operations, guards, results and LDS

**In one paragraph:** Console shaders often make lanes (threads in a wave) talk to each other: "what does the first active lane hold", "swap with my neighbour in the 2x2 pixel quad", "is any lane still alive". They also switch individual lanes off with an EXEC mask instead of branching. This part translates all of that: lane reads and quad reads into DXIL wave and quad intrinsics, per-lane on/off into "guards" (a select between new and old value, or a real branch around a store), the LDS (groupshared memory) instructions, and, for console 64-lane waves running as two NVIDIA 32-lane warps, the swap of values between the halves through LDS with group barriers. It also contains the mesh shader prologue and the logic for "stripped" programs whose early-out branches were removed.

## At a glance
| | |
|---|---|
| Job | Exchanges between split waves; wave-wide branches; EXEC guards and result writes; stripped-branch handling; thread ids; mesh prologue; quad and lane reads; LDS instructions |
| Runs on | Compile worker threads |
| Hot path? | The generated code runs per thread on the GPU. Barriers and exchanges emitted here are among the most expensive things the translator adds |
| Depends on | parts 2, 4, 6; [[larp-shader - emit bitcode (DXIL module writer)]] (`ExchangeSite`, `ping_pong_exchanges`, `mark_whole_quad`), [[larp-shader - emit container and validator]] (`MESH_OUTPUT_LIMIT`) |
| Used by | `inst`, `valu`, `sop`, `exit`, `image`, `buffer` |

## How it works

### Group barriers and half-wave exchanges (`lower.rs:7009-7233`)
- `group_sync(block)` (`lower.rs:7009-7014`): DXIL `barrier` (op 80) with `MEETING_MODE` (group sync + groupshared fence); records the IR block in `meets`.
- `ping_pong_exchange_enabled()` (`lower.rs:7029-7038`): `LARP_PINGPONG_EXCHANGE`, default on. With it, consecutive exchanges alternate between two LDS banks, so the second barrier of each exchange (which only protects the slot from being overwritten too early) can be removed later by `ping_pong_exchanges`.
- `exchange_halves(at, mine)` (`lower.rs:7101-7152`): the core swap. Each warp writes its value to its slot (`pair + console_lane >> 5`), barrier, both read both slots, barrier. Returns (lower half's, upper half's). Groups of 32 or fewer have no other half (returns 0). In local mode the other half is simply 0.
- `exchange_halves_other` (`lower.rs:7060-7097`): returns only the partner's value (one less LDS load).
- `exchange_halves_2` (`lower.rs:7157-7210`): two values behind one barrier pair (the comment says this cuts `v_readfirstlane_b32` and `active_f64_sum` from 4 barriers to 1 with ping-pong).
- `exchange_pair` (`lower.rs:7215-7233`): this console wave's first slot, `slot + (console_thread >> 6) << (1|2|3)` depending on bank pairs.

### Wave-level decisions (`lower.rs:7235-7355`)
- `scc_some(scc)` (`lower.rs:7246-7274`): SCC of a mask operation read as data ("does any lane have a bit"): `waveAnyTrue` (op 113), combined across halves with an exchange in split mode.
- `wave_wide(b, when)` (`lower.rs:7276-7317`): a branch the console wave takes together (`s_cbranch_execnz`, `vccz`...). If host warps equal console waves: `waveAnyTrue`/`waveAllTrue`. In split mode: each half votes, exchange, OR. Refused where not every lane runs ("a wave-wide branch where not every lane runs").
- `all_lanes(b)` (`lower.rs:7320-7322`), `lane_bit` (`lower.rs:7327-7355`): this lane's bit of a 64-bit mask by console lane.

### Guards: per-lane EXEC (`lower.rs:7357-7380`)
`guard(b, i)` turns the structuriser's "which lanes are on at this instruction" into an `i1`. Behind a stripped branch it is ANDed with "this lane stayed" (`stays`), cached per block in `live_guards`.

### Stripped forms: `gone`, spans and `settle_left` (`lower.rs:7382-7744`)
A "stripped" program has had early-out branches ("skip this region if no lane is active") removed so that every thread reaches the group's barriers. To keep console behaviour:
- `gone`/`gone_site` (`lower.rs:7416-7546`): computes "no lane of my wave is left". If the region holds no group meeting, the warp decides alone with `waveAnyTrue`. If it does, every warp writes its vote to LDS, barrier, reads all votes (or only its console wave's two when each console wave can answer for itself), barrier (removed with ping-pong banks). At an early-out where the whole warp stands together in a non-pixel shader, a gone wave simply returns (`lower.rs:7534-7542`).
- Spans (`lower.rs:7548-7625`): memory loads in the region are put in a block that a gone wave skips (`open_span`, `close_span`, `spanned`), joining results with phis (old VGPR value or zero). A meeting inside such a load is refused.
- `settle_left` (`lower.rs:7631-7693`): after lowering, refuses regions that wake masked lanes, then asks for a retry (`Stop::Ask`) with group-wide answers where the region holds a meeting, with "together" for loops lanes leave alone, and with "wavewise" where each console wave can answer for itself (`alone`, `steady` at `lower.rs:7700-7744`).

### Writing results (`lower.rs:7746-7937`)
- `write`/`write_placed` (`lower.rs:7755-7780`): a guarded VGPR write is `select(guard, new, old)`; the old value comes from `kept` (zero if it has no DXIL form).
- `sdwa_dst`/`place_bits` (`lower.rs:7804-7838`): SDWA destination: write only a byte/word, filling the rest with zeros, sign, or the old bits.
- `write_f` (`lower.rs:7840-7892`): applies output modifiers `omod` (multiply by 2, 4 or 0.5) and `clamp` (DXIL `Saturate`), and keeps the float form cached so the next float read needs no bitcast; under a guard the select is done on floats.
- `write_i` (`lower.rs:7894-7907`): refuses integer output modifiers.
- `begin_guarded`/`end_guarded` (`lower.rs:7911-7937`): for stores, atomics and other side effects, a real `if (guard) { ... }` branch with phis at the join.

### Thread ids and mesh prologue (`lower.rs:7939-8180`)
- `cross_lane(quad)` (`lower.rs:7942-7955`): cross-lane ops are refused in mesh shaders (no wave size in SM 6.6) and outside compute (except pixel quads).
- `thread_id(c)` (`lower.rs:7962-8027`): plain `threadIdInGroup` normally. With console lanes, the thread is relabelled so host lane = console lane: `(firstLaneFlatId & ~(wave-1)) + lane`, then split into x/y/z with `URem`/`UDiv` by constants. In split mode, from `console_thread`.
- `mesh_prologue` (`lower.rs:8037-8100`): only triangle meshes, at most 128 threads and 256 vertices/primitives. D3D12 caps mesh outputs at 32 KiB. With `LARP_MESH_THREAD_BOUNDS` (default on) the declared maxima are cut to the thread count, since lane n writes only vertex n and primitive n; if still too big, unread output columns of the linked pixel shader are dropped (`linked_exports`), else refuse. Without exact counts (`LARP_MESH_EXACT` off) it sets the output counts to the declared maxima and first culls every primitive (indices 0,0,0) so unwritten primitives are not drawn as garbage triangles (`mesh_pre_cull`, `lower.rs:8106-8138`).
- `mesh_thread`, `wave`, `lane_index` (`lower.rs:8142-8180`).

### Quad and lane reads (`lower.rs:8182-8575`)
- `quad_pick` (`lower.rs:8184-8204`): read from a computed quad lane: 4 `quadReadLaneAt` + 4 selects.
- `quad_read(x, pick)` (`lower.rs:8214-8266`): a fixed pattern per quad position. One lane for all: one `quadReadLaneAt` (marking the block whole-quad when the `IDIOMS` option is on). Otherwise uses `quadOp` across X, Y or diagonal and picks by `quad_position`.
- `quad_lanes(v, x)` (`lower.rs:8280-8322`): a compute shader sampling with implicit derivatives (the console takes them from lanes 4k..4k+3) reads lanes 0, 1, 2 of the quad with `waveReadLaneAt`, where every lane is present.
- `quad_position` (`lower.rs:8327-8343`): computed once at entry with 3 quad reads.
- `quad_live(v)` (`lower.rs:8361-8405`): after a `discard` (kill), whether any lane of the quad is still live (so derivatives keep working, like the console's whole-quad mode). Helper lanes count as dead. Two `quadOp` swaps and ORs. With `KILLS_GO_ON`, or where quads may be split, it is simply true (every lane runs on until the export discards it). Counts go to `LIVE_QUADS`.
- `helper_reads_own` (`lower.rs:8417-8424`): in pixel shaders a helper lane's `v_readfirstlane` returns its own value. Without this, waterfall loops ran to `LOOP_LIMIT` in helper lanes, draws took 0.3 to 1.3 s each and then the device hung (DEVICE_HUNG).
- `first_lane(x, guard)` (`lower.rs:8429-8456`): the console reads the first lane of EXEC; a lane that arrived with EXEC off does not count. Uses a ballot of the guard, `FirstbitLo` on both words, and `waveReadLaneAt`.
- `lane_reads` (`lower.rs:8476-8553`, `BATCHED_LANE_READS`): in split mode, the lane that owns a value stores it to LDS, barrier, everyone loads; later `v_readlane_b32` of the same lane in the block are fetched in the same round.
- `float_of`, `vgprs` (`lower.rs:8556-8575`).

### LDS instructions: `ds` (`lower.rs:8577-8931`)
- `ds_swizzle_b32`: quad mode (pixel) through `quad_read`; otherwise compute the source lane (quad pattern or and/or/xor masks) and `waveReadLaneAt`. With the per-shader `swizzle_exec` rule, inactive source lanes give 0.
- `ds_bpermute_b32` (`lower.rs:8669-8708`): each lane reads the lane at `(addr+offset)/4` within its 32-lane half (no LDS touched). The comment notes that the title's checkerboard shadow-mask generators use it; before, every shadowed light was multiplied by an empty mask.
- Plain reads/writes (`lower.rs:8829-8871`): `ds_read_b32/b64/b96/b128`, `read2`, `read2st64`, writes likewise, one LDS dword load/store each; writes are inside a guarded branch. With `IDLE_LDS_READS`, inactive lanes read dword 0.
- Bytes and halves (`lower.rs:8754-8828`): reads shift and mask; `_d16`/`_d16_hi` keep the other half. Writes of bytes/halves are two atomics (AND to clear, OR to set) so neighbouring lanes' bytes survive.
- Atomics (`lower.rs:8872-8931`): add, sub, and, or, xor, min/max signed and unsigned, exchange, compare-store. `ds_max_f32`/`ds_min_f32` are compare-exchange loops around `lds_float_pick`, which reproduces RDNA 2's NaN and -0 ordering (`lower.rs:8965-9034`). With the by-hash rule `EXCHANGED_ADDS`, `ds_add_u32` becomes a CAS loop (`lds_exchanged_add`, `lower.rs:8938-8952`).
- Shortcut: LDS addresses are assumed dword-aligned and in bounds (`lower.rs:8723-8724`).

## File by file
- **`crates/larp-shader/src/emit/lower.rs` lines 7009-9038**: everything above, from `group_sync` to `lds_float_pick`. No tests in this range.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `group_sync` | `lower.rs:7009` | Group barrier with LDS fence |
| `exchange_halves` | `lower.rs:7101` | Swap a value between two half-waves |
| `wave_wide` | `lower.rs:7276` | Branch decided by the whole console wave |
| `guard` | `lower.rs:7357` | Per-lane EXEC condition |
| `gone_site` | `lower.rs:7424` | "No lane left" for stripped branches |
| `settle_left` | `lower.rs:7631` | Retry request for stripped regions |
| `write_f` | `lower.rs:7840` | Float result with omod/clamp |
| `begin_guarded` | `lower.rs:7911` | Branch around side effects |
| `thread_id` | `lower.rs:7962` | Console thread ids |
| `mesh_prologue` | `lower.rs:8037` | Mesh output counts and pre-cull |
| `quad_read` | `lower.rs:8214` | Pixel quad swizzles |
| `quad_lanes` | `lower.rs:8280` | Compute derivatives |
| `quad_live` | `lower.rs:8361` | Quad liveness after discard |
| `helper_reads_own` | `lower.rs:8417` | Hang fix for helper lanes |
| `first_lane` | `lower.rs:8429` | `v_readfirstlane` under a guard |
| `ds` | `lower.rs:8578` | All LDS instructions |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `LARP_PINGPONG_EXCHANGE` | on | Two-bank LDS exchanges; fewer barriers | `lower.rs:7029-7038` |
| `LARP_MESH_THREAD_BOUNDS` | on | Cut mesh maxima to the thread count | `lower.rs:8059-8062` |
| `MESH_OUTPUT_LIMIT` | 32 KiB | D3D12 mesh output cap | `lower.rs:8049` |
| Mesh limits | 128 threads, 256 vertices/primitives, triangles only | Refuse beyond | `lower.rs:8039-8044` |
| by_hash `swizzle_exec`, `exchanged_adds`, `BATCHED_LANE_READS` | off | Per-shader behaviour | `lower.rs:8617`, `lower.rs:8918`, `lower.rs:8469` |
| `IDIOMS` shader option | from `shader_opt()` | Mark whole-quad blocks | `lower.rs:8223` |

## Log messages
None written. Refusals: "a wave-wide branch on a scalar condition", "a wave-wide branch where not every lane runs", "a branch left out before a meeting where not every lane runs", "a meeting inside a load that a wave with no lane left skips", "a branch left out whose region wakes lanes it had masked", "a float result outside a VGPR", "integer output modifiers", "a cross-lane operation in a mesh shader", "a cross-lane operation outside compute", "a mesh shader not drawing triangles", "a mesh shader beyond the host's limits", "linked mesh outputs exceed the host's 32 KiB limit", "GDS", "LDS the program does not allocate", "an LDS read of bytes or halves", "an LDS operation".

## Performance
- **Every exchange is two group barriers** (one with ping-pong), plus an LDS store and loads. On an RTX 2070 a barrier makes every warp of the thread group wait for the slowest; with only 32-wide warps, a console 64-lane compute shader with many wave-wide branches, mask reads or reductions can be dominated by these. `exchange_halves_2`, batching and ping-pong reduce the count.
- **Stripped-form votes** (`gone_site`) add another store/barrier/load/barrier per left-out branch when the region holds a meeting.
- **Guards are mostly selects** (cheap). Side effects use real branches (`begin_guarded`), which diverge only when lanes disagree.
- **Mesh shaders without exact counts declare the maximum outputs** and cull unused primitives. The comment (`lower.rs:8032-8036`) admits this "costs the host the unused vertex and primitive slots". With `LARP_MESH_THREAD_BOUNDS` the maxima are trimmed; `LARP_MESH_EXACT` passes real counts. NVIDIA Turing supports mesh shaders natively but per-primitive culling with degenerate triangles still costs rasteriser setup **(unsure of the exact cost)**.
- **Quad ops** (`quadReadLaneAt`, `quadOp`) are cheap on NVIDIA (shuffle instructions).
- **Sub-dword LDS writes are two atomics**: slower than one store, but only for byte/half writes.
- **Float LDS min/max and exchanged adds are CAS loops**: slow under contention.
- `thread_id` divisions are by constants (cheap multiply-shift), computed once at entry.

## Risks, bugs and oddities
- `ds_bpermute` shortcut: a source lane that left by a branch is read as the host gives it; the console reads 0 (`lower.rs:8677-8679`) (low).
- `quad_live` approximation where quads may be split (`lower.rs:8355-8359`): killed lanes run on until export (low visual risk; small perf cost).
- `quad_lanes` shortcut: reads lanes "here" where neither block runs every lane (`lower.rs:8278-8279`): derivatives in such compute samples may be wrong (low).
- `lds_float_min_max` ignores denormal flushing (`lower.rs:8963-8964`) (low).
- LDS accesses are assumed in bounds (`lower.rs:8723-8724`); an out-of-bounds console access reads 0, on the host it is undefined (medium: could cause rare corruption).
- Duplicate comment line `// ---- instructions ----` (`lower.rs:9036-9037`), cosmetic.

## How it could be improved
1. **Count barriers per shader and report the top shaders** by barriers times dispatch size; target those with by-hash rules (local waves, made values). **[low-end] [maintainability]** impact high, effort small-medium.
2. **Use `WaveReadLaneAt` across halves for 32-wide groups instead of LDS** (already done for groups of 32 via `small`); extend to groups where both halves share a warp on hosts that run wave64 (AMD only). For NVIDIA the real fix is lane pairs. **[low-end]** impact medium, effort large.
3. **Pass exact mesh counts by default** once `LARP_MESH_EXACT` is proven, so NVIDIA does not process maximum-size meshlets. **[low-end] [pop-in]** impact medium, effort medium.
4. **Merge the AND/OR atomic pair for sub-dword LDS writes** into a single `InterlockedCompareExchange` loop only when needed, or a plain store when the program writes whole dwords per lane. **[low-end]** impact low, effort small.
5. **Bounds-mask LDS indices** (`index & (lds_dwords-1)` or compare) for safety, matching console reads of zero. **[stability]** impact low, effort small.

## Related
- [[larp-shader - lower 02 (lane, wave and LDS analysis)]] (where barriers are planned)
- [[larp-shader - lower 04 (setup, sections and the run loop)]] (LDS slot reservation)
- [[larp-shader - lower 06 (operands and float helpers)]] (`wave_base`, `console_lane`)
- [[larp-shader - lower 08 (instruction dispatch and scalar ALU)]]
- [[larp-shader - lower 12 (exports, control flow and phis)]]
- [[larp-shader - emit bitcode (DXIL module writer)]], [[larp-shader - mesh shader exact output counts (meshexact.rs, meshcounts.rs)]]
