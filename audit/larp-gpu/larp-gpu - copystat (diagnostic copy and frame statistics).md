---
crate: larp-gpu
files:
  - crates/larp-gpu/src/copystat.rs (1703 lines)
lines: 1703
tags: [audit, audit/larp-gpu, topic/diagnostics, topic/statistics, topic/memory, topic/profiling]
aliases: [copy statistics, copies per frame, frame account, recording per frame, waiting for the card, timing run, LARP_GPU_TIMING report, memory map log, Counting allocator, our own allocations, fence events, slowest programs, where the slowest programs' memory is, card's time by command, refreshed ranges, copied whole]
---
# Diagnostic statistics: copies, recording, waits, memory and the timing run

**In one paragraph:** This is the diagnostics build's big report. Code all over the GPU layer bumps counters here (submissions, copies of title memory, refreshes, waits for the card, list calls, frame phases), and once per frame-rate line `log()` divides them by the frames presented and writes many `debug` lines to launcher.log: where copies go, how long the CPU waited for the GPU, the slowest GPU programs (with the `LARP_GPU_TIMING` timing run), what memory the process holds by kind, our own Rust allocations, and the game's fence waits. It also calls every other module's report. **The whole module exists only in diagnostics builds** (`lib.rs:74-75`), so it costs nothing in a normal build.

## At a glance
| | |
|---|---|
| Job | Collect and log per-frame counters; memory census; allocation counting; GPU command timing aggregation; fence wait stats |
| Runs on | Counters: any thread. `log`: the frame-rate line's thread, about once a second. Memory map walk: its own thread every 6th memory line |
| Hot path? | Only in diagnostics builds: atomic adds everywhere; a string build plus HashMap insert under a mutex per submission (`card_waited`) |
| Depends on | Nearly every module's `report` (`copystat.rs:1420-1445`, `1537-1540`), [[larp-gpu - regions (title reservations and GPU-owned memory)]], [[larp-gpu - shadow]], [[larp-gpu - resource (heaps, resources, host textures)]] (`census`), [[larp-gpu - host (submission and presents)]] |
| Used by | [[larp-gpu - host (submission and presents)]] (`card_waited` `host.rs:12220`, `range` `host.rs:14860`, `compared`, `submission_begins` `host.rs:11461`, `command_took` `host.rs:12184`), [[larp-gpu - list]] (`recorded`, `list.rs:182`), [[larp-gpu - shadow]] (`whole`), the `larp` binary (`Counting` allocator) |

## How it works

### 1. Counters
`C` (`copystat.rs:10-137`) names about 60 counters (array of 80, `copystat.rs:138-143`): submissions, title copies and bytes, refreshes and skipped refreshes, runs, page-table queries, write-watch asks and time, guard faults, list calls and their nanoseconds, waits for pipelines, dynamic descriptor slots, snapshots and compares, "copied whole" bytes, frame waits, phases after a present, list resets, card wait buckets (<2, 2-8, 8-32, >32 ms), submissions that hand nothing back, barriers, the timing run's outside-time. `add`/`count` (`copystat.rs:141-148`).

### 2. Per-range tables
- `range` (`copystat.rs:379-389`): per source range copies, bytes, µs (and `regions::refreshed`).
- `whole` (`copystat.rs:160-166`): ranges copied whole because the memory is not watched.
- `compared` (`copystat.rs:370-376`): ranges compared after submissions and bytes written back.
- `card_waited` (`copystat.rs:339-362`): bucket the wait, name every submission with a string, keep totals by name and the longest.

### 3. The timing run
With the GPU timing run (`LARP_GPU_TIMING`, read elsewhere), `command_took(op, ms)` (`copystat.rs:264-293`) adds each timed command to totals keyed by pipeline (`command_key`, `copystat.rs:298-305`), split by where its buffers live (`MEM_WORDS`: pcw, pcb, mapped, card, up, dir-pc, dir-card, faults-pc, strides-pc, `copystat.rs:216-229`). Nanosecond sums avoid rounding (`CommandTiming`, `copystat.rs:179-204`). Indirect commands are grouped by first stage (`indirect_timings`, `copystat.rs:318-335`). The slowest 24 programs of a report have their bindings noted until the next (`where_wanted`/`where_note`, `copystat.rs:233-260`).

### 4. Frame phases and threads
`present_begins`, `presented`, `recorded`, `submission_begins`/`ends` (`copystat.rs:1059-1135`): time from present to first list call / first submission, last submission to present, per-thread time between and inside submissions (user/kernel CPU via `GetThreadTimes`). Fence events: who asked, how long until set, whether set by our relay thread (`fence_asked`/`fence_set`, `copystat.rs:1569-1610`; `log_threads`, `copystat.rs:1613-1639`).

### 5. Memory
- `log_memory` (`copystat.rs:722-897`): process private/working set, PC free memory, host copies of title memory, windows, texture census (`resource::census`), alias pool (`regions::log_pool`), pool heap, host lists, our own allocations by size class, big blocks.
- `Counting<A>` (`copystat.rs:462-505`): a global allocator wrapper the `larp` binary installs in diagnostics builds; two atomic adds per allocation and free, plus tracking of blocks of 32 MB or more (`BIG`, `copystat.rs:429`).
- `log_memory_map` (`copystat.rs:571-718`): walks the whole address space with `VirtualQuery`, classifies regions (title heaps below 1 TiB, page pool, process heap segments, 4 MiB windows, write-combined, others), samples residency of one page per 64 KiB with `QueryWorkingSetEx`. Takes about 0.6 s and can hold up other threads' memory calls (89 ms for a 6.2 GB pool) (`copystat.rs:567-570`), so it runs on its own thread every 6th memory line (`copystat.rs:744-754`).

### 6. `log(frames)`
`copystat.rs:1156-1541`: divides by frames actually presented since the last line (`copystat.rs:1157-1158`), then prints the lines below and calls ~30 module reports.

## File by file
**`crates/larp-gpu/src/copystat.rs`** (1703 lines): counters (1-148), range tables (150-389), allocation counting (391-505), process/system memory and the map walk (507-718), `log_memory` and texture census lines (720-960), frame phase timing (962-1135), `log` (1137-1541), fence statistics (1543-1639), tests (1641-1703): sub-microsecond samples summed in nanoseconds; indirect keys keep the full vertex+pixel pair; indirect groups conserve all calls beyond the top 40.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `C`, `add`, `count` | `copystat.rs:10`, `141`, `146` | Counters |
| `card_waited` | `copystat.rs:339` | Card-wait buckets and longest wait |
| `command_took` | `copystat.rs:264` | Timing-run aggregation |
| `Counting` | `copystat.rs:462` | Counting global allocator |
| `log_memory` / `log_memory_map` | `copystat.rs:722` / `571` | Memory lines |
| `log` | `copystat.rs:1156` | The frame report |
| `fence_asked` / `fence_set` | `copystat.rs:1569` / `1576` | Fence wait stats |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `diagnostics` cargo feature | off in normal builds | The whole module exists only with it | `lib.rs:74-75` |
| `LARP_GPU_TIMING` | off | Enables the timing run whose results land here (read in [[larp-gpu - host (submission and presents)]]) | referenced `copystat.rs:206` |
| `WHERE_COUNT` | 24 | Slowest programs whose bindings are noted | `copystat.rs:233` |
| Memory map walk | every 6th memory line | Frequency of the address-space walk | `copystat.rs:746` |

## Log messages (all debug, diagnostics builds)
`copies per frame: ...`, `recording per frame (N frames): ...`, `other views of guarded blocks, since the start: ...`, `frame account per frame: ...`, `copied whole (memory not watched): ...`, `waiting for the card per frame: ...` (the "longest since the last line" names the slow submission), `the card's time by what ran: ...`, `the card's time by command (timing run) ...`, `the card's time by indirect pipeline ...`, `the card's time by where commands' buffers live ...` (shows if programs read PC memory, e.g. `dir-pc`), `where the slowest programs' memory is ...`, `waits for every earlier shader write ...`, `compared after submissions ...`, `thread N submitted ...`, `list calls by thread ...`, `refreshed ranges ...`, `slow refresh of ...`, `copied from ...`, `memory map (N regions, X ms): ...`, `memory map, other private allocations by size ...`, `memory kept beside the lines below ...`, `memory of textures ...`, `memory: X MB private ...`, `memory, what holds it ...`, `memory, more ...`, `memory, windows ...`, `the title's fence events per frame ...`.

## Performance
- Release builds: nothing (module not compiled).
- Diagnostics builds: `card_waited` formats a string for every submission (~40 a frame) and inserts into a mutex-protected `HashMap` (`copystat.rs:348-361`); `Counting` adds atomics to every allocation; the memory-map walk every few seconds can pause other threads' memory calls for tens of milliseconds. Do not judge smoothness with a diagnostics build.

## Risks, bugs and oddities
1. **The diagnostics build itself stutters** periodically from the memory-map walk (`copystat.rs:567-570`) (high confidence, documented).
2. `COUNTERS` is 80 while the enum has fewer entries (harmless spare slots, `copystat.rs:138`).
3. `log_memory_map` stops if `VirtualQuery` fails or the address does not advance (`copystat.rs:601-618`); fine.

## How it could be improved
1. **Make the memory-map walk opt-in** (an env var) so diagnostics runs measure smoothness honestly. **[stutter]** Impact: medium for measurements. Effort: small.
2. **Key `card_waited` by a hash, build the string only for new keys/the longest**. **[low-end]** Impact: low. Effort: small.
3. **Write counters to a CSV per second** so the owner can graph stutter against copies/waits in a spreadsheet. **[maintainability]** Impact: medium for tuning. Effort: small.

## Related
- [[larp-gpu - host (submission and presents)]]
- [[larp-gpu - regions (title reservations and GPU-owned memory)]]
- [[larp-gpu - resource (heaps, resources, host textures)]]
- [[larp-gpu - shadow]]
- [[larp-gpu - memory (title memory by address for ray-tracing shaders)]]
