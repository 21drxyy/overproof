---
tags: [audit/meta]
---
# Agent reports

Each audit agent's closing report: what it covered and its top improvement ideas. Raw material for [[Improvement backlog]].

## Ray tracing and shadow copies (larp-gpu)
Notes: [[larp-gpu - rt (host ray tracing)]], [[larp-gpu - bvh and sparse (builder hooks and reserved buffers)]], [[larp-gpu - shadow (host copies of title memory)]]. Read in full: rt.rs 8272, bvh.rs 647, sparse.rs 756, shadow.rs 7530, cold_skip.rs 391, first_upload_tests.rs 239, objdirect.rs 271.

Finding: setting `LARP_RT_POSITIONS_MB` too low drops whole top-level structures, not just triangle positions.

1. Show where ray-tracing GPU time goes in normal builds (per shader, builds, position copies, spills); today only diagnostics builds have it.
2. Fix the no-Resizable-BAR fallback: without it, memory the instance pass reads every frame stays in system RAM over PCIe (one run measured 71 ms vs 12 ms for the ray-tracing shaders). Promote it to video memory with a staging copy.
3. Keep video memory for copies of big hot buffers; at about 96% use they spill to system RAM and add CPU snapshot and compare work each frame.
4. Use scoped barriers in the build path instead of "wait for everything"; cache decoded index buffers across refits; skip position copies when no replacement shader reads them.
5. Optional instance cull or build budget: hide tiny or distant instances from ray tracing, or spread bursts of builds over frames.

## Descriptors and views (larp-gpu)
Notes: [[larp-gpu - descriptor (view records and title heaps)]], [[larp-gpu - descriptor host (host view heaps)]], [[larp-gpu - descriptor stage (staged views)]], [[larp-gpu - descriptor tables and freed slots (tablefill, slotfree, tableslots)]], [[larp-gpu - view helpers (nullviews, formatviews, byteviews, halves)]], [[larp-gpu - titleviews (title memory views and aliases)]]. Read in full: 15,959 lines across 13 files.

1. Possible missing textures on NVIDIA: the PC descriptor heap is capped at 1,000,000 entries (`descriptor/host.rs:510`), so only the title's first 606,782 slots get a real PC descriptor. Unknown whether the title uses higher slots. Check launcher.log for "title slots past" and "a title slot past its end".
2. Remove the global `view_at` lock from the draw path (the fast path in `host.rs:2616` still takes it).
3. Try `LARP_STRIPED_SWEEP=1`: spreads the every-4th-frame view cleanup over 4 frames; may smooth frame times.
4. Release unused views sooner when video memory is nearly full.
5. Log dropped draws and refused buffer views in normal builds; they explain missing effects and objects.

## Shader preparation, heap events, mips, copy-back, rain and weather (apps/larp)
Notes: [[larp - prepare-shaders (shader preparation modes)]], [[larp - translate and shader-info (offline shader survey tools)]], [[larp - heap_events (graphics heap write announcements)]], [[larp - mips (mip streaming replacements)]], [[larp - copyback and pieces (GPU-written textures and streamed buffers)]], [[larp - rain and weather fixes]]. Read in full: 10 files.

On the owner's PC (12 threads, NVIDIA): Fast uses 12 workers, Full and Balanced 9. The launcher defaults to Full and never passes `--jobs`. Workers drop to 2 under 2 GiB free memory and 1 under 1 GiB. Balanced only test-compiles compute shaders on a first run.

1. Shader preparation skips any file over 2 GiB (`shader.rs:13`, `discovery.rs:63-66`). **The owner's install has many such files** (levels.rpf 70.9 GB, audio.rpf 26.6 GB, story000.rpf 18.7 GB, movies.rpf 8.2 GB, core_bvh4.rpf 7.7 GB, navmeshes.rpf 6.3 GB, packs.rpf 4.5 GB, anim.rpf 4.1 GB, the ttdb terrain and map files). If any of them hold shaders, those translate during play and stutter. Needs checking.
2. Full and Balanced test each shader with a placeholder partner and keep nothing (`prepare.rs:470-471`). Building and saving the game's real recorded pipelines offline would remove pipeline-compile hitches too.
3. Every run re-reads the whole install (minutes on a SATA SSD); keep an index of unchanged files.
4. A draw can block while another thread writes the same material (`heap_events.rs:949-959`); measure and shorten.
5. Count how often mips skips disk reads for detail already on the GPU, to balance pop-in against full video memory; stop CPU texture readers from blocking the game thread while they wait for the GPU.

## DirectStorage, files, console memory, thread placement (larp-hle)
Notes: [[larp-hle - world streaming and pop-in (overview)]], [[larp-hle - dstorage (DirectStorage scheduler and workers)]], [[larp-hle - dstorage decoded zlib cache (inflate_cache, scratch, stats)]], [[larp-hle - dstorage BCPack store (decoded-result disk cache)]], [[larp-hle - xmem (console memory and physical pages)]], [[larp-hle - placement (CPU cores, thread affinity and priorities)]], [[larp-hle - files and storage (virtual drives and title paths)]], [[larp-hle - kernel, lifecycle, waits and module list]], [[larp-hle - d3d12x and display]]. Read in full: 12,564 lines across 16 files.

On the owner's PC with defaults: 2 storage workers plus 2 low-priority helpers that start once 4 reads wait; 96 MiB of compressed data in flight; decoded zlib cache 16 GB in the fork (only given back on Windows error 1450); BCPack disk store up to 256 GB; placement binds nothing in `fast` mode and caps game thread priority at +1.

1. Try `LARP_DSTORAGE_WORKERS=4` or `6`: the 2-worker cap was tuned for CPU-short PCs (it turns the helpers off).
2. At most 4 reads ever wait on the drive because each worker reads synchronously; overlapped reads would keep a SATA SSD busier.
3. **Risk for the fork's 16 GB cache:** `XMemGetWorkingSetStatistics` (`xmem.rs:1651`) reports the whole process's memory to the game, cache included. If the game throttles streaming on that figure, a bigger cache could cause more pop-in. Test before shipping the 16 GB change.
4. Make the 16 GB cache give memory back under real memory pressure, key it by file identity, and measure its hit rate with `LARP_INFLATE_STATS=1`.
5. A/B test the BCPack disk store on SATA: a hit reads larger decoded bytes from the same drive; decoding may be faster.

## vodka.exe start-up, hooks, recording threads (apps/larp)
Notes: [[apps-larp - how vodka.exe starts and runs the game]], [[apps-larp - subrender (extra recording threads, LPT scheduler, lighting split)]], [[apps-larp - hooks (game code patches placed before start)]], [[apps-larp - first-person FOV]], [[apps-larp - mods loader and ultrawide]], [[apps-larp - Agility SDK exports and Ultra GI range fix]], [[apps-larp - inspect and census tools]], [[apps-larp - build script and replacement shaders]]. Read in full: 10,807 lines across 15 files.

Recording threads: vodka.exe's own default is half the logical CPUs clamped to 6-8 (`subrender.rs:4606-4611`), so 6 on the owner's CPU. But the launcher passes `LARP_SUBRENDER_WORKERS` from its "Rendering threads" option (default 8), and the owner's log showed 8. Adding any thread turns the game's async compute off (`subrender.rs:4809`).

1. Test `LARP_SUBRENDER_WORKERS=5` (keeps async compute on, may help a GPU-limited card) against 6 and 8.
2. Make the texture-detail band drop (`hooks.rs:2298`) keep near textures sharp and drop distant ones first; today every streamed texture loses the same levels.
3. Use the Ray Reconstruction flag `run.rs:466` ignores to offer an opt-in trim of the game's own overlapping denoisers.
4. The back-buffer block is 82 MiB at 1080p, mostly a 4K UI plane; check whether it is video memory and lay out the UI at output size.
5. Install the LPT scheduler even when adding threads fails; test turning off the thread priority boost on 12 threads or fewer.

## Frame generation, Streamline, Reflex, Frame Warp (larp-gpu)
Notes: [[larp-gpu - dlssfg (frame generation and pacing)]], [[larp-gpu - streamline and reflex (DLSS-G plumbing and latency)]], [[larp-gpu - fsrfg (AMD FSR frame generation)]], [[larp-gpu - xess and xefg (Intel XeSS upscaling and frame generation)]], [[larp-gpu - framewarp (Reflex 2 Frame Warp)]], [[larp-gpu - framewarp field and margin]], [[larp-gpu - nvprofile and aftermath (NVIDIA driver profile and crash dumps)]]. Read in full: 11,580 lines across 14 files.

1. **Minimum frame rate for frame generation:** pause it or hold 2x when real fps stays under about 40. Today it runs at any fps (`dlssfg.rs:359-368`) and offers 4x whenever the MFG Unlocker is loaded (`dlssfg.rs:469-472`). Main cause of the smear the owner saw.
2. A real frame cap: Reflex can cap, but the cap is always 0 (`streamline.rs:956`, `reflex.rs:279`).
3. Free frame generation's video memory when it is off or memory is short (`streamline.rs:1107`, `streamline.rs:63-73`).
4. The stuck-frame-generation watchdog counts presents, not seconds, and may reset DLSS-G every 5 or 6 seconds at low fps (`dlssfg.rs:2295-2354`, unsure with the Unlocker).
5. Steadier FSR pacing: the pacing thread holds a lock while presenting (`dlssfg.rs:2398-2403`) and times by CPU present, not GPU finish (`dlssfg.rs:1631-1638`, `1821-1825`).

## Streamed textures and mips (larp-gpu)
Notes: [[larp-gpu - streamed textures (overview and pop-in guide)]], [[larp-gpu - mips (streamed mip handles and kept textures)]], [[larp-gpu - mips maintenance (texture heap compaction)]], [[larp-gpu - texevents (placed textures and texture events)]], [[larp-gpu - texheap and residency (where host textures live in VRAM)]], [[larp-gpu - detile_gpu (GPU mip detiling)]], [[larp-gpu - texture helpers and texlevels (alias copies, detiling, missing-level diagnostics)]], [[larp-gpu - streamed chunks, write-combined heap and upload refill]]. Read in full: 16,664 lines across 15 files.

Oddities: a failed page commit makes the "committed now" figure wrap (`wcdemand.rs:101-135`, figure only); a comment at `mips.rs:2740` says compaction runs on the submission thread, the code defaults to the background worker; on 8 GB the kept-texture cache is about 300 MB and at 96% is probably emptied almost every frame, so areas you drive back through are re-read from the SSD.

1. Try `LARP_GPU_DETILE=0`: frees up to 48 MiB of video memory and removes detile compute from the busy GPU.
2. Compaction runs its 32 MiB slice every frame at 96%; use the small slice when GPU-bound and move kept textures instead of dropping them.
3. Guarantee a small kept-texture cache (64-128 MB) dropped only when over budget, not merely over target.
4. Replace about 12 streaming helper threads with one pool sized to physical cores; stop the submission thread reading late textures inline.
5. Record one drive with a diagnostics build and read "mip job limits" and "mip stream memory" to see whether the game's own streamer is the pop-in bottleneck.

## Audio, async, saves, offline services (larp-hle)
Notes: [[larp-hle - audio (APU heap, audio coprocessor and XMA decoder)]], [[larp-hle - apu and dsp (Opus decoder, reverb convolution, audio workers)]], [[larp-hle - media and speech]], [[larp-hle - xasync (task queues and async calls)]], [[larp-hle - xgamesave (game saves)]], [[larp-hle - xg (texture layout library)]], [[larp-hle - xgameruntime, xgame and xgameui (runtime entry, title, dialogs)]], [[larp-hle - net and xnetworking (offline network sandbox)]], [[larp-hle - xpackage, xstore, xsystem and xuser (offline console identity)]]. Read in full: 14,632 lines across 26 files.

Audio threads on the 5600G: 2 XMA decoders at time-critical priority waking every 2 ms while sound plays; 3 Opus workers and 1 reverb worker at the second-highest priority, sharing cores with frame threads.

1. Wake XMA decoders only when a ring needs data instead of polling every 2 ms (`audio.rs:1278`); or try `LARP_AUDIO_PRIORITY=0` with a larger `LARP_AUDIO_BUFFER_MS`.
2. Try `LARP_AUDIO_LOGICAL_CAP=8` (2 Opus workers instead of 3); measure with `LARP_AUDIO_TIMING=1`.
3. Speed up texture tiling and detiling in larp-formats (reached through `xg.rs`), if the game streams textures through these CPU copies (unconfirmed).
4. Stop save reads waiting behind autosaves; cache container scans (`order.rs:59-73`, `xgamesave.rs:372`).
5. Move the one-time game folder scan (`xpackage.rs:65`) off the game thread; replace one thread per delayed callback in xasync (`xasync.rs:519`) with a timer thread.

## Shader emit: ray query sites, PostFX, f16, mesh, waves (larp-shader)
Notes (all start "larp-shader - "): ray query sites, ray query site table, ray queries and triangle intersection, PostFX effect strips, shader module builder, wave and lane helpers, 16-bit float handling, mesh shader exact output counts, loop and branch analyses, rectangle lists samplers and host checks. Read in full: 15,328 lines across 21 files.

Findings:
- Depth of field off makes the picture sharper but saves no GPU time: the blur passes still run with a zero radius.
- The ray-tracing speed-up covers only 7 game shaders matched by exact hash; a game patch silently falls back to a much slower path. Only sign: a launcher.log line starting `RT-HOST <hash>: translated with its walks:`.
- 25 of 31 ray-tracing call sites run the game's material test on triangles the ray finds, 21 on every triangle: the most expensive kind of ray tracing on first-generation RT cores.
- `LARP_F16_NATIVE` and `LARP_MESH_EXACT` are on by default; setting either to `yes` or `true` silently turns it off.

1. Mark triangles opaque in the ray-tracing structures where the material test always accepts them (largest saving on ray-traced GI; large effort).
2. A ray budget switch for GI probe shaders: skip the second ray phase or halve rays per probe.
3. Make depth-of-field-off skip the blur passes so it actually gains fps.
4. At startup, log which ray-tracing shaders fell back to the slow path and which screen-effect switches matched nothing.
5. Optional anisotropic-filtering cap and mip bias in sampler.rs; run `LARP_MESH_EXACT=report` once.

## Formats and small support crates
Notes in support-crates: larp-formats (texture, BCPack, BCPack reference decoder, xma, gfx and abc, crate overview), larp-core (logging; config, policy, switches and keyboard pad), [[larp-deflate - libdeflate zlib decompression]], [[larp-opus - libopus decoder]], [[larp-pe - PE image reader]], [[larp-pipeline - content-addressed cache]], [[larp-tracy - Tracy profiler hooks]], [[third-party - libdeflate and opus]] (libdeflate 1.27 MIT, Opus 1.5.2 BSD-3-Clause, no patches). Read in full: larp-formats 10,700, larp-core 1,595, larp-deflate 150, larp-opus 287, larp-pe 616, larp-pipeline 381, larp-tracy 551 lines (`bcpack-tables.bin` documented from its parser).

Findings:
- Game textures are not unpacked by the in-repo BCPack decoder, which only runs in tests. The real decoder is an outside crate, fast-bcpack 0.2.0, not audited.
- `.larp-root` makes VODKA refuse logs, caches and data inside the repo, so a build run from `target\release` writes to `%LOCALAPPDATA%\larp`.

1. Make a Tracy profiling build and capture a driving stutter.
2. Split big BC7 textures across cores when unpacking BCPack: likeliest CPU cause of pop-in.
3. Keep an in-memory index of shader-cache entries so gameplay lookups don't hit the disk; checksum or `sync_all` cache files so crash damage is rebuilt.
4. A reusable thread pool for large texture copies; consider splitting mips from 4-8 MiB (now 16 MiB).
5. Stop a logged error from making the logging thread wait up to 250 ms except during crash or exit.

## GPU heaps and video memory budget (larp-gpu)
Notes: [[larp-gpu - video memory map (start here for VRAM)]], [[larp-gpu - heapfeed (fed graphics heap)]], [[larp-gpu - card memory budget (cardmem, hostmem, placeline)]], [[larp-gpu - placed buffer heaps, upload staging and copy slabs (heaps, staging, ownedslab)]], [[larp-gpu - poolheap (alias pool sharing)]], [[larp-gpu - wcheap (write-combined heap events)]], [[larp-gpu - cardzones (GPU time zones, LARP_CARD_TIMES)]], [[larp-gpu - allocators (command allocators)]], [[larp-gpu - d3d12ma (D3D12 Memory Allocator and AMD compiler guard)]] (D3D12MemAlloc.h is upstream 3.3.0, described not read). Read in full: 14,919 lines across 13 files.

The owner's 96% full video memory is the designed target: budget less 1/32, leaving about 227 MiB of slack on 8 GB (`cardmem.rs:125`).

1. **Time the texture-pressure controller in seconds, not frames** (`cardmem.rs:343-346`): at 15-25 fps, far textures stay at lower detail 18-30 s after room returns, up to about 4 minutes after swings. Likely pop-in contributor (check "card memory summary" in the log).
2. A user setting for the VRAM safety margin; 227 MiB is less than the Windows budget swings the code's own comment mentions.
3. Stop destroying emptied heaps on the calling thread at target, the owner's normal state; can block tens of ms (`heaps.rs:434`, `:473`).
4. Keep the water scene-colour protection on full cards (`poolheap.rs:606-638`); compare only its extra cost against free room.
5. Every GPU submission waits on the fed heap's copy queue; `LARP_HEAP_DIRECT` likely needs Resizable BAR (unsure). Quick test: `LARP_HEAP_GAP=4096` or `8192` with `LARP_CARD_TIMES=1`.

## Controller, mouse and keyboard input (larp-hle)
Notes: [[larp-hle - gameinput controls reference (every key, button and hotkey)]], [[larp-hle - gameinput (input hub, polling and readings)]], [[larp-hle - gameinput mnk (mouse and keyboard bindings)]], [[larp-hle - gameinput playstation (DualSense and DualShock 4 over HID)]], [[larp-hle - gameinput DualSense touchpad and trigger effects]], [[larp-hle - gameinput feedback and haptics (rumble mute, DualSense haptics)]], [[larp-hle - gameinput host pad sources (SDL3 and input script)]], [[larp-hle - gameinput input timing (taps and latency stats)]], [[larp-hle - gameinput menu mouse]]. Read in full: 16,198 lines across 13 files.

At low frame rates: quick keyboard and mouse presses on foot are held up to 1 s until the game reads them. Controller presses, and key presses in vehicles or menus, are not held, so a very short press can be lost at 15-25 fps.

1. Hold controller presses until the game has read them, like keyboard taps.
2. Extend that to vehicles and menus; make wheel notches, menu clicks and swipes stay pressed until read instead of fixed 70/40/80 ms timings.
3. Slow the SDL3 thread from 1 ms to 2-4 ms and stop listing gamepads every tick (input is read every 8 ms).
4. Cut background CPU work: 247 separate key reads every 8 ms, bindings.ini re-read every 300 ms, a full PlayStation pad scan every 2 s.
5. Move bindings.ini saves (`[`, `]`, F8) off the window thread; fix the Sensitivity default (a missing line gives 0.045 instead of 0.135).

## DLSS, Ray Reconstruction, sharpening, FSR, mip bias, HDR (larp-gpu)
Notes: [[larp-gpu - Upscaling guide (modes, presets, render sizes, costs)]], [[larp-gpu - dlss (upscaler switch, DLSS Super Resolution)]], [[larp-gpu - dlss nr (DLSS 5 neural rendering)]], [[larp-gpu - dlss nr runtime (model discovery, openNR, timing)]], [[larp-gpu - rr (Ray Reconstruction)]], [[larp-gpu - sharpen (RCAS and CAS on DLSS output)]], [[larp-gpu - sharpen replay (RCAS GPU replay benchmark)]], [[larp-gpu - fsr and ffx (AMD FidelityFX upscaler)]], [[larp-gpu - mip_bias (texture LOD bias)]], [[larp-gpu - hdr (HDR10 output)]]. Read in full: 13,224 lines across 22 files.

Findings:
- Blocky edges: Performance at 1080p is 960x544, sizes snapped to 16-pixel tiles (`dlss.rs:179`, `dlss.rs:413-423`).
- With RR on an 8 GB card, the idle Super Resolution model is unloaded after 3 s; falling back to it rebuilds it mid-game (a hitch), and every RR/SR switch resets the upscaler's history.
- Neural Rendering works on the RTX 2070 through openNR but should stay off on this card.

1. Recommend RR off on RTX 20 cards and show its measured GPU cost in F10/F9 (about 11-17 ms per frame on the owner's card).
2. Spend the saved time on Balanced (1120x624) or Quality (1280x720); a GPU-aware "auto" or dynamic resolution (the DLSS model is already built for the maximum size).
3. Put the DLSS model choice (`LARP_DLSS_PRESET`, default K) in F10; preset E (older CNN) may cost less on Turing (unsure).
4. On 8 GB cards load the SR model once at load time; reuse the last guides for a one-frame G-buffer miss.
5. Put `LARP_MIP_BIAS=auto-soft` in F10 with a VRAM and shimmer warning.

## Shader decoder, IR, structure, resources (larp-shader)
Notes: [[larp-shader - crate overview]] (maps all 17 translation stages), [[larp-shader - native]], [[larp-shader - gfx10]], [[larp-shader - ir]], [[larp-shader - structure]], [[larp-shader - resource]], [[larp-shader - io]]. Read in full: 13,897 lines across 21 files.

Possible bugs (low to medium confidence): `s_swappc_b64` treated as a fall-through instruction; `_g16` image instructions miscount address size; `LARP_PAIRED_SHADOWS=0` can switch off the parked-register repair entirely; the `sources()` test lives in a cache-keyed file.

1. Finer cache invalidation: the key covers every translator file's text plus every `LARP_*` switch, so any change re-translates every shader.
2. Pre-build the translation cache in the background on idle cores at startup so the first session after an update doesn't hitch.
3. Cut first-use translation CPU cost: reuse analyses across retries, reuse big temporary tables (up to about 50 MB per attempt), fix the slow byte-by-byte hasher.
4. Fewer leftover per-lane guards where the activity proof runs out of budget; same for proving descriptors uniform.
5. One summary line of "does not translate" reasons in launcher.log.

## Game data, settings table, per-build hooks, ultrawide (larp-game, larp-ultrawide)
Notes: [[larp-game - overview (crate, build identity, SGD5)]], [[larp-game - settings (every player setting)]] (all 122 settings: 41 Picture, 81 Untested), [[larp-game - hooks (per-build hook table)]] (only build 1.0.2.1 is supported), [[larp-game - mips and subrender tables]], [[larp-game - button prompts (icon movie redraw)]], [[larp-game - prompts hook, fonts and PlayStation drawing]], [[larp-game - early pipeline list (orphaned)]], [[larp-ultrawide - overview, options and window]], [[larp-ultrawide - patches (in-memory game patches)]]. Read in full: larp-game 13,595 and larp-ultrawide 2,768 lines (the 1,970 pipeline hashes checked by script).

Other findings: two help texts disagree with when settings apply (frame_generator, ray_reconstruction); comments leave out XeSS; `ini_only` is dead code; lib.rs calls the denoiser patches "reflection and shadow" but they only touch reflections; UI-size maths is duplicated with the ultrawide crate; no ultrawide code runs at 1920x1080 with the toggle off.

1. **Wire up the pipeline warm-up list:** a 1,970-key list of pipelines to compile while loading is used nowhere. Loading it during the loading screen should cut first-run shader stutter.
2. RR stacks on the game's own denoisers by default (`apps/larp/src/run.rs:466`), so you pay for both; turn RR off on this card or measure `LARP_TITLE_DENOISERS=reflections` (caused reflection artifacts before).
3. Make texture detail VRAM-aware in the `stream_band` hook instead of a flat level drop.
4. Measure the Untested settings for a low-end preset: volumetrics, RT shadows, water reflection resolution, screen-space samples, texture upgrades per frame.
5. Fix the ultrawide patcher's busy loop: it re-checks every 1 ms for up to 30 minutes if bytes don't match.

## Launcher backend: app shell, config, bindings, mods, saves, updater
Notes: [[larp-launcher - app shell, locks and command table]] (all 46 frontend commands), [[larp-launcher - config and settings.ini]], [[larp-launcher - keybindings (bindings.ini)]], [[larp-launcher - hardware, CPU check and VRAM advisor]], [[larp-launcher - first run, quick play, window and shortcut]], [[larp-launcher - single instance and install locks]], [[larp-launcher - diagnostics report]], [[larp-launcher - mods manager]], [[larp-launcher - save import, backup and restore]], [[larp-launcher - updater]] (every hard-coded upstream place). Read in full: 13,412 lines across 31 files.

**Biggest fork issue:** the updater points at skuza-oss/vodka and the git.gtahub.st mirror, so an Overproof build would update itself into upstream VODKA. The app identifier `app.skuza.vodka` also shares settings and the "already running" lock with an installed VODKA.

1. Ray tracing can't be turned off from the launcher: config load resets it to "hardware" (`config.rs:257-260`) and the game always gets `LARP_RT=hardware` (`process/environment.rs:356`).
2. Make the VRAM advisor GPU-aware for RTX 20 cards: it counts RR only as +0.9 GB, not as GPU time; warn against frame generation at low fps.
3. A one-click "8 GB low-end" preset through the existing settings writers.
4. Count texture streaming budgets in the VRAM estimate; it says "fits" (6.45 of 7.04 GB) while measured use was about 96%.
5. Encourage the quick-play (`--play`) shortcut so the launcher window never opens while gaming.

## Command lists, queues, fences, frame pacing (larp-gpu)
Notes: [[larp-gpu - list (command lists and their methods)]], [[larp-gpu - list thin (deferred list translators)]], [[larp-gpu - indirect (ExecuteIndirect argument validation)]], [[larp-gpu - queue and queues (command queues, submission routing)]], [[larp-gpu - fences and waits (fence, framewaits, submitahead, submitzones)]], [[larp-gpu - stall reports (stall, ticks, loopreport)]], [[larp-gpu - frame (frame events, pacing, mip limits)]], [[larp-gpu - diagnostics helpers (fillclose, vmcalls, writers, made)]]. Read in full: 16,700 lines across 22 files.

Threads on the 5600G: 6 `larp-list-N` translators (normal priority, above-normal only while a submission waits); a `larp-value-wait` thread polling every 100 microseconds while a queue waits on memory; a `larp-stall` watcher every 100 ms; one HIGHEST-priority thread with `LARP_SUBMIT_AHEAD=1`.

1. Test `LARP_THIN_THREADS=3` or `4`, or `LARP_DEFER_LISTS=auto`; the code's notes say full deferral hurt on a Ryzen 7 5700G (same family as the 5600G).
2. Fewer global GPU barriers: any barrier naming a buffer, and every sync wait, becomes a whole-GPU barrier (`list.rs:1131`, `:2211`).
3. Extra texture streaming for slow frames switches off under memory pressure (`mip_limits.rs:24-78`); at 96% a graduated allowance should help pop-in.
4. Timestamps the game reads are faked from CPU time (`queue.rs:1046`, `list.rs:2150`); real ones could let the game's own load scaling react.
5. Replace the 1.5 ms spin per frame wait with a high-resolution timer and the 100-microsecond poll with an event wait.

## Pipelines, shader cache, replacements, driver cache (larp-gpu)
Notes: [[larp-gpu - pipeline (title pipelines and shader translations)]], [[larp-gpu - pipeline make (compile queue, workers and memory limits)]], [[larp-gpu - pipeline host (host PSO building and root signatures)]], [[larp-gpu - pipeline blobs (on-disk PSO cache)]], [[larp-gpu - pipeline created and manifest (creation lists and cache manifest)]], [[larp-gpu - shader cache (translated shader disk cache)]], [[larp-gpu - shader replace (replacement shaders)]], [[larp-gpu - drivercache (driver shader cache control)]]. Read in full: 19,578 lines across 14 files.

On the owner's PC: 12 compile workers during the startup hold, then 9. In the world only 2 take any job and a third only jobs a draw waits for; 6 sit idle. **A world-geometry draw whose pipeline isn't ready is dropped**, which matches the pop-in. Shadow, lighting, post-effect and compute pipelines instead make the game thread wait, often compiling on it ("pipeline: stall on draw/dispatch" in the log).

Finding: the "zero-GS rectangle" speed-up in pipeline host never runs, because all five vertex shaders it needs are retired replacements.

1. Raise the in-world worker cap from 2 to 3-4 (`LARP_IN_WORLD_PIPELINE_WORKERS`) or make it adaptive: the CPU is idle while the GPU limits.
2. In the world, stop compiling non-geometry pipelines on game threads: short wait, then drop the draw.
3. With 64 GB RAM, preload far more pipelines at startup (`LARP_PRELOAD_NO_DEPTH=all`) or switch automatically when free RAM is large.
4. Put depth of field, heat haze, vignette and dark edges in a low-end preset (they remove real full-screen passes).
5. Pre-warm the shader cache, prune stale creation-list and blob entries, batch blob reads for SATA.

## Launcher backend: launch, process runner, crash diagnosis, PC setup, runtimes, platform
Notes: [[larp-launcher - launch (game command line and environment)]] (every env var the launcher sets, wipes or passes through), [[larp-launcher - process runner (game process, log capture, shader preparation progress)]], [[larp-launcher - crash diagnosis (exit codes, crash card, startup errors)]], [[larp-launcher - PC setup checks and fixes (System tab)]], [[larp-launcher - runtimes (DLSS, FSR, XeSS, Streamline downloads)]] (all 12 downloads), [[larp-launcher - platform layer (Windows)]], [[larp-launcher - platform layer (Linux)]]. Read in full: 12,157 lines across 44 files.

For the fork: if Overproof changes the bundled shaders, `SHADER_PACK_SHA256` (`pcsetup.rs:35`) must be regenerated or every System tab reports the shader pack as damaged.

1. An 8 GB preset with card budget, kept mips and textures one level down (today 8 GB gets default textures, `pcsetup.rs:392`).
2. Pass the MFG-Unlocker only when frame generation is on (today whenever Streamline is installed, `environment.rs:331-343`).
3. A System-tab row for RTX 20 cards suggesting RR off and frame generation off at low fps.
4. Honour or remove the saved `launch.rt` setting (`LARP_RT=hardware` is always sent, `environment.rs:356`).
5. Make the launcher cheaper while playing: it writes each log line to launcher.log one at a time and sends it to the window (`output.rs:52-65`); `LARP_LOG=info` can't be changed.

## Shader emit core and per-shader fixes (larp-shader)
Notes: [[larp-shader - emit (translation entry and form selection)]], [[larp-shader - emit bitcode (DXIL module writer)]], [[larp-shader - emit bitcode loops and lane pairs]], [[larp-shader - emit container and validator]], [[larp-shader - emit wave analyses (alike and made)]], [[larp-shader - emit binding planner (abi)]], [[larp-shader - emit by_hash (per-shader fixes)]], [[larp-shader - emit by_hash code replacements (code.rs)]]. Read in full: 15,719 lines across 31 files.

Finding: comments disagree about tiled shadows. `stripped_gone.rs:48-54` says lane pairs caused dark blocks on foliage, fences and clothes; `whole.rs:17-38` still forces them on 12 of those programs; `LARP_PAIRED_SHADOWS=0` only turns off 2. Stale comment: `stripped_gone.rs:12` says 4,096, the limit is 2^20.

1. Make all 12 tiled-shadow lane-pair rules switchable to compare dark blocks against staircase shadows.
2. Save the winning translation form per shader hash in the cache to skip the `choose_form` retry ladder (less first-run stutter).
3. Use `lds_meetings` counts to find the heaviest wave64 compute shaders and add rules for them.
4. Tune `PROFILES` for this GPU through `LARP_SHADER_PROFILES` (current ones came from another fork's hardware).
5. Narrow the strict-IEEE cone (`bitcode.rs:1150-1161`) so less float math loses fast-math.

## Title memory, pager, regions, copy-back, resources (larp-gpu)
Notes: [[larp-gpu - pager (streamed memory allocator)]], [[larp-gpu - regions (title reservations and GPU-owned memory)]], [[larp-gpu - memory (title memory by address for ray-tracing shaders)]], [[larp-gpu - bufobj (uploaded buffer objects)]], [[larp-gpu - copyback (GPU-written data the CPU reads)]], [[larp-gpu - copystat (diagnostic copy and frame statistics)]], [[larp-gpu - safecopy (fast reads of title memory)]], [[larp-gpu - pieces (streamed buffers on the card)]], [[larp-gpu - resource (heaps, resources, host textures)]]. Read in full: 18,391 lines across 15 files.

Side finding: in normal builds `shadow.rs:3800` and `3811` still call `regions::why`, taking a lock and scanning every reservation for counters only diagnostics builds print.

1. Free placed-view host textures: once made they're never released (`resource.rs:3139`; freed only at `resource.rs:2622`). Freeing unshown ones should ease 96% VRAM.
2. Keep the 16 MiB ray-tracing address directory on the card; without Resizable BAR (likely on a 2070) every pointer step of a ray-traced lighting shader reads it over PCIe 3.0 (`memory.rs:188`).
3. Write back only memory shaders actually changed: today every recently used copy is declared GPU-written and compared whole (`memory.rs:36-38`, `692`).
4. `LARP_ARENA_KEEP` can only lower the warm pool (`pager.rs:169`); make the automatic one-third-of-VRAM category budget (`pager.rs:433`) a user setting.
5. Create depth twins on first use (`resource.rs:1585`), pre-create host textures on a worker, move driver calls out from under global locks (`pieces.rs:668-725`, `resource.rs:1631`, `pager.rs:1054`).

## Overlay, advisor, barriers, watch, capture, device and misc (larp-gpu)
Notes: [[larp-gpu - crate overview]], [[larp-gpu - overlay (panel drawing, F10 menu, themes)]], [[larp-gpu - overlay perf (F9 performance panel)]], [[larp-gpu - overlay advisor (Limiter, Perf Alerts, F11)]], [[larp-gpu - barriers (GPU sync and texture layouts)]], [[larp-gpu - watch (title memory write tracking)]], [[larp-gpu - capture (frame dump)]], [[larp-gpu - device, DXGI and console objects]], [[larp-gpu - query heaps (occlusion queries)]], [[larp-gpu - render options, perf flags, culling chain and present planes]], [[larp-gpu - diagnostics helpers (askwhy, constcheck, pickwatch, shows, skinstat)]], [[larp-gpu - v0.7.2 cache compatibility test]]. Read in full: 19,682 lines across 26 files.

Finding: the off-thread resource "reaper" only runs with opt-in `LARP_OPT_RELEASE_HELD=1`; worth testing.

1. Afterburner-style F9 stat picker: a per-stat checklist in F10 and a one-line bar mode; `Sampler::panel` already builds each row separately (small effort).
2. Fix the advisor: when GPU-bound it suggests turning frame generation on, which smears at 15-25 fps; suggest it only above about 40 base fps with spare VRAM, otherwise name RR or a lower DLSS mode.
3. Real GPU frame time and VRAM in Simple mode; "GPU busy" only measures queued time and the advisor labels anything under 85% as "CPU". Needs timestamp queries, which the layer doesn't have yet.
4. Test `VODKA_SCOPED_BARRIERS=1` and make it the default if stable.
5. Report the monitor's real modes (the game is told 4K 60 Hz always) and check format support on the actual GPU.

## Draws, water, passes, root signatures (larp-gpu)
Notes: [[larp-gpu - draw (overview)]] (maps every draw.rs range), 10 draw.rs notes (state and shadow lookup; promoted stage cache; descriptor walk bookkeeping; root arguments and replay; bind; dispatch; promoted views and bundles; descriptor table building; draw calls and indirect; tests), [[larp-gpu - draw water (full-resolution water reflection resolve)]], [[larp-gpu - passes (render pass end counter)]], [[larp-gpu - passrec (pass recorder)]], [[larp-gpu - root signature and samplers]]. Read in full: draw.rs 14,430 plus 4,017 lines in 8 more files.

Bug: `passes.rs:458` steps render target handles by 1 instead of the descriptor size (diagnostics counts only). Warning: the pass recorder's default 2 GiB video memory ring is too big for 8 GB; set `LARP_RECORD_RING_MB=256` before using it.

1. **Pop-in from pipeline compiles:** draws are dropped while their pipeline compiles (`draw.rs:5224-5240`); compile dropped draws' pipelines first or draw a fallback.
2. A second thread waits on the heap pass lock (`draw.rs:6345`) and the pass over-uploads buffers (`draw.rs:6544-6554`); `try_lock` and per-view ranges.
3. Address, stage and vertex/index caches are cleared by any descriptor change and every frame; per-entry stamps would keep them warm.
4. Reuse on-card constant copies within a list; cap unaligned root constant copies at the engine's size, not 64 KiB (`draw.rs:3833`).
5. Batch per-draw rectangle expansion passes and create command signatures up front.

## Loader, build scripts, Linux, CI, docs
Notes: [[larp-loader - loading pipeline (prepare, map, bind, start)]], [[larp-loader - crash reporter and AMD instruction fallbacks]], [[larp-loader - console CPU instruction emulation (clzero, clwb, SSE4a)]], [[larp-loader - code patching (detours, call hooks, data moves)]], [[larp-loader - render-state replay for added recording threads]], [[larp-loader - title-specific fixes (parachute, R2 notch, PS5 rumble)]], [[larp-loader - diagnostics (stack dumps, TLS write watch)]], [[scripts - release packaging, installer, runtimes and checks]], [[scripts - GPU replay and visual comparison tools]], [[docs - replay, frame warp and visual regression guides]], [[linux - Proton and Wine launcher scripts and packaging]], [[repo - GitHub automation and workspace config]], [[build - how to build and release Overproof]]. Read in full: 13,070 lines (loader 7,621, scripts 3,080, linux 1,445, .github 493, root config 148, docs 283); one unreferenced PNG listed.

Build blockers on the owner's PC: the overproof folder is not a git repository, so `build-release.ps1` fails at its first step; `verify-release-gate.ps1` requires every path on drive F: and rejects added lines that name the game title.

1. Fix the build scripts so the owner can build and test (git repo, drop the F: requirement).
2. Use the GPU replay and visual-regression tools to A/B cheaper settings and see what each costs visually.
3. Cap extra recording threads to the CPU's cores: each slot repeats the game's render-state calls once more (`replay.rs:91-119`).
4. Remove the global lock taken twice per hooked call (`after.rs:39,44`).
5. Rate-limit first-chance crash reports (`crash.rs:430-433`).

The console instruction emulation should never run on the 5600G (native instructions); its absence in launcher.log confirms it.

## Settings, F10 menu, mouselook, native actions, vehicle, world tweaks (larp-hle)
Notes: [[larp-hle - crate overview]], [[larp-hle - settings (settings.ini and how values reach the game)]] (every setting: live, frame reset or next start), [[larp-hle - F10 settings menu]], [[larp-hle - mouselook (1to1 mouse aiming, map and menu mouse)]], [[larp-hle - native actions (PC controls and minigame detection)]], [[larp-hle - vehicle (seat detection, camera auto-center, cinematic camera)]], [[larp-hle - world tweaks (first person, crowd and traffic, rain height)]], [[larp-hle - spatial audio fallback]]. Read in full: 11,630 lines across 16 files.

1. The game's UI layer is forced to 3840x2160 at every output except 4K (`settings.rs:1187-1195`): wastes video memory (roughly 66-100 MB, unsure) and draws the HUD at 4K every frame at 1080p.
2. A one-press low-end preset in F10.
3. More frame-rate caps (25, 35, 45, 50, uncapped); F10 only offers 20, 30, 40, 60.
4. Saving settings.ini flushes to disk on the input thread while holding a lock game threads also take; move it to a background thread.
5. Mouse movement during a freeze of 250 ms or more is thrown away (`mouselook.rs:59,129`); clamp it instead. The native-actions hook scans the whole input table every frame under the game's lock; cache it.

## Shader optimizer (larp-shader bitcode opt)
Notes (each `larp-shader - bitcode opt (<topic>)`): overview and pass pipeline; sinking, rematerialization and register pressure; barriers, guarded selects and branch facts; integer ranges and idiom folding; simplify peephole rules; memory reads, descriptors and raw-load coalescing; merge, CSE and control-flow cleanup; pressure relief, wide loads and stage inputs; late rewrites, loop hoisting and wave uniformity; tests. Read in full: opt.rs 19,308, guarded.rs 718, amd_branches.rs 339.

Possible bugs (low-medium): `narrow_barrier_modes` may drop UAV fences still needed; `rewrite_interval_scan_loops` empties the old loop without checking for stores (`opt.rs:12807`); `fuse_same_cond_diamonds` may hoist an `xor` above its operands. Doc mismatches: `LARP_PIXEL_WAVE_SKIP` never enables pixel wave-vote skipping; two comments say `no` turns a switch off but it doesn't; `LARP_ADA_FEEDBACK` only checks for NVIDIA, not the generation.

1. Turn on the uniform skip-expensive-work gates (guarded.rs) for pixel shaders by default; pixel work is most GPU time at 1080p and today gets no gates.
2. Make the automatic profile choice aware of Turing's register limits (fewer threads in flight above 64 registers); measure per shader on a Turing card.
3. Extend the wave32 interval-scan rewrite beyond its one 176-byte record layout to other light, decal and probe loops.
4. Prove more buffer reads safe to merge into 4-dword loads (`raw_chunk_cannot_wrap`, `coalesce_raw_reads`).
5. Cut compile hitches: cache dominator trees and analyses across up to 6 main-loop rounds; make in-block sinking linear instead of quadratic.

## Host submission and presents (larp-gpu host.rs)
Notes: [[larp-gpu - host (submission and presents)]] (map of 14 notes over host.rs 1-19951: core state and copy queue; device start-up and failure; host list fields and depth twins; card-memory copies and compare; submission, flights and the relay; relay thread and landing; lists and uploads before a submission; submit, queue order and crash data; HostList recording; refresh batch and host buffers; presenting, frame meter and hitches; window, display mode and video memory; tests), plus [[larp-gpu - sendprep - submission timing]]. Read in full: host.rs 19,951 plus 1,717 lines in 6 more files.

1. Act on the video memory budget: past about 90%, shrink the spare pools (64 + 32 + 64 MiB), lower `LATE_MOST`, trim idle copies sooner, keep distant textures at lower detail. Today the budget is only logged (`host.rs:17013`).
2. Move texture and mip uploads from the graphics queue to the idle copy engine; should cut pop-in while driving.
3. Frame generation off by default or a warning below about 40 base fps.
4. Make RR wait only for the compute work that writes what it reads, not every compute flight (`host.rs:11348`), so async compute overlaps.
5. Remove the full CPU-GPU wait the idle sweep forces about every 5 s; cap parallel refresh threads on 6-core CPUs.

## Shader lowering (larp-shader lower.rs)
Notes: [[larp-shader - lower 01 (overview, entry and retry loop)]] (hub, with a table of what is slow on an RTX 2070), then lower 02 to lower 13: lane, wave and LDS analysis; host switches and modes; setup and run loop; inputs, user data and addresses; operands and float helpers; cross-lane, guards and LDS; instruction dispatch and scalar ALU; descriptors, constant buffers and binding promotion; vector ALU, 16-bit, 64-bit and compares; interpolation, images and buffers; exports, control flow and phis; helpers and tests. Read in full: lower.rs 19,945, join_tests.rs 166, translation_tests.rs 367.

Finding to check: pixel-shader loops are cut at 128 iterations in practice (256 vertex/mesh, 4,096 compute; `lower.rs:18113-18118`), not 2^20; effects with long loops may quietly lose pixels.

1. Native half precision instead of widening to 32-bit plus about 20 integer ops of exact rounding per result (`v_*_f16`, `v_pk_*`, 16-bit texture results).
2. Fuse `v_mad_f32`/`v_mac_f32` in pixel and compute shaders (split today only to keep vertex positions bit-identical).
3. Fewer half-wave barriers for 64-lane compute shaders run as two 32-lane warps; log barriers per shader.
4. `LARP_HOST_FLOAT=7` on NVIDIA after an image check; drop NaN and -0 fixes where operands are proven finite (4-11 ops per min/max/clamp/multiply).
5. Promote more constant buffers to direct slots (NVIDIA's fast constant cache); hoist per-block table lookups; raise the loop cap where shaders legitimately hit it.

## Replacement shaders (shaders/)
Notes: [[shaders - how replacement shaders work]], [[shaders - catalogue of every replacement]] (all 113 .hlsl files, one row each) with parts: [[shaders - catalogue 1 (sun and directional shadows)]], [[shaders - catalogue 2 (local light shadows and shadow atlas)]], [[shaders - catalogue 3 (global illumination, reflections and probes)]], [[shaders - catalogue 4 (volumetrics, water, decals, post and utility)]], [[shaders - catalogue 5 (retired and disabled)]]. See also [[Shader group 0 report (raw)]].

On the owner's PC: 94 active, 14 compiled but skipped by `retired_shaders.rs`, 4 disabled, the face-rig shader only on AMD under Wine. READMEs, 7 .hlsli files, every sidecar and `shader_replace.rs` read in full; every .hlsl under 2,000 lines read in full; larger ones read at header, entry, ray-query sites and end.

Bugs: `4e816e1ef600ddcf` (local-light shadows) combines only half of each tile; `7c649c422f6208e4` (final tonemap) is active but reads constants the same way as the 13 shaders retired for the NVIDIA USER_ZERO bug.

1. A low-end cap on alpha-tested candidates per shadow ray (65,534 today, `trace_shadow_rays.hlsli:645` and the RTShadowTrace32 family).
2. Stop "force non-opaque" GI and probe rays sending every triangle to shader code (opaque queries or host-marked opaque geometry).
3. Cheaper alpha tests: coarser mip, far casters treated as opaque.
4. A shadow-quality option mapping full-rate variants to the 1/4 or 1/8 rays-per-pixel code (check pair by pair).
5. Merge the 20 near-copy RTShadowTrace32 files (8,000-40,000 lines each) into shared includes: less register pressure, faster compiles.

## Gap fill: finals, launcher guides, D3D12MA licence
Notes: [[larp-gpu - finals (copy-once title memory ranges)]] (finals.rs 1641, read in full; alias `larp-gpu - finals`), [[larp-launcher - user guides (Linux, quick play, saves)]] (LINUX.md, QUICK-PLAY.md, SAVES.md); LICENSE.txt and NOTICES.txt (MIT) added to the d3d12ma note. Coverage is now complete: every one of the 539 backend files is in a note.

1. An off switch for finals and a cheap sampled check in normal builds (corruption is only detectable in diagnostics builds).
2. Fewer allocations in `finals::refresh`, which runs for each buffer on every submission.
3. Finer address bounds so most streamed-memory checks skip the lock.
