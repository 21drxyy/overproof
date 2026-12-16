---
crate: larp-gpu
files:
  - crates/larp-gpu/src/allocators.rs (434 lines)
lines: 434
tags: [audit, audit/larp-gpu, topic/frame-submission, topic/command-lists]
aliases: [command allocators, ID3D12CommandAllocator, allocator pool, lease, allocator reset, LARP_ALLOCATOR_RESETS, Wine allocator retirement, command list recording memory]
---
# Command allocators (allocators)

**In one paragraph:** In D3D12 every command list records into a **command allocator**, a chunk of memory that grows with what is recorded and can only be reset when the GPU has finished every list recorded from it. This module shares allocators between the lists a thread records one after another during a frame: each thread takes allocators for the frame, every list opened on one holds a **lease** until its GPU work has landed, and when the frame moves on and all leases are back the allocator is reset and put in a free pool. On Wine (Linux), allocators are released after 600 resets to give back command buffers the driver keeps; on Windows they are kept forever.

## At a glance
| | |
|---|---|
| Job | Hand out and recycle command allocators safely |
| Runs on | Every thread that opens a host command list (per list), the thread landing flights (lease drop) |
| Hot path? | Yes, every list open; cost is a thread-local lookup, an atomic swap and a small mutex |
| Depends on | `crate::host` (device, `fail`, `on_wine`), `crate::queue::presented` (frame number), `crate::made` |
| Used by | `crate::host` list recording (`open`, `create`, `closed_list`, `Lease::closed`, `skipped`, `log`) |

## How it works
1. `open(kind, list)` / `create(kind, device)` (`allocators.rs:357`, `:365`) call `open_with` (`allocators.rs:278`): the thread-local `TAKEN` list for the current frame (`crate::queue::presented`) is cleared when the frame changes (`Taken::let_go`, `allocators.rs:251`). A free allocator of the thread's is claimed if no list is recording on it (`claim`, `allocators.rs:314`: atomic `recording` flag, lease count +1); otherwise one is taken from the global `FREE` pool or created (`take`, `allocators.rs:329`).
2. The returned `Lease` (`allocators.rs:89`) is held by the list. `Lease::closed` (`allocators.rs:97`) frees the allocator for another list on the same thread once recording ends. Dropping the lease (`allocators.rs:104-116`) after the GPU finished decrements the count; if zero and no thread holds it, `free` (`allocators.rs:177`) resets it and pushes it to `FREE`.
3. **Retirement** (`retires`, `allocators.rs:159`): with a limit from `LARP_ALLOCATOR_RESETS` (default 600 on Wine, 0 = never on Windows, `retirement_limit`, `allocators.rs:128`), an allocator past its reset count is dropped instead, **at most one per frame** (`claim_retirement`, `allocators.rs:152`) so the release is no hitch.
4. A thread that is exiting gets a one-off allocator not tied to a frame (`allocators.rs:301-306`).
5. `log(frames)` (`allocators.rs:412`) prints per-frame counts.

## File by file
- **`allocators.rs`** (434 lines): `Pooled`, `State`, `Lease`, `FREE`, retirement policy, `Taken` per-thread set, `open_with`, `claim`, `take`, `open`, `create`, `closed_list`, counters, `skipped`, `sent_untouched` (diagnostics), `log`. Tests (lines 207-246): retirement defaults (Wine 600, Windows 0, overrides), one retirement per frame even with late callers, draining keeps vector capacity.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `Lease` | `allocators.rs:89` | A list's hold on its allocator |
| `open_with` / `claim` / `take` | `allocators.rs:278`, `:314`, `:329` | Getting an allocator |
| `free` / `retires` | `allocators.rs:177`, `:159` | Reset and keep, or release |
| `Taken::let_go` | `allocators.rs:251` | Frame change on a thread |
| `log` | `allocators.rs:412` | Per-frame line |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `LARP_ALLOCATOR_RESETS` | 0 on Windows (never), 600 on Wine | Release an allocator after this many resets; 0 disables | `allocators.rs:133-146` |
| `RETIRE_AFTER_WINE` | 600 | About 15 s at 40 fps | `allocators.rs:126` |

## Log messages
- "command allocators: each is released after N resets, one a frame at most, ... (LARP_ALLOCATOR_RESETS; 0 keeps them for good)" (info, only when non-zero).
- "command allocators a frame: X recorded into, Y lists opened on them (Z an allocator), W reset; N alive, F of them reset and free, R released for their age since the start; host lists not sent as they held nothing ..." (debug).
- Failure: "a command allocator did not reset (...)" through `crate::host::fail` (fatal path).

## Performance
- Allocators are never freed on Windows, so their memory (system and driver) stays at its peak. Their size is driver-managed and small next to VRAM pools **(unsure of exact size on NVIDIA)**.
- Reset happens on whichever thread drops the last lease (often the flight-landing thread): `ID3D12CommandAllocator::Reset` is cheap on Windows drivers.

## Risks, bugs and oddities
1. Retirement disabled on Windows by default (`allocators.rs:128-130`): if NVIDIA's driver grows allocators the same way vkd3d does, memory is never returned. Low.
2. A `Reset` failure is treated as fatal (`allocators.rs:187-189`). Correct per D3D12; low.

## How it could be improved
1. **Measure allocator memory on NVIDIA** with `LARP_ALLOCATOR_RESETS=600` vs 0 over a long drive; if it helps, enable a large limit on Windows too. **[low-end]** Impact low, effort small.
2. **Per-kind free pools without the global mutex** (lock-free stack) if profiling shows contention. **[stutter]** Impact low, effort small.

## Related
- [[larp-gpu - host (submission and presents)]]
- [[larp-gpu - cardzones (GPU time zones, LARP_CARD_TIMES)]]
- [[00 Start here]]
