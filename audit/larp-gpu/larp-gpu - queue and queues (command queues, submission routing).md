---
crate: larp-gpu
files:
  - crates/larp-gpu/src/queue.rs (1381 lines)
  - crates/larp-gpu/src/queues.rs (495 lines)
lines: 1876
tags: [audit, audit/larp-gpu, topic/frame-submission, topic/queues, topic/async-compute, topic/present]
aliases: [command queue, ExecuteCommandLists, execute, present, PresentX, queue wait, queue signal, held submissions, release_held, RELEASING lock, larp-value-wait, value watcher, async compute, LARP_ASYNC_COMPUTE, LARP_ONE_QUEUE, LARP_OPT_RELEASE_HELD, host queues, graphics queue, compute queue, a wait for a memory value was not met at a present, a queue still held a submission at a present, HDR10 plane, timestamp frequency]
---
# Command queues: submitting the game's work, cross-queue waits, and presenting

**In one paragraph:** The game has one graphics queue and four compute queues (a "queue" is the line that command lists are submitted to and run from, in order). It orders them against each other with "fences" (counters that a queue signals and another waits for) and with waits on memory values. VODKA maps all five onto just **two real D3D12 queues** on the PC: one graphics, one compute (a true async-compute queue by default). `queue.rs` implements the console queue object: `ExecuteCommandLists` (submit), `Signal`, `Wait`, and `PresentX` (show a frame). When a queue has to wait for something not ready yet, VODKA **holds** the submissions in a per-queue line and releases them when the fence or memory value arrives. At every present, anything still held is forced through so frames keep moving. `queues.rs` decides which host queue each submission goes to and holds the diagnostics counters for cross-queue ordering.

## At a glance
| | |
|---|---|
| Job | Console command queue object (submit, signal, wait, present); hold and release waiting work; route to 2 host queues |
| Runs on | The game's submitting threads (named "title: submits") and presenting thread ("title: presents"); plus one VODKA thread `larp-value-wait` that polls memory values every 100 microseconds while a queue stands at one |
| Hot path? | Yes: every submission, signal and wait of every frame, and the present |
| Depends on | [[larp-gpu - list (command lists and their methods)]] (detach, recycle, `ValueWait`), [[larp-gpu - list thin (deferred list translators)]] (`thin_submitted`), [[larp-gpu - host (submission, flights and the relay)]] (`execute`, `execute_late`, `late_signal`, `late_met`, `present`), [[larp-gpu - fences and waits (fence, framewaits, submitahead, submitzones)]], `crate::dlssfg`, `crate::reflex` |
| Used by | The game (through the device's queue creation), `crate::host` (helper/lander call `release_held`), [[larp-gpu - stall reports (stall, ticks, loopreport)]] (`held_report`) |

## How it works

### 1. Creating queues
`create` and `create_x` (console description: engine/pipe and queue index, which VODKA ignores) box a `Queue` holding its kind, description and a `held` line (`crates/larp-gpu/src/queue.rs:701-756`). The layout is pinned so the game can read `kind` at 0x10 (`crates/larp-gpu/src/queue.rs:42`). Older and newer game layouts differ: newer queues have two more methods before `Signal`, so slots from 14 on move by 2 (`crates/larp-gpu/src/queue.rs:1292-1301`). The table has 38 slots so unknown calls are answered and logged rather than jumping past the table (`crates/larp-gpu/src/queue.rs:1303-1317`). `CopyPageMappingsBatchX` (slot 29), which the game's streaming pager calls, is **not implemented** (`crates/larp-gpu/src/queue.rs:1284-1286`).

### 2. Which real queue (queues.rs)
- `for_kind(kind)`: compute-type game queues go to host queue `COMPUTE` (1), everything else to `GRAPHICS` (0) (`crates/larp-gpu/src/queues.rs:124-126`). All four game compute queues share one host compute queue, in submission order (`crates/larp-gpu/src/queues.rs:1-6`).
- `async_compute()`: **on by default** (comment: "+14.2% city 1% lows, faster load"); the compute host queue is a real `D3D12_COMMAND_LIST_TYPE_COMPUTE` queue so compute work can overlap graphics on the GPU. `LARP_ASYNC_COMPUTE=0` makes it a second direct queue (`crates/larp-gpu/src/queues.rs:88-111`). `allocator_kind` picks compute allocators to match (`crates/larp-gpu/src/queues.rs:114-120`).
- `LARP_ONE_QUEUE=1` sends everything to the graphics queue (a debugging switch to see whether a fault needs two queues) and disables async compute (`crates/larp-gpu/src/queues.rs:131-140`).
- Ordering between the two host queues is done by host fence waits placed by `crate::host::Host::order` only where needed; the module header lists the reasons (`WHY_TITLE`, `WHY_SHARED`, `WHY_SEND`, `WHY_UNTOLD`, `WHY_SETUP`, `WHY_FETCH`) (`crates/larp-gpu/src/queues.rs:25-65`, `:152-182`). VODKA's own uploads and copies go to the graphics queue; some final copies go to a separate copy queue (`crates/larp-gpu/src/queues.rs:8-24`).
- The rest of `queues.rs` is diagnostics counters and the per-frame report lines (`crates/larp-gpu/src/queues.rs:184-495`), compiled to no-ops in normal builds.

### 3. Submitting (`execute`)
`execute` (`crates/larp-gpu/src/queue.rs:793-860`) on the game's submitting thread:
1. Starts a `framewaits` timer and a `submitzones` zone (see [[larp-gpu - fences and waits (fence, framewaits, submitahead, submitzones)]]).
2. In deferred-list mode, swaps the game's lists for VODKA's translated back lists, **waiting for translation** (`thin_submitted`, `crates/larp-gpu/src/queue.rs:803-808`).
3. Calls `submit_cut` (`crates/larp-gpu/src/queue.rs:236-325`):
   - With `LARP_SUBMIT_AHEAD`, the host lists are detached here and the rest happens on a VODKA thread (`Ahead`, `crates/larp-gpu/src/queue.rs:241-247`, `:330-391`).
   - If the queue holds nothing, the lists before the first one containing a memory-value wait run at once (`crates/larp-gpu/src/queue.rs:249-256`). With `host::late()` (default) they are sent to the GPU **without the CPU waiting** (`sendprep::execute` or `execute_late`); otherwise they run and are waited for (`host.execute`) and their descriptor-table slots are freed (`crates/larp-gpu/src/queue.rs:272-295`). The comment records that forgetting `tables_done` here once exhausted the descriptor ring ("3,143 of 15,942 tables refused in one frame").
   - The rest is cut into parts at their waits (`detach_parts`) and pushed onto the queue's `held` line as `Value` waits and `Run` entries (`crates/larp-gpu/src/queue.rs:300-321`).
   - Finally `release_held` runs anything now ready.

The comment block at `crates/larp-gpu/src/queue.rs:207-228` explains why lists are cut part by part: holding whole submissions made the game's queues deadlock on each other until the present forced them, "about 2.5 s, every frame".

### 4. Signal and wait
- `signal` (`crates/larp-gpu/src/queue.rs:896-925`): if the queue holds something, the signal is held behind it; else if work is in flight on the GPU, the fence is set when that work lands (`late_signal`); else set now. With `LARP_SUBMIT_AHEAD` busy, the call is pushed to that thread.
- `wait` (`crates/larp-gpu/src/queue.rs:933-986`): if the fence is already at the value and nothing is held, nothing happens. Otherwise a `Held::Wait` goes on the line, the queue is marked waiting, and `release_held` is tried.
- Held fences keep their own reference so the game can release them early (test `crates/larp-gpu/src/queue.rs:1326-1380`).

### 5. Releasing held work (`release_held`, `drain_held`)
`release_held(all, by)` (`crates/larp-gpu/src/queue.rs:423-438`) is called after every submission, signal, wait, present, fence set, landing (helper thread) and by the value watcher. A lock-free counter skips everything when no queue waits (`WAITING_LEN`, `crates/larp-gpu/src/queue.rs:66`). Otherwise it takes the global `RELEASING` mutex (time spent waiting for it is counted per caller, `crates/larp-gpu/src/queue.rs:108-124`) and runs `drain_held` (`crates/larp-gpu/src/queue.rs:491-631`): for each waiting queue, pop entries from the front while they are ready: a fence wait whose fence has the value, a memory-value wait that is met (or will be met by a write in flight, `value_met`, `crates/larp-gpu/src/queue.rs:689-694`), submissions (sent late, or executed and recycled), and signals. It repeats until a pass moves nothing. `RELEASING` is held for the whole pass, including waits for the GPU (justified at `crates/larp-gpu/src/queue.rs:72-87`).

`LARP_OPT_RELEASE_HELD` (via `crate::renderopt`) lets non-forcing callers skip if another thread holds the lock, setting a `RECHECK` flag the holder honours (`crates/larp-gpu/src/queue.rs:440-488`).

### 6. The value watcher thread (`larp-value-wait`)
The game sometimes stores a value that a queue waits for **from the CPU**, with no VODKA call behind it (its "CPU gate word"). Without anyone looking, a frame could stall. So when any queue stands at an unmet value, a thread named `larp-value-wait` (spawned once, default stack, `frame_thread()` placement) wakes every **100 microseconds** (`VALUE_WATCH`), peeks with `try_lock`, and calls `release_held` when a value is met (`crates/larp-gpu/src/queue.rs:132-201`). It sleeps on a condition variable when no queue stands at a value.

### 7. Present (`present`)
`present` (`crates/larp-gpu/src/queue.rs:1105-1229`):
1. Names the thread "title: presents", drains `submitahead`, releases held work normally (if `late`), then **forces everything still held** (`release_held(true, ...)`): any unmet wait is passed. Logged as `queues: a wait for a memory value was not met at a present; the queue runs on` (first 16) and `queues: a queue still held a submission at a present; its fence was not reached` (once) (`crates/larp-gpu/src/queue.rs:1125-1143`, `:534-545`, `:599-608`). This is a deliberate shortcut: on the console the present would wait in line.
2. Every power-of-two frame logs draw/dispatch counts and shader-cache hit counts (`crates/larp-gpu/src/queue.rs:1146-1169`).
3. Picks the base plane: the HDR10 plane (colour space 12) if present, else the first; the others are overlays (HUD) (`crates/larp-gpu/src/queue.rs:1176-1210`).
4. Calls `host.present` between `reflex::present_begin/end` (NVIDIA Reflex markers) (`crates/larp-gpu/src/queue.rs:1211-1213`).
5. Runs the `on_present` hook (used by input latency measurement in `larp-hle`), marks the Tracy frame (`crates/larp-gpu/src/queue.rs:1223-1227`).

### 8. Bottom-of-pipe values (`Written`)
`Written` (`crates/larp-gpu/src/queue.rs:1000-1072`) is what a list's deferred write stores when it lands: a value, a "GPU timestamp" (actually CPU time since process start at landing, at 100 MHz, `TIMESTAMP_FREQUENCY`, `crates/larp-gpu/src/queue.rs:996`, `:1046-1050`), the CPU performance counter, a mapped host value, a query answer, or VODKA-own words.

## File by file
- **`crates/larp-gpu/src/queue.rs`** (1381 lines): the queue object and its tables, `submit_cut`, `Ahead` (submit-ahead payload), `release_held`/`drain_held`, the value watcher, `held_report` for stall reports (`crates/larp-gpu/src/queue.rs:639-681`), signal/wait/present, `Written`, frame counting (`presented`, `crates/larp-gpu/src/queue.rs:1095`), diagnostics `blinks` (logs a black frame after a non-black one, `crates/larp-gpu/src/queue.rs:1232-1260`). One test: held waits and signals keep fence references until drained or the queue is released (`crates/larp-gpu/src/queue.rs:1319-1381`).
- **`crates/larp-gpu/src/queues.rs`** (495 lines): host queue indices, async-compute and one-queue switches, `for_kind`, wait reasons, send kinds, bottom-of-pipe write kinds, and diagnostics counters with their report lines. No tests.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `Queue`, `Held` | `crates/larp-gpu/src/queue.rs:34`, `:45` | Queue object; Wait / Value / Run / Signal entries |
| `execute` | `crates/larp-gpu/src/queue.rs:793` | `ExecuteCommandLists` |
| `submit_cut` | `crates/larp-gpu/src/queue.rs:236` | Runs what can run, holds the rest part by part |
| `release_held`, `drain_held` | `crates/larp-gpu/src/queue.rs:423`, `:491` | Releases held work as fences/values arrive |
| `watch_values` | `crates/larp-gpu/src/queue.rs:150` | `larp-value-wait` thread |
| `signal`, `wait` | `crates/larp-gpu/src/queue.rs:896`, `:933` | Queue fence signal/wait |
| `present` | `crates/larp-gpu/src/queue.rs:1105` | PresentX |
| `held_report` | `crates/larp-gpu/src/queue.rs:639` | Text for the stall report |
| `Written` | `crates/larp-gpu/src/queue.rs:1000` | Deferred bottom-of-pipe write values |
| `Ahead` | `crates/larp-gpu/src/queue.rs:330` | Submit-ahead payload |
| `for_kind`, `async_compute`, `compute_type` | `crates/larp-gpu/src/queues.rs:124`, `:88`, `:105` | Host queue routing |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `LARP_ASYNC_COMPUTE` | on | `0/off/false/no`: compute host queue becomes a second direct queue | `crates/larp-gpu/src/queues.rs:93` |
| `LARP_ONE_QUEUE` | off | `1`: all submissions on the graphics host queue | `crates/larp-gpu/src/queues.rs:134` |
| `LARP_OPT_RELEASE_HELD` | (see renderopt) | Non-blocking release passes | `crate::renderopt::release_held()` used at `crates/larp-gpu/src/queue.rs:432` |
| `LARP_SUBMIT_AHEAD` | (see submitahead) | Submission on a VODKA thread | `crate::submitahead::on()` at `crates/larp-gpu/src/queue.rs:241` |
| `LARP_GPU_TIMING` | unset | Set: submissions are waited for (`late()` false) | `crates/larp-gpu/src/host.rs:5262` |
| `VALUE_WATCH` (constant) | 100 us | Value watcher poll interval | `crates/larp-gpu/src/queue.rs:133` |
| `TIMESTAMP_FREQUENCY` (constant) | 100,000,000 | Reported GPU timestamp rate | `crates/larp-gpu/src/queue.rs:996` |

## Log messages
- `queues: command queue made` / `queues: console command queue made` (debug).
- `queues: a submission is given to its queue part by part (its lists wait for memory values)` (debug, first 8).
- `queues: a queue is told to wait for a fence` (debug, first 8) and `queues: a queue waits for a fence not reached yet` (debug, first 8).
- `queues: a memory value a queue stood at was stored with no call behind it; the queues are looked at` (debug, first 4 then powers of two): the value watcher did its job.
- `queues: no thread to watch the memory values they wait for` (warn): the watcher could not start; frames may stall until the next present.
- `queues: a wait for a memory value was not met at a present; the queue runs on` (warn, first 16): ordering was broken to keep frames moving. Possible flicker or one-frame glitches.
- `queues: a queue still held a submission at a present; its fence was not reached` (warn, once).
- `queues: command lists submitted with no host device to run them` (warn, once).
- `present: draws and dispatches since the last line, and those run on the host` (debug, power-of-two frames).
- `shaders: from the cache and translated so far` (debug, power-of-two frames from 256).
- `host queues: true async compute queue enabled (LARP_ASYNC_COMPUTE=1)` and `host queues: one (LARP_ONE_QUEUE=1); ...` (info, start).
- Diagnostics builds: `host queues per frame: ...`, `bottom-of-pipe writes of the title per frame: ...`, `present: a black frame after a frame that was not`.

## Performance
- **Global `RELEASING` mutex** serialises all release passes and is held during GPU waits (`crates/larp-gpu/src/queue.rs:72-87`). Contention is measured (`release_waited`), shown in the frame-rate line. On a 6-core CPU with the game's several submitting threads, this is a plausible source of short stalls; `LARP_OPT_RELEASE_HELD` exists to reduce it.
- **`larp-value-wait`** sleeps 100 us in a loop while any queue stands at an unmet value. On Windows a 100 us sleep usually rounds up to the timer resolution (about 0.5 to 1 ms, or 15.6 ms if no high-resolution timer is active) **(unsure: depends on Rust's sleep implementation and the process timer resolution)**. It costs little CPU but can add up to that latency to cross-queue progress.
- Each `drain_held` pass clones the `WAITING` vector (small).
- Async compute (default) lets compute overlap graphics on the GPU; on an RTX 2070 (Turing supports async compute, with less overlap benefit than newer GPUs) this can help or slightly hurt; the comment cites +14.2% 1% lows on another machine.

## Risks, bugs and oddities
1. **Forced release at present breaks ordering** (`crates/larp-gpu/src/queue.rs:1125-1143`): documented shortcut; may cause rare one-frame glitches (reading data not written yet). Search the log for the two warnings above. Confidence: high that it happens when the warnings appear.
2. **The module header is outdated:** "Submitted lists run on the host GPU and are waited for, so fence signals complete at once" (`crates/larp-gpu/src/queue.rs:1-2`) is only true with `LARP_GPU_TIMING` set; by default submissions are sent late. Confidence: high. **[maintainability]**
3. **"GPU timestamps" are CPU wall-clock at landing**, not GPU time (`crates/larp-gpu/src/queue.rs:1046-1050`). Anything the game derives from them (GPU frame time, dynamic resolution) sees the submission-to-landing interval instead. Confidence: high.
4. **`CopyPageMappingsBatchX` is not implemented** (`crates/larp-gpu/src/queue.rs:1284-1286`): the game's streaming pager's tile mapping copies do not run. If the game relies on them for texture streaming, this could contribute to pop-in or missing detail **(unsure, `crate::pager` decides what happens instead)**. Confidence: medium.
5. Present uses only the first resource of each plane and assumes the whole plane covers the screen (`crates/larp-gpu/src/queue.rs:1099-1104`). Confidence: high, impact low.
6. Present's HUD planes are composited by the host (`host.present(&texture, &over, ...)`); `over` is built into a new `Vec` each frame (trivial cost).

## How it could be improved
1. **Use a high-resolution waitable timer or `WaitOnAddress` for `larp-value-wait`** instead of a 100 us sleep loop, so cross-queue releases happen within microseconds without spinning. **[stutter]** Impact low to medium, effort small.
2. **Turn on `LARP_OPT_RELEASE_HELD` by default** if it proves stable, so submitting threads do not block on another thread's release pass. **[stutter]** Impact low to medium, effort small (testing).
3. **Report real GPU timestamps** (host timestamp queries resolved on landing) for `Written::GpuTimestamp`. **[low-end]** Impact unknown, effort medium.
4. **A/B `LARP_ASYNC_COMPUTE=0` on the RTX 2070**: Turing's async compute gains are smaller; the owner can measure both. **[low-end]** Impact unknown, effort none (setting).
5. **Fix the header comment** to describe the late (sent-ahead) default. **[maintainability]** Impact low, effort small.
6. **Implement or explicitly stub-log `CopyPageMappingsBatchX`** with a counter in the frame report so its impact on streaming is visible. **[pop-in]** Impact unknown, effort small to large.

## Related
- [[larp-gpu - list (command lists and their methods)]]
- [[larp-gpu - list thin (deferred list translators)]]
- [[larp-gpu - fences and waits (fence, framewaits, submitahead, submitzones)]]
- [[larp-gpu - stall reports (stall, ticks, loopreport)]]
- [[larp-gpu - host (submission, flights and the relay)]]
