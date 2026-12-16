---
crate: larp-shader
files:
  - crates/larp-shader/src/emit/lower.rs lines 1220-3045 (of 19945)
lines: 1826
tags: [audit, audit/larp-shader, topic/shader-translation, topic/wave-size, topic/lds]
aliases: [Lower struct, lane regions, all_lane_blocks, wave_local, scalar_made, lds_meetings, lds_left_out, LOOP_LIMIT, loop limit, MaskData, round16, wave64 on wave32, console wave split, half wave LDS, quad_blocks]
---
# Shader lowering, part 2: the lowering state and the lane, wave and LDS analyses

**In one paragraph:** The console GPU runs shader threads in groups of 64 called "waves" (NVIDIA calls them "warps" and always uses 32). Many console compute shaders rely on all 64 threads moving in lock-step: they read each other's registers, count active lanes, or share LDS ("local data share", the fast on-chip scratch memory shared by a thread group, called groupshared memory in HLSL) without waiting. On an RTX 2070, whose warps are 32 wide, one console wave must be run as two host waves, and anything that crosses between the halves needs a barrier or a trip through LDS. This part of `lower.rs` defines the big `Lower` state object and the program analyses that decide where those barriers are needed, which values are the same in every lane (so no exchange is needed), and when each 32-lane half can simply act as its own wave. It also defines the loop iteration limit that stops runaway loops from hanging the GPU.

## At a glance
| | |
|---|---|
| Job | Hold per-attempt lowering state; analyse control flow for per-lane regions, uniform values, wave-dependent values and LDS ordering |
| Runs on | Shader compile worker threads, once per lowering attempt (some once per program) |
| Hot path? | No (compile time). The decisions made here strongly affect GPU time of compute shaders on NVIDIA |
| Depends on | [[larp-shader - structure]] (`Structured`, `Bool`, `Atom`, `LaneExit`), [[larp-shader - ir]], [[larp-shader - wave and lane helpers (wave.rs, partial_wave_tests.rs, widen_tests.rs)]] (`wave::sections`, `Shape`), [[larp-shader - emit by_hash (per-shader fixes)]] |
| Used by | `Lower::new`/`run` ([[larp-shader - lower 04 (setup, sections and the run loop)]]), [[larp-shader - emit (translation entry and form selection)]] (calls `take_needs`, `branches_around`, `wave_local`, `lane_reads`) |

## How it works

### The `Lower` struct (`lower.rs:1220-1505`)
One `Lower` exists per lowering attempt. Its roughly 130 fields fall into groups:
- **Output and position**: `s` (the DXIL `Shader` builder), `block` (DXIL block per IR block), `cur`, `cur_ir`, `cur_site`, `cur_inst`, `tail`, `edges` (blocks inserted on edges), `rpo`.
- **Values**: `vals` (IR value to `Val`), `floats` (cached float bitcasts), `lane_bits`, `bools` (cached lane boolean code per block), `mask_phis`, `pending_masks`, `data_phis`, `read_phis`, `lane_fail` (values that failed per lane), `stale` (descriptor dwords that no program reads as numbers).
- **Resources and bindings**: `descriptors`, `scalar` (scalar memory addresses), `handles` (cached DXIL resource handles per block), `strides`, `shifts`, `constants`, `samplers`, the `promoted_*` maps, `bundle_first`, `raw_uav_shift_base`, `packed_shifts`, `half_views`, `half_accesses`, `constant_reads`, `slot_entries`, `halves_only`, `user_data`, `user_reads`, `user_zero`.
- **Wave splitting (console wave64 on 32-lane host)**: `split_lds`, `lds_meet`, `lds_left`, `lds_counts`, `exchange` (LDS dwords used to swap values between halves), `local`, `local_ok`, `local_any`, `uniform`, `alike`, the `batch_*` and `exchange_bank_*` fields (ping-pong banks so successive exchanges need fewer barriers), `own_bits`, `clane` (console lane 0..63), `pair`, `halves`, `wave_base`, `made_of`/`made`/`scalars`/`free*` (values computed from scalars so no exchange is needed).
- **Stripped-branch handling**: `left`, `inner`, `ways`, `gone`, `ask`, `together`, `wavewise`, `gone_slot`, `gone_wave`, `gone_bank_*`, `every`, `span`, `live_guards`.
- **Pixel quads**: `quad_live`, `quad_live_on`, `quad_whole`, `quad_pos`, `quad_every`.
- **Misc**: `sections` (whole-wave sections), `section_out`, `code_table` (constants embedded in the shader code), `counters` (loop iteration counters), `abort`, `rules` (per-shader overrides from [[larp-shader - emit by_hash (per-shader fixes)]]), `meets`, `round16`/`mode16`, `ray_queries`, mesh-exact fields, `f16_sites`, `has_class_check`.

### 16-bit rounding mode tracking (`lower.rs:1507-1567`)
The console can switch 16-bit float rounding between "nearest even" and "toward zero" with `s_round_mode` or `s_setreg` on the MODE register. `round16_after` (`lower.rs:1510-1533`) computes the mode after one instruction; `round16` (`lower.rs:1539-1567`) propagates it over the control-flow graph to a fixed point, giving `None` where paths disagree. Programs start at nearest-even (the title's program records hold FLOAT_MODE 0xC0, `lower.rs:1537-1538`). This lets the f16 conversion pick a cheap native conversion when the mode is known (see part 6).

### `Gone` and `Span` (`lower.rs:1569-1594`)
The decoder can produce a "stripped" form of a program where branches that skip code when no lane is active ("early-outs") are left out. `Gone` holds per-branch facts: whether the whole wave has no lane left, whether this lane has left, and whether the branch was an early-out that ended the wave. `Span` groups memory loads that the console would have skipped into their own block, so a wave with no lane left does not perform them (saves memory traffic and avoids reading garbage addresses).

### `LOOP_LIMIT` (`lower.rs:1596-1603`)
`LOOP_LIMIT = 1 << 20` (1,048,576) iterations per entry into a loop is the nominal value, but when `super::loop_limit()` returns it unchanged, `count_iteration` actually uses much smaller per-stage caps: 128 in pixel shaders, 256 in vertex/mesh, 4,096 in compute (`lower.rs:18113-18118`, see [[larp-shader - lower 12 (exports, control flow and phis)]]). The console runs a loop as long as its data says; if the host has not yet mirrored the data (a null view reads zero), a loop counter could reach 4 billion and the PC GPU would hang until Windows resets the driver (TDR, device lost). A lane that reaches the limit leaves the program as killed (pixels are discarded). Each loop header gets an extra counter phi, an add and a compare (see part 12). This costs a few ALU ops per iteration; cheap, and it prevents device-lost crashes.

### `MaskData` (`lower.rs:1605-1624`)
How lane masks are allowed to become numbers:
- `Console` (compute programs that declare the console's wave size): host lane n is console lane n, ballots are exact.
- `Host` (pixel and vertex): ballots over whatever the host's wave is. Only uses that mean the same on any wave size are allowed: counts, first lane, count of lanes below, equality.
- `None` (mesh): no host wave size can be declared.
Errors `LANE_MASK` ("a lane mask read as data") and `MASK_ELSEWHERE` (`lower.rs:1627-1630`).

### Lane regions (`lower.rs:1632-1829`)
- `all_lane_blocks` (`lower.rs:1637-1646`): per block, "every lane of the wave runs it". A block is excluded if it lies inside any per-lane branch's region.
- `branch_regions` (`lower.rs:1656-1785`): for each per-lane branch, the blocks reachable from it that do not post-dominate it (a block post-dominates the branch if every path from the branch to the end passes it). Post-dominators are computed with flat u64 bitsets, no allocation in the inner loop (`lower.rs:1679-1713`). Under `with_console_branches` (`CONSOLE_BRANCHES`) it also handles loops each lane leaves on its own, using `st.wave_any` to know which side the console wave takes as soon as one lane wants it (`lower.rs:1733-1781`).
- `own_loop_tests` / `own_loop_blocks` (`lower.rs:1794-1829`): blocks of loops where each lane leaves on its own (threads pass through them a different number of times; group barriers cannot sit there).
- `quad_blocks` (`lower.rs:1838-1911`): blocks where the 4 lanes of a pixel quad are together (all or none). Needed for derivatives (`ddx`/`ddy`) and quad swizzles. A kill's exit is not followed since a quad leaves whole or not at all.
- `scalar_escapes` (`lower.rs:1919-1970`): scalar values written inside a per-lane region and read outside it. On the console one value exists per wave; on the host, threads that skipped the region hold another value. Returned as (writer offset, reader offset) pairs for diagnostics.
- `branches_around` / `branches_around_of` (`lower.rs:1976-1999`): which per-lane branches must be taken wave-wide so that every lane reaches blocks that need two host waves to meet. With the `ALIKE` per-shader rule it asks `super::alike` instead.
- `needs_every_lane` (`lower.rs:2003-2005`): recognises refusals that a retry with branches taken wave-wide could fix.

### Thread-local feedback (`lower.rs:2007-2044`)
`with_split_joins` (make descriptor joins per-lane non-uniform handles), `take_needs` (blocks where the last lowering wanted every lane), `take_live_quads` (kill statistics), `need(block)`.

### `lane_uniform` (`lower.rs:2052-2099`)
Finds VGPR (vector register) values that are the same in every lane: written unguarded from scalars, constants or other such values, without DPP/SDWA/lane ops; phis count only if every predecessor is an all-lane block. If a value is the same in every lane, a "read first lane" of it needs nothing from the other host wave: no LDS exchange, no barrier.

### `scalar_made` (`lower.rs:2101-2315`)
The console compiler often computes scalar maths in vector registers (there are no scalar float ops) and pulls the result back with `v_readfirstlane_b32`. On a split wave that read would normally need an exchange (two to four group barriers). `scalar_made` finds such values: made by a list of "plain" ops (`PLAIN`, `lower.rs:2132-2142`: moves, f32 add/mul/fma/rcp/rsq/sqrt/min/max, int add/sub/mul/shift/logic, converts), buffer loads at made addresses, or `image_load` at made coordinates. It taints scalars derived from per-lane sources (`lower.rs:2148-2171`) and checks with `covers` (`lower.rs:2187-2217`) that the lanes active at the read were active at every write (using boolean implication on guards). Result: those reads are recomputed in every thread instead of exchanged.

### `wave_local` (`lower.rs:2317-2682`)
Decides if a console wave64 compute program can run with each 32-lane host wave as its own wave ("local waves", no exchange, no barriers). Allowed only for the common "allocation idiom": count active lanes (`s_bcnt1`), first lane does one atomic add on a shared counter to reserve slots, every lane takes `base + prefix` (`v_mbcnt`). It tracks each value's kind (`Wave::Plain/First/Total/Prefix/Base/Mixed`) through a step function (`lower.rs:2383-2527`) that knows the arithmetic allowed for each kind (add, sub, mul, shifts, `v_lshl_add_u32`, `v_mad_u32_u24`, atomics matched to the reduction op). Inside whole-wave sections it uses the simulated shapes (`lower.rs:2552-2575`). Runs up to 16 passes to a fixed point, then a checking pass that returns the offset and reason of the first bad use (`lower.rs:2666-2682`). Messages: "a wave's first-lane number used as data", "a count or sum over the wave used as data", "a count or sum over the lanes below used without a reserved base", "a value that depends on the wave on some paths only", "a write by the wave's first lane other than its reservation".

### LDS meetings (`lower.rs:2684-2933`)
When one console wave is split into two host waves, LDS writes by one half might not be visible to the other half when the console would have seen them. The fix is a group barrier ("meeting", mode `MEETING_MODE = 1 | 8`: wait for group plus shared-memory fence, `lower.rs:2686`) between any write and a later read.
- `lds_meetings` (`lower.rs:2710-2798`) groups non-all-lane blocks into regions (union-find), marks regions that read or write LDS, and puts meetings at the edges into and out of them. A region that both reads and writes LDS is refused unless it is one block entered only by one half of the wave (`if (lane < 16)`), proved with `half_atoms`/`holds_only_with`.
- `lds_left_out` (`lower.rs:2857-2933`) removes meetings that are not needed: if no LDS write can have happened since the last meeting on any path, a meeting before a read is dropped. Fixed-point data-flow over "dirty" state.
- `half_lane` / `half_atoms` / `holds_only_with` (`lower.rs:2938-3010`): find lane-number compares that only one half passes (`lane < 32` etc.).
- `lane_constant_masks` (`lower.rs:3014-3042`): whether guards use opaque or constant lane sets, which need each lane to test its own console lane bit.

## File by file
- **`crates/larp-shader/src/emit/lower.rs` lines 1220-3045**: the `Lower` struct, round-mode propagation, `Gone`/`Span`, the loop limit, mask policies, and the program analyses listed above. No tests in this range.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `Lower` | `lower.rs:1220` | All state of one lowering attempt |
| `round16` | `lower.rs:1539` | 16-bit float rounding mode per block |
| `LOOP_LIMIT` | `lower.rs:1603` | 2^20 iterations then the lane is killed |
| `MaskData` | `lower.rs:1610` | How lane masks may become numbers |
| `all_lane_blocks` | `lower.rs:1637` | Blocks every lane runs |
| `branch_regions` | `lower.rs:1656` | Region of each per-lane branch |
| `quad_blocks` | `lower.rs:1838` | Blocks where pixel quads are whole |
| `scalar_escapes` | `lower.rs:1919` | Scalars leaking out of per-lane regions |
| `lane_uniform` | `lower.rs:2052` | Vector values equal in all lanes |
| `scalar_made` | `lower.rs:2131` | Vector values computed only from scalars |
| `wave_local` | `lower.rs:2346` | Can each host half-wave act alone? |
| `lds_meetings` | `lower.rs:2710` | Where split halves must barrier for LDS |
| `lds_left_out` | `lower.rs:2857` | Barriers that can be skipped |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `LOOP_LIMIT` (constant) | 1,048,576 | Loop iterations before a lane is killed (overridable per shader via `super::loop_limit`) | `lower.rs:1603` |
| `MEETING_MODE` (constant) | `1 | 8` | Barrier kind added for LDS meetings | `lower.rs:2686` |
| `wave_local` passes | 16 | Fixed-point passes before giving up with MIXED | `lower.rs:2670` |
| Per-shader rules `ALIKE`, `OWN_BARRIERS`, `HALF_WAVE_LDS` | off | from [[larp-shader - emit by_hash (per-shader fixes)]] | `lower.rs:1995`, `lower.rs:2354`, `lower.rs:2940` |
No environment variables are read in this range.

## Log messages
No direct log writes. Refusal strings that appear in translation logs: "a lane mask read as data", "a lane mask holding lanes elsewhere read as data", and the five `wave_local` reasons above.

## Performance
- **Biggest RTX 2070 factor in this range: wave64 on a 32-wide GPU.** NVIDIA Turing always runs 32-thread warps. Every console wave64 compute shader whose lanes talk to each other must either (a) run as two warps that exchange through groupshared memory with `GroupMemoryBarrierWithGroupSync` pairs, or (b) run "local" (each warp alone), or (c) use lane pairs (each host thread does two console lanes, see part 3). Option (a) costs two group barriers per exchanged value plus LDS traffic, and barriers stall all warps of the group. The analyses here (`lane_uniform`, `scalar_made`, `lds_left_out`) exist to remove as many of those barriers as possible.
- LDS meetings: each kept meeting is a full group barrier with a memory fence. `lds_left_out` removes ones before reads with no write since the last meeting.
- Compile time: `branch_regions` uses bitsets and is O(n^2/64) per fixed-point round; `scalar_made`'s `covers` closure calls `onward` (a graph walk) inside nested loops, which can be slow for big programs (medium confidence). `wave_local` clones the whole `kind` map each pass (`lower.rs:2671`).
- `LOOP_LIMIT` adds one counter phi, one add and one compare per loop iteration on the GPU.

## Risks, bugs and oddities
- `wave_local` "shortcut" comments (`lower.rs:2343-2345`, `lower.rs:3279-3282`): a program that uses a wave-wide result as data for the whole wave (for example a tile maximum) silently gets per-half results under local waves. Visual bugs possible (medium confidence; only used for programs that otherwise fail).
- `lds_meetings` "shortcut" (`lower.rs:2701`): two writes in one region are assumed not to hit the same dword from both halves. A race could show as flicker (low confidence).
- `scalar_made` shortcut (`lower.rs:2128-2130`): with no lane active, console `v_readfirstlane` returns lane 0's register; the made value is given instead. Harmless in practice per the comment.
- Loops that legitimately run more than 2^20 iterations are cut short (`lower.rs:1602`). Unlikely in a game shader.
- Mojibake in comments (`â€“` at `lower.rs:1634`, `lower.rs:1789`, `lower.rs:3044`): an en dash saved in the wrong encoding. Cosmetic.

## How it could be improved
1. **Prefer lane pairs (one host thread runs console lanes n and n+32) over LDS exchange on NVIDIA** for programs that qualify, since a warp of 32 then is a whole console wave with no barriers. Measure which compute shaders take the exchange path today (log `lds_counts` and exchange counts per shader) and target the heaviest. **[low-end] [stutter]** impact high, effort medium.
2. **Log per-shader the number of barriers added (`meets`, `lds_counts`)** in the translation log and expose a summary, so the owner can see which compute passes are barrier-bound. **[maintainability] [low-end]** impact medium, effort small.
3. **Cache `onward` results in `scalar_made`** instead of recomputing a graph walk per site check. **[stutter]** (compile time) impact low-medium, effort small.
4. **Extend `lane_uniform` across loop-carried phis** where all incoming values are uniform and the loop is uniform (currently never, `lower.rs:2050-2051`), removing more exchanges. **[low-end]** impact medium, effort medium.

## Related
- [[larp-shader - lower 01 (overview, entry and retry loop)]]
- [[larp-shader - lower 03 (host switches and translation modes)]]
- [[larp-shader - lower 07 (cross-lane, guards and LDS)]] (where exchanges and meetings are emitted)
- [[larp-shader - wave and lane helpers (wave.rs, partial_wave_tests.rs, widen_tests.rs)]], [[larp-shader - emit wave analyses (alike and made)]], [[larp-shader - emit wave analyses (alike and made)]], [[larp-shader - loop and branch analyses (own_bits.rs, counted.rs, threading.rs)]], [[larp-shader - structure]]
