---
crate: larp-gpu
files:
  - crates/larp-gpu/src/overlay/perf.rs (1024 lines)
lines: 1024
tags: [audit, audit/larp-gpu, topic/overlay, topic/hud, topic/performance-metrics]
aliases: [F9, F9 overlay, performance overlay, perf HUD, FPS counter, frame time graph, 1% low, 0.1% low, VRAM meter, CPU usage, busiest thread, LARP_PERF_OVERLAY, larp-perf-overlay thread, MSI Afterburner style overlay, OSD]
---
# F9 performance panel (FPS, frame times, lows, GPU, CPU, VRAM)

**In one paragraph:** Pressing F9 cycles a performance panel in the top-left corner: **Off -> Simple -> Full -> Off**. Simple shows the big FPS number with frame time, the render resolution, the 1% low and (only if there is one) a memory problem. Full adds a frame-time bar graph, the 0.1% low and longest frame, the advisor's "Limiter" line, GPU busy % and MB copied per frame, CPU use (process, whole PC, busiest thread), RAM, VRAM used/target/budget with a coloured bar of what each of the layer's memory pools holds, shared GPU memory, Reflex 2 Frame Warp status, and the pipeline count. Each game frame only pushes a timestamp; four times a second a background thread ("larp-perf-overlay") builds the panel and rasterizes it, so the present thread only records a copy.

## At a glance
| | |
|---|---|
| Job | Collect frame times and system figures while F9 is open and build the corner panel |
| Runs on | `frame()` on the present thread every game frame (`host.rs:15914`); `second()` once a second from the host's frame line (`host.rs:16045`); `presented()` per swap-chain present (`host.rs:16959`, plus `dlssfg.rs:2265` for generated frames); the panel is built and rasterized on the `larp-perf-overlay` worker every 250 ms |
| Hot path? | Hidden: `frame()` is the advisor's counter add plus one atomic load (`perf.rs:555-559`). Shown: a mutex, an `Instant::now()` and two `VecDeque` pushes per frame |
| Depends on | [[larp-gpu - overlay (panel drawing, F10 menu, themes)]], [[larp-gpu - overlay advisor (Limiter, Perf Alerts, F11)]], [[larp-gpu - host (submission and presents)]] (`video_memory_groups`, `private_resident`), [[larp-gpu - hostmem]] (pool sizes), [[larp-gpu - cardmem]] (streaming target), [[larp-gpu - dlss]] (render size), [[larp-gpu - dlssfg]] / [[larp-gpu - xefg]] (generated frames), [[larp-gpu - framewarp]], [[larp-gpu - pipeline]] (counts) |
| Used by | `larp-hle` gameinput F9 key (`larp-hle/src/modules/gameinput.rs:389` calls `toggle()`) |

## How it works

### Toggling (F9) and starting state
- `TOGGLES` counts F9 presses; `Size::of(n % 3)` gives Off/Simple/Full (`perf.rs:26-45`).
- On first use it reads `LARP_PERF_OVERLAY`: empty/`0`/`off` = Off, `mini`/`small`/`simple` = Simple, anything else (e.g. `1`) = Full (`perf.rs:48-60`).
- `toggle()` takes the sampler lock, increments, and on Off clears the sampler and the worker's state and hides the corner; Simple->Full keeps collected history and forces a redraw on the next frame (`perf.rs:68-88`, `switch_session` at `perf.rs:403-407`).

### Per-frame sampling (`sampler::frame`, `perf.rs:555-596`)
1. Bumps the advisor's frame counter (always, even with F9 off).
2. If F9 is off, returns.
3. Under the `SAMPLER` mutex: measures time since the last frame in ms and pushes it into `times` (last `GRAPH` = 120 frames, for the bar graph) and `minute` (all frames in the last 60 s, with a running sum) (`perf.rs:570-581`).
4. Every `REFRESH` = 250 ms, records `(now, PRESENTS)` (last 5 samples) and hands a copy of the figures to the worker (`stage`), or, if no worker thread could be started, builds and shows the panel on the spot (`perf.rs:583-595`).
Note: the frame time is **time between the host seeing consecutive game frames at present**, i.e. CPU-side present-to-present, not GPU time.

### The worker (`larp-perf-overlay`)
- Started lazily on the first refresh (`perf.rs:455-465`). If spawning fails, logs a warning and falls back to drawing on the present thread.
- `stage()` copies the sampler into a recycled `Sampler` (`pending`/`spare` double buffering avoids reallocating the queues) and wakes the worker via a `Condvar` (`perf.rs:495-509`).
- `draw_panels()` loops: waits for `changed`, builds the `Panel` from the figures, calls `prepare_corner` (fit, rasterize, upload), and publishes the upload into `WORK.drawn` if the session and output still match. Panics are caught and logged (`perf.rs:511-551`).
- The present thread's `overlay::copy::record_one` calls `drawn(output)`: if the output (size, format, panel %, HDR white) matches, it returns the ready upload; if the output changed it wakes the worker and shows nothing this frame (except for an HDR brightness-only change where the old picture stays) (`perf.rs:467-485`).

### What each row shows and how it is computed (`Sampler::panel`, `perf.rs:724-865`)
| Row | Simple | Full | Source and math |
|---|---|---|---|
| Big FPS number, `(shown)`, `fps`, `x.x ms` | yes | yes | Walks `minute` backwards until 1000 ms of frames are summed: FPS = n*1000/sum, ms = sum/n (`perf.rs:740-761`). The bracketed green figure is the present rate while frame generation runs: presents counted over the last ~1 s (5 samples at 250 ms), times XeSS-FG's shown-each factor if XeFG is on (`perf.rs:728-739`) |
| `Render WxH > WxH` | yes | yes | DLSS dispatch input and output size (`crate::dlss::dispatch_sizes`, `perf.rs:767-769`) |
| `1% low` | yes | yes | `frame_lows`: of the last minute's frame times, the mean of the slowest 1% (at least 1 frame), shown as fps and ms; needs >= 100 frames (`perf.rs:316-333`) |
| `Limiter` + tip | only memory problems | always if known | From the advisor's `latest()` (`perf.rs:770-780`, `limiter_rows` `perf.rs:870-875`) |
| Frame-time graph | no | yes | 120 bars; top of scale = max(longest, 33.3 ms); a bar longer than 1.5x the median is coloured warn ("hitch") (`perf.rs:786-801`) |
| `0.1% low`, `longest` | no | yes | Mean of slowest 0.1% of last minute; single longest frame of last minute (`perf.rs:805-813`) |
| `GPU nn%  nn MB/frame` | no | yes | From the host's once-a-second frame line: busy = 100*(1 - time with none of our work queued / frame time) (`host.rs:1722-1735`), and MB of title memory copied per frame (`perf.rs:818-821`) |
| `CPU own%  PC pc%` | no | yes | Process kernel+user time and whole-PC busy time over >= 1 s, as % of all logical CPUs; warn colour at PC >= 90% (`perf.rs:824-826`, `cpu_percent` `perf.rs:181-309`) |
| `busiest thread` | no | yes | The single thread of this process with the most CPU time in the last interval, as % of one core; warn at >= 90%. Uses `NtQuerySystemInformation(SystemProcessInformation)` rather than Toolhelp snapshots to avoid ~100 syscalls/second (`perf.rs:198-249`) |
| `RAM` | no | yes | Process private resident memory (`crate::host::private_resident`) |
| `VRAM used X  target Y GB` | no | yes | Local segment group used; target from `crate::cardmem::figures().target()`; warn colour when used > budget (`vram_rows` `perf.rs:632-644`) |
| `DXGI budget` | no | yes | Local segment group budget from DXGI |
| VRAM meter + per-pool rows | no | yes | `memory()` (`perf.rs:683-721`): a 4 px stacked bar of the layer's pools + heaps' free space + "named by no pool", scaled to max(budget, used), with a white mark at the budget; then one row + 2 px bar for each part >= 64 MB, the rest summed as "the smaller ones". Pool colours at `perf.rs:653-670` |
| `shared x / y GB` | no | yes | Non-local (system RAM used by the GPU) group, shown only once >= 512 MB used (`perf.rs:845-848`) |
| `frame warp`, `input age`, `warp gpu` | no | when Frame Warp stats exist | `framewarp_rows` (`perf.rs:879-905`) |
| `pipelines`, `compiling n now, m queued` | no | yes | `crate::pipeline::host_counts()` (`perf.rs:859-863`) |

## File by file
- **`overlay/perf.rs`** - the F9 toggle state, present counters, the 1-second GPU busy and copy figures, CPU sampling (process, PC, busiest thread via an ntdll query parsed by `process_threads`), 1%/0.1% low math, the sampler, the worker thread, the panel builder, VRAM pool rows, Frame Warp rows, and tests (thread snapshot parsing, lows across cutoffs and ties, VRAM row wording and width, FPS headline window, limiter rows fitting 30 columns, Frame Warp rows fitting).

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `Size`, `toggle()` | `perf.rs:26`, `:68` | F9 cycle Off/Simple/Full |
| `presented`, `presented_more` | `perf.rs:95`, `:101` | Count swap-chain presents, incl. generated frames |
| `second(busy, copied)` | `perf.rs:113` | Host's once-a-second figures; also starts the advisor worker |
| `gpu_busy()` | `perf.rs:121` | Last second's GPU busy % for the advisor |
| `process_threads` | `perf.rs:127` | Parses `SYSTEM_PROCESS_INFORMATION` for this PID's threads |
| `cpu_percent` | `perf.rs:181` | Process/PC/busiest-thread CPU % |
| `frame_lows` | `perf.rs:316` | 1% low, 0.1% low, longest (mean-of-tail method) |
| `sampler::frame` | `perf.rs:555` | Per-frame sample |
| `sampler::draw_panels` | `perf.rs:511` | Worker loop |
| `Sampler::panel` | `perf.rs:724` | Builds the Simple/Full panel |
| `memory`, `vram_rows`, `framewarp_rows`, `limiter_rows` | `perf.rs:683`, `:632`, `:879`, `:870` | Row builders |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `LARP_PERF_OVERLAY` | off | Start with F9 open: `simple`/`mini`/`small` = Simple, `0`/`off`/empty = Off, anything else = Full | `perf.rs:53` (first frame) |
| `COLUMNS` | 30 | Panel width in characters | `perf.rs:362` |
| `GRAPH` | 120 frames | Bars in the frame-time graph | `perf.rs:363` |
| `REFRESH` | 250 ms | Panel rebuild interval | `perf.rs:365` |
| `RATE_OVER_MS` | 1000 ms | Window for the FPS/ms headline | `perf.rs:367` |
| `LOWS_OVER_MS` | 60 000 ms | Window for 1%/0.1% low and longest | `perf.rs:369` |
| `PRESENT_SAMPLES` | 5 | Samples for the generated-frame present rate | `perf.rs:372` |
| `ROW_LEAST` | 64 MB | Smallest pool that gets its own row | `perf.rs:673` |
| F9 panel size | 100% | See [[larp-gpu - overlay (panel drawing, F10 menu, themes)]] | |

## Log messages
- `performance overlay: falling back to drawing on present` (warn) - the worker thread could not be created; F9 still works but rasterizes on the present thread (`perf.rs:460`).
- `performance overlay: drawing panicked` (warn) - building or uploading the panel panicked; that refresh is skipped (`perf.rs:531`).

## Performance
- F9 off: negligible.
- F9 on, per frame: one mutex lock, `Instant::now()`, two pushes. The `minute` queue holds every frame of the last minute (at 25 fps about 1,500 floats; at 240 fps about 14,400).
- Every 250 ms on the present thread: `stage` copies the sampler's three queues into a recycled buffer (`clone_from`, up to ~14k floats at high fps) under a lock (`perf.rs:410-418`). Small.
- On the worker every 250 ms: the panel build sorts the 120 graph samples, runs `frame_lows` over the whole minute (`select_nth_unstable`, O(n)), takes a CPU snapshot (once a second: `NtQuerySystemInformation` for **all processes** into a 256 KB+ buffer), queries video memory and pool sizes, rasterizes and uploads. On a 6-core 5600G this is well under 1 ms of one core, off the game's threads.
- The Full panel is ~25-40 rows tall; at 1080p/0.75 scale it covers roughly 300 x 700-900 px of the top-left.

## Risks, bugs and oddities
1. **"Frame time" is present-to-present on the CPU side**, not GPU frame time (`perf.rs:571`). That is what the player feels, but it does not separate GPU from CPU cost; the GPU % is a separate "work queued" measure (`host.rs:1725`) that reads ~100% whenever the queue is never empty, even if the GPU is stalled on memory paging. Confidence high.
2. **The FPS window is "last 1 s of frames"** computed from `minute`; at 15-25 fps that is only 15-25 samples, so the headline jumps. Fine but noisy. Low.
3. **1% low is the mean of the slowest 1%**, not the 99th percentile frame time. Matches CapFrameX "1% low average" convention but differs from some tools (e.g. PresentMon's percentile). Users comparing numbers may be confused. Medium.
4. **Output change hides F9 for a frame or more** while the worker redraws (`perf.rs:481-484`). Resizing/alt-enter causes a brief blink. Low.
5. The generated-frame rate in brackets multiplies by XeFG's shown-each but uses raw present counts for DLSS-FG (`perf.rs:733-736`) - consistent only if `presented_more` is called for DLSS-FG generated frames (it is, `dlssfg.rs:2265`). Low.
6. `cpu_percent` throttles readings to >= 1 s but is called every 250 ms; between readings it returns the last value. OK. The busiest-thread figure needs the same thread ID in two snapshots; new threads are ignored for one interval. Low.
7. The Simple panel cannot show GPU % or VRAM at all, and the Full panel cannot hide anything. There is no per-stat choice. High (design gap the owner wants fixed).

## How it could be improved
1. **Afterburner-style stat picker.** Replace the fixed Simple/Full layouts with a bitmask of stats (FPS, frame time, 1% low, 0.1% low, graph, GPU %, VRAM, CPU, busiest thread, RAM, render res, limiter, pipelines, frame-gen rate, Frame Warp) stored as a `perf_overlay_items` setting and toggled from the F10 menu (one checkbox row per stat). `Sampler::panel` already builds rows independently; each `rows.push` becomes `if items.contains(X)`. Keep F9 as show/hide. **[low-end] [visual]** Impact high, effort small-medium.
2. **One-line horizontal mode** ("OSD bar"): `24 FPS 41.2ms | 1% 17 | GPU 98% | VRAM 7.6/7.8 GB | CPU 38%` in a single `Band::Plain` row, much less screen covered. **[visual]** Impact high, effort small.
3. **Real GPU frame time** from timestamp queries (the crate already has query heaps, see [[larp-gpu - query heaps (occlusion queries)]]) shown next to CPU frame time, so "GPU-limited" is shown directly in ms. **[low-end]** Impact high, effort medium.
4. **Show VRAM as a simple `7.6 / 7.8 GB (97%)` line in Simple mode** with a colour change near 95%; on the owner's 8 GB card VRAM pressure is the #1 cause of pop-in and stutter. **[low-end] [pop-in]** Impact high, effort small.
5. **Stutter counter**: count frames > 2x median in the last minute and show "hitches/min". The data is already in `minute`. **[stutter]** Impact medium, effort small.
6. **Reduce snapshot cost**: query only this process's threads via `NtQueryInformationThread` on cached handles, or sample the busiest thread every 2 s. **[low-end]** Impact low, effort small.
7. **Log a once-a-minute summary** (avg fps, 1% low, VRAM) to launcher.log while F9 is open, so users can attach numbers to bug reports. **[maintainability]** Impact medium, effort small.

## Related
- [[larp-gpu - overlay (panel drawing, F10 menu, themes)]]
- [[larp-gpu - overlay advisor (Limiter, Perf Alerts, F11)]]
- [[larp-gpu - host (submission and presents)]]
- [[larp-gpu - cardmem]]
- [[larp-gpu - hostmem]]
- [[larp-hle - gameinput]]
