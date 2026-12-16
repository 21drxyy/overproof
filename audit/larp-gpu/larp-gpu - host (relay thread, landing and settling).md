---
crate: larp-gpu
files:
  - crates/larp-gpu/src/host.rs lines 7203-8098 (of 19951)
lines: 896
tags: [audit, audit/larp-gpu, topic/frame-submission, topic/threads, topic/copy-back, topic/diagnostics]
aliases: [relay thread, larp-relay, larp-land, larp-late-wait, lander, late_helper, relay_worker, relay_wait, MMCSS, LARP_MMCSS_RELAY, thread priority, avrt.dll, hand_back, relay_hand_back, read_backs, declared_writes, late_line, submissions sent ahead per frame, LARP_COALESCE_SENDS, PreludeSends, prepend_batch, CutExecuted, mesh_shader_support, mip_texture_slot]
---
# The relay threads: landing flights, waiting for them, and copy-back

**In one paragraph:** When Overproof sends a submission to the GPU without waiting (a "flight", see [[larp-gpu - host (submission, flights and the relay)]]), somebody has to notice when the GPU is done and finish the job: copy what the shaders wrote back into the game's memory, run texture read-backs, signal fences the game is waiting on, and recycle the command lists. This part of `host.rs` starts the three helper threads that do this (`larp-relay`, `larp-land`, `larp-late-wait`), contains the function the submitting thread uses to **wait** for them when it must (`relay_wait`), the copy-back helpers, the big per-frame log block that explains where time went, and a few small helpers for combining the layer's own small command lists into the submission's single `ExecuteCommandLists` call.

## At a glance
| | |
|---|---|
| Job | Start relay threads; land flights; reset landed lists; wait for flights (settles); copy shader writes and read-backs into game memory; per-frame relay statistics; batching helper lists |
| Runs on | `larp-relay` (lands flights), `larp-land` (resets landed lists), `larp-late-wait` (re-checks queues after a landing); all started once, never end. `relay_wait` runs on the submitting thread |
| Hot path? | Yes: every flight passes through `relay_worker`; `relay_wait` is the main CPU-waits-for-GPU point |
| Depends on | [[larp-gpu - shadow]], [[larp-gpu - list]] (`recycle`), [[larp-gpu - queue]] (`release_held`), [[larp-gpu - copyback]], [[larp-gpu - stall]], [[larp-gpu - mips]], [[larp-gpu - heapfeed]] |
| Used by | `Host::submit`, `Host::settle`, `Host::relay_land` (in the `impl Host` notes) |

## How it works

### Thread priority (`boost_mmcss_games`, `host.rs:7203-7290`)
The relay and lander threads raise themselves to `THREAD_PRIORITY_ABOVE_NORMAL` by default. With `LARP_MMCSS_RELAY=1` (and not on Wine) they instead register with the Windows Multimedia Class Scheduler ("MMCSS") as a "Games" task through `avrt.dll`, which is loaded dynamically so it is not a hard dependency (`avrt_fns`, `host.rs:7215-7234`). The comment says the default avoids priority inversions MMCSS real-time priority can cause, especially on Intel hybrid CPUs. `MmcssGuard` reverts the registration when dropped.

### The three threads (`late_threads`, `host.rs:7344-7360`)
Started once:
1. `larp-late-wait` (`late_helper`, `host.rs:7326-7340`): sleeps until `line.poke` is set, then calls `crate::queue::release_held` so queues blocked on something a landing satisfied can continue. Failure to start is only a warning.
2. `larp-land` (`lander`, `host.rs:7303-7321`): takes every landed flight's host lists in one go and recycles them (`crate::list::recycle`: descriptor slots, scratch chunks, allocator leases). Kept separate so a wait elsewhere never lets landed lists pile up. Failure to start is fatal.
3. `larp-relay` (`relay_worker`, `host.rs:7415-7484`): loops: if the line is empty, sleep on `RELAY_MOVED`; otherwise read both queues' completed fence values, compute how many items at the front are `landable`; if some, mark `settling`, take them, note their bottom-of-pipe writes as `in_hand`, and call `Host::relay_land`; if none, wait on the first unfinished flight's fence with `wait_card` (see `cardwait.rs` in [[larp-gpu - host (tests and wait test support)]]) and count the idle time in `RELAY_STATS[2]`. It never takes the submission lock. Failure to start is fatal.

All three call `frame_thread()` first so `larp-hle` can pin them next to the game's threads.

### Waiting for flights (`relay_wait`, `host.rs:7366-7393`)
Used by settles. If the condition is not already met: count the settle and its reason, tell `crate::queues` if a compute flight was in the air, stop counting "working" time, wait on `LINE_LANDED` until the condition holds, then add the time to `LATE_STATS[12]`, `LATE_WAITED[why]`, `SUBMISSION_US[1]` and the hitch bucket `HITCH_GPU_WAIT`. This is where "the CPU waited for the GPU" time is recorded.

### Copying shader writes back (`relay_hand_back`, `hand_back`, `declared_writes`)
- `declared_writes` (`host.rs:7827-7858`): from the submission's `GpuWrite` steps and card-declared ranges, a deduplicated list of ranges per host copy (`push_declared_range`, `host.rs:7806-7823`).
- `hand_back` (`host.rs:7901-7941`): used when a submission was waited for. Joins only overlapping ranges per copy (the comment: the world declares dozens of almost identical views of a 174 MB heap; comparing each whole cost 0.3-0.5 s a frame), finds differing pieces on several threads (`crate::shadow::find_all`), merges them into game memory, then marks the ranges done. Copies in card memory are skipped (handled by `Host::card_back`).
- `relay_hand_back` (`host.rs:7491-7527`): the relay version: uses `relay_merge`, which never writes the host copy (the GPU might still be writing it for a later flight), and leaves the "done" step to each flight's `release`.
- `read_backs(list)` (`host.rs:7867-7897`): after a list runs, copies texels from the layer's read-back buffers into game memory row by row (256-byte aligned source rows), and lands `crate::copyback` texture and readback-object copies. The comment notes that before this was added to the relay path, the game read buffers nobody wrote (the exposure metering's two small float targets, every frame), which would cause wrong auto-exposure.

### The per-frame relay log (`late_line`, `host.rs:7531-7802`)
Printed with the frame line when the relay is on. Release builds print:
- `submissions sent ahead per frame: X in Y settles, Z ms waiting for the card in them; settled for: ...` with each reason.
- `landed lists: at most N waiting at once for their reset, ... ms the longest ...; waiting to look at what queues hold, per frame: ...`.
- `of the waiting for the card in settles, per frame, by what settled: ...` (milliseconds per reason).
- `the relay per frame: N flights landed in M landings ...; that thread waited X ms for the card with nothing to land and Y ms for fetches ...`.
- `card copies' pieces fetched inside their flights per frame: ...` (when in-flight fetch is on).
- `title bytes put in under flights' shader writes per frame: ...`.
Diagnostics builds add many more lines (settles for title memory read, fills done on the card, constant views, refreshes spread over threads, shader-written ranges declared, kernel reads not in place, done on the card instead of settling, steps taken off the plan, first blocked step).

### Folding helper lists into the submission (`coalesce_sends`, `PreludeSends`)
- `LARP_COALESCE_SENDS` (default on; `0/off/false/no` disables) (`host.rs:7947-7953`): helper lists recorded during a graphics submission (object sends, texture drains, mip uploads, readback uploads) are **prepended** to the submission's own `ExecuteCommandLists` call instead of each being its own call. Each `ExecuteCommandLists` on vkd3d-proton is a `vkQueueSubmit`, which is expensive.
- `PreludeSends` (`host.rs:7995-8023`): those lists, mip handles to report as sent, and the heap scatter whose fence must be signalled after; `prepend_batch` (`host.rs:8027-8037`) inserts them and shifts group-end indices.
- `mip_texture_slot` (`host.rs:7961-7989`): dedupe textures in a mip upload drain: linear scan of the first `MIP_SCAN` = 4, then a hash index.
- `CutExecuted` (`host.rs:8044-8066`): makes sure `crate::heapfeed::executed(number)` fires once a "cut" submission is handed to the GPU, even on early return (issue #5707: otherwise the heap feeder's direct writes fell back forever).

### Mesh shader support (`mesh_shader_support`, `host.rs:8071-8097`)
Checks `D3D12_OPTIONS7.MeshShaderTier` and Shader Model 6.6; used offline too (works on WARP). The RTX 2070 (Turing) supports mesh shaders.

## File by file
- **`host.rs` lines 7203-8098**: MMCSS/priority helper, the three relay threads, `relay_wait`, `RelayFetch` struct (the relay's own list, fence, event and buffer for old-way fetches, `host.rs:7398-7406`), `relay_worker`, copy-back helpers, `late_line`, `declared_writes`, `read_backs`, `hand_back`, coalescing helpers, `CutExecuted`, `mesh_shader_support`. Tests for `prepend_batch`, `mip_texture_slot` are at the end of `host.rs` (see [[larp-gpu - host (tests and wait test support)]]).

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `boost_mmcss_games`, `MmcssGuard` | `host.rs:7258`, `host.rs:7238` | Raise relay thread priority |
| `lander` | `host.rs:7303` | Recycles landed lists |
| `late_helper` | `host.rs:7326` | Re-checks blocked queues after landings |
| `late_threads` | `host.rs:7344` | Starts the three threads |
| `relay_wait` | `host.rs:7366` | Submitting thread waits for landings |
| `relay_worker` | `host.rs:7415` | Lands flights in order |
| `relay_hand_back`, `hand_back` | `host.rs:7491`, `host.rs:7901` | Shader writes into game memory |
| `late_line` | `host.rs:7531` | Per-frame relay log |
| `declared_writes` | `host.rs:7827` | Ranges shaders may write |
| `read_backs` | `host.rs:7867` | Texture read-backs into game memory |
| `coalesce_sends`, `PreludeSends`, `prepend_batch` | `host.rs:7947`, `host.rs:7995`, `host.rs:8027` | One ExecuteCommandLists per submission |
| `CutExecuted` | `host.rs:8044` | Heap feeder bookkeeping guard |
| `mesh_shader_support` | `host.rs:8071` | Feature query |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `LARP_MMCSS_RELAY` | off | `1/on/true`: register relay/lander with MMCSS "Games" instead of above-normal priority | `host.rs:7260` |
| `LARP_COALESCE_SENDS` | on | `0/off/false/no`: each helper list gets its own ExecuteCommandLists | `host.rs:7950` |
| `MIP_SCAN` | 4 | Linear scan length before indexing | `host.rs:7957` |

## Log messages
- `submissions: sent to the card without a wait for each, landed by a thread of their own` (debug, once).
- `submissions: no thread to look at what queues hold once flights land` (warn).
- Fatal: `no thread to reset the lists of landed submissions`, `no thread to land submissions sent ahead`, `no event for the thread that lands submissions sent ahead`.
- `host device: mesh shaders` (info, `supported=true/false`).
- The `late_line` family (see above). **Search "settles" and "the relay per frame" in launcher.log to see how often the CPU waited for the GPU and why.**

## Performance
- Three extra threads; on the 6-core/12-thread 5600G they mostly sleep. `relay_worker` does the copy-back work (merges) that used to happen on the submitting thread, so it moves CPU cost off the critical path.
- The relay thread runs above normal priority by default; on a fully loaded 6-core CPU this helps flights land promptly so the submitting thread is not blocked by `LATE_MOST`.
- `relay_wait` is where GPU-bound frames show up as CPU waiting. For the owner (GPU-limited at 15-25 fps), large "waiting for the card in settles" numbers are expected and mean the GPU is the limit, not a bug.
- Coalescing helper lists saves a `vkQueueSubmit`/`ExecuteCommandLists` per helper; good for CPU time.

## Risks, bugs and oddities
- `relay_worker` falls back to `sleep(1 ms)` polling if `SetEventOnCompletion` fails (`host.rs:7477-7479`); fine but could spin at 1 kHz on a broken driver. Low.
- `read_backs` silently skips a buffer if `Map` fails (`host.rs:7888`); the game would then read stale data with no log. Low-medium.
- `late_line` resets many counters with `swap(0)`; anything else reading them would see zeros. Expected.
- If `larp-late-wait` fails to start, queues waiting on landings may only be re-checked from other paths (warn only). Low.

## How it could be improved
1. **[stutter]** Log a warning (rate-limited) when `read_backs` cannot map a buffer, since it means wrong data reaches the game (e.g. exposure). Impact low, effort small.
2. **[low-end]** On 6-core CPUs, consider pinning `larp-relay` to a core not used by the game's heaviest threads (the hook `frame_thread` already exists); measure with the "the relay per frame" line. Impact low-medium, effort small.
3. **[stutter]** Add the `late_line` settle totals to the on-screen overlay. Impact medium, effort small.
4. **[maintainability]** `late_line` indexes counters by bare numbers (`s[15]`, `c[8]`); named constants would prevent mislabelled lines. Impact low, effort small.

## Related
- [[larp-gpu - host (submission, flights and the relay)]]
- [[larp-gpu - host (card-memory copies, compare and fetch)]]
- [[larp-gpu - host (tests and wait test support)]]
- [[larp-gpu - shadow]], [[larp-gpu - copyback]]
