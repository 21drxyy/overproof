---
crate: larp-gpu
files:
  - crates/larp-gpu/src/host.rs lines 9671-12615 (of 19951)
lines: 2945
tags: [audit, audit/larp-gpu, topic/frame-submission, topic/cross-queue, topic/copy-back, topic/gpu-crash]
aliases: [Host::submit, submit, execute, execute_late, execute_late_group, execute_own, run_own, run_own_over_picture, settle, card_before, card_back, card_done, relay_land, relay_card_back, relay_card_inflight, read_now, order, send_groups, send_lists, graphics_send, graphics_lists, compute_lists, behind_fetch, sends_signal, tiles_send, LARP_TILES_AFTER_COPIES, title_ordered, removal_data, DRED report, page fault, log_messages, rtv, dsv, with_target_views, slow submission over 250 ms, device removed]
---
# Host methods (part 2): `submit`, landing, queue ordering and crash data

**In one paragraph:** This is the engine room. `Host::submit` takes the game's command lists for one submission and does everything needed to run them on the PC's GPU: decide whether it must wait for earlier GPU work, run the deferred CPU steps, upload changed data, fold barriers, set up GPU-side compares of card-memory copies, place cross-queue waits so the graphics and compute queues stay in the right order, and finally call `ExecuteCommandLists`. With the relay on (the default) it returns without waiting; the relay thread later calls `relay_land` to copy results back and tell the game the work is done. This block also builds the GPU crash report (DRED: which command and which memory address faulted) and hands out cached render-target and depth views.

## At a glance
| | |
|---|---|
| Job | Prepare and send a submission; send-ahead bookkeeping; landing flights; card-copy sync/compare/fetch; cross-queue waits; tile mapping order; fatal-crash report; RTV/DSV view cache access |
| Runs on | `submit` on the game's queue-submitting thread holding the submission lock; `relay_land`, `relay_card_back` on `larp-relay`; `rtv`/`dsv` on any recording thread |
| Hot path? | The hottest path in the layer: once per game submission (many per frame) |
| Depends on | Everything in the host notes, plus [[larp-gpu - shadow]], [[larp-gpu - watch]], [[larp-gpu - copyback]], [[larp-gpu - queues]], [[larp-gpu - cardzones]], [[larp-gpu - heapfeed]], [[larp-gpu - sparse]], [[larp-gpu - poolheap]], [[larp-gpu - bufobj]], [[larp-gpu - descriptor]] |
| Used by | [[larp-gpu - queue]] (the game's ExecuteCommandLists), presents in [[larp-gpu - host (presenting, frame meter and hitches)]], `crate::dlss`, `crate::dlssfg`, `crate::mips` |

## How it works

### `submit` step by step (`host.rs:11440-12313`)
1. `sendprep::begin()`; take the **submission lock** (`self.submitted`), note "working" (`host.rs:11450-11471`). The time from lock to start of real work counts as `HITCH_PRE_PREP`.
2. **Plan** (`prepare_copies`): snapshot the line of flights and gather all deferred steps; plan copy/refresh/fill on the card ([[larp-gpu - host (submission, flights and the relay)]]).
3. **Blocked?** A synchronous submission (`late=false`) settles everything (`WHY_SYNC`). A sent-ahead one waits only if `late_blocked` says so; for `WHY_READ` it waits just until the flights that write what it reads have landed (`host.rs:11481-11496`).
4. **Alias pool reset**: if `poolheap::reset_due()`, settle both queues and clear stale object views (`host.rs:11499-11509`).
5. **Sweep**: with `sweepfree` enabled the sweep runs every time, capturing what it frees; otherwise only when nothing is in the air, or by settling once every `SWEEP_SETTLE_MS` (`host.rs:11515-11534`).
6. Make waiting descriptor slots, return freed slots, take a submission number (`STARTED += 1`), order the graphics queue behind compute flights the game's waits named, compute `floor` (`title_ordered`), handle setup lists that sync (`host.rs:11539-11569`).
7. Start `PreludeSends` if coalescing; `object_send`; `shadow::preparing` (`host.rs:11573-11579`).
8. **First drain** (not for own submissions): heap, pieces, owned sends on the copy queue, flush, signal copies (`host.rs:11614-11627`), overlapping copy-queue work with the CPU preparation that follows.
9. **One write-watch query** for all refreshed ranges (`crate::watch::ask_once`); then `recheck_plan`, possibly a `WHY_READ` wait, and `stale_under_flights` possibly settling `WHY_STALE` and asking again (`host.rs:11633-11700`).
10. **Per list** (`host.rs:11719-11810`): wait for flights its CPU fills need (`Planned::Wait`); `run_deferred` (the steps); queue prelude work (repeat syncs, fills on the card); **fold barriers**: a list that only records barriers can be replayed in the prelude instead of being executed (`fold_barriers`, disabled when DRED notes are on); decide whether the native list is sent (`send_title_list`: not released, not folded, has GPU work); flush prelude into the previous open game list when possible; mark group ends after lists that end at a bottom-of-pipe value write.
11. Trailing prelude, `crate::copyback::behind` (copies of textures the game reads by raw address), flush the `Batch`, take shader-write snapshots (`host.rs:11811-11842`).
12. If the compare results area is over 1/8 taken (`card_results_low`, `host.rs:10069-10075`), settle (`WHY_MOST`).
13. `poolheap::send`, `texture_send`, buffer objects used under open write locks go up once each (`SENT_OBJECTS`), **second drain** (pieces, owned sends, heap), `heapfeed::cut`, `signal_copies`, sparse and alias-pool tile mappings (`host.rs:11861-11937`).
14. `declared_writes` and **`card_before`** (`host.rs:9681-10064`): sends changed CPU-side bytes of card-memory copies up, re-hashes them, records card-to-card copies (merged into one list when buffers are disjoint, else a separate list to get implicit state decay), and records the compare (and in-flight fetch) after the lists, appending to the tail list when possible.
15. Close the tail, append the compare list; `sends_signal` (or defer it to the first group when helpers were prepended) (`host.rs:11943-11955`).
16. **Cross-queue order** (`host.rs:11961-11997`): build `Touch` eagerly only if the other queue has flights; `graphics_lists` / `compute_lists` (or the cheap `compute_lists_no_flights`) put a `Wait` on the queue for the newest conflicting flight.
17. **Send** (relay on, `host.rs:11998-12103`): compute submissions take `QUEUE_ORDER` and wait behind the relay's last fetch (`behind_fetch`); prepend coalesced helpers; `behind_copies` (always, even for presents: the comment records an 0x887A0006 device hang when a 0.05 ms present freed copy-queue allocators mid-DMA); `send_groups` (signal after each value-write group); fire `CutExecuted`; collect closed ranges, read-back ranges, bottom-of-pipe writes with their group marks; record prep time (minus settles) as `SUBMISSION_US[0]` and `HITCH_PREP`; return `Sent`.
18. **Synchronous path** (`host.rs:12104-12312`): send and wait with `cardwait::wait` (1-second slices, device-removal checks, `LARP_CARD_WAIT_BOUND_S`) or plain wait; diagnostics timing per list; warn if the GPU took over 250 ms ("the host resets a device whose submission runs for about 2 s", Windows TDR); check device removal and build the crash report; `card_back`, `hand_back`, `card_done`; read-backs then bottom-of-pipe writes (read-backs first because the value write may tell the game the data is there); unlock and `bury`.

### Sending ahead and landing
- `execute(runs)` (`host.rs:10807-10809`): synchronous submit on graphics.
- `execute_late` / `execute_late_group` (`host.rs:11229-11315`): starts relay threads, `submit(late=true)`, pushes a `Flight` and its writes onto the line, updates `written`/`by_copy` and the lock-free in-air box, wakes the relay; if 256 (`LATE_MOST`) lists are in the air, waits until fewer (`WHY_MOST`). The lock can be kept across groups of a split game submission.
- `execute_own(list)` (`host.rs:11366-11417`): the present's copy sent as a flight.
- `run_own` (`host.rs:11323-11331`): frame generation's list (`crate::dlssfg`), not a flight. `run_own_over_picture` (`host.rs:11348-11359`): DLSS Ray Reconstruction / NR (`crate::dlss::nr`) list, placed behind compute flights and marked as a layer send.
- `settle(why)` (`host.rs:11426-11433`): `relay_wait` until the line is empty and nothing is being landed.
- **`relay_land`** (`host.rs:10545-10695`): if the device was removed, name every flight and fail. Otherwise: card copies back (`relay_card_back`), merge declared shader writes (`relay_hand_back`), `release` each flight's ranges; then in line order: read-backs, bottom-of-pipe writes, fence signals; set `FINISHED`; recompute what is still in the air; wake waiters; `bury` retired objects outside locks.
- **`relay_card_back`** (`host.rs:10215-10384`): first tries `relay_card_inflight` (pieces already in slots); else fetches flagged pieces with the relay's own list on the graphics queue behind compute work, waits, opens guards, merges with `card_merge_relay`, records `brought` pieces.
- **`relay_card_inflight`** (`host.rs:10421-10535`): all-or-nothing per landing; reads flags and tickets, checks slots are valid, skips bytes a newer old-way fetch already brought, merges.
- **`card_back`** (`host.rs:10705-10803`): synchronous-path equivalent.
- `card_done` (`host.rs:10081-10095`): returns lists; resets the results area only when no plan is out.
- `make_relay_fetch` (`host.rs:10098-10112`); `read_now` (`host.rs:10122-10199`): one-off synchronous read-back of mip levels for `crate::mips::level_image`, with its own list/fence/event.

### Queue ordering primitives
- `order(queue, value, why)` (`host.rs:10818-10845`): put a `Wait` on `queue` for the other queue's fence unless already waited or reached; tells the card clock.
- `signal`, `send_lists`, `send_groups` (`host.rs:10860-10939`; `plan_group_actions` decides execute+signal, reuse mark, or empty signal), `has_flights`, `flights` (`host.rs:10943-10980`).
- `graphics_send(kind, touches)` (`host.rs:10989-11002`): before any layer send to graphics, wait behind the newest live compute flight (counted as `WHY_SEND` or `WHY_UNTOLD`).
- `sends_signal` (`host.rs:11009-11017`): signal after layer sends so compute submissions go behind them.
- `tiles_after_copies` / `tiles_send` / `geometry_tiles_sent` / `copies_behind_tiles` (`host.rs:11019-11090`): tile mappings on graphics, with the copy queue waiting for the tiles fence. Unmaps always go behind copies and compute flights; new mappings only on AMD by default (`LARP_TILES_AFTER_COPIES`), referencing D3D12 message 1047.
- `title_ordered`, `graphics_lists`, `compute_lists`, `compute_lists_no_flights`, `behind_fetch` (`host.rs:11097-11218`). `compute_lists` takes the furthest of: the game's own wait, a setup list's "everything so far", the layer's last sends, and shared/untold flights; one `Wait`.

### Crash report (`removal_data`, `log_messages`)
- `removal_data` (`host.rs:12324-12446`): with DRED: the page-fault GPU address, the (named) allocations it lies in and recently freed ones (up to 8 each), nearby host copies and heaps, each list's breadcrumb progress, and for stopped lists the command they stopped at plus marker notes (with the faulting range). Without DRED, a hint (`DRED_OFF`) how to turn it on.
- `log_messages` (`host.rs:12450-12479`): moves D3D12 debug layer messages to the log and returns the first error.

### Target views (`with_target_views`, `rtv`, `dsv`)
`host.rs:12484-12613`: creates the per-thread RTV (64 + 8 scratch) and DSV (32 + 1) heaps on first use, clears caches when the epoch changed, and writes a view only on a cache miss. A render target view of a mip or slice the texture does not have becomes a typed null view (otherwise the GPU would draw into memory that is not the texture's). See [[larp-gpu - host (core state, copy queue and object lifetimes)]].

`impl Drop for HostList` (`host.rs:12616-12621`): finishes any pending close and returns card constant slabs.

## File by file
- **`host.rs` lines 9671-12615**: the second part of `impl Host` described above, and `Drop for HostList`. No tests here; the helper functions it uses are tested in the test modules at the end of `host.rs`.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `card_before` | `host.rs:9681` | Card copies up + compare/fetch recorded |
| `card_results_low`, `card_done` | `host.rs:10069`, `host.rs:10081` | Results area bookkeeping |
| `read_now` | `host.rs:10122` | One-off texture read-back |
| `relay_card_back`, `relay_card_inflight` | `host.rs:10215`, `host.rs:10421` | Card copies back on the relay |
| `relay_land` | `host.rs:10545` | Land flights |
| `card_back` | `host.rs:10705` | Card copies back, synchronous path |
| `execute`, `execute_late`, `execute_own` | `host.rs:10807`, `host.rs:11229`, `host.rs:11366` | Entry points |
| `order`, `send_groups`, `graphics_send` | `host.rs:10818`, `host.rs:10907`, `host.rs:10989` | Queue waits and sends |
| `tiles_send`, `copies_behind_tiles` | `host.rs:11039`, `host.rs:11074` | Tile mapping order |
| `graphics_lists`, `compute_lists`, `behind_fetch` | `host.rs:11110`, `host.rs:11144`, `host.rs:11195` | Cross-queue waits |
| `run_own`, `run_own_over_picture` | `host.rs:11323`, `host.rs:11348` | Frame generation and DLSS NR lists |
| `settle` | `host.rs:11426` | Wait for all flights |
| `submit` | `host.rs:11440` | The submission |
| `removal_data`, `log_messages` | `host.rs:12324`, `host.rs:12450` | Crash data |
| `rtv`, `dsv` | `host.rs:12532`, `host.rs:12585` | Cached target views |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `LARP_TILES_AFTER_COPIES` | AMD: on, others: off | `0`/`1`: whether new tile mappings wait for the copy queue | `host.rs:11022` |
| `LARP_CARD_WAIT` / `LARP_CARD_WAIT_BOUND_S` | watchdog / 30 s | How synchronous waits are done (see `cardwait.rs`) | `host.rs:12153` |
| `LARP_D3D12_DRED` | unset | Fills `removal_data`; disables barrier folding when notes are on | `host.rs:11605`, `host.rs:12327` |
| `LARP_GPU_TIMING` | unset | Synchronous submissions; each list timed (diagnostics) | `host.rs:11600` |
| Slow-submission warning | 250 ms | Logs pipelines of slow synchronous submissions | `host.rs:12229` |
| Results "low" threshold | 1/8 of 1 MiB | Settle to free compare results | `host.rs:10074` |

## Log messages
- `host submission: slow, over 250 ms` (warn): a synchronous submission took the GPU over 250 ms; pipelines listed. Close to Windows' ~2 s GPU timeout.
- `host submission: not finished after 5 s; its lists follow` / `unfinished list N ...` / `host submission: finished after all` (diagnostics).
- `host lists: a slow one (timing run)` / `slow list command, X ms: ...` (debug, timing builds).
- `the submission at the removal, list N of M: pipelines [...]` (error) and fatal `host GPU device removed after a submission of N lists; page fault at GPU address ...; breadcrumbs ...` or `... after N submissions sent ahead of M lists ...`. **Search "device removed" for GPU crashes.**
- `D3D12 debug layer: ...` (warn, with `LARP_D3D12_DEBUG`).
- `alias pool: cleared stale object views after a frame reset` (debug).
- `mips: a level could not be read back from the card` (warn).
- Fatal on recording errors: `host copies in the card's memory could not be brought up to date`, `the compare of host copies in the card's memory could not be recorded`, `what shaders wrote to the card's memory could not be fetched`, `a host queue could not be told to wait for the other`, `the tile mappings' fence could not be signalled on the graphics queue`, `the copy queue could not be told to wait for the tile mappings`, `the compute queue could not be told to wait for the relay's fetch`, `a submission sent ahead could not be followed by a signal`, `a synchronous submission could not be sent and waited for`.

## Performance
- `submit` holds the submission lock for all of preparation. Only one submission is prepared at a time, on whichever game thread submits. On a 6-core CPU, the CPU cost of a submission (steps, refreshes, write-watch query, uploads) is the main CPU-side frame cost of the layer. `SUBMISSION_US[0]` and `HITCH_PREP` measure it.
- Two drains (early and late) let the copy queue start while the CPU is still preparing.
- Barrier folding and prelude appending reduce the number of lists sent; `send_groups` adds one fence signal per value-write group.
- Cross-queue waits are only added when `meet` finds a conflict; this keeps graphics and async compute overlapping on the GPU, which matters for a GPU-limited card.
- `run_own_over_picture` puts DLSS Ray Reconstruction (11-17 ms on the owner's card) behind every compute flight in the air. That serializes it after async compute; necessary for correctness since cross-queue tracking cannot see it **(unsure whether a narrower wait is possible)**.

## Risks, bugs and oddities
- `submit` is about 870 lines in one function with many early waits and thread-locals; hard to change safely. Maintainability risk high.
- On the synchronous path a `cardwait` timeout or device removal is fatal by design.
- `relay_land` on device removal names all flights in the line because fences of a removed device read as reached under vkd3d-proton (`host.rs:10559-10566`). Fine.
- `card_results_low` settles when more than one eighth of the 1 MiB results area is taken, which can add settles in frames with many declared card-copy ranges. Medium confidence it is rare.
- The comment at `host.rs:12016-12023` documents a past device hang (0x887A0006) fixed by always waiting for the copy queue; a future change skipping `behind_copies` for presents would reintroduce it.

## How it could be improved
1. **[low-end] [stutter]** Split `submit` preparation so the deferred steps of independent lists run in parallel on worker threads (the steps are per list; the lock is per submission). On 12 threads this could shorten the CPU part of each submission. Impact medium-high, effort large.
2. **[low-end]** Raise the `card_results_low` threshold (1/8) or make the results area larger (1 MiB to 4 MiB) to avoid settles in heavy frames; memory is cheap on 64 GB. Impact low-medium, effort small.
3. **[stutter]** For `run_own_over_picture` (DLSS RR), wait only behind compute flights that write the textures RR reads (the game's G-buffer/motion vectors), so async compute can overlap with RR. Impact medium on the owner's PC (RR is 11-17 ms), effort medium.
4. **[stability]** Expose the 250 ms slow-submission threshold and log it also for sent-ahead flights (measured at landing) so GPU-limited spikes are visible in normal (relay) runs. Impact low, effort small.
5. **[maintainability]** Break `submit` into named phases (plan, drain, steps, uploads, card, order, send, sync-wait) matching its `submitzones` places. Impact medium, effort medium.

## Related
- [[larp-gpu - host (Host methods - lists and uploads before a submission)]]
- [[larp-gpu - host (submission, flights and the relay)]]
- [[larp-gpu - host (relay thread, landing and settling)]]
- [[larp-gpu - host (card-memory copies, compare and fetch)]]
- [[larp-gpu - host (sendprep - submission timing)]]
