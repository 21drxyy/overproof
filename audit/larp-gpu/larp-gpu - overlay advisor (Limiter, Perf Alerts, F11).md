---
crate: larp-gpu
files:
  - crates/larp-gpu/src/overlay/advisor.rs (1755 lines)
lines: 1755
tags: [audit, audit/larp-gpu, topic/overlay, topic/performance-metrics, topic/vram]
aliases: [performance advisor, Limiter, Limiter bar, Perf Alerts, perf_alerts, F11, dismiss alert, VRAM NEARLY FULL, LOW MEMORY, COMPILING SHADERS, GPU bound, CPU bound, FPS cap, larp-perf-advisor thread, configuration estimate, config_fit]
---
# Performance advisor: the "Limiter:" line, Perf Alerts and F11

**In one paragraph:** A background thread looks at the game twice a second and decides **what is holding the frame rate back right now**: video memory full, PC memory low, shared GPU memory full, shaders compiling, the frame-rate cap, the GPU, or (by elimination) the CPU. That verdict is the `Limiter:` row in the F9 panel and the F10 menu. Separately, for problems a player can actually fix (VRAM, RAM/pagefile, shared GPU memory, a flood of shader compiles), it shows a three-line alert banner at the top of the screen after the problem has lasted a few seconds. F11 dismisses alerts for the session (or hides/shows the always-on Limiter bar). The setting `perf_alerts` (F10 -> HDR & FX -> Perf Alerts) picks `off`, `auto` (default) or `always`.

## At a glance
| | |
|---|---|
| Job | Classify the frame-rate limiter; raise sustained, de-flickered alerts for fixable problems; log a one-time VRAM configuration estimate |
| Runs on | Thread `larp-perf-advisor`, every 500 ms (`TICK`); started from the host's once-a-second frame line (`perf.rs:116` -> `advisor.rs:922`). The present thread only adds 1 to a counter (`advisor.rs:161`) |
| Hot path? | No. One relaxed atomic add per frame |
| Depends on | [[larp-gpu - overlay perf (F9 performance panel)]] (`gpu_busy`), [[larp-gpu - host (submission and presents)]] (`video_memory_groups`, `available_commit_headroom`), [[larp-gpu - cardmem]] (`pressure_level`, budget), [[larp-gpu - pipeline]] (`host_counts`, `startup_active`), [[larp-gpu - dlss]] / [[larp-gpu - rr]] / [[larp-gpu - dlssfg]] / [[larp-gpu - xefg]] / [[larp-gpu - framewarp]] (feature flags), [[larp-gpu - overlay (panel drawing, F10 menu, themes)]] |
| Used by | F9 panel (`perf.rs:770`), F10 menu (`limiter()`, `generation()`, `status()` from `larp-hle/src/settings.rs:407` and `settings/menu.rs:167`), F11 key (`larp-hle/src/modules/gameinput.rs:422`), frame cap (`larp-hle/src/settings.rs:317`) |

## How it works

### 1. One sample (`gather`, `advisor.rs:1007-1027`)
Every 500 ms, if at least one frame was presented since the last tick:
| Field | Meaning | Source |
|---|---|---|
| `fps` | Game frames per second since the last tick | `FRAMES` counter / elapsed (`advisor.rs:941-957`) |
| `gpu_busy` | % of the last second the GPU had our work queued | `perf::gpu_busy()` from `host.rs:1725` |
| `vram` | Local (dedicated) VRAM used and DXGI budget | `video_memory_groups()[0]` |
| `shared` | Non-local (system RAM used by the GPU) used and budget | `video_memory_groups()[1]` |
| `pressure_level` | The layer's own streaming pressure (0 calm, 1 rising, 2+ over target, distant textures thinned) | `crate::cardmem::pressure_level()` |
| `commit_left` | RAM + pagefile the system can still commit | `crate::host::available_commit_headroom()` |
| `compiling` | Pipelines being made plus queued | `crate::pipeline::host_counts()[3]` |
| `startup` | The startup "preparing shaders" hold is on (has its own progress bar) | `crate::pipeline::startup_active()` |
| `cap` | Frame cap in fps (from F10 `frame_rate` or the title) | `note_frame_cap` (`advisor.rs:152`) |
| `neural_rendering`, `ray_reconstruction`, `frame_generation` | Which heavy features are on | dlss/rr/dlssfg/xefg |

### 2. "Frames suffer" (`impaired`, `advisor.rs:207-215`)
With a cap: fps < 90% of the cap. Without a cap: fps < 45. No fps known: not impaired. **On the owner's PC (15-25 fps, usually uncapped) frames always count as suffering**, which lowers several thresholds below.

### 3. The Limiter verdict (`diagnose`, `advisor.rs:292-325`), first match wins
1. **VRAM full** (`vram_full`, `advisor.rs:224-231`): streaming pressure >= 2, or used > DXGI budget (Windows spilling into shared memory) - always; or, while frames suffer, used >= 98% of budget, or >= 95% with pressure >= 1. Advice names what is on: Neural Rendering > Ray Reconstruction > Texture detail (`vram_fix`, `advisor.rs:265-273`).
2. **Low memory**: commit headroom < 2 GB (`advisor.rs:233-235`).
3. **Shared GPU memory full**: >= 90% of the shared budget (`advisor.rs:237-239`).
4. **Compiling shaders**: >= 10 queued, or >= 4 while frames suffer (`advisor.rs:242-244`).
5. **FPS cap**: fps >= 95% of the cap (`advisor.rs:305-309`).
6. **No GPU figure yet**: "measuring..." (`advisor.rs:310-312`).
7. **GPU-bound**: busy >= 85%. Advice: turn off Neural Rendering if on; else enable Frame Gen if off; else lower DLSS mode/resolution (`advisor.rs:313-321`).
8. **CPU-bound**: anything else (GPU < 85% busy). Advice: enable Frame Gen, or close background apps if it is already on (`advisor.rs:322-324`).

Texts: `summary()` for the F10 row/bar (<= 66 chars, `advisor.rs:490-532`), `short()` for F9 (<= 21, `advisor.rs:536-548`), `tip()` for F9's second line (<= 30, `advisor.rs:551-569`), colour from `tone()` (memory = danger red, compiling = warn, others = accent) (`advisor.rs:577-584`). Tests enforce widths (`advisor.rs:1664-1718`).

Example strings: `GPU (97% busy) - lower DLSS mode or resolution`, `VRAM FULL (7.6/7.8 GB) - lower Texture detail or RR`, `CPU (GPU 54% busy) - enable Frame Gen (lower graphics won't help)`, `Capped at 60 FPS (F10 -> Frame-rate cap)`.

### 4. Alert conditions (`conditions`, `advisor.rs:619-628`)
Four independent kinds in priority order (`AlertKind`, `advisor.rs:589-596`):
| Kind | Raised when | Sustain |
|---|---|---|
| Vram | same as `vram_full` above | 5 s |
| Memory | commit headroom < 2 GB | 5 s |
| SharedMemory | shared >= 90% of budget | 5 s |
| Shaders | (>= 20 queued) or (>= 10 queued and frames suffer), and **not** during the startup hold | 3 s |
Ordinary CPU-bound, GPU-bound or capped frames never raise an alert (test `advisor.rs:1243`).

### 5. Hysteresis per kind (`Track::step`, `advisor.rs:646-679`)
- Problem present: remember when it started; becomes **active** after its sustain time. The cause (with figures) is updated each sample, except that a VRAM reading lost to a failed DXGI query keeps the last real figures (`advisor.rs:654-659`).
- Problem gone while active: after `RECOVER` = 3 s without it, it deactivates and enters a **180 s cooldown** during which that kind cannot build up again (other kinds can, test `advisor.rs:1367`).
- While recovering, the banner keeps saying what raised it (test `advisor.rs:1377`), and the VRAM advice is refreshed so it no longer tells you to turn off a feature you just turned off (`advisor.rs:707-712`).
- No frames presented in a tick (loading screen, alt-tab pause): not-yet-shown problems restart their timers (`pause`, `advisor.rs:731-739`).
- The highest-priority active kind is shown (`advisor.rs:716-727`).

### 6. Modes, F11 and the banner
- `Mode` = Auto (default), Always, Off; set by `set_mode` from the `perf_alerts` setting (0 off, 1 auto, 2 always; `Mode::from_setting`, `advisor.rs:118-124`).
- **Auto**: shows only alerts. F11 while one shows dismisses alerts **for the rest of the session**; F11 with nothing shown returns false so the game keeps the key (`advisor.rs:744-760`).
- **Always**: shows a one-line `Limiter:` bar at all times (75 columns: `Limiter:` plus up to 66 characters of summary; alerts are 84 columns, `advisor.rs:96-102`, `bar_panel` `advisor.rs:830-836`); an active alert replaces it. F11 toggles the bar (and alerts) hidden/shown.
- **Off**: nothing outside F9/F10. If F9 and F10 are both closed the worker skips sampling entirely and publishes nothing (`advisor.rs:966-977`).
- The alert banner is three lines: what is wrong (red, or amber for shaders), what helps (green), and `F11 to dismiss | F10 -> HDR & FX -> Perf Alerts to disable` (dim) (`alert_lines` `advisor.rs:774-813`, `alert_panel` `advisor.rs:816-828`). Placement and shrinking are in [[larp-gpu - overlay (panel drawing, F10 menu, themes)]] (never covers F9 or the progress bar; hidden while F10 is open).
- The worker only calls `show_alert`/`hide_alert` when the banner actually changed (`advisor.rs:985-991`), so an unchanged banner is never re-rasterized.
- `publish()` stores the verdict and bumps `GENERATION` only when the summary text changes; F10 redraws when it moves (`advisor.rs:842-860`).

### 7. One-time configuration estimate (log only)
After 5 s of world rendering and outside the startup hold, once per session it logs a rough VRAM need versus the DXGI budget (`run`, `advisor.rs:950-956`; `Config`, `advisor.rs:378-469`):
- Base (measured on an RTX 3070): Series S profile 5.40 GB, Series X 5.70 GB; +0.50 GB at >= 1440p output, +1.10 GB at >= 4K; frame generation 2x +0.45, 3x +0.60, 4x +0.75; Ray Reconstruction +0.90; Neural Rendering +0.80; Frame Warp +0.25 (`advisor.rs:404-421`).
- `fit` = `over` (estimate >= budget), `tight` (within 0.55 GB of budget, or a heavy DLSS preset M/L on Turing/Ampere without RR), else `fits` (`advisor.rs:423-439`).
- GPU architecture is guessed from the adapter name (`architecture`, `advisor.rs:331-373`): RTX 20/GTX 16/Titan RTX = turing, so **the owner's RTX 2070 is "turing"**.
- For the owner (Series profile on 1080p, 8 GB card, DXGI budget usually ~7.2-7.4 GB): base 5.4-5.7 GB + RR 0.9 = 6.3-6.6 GB, which is "tight"; adding frame gen 2x (+0.45) makes it ~6.75-7.05 GB, "tight" to "over". This matches the measured 96% VRAM use. (Budget figure is an estimate, **(unsure)**.)
- The VRAM alert log line includes this `config_fit` (`advisor.rs:996-998`).

## File by file
- **`overlay/advisor.rs`** - constants and thresholds, the `perf_alerts` mode, the frame-cap and frame counters, `AdvisorSample`/`diagnose`/`Diagnosis` texts, the alert kinds, per-kind hysteresis (`Track`, `Alerts`), banner/bar panels, published verdict for F9/F10, the F11 hotkey, the worker thread, the configuration estimate and adapter-architecture guess, and an extensive test suite (priority order, thresholds, sustain/recover/cooldown timing, pauses, flicker resistance, dismissal, Always bar toggling, text widths, advice naming only enabled features, configuration estimates, adapter names).

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `DISMISS_KEY` = "F11" | `advisor.rs:51` | Key named in texts (handled by larp-hle gameinput) |
| `Mode`, `set_mode`, `mode` | `advisor.rs:106-145` | `perf_alerts` off/auto/always |
| `note_frame_cap` | `advisor.rs:152` | Tells the advisor the cap |
| `frame` | `advisor.rs:161` | Per-frame counter |
| `AdvisorSample`, `gather` | `advisor.rs:180`, `:1007` | One sample's figures |
| `diagnose`, `Diagnosis` | `advisor.rs:292`, `:277` | The limiter verdict |
| `conditions`, `Cause`, `AlertKind` | `advisor.rs:619`, `:606`, `:589` | Alert problems |
| `Track::step`, `Alerts::step`, `pause`, `hotkey`, `banner` | `advisor.rs:646-770` | Hysteresis, F11, banner choice |
| `alert_lines`, `alert_panel`, `bar_panel` | `advisor.rs:774-836` | Banner text and panels |
| `latest`, `generation`, `limiter`, `status` | `advisor.rs:852-876` | Read by F9/F10 |
| `start`, `run`, `tick` | `advisor.rs:922-1003` | Worker |
| `Config`, `architecture`, `current_fit` | `advisor.rs:331-481` | Log-only VRAM estimate |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `perf_alerts` (F10 -> HDR & FX -> Perf Alerts) | auto | off / auto / always | via `set_mode` (`advisor.rs:138`) |
| Frame-rate cap (F10) | none | Used to judge "capped" and "suffering" | `note_frame_cap` (`advisor.rs:152`) |
| `TICK` | 500 ms | Sample interval | `advisor.rs:54` |
| `SUSTAIN` / `SHADERS_SUSTAIN` | 5 s / 3 s | Time before an alert shows | `advisor.rs:56-58` |
| `RECOVER` | 3 s | Time without the problem before it clears | `advisor.rs:60` |
| `COOLDOWN` | 180 s | Same-kind quiet time after clearing | `advisor.rs:62` |
| `VRAM_FULL_LEVEL` | 2 | Streaming pressure that means full | `advisor.rs:66` |
| `VRAM_NEAR_SHARE` / `VRAM_PRESSURE_SHARE` | 0.98 / 0.95 | Near-full shares while suffering | `advisor.rs:69-71` |
| `LOW_COMMIT` | 2 GB | Low RAM+pagefile | `advisor.rs:73` |
| `SHARED_FULL_SHARE` | 0.90 | Shared GPU memory full | `advisor.rs:75` |
| `SOME_COMPILE` / `HEAVY_COMPILE` / `FLOOD_COMPILE` | 4 / 10 / 20 | Shader queue thresholds | `advisor.rs:77-82` |
| `GPU_BOUND_BUSY` | 85% | GPU-bound threshold | `advisor.rs:84` |
| `CAP_SHARE` / `CAP_IMPAIRED` | 0.95 / 0.90 | At-cap and suffering shares | `advisor.rs:86-88` |
| `UNCAPPED_IMPAIRED` | 45 fps | Suffering without a cap | `advisor.rs:90` |
| `HIGHEST_CAP` | 60 | Highest cap F10 offers; at it "raise the cap" is not suggested | `advisor.rs:93` |
No environment variables.

## Log messages
- `performance advisor: configuration estimate` (info) with `config_fit` (fits/tight/over), `est_gb`, `budget_gb`, `arch`, `features=[series_s,1920x1080,ray_reconstruction,...]` - once per session after 5 s in the world (`advisor.rs:463-467`). Search this first when someone reports VRAM trouble.
- `performance advisor: alert shown` (info) with `kind` (Vram/Memory/SharedMemory/Shaders), `summary`, and for VRAM `config_fit` (`advisor.rs:995-1001`).
- `performance advisor: F11 pressed, banner hidden or shown` (info) (`advisor.rs:895`).
- `performance advisor: no thread yet, no alerts or limiter; trying again` (warn, once) - thread creation failed (`advisor.rs:930`).
- `performance advisor: a sample panicked` (warn) (`advisor.rs:961`).

## Performance
- Present thread: one relaxed `fetch_add` per frame.
- Worker: every 500 ms a DXGI `QueryVideoMemoryInfo`-style call for two segment groups, a commit-headroom query, and a few atomics; a mutex or two. Negligible on a 6-core CPU. It never touches recording threads.
- When the banner text changes, the overlay engine rasterizes it once on the present thread (alerts do not have their own worker like F9).

## Risks, bugs and oddities
1. **"CPU-bound" is just "GPU < 85% busy"** (`advisor.rs:322-324`). GPU busy counts time our work is queued (`host.rs:1725`); waits caused by the layer itself (title-memory copies, fences, shader compiles on the submitting thread, paging) also show as "not busy" and get labelled CPU. The advice "lower graphics won't help" can be wrong. Confidence medium-high.
2. **"GPU-bound -> enable Frame Gen"** is the second piece of advice (`advisor.rs:316-317`). On the owner's PC at 15-25 base fps, frame generation smears badly and costs VRAM the card does not have. The advice should depend on base fps (FG needs ~40+ base fps) and VRAM headroom. Confidence high.
3. **At 15-25 fps uncapped, `impaired` is always true**, so VRAM >= 98% (or >= 95% with mild pressure) always alerts. Given the owner's 96% VRAM use, an alert is likely whenever streaming pressure reaches 1. This is probably correct (VRAM really is the problem) but may feel naggy; the 180 s cooldown helps. Medium.
4. **Dismissal in Auto is for the whole session and all kinds** (`advisor.rs:753-756`): dismissing a shader alert also hides a later low-RAM alert that risks a crash. Medium.
5. `HIGHEST_CAP` = 60 is hard-coded to the F10 menu's choices (`advisor.rs:93`); if the menu adds higher caps this must change in step. Low.
6. The configuration estimate's base figures are anchored on an RTX 3070 (`advisor.rs:405`); it is log-only, so a wrong estimate cannot cause harm. Low.
7. `architecture()` treats any name containing "rx" plus 4 digits as AMD (`advisor.rs:344-354`); e.g. a hypothetical "RTX 5000" workstation card without "Ada" would go through the RTX branch first, fine. Low.

## How it could be improved
1. **Make Frame Gen advice conditional**: only suggest it when base fps >= ~40 and VRAM has >= 0.5 GB headroom; otherwise suggest a lower DLSS mode or disabling Ray Reconstruction (whose 11-17 ms cost the owner measured). **[low-end] [visual]** Impact high, effort small.
2. **Name the most expensive feature by measured GPU time** (the layer can time RR/DLSS/FG dispatches with timestamp queries) instead of the fixed NR > FG > resolution order: e.g. `GPU 98% - Ray Reconstruction costs 14 ms/frame`. **[low-end]** Impact high, effort medium.
3. **Separate "layer stalls" from CPU-bound**: use the host's existing per-second breakdown (`behind`, `stood`, queue waits in `host.rs:1723-1731`) to report `Layer waits` or `Streaming` as a limiter. **[stutter]** Impact medium, effort medium.
4. **Per-kind dismissal** (F11 dismisses only the kind shown), keeping crash-risk memory alerts dismissible separately. **[stability]** Impact medium, effort small.
5. **Add a "pop-in / streaming behind" limiter** from cardmem's pending texture requests, since the owner sees pop-in while driving. **[pop-in]** Impact medium, effort medium.
6. **Expose the configuration estimate in F10** ("Estimated VRAM need 6.9 GB of 7.3 GB - tight") so players can see the cost of RR/FG before enabling them. **[low-end]** Impact medium, effort small.

## Related
- [[larp-gpu - overlay perf (F9 performance panel)]]
- [[larp-gpu - overlay (panel drawing, F10 menu, themes)]]
- [[larp-gpu - cardmem]]
- [[larp-gpu - pipeline]]
- [[larp-hle - settings menu]]
- [[larp-hle - gameinput]]
