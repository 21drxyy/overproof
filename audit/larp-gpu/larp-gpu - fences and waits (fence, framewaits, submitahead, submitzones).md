---
crate: larp-gpu
files:
  - crates/larp-gpu/src/fence.rs (1079 lines)
  - crates/larp-gpu/src/fence/waits.rs (111 lines)
  - crates/larp-gpu/src/framewaits.rs (367 lines)
  - crates/larp-gpu/src/submitahead.rs (348 lines)
  - crates/larp-gpu/src/submitzones.rs (195 lines)
lines: 2100
tags: [audit, audit/larp-gpu, topic/fences, topic/frame-submission, topic/threads, topic/profiling]
aliases: [fence, ID3D12Fence, SetEventOnCompletion, GetCompletedValue, fence rewind, WaitOnAddress, WakeByAddressAll, FenceRef, LARP_LOG_FENCE_WAITS, fence waits, framewaits, LARP_CARD_TIMES, title Sleep calls, frame by the millisecond, submit ahead, LARP_SUBMIT_AHEAD, larp-submit-ahead, submitzones, Tracy zones, submit stages]
---
# Fences, frame wait timing, submit-ahead and submit profiling zones

**In one paragraph:** A **fence** is a 64-bit counter the GPU (or a queue) raises when work finishes; the CPU waits until it reaches a value. `fence.rs` is VODKA's implementation of the console fence object: the value lives in normal memory (the game even reads it directly from memory in a `Sleep(0)` spin loop), and `set` wakes everything waiting for it. `fence/waits.rs` optionally times how long fence waits take. `framewaits.rs` (with `LARP_CARD_TIMES`) measures where the game's frame spends its time inside VODKA: time in each queue call, time from a fence signal to the value arriving, the game's own `Sleep` calls by code address, and when in the frame draws and submissions happen. `submitahead.rs` is an opt-in mode (`LARP_SUBMIT_AHEAD=1`) that moves the expensive part of each submission off the game's thread onto one VODKA thread. `submitzones.rs` only names profiler (Tracy) zones for the submit path.

## At a glance
| | |
|---|---|
| Job | Fence object and waits; frame timing diagnostics; optional submission offload thread; profiler zones |
| Runs on | Any thread that signals or waits on fences (game threads, VODKA's landing threads); `larp-submit-ahead` (1 thread, **HIGHEST** priority, only when enabled) |
| Hot path? | Fences: yes (every signal and many waits per frame). framewaits/submitzones: near-zero cost unless `LARP_CARD_TIMES` or a Tracy build. submitahead: only when enabled |
| Depends on | [[larp-gpu - queue and queues (command queues, submission routing)]] (`release_held`), [[larp-gpu - host (submission, flights and the relay)]] (`late`, `settle_for_fence`, `frame_thread`), `crate::cardzones` (the `LARP_CARD_TIMES` switch), `larp_tracy` |
| Used by | Queue signal/wait/present, the device's `CreateFence`, `crate::host` (fence sets on landing, hitch log `fence waits` line), the HLE layer's `Sleep` hook (`title_sleep`), `crate::frame` (`slept`) |

## How it works

### 1. The fence object (`fence.rs`)
- `create` makes a `Fence` with an atomic `value`, flags, a `rewind_seq` counter, a list of waiting Win32 events and a condition variable (`crates/larp-gpu/src/fence.rs:129-173`).
- `completed` (`GetCompletedValue`) is a plain atomic load (`crates/larp-gpu/src/fence.rs:276-279`). `gpu_address` returns the CPU address of `value`, because on the console GPU addresses are CPU addresses and the game reads fences straight from memory (`crates/larp-gpu/src/fence.rs:472-475`).
- `signal` (the game's CPU-side `Signal`) calls `set` then `queue::release_held` so any queue waiting on this fence moves (`crates/larp-gpu/src/fence.rs:462-467`).
- `set(value)` (`crates/larp-gpu/src/fence.rs:390-461`): under the `waiters` lock, stores the value, wakes `WaitOnAddress` sleepers (`WakeByAddressAll`), takes all events whose target is reached (up to 8 on the stack, more in a Vec), then calls `SetEvent` on them **after unlocking**, notifies blocking waiters, and tells `framewaits` the value arrived.
- **Rewinds:** D3D12 allows setting a fence lower. To make sure an old `SetEvent` in flight cannot wake a waiter registered after the rewind, each thread records which fence it is signalling in a cache-line-aligned slot; a rewind marks `rewind_seq` odd and spins (64 spins, then yields) until no thread is signalling that fence (`crates/larp-gpu/src/fence.rs:27-127`, `:398-408`). Rewinds are rare; normal signals never touch this.
- `set_event_on_completion(value, event)` (`crates/larp-gpu/src/fence.rs:332-388`):
  - **Null event** (block until reached): fast path if already reached; otherwise, with late submission, first drains submit-ahead and **settles in-flight GPU work** (`host::settle_for_fence`), then sleeps on the condition variable (`wait_null_event_with`, `crates/larp-gpu/src/fence.rs:290-330`).
  - **Real event:** signalled now if reached (lock-free fast path), else queued.
- `FenceRef` is an owned reference so held queue waits/signals keep a fence alive after the game releases it (bug #3033) (`crates/larp-gpu/src/fence.rs:251-274`).
- `wait_on_address`/`wake_address` load `WaitOnAddress`/`WakeByAddressAll` from `api-ms-win-core-synch-l1-2-0.dll` at run time; without them a wait degrades to a plain sleep of the timeout (`crates/larp-gpu/src/fence.rs:180-237`).

### 2. Fence wait timing (`fence/waits.rs`, diagnostics builds only)
With `LARP_LOG_FENCE_WAITS=1` (`crates/larp-gpu/src/fence/waits.rs:9-12`), it sums count and microseconds of (a) the game's own address waits (`start_title`, called from the HLE hook) and (b) null-event `SetEventOnCompletion` waits (`NullEvent`), packed into one atomic so a present cannot split a sample (`crates/larp-gpu/src/fence/waits.rs:14-32`). `drain` is read by the hitch log line `fence waits: cumulative CPU elapsed ...` (`crates/larp-gpu/src/host.rs:15891-15899`). The module is compiled only with the `diagnostics` feature (`crates/larp-gpu/src/fence.rs:12-13`).

### 3. Frame timing (`framewaits.rs`, `LARP_CARD_TIMES`)
Everything is a no-op unless `crate::cardzones::times()` is on (the `LARP_CARD_TIMES` switch, per the module header `crates/larp-gpu/src/framewaits.rs:1-3`). It records:
- **Time inside each game call** into VODKA: `ExecuteCommandLists`, `Signal`, `Wait`, present, frame-event polls and blocking waits; nested calls count once (`call`, `Timed`, `crates/larp-gpu/src/framewaits.rs:119-146`).
- **Frame-event sleep** time (`slept`, `crates/larp-gpu/src/framewaits.rs:149-154`, called from [[larp-gpu - frame (frame events, pacing, mip limits)]]).
- **Signal-to-value latency per fence**: when the game signals a fence through a queue and when the value actually arrives (after the GPU ran the work) (`signalled`, `reached`, `crates/larp-gpu/src/framewaits.rs:156-205`). Up to 4,096 pending signals; past that the list is cleared.
- **The game's own `Sleep` calls**, grouped by the return address in the game's code (up to 256 places), with time asleep and time between calls of a polling loop (`title_sleep`, `crates/larp-gpu/src/framewaits.rs:207-271`). This shows how long the render thread spins at a fence and whether a pool (transient pages, command lists, job slots) runs out (`crates/larp-gpu/src/framewaits.rs:16-23`).
- **When draws and submissions happen**, by millisecond after the last present (48 one-ms buckets) (`happened`, `crates/larp-gpu/src/framewaits.rs:78-102`).
`report` logs three info lines (`crates/larp-gpu/src/framewaits.rs:273-367`).

### 4. Submit ahead (`submitahead.rs`, `LARP_SUBMIT_AHEAD=1`, off by default)
When on (and `LARP_GPU_TIMING` is not set), the game's `ExecuteCommandLists` only detaches the host lists on its own thread (cheap) and pushes the rest (`queue::Ahead::run`: prepare and send to the GPU) to one thread named `larp-submit-ahead` (`crates/larp-gpu/src/submitahead.rs:11-23`, `crates/larp-gpu/src/queue.rs:241-247`). Queue `Signal`/`Wait` calls made while work is queued are queued behind it so order is kept (`crates/larp-gpu/src/queue.rs:903-908`, `:939-943`). The game thread waits for the line to empty (a "drain") at the present, at the final queue release, at a blocking fence wait and at a null-queue submission (`crates/larp-gpu/src/submitahead.rs:25-31`, `:202-222`). The line holds at most 64 calls; past that the game thread waits for room (`MOST_QUEUED`, `crates/larp-gpu/src/submitahead.rs:50`, `:164-184`). The worker is placed as a frame thread and set to **`THREAD_PRIORITY_HIGHEST`** "to match the title's submit thread" (`crates/larp-gpu/src/submitahead.rs:232-240`). A panic in a queued call aborts the process (`crates/larp-gpu/src/submitahead.rs:258-262`). A per-frame telemetry line is logged (`line`, `crates/larp-gpu/src/submitahead.rs:274-311`).

### 5. Submit zones (`submitzones.rs`)
Profiler-only: names Tracy zones for the submission stages (`submit: plan_card_order`, `submit: the write-watch asking`, `submit: steps`, `submit: preludes`, `submit: execute and signal`, ...) and for places outside it (`the title's ExecuteCommandLists`, `release_held`, `the title's present`, `frame event wait`) (`crates/larp-gpu/src/submitzones.rs:18-125`). It keeps a per-thread "current stage" so zones nest correctly (`crates/larp-gpu/src/submitzones.rs:87-176`). Without a Tracy build (`larp_tracy::ON` false) everything returns immediately; without a connected profiler, zones are off (`crates/larp-gpu/src/submitzones.rs:94-96`, `:136-138`). Searching a trace for "the title's present" finds frames (`crates/larp-gpu/src/submitzones.rs:13`).

## File by file
- **`crates/larp-gpu/src/fence.rs`** (1079 lines): fence object, set/signal/wait, rewind safety, address-wait helpers, `FenceRef`. Tests (`crates/larp-gpu/src/fence.rs:492-1079`): thread-local test hooks to force races, and tests that null-event waits return or block correctly, wake several waiters at their thresholds, never lose a signal between check and wait, real-event registration works, the fast path queues nothing, a 5,000-round set/wait race never loses a wakeup, and rewinds never wake a waiter registered later or leave a stale `SetEvent` in flight.
- **`crates/larp-gpu/src/fence/waits.rs`** (111 lines): `LARP_LOG_FENCE_WAITS` counters; tests that a satisfied wait starts no timer, totals drain once, and saturation does not overflow into the count.
- **`crates/larp-gpu/src/framewaits.rs`** (367 lines): `LARP_CARD_TIMES` frame timing. No tests.
- **`crates/larp-gpu/src/submitahead.rs`** (348 lines): the submit-ahead line and worker; tests for opt-in parsing and strict FIFO order past a full line.
- **`crates/larp-gpu/src/submitzones.rs`** (195 lines): Tracy zone names and nesting. No tests.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `Fence` | `crates/larp-gpu/src/fence.rs:130` | Fence object |
| `set` | `crates/larp-gpu/src/fence.rs:390` | Move the value, wake waiters |
| `signal` | `crates/larp-gpu/src/fence.rs:462` | CPU signal + release held queues |
| `set_event_on_completion` | `crates/larp-gpu/src/fence.rs:332` | Wait or register an event |
| `wait_null_event_with` | `crates/larp-gpu/src/fence.rs:290` | Blocking wait, settling GPU work first |
| `FenceRef` | `crates/larp-gpu/src/fence.rs:253` | Owned fence reference |
| `wait_on_address` | `crates/larp-gpu/src/fence.rs:229` | `WaitOnAddress` wrapper |
| `waits::drain` | `crates/larp-gpu/src/fence/waits.rs:75` | Fence wait totals for the hitch log |
| `framewaits::call`, `happened`, `signalled`, `reached`, `title_sleep`, `report` | `crates/larp-gpu/src/framewaits.rs:124`, `:96`, `:173`, `:186`, `:250`, `:315` | Frame timing |
| `submitahead::on`, `push_lists`, `push_call`, `drain`, `worker`, `line` | `crates/larp-gpu/src/submitahead.rs:59`, `:187`, `:195`, `:202`, `:232`, `:274` | Submit ahead |
| `submitzones::enter`, `submission`, `to`, `within`, `host` | `crates/larp-gpu/src/submitzones.rs:135`, `:145`, `:169`, `:179`, `:192` | Profiler zones |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `LARP_LOG_FENCE_WAITS` | off | `1`: time fence waits (diagnostics builds) | `crates/larp-gpu/src/fence/waits.rs:11` |
| `LARP_CARD_TIMES` | off | Enables all of `framewaits` (via `crate::cardzones::times()`) | `crate::cardzones` **(the env read is in cardzones, not in these files)** |
| `LARP_SUBMIT_AHEAD` | off | `1/on/true`: offload submissions to `larp-submit-ahead` | `crates/larp-gpu/src/submitahead.rs:62` |
| `LARP_GPU_TIMING` | unset | Set: disables submit ahead (needs late submission) | `crates/larp-gpu/src/submitahead.rs:65` |
| `MOST_QUEUED` | 64 | Submit-ahead line length | `crates/larp-gpu/src/submitahead.rs:50` |
| `LATE_US` | 8 ms | A queued run counted "late" | `crates/larp-gpu/src/submitahead.rs:143` |
| `SLICES`, `PENDING_MOST`, `PLACES`, `LOOP_GAP` | 48, 4096, 256, 100 us | framewaits sizes | `crates/larp-gpu/src/framewaits.rs:80`, `:170`, `:209`, `:241` |

## Log messages
- `fence: made` (debug).
- `submit ahead (LARP_SUBMIT_AHEAD=1): title queue calls run in order on larp-submit-ahead; ...` (info), `... requires late submission, and LARP_GPU_TIMING is set; off` (warn), `... failed to spawn worker thread; running inline` (warn), `... a queued title call panicked on larp-submit-ahead; aborting` (error, then abort), and the per-frame `submit ahead (LARP_SUBMIT_AHEAD), a frame over N frames: ...` (info): time taking lists, waiting at present/fence/release, delay before the worker starts, runs over 8 ms late.
- `the title's own Sleep calls (LARP_CARD_TIMES), per frame ...`, `the title's frame by the millisecond after its present (LARP_CARD_TIMES) ...`, `the title's frame in the layer (LARP_CARD_TIMES) ...` (info).
- `fence waits: cumulative CPU elapsed ...` (warn, in the hitch log; data from `fence/waits.rs`).

## Performance
- Fence `set` takes one mutex and calls `SetEvent` outside it; `completed` is a single atomic load. Cheap.
- A blocking null-event wait **settles in-flight GPU work** first (`crates/larp-gpu/src/fence.rs:340-343`): the waiting game thread can end up waiting for the GPU to finish the whole frame, which on a GPU-limited PC is where CPU time disappears into "waiting for GPU". This is expected behaviour, not a bug, but it is where GPU-bound frames show up on the CPU side.
- `framewaits` and `submitzones` cost nothing when off (one check each).
- **Submit ahead on a 6-core CPU:** adds one more thread at `HIGHEST` priority. It shortens the game's submitting thread's time per `ExecuteCommandLists`, but every present drains the line, so if the GPU is the limit the gain is small. HIGHEST priority can preempt the game's render workers and VODKA's translators. **(unsure: no measurements for this PC.)**

## Risks, bugs and oddities
1. **Rewind drain spins** (`crates/larp-gpu/src/fence.rs:114-126`) while holding the fence's `waiters` lock; if a signalling thread is descheduled, the rewinder spins then yields. Rare. Confidence: low risk.
2. **Fallback without `WaitOnAddress`** sleeps the whole timeout (`crates/larp-gpu/src/fence.rs:233-236`); on Windows 8+ the API always exists. Confidence: low risk.
3. **Submit-ahead panics abort the process** (`crates/larp-gpu/src/submitahead.rs:258-262`). Confidence: high (by design).
4. `framewaits::signalled` clears **all** pending signals when 4,096 accumulate (`crates/larp-gpu/src/framewaits.rs:178-180`), so averages after that point lose samples. Diagnostics only. Confidence: high, impact low.
5. `framewaits::reached` scans the whole pending list under a global mutex on every fence set while `LARP_CARD_TIMES` is on (`crates/larp-gpu/src/framewaits.rs:190-204`). Diagnostics only, but it slightly distorts what it measures. Confidence: medium.

## How it could be improved
1. **Try `LARP_SUBMIT_AHEAD=1` with a lower worker priority** (ABOVE_NORMAL instead of HIGHEST) on 6-core CPUs, measuring with its own telemetry line. Make the priority configurable. **[stutter] [low-end]** Impact unknown to medium, effort small.
2. **Expose fence signal-to-value latency in the normal frame line** (not only with `LARP_CARD_TIMES`): it is the clearest "GPU-bound" indicator for users. **[maintainability] [low-end]** Impact low, effort small.
3. **Replace `framewaits` pending `Vec` scan with a per-fence map** to keep measurement overhead flat. **[maintainability]** Impact low, effort small.
4. **Avoid settling the whole in-flight frame for a null-event fence wait** when the target value is earlier than the newest flight (settle only to that value), so CPU waits end as soon as the needed work is done. **[stutter]** Impact unknown, effort medium **(depends on `host::settle_for_fence`, outside this note)**.

## Related
- [[larp-gpu - queue and queues (command queues, submission routing)]]
- [[larp-gpu - frame (frame events, pacing, mip limits)]]
- [[larp-gpu - stall reports (stall, ticks, loopreport)]]
- [[larp-gpu - host (submission, flights and the relay)]]
