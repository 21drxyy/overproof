---
crate: larp-gpu
files:
  - crates/larp-gpu/src/stall.rs (407 lines)
  - crates/larp-gpu/src/stall/ticks.rs (110 lines)
  - crates/larp-gpu/src/loopreport.rs (113 lines)
lines: 630
tags: [audit, audit/larp-gpu, topic/diagnostics, topic/freeze, topic/shaders]
aliases: [stall, freeze, hang, game stopped making frames, no frame begun, larp-stall thread, LARP_STALL_S, stalls.log, LARP_DATA_DIR, thread stacks, Doing, ticks, LARP_LOG_TICKS, loop report, LARP_LOOP_REPORT, iteration limit, shader loop stopped]
---
# Stall reports, tick counts and the shader loop report

**In one paragraph:** When the game freezes (stops making frames), you want to know who is waiting for whom. `stall.rs` gives every VODKA thread a small "what am I waiting for" slot that is filled in only when the thread is about to block (a lock, a GPU fence, a pipeline compile). A watcher thread, `larp-stall`, checks ten times a second whether a new frame has begun; if none has for 20 seconds (`LARP_STALL_S`) it writes every waiting thread, the state of key locks and what each command queue holds to `launcher.log` and `stalls.log`, and dumps every thread's stack once. The same thread also drives `crate::host::tick()` every 100 ms. `stall/ticks.rs` (diagnostics builds) counts calls of the game's simulation tick hook. `loopreport.rs` (diagnostics builds) finds shader loops that VODKA's shader translator cut off at its safety iteration limit, which can explain wrong-looking effects.

## At a glance
| | |
|---|---|
| Job | Freeze diagnosis; per-second game tick counts; shader loop-limit report |
| Runs on | `larp-stall` thread (1, default priority, wakes every 100 ms; not started with `LARP_STALL_S=0`). Notes are written by whichever thread waits |
| Hot path? | `doing()` is on wait paths only: a few atomic stores into the thread's own cache line, no clock read (`crates/larp-gpu/src/stall.rs:108-121`) |
| Depends on | `crate::frame::current` ([[larp-gpu - frame (frame events, pacing, mip limits)]]), [[larp-gpu - queue and queues (command queues, submission routing)]] (`held_report`, `presented`), `crate::watch` (lock state), `crate::host` (`tick`, `submitting_now`), `larp_shader::emit` (loop report), `larp_loader::dump_stacks` |
| Used by | Every VODKA wait site that calls `stall::doing`, e.g. the value watcher in `queue.rs` (`crates/larp-gpu/src/queue.rs:156`), pipeline waits, card waits; the diagnostics report (`loopreport::report`) |

## How it works

### 1. Noting a wait (`doing`)
Each thread gets one of 256 slots on first use (`slot`, `crates/larp-gpu/src/stall.rs:139-151`). Each slot is 64-byte aligned so threads never share a cache line (`crates/larp-gpu/src/stall.rs:80-95`). `doing(what, arg)` stores what (`Doing` enum: Idle, GuardsLock, JournalLock, ReadingWait, ChangeWait, Handler, CardWait, LineWait, WideWait, PipelineWait, PipelineMake; `crates/larp-gpu/src/stall.rs:24-55`), an argument (usually an address) and the coarse time, and returns a guard that restores the previous note when dropped (`crates/larp-gpu/src/stall.rs:153-208`). The time comes from `COARSE`, updated by the watcher every 100 ms, because one run made 8,346 notes and 26,239 lock takes per frame and reading the clock for each was measurable (`crates/larp-gpu/src/stall.rs:108-121`). In a Tracy build each note is also a profiler zone (`crates/larp-gpu/src/stall.rs:161-181`). `took(which)` records the last thread to take the guards' or journal's lock, writing only on change (`crates/larp-gpu/src/stall.rs:222-241`).

### 2. The watcher (`larp-stall`)
`start` (`crates/larp-gpu/src/stall.rs:251-291`) spawns it unless `LARP_STALL_S=0`. Every 100 ms it updates `COARSE`, calls `crate::host::tick()`, runs the ticks report (diagnostics), and compares `crate::frame::current()` with the last frame. If no frame began for `LARP_STALL_S` seconds (default 20) it calls `say` once, dumps every thread's stack once per run (before the game's own 30 s watchdog would kill it, `crates/larp-gpu/src/stall.rs:281-286`), and says again at 3x the time (60 s) so you can see what moved between the two.

### 3. The report (`say`)
`say(why)` (`crates/larp-gpu/src/stall.rs:347-407`) lists each non-idle slot: thread id, thread name (`GetThreadDescription`), what it waits for, where, for how many ms; the count of idle threads; what the host is submitting now; the guards' and journal's locks (held/free, last taker); and `queue::held_report()` (what each waiting queue stands at). It writes this first to `stalls.log` in `LARP_DATA_DIR` (in case the log pipe itself is what is stuck), then to the log.

### 4. Tick counts (`stall/ticks.rs`, diagnostics builds)
With `LARP_LOG_TICKS=1` (and stall watching on), the HLE layer's game-tick detour calls `entered`, `calling`, `returned`; once a second the watcher logs the totals with the frame and present counts, showing whether the game's simulation is ticking while frames are not (`crates/larp-gpu/src/stall/ticks.rs:17-79`).

### 5. Loop report (`loopreport.rs`, diagnostics builds)
VODKA's shader translator caps loops at an iteration limit so a broken loop cannot hang the GPU. With `LARP_LOOP_REPORT=1` (switch read in `larp_shader::emit::loop_report`), translated shaders write the program hash and loop offset into a CPU-mapped buffer bound at a fixed descriptor slot whenever the limit stops a loop (`crates/larp-gpu/src/loopreport.rs:1-11`, `:49-64`). `report` reads and clears it, warning once per loop (`crates/larp-gpu/src/loopreport.rs:71-113`).

## File by file
- **`crates/larp-gpu/src/stall.rs`** (407 lines): slots, `Doing`, `doing`, `took`, the `larp-stall` watcher, stack dump hook (`stacks_with`, `crates/larp-gpu/src/stall.rs:295-316`), thread names and `say`. No tests.
- **`crates/larp-gpu/src/stall/ticks.rs`** (110 lines): tick hook counters and once-a-second report; tests for counter snapshot order and that a delayed watcher does not report in bursts. Compiled only with `diagnostics` (`crates/larp-gpu/src/stall.rs:21-22`).
- **`crates/larp-gpu/src/loopreport.rs`** (113 lines): the loop report buffer, binding and reading. No tests.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `Doing` | `crates/larp-gpu/src/stall.rs:27` | Kinds of waits |
| `doing`, `Noted` | `crates/larp-gpu/src/stall.rs:196`, `:154` | Note a wait until the guard drops |
| `took`, `TAKER` | `crates/larp-gpu/src/stall.rs:229`, `:224` | Last lock taker |
| `start` | `crates/larp-gpu/src/stall.rs:251` | `larp-stall` watcher |
| `say` | `crates/larp-gpu/src/stall.rs:347` | Writes the stall report |
| `stacks_with`, `stacks` | `crates/larp-gpu/src/stall.rs:298`, `:308` | One-time stack dump |
| `ticks::configure`, `entered`, `calling`, `returned`, `report` | `crates/larp-gpu/src/stall/ticks.rs:19-79` | Tick counts |
| `loopreport::show`, `report` | `crates/larp-gpu/src/loopreport.rs:52`, `:71` | Loop report |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `LARP_STALL_S` | 20 | Seconds without a frame before reporting; `0` disables the watcher (and with it `host::tick` calls from this thread) | `crates/larp-gpu/src/stall.rs:247` |
| `LARP_DATA_DIR` | (launcher sets) | Folder for `stalls.log` | `crates/larp-gpu/src/stall.rs:392` |
| `LARP_LOG_TICKS` | off | `1`: once-a-second tick totals (diagnostics builds) | `crates/larp-gpu/src/stall/ticks.rs:20` |
| `LARP_LOOP_REPORT` | off | `1`: shader loop-limit report (diagnostics builds; read in `larp_shader`) | `crates/larp-gpu/src/loopreport.rs:1`, `:53` |
| `LARP_STACKS` | (mentioned) | Diagnostics builds print stacks at set times instead | comment `crates/larp-gpu/src/stall.rs:306-307` |
| `SLOTS` | 256 threads | Max threads with a note slot | `crates/larp-gpu/src/stall.rs:78` |

## Log messages
- `stall: no frame begun for N s (frame F); <submitting now>; K threads of ours noted a wait (I more idle); guards' lock held/free (...), journal's ... ` (warn) followed by `  stall: thread <id> "<name>": <Doing> at <addr> for <ms> ms` lines and queue lines like `queue 0x... kind 2 stands at ...`. **Search "stall:" after a freeze.**
- `stall: no frame begun; every thread's stack follows (said once)` (warn) then the stacks.
- `ticks: in-game hook totals` (info, diagnostics, `LARP_LOG_TICKS=1`).
- `loop report: translated loops stopped by the iteration limit are named (LARP_LOOP_REPORT)` (debug), `loop report: a translated loop was stopped by the iteration limit (said once per loop)` (warn, with `hash` and `loop_at`), `loop report: not shown in a view heap whose slots lie elsewhere` (warn), and the per-report debug summary.

## Performance
- The watcher wakes 10 times a second: negligible CPU on a 6-core PC.
- `doing` only runs where a thread is about to block; stores stay in the thread's own cache line.
- `say` opens thread handles and the log file only during a stall.

## Risks, bugs and oddities
1. **`LARP_STALL_S=0` also stops `crate::host::tick()` from this thread** (`crates/larp-gpu/src/stall.rs:253-255`, `:269`). If `host::tick` does periodic work (its purpose is outside this note), turning stall reports off could change behaviour. **(unsure what `tick` does)** Confidence: medium that the coupling exists.
2. Threads past 256 note nothing (`crates/larp-gpu/src/stall.rs:77-78`). The game plus VODKA stay well below that. Low.
3. `stalls.log` is appended every stall forever (no rotation). Low.

## How it could be improved
1. **Decouple `host::tick()` from the stall watcher** so turning reports off never changes runtime behaviour. **[stability] [maintainability]** Impact low to medium, effort small.
2. **Add a shorter "hitch" variant** (for example a 2-second freeze) that logs the same slot snapshot once per incident, so long hitches while driving (streaming) are explained, not only full freezes. **[stutter]** Impact medium for diagnosis, effort small.
3. **Include GPU memory budget/usage in the stall header** (DXGI `QueryVideoMemoryInfo`), since a 96%-full 8 GB card can make the driver page memory and appear frozen. **[low-end]** Impact medium for diagnosis, effort small.

## Related
- [[larp-gpu - queue and queues (command queues, submission routing)]]
- [[larp-gpu - fences and waits (fence, framewaits, submitahead, submitzones)]]
- [[larp-gpu - frame (frame events, pacing, mip limits)]]
- [[larp-gpu - host (submission, flights and the relay)]]
