---
crate: larp-hle
files:
  - crates/larp-hle/src/modules/xasync.rs (2239 lines)
  - crates/larp-hle/src/modules/xasync/tests/monitors.rs (124 lines)
  - crates/larp-hle/src/modules/xasync/tests/provider_lifetime.rs (704 lines)
  - crates/larp-hle/src/modules/xasync/tests/text_entry.rs (198 lines)
lines: 3265
tags: [audit, audit/larp-hle, topic/threads, topic/runtime]
aliases: [XTaskQueue, XAsync, XAsyncBlock, task queue, async block, XAsyncBegin, XAsyncRun, XAsyncGetStatus, XTaskQueueDispatch, XTaskQueueTerminate, process task queue, thread pool, xasync worker, finished_with, pending_with, pending_status]
---
# Task queues and async calls (XTaskQueue / XAsync)

**In one paragraph:** Almost every console runtime call that takes time (saving, store lookups, adding a user, showing a dialog) is "asynchronous": the game hands over an **async block** (a small struct) and gets told later, through a callback, that the work is done. The callbacks are delivered through **task queues**, which decide *which thread* runs them: a thread pool, one dedicated thread, the calling thread immediately, or whichever thread the game chooses to "dispatch" from. This file implements that whole machinery, plus helpers (`finished`, `finished_with`, `pending_with`, `pending_status`) that every other runtime area in Overproof uses to complete its async calls. It is mostly about correctness: many subtle races (cancellation, block reuse, termination) are handled and tested.

## At a glance
| | |
|---|---|
| Job | Implement XTaskQueue (queues, ports, dispatch, termination, monitors) and XAsync (begin, schedule, complete, status, result, cancel, run) |
| Runs on | Title threads; `xasync: worker` pool threads; one `xasync: serialized port` thread per serialized port; one short-lived thread per delayed callback and per `pending_with` call |
| Hot path? | Medium: every runtime async call passes through it; a global `CALLS` mutex is taken several times per call |
| Depends on | [[larp-hle - placement]] (`title_thread()` binding for our threads), `larp_tracy` (thread names) |
| Used by | [[larp-hle - xgamesave (game saves)]], [[larp-hle - xpackage, xstore, xsystem and xuser (offline console identity)]], [[larp-hle - xgameruntime, xgame and xgameui (runtime entry, title, dialogs)]], [[larp-hle - net and xnetworking (offline network sandbox)]], and other runtime areas |

## How it works

### Queues and ports
- A **queue** has two **ports**: a *work* port and a *completion* port (`Queue`, `xasync.rs:459-465`). Each port has a **mode** (`Mode`, `xasync.rs:48-67`):
  - *Manual*: tasks wait in a list until the game calls `XTaskQueueDispatch` (`xasync.rs:695-713`).
  - *ThreadPool*: tasks go to the shared `POOL` (`xasync.rs:389-449`).
  - *Serialized*: one dedicated thread per port runs tasks in order (`Port::new`, `xasync.rs:304-330`); it waits with a 1 s timeout so it can exit once the port is no longer used.
  - *Immediate*: the task runs right away on the submitting thread (`Port::submit`, `xasync.rs:333-340`).
- Queue handles are raw `Arc<Queue>` pointers; duplicate and close add or drop a reference (`xasync.rs:674-690`). A null handle means the **process queue**, created on first use as a thread-pool/thread-pool queue (`xasync.rs:600-613`).
- `XTaskQueueCreateComposite` builds a queue from two existing ports (`xasync.rs:653-672`).
- **Monitors** (`XTaskQueueRegisterMonitor`, `xasync.rs:808-831`) are callbacks the game wants called whenever something is submitted; `deliver` calls them synchronously after the task is queued (`xasync.rs:533-554`).

### The thread pool
`Pool::submit` (`xasync.rs:404-425`): if there are at least as many queued tasks as idle workers, it **spawns a new worker thread**; otherwise it wakes one. Workers never exit (`Pool::work`, `xasync.rs:432-448`). This guarantees a callback that blocks waiting on another callback cannot starve the pool, at the cost of unbounded thread growth. Each worker is named `xasync: worker` and bound like a title thread (`xasync.rs:413-415`). Overproof's own background jobs (save drainers, termination callbacks) also use this pool through `background()` (`xasync.rs:576-598`).

### Delayed callbacks
`Queue::submit` with a delay **spawns a thread per callback** that sleeps until the deadline (waking early on termination) and then delivers (`xasync.rs:516-528`).

### Termination
`XTaskQueueTerminate` (`xasync.rs:738-804`): marks the queue terminated, pulls every queued task of this queue out of its ports and the pool, and runs them with `canceled = true`. Outstanding work is counted by `WorkGuard`s (`xasync.rs:203-235`); termination callbacks run once that count reaches zero. With `wait = true` it blocks until everything, including termination callbacks, is done; a callback trying to wait on its own queue gets `E_ILLEGAL_METHOD_CALL` instead of deadlocking (`xasync.rs:748-756`, checked with a thread-local `CALLBACK_STACK`, `xasync.rs:467-488`).

### Async calls
1. **Begin** (`XAsyncBegin`, `xasync.rs:1021-1042`): `register` (`xasync.rs:1050-1110`) creates a `Call` and stores it in the global `CALLS` map under **two** addresses: the game's block and a **private copy** of the block the provider gets. The private copy (from libHttpClient's design, VODKA #1391) means the game can free or reuse its block as soon as it sees a final status, while the provider still has a stable one. Status `E_PENDING` is written into the block's system area (`internal[1]`, result size in `internal[2]`, `xasync.rs:852-860`, `1008-1019`). Then the provider's `Begin` runs.
2. **Schedule** (`XAsyncSchedule`, `xasync.rs:1138-1155`): queues the provider's `DoWork` on the work port.
3. **Complete** (`XAsyncComplete` / `complete_call` / `publish_call` / `Call::publish`, `xasync.rs:1159-1257`): the first result wins. Status-only results (error or zero size) clean up immediately (or after the last provider frame returns), payload results wait for `GetResult`. Status is published to both blocks; the caller's block last, because the game may free it immediately. The completion routine is queued on the completion port, or run inline if the queue refuses.
4. **Status** (`XAsyncGetStatus`, `xasync.rs:1259-1284`): with `wait`, blocks on a condition variable until the result is final; never returns `E_PENDING` during cleanup (tests at `xasync.rs:2113-2238`).
5. **Result** (`XAsyncGetResult`, `xasync.rs:1319-1369`): checks the identity (which API started the call), buffer size, then has the provider copy the bytes and ends the call.
6. **Cancel** (`XAsyncCancel`, `xasync.rs:1302-1316`): calls the provider's `Cancel`, then completes with `E_ABORT` unless already completed.
7. **Run** (`XAsyncRun`, `xasync.rs:1532-1557`): runs a plain function on the work port as its own async call.

### Helpers used by the rest of Overproof
| Helper | Where | Used for |
|---|---|---|
| `finished(block, identity, hr)` | `xasync.rs:1373-1379` | A call that is already over with no data (e.g. "offline" failures, deletes) |
| `finished_with(block, identity, Result<bytes>)` | `xasync.rs:1383-1431` | A call that is already over with a result struct (e.g. game licence, save reads) |
| `result::<T>` / `bytes` | `xasync.rs:1512-1526` | Typed result retrieval / struct to bytes |
| `pending_with(block, identity, work)` | `xasync.rs:1435-1508` | Runs `work` on a new thread (`xasync: asynchronous work`), e.g. the text-entry dialog |
| `pending_status(block, identity)` | `xasync.rs:1116-1135` | Registers a call now, returns a closure that publishes its status later from a disk worker (game saves) |
| `background(work)` | `xasync.rs:580-592` | Host work on the shared pool |

### The runtime object
`OBJECT` / `VTABLE` (`xasync.rs:1559-1721`) is what `QueryApiImpl` returns for the task-queue area: 31 slots. Not implemented: wait-handle registration (0xa0, 0xa8), thread time-sensitivity (0xd8) and two unknown slots. `m_check_thread` (0xe8, the runtime's "not on a time-critical thread" debug check every runtime call makes) is a no-op.

## File by file
- **`xasync.rs`** (2239 lines): everything above, plus the main test module (`xasync.rs:1723-2239`): pending-status termination through refused manual completion; keeping the last closed handle alive through an immediate callback; cancel handing off to manual dispatch before block reuse; refusing terminated queues; scheduled work skipping reused blocks (delayed dispatch and termination); run-once and release on refusal; skipping a call with an unread result; refused begin/schedule still runs the completion once; inline completion keeps the queue alive; canceled call released when a manual queue is dropped; terminate cancels a 5 s delayed callback promptly; `GetStatus(wait)` never returns `E_PENDING` during cleanup (gated test and a 128-round stress test).
- **`xasync/tests/monitors.rs`** (124 lines): monitor lifetime regressions (VODKA #1391): an immediate task starting termination before the monitor snapshot; a monitor that unregisters, dispatches and retries termination; nested monitors cannot wait on an outer queue but can on an unrelated one. Uses a 5 s `bounded` wrapper so a deadlock fails the test instead of hanging.
- **`xasync/tests/provider_lifetime.rs`** (704 lines): provider overlap cases (VODKA #1391): provider keeps one private block and the queue through result or cancel; `XAsyncRun` gets the private block but completes on the original; immediate run publishes before a work monitor waits; zero-size provider can wait after completion and caller reuse; termination counting through Begin/cleanup/inline completion (two variants); Begin returning during GetResult cannot clean up the context; nested pending work keeps context until outer exit; immediate result consumed and block reused before work returns; cancel closes admission and can complete reentrantly.
- **`xasync/tests/text_entry.rs`** (198 lines): `pending_with` (used by the text-entry dialog): late success/error after cancel leaves a reused block pending; result survives a short buffer and is cleaned up once; dismissed dialog delivers abort once; refused thread spawn completes once and frees storage; refused spawn after cancel does not complete a reused block; refused registration frees storage.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `Mode`, `Port`, `Queue` | `xasync.rs:48-67`, `297-387`, `459-570` | Queue model |
| `QueueAccounting`, `WorkGuard`, `TermState` | `xasync.rs:123-249`, `451-457` | Outstanding-work and termination tracking |
| `Pool`, `POOL` | `xasync.rs:389-449` | Shared worker pool (grows on demand) |
| `CallbackFrame`, `in_callback` | `xasync.rs:467-488` | Reentrancy detection |
| `AsyncBlock`, `ProviderData` | `xasync.rs:852-868` | Public structs |
| `Call`, `CallState`, `CALLS` | `xasync.rs:887-1006` | One in-flight async call; global registry |
| `register` | `xasync.rs:1050-1110` | Creates a call |
| `publish_call`, `Call::publish`, `Completion::deliver` | `xasync.rs:1171-1257` | Result publication and callback delivery |
| `XTaskQueue*`, `XAsync*` | `xasync.rs:627-1557` | Public API |

## Settings and environment variables
None. Constants: serialized port idle poll 1000 ms (`xasync.rs:318`).

## Log messages
| Message | Level | Meaning |
|---|---|---|
| `could not start async worker` | warn | `pending_with` could not spawn its thread; the call completes with `E_FAIL` (`xasync.rs:1501-1506`) |
| `runtime: method not implemented` (area `task queue`) | warn | Title used a slot like wait-handle registration |

## Performance
- **Threads**: the pool grows whenever queued tasks outnumber idle workers and never shrinks (`xasync.rs:409-419`, `432-448`). Every delayed callback and every `pending_with` creates a fresh OS thread (`xasync.rs:519`, `1441`). Serialized ports each own a thread that wakes once per second when idle (`xasync.rs:318`). All of these are bound like title threads (`placement::title_thread()`), so they share the cores the game uses.
- **Locks**: `CALLS` is one global `Mutex<HashMap>` taken several times per async call (register, publish, get result, cleanup). Per-call state has its own mutex and condition variable. Fine at the rates a game makes runtime calls (tens to hundreds per second), not a frame-time concern.
- **Allocations**: an `Arc<Call>` and two map entries per call; boxed tasks per submission.
- **On the owner's 6-core PC**: thread churn from delayed callbacks is the only plausible cost; creating a thread on Windows costs tens of microseconds and some memory per stack **(unsure how often this title uses delayed callbacks)**.

## Risks, bugs and oddities
1. **Unbounded pool growth** (`xasync.rs:409-419`): a burst of blocking callbacks creates one thread each, kept forever. Medium.
2. **One thread per delayed callback** (`xasync.rs:519`): a title that polls with `XTaskQueueSubmitDelayedCallback` repeatedly creates and destroys threads at that rate. Medium.
3. **Unimplemented slots** 0xa0/0xa8 (wait handles) and 0xd8 (time-sensitivity) return `E_NOTIMPL` (`xasync.rs:1710-1717`). Low for this title (not called, as far as the code says).
4. **Trusting handles**: closing a queue handle twice or using a closed handle is undefined behaviour, as on the real API (`xasync.rs:616-625`, `685-690`). Low.
5. The code is heavily hardened by issue numbers (VODKA #1391, larp #4913, #5490). The complexity itself is a maintenance risk. Low.

## How it could be improved
1. **[stutter] [low-end]** Replace "one thread per delayed callback" with a single timer thread (a min-heap of deadlines) that delivers to the port when due. Fewer thread creations on a 6-core CPU. Impact low to medium, effort medium.
2. **[stability] [low-end]** Cap pool growth (for example 2x logical CPUs) and let idle workers exit after a timeout, keeping the anti-starvation rule for the first N. Impact low, effort small.
3. **[stutter]** Replace the serialized port's 1 s polling with an explicit shutdown signal when the last queue using the port closes. Impact very low, effort small.
4. **[maintainability]** Shard or replace the global `CALLS` map with a per-block pointer in the system area (`internal[0]` or `[3]` are unused) to avoid a global lock. Impact low, effort medium.

## Related
- [[larp-hle - xgamesave (game saves)]] (biggest user of `pending_status` and `background`)
- [[larp-hle - xgameruntime, xgame and xgameui (runtime entry, title, dialogs)]]
- [[larp-hle - placement]]
