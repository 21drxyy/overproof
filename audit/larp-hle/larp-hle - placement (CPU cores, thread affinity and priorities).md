---
crate: larp-hle
files:
  - crates/larp-hle/src/modules/placement.rs (1420 lines)
lines: 1420
tags: [audit, audit/larp-hle, topic/threads, topic/cpu, topic/stutter, topic/audio]
aliases: [thread placement, CPU affinity, core binding, P-cores, E-cores, SMT, hyperthreading, thread priority cap, denormals, FTZ DAZ, MMCSS, Pro Audio, LARP_CORES, LARP_AUDIO_CORES, LARP_AUDIO_MMCSS, LARP_BG_ECORES, LARP_TITLE_PRIORITY_MAX, LARP_RECORD_PRIORITY, LARP_DENORMALS, LARP_PRIORITY_BOOST, SetThreadAffinityMask, SetThreadGroupAffinity, SetThreadPriority, CreateThread]
---
# Thread placement: which CPU cores threads run on, and at what priority

**In one paragraph:** The Xbox has 8 identical cores, and the game pins its threads to specific console core numbers. A PC is different: it may have fast and slow cores (Intel P-cores and E-cores), or several cache groups (AMD multi-chiplet CPUs). This module decides how game threads and Overproof's own threads are placed on the host's cores (`LARP_CORES`), translates or ignores the game's pinning calls, caps how high the game may raise thread priorities on small CPUs, turns on the console's "flush tiny floats to zero" CPU mode, and optionally gives audio threads real-time scheduling. **On the owner's Ryzen 5 5600G (6 identical cores, 12 threads, one shared L3 cache) the default `fast` mode binds nothing**, ignores the game's pinning, and caps game thread priority at "above normal".

## At a glance
| | |
|---|---|
| Job | Thread affinity policy, game affinity calls, priority caps, float mode, audio scheduling, background E-core offload |
| Runs on | `start()` once before the game runs (`apps/larp/src/run.rs:261`); hooks run on every game `CreateThread`, `SetThreadAffinityMask`, `SetThreadGroupAffinity`, `SetThreadPriority`, `SetProcessPriorityBoost`; frame threads call back when they start |
| Hot path? | No (thread creation and priority calls only), but it shapes every thread's CPU time |
| Depends on | Windows `GetLogicalProcessorInformationEx`, `GetProcessAffinityMask`; `larp_gpu` (frame-thread and background-thread hooks, stream topology) |
| Used by | [[larp-hle - dstorage (DirectStorage scheduler and workers)]] (`background_ecores_count`, `bind_background_ecores`, `effective_frame_threads`), audio modules (`audio_thread`, `console_float_mode`), `lifecycle` (`title_thread`), `larp_gpu` frame and pipeline threads |

## How it works

### Step 1: describe the CPU
- `classed_cores` (`placement.rs:167`) asks Windows for every physical core: its **efficiency class** (higher = faster kind, used on hybrid Intel CPUs) and the mask of its logical processors. More than one processor group (over 64 logical CPUs) gives up (`NoCores::Groups`).
- `fastest_mask` (`placement.rs:218`): all logical processors of the highest class.
- `better` (`placement.rs:228`): of those, the ones under the **largest L3 cache** (`largest_cache_mask`, `placement.rs:190`). If several equal L3 caches exist (AMD with two CCDs), it picks the lowest-numbered one only if it alone has at least 14 logical processors; otherwise it keeps them all.
- Owner's 5600G: one class, one 16 MB L3 over all 12 logical processors, so "better" = "fast" = all 12.

### Step 2: choose (`chosen`, `placement.rs:403`; `select_cores`, `placement.rs:377`)
- `allowed` = the process's own affinity mask (normally all processors).
- `frame` = better cores inside `allowed` (fallbacks: fast cores, then everything).
- `primary` = the first logical processor of each core inside `frame` (one per physical core, no SMT siblings).
- `bound` depends on `LARP_CORES` (`mode`, `placement.rs:257`):
  - `fast` (default): `frame`, **but only if it is smaller than `allowed`**.
  - `primary`: `primary` (one thread per core), or `frame`.
  - `title`, `free`: nothing.
- If `bound` is nothing in fast/primary mode, the log says `thread placement: the host's cores are all alike to the process; nothing is bound` (`placement.rs:426-430`). **This is the owner's case** in `fast` mode.
- `BACKGROUND_MASK` (`spare_cores`, `placement.rs:293`) = slower cores, only when there are at least 4 slow and 4 fast processors (hybrid Intel). Zero on the owner's PC.
- `larp_gpu::list::set_stream_topology(physical cores, background E-cores)` tells the GPU side the core count (`placement.rs:406, 425, 433`). Owner: 6 cores, 0 E-cores.

### Step 3: what is applied (`start`, `placement.rs:280`)
Only when something is bound:
- `larp_gpu::set_frame_threads(count)` and `on_frame_thread(frame_thread)`: the GPU side's frame threads bind themselves as they start.
- With a background mask, `on_background_thread(bind_background_ecores)`: pipeline compile workers and decompression go to E-cores.
- Diagnostics builds report how many threads were bound.
On the owner's PC in `fast` mode none of this happens.

### Game thread hooks
- **`CreateThread`** (`placement.rs:716`): wraps the game's start routine in `title_start` (`placement.rs:666`), which sets the console float mode first. If something is bound, the thread is created suspended, bound, then resumed (so it never runs a single instruction on the wrong core).
- **`SetThreadAffinityMask`** (`placement.rs:753`): when bound, the game's (or video library's) mask is ignored and the bound mask is reported back; otherwise passed to Windows. **Owner: passed through as is.**
- **`SetThreadGroupAffinity`** (`placement.rs:848`), the game's main pinning call:
  - in `title` mode, each of the 14 console processors becomes one whole host core (`placed`, `placement.rs:814`; `host_cores`, `placement.rs:769`), which needs at least 14 cores of the fastest kind; otherwise dropped;
  - in every other mode the mask is **dropped** (not passed on), and the call reports the thread's current affinity as if it had succeeded (`placement.rs:870-878`).
  - **Owner (6 cores):** dropped in every mode, so Windows' scheduler places all game threads freely over all 12 processors.
- `title_thread` (`placement.rs:617`): layer threads that run game code (task queue workers, suspend routines) call it first: float mode, then bind.

### Priority policy
- **Title priority cap** (`title_priority_max`, `placement.rs:894`): on 12 or fewer logical processors in the frame pool (owner: 12), any game `SetThreadPriority` above `ABOVE_NORMAL` (+1) is lowered to +1 (`set_thread_priority`, `placement.rs:989`), so busy console worker threads cannot starve Overproof's D3D12 submit threads. `TIME_CRITICAL` (15, the audio mixer) is always kept. `LARP_TITLE_PRIORITY_MAX=off` or `none` removes the cap; a number sets it (clamped -2 to 15). Log: `title thread priority capped at ABOVE_NORMAL (+1) on <=12T bound/logical pool (MiniXS #501; ...)`.
- **Time-critical threads** also get Windows power throttling (EcoQoS) turned off (`disable_thread_power_throttling`, `placement.rs:517`), and with `LARP_AUDIO_CORES=primary` are moved to one-thread-per-core.
- **Priority boost** (`SetProcessPriorityBoost`, `placement.rs:1040`): if the game tries to disable Windows' wake-up boosts, it is refused (kept enabled), unless `LARP_PRIORITY_BOOST=0` or `allow`.
- **Recording priority** (`with_recording_priority`, `placement.rs:938`): opt-in with `LARP_RECORD_PRIORITY=1`; raises a render-recording phase to `HIGHEST` (or the cap) and restores it after (`record_at_priority`, `placement.rs:953`). Used by `larp_gpu`.
- `effective_frame_threads` (`placement.rs:885`): the bound processor count, or all logical processors (owner: 12). DirectStorage uses `> 16` to allow above-normal reader boosts (false for the owner).
- `physical_fast_cores` (`placement.rs:368`): physical core count (owner: 6), used for sizing audio DSP pools.

### Floating-point mode
`console_float_mode` (`placement.rs:641`) sets MXCSR flush-to-zero and denormals-are-zero, as on the console, so the audio mixer and XMA decoder never hit slow "denormal" float math. On by default; `LARP_DENORMALS=keep` turns it off. Applied to every game thread at start and to audio workers.

### Audio threads
- `audio_thread` (`placement.rs:586`): float mode, affinity per `LARP_AUDIO_CORES` (`fast` = the frame pool, i.e. nothing on the owner's PC; `primary` = one thread per core; `all` = unbound), then priority, EcoQoS off, and optionally MMCSS "Pro Audio" registration (`register_pro_audio`, `placement.rs:548`) when `LARP_AUDIO_MMCSS=1`.
- Game threads that set themselves `TIME_CRITICAL` register for Pro Audio on their own thread when MMCSS is on (`ensure_title_audio`, `placement.rs:604`); lowering the priority later reverts it (`placement.rs:1021-1035`).

### Background E-core offload (hybrid CPUs only)
`bind_background_ecores` (`placement.rs:328`) moves the current thread (a DirectStorage worker calls it at start, `dstorage.rs:780`) onto the slow cores, remembering the old mask. Enabled unless `LARP_BG_ECORES=0/off/false`, but only if `BACKGROUND_MASK` has 4+ processors. No effect on the owner's PC.

## What this means on the owner's PC (Ryzen 5 5600G, defaults)
| Item | Result |
|---|---|
| `LARP_CORES` | `fast`, nothing bound (log: "cores are all alike") |
| Game's `SetThreadGroupAffinity` | Dropped: Windows schedules freely |
| Game's `SetThreadAffinityMask` | Passed to Windows unchanged |
| New game threads | Not suspended or bound; float mode set |
| Title priority cap | +1 (ABOVE_NORMAL); TIME_CRITICAL kept |
| Frame thread count told to GPU side | Not set by this module (nothing bound); `effective_frame_threads` = 12 |
| Stream topology told to GPU side | 6 physical cores, 0 E-cores |
| Background E-cores | None |
| DirectStorage | 2 primary + 2 burst workers; no above-normal boosts |
| Denormals | Flushed |
| Windows priority boost | Kept |

## File by file
- `placement.rs`: CPU topology reading, mode selection, the five hooked Windows functions, priority cap, recording-priority helper, float mode, audio scheduling and MMCSS, E-core offload. Tests (`placement.rs:1072-1420`): audio-core parsing, unknown topology estimates, one-thread-per-core masks for uniform/hybrid CPUs, Pro Audio register/revert rules (some spawn a child test process), recording priority caps and restores, background-core rules, and L3 domain selection on symmetric and asymmetric multi-CCD CPUs.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `CONSOLE_PROCESSORS` | `placement.rs:86` | 14 console processors |
| `cores`, `host_cores` | `placement.rs:104`, `769` | One host core per console processor (title mode) |
| `described`, `classed_cores` | `placement.rs:136-183` | Read Windows topology |
| `largest_cache_mask`, `fastest_mask`, `better` | `placement.rs:190-245` | Pick the better cores |
| `Mode`, `mode` | `placement.rs:249-275` | `LARP_CORES` |
| `start` | `placement.rs:280` | Apply at start-up |
| `spare_cores`, `background_ecores_*`, `bind_background_ecores` | `placement.rs:293-350` | E-core offload |
| `select_cores`, `chosen`, `placement` | `placement.rs:359-441` | Decide the bound mask |
| `bind` | `placement.rs:455` | Set a thread's affinity |
| `AudioCores`, `bind_audio`, `audio_thread`, `audio_mmcss`, `register_pro_audio` | `placement.rs:475-597` | Audio scheduling |
| `title_thread`, `console_float_mode`, `title_start` | `placement.rs:617-684` | Game thread start |
| `CreateThread`, `SetThreadAffinityMask`, `SetThreadGroupAffinity` | `placement.rs:716-880` | Hooks |
| `effective_frame_threads`, `physical_fast_cores` | `placement.rs:885`, `368` | Counts others use |
| `title_priority_max`, `set_thread_priority`, `SetThreadPriority` | `placement.rs:894-1037` | Priority cap |
| `recording_priority_enabled`, `with_recording_priority`, `record_at_priority` | `placement.rs:931-979` | Opt-in recording boost |
| `SetProcessPriorityBoost` | `placement.rs:1040` | Keep wake boosts |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `LARP_CORES` | `fast` | `fast`: bind to better cores if they are a subset; `primary`: one thread per core; `title`: translate console masks to whole host cores (needs 14+ cores); `free`: nothing. Unknown values warn and use `fast` | `placement.rs:260` |
| `LARP_AUDIO_CORES` | `fast` | `primary`: audio on one thread per core; `all`: audio unbound | `placement.rs:492` |
| `LARP_AUDIO_MMCSS` | off | `1`/`on`/`true`: MMCSS Pro Audio for audio and time-critical game threads | `placement.rs:580` |
| `LARP_BG_ECORES` | on | `0`/`off`/`false`: no E-core offload | `placement.rs:302` |
| `LARP_TITLE_PRIORITY_MAX` | `1` on 12 or fewer logical CPUs, none above | Cap on game thread priority; `off`/`none` removes | `placement.rs:897` |
| `LARP_RECORD_PRIORITY` | off | `1`: raise render recording phases to HIGHEST (or the cap) | `placement.rs:933` |
| `LARP_DENORMALS` | flush | `keep`: leave float mode alone | `placement.rs:630` |
| `LARP_PRIORITY_BOOST` | keep | `0`/`allow`: let the game disable wake boosts | `placement.rs:1043` |

## Log messages
- `thread placement: the host's cores are all alike to the process; nothing is bound` (info): the owner's expected line.
- `thread placement: selected title and background processors bound=... free=... background=...` (info): something was bound.
- `thread placement: a console processor is a host core; ...` or `... the host has no core for each of the console's 14 processors (it has 6 cores of its fastest kind) ...` (info, title mode only when asked).
- `thread placement: unknown LARP_CORES=...` (warn).
- `thread placement: LARP_CORES=free; nothing is bound` (info).
- `thread placement: the host refused to bind a thread; ...` (warn, once).
- `thread placement: the title places a thread on console processors; not passed on` (debug, once per mask).
- `thread placement: a title image places a thread with SetThreadAffinityMask; not passed on` (debug, once).
- `thread placement: background decompression & in-world pipeline workers offloaded to E-cores (LARP_BG_ECORES=1)` (info, hybrid only).
- `title thread priority capped at ABOVE_NORMAL (+1) on <=12T ...` (info) and `title thread priority cap set via LARP_TITLE_PRIORITY_MAX` (info).
- `title threads: denormal floats flushed to zero as on the console ...` (info).
- `audio: worker scheduling role=... priority=... raised=... high_qos=... mmcss=...`, `audio: time-critical title thread`, `audio: title Pro Audio registration` (info).
- `priority boost: kept Windows wake boosts enabled` (debug).

## Performance
- On a uniform 6-core CPU, not binding is the right default: Windows spreads threads over all 12 logical CPUs, and the game's console pinning (which assumes 7 dedicated cores) would only hurt.
- The +1 priority cap keeps game worker threads from out-ranking Overproof's GPU submission threads, which matters on 6 cores.
- `primary` mode on the 5600G would restrict game and frame threads to 6 logical CPUs (one per core) while storage, pipeline and driver threads keep all 12. That cuts SMT contention for the game but halves its thread slots. **(unsure: needs testing; probably worse for a game with many workers, possibly better for 1% lows)**
- Costs are trivial: a few system calls per thread creation.

## Risks, bugs and oddities
- **Fast mode silently does nothing on uniform single-L3 CPUs**, while `start()` then never calls `larp_gpu::set_frame_threads` (`placement.rs:281-282`). The GPU side then uses its own default for the frame-thread count. **(unsure what that default is; in `larp-gpu`)** Confidence: high that it is not called.
- `SetThreadGroupAffinity` in non-title modes returns success and reports the thread's *current* affinity in `previous` (`placement.rs:870-878`), not what the game asked for; a game that reads back its own mask would see something different. Confidence: medium that any game cares.
- `classed_cores` reads raw byte offsets of `SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX` (`placement.rs:171-181`, `231-238`); correct for current Windows layouts. Confidence: high.
- `bind_background_ecores(false)` (unbind) uses `OLD` per thread; a thread bound twice keeps its first original mask (`placement.rs:334`), intended. Confidence: high.
- `title_priority_max` reads `effective_frame_threads()`, which calls `placement()` once; ordering is fine because `start()` runs first. Confidence: high.

## How it could be improved
1. **Try `LARP_CORES=primary` on the 5600G** **[stutter] [low-end]**: one test drive each with `fast` and `primary`, comparing 1% lows; with a GPU-limited game, cutting SMT contention for game threads and leaving siblings to storage/compile threads may smooth frame pacing. Impact low-medium, effort small.
2. **Reserve one logical CPU pair for storage on 6-core CPUs** **[pop-in]**: a mode that binds game and frame threads to 10 of 12 processors and DirectStorage workers to the remaining core, so streaming always has a core. Impact medium, effort medium.
3. **Tell the GPU side the frame-thread count even when nothing is bound** **[maintainability]**: call `larp_gpu::set_frame_threads(effective_frame_threads())` in `start()` regardless, so other code does not depend on its own fallback. Impact low, effort small.
4. **Expose the cap and mode in the launcher** **[low-end]**: `LARP_CORES`, `LARP_TITLE_PRIORITY_MAX` are env-only. Impact low, effort small.
5. **Log a one-line summary** **[maintainability]**: mode, bound mask, priority cap, E-cores, frame threads, in one info line. Impact low, effort small.

## Related
- [[larp-hle - dstorage (DirectStorage scheduler and workers)]]
- [[larp-hle - kernel, lifecycle, waits and module list]]
- [[larp-hle - world streaming and pop-in (overview)]]
- [[larp-gpu - list]] (thin translators, stream pressure; other agent)
