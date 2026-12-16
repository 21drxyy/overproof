---
crate: larp (apps/larp)
files:
  - apps/larp/src/hooks.rs (3327 lines)
lines: 3327
tags: [audit, audit/apps-larp, topic/hooks, topic/memory, topic/streaming, topic/upscaler, topic/settings, topic/frame-pacing]
aliases: [hooks.rs, game hooks, title hooks, detours, fence wait, WaitOnAddress, LARP_OPT_FENCE_WAIT, LARP_TITLE_WATCHDOG, lock-retry, constant buffer alignment, write-combined heap, alias pool, back-buffer budget, range allocator, stream pager, streamed chunks, readback, render phases, pipeline wait at start, Reflex hooks, global tables, descriptor tables, write-combined heap events, upscaler pick, FSR render size, frame generation camera, bvh memory, view pool free, texture detail, stream band, settings hooks, rain height range, aim vignette, first person, turn limit, LARP_TURN_LIMIT, mip counts, LARP_ADAPTIVE_MIP_LIMITS, video planes, Bink, speech, population density, crowd density, traffic density]
---
# Hooks placed in the game's code before it starts

**In one paragraph:** A *hook* is a small change to the game's machine code made before the game runs. There are three kinds here: a **detour** (the start of a game function is redirected to our function, which can call the original), a **patch** (a few bytes are replaced after checking they are what we expect) and a **replacement** (the whole function is ours). Every hook looks up the addresses for this exact game build in the table `larp_game::hooks` (found by the exe's hash) and checks the bytes before writing, so an unknown build is left untouched. This file holds about 30 such hooks: some fix bugs (fence waits, allocator races, back-buffer sizes), some connect the game to the graphics layer (memory streaming, descriptor tables, upscaler), some add features (texture detail, first person, crowd/traffic sliders).

## At a glance
| | |
|---|---|
| Job | Every individual game-code hook except subrender, pieces, mips, weather, rain, copyback, heap events |
| Runs on | Install: main thread before the game starts (`run.rs:283-325`). The hooked functions then run on whatever game thread calls them: render thread, recording threads, streaming threads, camera thread |
| Hot path? | **Yes for several**: fence wait, global table binds, descriptor table fills, write-combined heap events, stream band (per texture), mip eligibility, render phase invoke. Others run once or rarely |
| Depends on | [[larp-game - hooks]] (addresses), [[larp-loader - detours]] (`detour`, `patch`, `replace`, `call_site`, `near_data`), [[larp-hle - settings]], [[larp-gpu - pager]], [[larp-gpu - wcheap]], [[larp-gpu - tablefill]], [[larp-gpu - dlss]], [[larp-gpu - reflex]], [[larp-gpu - bvh]] |
| Used by | `run.rs:283-325` ([[apps-larp - how vodka.exe starts and runs the game]]); `resource_at`, `lock_at`, `title_tls_block` are also used by other apps-larp modules (`pub(crate)`) |

## How it works — each hook, in the order `run.rs` places it

### Fence wait: sleeping properly while waiting for the GPU (`hooks.rs:8-55`, `230-328`)
**What:** the game waits for the GPU to reach a "fence" value (a counter the GPU bumps when work finishes). `fence_wait` (`hooks.rs:26-55`) detours the game's wait function to `fence_wait_detour` (`hooks.rs:245-328`) unless `LARP_OPT_FENCE_WAIT=0` (`hooks.rs:17-22`).
**How:** only the common case (no context, default compare function, `hooks.rs:258-260`) is handled; others call the original. It reads the fence's 64-bit value through the object's address method (vtable slot 12, `hooks.rs:261-267`), returns at once if reached (`FAST_HITS`), spins 64 times (`SPIN_HITS`, `hooks.rs:281-291`), then sleeps with `WaitOnAddress` with a **25 ms safety timeout** (`FENCE_WAIT_TIMEOUT_MS`, `hooks.rs:236-239`) — the layer wakes waiters immediately with `WakeByAddressAll` when it signals. `u64::MAX` (device lost) falls back to the original. "Reached" uses wrapping arithmetic (`fence_reached`, `hooks.rs:241-243`). Counters are logged at the 1st, every power of two from 64, and every 4096th wake (`hooks.rs:309-321`).
**Why it matters:** fewer CPU cycles burnt spinning and no 1 ms timer wake-ups on every GPU-bound frame; on a 6-core GPU-limited PC that frees CPU for other threads.

### Watchdog lock retry (opt-in) (`hooks.rs:57-187`)
`LARP_TITLE_WATCHDOG=lock-retry` (retail 1.0.2.1 only) redirects one call at `+0xA7C3EE` to the game's semaphore helper `+0x6180`. If the same thread fails the same wait 1024 times in a row with an unchanged snapshot, it sleeps 1 ms once per 1024 tries and logs once (`Retries::pause`, `hooks.rs:107-124`; `wait`, `hooks.rs:126-151`). Stops a spinning thread from burning a whole core until the game's watchdog fires (issue #1889). Cannot fix the underlying missing unlock. Tests: `hooks.rs:153-186`.

### Spatial audio fallback and audio mix unlock (`hooks.rs:189-228`)
- `spatial_audio_init` hooks the game's spatial audio endpoint set-up to log COM failures and fall back to a working spatial endpoint (`larp_hle::spatial_fallback`).
- `audio_mix_unlock` patches a branch so the stream manager's lock is released even when the mixer has no output (`hooks.rs:217-228`).

### Constant buffer uploads on 256 bytes (`hooks.rs:330-363`)
Patches each listed `mov r8d, 10h` to `mov r8d, 100h` (`hooks.rs:349-351`): the game's transient constant buffers are then 256-byte aligned, so the layer can bind them in place instead of copying each into scratch memory (D3D12 constant buffer views need 256-byte alignment). Without the table: `tables' constant views are copied`. **Saves a copy per constant buffer view.**

### Capacities: write-combined heap, alias pool, back buffers (`hooks.rs:365-653`)
- **Write-combined heap** (CPU memory the GPU reads, written in big streaming writes): the game's size is patched to `0xF000_0000` (3.75 GiB, the largest its u32 offsets allow, `hooks.rs:368`, `hooks.rs:474-490`). It is only an address *reservation*; pages are committed as the game allocates, via detours of `xmem_extheap_alloc_vfn` / `free_vfn` (`wc_heap_alloc`, `wc_heap_free`, `install_wc_demand`, `hooks.rs:380-466`, `larp_hle::wcdemand`).
- **Alias pool** (memory the game shares between render targets that are not alive at the same time): `0x8000` pages = 2 GiB (`hooks.rs:371`). Its page table in the image only has room for 1 GiB, so it is moved to memory near the image and the four instructions that use it are re-aimed — all four or none (`hooks.rs:492-529`). The pool's pages are never committed; its targets live on the card only (`hooks.rs:405-409`). Reason: at PC render sizes the console sizes did not fit (the comment quotes 811 and 1293 MiB wanted of 710, `hooks.rs:402-404`).
- **Back-buffer budget**: the game carves all back buffers from one block and breaks if more than 2 MiB is left over, so the budget must be *exactly* the use rounded up to 2 MiB (`hooks.rs:559-573`). `backbuffer_budget_for` (`hooks.rs:613-625`) = two output buffers + two UI-plane buffers (none at exactly 3840x2160), each counted in 128x128 tiles of 64 KiB. At **1920x1080** this is `0x0520_0000` = **82 MiB** (test `hooks.rs:3266`), because below 4K the game draws a **4K UI plane**. Patched early if the size is known and listed, else on the first settings apply (`hooks.rs:574-595`). Only a full set of checked patches enables Series S DLAA (`larp_hle::dlss::render_pools_ready`, `hooks.rs:591-593`).
- With VI-Ultrawide applied (not hosted) and settled, Ultrawide owns these sizes instead (`hooks.rs:422-429`). See [[apps-larp - mods loader and ultrawide]].

### Range allocator lock (`hooks.rs:655-791`)
Ported fix for a race (#344): the game's slot-ensure function is detoured so it runs under the allocator's own owner-counted lock (`RangeAllocatorHook::ensure`, `hooks.rs:677-706`), and a compare is patched to reject a `-1` link in the free-node test. All four sites are byte-checked before either change (`hooks.rs:737-750`). Logs the allocator geometry once after unlocking. Test `hooks.rs:3195-3241`.

### Stream pager replaced (fatal if missing) (`hooks.rs:993-1259`)
The game's streaming pager (which hands out memory for streamed textures and meshes from two "windows") is **replaced** by the layer's allocator (`larp_hle::pager`). All five entry points are compared first, then replaced; a mismatch returns an error that stops the run (`hooks.rs:1214-1223`), and a failure *after* comparing panics because the pager would be half replaced (`hooks.rs:1254-1255`).
- `pager_init` (`hooks.rs:1021-1054`) reserves one arena (prereserved size if the game set one) in the 4 GiB..1 TiB range with XMem flag 0x21, publishes it as both windows, and reserves a same-sized range for "pieces" (never backed).
- `pager_alloc_map`, `pager_free_map`, `pager_span_encode` (returns 0: every read names its destination by address) (`hooks.rs:1056-1072`).
- `readback_dest` (`hooks.rs:1092-1189`) re-implements the game's readback destination sizing (row pitch on 256 bytes, block-compressed formats count rows of blocks), always copies into a heap block when the game wants a copy (CPU and GPU memory are separate on PC), and for textures the card writes, reads a block from `copyback` instead ([[apps-larp - copyback]]).
- The `--stream-budget` target is passed to `larp_hle::pager::install` (`hooks.rs:1233-1246`) along with the game's lock, used/budget/starved/peak/category globals.

### Streamed chunks become "final" (`hooks.rs:793-991`)
So the layer knows when streamed memory has stopped changing and can be copied to the GPU once: `xmem_pager_writeback_ranges_if_unaliased_q` is replaced by `chunks_placed` (marks the map's physical chunks final), `xmem_stream_free_single_chunk_q` and `xmem_resource_map_release_q` are detoured to un-final released chunks (`chunk_released`, `map_released`), and three vertex-copy fill functions mark their vertex buffer final after filling (`vertex_copy_filled`, `hooks.rs:887-920`). Releases are hooked before the placement (`hooks.rs:953-973`) so nothing stays final after release.

### Render phase invoke (`hooks.rs:1261-1325`)
Only placed with the Tracy profiler or `LARP_RECORD_PRIORITY` (`hooks.rs:1290-1293`). `phase_invoke` runs each render phase under `with_recording_priority` and, with Tracy, names a zone per phase (256 names leaked once, `hooks.rs:1311-1325`).

### Wait for all pipelines when render phases are created (`hooks.rs:1327-1364`)
`frame_render_phases_create` is detoured so, after the game's own wait for its pipeline jobs, the layer also waits for every host pipeline (PSO, the GPU's compiled shader + state bundle) it created (`wait_until_all_made`, `hooks.rs:1334-1342`). The world does not start until shaders are ready: **less first-run hitching**, longer loading screen. Also lets menu input work during start-up (`hooks.rs:1357-1360`).

### Reflex: simulation start and frame numbers (`hooks.rs:1366-1439`)
- `frame_game_state_ingame_tick_q` → `ingame_ticking`: `reflex::tick_begin` (where NVIDIA Reflex may sleep to cut latency) and `tick_end` around the game's simulation tick.
- `frame_post_frame_token` → `frame_token_posting`: the render thread's frame gets its number, and a pending upscaler change asks for the game's frame reset (`dlss::render_frame_begins`).

### Global tables: one rewrite per frame (`hooks.rs:1441-1543`)
The game rewrites a shared descriptor table on the first bind of a frame without a lock; the console reads it later so that was fine, but the layer reads it as each draw is recorded, so another recording thread could see a null entry for a frame (`hooks.rs:1465-1471`). `global_table_bound` (`hooks.rs:1472-1509`) lets the first thread rewrite under a global mutex (`try_lock`, then `lock` and a debug count when contended), others then find the "written" byte set and skip. Also takes `larp_hle::thin_drain()` during the rewrite when lists are deferred (`LARP_DEFER_LISTS`). Re-entrant per thread.

### Descriptor table fills (`hooks.rs:1545-1601`)
`descriptor_table_fill` (graphics) and `cctx_descriptor_table_fill_impl` (compute) are detoured to tell the layer what each transient table holds (`larp_hle::tablefill::filled`), and the game's persistent tables are registered. **Without them every draw that reads a transient table is dropped** (logged as `error`).

### Write-combined heap events (`hooks.rs:1603-1920`)
Tells the layer when CPU-written buffers are final so it can copy them to the GPU once: `gbuf_release_parts`, `tex_unlock`, `gbuf_ring_fill` (order matters, `hooks.rs:1809-1838`), the four "taken ring" makers, one "object ring" maker, and `gbuf_release` (which also ends a buffer's piece, `hooks.rs:1734-1743`). Diagnostics builds add a ring-lock watcher (`hooks.rs:1660-1709`, `1874-1900`). Helpers `resource_at` / `lock_at` decode the game's buffer and lock objects (`hooks.rs:1628-1658`).

### Upscaler: pick, render size, reset (`hooks.rs:1922-2168`)
- `upscaler_mode_picked` (`hooks.rs:1935-1951`): if the game picks its own upscaler (6) on a non-Series-S device and caps bit 0x40 is set and DLSS/FSR is answering, return FidelityFX (7) so the layer's upscaler is used; if it picks 7 (Series S FSR4) and nothing answers, return 6 (native TAAU) so unsupported FSR4 shaders do not fail.
- `fsr_render_size` (`hooks.rs:2048-2064`): after the game's function, overwrite width/height with `larp_hle::dlss::render_size(out_w, out_h)` — the render resolution comes from the layer's settings. Left alone when the game handles upscaling (test `hooks.rs:2066-2085`).
- `reset_sizes` (`hooks.rs:2031-2037`): at the game's frame reset, the settings' upscaler and scale are taken, so changes apply without restarting.
- `upscaler_mode` installs render size → pick → reset, in that order (`hooks.rs:2091-2147`); `upscaler_fallback` only the pick (`hooks.rs:2152-2168`).
- `camera_source` / `camera` (`hooks.rs:1953-2019`): give frame generation the game's camera matrix, near/far, FOV and aspect from the viewport record the current thread uses (read through the game's TLS block). `title_tls_block` (`hooks.rs:1964-1971`) explains why slot 0 of the TLS array is wrong for the game.

### Ray-tracing structure memory (`hooks.rs:2170-2240`)
`xmem_alloc_wc_256_or_break` and `xmem_free_bvh` detoured (both or neither) so BVH memory (bounding volume hierarchy, the ray-tracing acceleration structure) is a host GPU buffer. Only when both are placed does `run.rs` hook the builder imports ([[apps-larp - how vodka.exe starts and runs the game]]).

### Freed view slots held back (`hooks.rs:2242-2280`)
`desc_view_pool_free` is replaced by `view_pool_freed`: the slot is marked "no texture", held back from reuse until no in-flight command list can name it (`larp_hle::slotfree::defer`), then pushed back by the original. Prevents a reused slot showing the wrong texture for a frame.

### Texture detail: stream band choice (`hooks.rs:2282-2333`)
`tex_stream_band_from_thresholds` is **replaced** by `stream_band` (`hooks.rs:2298-2313`): it computes the game's band (3 = finest mip, one mip level per band, thresholds 4x apart in squared distance) and subtracts `larp_hle::cardmem::band_drop(band)` — the player's texture-detail setting or the video-memory pressure. Every streamed texture is then asked for k levels coarser at every distance (`hooks.rs:2287-2297`). **This is the main lever for fitting textures into 8 GB.** Without it: `the texture detail option does nothing`.

### Settings reach the game (`hooks.rs:2335-2498`)
- `frame_settings_mgr_apply` → `settings_applied`: the layer's settings (settings file, menu, `LARP_FRAME_RATE` cap...) are written into the game's 0x6F8-byte settings block just before the game applies it.
- `frame_settings_mgr_needs_update` → `settings_asked`: a change made while playing is pushed into the manager so it applies now; if this one fails, every change waits for the next start (`hooks.rs:2481-2484`).
- diagnostics: `frame_settings_mgr_update` counted.

### Rain height range (`hooks.rs:2382-2447`)
Copies the rain-collision height range together with the view it was drawn with, and makes the two reads of the height-map build use that copy, so the heights are not off for a frame when the range changes. Panics if the second call site cannot be changed after both were checked (`hooks.rs:2440-2444`).

### Aim/speed vignette removed (`hooks.rs:2500-2547`)
Unless the `aim_vignette` screen effect is kept, two `jne rel8` become `jmp rel8` so the darker vignette when aiming or moving fast is skipped (from Darner's vi_patch). Both checked first; the second failing restores the first.

### First person (`hooks.rs:2549-2637`)
The camera selector is detoured with a naked assembly wrapper that saves all argument registers, flags and xmm0-5 (`first_person_select`, `hooks.rs:2573-2611`) and calls `first_person_selecting`, which holds the view mode at first person when the `first_person` option (settings file, menu, F7) is on. On success the first-person FOV hook is installed ([[apps-larp - first-person FOV]]).

### Turn limit (`hooks.rs:2639-2661`)
Removes the game's limit on how far the camera can turn between two frames, which made motion vectors (per-pixel movement data the upscaler and frame generation use) far too short in fast turns. `LARP_TURN_LIMIT=1` keeps the limit. **Relevant to the owner's "grainy while turning" and "blocky edges while turning"**: short motion vectors make DLSS/RR reuse wrong history.

### Mip counts and adaptive mip limits (`hooks.rs:2663-2872`)
`tex_mip_request_eligible_q` is detoured when `LARP_ADAPTIVE_MIP_LIMITS=1` (or in diagnostics builds). With adaptive limits, a *copy* of the job's two request counters is scaled by `larp_gpu::frame::mip_limits::scale()` before the eligibility check, so the game admits more/fewer mip requests per job without touching its real job (`eligibility_job`, `hooks.rs:2721-2733`, test `hooks.rs:2735-2750`). Diagnostics builds also follow add-entry, lower-caps, expiry, handle release, record init and band set.

### Video planes (`hooks.rs:2874-2977`)
After the Bink video player writes back a decoded frame, each present plane is reported so it is uploaded whole into the host texture (`larp_hle::texevents::video_written`). Needs the pager windows from `streamed_final`.

### Speech logging (diagnostics, temporary) (`hooks.rs:2979-3099`)
Logs each speech line played (context, volume type, route, player, sound, owner) and when a speech prepare result changes — for a phone-audio bug.

### Population: crowd and traffic density sliders (`hooks.rs:3101-3193`)
Five density getters (ped desired scale, ped density, ped scenario density, vehicle density, parked vehicle density) are detoured to tiny naked stubs that call the original and multiply its float result (`xmm0`) by a live slider value (`pop_density_hook!`, `hooks.rs:3111-3128`). Groups are all-or-nothing: an incomplete group keeps that slider at 1.0 (`hooks.rs:3176-3191`). **Fewer peds and cars = less CPU (AI, animation) and less GPU (draws, shadows).**

## File by file
- **`apps/larp/src/hooks.rs`** — every hook above. Tests: watchdog wrapper forwards args and backs off only on no progress (`hooks.rs:153-186`); TAAU keeps the game's render size (`hooks.rs:2066-2085`); eligibility job copies only the two counters (`hooks.rs:2735-2750`); the range allocator lock spans the call (`hooks.rs:3195-3241`); back-buffer budgets match the game at every listed output, 16:10 and ultrawide, and only applied patches override (`hooks.rs:3243-3327`).

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `fence_wait`, `fence_wait_detour` | `hooks.rs:26`, `245` | WaitOnAddress fence wait |
| `watchdog_lock::install`, `wait` | `hooks.rs:76`, `126` | Opt-in lock retry backoff |
| `constant_uploads` | `hooks.rs:338` | 256-byte constant buffers |
| `capacities`, `enlarge_render_pools`, `backbuffer_budget_for` | `hooks.rs:415`, `470`, `613` | Heaps, alias pool, back-buffer block |
| `range_allocator` | `hooks.rs:728` | Allocator race fix |
| `stream_pager`, `pager_init`, `readback_dest` | `hooks.rs:1200`, `1021`, `1092` | Streaming pager replaced |
| `streamed_final` | `hooks.rs:926` | Streamed chunks final |
| `render_phases_create` | `hooks.rs:1348` | Wait for all PSOs before the world starts |
| `reflex` | `hooks.rs:1410` | Reflex markers / frame numbers |
| `global_tables`, `global_table_bound` | `hooks.rs:1523`, `1472` | One table rewrite per frame |
| `descriptor_tables` | `hooks.rs:1576` | Transient table contents |
| `wcheap_final` | `hooks.rs:1804` | Write-combined heap events |
| `upscaler_mode`, `upscaler_mode_picked`, `fsr_render_size`, `camera_source` | `hooks.rs:2091`, `1935`, `2048`, `2009` | Upscaler + frame-gen camera |
| `bvh_memory` | `hooks.rs:2206` | RT structure memory |
| `view_pool_free` | `hooks.rs:2265` | Deferred view slot reuse |
| `stream_band`, `stream_band_choice` | `hooks.rs:2298`, `2318` | Texture detail / memory pressure |
| `settings` | `hooks.rs:2455` | Settings apply + live changes |
| `aim_vignette`, `first_person`, `turn_limit`, `population` | `hooks.rs:2507`, `2617`, `2643`, `3148` | Feature hooks |
| `mip_counts`, `mip_eligible` | `hooks.rs:2819`, `2694` | Adaptive mip limits |
| `video_planes` | `hooks.rs:2938` | Bink planes |
| `resource_at`, `lock_at`, `title_tls_block` | `hooks.rs:1628`, `1647`, `1964` | Shared decoders (`pub(crate)`) |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `LARP_OPT_FENCE_WAIT` | on | `0/off/false/no` keeps the game's own fence wait | `hooks.rs:17-22` |
| `LARP_TITLE_WATCHDOG` | unset | `lock-retry` enables the lock backoff | `hooks.rs:77` |
| `LARP_TURN_LIMIT` | off | `1` keeps the game's turn clamp | `hooks.rs:2648` |
| `LARP_ADAPTIVE_MIP_LIMITS` | off | `1` enables adaptive mip request limits | `hooks.rs:2820` |
| `LARP_RECORD_PRIORITY` | off (read in larp-hle) | Places the render phase hook to raise recording priority | `hooks.rs:1290` |
| `LARP_DEFER_LISTS` | (read in larp-hle) | Global table rewrite also drains deferred lists | `hooks.rs:1499-1502` |
| `LARP_UPSCALER`, `LARP_FRAME_RATE` | (read elsewhere) | Upscaler on/off, frame cap reaching the game via the settings hook | `hooks.rs:2087-2090`, `2451-2453` |
| settings options `aim_vignette`, `first_person`, texture detail, `crowd_density`, `traffic_density` | game/menu | As described | `hooks.rs:2509`, `2614-2616`, `2315-2317`, `3146-3147` |
| `--stream-budget MB` | none | Streaming category target to the pager | `hooks.rs:1198-1199`, `1245` |
| Constants | — | `FENCE_WAIT_TIMEOUT_MS=25`, 64 spins, `WC_HEAP=0xF000_0000`, `ALIAS_PAGES=0x8000` (2 GiB), back buffers rounded to 2 MiB, watchdog `LIMIT=1024` | `hooks.rs:239`, `281`, `368`, `371`, `624`, `98` |

## Log messages
| Message | Meaning |
|---|---|
| `hook: installed title fence wait (WaitOnAddress)` / `hook: title fence wait counters` | Fence wait active; counters show fast/spin/wake/timeout/fallback counts. Many `timeouts` mean wake-ups are being missed |
| `watchdog: recursive lock retried 1024 times with unchanged semaphore` | A thread was spinning on a lock; backoff applied |
| `hook: none for this build (...)` | That feature is off for an unknown build. `(descriptor table fills)` is logged as **error**: draws will be dropped |
| `hook: back-buffer block of 0x... bytes for a WxH output, N of 2 budgets patched` | Back-buffer size set |
| `hook: alias pool not enlarged: ...` | Pool keeps console size; high resolutions may break |
| `hook: range allocator slot lock and free-node guard installed` / `hook: range allocator geometry` | Race fix in place |
| `global tables: a frame's first bind found another thread in one N times so far` (debug) | Contention on the global-table mutex |
| `pipelines: menu input enabled during startup, waiting at render phases` | The pipeline wait at start is active |
| `dlss not used: frame_upscaler_... not placed` | Upscaler hook failed |
| `hook: motion vectors follow the camera through fast turns` | Turn limit removed |
| `hook: adaptive mip limits enabled` / `unavailable` | `LARP_ADAPTIVE_MIP_LIMITS` result |
| `hook: crowd/traffic population hooks incomplete (...); crowd_density stays at 1.0` | Sliders inactive |
| `hook: aim and speed vignette left out (aim_vignette)` | Vignette removed |

## Performance
- **Fence wait** saves CPU on every GPU-bound frame (no spin-waits, no 1 ms timer wake-ups). Good for a GPU-limited 6-core PC.
- **Global table mutex** is a serialisation point for recording threads on the first bind of each block per frame; contention is counted in debug logs. Likely small, but with 6-8 recording threads it is one of the few global locks on the recording path.
- **Descriptor table fill** and **write-combined heap** detours run many times per frame; each is an extra function call plus a layer call.
- **Stream band** runs per streamed texture request; it is pure arithmetic plus `band_drop`. It is the main control of texture video memory, which matters at 96% VRAM use.
- **Constant buffer alignment** removes copies (CPU and GPU bandwidth).
- **Pipeline wait at render phase creation** moves shader compile time into the loading screen instead of gameplay (stutter reduction).
- **Back-buffer block at 1080p = 82 MiB**, mostly the 4K UI plane; whether that block is card memory on PC is **(unsure)** (the alias pool's targets are card-only, `hooks.rs:405-409`).
- The write-combined heap reservation is 3.75 GiB of address space, committed on demand — no cost unless used.

## Risks, bugs and oddities
1. **Two panics after checks** (`hooks.rs:1254-1255`, `hooks.rs:2440-2444`): if a replacement fails after the bytes compared fine (for example the relay page is out of reach), the program panics instead of running without the feature. Deliberate (half-placed hooks would be worse), but it crashes start-up. Confidence high.
2. **Population stubs do not forward stack arguments** (`hooks.rs:3115-3122`): they push flags and reserve 0x20 bytes, so a getter with more than 4 arguments would read wrong stack arguments. Fine if all five getters take ≤ 4 arguments **(unsure)**. Confidence low.
3. **Range allocator lock is not exception-safe**: if the game's function does not return normally, the unlock never runs (documented at `hooks.rs:673-676`). Confidence high that it is by design.
4. **Global table first-bind mutex** is process-wide (one `Mutex<()>` for all blocks, `hooks.rs:1448`): two threads binding *different* blocks for the first time in a frame also wait for each other. A per-block lock would avoid it. Confidence medium; impact small to medium with more recording threads.
5. **Descriptor table hook missing = draws dropped** silently except one error line (`hooks.rs:1577-1580`). An unknown build would render mostly nothing. Confidence high.
6. **Fence wait loops forever** if the fence never advances and is never `u64::MAX` (`hooks.rs:295-327`) — same as the game's own wait, but with no log. A "waited > N seconds" warning would help diagnose GPU hangs. Confidence medium.
7. **Render phase names** leak 512 small strings once (`hooks.rs:1321`). Harmless.

## How it could be improved
1. **[low-end] [pop-in]** Expose the texture band drop (`stream_band`) as a clear "texture quality for 8 GB" preset, and make memory-pressure drops prefer far textures first (today every streamed texture loses k levels at every distance, `hooks.rs:2287-2297`). Keeping the nearest textures sharp while dropping distant ones would reduce visible blur and might reduce pop-in. Impact high, effort medium.
2. **[low-end]** Measure and, if confirmed, shrink the 4K UI plane at 1080p (82 MiB back-buffer block, most of it the UI plane). The game decides the UI plane size (`larp_game::settings::ui_plane`); an option to lay the UI out at output size would save video memory and fill rate. Impact medium, effort large **(unsure feasibility)**.
3. **[stutter]** Replace the single global-table mutex with one lock per block index (`hooks.rs:1448`). Impact low-medium, effort small.
4. **[stability]** Add a "fence not reached after 5 s" warning with the fence address to `fence_wait_detour`. Impact medium for diagnosing hangs, effort small.
5. **[low-end]** Turn on `LARP_ADAPTIVE_MIP_LIMITS` by default for ≤ 8 GB cards after testing: it throttles mip requests to the frame budget, which should reduce streaming spikes. Impact medium, effort small (testing).
6. **[visual]** Keep `turn_limit` removal on (default) — it directly helps DLSS/RR history in fast turns, which is what the owner sees as grain/blockiness while turning. Document it in the launcher. Impact medium, effort small.
7. **[low-end]** A "low population" preset for weak CPUs using the existing crowd/traffic sliders. Impact medium on CPU-bound scenes, effort small.

## Related
- [[apps-larp - how vodka.exe starts and runs the game]]
- [[apps-larp - subrender (extra recording threads, LPT scheduler, lighting split)]]
- [[apps-larp - first-person FOV]], [[apps-larp - mods loader and ultrawide]], [[apps-larp - copyback]], [[apps-larp - pieces]], [[apps-larp - mips]]
- [[larp-game - hooks]], [[larp-loader - detours]], [[larp-hle - settings]], [[larp-hle - cardmem]], [[larp-gpu - pager]], [[larp-gpu - wcheap]], [[larp-gpu - tablefill]], [[larp-gpu - dlss]], [[larp-gpu - reflex]], [[larp-gpu - bvh]], [[larp-gpu - pipeline]]
