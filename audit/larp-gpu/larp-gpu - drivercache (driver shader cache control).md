---
crate: larp-gpu
files:
  - crates/larp-gpu/src/drivercache.rs (1094 lines)
lines: 1094
tags: [audit, audit/larp-gpu, topic/memory, topic/stutter, topic/nvidia]
aliases: [NVIDIA DXCache, DXCache trim, driver shader cache trimmer, larp-driver-cache, larp-cache-probe, LARP_DRIVER_CACHE_TRIM, working set trim, VirtualUnlock, nvph, warm-map, startup warm-map, pressure check]
---
# NVIDIA driver shader cache trimmer (drivercache.rs)

**In one paragraph:** NVIDIA's driver keeps its own on-disk shader cache (`%LOCALAPPDATA%\NVIDIA\DXCache\*.nvph`) and maps those files into the game's memory. For this game the mapped cache can reach many gigabytes, and once read it counts as "in use" physical RAM (working set), which can push free RAM low during the big startup compile and slow everything down. `drivercache.rs` runs a low-priority background thread that finds those mapped views and politely asks Windows to drop their pages from the working set (they stay mapped; Windows reloads them from disk if needed). It also forces the cache to be mapped early, during loading, with a tiny probe compile, so the mapping cost does not land in the middle of gameplay. It is only active on native Windows with an NVIDIA GPU, which **includes the owner's RTX 2070**.

## At a glance
| | |
|---|---|
| Job | Find NVIDIA DXCache file mappings in the process, trim them from the working set, and report mapped size; signal memory pressure to the compile queue |
| Runs on | `larp-driver-cache` thread at IDLE priority; `larp-cache-probe` thread once at startup; callers notify it from pipeline creation and long waits |
| Hot path? | No. Notifications are one atomic swap and an `unpark` |
| Depends on | `crate::host` (device, compile helper), `crate::pipeline` (`recovering_preloads`, `avail_memory_headroom`, `drawn_preload_floor`, `compile_budget`, `resample_drawn_preloads`), Windows memory APIs |
| Used by | [[larp-gpu - pipeline make (compile queue, workers and memory limits)]] (`start`, `adaptive`, `warm_mapped`, `long_wait`, `pressure_check_pending`, `last_mapped_mb`, `warm_at_startup`), [[larp-gpu - pipeline blobs (on-disk PSO cache)]] (`uncached_pipeline_created`) |

## How it works

### 1. Starting (`start`)
`start()` (`crates/larp-gpu/src/drivercache.rs:201`) runs once when pipeline workers start. `LARP_DRIVER_CACHE_TRIM` (`Schedule::parse`, `drivercache.rs:140`):
- unset or `1`: **Automatic**;
- `pressure`: trial mode with 0.5 s samples and an extra early pass under RAM pressure;
- `report`: only report sizes, never trim;
- a number >= 2: scheduled looks every N seconds, not adaptive;
- `0`, `off`, anything else: disabled (no thread).
"Adaptive" (the reactive mode the compile queue relies on) is only on for Automatic/Pressure **on native Windows with an NVIDIA GPU** (`Schedule::adaptive`, `drivercache.rs:156`). It sets `PRESSURE_CHECK`, which makes workers briefly defer drawn preloads under RAM pressure (see make note).

### 2. The worker loop (`run`)
`run` (`drivercache.rs:340`) sets itself to `THREAD_PRIORITY_IDLE` so its address-space walks never preempt game or D3D12 threads on 6-core CPUs (`drivercache.rs:341-349`). It then does 5 scheduled **looks**, 60 s apart by default (`LOOKS = 5`, `interval`, `drivercache.rs:9`, `149`), each calling `inspect`:
1. `find()` (`drivercache.rs:643`) walks the whole process address space. It uses `QueryVirtualMemoryInformation` to jump over whole allocations in one call (falling back to `VirtualQuery` galloping and binary search, `skip_allocation`, `walk_allocation`, `drivercache.rs:562-604`); the comment says this cut a scan from ~80 s to under 50 ms. Mapped data files of at least 4 MiB whose path contains `\nvidia\dxcache\` are the driver cache (`is_driver_cache`, `drivercache.rs:195`). It sleeps 1 ms every 128 regions. Total mapped MB is saved in `LAST_MAPPED_MB`.
2. New views are trimmed with `take_out` (`drivercache.rs:750`): `VirtualUnlock` over 64 MiB pieces with 2 ms pauses, re-checking each piece is still that same file view first (`still_view`, `covers_piece`). `VirtualUnlock` on unlocked memory removes pages from the working set. Trimmed views are remembered in `DONE` so they are not trimmed again unless a "retrim" was requested.
3. In `report` mode only, it measures how much is resident with `QueryWorkingSetEx` (the comment warns this held the working-set lock for 15 to 19 s per look, which is why trim modes skip it, `drivercache.rs:364-377`).
4. Logs "driver shader cache (LARP_DRIVER_CACHE_TRIM), look N of 5: ..." with views, MB mapped, new views, and skipped pieces (must be 0).

Between looks, in adaptive mode, the thread also waits on a **burst timer** (`BurstTimer`, `drivercache.rs:80-127`): every PSO compiled without a blob (`uncached_pipeline_created`, `drivercache.rs:68`) or a draw waiting over 1 s (`long_wait`, `drivercache.rs:43`) requests a check; checks are debounced 150 ms and spaced at least 5 s apart. During startup preloading no checks are requested. After the 5 looks the thread keeps serving these requests forever.

Under sustained RAM pressure during startup (two low samples in a row), a look is pulled forward (`wait_for_pressure`, `drivercache.rs:173`; "driver shader cache: advancing check under sustained startup RAM pressure"). In `pressure` trial mode it may re-trim old views while physical RAM is below the drawn-preload floor and then asks make to resample preload admission.

### 3. Startup warm-map (`warm_at_startup`)
Called once by `make::with_render_phase_preloads` after the title builds its render phases (`drivercache.rs:316`). If no mapped view of at least 1 GiB exists (`needs_probe`, `drivercache.rs:237`), it compiles a tiny throwaway compute PSO whose constant changes every launch (`compile_probe`, `drivercache.rs:266`) on a separate thread with a 15 s timeout (`probe`, `drivercache.rs:297`). That forces the driver to open and map its cache **now**, during loading, instead of on the first uncached compile in the world. It then trims the new views and sets `WARM_MAPPED` (logs "driver shader cache: startup warm-map" with status compiled / already mapped / timed out).

`warm_mapped()` matters: `make::wait_for` lets a game thread compile a missing PSO itself only when the trimmer is not adaptive **or** the cache is warm-mapped (`make.rs:1170`), because a driver call on a game thread cannot be interrupted if the cache must first be mapped.

## File by file
**`crates/larp-gpu/src/drivercache.rs`**: everything above. Tests (`drivercache.rs:775-1094`): `needs_probe` thresholds; burst timer retrim on long waits and cooldown; one wake per gameplay burst; fixed debounce deadline and trailing check; schedule parsing (`report`, numbers, invalid values off) and adaptive only on native NVIDIA; pressure trial accelerates a look once; early check needs consecutive RAM (not commit) pressure; skipping a partly committed reservation without crossing its end (real `VirtualAlloc`); recognizing a real read-only file view of the test binary; endpoint and identity checks for synthetic 16 GB views; overflow-safe `take_out`; driver cache path recognition.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `start` / `run` | `drivercache.rs:201`, `340` | Start and loop of the trimmer thread |
| `Schedule` | `drivercache.rs:130` | `LARP_DRIVER_CACHE_TRIM` modes |
| `BurstTimer` | `drivercache.rs:80` | Debounce and cooldown of reactive checks |
| `uncached_pipeline_created` / `long_wait` | `drivercache.rs:68`, `43` | Notifications from compile code |
| `find` / `scan_region` / `skip_allocation` | `drivercache.rs:643`, `623`, `562` | Fast address-space walk |
| `take_out` / `still_view` / `covers_piece` | `drivercache.rs:750`, `702`, `683` | Safe working-set trim |
| `resident` | `drivercache.rs:719` | Working-set measurement (report mode) |
| `warm_at_startup` / `probe` / `compile_probe` | `drivercache.rs:316`, `297`, `266` | Force the cache to map during loading |
| `adaptive` / `warm_mapped` / `pressure_check_pending` / `last_mapped_mb` | `drivercache.rs:29-39`, `17` | State read by make |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `LARP_DRIVER_CACHE_TRIM` | `1` (automatic) | `pressure`, `report`, seconds (>= 2), or `0`/`off` to disable | `drivercache.rs:204` |
| `LOOKS` | 5 | Scheduled looks | `drivercache.rs:9` |
| Interval | 60 s | Between looks (or N seconds) | `drivercache.rs:149-154` |
| `PIECE` | 64 MiB | Trim granularity, 2 ms pause between | `drivercache.rs:10`, `770` |
| Debounce / cooldown | 150 ms / 5 s | Reactive checks | `drivercache.rs:86-87` |
| Probe timeout | 15 s | Startup warm-map compile | `drivercache.rs:308` |
| Minimum view | 4 MiB; "warm" at 1 GiB | What counts as driver cache / fully mapped | `drivercache.rs:644`, `238` |

## Log messages
- "driver shader cache (LARP_DRIVER_CACHE_TRIM), look N of 5: X views of Y MB mapped; new views ...; pieces skipped ... (must be 0); Z ms" (info).
- "driver shader cache: checked views during pipeline creation" (info) with mapped MB and new views.
- "driver shader cache: startup warm-map" (info) with `forced`, `status`, `mapped_mb`, `warm_mapped`.
- "driver shader cache: advancing check under sustained startup RAM pressure" / "startup RAM pressure check finished" (info).
- "could not start the driver cache trimmer" (warn).
Also the make code logs `mapped_mb` in "pipeline: a draw or dispatch is still waiting for it".

## Performance
- The thread runs at IDLE priority with 1 to 2 ms sleeps between chunks: designed not to cost frame time. The address walk is now fast (under 50 ms per the comment).
- **On a 64 GB PC this trimming has little benefit**: RAM is plentiful (the throttles in make will not trigger). It mainly protects 16 to 32 GB machines. The downside is that trimmed pages may have to be read back from the SATA SSD when the driver touches them again, which could add latency to a later compile; Windows usually keeps them in the standby list, so with 64 GB the reread is likely from RAM (soft fault), not disk **(unsure)**.
- The startup probe ensures the DXCache mapping cost happens during loading; good for in-game stutter.
- `report` mode's residency measurement is expensive (comment: 15 to 19 s holding the working-set lock); never use it for play.

## Risks, bugs and oddities
1. **Path match is NVIDIA-only and string-based** (`drivercache.rs:195-197`): AMD/Intel caches are never trimmed (by design); a driver that moves its cache folder would disable the trimmer silently (0 views). Confidence medium.
2. **Trimming soft-faults pages back**: on a machine with lots of free RAM, trimming gives no benefit but each later driver access to a trimmed page costs a soft (or hard) fault. Confidence medium.
3. **`warm_mapped` stays false** if the mapped cache never reaches 1 GiB (small caches, fresh driver install), which keeps `make::wait_for` from compiling on the game thread when adaptive; draws then wait for workers (up to 4 s) instead. Probably fine but can lengthen waits on fresh installs. Confidence medium.
4. **The probe thread can outlive startup** if the driver call hangs (cannot be cancelled; `drivercache.rs:306-307`). Harmless. Confidence high.

## How it could be improved
1. **[low-end] [stutter]** Skip trimming entirely when free physical RAM is far above need (for example > 16 GB free): on the owner's 64 GB PC this avoids needless soft faults on driver cache pages during later compiles. Impact low-medium, effort small (`LARP_DRIVER_CACHE_TRIM=report` approximates it today, but report mode is expensive; a dedicated `off-if-plenty` mode would be better).
2. **[stutter]** Use the measured mapped size to warn the user when the NVIDIA cache is tiny or was cleared (first run after a driver update) so they expect a long first load. Impact low, effort small.
3. **[low-end]** Recommend raising the NVIDIA Control Panel "Shader Cache Size" to 10 GB or Unlimited in the setup guide: a default-size DXCache that keeps evicting would force recompiles even with Overproof's own blobs **(unsure how the NVIDIA cache interacts with `GetCachedBlob` loads)**. Impact potentially medium, effort small.
4. **[maintainability]** Report trimmed MB and number of trims in the "host pipelines: all made" scoreboard. Impact low, effort small.

## Related
- [[larp-gpu - pipeline make (compile queue, workers and memory limits)]]
- [[larp-gpu - pipeline blobs (on-disk PSO cache)]]
- [[larp-gpu - pipeline host (host PSO building and root signatures)]]
