---
crate: larp-gpu
files:
  - crates/larp-gpu/src/safecopy.rs (568 lines)
lines: 568
tags: [audit, audit/larp-gpu, topic/memory, topic/copies, topic/cpu]
aliases: [read in place, safe copy, ReadProcessMemory fallback, rep movsb, AVX2 copy, vectored exception handler, VEH, copy_known, safecopy::read, NOT_IN_PLACE, copy and fill steps, through the kernel]
---
# Fast, fault-safe reads of game memory

**In one paragraph:** The GPU layer constantly copies the game's memory into GPU buffers. Game memory can disappear under it (the runtime remaps pages, streamed texture mips go away), and a normal copy of a missing page would crash. The safe way is to ask Windows to copy (`ReadProcessMemory` on our own process), which fails instead of crashing, but that is a system call per range: one run did 19,592 a frame costing 75.9 ms (`safecopy.rs:8-10`). This file copies **directly** with a tiny assembly routine where the layer already knows the pages are readable, and installs a crash catcher (a vectored exception handler) that turns a fault inside that routine into a "failed" return, after which the caller falls back to the kernel.

## At a glance
| | |
|---|---|
| Job | Copy title memory to our buffers with one `rep movs`/AVX2 loop when safe; catch faults in that loop |
| Runs on | Any thread that refreshes copies, fills, uploads (recording, submission, shadow workers) |
| Hot path? | Yes, every title-memory read goes through `host::read_into`/`copy_mapped` → `safecopy::read` (`host.rs:15285`) or `copy_known` |
| Depends on | [[larp-gpu - regions (title reservations and GPU-owned memory)]] (`in_committed_heap`), [[larp-gpu - watch]] (`title_memory_reading_now`, `read_only_why`), [[larp-gpu - titleviews]] (`shown`), [[larp-gpu - vmcalls]] (timing) |
| Used by | [[larp-gpu - host (submission and presents)]] (`host.rs:15285-15293`), [[larp-gpu - draw]] (rectangle expansion, `draw.rs:10668`), [[larp-gpu - heapfeed]], [[larp-gpu - fillclose]], [[larp-gpu - rt]], [[larp-gpu - bvh]] |

## How it works
1. **The routines** (x86_64 assembly, `safecopy.rs:43-145`): `larp_read_in_place` (`rep movsq` then `rep movsb`) and `larp_read_in_place_avx2` (128 bytes per loop with four 32-byte loads/stores, then 32-byte steps, then `rep movsq/movsb`). Labels mark the instructions that touch memory and a fault return.
2. `read_in_place` picks AVX2 for copies of 64 bytes or more when the CPU has AVX2 (cached detection, `safecopy.rs:164-181`). The Ryzen 5 5600G has AVX2.
3. **The fault catcher** (`install`, `safecopy.rs:184-221`): `AddVectoredExceptionHandler(1, ...)` (first in line). On an access violation or in-page error whose instruction pointer is inside either routine's copy range, it moves the thread to the fault return (returns 1). Anything else passes through. Installed once (`Once`).
4. `read(src, dst, len)` (`safecopy.rs:428-485`), the general path:
   - Range wholly in a heap the game committed at reservation (write-combined or coherent) → copy in place, nothing else asked (`safecopy.rs:435-445`).
   - Else take the "runtime is not remapping this" guard (`watch::title_memory_reading_now`); if it is remapping now → return false (kernel reads it) (`safecopy.rs:448-452`).
   - If the runtime's views show the whole range → in place (`titleviews::shown`). Else ask the guards (`watch::read_only_why`): only 0 (read-only by our hand) or 4 (committed view memory open for writing) qualify (`safecopy.rs:455-468`).
   - Copy; if it faulted, report false so the caller uses the kernel.
5. `copy_known(src, dst, len)` (`safecopy.rs:389-402`): no checks at all, for sources the caller knows (the fed heap) or where failure is an acceptable answer (a streamed piece's system copy read by the rectangle expansion at submission).
6. Counters: `NOT_IN_PLACE` (every build, `safecopy.rs:228-235`) counts kernel reads by reason; diagnostics count copy/fill steps by producer and how their first read went (`how`, `Step`, `count_step`, `steps_line`, `safecopy.rs:239-377`).

## File by file
**`crates/larp-gpu/src/safecopy.rs`** (568 lines): design comment, assembly, fault handler, counters and step tracking, `copy_known`, `read`, and tests: unaligned sources/tails do not overwrite neighbours (`safecopy.rs:493-503`); a mapped view read respects remapping and retirement (`safecopy.rs:507-531`); a fault (null source) returns failure and the next copy works, both scalar and AVX2 (`safecopy.rs:535-545`); diagnostics record only a step's first read per thread (`safecopy.rs:549-567`).

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `larp_read_in_place(_avx2)` | `safecopy.rs:43-145` | The copy routines |
| `install` | `safecopy.rs:184` | Vectored exception handler |
| `read` | `safecopy.rs:428` | Checked in-place read |
| `copy_known` | `safecopy.rs:389` | Unchecked in-place read with fault backstop |
| `NOT_IN_PLACE` / `not_in_place` | `safecopy.rs:228` / `232` | Kernel-read counters |
| `step` / `step_read` / `steps_line` | `safecopy.rs:303` / `311` / `341` | Diagnostics step accounting |

## Settings and environment variables
None. AVX2 threshold 64 bytes (`safecopy.rs:176`).

## Log messages
Diagnostics only: `copy and fill steps per frame, <producer>: N steps, X MB; in place by the runtime's views ..., by the guards' rule ..., in a heap committed at its reservation ...; on the card ...; through the kernel ...` (`safecopy.rs:360-375`). A high "through the kernel" number means expensive system calls.

## Performance
- In-place copies run at memory speed; each kernel fallback is a system call (and under Wine also a global memory-map lock) (`safecopy.rs:4-10`).
- The handler is first in the chain for the whole process; it costs a few comparisons per exception, and exceptions are rare.
- On the owner's 6-core CPU, keeping reads in place directly reduces the CPU time of copy phases.

## Risks, bugs and oddities
1. **Global VEH that is never removed** (low). Any access violation in the process first goes through it; it only acts inside its own instruction ranges, so it is safe.
2. **Partial destination on fault** (documented): part of `dst` may be written (`safecopy.rs:150-151`, `386-388`).
3. **Assumes the game changes view memory only through the runtime** (`safecopy.rs:424-427`); otherwise the backstop catches the fault and the read goes to the kernel ("the copy faulted").
4. The label `2:` in the AVX2 routine is never jumped to (`safecopy.rs:123`); harmless.

## How it could be improved
1. **Coalesce adjacent kernel fallbacks** into one `ReadProcessMemory` call per contiguous span (in the callers). **[stutter]** Impact: medium when the step line shows many kernel reads. Effort: small-medium.
2. **Recognise more always-committed memory** (for example pager arena pages the allocator knows are committed and not being decommitted) so they skip the guards. **[low-end]** Impact: low-medium. Effort: medium.
3. **Put the "through the kernel per frame" count in the F9 panel**. **[maintainability]** Impact: low. Effort: small.

## Related
- [[larp-gpu - host (submission and presents)]]
- [[larp-gpu - watch]]
- [[larp-gpu - titleviews]]
- [[larp-gpu - regions (title reservations and GPU-owned memory)]]
- [[larp-gpu - pager (streamed memory allocator)]]
