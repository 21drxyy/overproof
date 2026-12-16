---
crate: larp-gpu
files:
  - crates/larp-gpu/src/host.rs lines 14700-15538 (of 19951)
lines: 839
tags: [audit, audit/larp-gpu, topic/memory-copies, topic/cpu-cost, topic/threads, topic/gpu-memory]
aliases: [Batch, Gathered, refresh batch, wide refresh, WIDE_FROM, parallel refreshes, copy_mapped, read_sparse, read_pieces, ReadProcessMemory, NtWriteVirtualMemory, write_mapped, read_into, read_title, on_wine, Wine detection, wait_card, wait_long, unfinished_flights, say_flights, card wait not ended after 10 s, guard page, read_back_buffer, upload_buffer, host buffers]
---
# Refresh batches, safe copies of game memory, card waits and host buffers

**In one paragraph:** Before the GPU runs a submission, every host copy of game memory it reads must be "refreshed" with whatever the game's CPU wrote since. This part of `host.rs` gathers those refreshes per buffer (`Batch`) and runs them, **spreading them across several threads** when there are four or more. It also contains the low-level, crash-proof copy routines: the game may unmap memory at any moment, so copies go through the Windows kernel (`ReadProcessMemory`, `NtWriteVirtualMemory`), which reports a missing page instead of crashing the process. Finally it has the general "wait for the GPU" helper, the crash-log helper that names flights, Wine detection and the creation of upload and read-back buffers.

## At a glance
| | |
|---|---|
| Job | Gather and run host-copy refreshes (in parallel when many); copy game memory safely; write shader results back into game memory; wait for the GPU with diagnostics; make upload/read-back buffers |
| Runs on | Submitting thread, plus the shadow worker pool (`crate::shadow::wide_for_each`) for wide refreshes; `write_mapped` on the relay thread; `wait_card` on whichever thread waits |
| Hot path? | Yes: refreshes and copies are the biggest CPU cost of a submission (comments: 45-50 ms a frame before parallelising) |
| Depends on | [[larp-gpu - shadow]], [[larp-gpu - watch]], [[larp-gpu - safecopy]], [[larp-gpu - regions]], [[larp-gpu - pieces]], [[larp-gpu - heaps]], [[larp-gpu - hostmem]], [[larp-gpu - stall]] |
| Used by | [[larp-gpu - host (HostList recording methods)]] (`run_deferred`), [[larp-gpu - host (Host methods - submit, queue order and crash data)]], `crate::shadow` |

## How it works

### Refresh batches (`Batch`, `Gathered`, `WIDE_FROM`)
- `Batch` (`host.rs:14730-14742`) holds, per host copy, one merged span of plain refreshes and a list of exact ranges (`Gathered`, `host.rs:14745-14759`), plus card copies planned for the submission. An index map (`index`) replaced a linear search that was "tens of millions of comparisons a frame" because one list adds ~4,100 copies.
- `add` / `add_exact` / `has` (`host.rs:14785-14813`).
- `flush_one(shadow)` (`host.rs:14817-14827`): before shaders get a range of one copy, refresh only that copy (flushing all at every dispatch range caused thousands of write-watch queries a frame).
- `update` (`host.rs:14830-14877`): `shadow.update(from, len)` for the span, `shadow.take_exact` for exact ranges; counts bytes and time into `PREPARING`.
- `title_written` / `flush` (`host.rs:14881-14959`): before a step that writes game memory and before the lists run. One write-watch query for all copies (`crate::watch::ask_ahead`); with `WIDE_FROM` = 4 or more copies, runs them on the shadow worker threads, one copy per job (`host.rs:14700-14712`: the 60-odd refreshes per submission took 45-50 ms a frame one after another). Diagnostics count wall time, job time, longest job and the submitting thread's own share in `WIDE_REFRESH`.

### Safe copies of game memory (`copy_mapped`, `read_sparse`, `read_pieces`, `read_to`)
- `copy_mapped(dst, src, len, title_dst)` (`host.rs:14972-15042`): refuses copies to/from geometry "pieces" (done on the GPU instead); counts reads from GPU-owned buffers; tells the write watch and buffer objects when writing into game memory; then `read_to`. If it fails: leaves a not-fully-mapped game destination alone, else reads around holes (`read_sparse` for 64 KiB or more into host memory, `read_pieces` otherwise). The comment records that asking `VirtualQuery` first cost about 2 ms per copy in the game's big pools (100-200 MB/s) and was a seventh of the submitting thread's time.
- `read_sparse` (`host.rs:15046-15099`): walks regions with `VirtualQuery`; uncommitted, no-access and **guard pages** are zero-filled without touching them (two runs found copies reaching ten guard pages at the bottom of thread stacks; reading one would remove the guard or overflow a stack).
- `read_pieces` (`host.rs:15101-15118`): 64 KiB then 4 KiB pieces, zeros for what fails.
- `read_to` (`host.rs:15280-15309`): first `crate::safecopy::read` in place (no system call) when the destination is ours; if both sides are in committed game heaps, an in-place AVX2 copy guarded by an exception handler (`copy_known`); else `ReadProcessMemory`.
- `read_into` / `read_title` / `read` (`host.rs:15255-15276`).
- `write_mapped` (`host.rs:15341-15389`): writes shader results into game memory. On Windows uses `NtWriteVirtualMemory` (not `WriteProcessMemory`, which queries pages first: putting back shader writes had cost 1.2-1.9 s a frame for 430-800 pieces). Under Wine, writes to one's own process go through the wineserver, so it uses `ReadProcessMemory` the other way round. Falls back to 64 KiB / 4 KiB pieces and reports failures as race 7.
- `on_wine()` (`host.rs:15326-15336`): looks for `wine_get_version` in ntdll.
- `for_pieces` (`host.rs:15393-15401`).

### Waiting for the GPU (`wait_card`, `wait_long`, `unfinished_flights`, `say_flights`, `flights_of`)
- `wait_card(event, what)` (`host.rs:15223-15250`): marks the stall watcher "card wait"; unless `LARP_CARD_WAIT=0/off`, uses `cardwait::wait` (1-second slices, removal detection, a 30 s bound by default, see [[larp-gpu - host (tests and wait test support)]]); otherwise waits forever (diagnostics: warn after 10 s, list unfinished flights, poll for removal).
- `say_flights` (`host.rs:15139-15175`): logs flights oldest first with each list's pipelines and, in diagnostics, up to 400 noted commands; used at device removal and when waits do not end.
- `flights_of` (`host.rs:15121-15129`), `unfinished_flights` and `wait_long` (diagnostics, `host.rs:15183-15215`).

### Host buffers (`read_back_buffer`, `upload_buffer`)
`host.rs:15403-15537`: both first try a sub-allocation from the layer's own heaps (`crate::heaps::buffer`), else a committed resource; count in `crate::hostmem` pools and `MADE`, and note it for `LARP_NOTE_BUFFERS`.

## File by file
- **`host.rs` lines 14700-15538**: `WIDE_FROM`, `WIDE_REFRESH`, `Batch` and `Gathered` with their methods, `copy_mapped` and the read/write helpers, `NtWriteVirtualMemory` import, `on_wine`, `write_mapped`, `for_pieces`, flight-logging and card-wait helpers, and `impl Host { read_back_buffer, upload_buffer }`. No tests in this range.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `WIDE_FROM` | `host.rs:14712` | Threshold for parallel refreshes (4) |
| `Batch`, `Gathered` | `host.rs:14730`, `host.rs:14745` | Gathered refreshes per copy |
| `Batch::flush`, `flush_one` | `host.rs:14885`, `host.rs:14817` | Run refreshes |
| `copy_mapped` | `host.rs:14972` | Crash-proof game memory copy |
| `read_sparse`, `read_pieces`, `read_to` | `host.rs:15046`, `host.rs:15101`, `host.rs:15280` | Fallbacks and fast paths |
| `write_mapped` | `host.rs:15341` | Shader results into game memory |
| `on_wine` | `host.rs:15326` | Wine detection |
| `wait_card` | `host.rs:15223` | Wait for a fence event |
| `say_flights` | `host.rs:15139` | Log flights for crashes/hangs |
| `read_back_buffer`, `upload_buffer` | `host.rs:15408`, `host.rs:15467` | Host buffer creation |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `LARP_CARD_WAIT` | watchdog | `0/off`: plain infinite waits | via `cardwait::mode`, `host.rs:15225` |
| `LARP_ASK_WHY` | off | Diagnostics: record who asked each refresh (`crate::askwhy`) | `host.rs:14753-14758` |
| `WIDE_FROM` | 4 | Copies per flush before going parallel | `host.rs:14712` |
| Piece sizes | 64 KiB / 4 KiB | Fallback granularity | `host.rs:15104-15107`, `host.rs:15378-15380` |

## Log messages
- `title memory copies: a copy spans a guard page, read as zeros (said once per region, the first 64)` (debug, diagnostics).
- `card wait: not ended after 10 s` / `card wait: ended after all` / `unfinished: ...` (warn, diagnostics).
- `<what>: N flights, oldest first (the order they land in): submissions [...]` and per-list pipelines (error at device removal, warn otherwise).
- `host buffers: no read-back buffer` / `host buffers: no upload buffer` (warn): creation failed, usually out of memory.
- Fatal: `host GPU device removed while <what> waited for the card`.

## Performance
- Parallel refreshes use the shadow worker pool; on the 6-core/12-thread 5600G that can take several cores during submission preparation, competing with the game's own threads. Still a big win over serial (45-50 ms a frame).
- Every copy goes through either an in-place fast path or a kernel call; kernel calls cost microseconds each and there are thousands per frame.
- `write_mapped` avoids `WriteProcessMemory`'s page query, which had been the dominant copy-back cost.

## Risks, bugs and oddities
- Zero-filling unreadable source pages (`read_sparse`, `read_pieces`) hides errors: if the game unmapped memory the GPU will read, the GPU sees zeros rather than a crash. That is deliberate (it matches what the console would read for unmapped tiled memory) but can cause visual glitches. Low.
- `write_mapped` failure only reports a "race" counter; the game then reads old data. Low-medium.
- The AVX2/exception-handler copy (`copy_known`) depends on correct exception handling elsewhere **(unsure; in crate::safecopy)**.

## How it could be improved
1. **[low-end] [stutter]** Cap the number of worker threads used for wide refreshes on 6-core CPUs (e.g. 3) so the game's own render threads are not starved during submission preparation; measure with the "refreshes spread over threads" line. Impact medium, effort small.
2. **[low-end]** Merge adjacent refreshes of different copies that map the same game pages into one kernel read. Impact low-medium, effort medium.
3. **[stability]** Log (rate-limited) when `write_mapped` cannot write a range, with the address, since that is wrong data reaching the game. Impact low, effort small.

## Related
- [[larp-gpu - host (HostList recording methods)]]
- [[larp-gpu - host (presenting, frame meter and hitches)]]
- [[larp-gpu - shadow]], [[larp-gpu - safecopy]], [[larp-gpu - watch]]
