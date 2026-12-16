---
crate: larp-gpu
files:
  - crates/larp-gpu/src/fillclose.rs (375 lines)
  - crates/larp-gpu/src/vmcalls.rs (460 lines)
  - crates/larp-gpu/src/writers.rs (469 lines)
  - crates/larp-gpu/src/made.rs (64 lines)
lines: 1368
tags: [audit, audit/larp-gpu, topic/diagnostics, topic/descriptor-tables, topic/memory-mapping, topic/allocations]
aliases: [fillclose, fills at close, table constant views, transient pool, execute-read, vmcalls, memory-map calls, VirtualQuery, GetWriteWatch, VirtualProtect, XMemMapPhysicalPages, wineserver lock, writers, LARP_WRITERS, guard faults, who writes GPU memory, root view binders, made, host objects made a frame, allocations per frame, kernel allocations]
---
# Fills at list close, memory-map call counters, writer tracing and "host objects made"

**In one paragraph:** Four smaller files about cost. `fillclose.rs` is a **real optimisation**: some descriptor-table constant data is copied from game memory into a list's scratch memory when the list is *closed* (on the recording thread, spread across the game's render workers or VODKA's translators) instead of when it is *submitted* (on the single submitting thread), which shortens the frame's critical path. `vmcalls.rs` counts and times VODKA's calls into Windows virtual-memory functions per submission phase (diagnostics builds); under Wine each such call can wait a millisecond on a global lock. `writers.rs` (diagnostics) records which game code writes GPU memory VODKA tracks, and who binds root views, by call stack, to find engine functions worth hooking. `made.rs` counts D3D12 objects created per frame by source line (every build), because on Windows each committed buffer, heap, allocator or list is a kernel allocation that causes paging work on the GPU.

## At a glance
| | |
|---|---|
| Job | Move table fills off the submitting thread; diagnostics counters for memory-map calls, writers and object creation |
| Runs on | `fillclose`: whatever thread closes a list (game render worker or `larp-list-N`). Others: any thread, counters only |
| Hot path? | `fillclose` yes (per list close). `vmcalls::timed` wraps every memory-map call but is a plain call without diagnostics. `writers` only with diagnostics / `LARP_WRITERS=1`. `made::at` per object created (a mutex + HashMap update) |
| Depends on | `crate::regions`, `crate::safecopy`, `crate::host::copy_mapped`, `crate::watch`, `crate::titleviews`, `crate::bufobj`, `crate::wcheap`, `crate::heaps`, `crate::residency` |
| Used by | `crate::host::HostList` (close, submission steps), `crate::draw` (`table_constants`), `crate::watch` (guard faults), `crate::list` (root view binds), the per-frame report |

## How it works

### 1. Fills at close (`fillclose.rs`)
A descriptor table's constant view reads bytes from the list's scratch memory that must be filled from game memory (`draw.rs` `table_constants`). Normally the fill is a "step" done at submission on the submitting thread. `AtClose::hold` keeps a fill for the list's close instead **only** if it comes from `StepFrom::FillTable` and its source is in the transient pool, the one reservation marked GPU execute-read, which the GPU never writes (`crates/larp-gpu/src/fillclose.rs:124-142`; rationale `:1-16`). `run(closed)` performs the held fills: in normal builds through `copy_fills`, which merges consecutive fills whose sources touch or overlap into one readability check (`crate::regions::in_committed_heap` or a mapped-view read guard) and copies directly, falling back to `host::copy_mapped` per fill (`crates/larp-gpu/src/fillclose.rs:52-109`, `:147-198`). In diagnostics builds every fill keeps a copy of its bytes and `check()` at submission compares them with the source then, warning if they differ (which would mean the premise is wrong) (`crates/larp-gpu/src/fillclose.rs:203-235`). A list submitted without a close does its held fills at submission (`closed` false). `reuse` keeps buffers across resets.

### 2. Memory-map call counters (`vmcalls.rs`)
`timed(f, kind)` wraps calls such as `GetWriteWatch`, `VirtualProtect`, `VirtualQuery`, `ReadProcessMemory`, `NtWriteVirtualMemory` and the runtime's map/unmap/split (`Vm`, `crates/larp-gpu/src/vmcalls.rs:18-49`). Without diagnostics it is just the call (`crates/larp-gpu/src/vmcalls.rs:215-219`). With diagnostics it counts calls and microseconds per submission phase (`Phase`: begin, one write-watch asking, refreshes, snapshots, card sends, card wait, copy back, heap pass, relay wait/land, and sub-phases) and calls over 1 ms (`crates/larp-gpu/src/vmcalls.rs:67-124`, `:193-214`). `enter`/`set` switch the submitting thread's phase with wall time (`crates/larp-gpu/src/vmcalls.rs:297-344`). It also counts runtime remaps, scattered mappings, placeholder splits, mapping changes by caller of `XMemMapPhysicalPages`, and guard aliases released (`crates/larp-gpu/src/vmcalls.rs:233-295`). The header explains why: under Wine every such call takes the process's one memory-map lock, which the game's streaming remaps hold (2,400 changes a frame while the world streams), so a submission's cost is the number of calls rather than bytes (`crates/larp-gpu/src/vmcalls.rs:5-14`). `report` logs one line per phase and summary lines (`crates/larp-gpu/src/vmcalls.rs:347-460`).

### 3. Writers (`writers.rs`, diagnostics)
- `fault(context, at)`: on a guard fault (first write to a protected block), unwinds 6 frames of the game's stack with `RtlVirtualUnwind` and records, per chain and reservation, the count, address range, what the byte was in (open write lock, final range, ours, outside, untracked), whether the 64 KiB block is shared with other creations, and the buffer object state (`crates/larp-gpu/src/writers.rs:126-193`).
- `observing()` (`LARP_WRITERS=1`) also makes write-watched memory read-only after each refresh just to catch its writers, and records a stack (`RtlCaptureStackBackTrace`, 16 frames) at **every root view bind** (`crates/larp-gpu/src/writers.rs:111-121`, `:233-266`). The comment warns this makes frame times meaningless.
- `report` logs the top 25 chains plus any new ones, a grouping by kind of creation, root view binders, and binders without an engine size (`crates/larp-gpu/src/writers.rs:292-469`).

### 4. Host objects made (`made.rs`, every build)
`made::at(what, bytes)` is called (with `#[track_caller]`) wherever VODKA creates a host object; `log(frames)` prints a per-frame line of the 16 busiest creation sites with average size, plus heap placement counts (`crate::heaps::counts`) and residency paging counts (`crate::residency::async_counts`) (`crates/larp-gpu/src/made.rs:23-64`). The header cites kernel traces: 230 allocations a second and 580 paging operations, with NVIDIA's driver making every queue wait on one fence eight times a frame (`crates/larp-gpu/src/made.rs:4-13`). This is the motivation for the host-list pool in [[larp-gpu - list (command lists and their methods)]].

## File by file
- **`crates/larp-gpu/src/fillclose.rs`** (375 lines): `AtClose` (hold, run, check, reuse), `copy_fills` batching, `readable`, diagnostics counters and line. Tests: batched copies equal per-fill copies even after a partial read or refused span; empty and overflowing sources never enter a batch (`crates/larp-gpu/src/fillclose.rs:283-375`).
- **`crates/larp-gpu/src/vmcalls.rs`** (460 lines): `Vm`, `Phase`, `timed`, `spared`, remap/mapping counters, `enter`/`set`, `report`. No tests.
- **`crates/larp-gpu/src/writers.rs`** (469 lines): fault and bind chains, `title_chain`, `module_of`, `report`. No tests.
- **`crates/larp-gpu/src/made.rs`** (64 lines): object creation counter and its log line. No tests.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `AtClose::hold`, `run`, `check` | `crates/larp-gpu/src/fillclose.rs:127`, `:147`, `:204` | Fills at close |
| `copy_fills` | `crates/larp-gpu/src/fillclose.rs:57` | Merged readability check + copies |
| `vmcalls::timed`, `enter`, `set`, `report` | `crates/larp-gpu/src/vmcalls.rs:194`, `:318`, `:332`, `:348` | Memory-map call counters |
| `writers::fault`, `view`, `observing`, `title_chain`, `report` | `crates/larp-gpu/src/writers.rs:128`, `:233`, `:118`, `:250`, `:294` | Writer tracing |
| `made::at`, `made::log` | `crates/larp-gpu/src/made.rs:26`, `:35` | Objects made per frame |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `LARP_WRITERS` | off | `1`: name writers of write-watched memory and root view binders (diagnostics builds; distorts timing) | `crates/larp-gpu/src/writers.rs:120` |
| `BLOCK` | 64 KiB | Observation block size | `crates/larp-gpu/src/writers.rs:78` |
| `DEPTH` | 6 frames | Frames kept per chain | `crates/larp-gpu/src/writers.rs:42` |
| `CALLERS` | 4 | `XMemMapPhysicalPages` callers counted apart | `crates/larp-gpu/src/vmcalls.rs:260` |
| (none for fillclose and made) | | | |

## Log messages
- `host objects made a frame: N (X MB) at K places: <kind> at <file:line> <per frame> (<KiB> each), ...; buffers placed in heaps of ours since the start: ...; textures made resident by the paging queue: ...` (debug, every build). **Search this to see if VODKA is creating GPU objects every frame**, a stutter source on Windows.
- Diagnostics builds: `fills of table constant views per frame: ...`, `fills of table constant views: one filled at its list's close differs from its source at submission: ...` (warn, first 16), `memory-map calls per frame, <phase>: ...`, `views mapped or unmapped by the runtime per frame: ...`, `the runtime's mappings per frame: ...`, `placeholder splits per frame: ...`, `changes of title memory's mapping per frame, from ...`, `guards given up because the runtime remapped title memory ...`, `writers: N guard faults in K chains ...`, `writer Nx in ...`, `writers by what they wrote: ...`, `written in ...`, `root view binders: ...`, `binder Nx ...`, `sizeless binder Nx ...`.

## Performance
- `fillclose` moves CPU copying from the single submitting thread to many recording threads: good on a 6-core CPU because the submitting thread is often the frame's critical path; total work is unchanged.
- `made::at` takes a global mutex and updates a HashMap per object created. Cheap if objects are pooled, as intended.
- `vmcalls`/`writers` cost nothing in normal builds except the `timed` closure call.

## Risks, bugs and oddities
1. **The fill-at-close premise** (game writes transient-pool data before closing the list) is only verified in diagnostics builds (`crates/larp-gpu/src/fillclose.rs:12-16`, `:203-235`). If a game update breaks it, release builds would show stale constants (flickering or wrong materials). Confidence: low risk today, medium impact.
2. `copy_fills` is compiled only without diagnostics or in tests (`crates/larp-gpu/src/fillclose.rs:56`), so diagnostics builds take a different copy path than release builds: a bug in batching would not reproduce in diagnostics builds. Confidence: high (by construction). **[maintainability]**
3. `made::log` is a debug-level line "in every build"; whether it appears depends on the log level. Low.

## How it could be improved
1. **Promote the `host objects made a frame` figure to the info-level frame line** with a warning when it exceeds a threshold (for example 20 a frame), so users can report creation-churn stutter. **[stutter] [maintainability]** Impact low to medium, effort small.
2. **Extend fills at close to other sources proven immutable** (other execute-read or read-only regions), using the diagnostics `check` to validate first. **[low-end] [stutter]** Impact low to medium, effort medium.
3. **Add a cheap release-build sampling check** (for example 1 in 1,000 fills compared at submission) for the fill-at-close premise. **[stability]** Impact low, effort small.

## Related
- [[larp-gpu - list (command lists and their methods)]]
- [[larp-gpu - list thin (deferred list translators)]]
- [[larp-gpu - host (submission, flights and the relay)]]
- [[larp-gpu - draw (draw calls, indirect and fixed-function state)]]
