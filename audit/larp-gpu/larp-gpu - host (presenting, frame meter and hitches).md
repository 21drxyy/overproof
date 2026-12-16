---
crate: larp-gpu
files:
  - crates/larp-gpu/src/host.rs lines 15539-17007 (of 19951)
lines: 1469
tags: [audit, audit/larp-gpu, topic/presents, topic/frame-pacing, topic/stutter, topic/diagnostics, topic/window]
aliases: [present, Presenter, swap chain, swap chain creation, ResizeBuffers, tearing, LARP_NO_TEARING, VSync, LARP_VSYNC, present_params, frame rate line, fps line, Meter, frame meter, hitch, hitch log, LARP_HITCH_MS, times between presents, frame pacing, percentiles, window caption fps, Plots, Tracy plots, HitchCopies, swap_format, BUFFERS, back buffers, Alt+Enter, DXGI exclusive fullscreen, window closed, window_gone, closes_game_window, shown_dpi, LARP_DISPLAY_MODE, borderless at startup, use_class, legal_for, TEXTURE_READ]
---
# Presenting a frame, the frame meter and hitch logging

**In one paragraph:** When the game hands a finished frame to the "display", Overproof's `Host::present` copies it into a Windows **swap chain** (the set of back buffers that the screen shows), lays any overlay planes (the game's UI layer) on top, draws Overproof's own overlay panel, optionally runs frame generation / Frame Warp / DLSS denoising, and calls `Present`. This part also creates the swap chain (tearing / VSync / HDR / Streamline or XeSS proxies), handles the window being closed, and contains the **frame meter**: the once-a-second and every-five-seconds log lines with fps, frame time, CPU preparing time, GPU time, copy-back time and the per-frame **hitch** warning when a frame takes longer than `LARP_HITCH_MS` (65 ms by default).

## At a glance
| | |
|---|---|
| Job | Present frames; create/resize the swap chain; tearing and VSync policy; window-loss handling; per-frame meter, hitch warnings, periodic statistics lines, window caption fps |
| Runs on | The game thread that presents (once per frame); `larp-caption` thread sets the window title |
| Hot path? | Once per frame; the 1-second and 5-second lines are cheap except for formatting |
| Depends on | [[larp-gpu - dlssfg]], [[larp-gpu - dlss]] (NR), [[larp-gpu - xefg]], [[larp-gpu - framewarp]], [[larp-gpu - streamline]], [[larp-gpu - overlay]], [[larp-gpu - planes]], [[larp-gpu - capture]], [[larp-gpu - hdr]], [[larp-gpu - host (window, display mode and video memory)]] |
| Used by | `larp-hle`'s presentation, the game's present calls |

## How it works

### Swap chain format, buffer count, tearing and VSync
- `swap_format` (`host.rs:15541-15549`): maps the game's picture format family to a swap chain format: RGBA8, BGRA8, RGB10A2 or RGBA16F; anything else cannot be presented.
- `buffers()` (`host.rs:15553-15559`): 2 back buffers (`BUFFERS`), or Streamline's count when DLSS frame generation is active (and XeSS FG is not).
- `TEARING` (`host.rs:15567`): set at swap chain creation if Windows supports tearing, `LARP_NO_TEARING` is not set, and the picture is not larger than the monitor (`host.rs:16621-16653`). With tearing, presents at interval 0 go out immediately, which a G-SYNC/FreeSync screen follows.
- `vsync_requested()` (`LARP_VSYNC=1/on/true`, `host.rs:15581-15588`) and `present_params()` (`host.rs:15594-15612`): VSync gives `Present(1, 0)`; if Streamline says DLSS-G VSync is unsupported, falls back to `Present(0, 0)` without tearing and warns once. Otherwise `Present(0, ALLOW_TEARING)`.

### `Presenter` (`host.rs:15614-15626`)
Swap chain, size, format, a copy list, a list per present "in the air" (`ahead`), the window, and the `Meter`.

### `Host::present` step by step (`host.rs:16285-16586`)
1. Check the picture format and overlay planes' formats (unsupported planes are skipped, warned once). The scene plane sets the size; overlay planes (e.g. a Series S 4K UI) are sampled to it.
2. Lock the presenter; if the window was lost, show nothing. Create the presenter if needed.
3. If the window handle is dead (issue #96), end the run once through `finish_window_loss` / `window_gone` (issue #267: not `process::exit`, which crashed in `nvngx_dlssg` during DLL teardown).
4. If size or format changed: **settle all flights**, invalidate target views, notify frame generation and Frame Warp, `ResizeBuffers`, re-fit a borderless window when the aspect ratio changed, re-apply HDR, log video memory.
5. `crate::dlss::nr::present`: optional DLSS denoise/Ray Reconstruction pass producing an enhanced scene.
6. DLSS frame generation (`crate::dlssfg::present`) may present the frame itself; time goes to `HITCH_DLSSFG`.
7. Otherwise, pick a copy list: with the relay on (and not capturing), a list from `ahead` whose last flight finished, or a new one; count presents still in the air.
8. Record: back buffer to COPY_DEST; Streamline or native **Frame Warp** on the HUD-less scene; bracket the scene and planes for reading; `CopyResource` into the back buffer; XeSS FG input tagging; draw overlay planes as render target (`crate::planes::record`); capture read-back if requested; Overproof's overlay panel; back to PRESENT.
9. Send the copy as a flight (`execute_own`) or synchronously; retire the overlay panel; save a capture.
10. `leave_dxgi_fullscreen` if a window event asked, `Present(sync_interval, flags)` (time to `HITCH_PRESENT`), record `present_ahead`, then `meter.frame`.

### Swap chain creation (`Host::presenter`, `host.rs:16594-16746`)
Finds the game's visible window (`title_window`, `host.rs:16751-16770`) or makes one (`window`, see the window note); logs video memory; wraps the DXGI factory with Streamline's proxy unless XeSS FG is on; decides tearing; creates a FLIP_DISCARD swap chain (or XeSS's); applies HDR; disables DXGI's own Alt+Enter on the factory, the plain factory and XeSS's parent (DXGI fullscreen would stop flip-model presents); records size and window; queues **borderless fullscreen at startup** unless windowed was asked (`startup_borderless`, `LARP_DISPLAY_MODE`, see the window note); logs `swap chain: presenting to a window`.

### Window close handling
- `closes_game_window` / `is_close_message` / `close_target` (`host.rs:16777-16792`): only a close of the presentation window ends the run (before the first frame, any visible root window).
- `WINDOW_LOST`, `finish_window_loss`, `on_window_gone`, `window_gone` (`host.rs:16794-16881`): ends once, outside the presenter lock; without a runtime hook, saves the pipeline cache and calls `TerminateProcess`.
- `shown_dpi` (`host.rs:16888-16921`): monitor DPI and client height for overlay sizing.
- `CHECK_FULLSCREEN`, `exclusive_after_event`, `leave_dxgi_fullscreen` (`host.rs:16926-16953`): leaves DXGI exclusive fullscreen if something put the swap chain there.
- `presented(result)` (`host.rs:16958-16973`): warns once per distinct non-success `Present` result.

### Texture-use helpers (`TEXTURE_READ`, `use_class`, `legal_for`)
`host.rs:16981-17006`: reads collapse to one class; `legal_for` removes states a host texture's flags forbid (e.g. unordered access on a depth target, which goes to its twin).

### The frame meter (`Meter`, `Plots`, `HitchCopies`)
- `Plots` (`host.rs:15633-15719`): with the Tracy profiler on, per-present plots: frame ms, draws, dispatches, dropped draws, pipelines being made, submissions, preparing/waiting/copy/copy-back ms and MB.
- `HitchCopies` (`host.rs:15725-15742`): per-frame copy deltas that survive the once-a-second counter reset.
- `Meter::frame` (`host.rs:15847-16273`), every present:
  - drains the ten hitch buckets; if the interval since the last present is at least `LARP_HITCH_MS` and pipelines are not in start-up compilation, logs **`hitch: frame interval exceeded threshold`** with: present, DLSS-FG, prep, pre-prep (waiting for the submission lock), GPU wait, thin wait, Reflex, frame wait, heap feed and PSO wait milliseconds, copies and copy-back ms/MB, draws and pipelines being made. The comment warns these overlap and cannot be summed.
  - every second: fps, ms/frame, CPU preparing and GPU ms per frame, copies, dropped draws, indirect executions; debug lines on indirect mesh dispatch budgets, GPU upload heaps and scratch in card memory, CPU reads over the bus from card-mapped copies ("each megabyte costs some tens of milliseconds"), shader-written bytes at risk, the relay line, card clock line (also feeds the overlay's busy %), host memory, heaps, heap feed, copy queue line, presents ahead, card copy passes, title memory mapping changes, pager, mips, slot frees.
  - every five seconds: **`times between presents over N frames: shortest, median, 95th, 99th, longest; change from one to the next: ...`** (`intervals_line`, `host.rs:15817-15844`; uneven changes are what you feel as stutter), submit-ahead and Reflex lines, small buffer copies, host copies in card memory, made/allocators logs, heap views, depth twins, and the info line **`X fps, Y ms/frame (A ms preparing: copies ...; B ms on the GPU; C ms copying back ...), N draws/frame; dropped per frame: ... without a host pipeline (M being made), ...`**.
  - the window caption gets ` | larp N fps X ms/frame N draws/frame`, set by a `larp-caption` thread so presenting never waits on the game's window thread.

## File by file
- **`host.rs` lines 15539-17007**: swap chain helpers, `Presenter`, `Plots`, `HitchCopies` (with tests `hitch_copy_samples_separate_consecutive_frames` and `hitch_copy_samples_straddle_the_second_counter_reset`, `host.rs:15744-15769`), `Meter`, `Host::present`, `graphics_timestamp_frequency`, `Host::presenter`, window lookup and close handling (with `window_close_tests`, `host.rs:16810-16847`: only the presentation window ends the run, loss ends once outside the lock, WM_CLOSE and SC_CLOSE agree), `shown_dpi`, fullscreen exit, `presented`, `use_class`, `legal_for`.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `swap_format`, `buffers` | `host.rs:15541`, `host.rs:15553` | Swap chain format and count |
| `TEARING`, `present_flags`, `present_params`, `vsync_requested` | `host.rs:15567-15612` | Tearing/VSync |
| `Presenter` | `host.rs:15614` | Swap chain state |
| `Plots`, `HitchCopies`, `Meter` | `host.rs:15633`, `host.rs:15725`, `host.rs:15773` | Frame statistics |
| `Meter::intervals_line` | `host.rs:15817` | Frame pacing percentiles |
| `Meter::frame` | `host.rs:15847` | Per-frame meter and lines |
| `Host::present` | `host.rs:16285` | Present a frame |
| `Host::presenter` | `host.rs:16594` | Make the swap chain |
| `closes_game_window`, `window_gone` | `host.rs:16777`, `host.rs:16870` | Close handling |
| `leave_dxgi_fullscreen`, `presented` | `host.rs:16938`, `host.rs:16958` | Present helpers |
| `use_class`, `legal_for` | `host.rs:16986`, `host.rs:16993` | Texture-use helpers |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `LARP_HITCH_MS` | 65 | Frames this long or longer log a hitch line; 0 disables | `host.rs:15854` (via `hitch_threshold_us`) |
| `LARP_VSYNC` | off | `1/on/true`: Present with sync interval 1 | `host.rs:15584` |
| `LARP_NO_TEARING` | off | `1/on/true`: never allow tearing presents | `host.rs:16629` |
| `LARP_DISPLAY_MODE` | (see window note) | Startup windowed/borderless | `host.rs:16711` |
| `LARP_XESS_FG` | off | `2..4`: XeSS frame generation swap chain (mentioned) | `host.rs:16612` |
| `BUFFERS` | 2 | Back buffers without Streamline | `host.rs:15551` |

## Log messages
- **`hitch: frame interval exceeded threshold`** (warn): one slow frame with a breakdown. `gpu_wait_ms` high = GPU-bound frame; `pso_wait_ms` high = shader compile stutter; `prep_ms` high = CPU preparation; `making` > 0 = pipelines being compiled.
- **`X fps, Y ms/frame (...)`** (info, every 5 s): the main frame-rate line.
- **`times between presents over N frames: ...`** (info, every 5 s): frame pacing; a high "change from one to the next" 95th percentile means uneven frames (judder).
- `swap chain: presenting to a window` (info, with tearing, vsync, sync_interval).
- `swap chain: buffers made again for another size or format` (info); `swap chain: not resized` / `swap chain: not made` (warn).
- `present: a picture of this format cannot be presented` / `present: a plane of this format is not shown (said once)` (warn); `present: the title presents more than one plane; ...` (debug).
- `present: game window handle is no longer valid; ending the title` (error).
- `VSync: Streamline reports DLSS-G VSync unavailable ...` (warn).
- `swap chain: Present did not plainly succeed (said once per result)` (warn).
- `display mode: borderless fullscreen queued` / `display mode: windowed` / `display mode: left DXGI exclusive fullscreen` / `... could not leave ...` (info/warn).
- `window: could not disable Alt+Enter on ...` (warn).
- Many debug lines listed above (indirect mesh dispatches, GPU upload heaps, shader-written bytes at risk, card copies, depth twins, heap buffer views).

## Performance
- The present itself is a copy of the scene into the back buffer plus overlays; on the owner's card that is small next to the 15-25 fps frame cost, but Frame Warp, frame generation and DLSS NR (11-17 ms measured) all hang off this function.
- A resolution or format change settles every flight (a full CPU-GPU sync) and recreates buffers; expect one hitch.
- Two back buffers and FLIP_DISCARD with tearing: lowest latency; at low fps on a 240 Hz VRR screen this is the right default. With `LARP_VSYNC=1` at 15-25 fps on a fixed-refresh path, frames wait for refresh and pacing worsens.
- The caption is set on its own thread so a slow game window thread never blocks presenting.

## Risks, bugs and oddities
- When a resize happens while frame generation is active, `crate::dlssfg::before_resize` runs before `ResizeBuffers`; any mismatch would show as a black or garbled frame **(unsure; in dlssfg)**.
- `title_window` takes the first visible top-level window of the process; if the game shows a splash window first, the swap chain could attach to it. Low-medium.
- Hitch lines are suppressed while `pipeline::startup_active()`; start-up stutter is not logged by this mechanism. By design.
- The 5-second line averages hide single long frames; use the hitch lines and the percentile line for stutter.

## How it could be improved
1. **[stutter]** Add a "1% low" fps to the 5-second line and the overlay (the percentile data already exists in `intervals_line`). Impact medium (visibility), effort small.
2. **[low-end]** Automatically disable DLSS frame generation when the base frame rate is under ~40 fps (the owner saw heavy smearing at 15-25 fps), or warn in the log. Impact high (visual), effort small.
3. **[stutter]** Avoid a full settle on resize by waiting only for presents in the air (`p.ahead` flights). Impact low, effort medium.
4. **[visual]** On VRR monitors, offer a frame-rate cap just under the monitor range (e.g. via Reflex) instead of VSync, which at low fps causes uneven pacing. Impact medium, effort medium.
5. **[maintainability]** `Meter::frame` is ~430 lines of log formatting; move the periodic lines into a separate reporting module. Impact low, effort small.

## Related
- [[larp-gpu - host (window, display mode and video memory)]]
- [[larp-gpu - host (device start-up, card clock and failure)]] (hitch buckets, card clock)
- [[larp-gpu - host (relay thread, landing and settling)]] (`late_line`)
- [[larp-gpu - dlssfg]], [[larp-gpu - framewarp]], [[larp-gpu - overlay]]
