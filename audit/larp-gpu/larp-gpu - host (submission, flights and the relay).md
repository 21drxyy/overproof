---
crate: larp-gpu
files:
  - crates/larp-gpu/src/host.rs lines 4819-7202 (of 19951)
lines: 2384
tags: [audit, audit/larp-gpu, topic/frame-submission, topic/cpu-gpu-overlap, topic/stutter, topic/cross-queue]
aliases: [late, flights, the line, LINE, relay, settle, settles, sent ahead, submissions sent ahead, LATE_MOST, Step, Deferred, StepFrom, Reuse, KEEP_BYTES, FastMap, Touch, meet, across, untold, bracketed, ranges_meet, cross-queue ordering, fill_late, copy_late, refresh_late, plan_card_order, recheck_plan, PLANNED, in the air, IN_AIR, seqlock, flights_write, late_met, late_signal, settle_now, SWEEP_SETTLE_MS, WHY_READ, WHY_VALUE, LARP_GPU_TIMING]
---
# Submissions sent ahead: flights, the line, settles and cross-queue order

**In one paragraph:** Originally Overproof did everything for one game submission in a strict row on one thread: prepare it on the CPU, send it to the GPU, **wait** for the GPU, copy results back, and only then look at the next one. The GPU sat idle while the CPU worked and vice versa (one measured 446 ms frame was 134 ms preparing, 194 ms waiting, 78 ms copying back). This part of `host.rs` defines the **"late" / relay** design: each submission is sent and becomes a **flight** in a **line** (queue) of work on the GPU; a separate thread **lands** flights (copies results back, signals fences) when the GPU finishes them, while the submitting thread moves on. Only when the next submission would read memory that a flight may still be writing does it have to **settle** (wait). This note also covers the per-list "deferred steps" (CPU work done at submission time), the rules that decide whether work on the graphics queue must wait for the compute queue ("meet"), and the planner that moves some CPU copies onto the GPU so that a settle is not needed.

## At a glance
| | |
|---|---|
| Job | Data model of deferred CPU steps; the line of flights; when to settle; card-order planning (do copies on the GPU instead of waiting); cross-queue order rules |
| Runs on | Submitting thread (under the submission lock); the relay thread lands; recording threads ask `flights_write` lock-free |
| Hot path? | Yes, every submission; `flights_write` per constant view on recording threads |
| Depends on | [[larp-gpu - shadow]], [[larp-gpu - list]], [[larp-gpu - queue]], [[larp-gpu - fence]], [[larp-gpu - queues]], [[larp-gpu - host (card-memory copies, compare and fetch)]] |
| Used by | `Host::submit`, `Host::settle`, relay worker ([[larp-gpu - host (relay thread, landing and settling)]]), `crate::draw`, `crate::list` |

## How it works

### Deferred steps: CPU work saved for submission time (`Step`, `Deferred`)
While the game records a list, some work cannot be done yet because the game may still change memory before it submits. It is saved as `Step`s (`host.rs:4860-4886`), done in recorded order at submission:
- `Copy(dst, src, len, from)`: a game buffer-to-buffer copy into game memory.
- `Fill(dst, src, len, from)`: copy game memory into the list's own upload memory (constant views, unaligned root views, upload blocks, texture-copy footprints). `StepFrom` names which (`host.rs:4822-4857`).
- `Refresh(shadow, address, len, ask)`: bring a range of a host copy up to date (once per submission unless a copy or run intervenes).
- `Run(closure)`: work that may write game memory. `Host(closure)`: writes host memory only. `HostRead(addr, len, closure)`: host-only but reads game memory.
- `GpuWrite(shadow, address, len)`: shaders will write this range (so it must be brought back afterwards).
- `Exact(shadow, address, len, ask)`: copy exactly this range without asking the write-watch guards (root views read by size).

`Deferred` (`host.rs:4892-4964`) is the per-list container: the steps, a sorted union of GPU-write ranges (`note_gpu_write`, `host.rs:5022-5036`), upload buffers held, host objects kept alive (pipelines, root signatures, heaps the game might release before submitting), copies held, DLSS features held, refreshed ranges (to avoid repeating them), textures used, bottom-of-pipe writes, texture read-backs, copy-back data, the indirect budget state, buffer objects with open write locks, fills done at close, and `ends_at_write`.
`DeferredRefreshBatch` (`host.rs:4968-5008`) lets callers add several refreshes/holds under one lock.

**Reusing containers** (`Reuse`, `KEEP_BYTES`, `host.rs:5099-5153`): a list reset used to drop every vector and map and regrow them each recording; a profile showed heap allocation at 6% of recording-thread time. Now containers are cleared but keep their capacity, up to 256 KiB each; anything larger is freed so one huge recording does not pin memory forever. `FastMap`/`FastSet` use a cheap hasher for pointer keys instead of SipHash (`host.rs:5115-5117`). `Deferred::clear` (`host.rs:5041-5097`) resets every field this way.

### The relay design (`late()`, `host.rs:5162-5263`)
`late()` is on unless `LARP_GPU_TIMING` is set. The large comment is the design document. A flight is settled (waited for) only at these points:
1. a synchronous submission of the layer's own (`Host::execute`: a texture read-back/map, an immediate clear or upload);
2. the next submission reads game memory a flight's shaders may write (a buffer copy, a fill, texture memory, any `Run` step). A plain read waits only for the flights that declared that memory;
3. the next submission refreshes a host-copy range a flight may write, the game wrote that page since, and the changed bytes cannot be merged in beside the flight's writes;
4. a queue waits for a memory value no known flight write satisfies;
5. the game blocks on a fence without an event;
6. the flights hold `LATE_MOST` (256) host lists (`host.rs:5415`); it waits until fewer, not none.

Results the game sees (bottom-of-pipe writes, fence values) are told only after the GPU really ran the work: later than before, never earlier. Where the game writes a page that a flight's shader may also write, only the bytes the game changed are merged in (`Shadow::merge_under_writes`); the comment notes this cut settles from five per frame to rare, saving most of 172 ms of waiting in one run. The present is not a settle point either: the copy to the back buffer is its own flight. Every ~5 s one submission settles anyway so the idle sweep can run (`SWEEP_SETTLE_MS` = 5000, `host.rs:6168`; one run at 3.6 fps measured 15 ms a frame of waiting for this at the old interval).

### The line (`Line`, `LINE`, `Late`)
- `Late` (`host.rs:5979-5988`): `Run(Flight)`, `Write(addr, what, bytes, mark)` (a bottom-of-pipe write of the flight before), or `Signal(fence, value)` (holds a reference to the game's fence so it is not freed early, issue #3033).
- `Line` (`host.rs:5990-6013`): the items in order; `written` (game memory ranges flights may write, joined) and `by_copy` (the same per host copy, 0 for read-backs); host lists in flight; `settling`; `poke`; `landed` lists waiting for the lander thread to reset; `in_hand` writes being landed.
- `Sent` (`host.rs:5513-5538`) is what `Host::submit` returns for a submission it did not wait for; `Flight` (`host.rs:5543-5561`) is the same plus the detached host lists.
- `landable` (`host.rs:5390-5392`): how many items from the front can land given each queue's completed fence value. A later flight never lands before an earlier one, whichever queue.
- `release(flight)` (`host.rs:5462-5509`): when a flight lands, each declared range of each copy is released exactly once (it fixes a bug where a range both written and closed was released twice, letting another flight's hold go). Diagnostics report ranges released while another flight still declares them (`crate::shadow::race`).
- Condition variables: `RELAY_MOVED` (wake the relay), `LINE_LANDED` (flights landed), `LINE_MOVED` (wake the helper). `QUEUE_ORDER` (`host.rs:5280`) numbers sends of changed ranges to card copies so the fetch knows what the GPU had received. `RELAY_FETCH` (`host.rs:5286-5293`) marks the relay's last old-way fetch.
- `fallback_fetched_mark`, `inflight_raise`, `inflight_tickets_landed` (`host.rs:5325-5381`): bookkeeping for the in-flight fetch tickets (see [[larp-gpu - host (card-memory copies, compare and fetch)]]). The comment works through an example with flights 5, 6, 7 to show why the mark only advances to the landed plans' highest send.
- `flagged_pieces` (`host.rs:5402-5404`): pieces to fetch for a plan.

### Lock-free "is this memory being written by a flight?" (`IN_AIR`, seqlock)
Recording threads ask at every constant view whether a range is written by flights in the air. To avoid contention, `in_air_changed` (`host.rs:6205-6231`) publishes the ranges under an `RwLock` plus a **seqlock bounding box** (`IN_AIR_SEQ`, `IN_AIR_MIN`, `IN_AIR_MAX`, `host.rs:6183-6185`). `in_air_disjoint` (`host.rs:6188-6202`) answers "definitely not written" with three atomic loads; only otherwise does `flights_write` / `flights_write_only` (`host.rs:6235-6256`) take the read lock.

### Cross-queue order: `Touch`, `meet`, `across`
When work goes to the graphics queue while the compute queue still has flights (or vice versa), the layer must decide whether the new work must wait.
- `Touch` (`host.rs:5673-5780`): what a submission touches: textures (written or only "bracketed" by a layer copy-back layout change), host-copy ranges read and written, what layer card copies read (`steps`), GPU-owned copies named (`held`), copies the compare reads (`card`), copies fills read (`fills`), ray-tracing read/write, and its starting fence value. Built lazily (`FlightTouch::Pending`, `host.rs:5575-5591`) only when a cross-queue check needs it. `TouchRanges` keeps a single range inline and only allocates for gaps (`host.rs:5618-5662`).
- `meet(a, b)` (`host.rs:5822-5860`): order is needed if they share a texture that either writes or that the layer brackets; a host-copy range one writes and the other reads or writes; a copy one writes that the other's card copies, compare or fills read; two compares (tickets must run in line order); ray-tracing structure writes against any RT use on the other queue (issue larp #5507). Shared GPU-owned copies are counted but not ordered (the game's own fences order them).
- `untold` and `bracketed` (`host.rs:5873-5895`): textures the layer takes to a copy layout that the other queue could read via a heap index (invisible to `Touch`), which force a wait.
- `across` (`host.rs:5906-5947`): for a submission against the other queue's flights, returns the newest flight it must go behind and those found by `untold`/`bracketed`; reports unordered pairs to `crate::queues::unordered`.
- `ranges_meet` (`host.rs:5950-5974`): overlap test of two sorted range lists with skip-ahead.

### Doing copies on the GPU instead of settling (`fill_late`, `copy_late`, `refresh_late`)
All three are on whenever `late()` is (`host.rs:6289-6388`). Each turns a step that would force a settle into a GPU copy placed behind the flights:
- **fill_late**: a fill of upload memory reading bytes one host copy's shaders write is done by the GPU copying from that copy into the list's scratch (needs scratch in a GPU upload heap). Otherwise the CPU does it but waits only for the flights it meets, just before that list's steps (`Planned::Wait`). Two runs: 2.0 and 1.0 settles a frame removed.
- **copy_late**: a game buffer copy whose source is written by flights is done card-to-card between host copies; the destination range is declared written so the landing puts bytes into game memory. One run: 1.0 settle a frame removed.
- **refresh_late**: refreshing a copy over bytes another copy's shaders write: those bytes are "closed" (`Closed`, `host.rs:5427`) and copied on the card from the writing copy. One run: 0.8-1.2 settles a frame.
- `CardCopy` (`host.rs:6394-6400`), `Planned` (`host.rs:6404-6427`), thread-local `PLANNED` (`host.rs:6429-6432`).
- `CardStep` / `CardKind` (`host.rs:6460-6501`): compact view of a step for planning and checks.
- `SubmitCopies` (`host.rs:6512-6584`) gathers all steps of a submission, GPU writes per copy, refresh spans; `prepare_copies` (`host.rs:6589-6614`) snapshots the line once and calls the planner.
- `plan_card_order` (`host.rs:6627-6841`): the rules. For a copy it refuses (with a reason string) if flights write the destination, there is no host copy of source or destination, it is the fed heap's copy or too short, another copy's shaders write the source, a later step reads/writes the destination, etc. One list does all card copies, so a buffer may not be both read and written by them (`take`, `host.rs:6659-6666`).
- `recheck_plan` (`host.rs:6851-6886`): after the write-watch query, any planned step whose source the game wrote under the flights' writes is dropped (copies/refreshes then settle; fills become CPU waits).
- Diagnostics: `say_blocked_copy`, `say_blocked_refresh` (`host.rs:6893-6960`) log the first 24 of each with the reason.

### Deciding to settle
- `blocked_by_steps` / `blocked_by` / `late_blocked` (`host.rs:7031-7078`): a `Run` step always blocks (`WHY_RUN`); otherwise the first unplanned copy, fill, read or refresh that touches flight-written memory blocks (`WHY_READ`) and is counted by kind (slots 15-17).
- `stale_under_flights` (`host.rs:7082-7088`): refreshes over pages the game wrote under pending flight writes; merging has a budget of 512 runs per submission.
- `late_signal` (`host.rs:7094-7113`): a fence signal requested while flights are in the air is queued behind them.
- `late_met` (`host.rs:7126-7174`): a queue waiting for a memory value: if a flight's bottom-of-pipe write of that exact value satisfies it, the wait is placed behind that write's fence mark and no settle is needed; if flights might write it some other way, settle (`WHY_VALUE`) and check memory again.
- `settle_now(why)` (`host.rs:7178-7191`) takes the submission lock and calls `Host::settle`; `settle_for_fence` (`WHY_FENCE`).
- `flying()` (`host.rs:7020-7027`): anything in the air.
- The `WHY_*` reasons (`host.rs:6044-6050`): SYNC 2, VALUE 4, STALE 5, READ 6, RUN 7, MOST 8, FENCE 10.

### Statistics arrays (printed in the frame line)
`RELAY_STATS` (`host.rs:5299`), `INFLIGHT_STATS` (`host.rs:5305`), `LATE_STATS[18]` (`host.rs:6058`), `LATE_WAITED[11]` (`host.rs:6062`), diagnostics `READ_SETTLES`/`READ_FIRST`/`ReadSettle` (`host.rs:6075-6160`), `FILL_LATE` (`host.rs:6297`), `CONSTANTS_IN_PLACE` and `CARD_CONSTANTS[12]` (`host.rs:6302-6315`), `CARD_ORDER[10]` (`host.rs:6441`), `RECHECK[9]` (`host.rs:6448`), `LAND_STATS` (`host.rs:7201`).

## File by file
- **`host.rs` lines 4819-7202**: `StepFrom`, `Step`, `Deferred` and `Reuse`; the `late()` design comment; the line and its items; flight release; `Touch`/`meet`/`across`; the in-air seqlock; the three "do it on the card" modes and the planner; settle decisions. No test module in this range (helpers like `join_ranges` are tested from `card_compare_tests.rs` and the later `in_air_seqlock_tests`).

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `Step`, `StepFrom` | `host.rs:4860`, `host.rs:4822` | Deferred CPU work kinds |
| `Deferred` | `host.rs:4892` | Per-list saved work and held objects |
| `Reuse`, `KEEP_BYTES` | `host.rs:5121`, `host.rs:5110` | Keep container capacity across resets |
| `late` | `host.rs:5260` | Relay on/off |
| `LATE_MOST` | `host.rs:5415` | Max host lists in flight before waiting |
| `Sent`, `Flight`, `Late`, `Line`, `LINE` | `host.rs:5513-6035` | The line of flights |
| `release` | `host.rs:5462` | Release a landed flight's ranges once |
| `landable` | `host.rs:5390` | How much of the line can land |
| `Touch`, `meet`, `across`, `untold`, `bracketed` | `host.rs:5673-5947` | Cross-queue ordering |
| `in_air_disjoint`, `flights_write` | `host.rs:6188`, `host.rs:6235` | Lock-free in-air check |
| `fill_late`, `copy_late`, `refresh_late` | `host.rs:6289`, `host.rs:6345`, `host.rs:6386` | Card-order modes |
| `plan_card_order`, `recheck_plan` | `host.rs:6627`, `host.rs:6851` | Planner and recheck |
| `late_blocked`, `stale_under_flights` | `host.rs:7075`, `host.rs:7082` | Must this submission settle? |
| `late_signal`, `late_met`, `settle_now` | `host.rs:7094`, `host.rs:7126`, `host.rs:7178` | Fences and value waits with flights |
| `join_ranges`, `join_copy_ranges`, `touches` | `host.rs:6987`, `host.rs:7000`, `host.rs:6963` | Range helpers |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `LARP_GPU_TIMING` | unset | Set: turns the relay off (every submission waited for); also turns off fill/copy/refresh-late and in-flight fetch | `host.rs:5262` |
| `LATE_MOST` | 256 | Host lists allowed in flight; the comment records 128 stalled twice a frame for 92-103 ms, 32 and 64 settled 1-3 times a frame | `host.rs:5415` |
| `SWEEP_SETTLE_MS` | 5000 | Min ms between settles made for the idle sweep | `host.rs:6168` |
| `KEEP_BYTES` | 256 KiB | Capacity kept per container on reset | `host.rs:5110` |
| Merge budget | 512 runs | Per-submission limit for merging game writes under flight writes | `host.rs:7083` |

## Log messages
- `settles: a title buffer copy reads or writes bytes flights' shaders write (the first 24)` (debug, diagnostics builds): with `why_not` saying why it was not done on the card.
- `settles: a refresh meets bytes another copy's shaders write (the first 24)` (debug, diagnostics).
- The frame line's settle counts (printed elsewhere from `LATE_STATS`, `LATE_WAITED`) are the place to look for "how often did the CPU wait for the GPU and why". The comment suggests watching "tables asked, N refused".

## Performance
- This is the single most important CPU/GPU overlap mechanism. Without it the owner's GPU-limited setup would lose much more: every submission would stall the CPU, and the GPU would idle during preparation.
- Each settle waits for **all** flights in the air, including GPU work, so a settle in the middle of a heavy frame can cost many milliseconds. The design works hard to avoid them; remaining settles appear as `WHY_*` counts.
- `LATE_MOST` = 256 lists in flight means upload memory, scratch chunks and descriptor slots of up to 256 lists stay held. On an 8 GB card at 96% that is real video memory (scratch prefers card memory).
- `IN_AIR` seqlock keeps recording threads from fighting over one lock; good for a 6-core CPU.
- `Touch` is built lazily; `meet` is O(textures + ranges) per pair of flights.

## Risks, bugs and oddities
- The design assumes the game does not rely on CPU writes made between two submissions being invisible to the first (documented at `host.rs:5256-5259`). If a game does, results could differ from the console. Medium confidence it is safe (the console behaves the same way).
- Byte races between game CPU writes and flight shader writes resolve differently from before (`host.rs:5238-5243`): last writer wins by time, not "shader always". Documented, low risk.
- `late_met` returns `None` when the line is empty, letting the caller handle it; if a flight wrote the value by a shader (not a bottom-of-pipe write) it settles. Correct but a source of settles.
- `plan_card_order` is long (about 215 lines) with many refusal paths; a subtle mistake would cause wrong data, not a crash. Medium risk for maintainability.
- `LATE_MOST` is a fixed constant; on low-VRAM cards a lower value may be better, on high-VRAM higher.

## How it could be improved
1. **[low-end] [stutter]** Make `LATE_MOST` adapt to the video memory budget: lower it when over ~90% of budget to free scratch and upload memory sooner, raise it when plenty is free. Impact medium, effort small.
2. **[stutter]** Settle only the flights that matter: for `WHY_READ`, wait until the specific flights that declared the range have landed (the comment says plain reads already do this; extend it to `Run` steps by declaring what they read). Impact medium, effort large.
3. **[stutter]** Show settle counts per frame in the overlay (from `LATE_STATS`), so the owner can see if a game area causes CPU-GPU serialization hitches. Impact medium, effort small.
4. **[maintainability]** Split `plan_card_order` into one function per `CardKind` with unit tests for each refusal reason (there are none in this range). Impact medium (safety), effort medium.
5. **[low-end]** For the sweep settle every 5 s: do the sweep's object release without settling, by tagging objects with the current submission number (as `retire` does) instead of requiring nothing in the air. Removes a periodic full wait. Impact medium, effort medium.

## Related
- [[larp-gpu - host (relay thread, landing and settling)]]
- [[larp-gpu - host (card-memory copies, compare and fetch)]]
- [[larp-gpu - host (core state, copy queue and object lifetimes)]]
- [[larp-gpu - shadow]], [[larp-gpu - queues]]
