---
tags: [audit/index, roadmap]
aliases: [roadmap, todo, plan, backlog]
---
# Improvement backlog

The Overproof roadmap, ranked from the audit. The target PC is the owner's: RTX 2070 8 GB, Ryzen 5 5600G, 64 GB RAM, SATA SSD, 1080p. There it runs at 15-25 real fps in the open world, mostly GPU-limited, with video memory at the designed 96%, pop-in while driving, grainy ray-traced lighting while turning, and frame generation smearing. Sources for each item are in [[Agent reports]].

Order of work: **measure first**, then fixes that change defaults or settings (cheap and safe), then pop-in, then GPU cost, then new features. Nothing ships without a before-and-after measurement on the target PC.

## Phase 0: foundation
1. **Build on the owner's PC.** `git init` and a first commit (build-release needs git); drop the drive F: requirement in `verify-release-gate.ps1`. [[build - how to build and release Overproof]]
2. **Own identity.** One branding file for name, exe names, publisher and update source. Point the updater away from skuza-oss/vodka and git.gtahub.st, change `app.skuza.vodka` so Overproof doesn't share settings and the "already running" lock with an installed VODKA, and regenerate `SHADER_PACK_SHA256` when shaders change. [[larp-launcher - updater]], [[larp-launcher - PC setup checks and fixes (System tab)]]
3. **Real GPU timing.** The layer has no timestamp queries: "GPU busy" only measures queued time and the advisor calls anything under 85% "CPU". Add per-pass GPU timestamps (ray tracing, Ray Reconstruction, upscaler, shadows), and make a Tracy build to capture a driving stutter. Every later decision depends on this. [[larp-gpu - overlay advisor (Limiter, Perf Alerts, F11)]], [[larp-tracy - Tracy profiler hooks]]
4. **Test the 16 GB decoded cache safely.** `XMemGetWorkingSetStatistics` reports the whole process's memory to the game, cache included (`xmem.rs:1651`); if the game throttles streaming on it, a bigger cache could cause pop-in. Measure hit rate with `LARP_INFLATE_STATS=1`, and report the game's own working set instead. [[larp-hle - xmem (console memory and physical pages)]]

## Phase 1: better defaults and settings (small effort, big feel)
5. **Frame generation only when it can work:** pause or hold 2x below about 40 real fps, offer 4x only when that holds (`dlssfg.rs:359-368`, `469-472`), pass the MFG Unlocker only when frame generation is on. Fix the advisor, which suggests frame generation when GPU-bound.
6. **Ray Reconstruction guidance for RTX 20:** off by default there, measured cost shown in F9/F10. It also stacks on the game's own denoisers (`run.rs:466`).
7. **Honour ray-tracing choices from the launcher:** `LARP_RT=hardware` is always sent and the saved setting is reset (`environment.rs:356`, `config.rs:257-260`).
8. **One low-end preset** (launcher and F10): Series S, DLSS Performance or Balanced, Ray Reconstruction and frame generation off, textures one level down, depth of field, heat haze, vignette and dark edges off (and make depth-of-field-off actually skip its passes), plus cheaper values for the untested quality settings once measured.
9. **More frame caps:** 25, 35, 45, 50 and uncapped; make the Reflex cap usable (it's always 0).
10. **UI plane at output size:** it is forced to 3840x2160 at 1080p (`settings.rs:1187-1195`), costing video memory and HUD draw time.
11. **Thread counts for 6 cores, each measured:** recording threads 5 vs 6 vs 8 (5 keeps async compute on), list translators 3-4 vs 6, in-world pipeline workers 3-4 vs 2, storage workers 4 vs 2+2, audio workers.
12. **Afterburner-style F9 overlay:** a per-stat checklist and a one-line mode (rows are already built separately in `Sampler::panel`).
13. **Input at low fps:** hold controller, vehicle and menu presses until the game reads them; clamp mouse movement during freezes instead of dropping it (`mouselook.rs:59,129`).

## Phase 2: pop-in and stutter
14. **Draws dropped while their pipeline compiles** (`draw.rs:5224-5240`): compile those first, wire up the unused 1,970-pipeline warm-up list during loading, preload more pipelines when RAM is plentiful, stop compiling non-geometry pipelines on game threads.
15. **Texture pressure in seconds, not frames** (`cardmem.rs:343-346`): at 15-25 fps far textures stay degraded for 18 s to 4 minutes after room returns.
16. **Distance-aware texture detail** in the `stream_band` hook (`hooks.rs:2298`): drop far textures first instead of every texture equally.
17. **Kept-texture cache that survives:** a guaranteed 64-128 MB, dropped only over budget; compaction in small slices when GPU-bound; free placed-view host textures that are never released (`resource.rs:3139`).
18. **Uploads on the copy engine** instead of the graphics queue; graduated extra streaming under memory pressure (`mip_limits.rs:24-78`).
19. **Storage reads:** overlapped reads to keep the SATA SSD busy; split big BC7 textures across cores when unpacking.
20. **Check the 2 GiB file skip in shader preparation** (`shader.rs:13`): the install has many larger archives.
21. **Hitch sources:** heap destruction on the calling thread at target (`heaps.rs:434`), settings.ini flush on the input thread, the idle sweep's full CPU-GPU wait every 5 s, the logging thread's 250 ms error wait.

## Phase 3: GPU cost (the main limit)
22. **Ray tracing on first-generation RT cores:** mark always-opaque geometry opaque so RT cores don't hand every triangle to shader code; sample alpha tests at a coarser mip; cap alpha candidates per shadow ray; a shadow-quality option using the 1/4 and 1/8 rays-per-pixel variants; a ray budget for GI probes.
23. **Keep hot ray-tracing data in video memory** without Resizable BAR (the 16 MiB address directory, the instance table): one run measured 71 ms vs 12 ms.
24. **Dynamic resolution:** spend Ray Reconstruction's 11-17 ms on Balanced or Quality instead; GPU-aware "auto".
25. **Shader translation quality:** fused multiply-add in pixel and compute shaders, native half precision, pixel-shader skip gates on by default, more constant buffers in fast slots, Turing-aware register profiles.
26. **Fewer whole-GPU barriers** (`list.rs:1131`, `:2211`); test `VODKA_SCOPED_BARRIERS=1`.

## Phase 4: new features
27. **Hold my fps:** adjust crowds, traffic, draw distance and render scale live to hold a target frame rate.
28. **New launcher UI** (see `design/` prototypes): simpler, spec-based presets, an advanced mode, accent colour, its own identity.

## Bugs to verify
| Bug | Where | Confidence |
|---|---|---|
| NVIDIA descriptor cap may leave title slots past 606,782 reading zeros (missing textures) | `descriptor/host.rs:510` | unsure |
| Two shaders share data between lanes with no barrier | 559d9f0184e15fe3, b0f711280e298008 | medium |
| Local-light shadow shader combines only half of each tile | 4e816e1ef600ddcf | medium |
| Final tonemap reads constants the way retired USER_ZERO shaders did | 7c649c422f6208e4 | medium |
| Pixel-shader loops cut at 128 iterations | `lower.rs:18113-18118` | medium |
| Stuck-frame-generation watchdog counts presents, may reset DLSS-G every 5-6 s at low fps | `dlssfg.rs:2295-2354` | unsure |
| Ray-tracing speed-up covers only 7 shaders by hash; a game patch falls back silently | rayquery | high |
| Tiled-shadow lane-pair rules contradict their own notes; `LARP_PAIRED_SHADOWS=0` covers 2 of 12 | `whole.rs:17-38` | high |
| Missing Sensitivity line gives 0.045, not 0.135 | bindings | high |
