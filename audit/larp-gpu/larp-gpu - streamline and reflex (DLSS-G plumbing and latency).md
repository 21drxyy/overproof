---
crate: larp-gpu
files:
  - crates/larp-gpu/src/streamline.rs (1353 lines)
  - crates/larp-gpu/src/reflex.rs (562 lines)
lines: 1915
tags: [audit, audit/larp-gpu, topic/frame-generation, topic/latency, topic/nvidia]
aliases: [Streamline, sl.interposer.dll, NVIDIA Streamline, DLSS-G options, slDLSSGSetOptions, slDLSSGGetState, Reflex, NVIDIA Reflex, low latency mode, Reflex boost, reflex setting, LARP_REFLEX, LARP_STREAMLINE_DIR, LARP_SL_BUFFERS, LARP_MFG_UNLOCKER, MFG Unlocker, LARP_MFG_STREAMLINE_MOST, LARP_DLSS_INT8, LARP_DLSS_INT8_DIR, LARP_DLSS_INT8_FG, DLSS INT8, LARP_REFLEX_WITH_XEFG, latency markers, PCL markers, NVAPI, eWarnOutOfVRAM, DLSS-G vsync]
---
# Streamline (DLSS-G plumbing) and Reflex (latency markers and sleep)

**In one paragraph:** NVIDIA's DLSS frame generation is only available through NVIDIA's Streamline SDK, which also insists on NVIDIA Reflex. `streamline.rs` loads Streamline from the `streamline` folder, checks its signature, turns it on for the game's D3D12 device, makes the swap chain through Streamline (so Streamline can insert generated frames into presents), and wraps the handful of Streamline calls the layer uses: frame tokens, camera constants, resource tags, DLSS-G on/off/count and state, Reflex mode, sleep and markers. It also loads two optional third-party DLLs: the **MFG Unlocker** (which lets non-RTX-40/50 cards run DLSS-G with more frames) and the **DLSS INT8** package. `reflex.rs` is Reflex itself: since a console game has no Reflex, the layer invents frame numbers at the game's tick, sleeps there as the driver asks, and marks simulation, submission and present times so the driver (or Streamline) can keep the GPU queue short and pace DLSS-G.

## At a glance
| | |
|---|---|
| Job | Load and drive Streamline; give the driver Reflex sleep and latency markers with frame numbers that follow a frame from tick to present |
| Runs on | Startup (load), game update thread (Reflex sleep + simulation markers each tick), render thread (`frame_posted`), submit/present thread (submit/present markers, all Streamline per-frame calls) |
| Hot path? | Yes. Reflex sleep happens before every game tick; markers and Streamline calls on every present. All lock-free except one small mutex (`submitting`) |
| Depends on | NVIDIA driver (`nvapi64.dll`), Streamline DLLs, [[larp-gpu - host (submission and presents)]], [[larp-gpu - dlss]] (NGX paths, registry), [[larp-gpu - xess and xefg (Intel XeSS upscaling and frame generation)]] (pause when XeSS FG) |
| Used by | [[larp-gpu - dlssfg (frame generation and pacing)]], `host.rs` (swap chain, `host.rs:2518`, `host.rs:16615`), `queue.rs` (present markers `queue.rs:1211-1213`), game hooks (tick), [[larp-gpu - nvprofile and aftermath (NVIDIA driver profile and crash dumps)]] (shares NVAPI) |

## How it works

### Streamline set-up (once, right after the device is made)
`init` (`crates/larp-gpu/src/streamline.rs:370-383`), called from `host.rs:2518`:
1. `load_mfg_unlocker` (`crates/larp-gpu/src/streamline.rs:388-416`): if `LARP_MFG_UNLOCKER` names a DLL, `LoadLibraryW` it for the whole run and set `MFG_UNLOCKER_LOADED`. Skipped when the DLSS INT8 package will provide frame generation, because the two crash together (`crates/larp-gpu/src/streamline.rs:392-397`, explained at `crates/larp-gpu/src/streamline.rs:445-451`). It is also called earlier at title startup.
2. `load_dlss_int8` (`crates/larp-gpu/src/streamline.rs:477-524`): if `LARP_DLSS_INT8` names a mode, find `dlssg_sm86.dll` and its backend in `LARP_DLSS_INT8_DIR` or `dlss-int8\` beside the exe, **write `dlssg_sm86.ini`** next to it (`crates/larp-gpu/src/streamline.rs:509-513`; contents from `dlss_int8_ini`, `crates/larp-gpu/src/streamline.rs:465-474`) and load it. Modes map to SR/RR presets (`dlss_int8_modes`, `crates/larp-gpu/src/streamline.rs:431-443`). `[General] Enabled` is the package's own FG; on by default when `LARP_MFG_UNLOCKER` is also set, overridable with `LARP_DLSS_INT8_FG` (`crates/larp-gpu/src/streamline.rs:452-458`).
3. `load` (`crates/larp-gpu/src/streamline.rs:593-759`):
   - folder: `LARP_STREAMLINE_DIR` or `streamline\` beside the exe (`crates/larp-gpu/src/streamline.rs:527-532`);
   - `sl.interposer.dll` must be **Authenticode-signed** (`verify_signature`, `crates/larp-gpu/src/streamline.rs:600`, `crates/larp-gpu/src/streamline.rs:763-904`; no UI, no revocation check);
   - on Windows (not Wine), the NGX model cache folder (registry `OTACachePath`, else `%ProgramData%\NVIDIA\NGX\models`) is checked: an access-denied error stops Streamline (it would crash the interposer), a missing folder is fine (`check_ngx_path`, `crates/larp-gpu/src/streamline.rs:558-573`, used at `:601-615`);
   - plugin folders: Streamline's own, then `LARP_DLSS_PATH` (so NGX finds `nvngx_dlss.dll`) (`crates/larp-gpu/src/streamline.rs:654-661`);
   - features loaded: DLSS-G, Reflex, PCL (latency markers) (`crates/larp-gpu/src/streamline.rs:662`);
   - flags: manual hooking (device and queues stay the system's, only factory/swap chain go through Streamline), no command-list state tracking, frame-based tagging, no debug text; no OTA updates (`crates/larp-gpu/src/streamline.rs:673-674`);
   - `slInit`, then `slIsFeatureSupported(DLSS-G)` on the device's adapter LUID. A failure gives a remedy text (`support_error`, `crates/larp-gpu/src/streamline.rs:579-591`): 2 update driver, 3 update Windows, 4 **enable hardware-accelerated GPU scheduling**, 6 no supported GPU, 7 selected GPU unsupported;
   - `slSetD3DDevice`, then look up each feature function; any failure shuts Streamline down again (`crates/larp-gpu/src/streamline.rs:753-757`).
4. The swap chain factory is upgraded to Streamline's proxy (`upgrade_factory`, `crates/larp-gpu/src/streamline.rs:908-921`), so `Present`, `GetBuffer`, `ResizeBuffers` and `GetCurrentBackBufferIndex` go through Streamline.
5. Swap chain buffers with Streamline: `buffers()` = 2 by default, `LARP_SL_BUFFERS` 2..8 (`crates/larp-gpu/src/streamline.rs:344-353`; used at `crates/larp-gpu/src/host.rs:15553-15559`).

Without Streamline (no files, wrong card, old driver, failed check), the log says "Streamline: not set up (...); no DLSS frame generation, Reflex is the driver's own, the swap chain the system's" (`crates/larp-gpu/src/streamline.rs:378-381`).

### Per frame Streamline calls
- **Frame token** (`token`, `crates/larp-gpu/src/streamline.rs:923-929`): the Reflex frame number, as `u32`, at least 1.
- **Constants** (`set_constants`, `crates/larp-gpu/src/streamline.rs:989-997`): `Constants` (`crates/larp-gpu/src/streamline.rs:184-247`) holds row-major matrices without jitter, jitter in render pixels, motion vector scale, camera axes, near/far/fov/aspect, flags. Unused fields default to "invalid" `f32::MAX`; `min_relative_linear_depth_object_separation = 40`.
- **Tags** (`tag`, `crates/larp-gpu/src/streamline.rs:1010-1065`): depth, motion vectors, optional HUD-less colour and optional distortion field (buffer type 50), each `eOnlyValidNow` (Streamline copies them on the list they are tagged on, `crates/larp-gpu/src/streamline.rs:81-83`).
- **DLSS-G options** (`dlssg`, `crates/larp-gpu/src/streamline.rs:1087-1148`): mode on/off and frames to generate, flag `eRetainResourcesWhenOff` (keeps DLSS-G's video memory while off so turning it back on does not stall). Only called when the (on, count) pair changes (`GIVEN`, `crates/larp-gpu/src/streamline.rs:1096-1099`). If Streamline refuses a count it **steps down** one at a time and remembers the highest accepted count as a hard ceiling (`STEPPED_DOWN_MAX`, `crates/larp-gpu/src/streamline.rs:1129-1144`). All other option fields are 0: no dynamic resolution, no explicit buffer formats, `queue_parallelism_mode = 0`, `dynamic_target_frame_rate = 0` (`crates/larp-gpu/src/streamline.rs:1103-1125`).
- **Result 39 counts as success** (`eWarnOutOfVRAM`, `crates/larp-gpu/src/streamline.rs:63-73`): on an 8 GB card past ~7 GB, DLSS-G keeps running instead of being killed every 90 presents by the watchdog.
- **Re-arm** (`dlssg_rearm`, `crates/larp-gpu/src/streamline.rs:1158-1166`): off now, on next present, never two `SetOptions` on one frame.
- **Resize** (`resizing`, `crates/larp-gpu/src/streamline.rs:1171-1177`): off before `ResizeBuffers`.
- **State** (`dlssg_state`, `crates/larp-gpu/src/streamline.rs:1195-1239`): status bits, frames actually presented, max. It also records whether **DLSS-G vsync** is supported (`VSYNC_SUPPORTED`, `crates/larp-gpu/src/streamline.rs:1225-1233`), which `host::present_params` uses: with `LARP_VSYNC=1` and DLSS-G vsync unsupported, presents fall back to `Present(0, 0)` (no vsync, no tearing) (`crates/larp-gpu/src/host.rs:15594-15612`).

### How vsync, Reflex and generated frames fit together
- Default (no `LARP_VSYNC`): every present is `Present(0, ALLOW_TEARING)` (`crates/larp-gpu/src/host.rs:15611`). With DLSS-G, Streamline presents the generated frames itself on a thread of its own and paces them; tearing may be visible on a fixed-refresh screen, while a G-SYNC/FreeSync screen follows the presents **(unsure whether the owner's 240 Hz screen has VRR)**.
- `LARP_VSYNC=1`: `Present(1, 0)` when Streamline says DLSS-G vsync is available; each generated frame then waits for a refresh. On a 240 Hz screen a refresh is 4.2 ms so this costs little latency.
- Reflex must be on for DLSS-G: if the user picked Reflex off, it is promoted to On while DLSS-G is wanted (`wanted_now`, `crates/larp-gpu/src/reflex.rs:207-211`). With Streamline set up, all Reflex calls go through Streamline (`crates/larp-gpu/src/reflex.rs:224-226`), and markers are sent even with the mode off (`crates/larp-gpu/src/reflex.rs:247-262`).
- DLSS-G uses the frame number on each present to match constants and tags to the present. A present without a number makes the layer pause DLSS-G for that present ([[larp-gpu - dlssfg (frame generation and pacing)]], `crates/larp-gpu/src/dlssfg.rs:1999-2007`).
- No frame cap: Reflex `frame_limit_us = 0` (`crates/larp-gpu/src/streamline.rs:956`) and NVAPI `minimum_interval_us = 0` (`crates/larp-gpu/src/reflex.rs:279`).

### Reflex: modes and where calls go
- Modes: Off, On, Boost (Boost also holds the GPU at its highest clock) (`crates/larp-gpu/src/reflex.rs:129-134`). Code default is **On** (`WANTED`, `crates/larp-gpu/src/reflex.rs:141`); the setting `reflex` with no value also maps to On (`crates/larp-hle/src/settings.rs:325-329`).
- Paused while Intel XeSS FG runs (it has its own XeLL latency library), unless `LARP_REFLEX_WITH_XEFG=1` (`crates/larp-gpu/src/reflex.rs:174-206`).
- A change of mode is given to the driver lazily by whichever game thread next ticks/submits/presents (`api`, `crates/larp-gpu/src/reflex.rs:216-228`; `give`, `crates/larp-gpu/src/reflex.rs:240-305`).
- Without Streamline: NVAPI (`nvapi64.dll`) is loaded and initialised once (`interface`, `crates/larp-gpu/src/reflex.rs:314-343`), only on an NVIDIA adapter (`crates/larp-gpu/src/reflex.rs:347-349`). `NvAPI_D3D_SetSleepMode` with `use_markers = 1`; status -3 means "the driver has none" (`crates/larp-gpu/src/reflex.rs:275-301`).

### Reflex: following one frame from tick to present
A frame's number is made on the update thread and must end up on a present made one or two ticks later by another thread. It travels through three hand-offs:
1. **Tick begin** (`tick_begin`, `crates/larp-gpu/src/reflex.rs:440-463`): new number, **sleep** as the driver/Streamline says (time measured and reported as a "Reflex" hitch, `crates/larp-gpu/src/reflex.rs:456`), then `SimulationStart`. **Tick end**: `SimulationEnd` (`crates/larp-gpu/src/reflex.rs:466-473`).
2. **Heaps flipped** (`frame_built`, `crates/larp-gpu/src/reflex.rs:478-485`): the tick's number waits in `BUILT` for the render thread. A number replaced before the render thread took it counts as "not begun".
3. **Render thread posts the frame token** (`frame_posted`, `crates/larp-gpu/src/reflex.rs:491-507`): the number joins a queue (max `POSTED = 4`, `crates/larp-gpu/src/reflex.rs:404`); a frame no tick built (loading screen) gets a fresh number.
4. **Submit thread origin event** (`submit_begin`, `crates/larp-gpu/src/reflex.rs:511-520`): takes the oldest number, `SubmitStart`.
5. **Present** (`present_begin` / `present_end`, `crates/larp-gpu/src/reflex.rs:524-542`; called around the present in `crates/larp-gpu/src/queue.rs:1211-1213`): `SubmitEnd`, `PresentStart`, publishes the number for DLSS-G (`PRESENTING`, `crates/larp-gpu/src/reflex.rs:530`), then `PresentEnd`.

Under Proton, dxvk-nvapi and vkd3d-proton have extra rules about numbering, which the single counter meets except at loading screen transitions (module docs, `crates/larp-gpu/src/reflex.rs:42-51`).

## File by file
**`crates/larp-gpu/src/streamline.rs`** (1353 lines): Streamline SDK 2.14.16 structures with size asserts (`crates/larp-gpu/src/streamline.rs:302-313`), loading, signature verification (also used by others through `verify_signed_by`, `crates/larp-gpu/src/streamline.rs:771-773`), MFG Unlocker and DLSS INT8 loaders, the per-frame wrappers, DLSS-G options/state/re-arm. Tests (`crates/larp-gpu/src/streamline.rs:1241-1353`): support error texts, NGX cache access check (denied vs missing), INT8 mode aliases, INT8 ini text, result 39 accepted, re-arm without Streamline returns None.

**`crates/larp-gpu/src/reflex.rs`** (562 lines): NVAPI structures and function ids, mode selection and pause rules, NVAPI loading (shared with `nvprofile.rs`), frame numbering across threads, markers, and a debug log line of counters. No tests.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `init` | `crates/larp-gpu/src/streamline.rs:370` | Loads Unlocker, INT8, Streamline |
| `load_mfg_unlocker` | `crates/larp-gpu/src/streamline.rs:388` | Loads `LARP_MFG_UNLOCKER` DLL |
| `mfg_unlocker_loaded` | `crates/larp-gpu/src/streamline.rs:426` | Makes DLSS offer 4x |
| `load_dlss_int8` | `crates/larp-gpu/src/streamline.rs:477` | Writes ini, loads INT8 package |
| `load` | `crates/larp-gpu/src/streamline.rs:593` | `slInit`, support check, functions |
| `verify` | `crates/larp-gpu/src/streamline.rs:775` | WinVerifyTrust signature (and signer) check |
| `upgrade_factory` | `crates/larp-gpu/src/streamline.rs:908` | Streamline proxy factory |
| `dlssg` | `crates/larp-gpu/src/streamline.rs:1087` | DLSS-G on/off/count with step-down |
| `dlssg_state` | `crates/larp-gpu/src/streamline.rs:1195` | Status, presented count, max, vsync support |
| `tag`, `set_constants` | `crates/larp-gpu/src/streamline.rs:1010`, `:989` | Per-frame inputs |
| `reflex::set` | `crates/larp-gpu/src/reflex.rs:147` | Settings entry |
| `wanted_now` | `crates/larp-gpu/src/reflex.rs:194` | XeSS pause, DLSS-G force-on |
| `tick_begin` | `crates/larp-gpu/src/reflex.rs:440` | Sleep + simulation start |
| `present_begin` | `crates/larp-gpu/src/reflex.rs:524` | Number for this present |
| `interface` | `crates/larp-gpu/src/reflex.rs:314` | Shared NVAPI loader |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `reflex` / `LARP_REFLEX` | on | off / on / boost | `crates/larp-hle/src/settings.rs:325`, `crates/larp-gpu/src/reflex.rs:147` |
| `LARP_STREAMLINE_DIR` | `streamline\` beside exe | Streamline folder | `crates/larp-gpu/src/streamline.rs:528` |
| `LARP_SL_BUFFERS` | 2 | Swap chain buffers with Streamline (2..8) | `crates/larp-gpu/src/streamline.rs:347` |
| `LARP_DLSS_PATH` | unset | Second Streamline plugin folder | `crates/larp-gpu/src/streamline.rs:654` |
| `LARP_MFG_UNLOCKER` | unset | Path of the MFG Unlocker DLL to load | `crates/larp-gpu/src/streamline.rs:391` |
| `LARP_MFG_STREAMLINE_MOST=1` | unset | Hold DLSS-G to Streamline's reported max despite the Unlocker | `crates/larp-gpu/src/streamline.rs:428` |
| `LARP_DLSS_INT8` | unset | off, auto-precision/auto-int8, auto-performance/auto-perf, m-int8, m-perf, l-int8, l-perf (and `preset-...` aliases) | `crates/larp-gpu/src/streamline.rs:480` |
| `LARP_DLSS_INT8_DIR` | `dlss-int8\` beside exe | INT8 package folder | `crates/larp-gpu/src/streamline.rs:489` |
| `LARP_DLSS_INT8_FG` | 1 if Unlocker set, else 0 | INT8 package's own FG | `crates/larp-gpu/src/streamline.rs:453` |
| `LARP_REFLEX_WITH_XEFG=1` | unset | Keep NVAPI Reflex with XeSS FG | `crates/larp-gpu/src/reflex.rs:176` |
| `LARP_VSYNC` | off | Present interval 1 (see above) | `crates/larp-gpu/src/host.rs:15584` |
| `SDK_VERSION` | 2.14.16 | Streamline headers version | `crates/larp-gpu/src/streamline.rs:48` |
| `POSTED` | 4 | Max frame numbers waiting for the submit thread | `crates/larp-gpu/src/reflex.rs:404` |
| Reflex frame limit / min interval | 0 / 0 | No frame cap | `crates/larp-gpu/src/streamline.rs:956`, `crates/larp-gpu/src/reflex.rs:279` |

## Log messages
- `Streamline: on; DLSS frame generation and Reflex go through it, the swap chain is its proxy` / `Streamline: not set up (<why>) ...` (`crates/larp-gpu/src/streamline.rs:375-381`).
- `slIsFeatureSupported result N - <remedy>` inside the not-set-up reason (`crates/larp-gpu/src/streamline.rs:590`). Result 4: turn on hardware-accelerated GPU scheduling.
- `cannot access the NVIDIA NGX model cache (...)` (`crates/larp-gpu/src/streamline.rs:567`).
- `... is not validly signed (WinVerifyTrust 0x...)` (`crates/larp-gpu/src/streamline.rs:891`).
- `MFG Unlocker: DLL loaded` / `could not load the DLL` / `not loaded; DLSS INT8 provides frame generation ...` (`crates/larp-gpu/src/streamline.rs:393-413`).
- `DLSS INT8: DLL loaded` / `install the DLSS INT8 runtime package ...` / `unrecognized LARP_DLSS_INT8 mode` (`crates/larp-gpu/src/streamline.rs:485-521`).
- `Streamline: <msg>` forwarded from Streamline's own log at warn/error/debug (`crates/larp-gpu/src/streamline.rs:539-551`).
- `Streamline: <call> did not succeed (sl_result.h; said once per result)` (`crates/larp-gpu/src/streamline.rs:945`).
- `Streamline: stepped DLSS-G generated frame count down to what this card supports` (`crates/larp-gpu/src/streamline.rs:1131-1135`).
- `Streamline: slDLSSGGetState returned eWarnOutOfVRAM (39); keeping DLSS-G active ...` with `estimated_vram_mb` (`crates/larp-gpu/src/streamline.rs:1217-1222`). **Seeing this on the owner's PC means DLSS-G is running out of video memory.**
- `Streamline: DLSS-G VSync support reported` (`crates/larp-gpu/src/streamline.rs:1228-1232`).
- `Streamline: slUpgradeInterface refused the factory ...` (`crates/larp-gpu/src/streamline.rs:917`).
- `Reflex: through Streamline; the update thread sleeps ...` / `Reflex: Streamline refused the mode; no sleep and no markers` (`crates/larp-gpu/src/reflex.rs:252-257`).
- `Reflex: low latency mode on ...` / `off` / `not available: <why>` / `NvAPI_D3D_SetSleepMode refused ...` (`crates/larp-gpu/src/reflex.rs:269-298`).
- `Reflex: paused while XeSS frame generation uses Intel XeLL ...` (`crates/larp-gpu/src/reflex.rs:200-202`).
- Debug: `Reflex since the last line: N sleeps before a game tick, X ms on average, the longest Y ms; ...` (`crates/larp-gpu/src/reflex.rs:551-561`). The average sleep tells how long the CPU waits for the GPU: large values mean GPU-limited.

## Performance
- Reflex sleep blocks the game update thread on purpose; on a GPU-limited PC it is where the CPU waits instead of queueing more frames, lowering latency without lowering fps. Measured per tick and fed to the hitch meter (`crates/larp-gpu/src/reflex.rs:445-460`).
- Boost keeps the GPU at max clock: more power and heat, small benefit when already GPU-limited (general knowledge).
- Streamline per-frame calls are cheap CPU calls; the tag copies (`eOnlyValidNow`) cost GPU copies inside Streamline.
- `RETAIN_RESOURCES_WHEN_OFF` keeps DLSS-G video memory allocated after FG is switched off in the menu (`crates/larp-gpu/src/streamline.rs:1107`). On an 8 GB card at 96% this matters.
- Two swap chain buffers by default with Streamline (`crates/larp-gpu/src/streamline.rs:351`); fewer buffers lower latency but leave less slack for uneven frames.

## Risks, bugs and oddities
1. **Out-of-memory warning is ignored on purpose** (`crates/larp-gpu/src/streamline.rs:63-73`). It avoids killing DLSS-G, but on an 8 GB card it lets DLSS-G keep pushing other data out of video memory. Confidence medium.
2. **Resources retained while off** (`crates/larp-gpu/src/streamline.rs:1107`): no way to free DLSS-G memory short of restarting. Confidence high.
3. **`reserved15: 2`** in `DlssgOptions` (`crates/larp-gpu/src/streamline.rs:1121`): a reserved field set to 2 without explanation **(unsure)** what it does in SDK 2.14.16. Confidence low.
4. **INT8 loader writes a file** next to the DLL every start (`crates/larp-gpu/src/streamline.rs:509-513`); a read-only folder makes it give up. Confidence high, low impact.
5. **Token truncates the frame number to `u32`** (`crates/larp-gpu/src/streamline.rs:924`); harmless in practice.
6. **Reflex numbers under loading screens** can come out of order under Proton (module docs, `crates/larp-gpu/src/reflex.rs:48-51`). Windows unaffected.
7. **No frame cap** although Reflex and Streamline both support one (`crates/larp-gpu/src/streamline.rs:956`, `crates/larp-gpu/src/reflex.rs:279`). Confidence high (missed opportunity).

## How it could be improved
1. **Expose a Reflex frame cap** (`frame_limit_us` / `minimum_interval_us`) as a setting, e.g. "cap 30/40/45 fps" **[stutter] [low-end]**. Steady frame times make DLSS-G and FSR FG far less smeary and remove spikes. Impact high, effort small.
2. **Free DLSS-G memory when off on low-VRAM cards**: drop `RETAIN_RESOURCES_WHEN_OFF` when the card has 8 GB or less, or when `eWarnOutOfVRAM` was seen **[low-end] [pop-in]**. Impact medium, effort small.
3. **Act on `eWarnOutOfVRAM`**: log `estimated_vram_mb` every time it rises and offer to step down to 2x or off **[low-end]**. Impact medium, effort small.
4. **Use `dynamic_target_frame_rate` / dynamic MFG** where the driver supports it (`is_dynamic_mfg_supported` is read but unused, `crates/larp-gpu/src/streamline.rs:288`) to let the driver pick the multiplier per frame **[visual]**. Impact medium, effort medium.
5. **Document `reserved15`** or set it to 0 if it is truly reserved **[maintainability]**. Impact low, effort small.
6. **Reflex Boost advice in the menu**: say it raises power use with little gain when GPU-limited **[low-end]**. Impact low, effort small.

## Related
- [[larp-gpu - dlssfg (frame generation and pacing)]]
- [[larp-gpu - host (submission and presents)]]
- [[larp-gpu - nvprofile and aftermath (NVIDIA driver profile and crash dumps)]]
- [[larp-gpu - xess and xefg (Intel XeSS upscaling and frame generation)]]
- [[larp-gpu - dlss]]
