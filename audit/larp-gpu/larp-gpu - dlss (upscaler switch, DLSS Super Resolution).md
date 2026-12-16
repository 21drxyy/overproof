---
crate: larp-gpu
files:
  - crates/larp-gpu/src/dlss.rs (2693 lines)
  - crates/larp-gpu/src/dlss/bias_mask.rs (111 lines)
lines: 2804
tags: [audit, audit/larp-gpu, topic/upscaling, topic/dlss, topic/ngx, topic/fidelityfx]
aliases: [DLSS, DLSS Super Resolution, DLSS SR, DLAA, upscaler switch, FidelityFX replacement, ffxCreateContext, ffxDispatch, ffxQuery, NGX, nvngx, _nvngx.dll, render_size, upscaler_mode, LARP_UPSCALER, LARP_UPSCALER_SCALE, LARP_DLSS_PRESET, LARP_DLSS_PATH, LARP_DLSS_LOG, LARP_DLSS_JITTER, LARP_DLSS_KEEP_SR, LARP_RR_PREWARM_SR, LARP_DLSS_BIAS_MASK, reactive mask, bias mask, SR standby, perf quality value, frame reset]
---
# DLSS and the upscaler switch (replacing the title's FidelityFX upscaler)

**In one paragraph:** the title calls AMD's FidelityFX upscaler API through four imported functions. Overproof puts its own functions in those slots, so the console's FidelityFX code never runs. Each call is answered by NVIDIA DLSS (through NVIDIA's driver library NGX), by AMD FSR on the PC runtime ([[larp-gpu - fsr and ffx (AMD FidelityFX upscaler)]]) or by Intel XeSS ([[larp-gpu - xess]]). This file also decides **which** upscaler runs and **at what render size**, asks the title to rebuild its render targets when that changes, manages the DLSS "features" (NVIDIA's name for one loaded upscaler network instance), and hands Ray Reconstruction ([[larp-gpu - rr (Ray Reconstruction)]]), sharpening ([[larp-gpu - sharpen (RCAS and CAS on DLSS output)]]), the mip bias ([[larp-gpu - mip_bias (texture LOD bias)]]) and frame generation ([[larp-gpu - dlssfg (frame generation)]]) what they need. `bias_mask.rs` chooses which "reactive mask" (a per-pixel hint telling DLSS where to trust the history less) DLSS gets.

For the owner-facing summary of modes and costs see [[larp-gpu - Upscaling guide (modes, presets, render sizes, costs)]].

## At a glance
| | |
|---|---|
| Job | Answer the title's FidelityFX upscaler calls with DLSS/FSR/XeSS; pick upscaler and render size; manage NGX features |
| Runs on | `prepare` once at start; `create_context`/`destroy_context` at each title frame reset; `query` and `dispatch` once per frame on the title's render/recording thread; `render_frame_begins` every frame on the render thread; `resetting` and `render_size` inside the title's frame reset |
| Hot path? | Yes: `dispatch` runs every frame and records the DLSS evaluation into the title's command list. NGX calls are serialised by one global mutex (`dlss.rs:656`) |
| Depends on | [[larp-gpu - host (core state, copy queue and object lifetimes)]], [[larp-gpu - list (command lists and their methods)]], [[larp-gpu - resource]], [[larp-gpu - barriers]], [[larp-gpu - cardmem]], [[larp-gpu - console]] |
| Used by | `apps/larp` hooks (put these four functions in the title's import slots), [[larp-hle - settings]] (F10 and settings.ini), [[larp-gpu - overlay perf (F9 performance panel)]] (`dispatch_sizes`, `active_preset`), [[larp-gpu - dlss nr (DLSS 5 neural rendering)]] |

## How it works

### 1. Is the upscaler hooked at all
`wanted()` (`dlss.rs:62-65`) is true unless `LARP_UPSCALER=off`. With it off, the title keeps its own FidelityFX/TAAU path untouched.

### 2. Making NGX ready at start (`prepare`, `dlss.rs:813-952`)
1. Needs the host D3D12 device and an NVIDIA adapter (`dlss.rs:815-818`).
2. Loads NVIDIA's core library `_nvngx.dll`: first from the folders the driver's registry keys name (`dlss.rs:672-681`, the same order NVIDIA's own loader uses), then by plain name `_nvngx.dll`, then `nvngx.dll` (`dlss.rs:710-724`). Nothing of NVIDIA's is linked into Overproof; everything is called by function pointer.
3. Looks up seven exports (`dlss.rs:820-826`).
4. Builds the search path list for model DLLs: `LARP_DLSS_PATH` first, then `LARP_LATEWARP_PATH`, `LARP_STREAMLINE_DIR` and the Reflex 2 latewarp folder, de-duplicated (`dlss.rs:848-862`). These strings are leaked on purpose because NGX may read them later (`dlss.rs:864-871`).
5. `LARP_DLSS_LOG=1` routes NGX's own log lines to the debug log (`dlss.rs:872`, `:736-743`).
6. Initialises NGX with a fixed project GUID and engine "custom", writing NGX's own files to the temp folder (`dlss.rs:882-897`).
7. **Probes the parameter-map layout.** NGX's parameter maps are a C++ object with overloaded `Set`/`Get` methods, and the compiler may order overloads either way. `probe` writes an integer and a float into a fresh map and reads them back under each of two known layouts (`dlss.rs:515-538`, `:747-766`). If neither works, DLSS is not used.
8. Reads capabilities: `SuperSampling.Available`, `NeedsUpdatedDriver`, `FeatureInitResult`, `SuperSamplingDenoising.Available` (`dlss.rs:910-913`). RR is "available" only if NGX says so **and** `nvngx_dlssd.dll` is loaded or found next to the program, in the model folder or the current folder (`dlss.rs:798-807`, `:914`).
9. Reads `LARP_DLSS_PRESET` (`dlss.rs:769-783`) and `LARP_DLSS_JITTER=negate` (`dlss.rs:929`), stores everything in the `NGX` once-cell (`dlss.rs:930-943`) and returns the startup log line (`dlss.rs:944-951`).

### 3. Choosing the upscaler and the render scale
- Constants: `OWN=0` (title's TAA2/TAAU), `DLSS=1`, `FSR=2`, `XESS=3` (`dlss.rs:68-71`). "Default" is `u32::MAX` (`dlss.rs:73`).
- What the settings ask for lives in `ASKED_UPSCALER` and `ASKED_SCALE` (`dlss.rs:77-78`), written from any thread by `ask_upscaler` (`dlss.rs:216-219`) and `ask_scale` (`dlss.rs:232-234`).
- `asked_upscaler` (`dlss.rs:131-137`): Default means DLSS if ready, else FSR if ready, else the title's own. An explicit choice that is not ready falls back to the title's own (and `status` says why). XeSS is never picked by Default.
- `default_scale` (`dlss.rs:176-181`): **Series X = 0.5 (Performance)**, Series S = 2/3 (Quality).
- `resolved_scale` (`dlss.rs:183-188`): Series S guard only. On Series S any scale ≥ 0.98 that is not exactly 1.0, or 1.0 when native is not allowed, becomes Quality.
- `native_allowed` (`dlss.rs:157-161`): always on Series X; on Series S only for DLSS with a checked output size from a fixed list up to 2560x1440.
- `request_for` (`dlss.rs:190-199`) packs the chosen scale (f32 bits) and the upscaler (upper 32 bits) into one `u64`. For the title's own upscaler it returns 0 so a dormant scale change never triggers a reset (`dlss.rs:191-195`).
- `TAKEN` (`dlss.rs:82`) holds what the title was last told. The first question the title asks takes the current request (`taken`, `dlss.rs:302-308`).

### 4. Applying a change: the frame reset
- The title rebuilds its render targets, upscaler and context in its "frame reset". `apps/larp` detours the reset; `reset_hooked` records the address of the title's reset-request byte (`dlss.rs:238-244`).
- `render_frame_begins` (`dlss.rs:315-324`), called at the start of every render-thread frame, writes 1 to that byte while what is asked differs from what was taken. The module comment (`dlss.rs:32-38`) explains the thread matters: raising it on the render thread at frame begin lets the title see it at its first test, while the update thread is waiting; otherwise the update thread could build a frame using pointers the reset frees (for example the cascade shadows' shader instance).
- `resetting` (`dlss.rs:357-372`), called inside the reset before sizes are set: clears the overlay size snapshot, tells [[larp-gpu - slotfree]] and RR to drop cached addresses (`crate::rr::reset_guides(None)`), sets the mip-bias ratio, and swaps `TAKEN` to the new request, logging "upscaler: the settings' choice taken at the title's frame reset".
- `live()` (`dlss.rs:258-260`) says whether changes can be applied while running (reset hook and render-thread hook both installed). Otherwise `status` says "Taken at the next start."

### 5. Render size (`render_size`, `scaled_size`)
`render_size(width, height)` (`dlss.rs:382-411`) is the title's question "what size should I render at for this output size". It:
1. Takes the selection and its scale.
2. On Series S, refuses native when the hook's output size differs from the budget-checked output (`dlss.rs:387-392`), warning once.
3. Calls `scaled_size` (`dlss.rs:413-423`): each side = round(output × scale / 16) × 16, capped at the whole tiles that fit and at least one tile. DLSS at exactly 1.0 uses 1-pixel units, so DLAA is the exact output size. Examples from tests: 1920x1080 at 0.5 = **960x544**, 3440x1440 at 0.5 = 1728x720 (`dlss.rs:2427-2428`); full table at `dlss.rs:2454-2456`.
4. For DLSS, updates the mip-bias ratio from the measured width ratio (`dlss.rs:405-409`).

### 6. The FidelityFX entry points
- `create_context` (`dlss.rs:1137-1184`): accepts only `CREATE_UPSCALE` descriptions. If the title took the FidelityFX path on its own (selection is OWN), it still makes DLSS, else FSR, else DLSS (`dlss.rs:1146-1149`). For FSR or XeSS the vendor runtime's context is made too. Reads flags and maximum sizes from the title's description at fixed offsets (`dlss.rs:1161-1164`) and logs "upscaler: the title made its FidelityFX context". Always writes a context because the title does not test the result (`dlss.rs:1135-1136`).
- `destroy_context` (`dlss.rs:1187-1202`): frees the boxed context; the DLSS features inside are `Arc`s, so they live until every command list that used them has run.
- `query` (`dlss.rs:1218-1291`): on FSR contexts forwards to AMD's runtime. Otherwise answers as FSR would: jitter phase count = 8 × (display/render)² (`dlss.rs:1251`, e.g. 32 at 0.5 scale); jitter offset = Halton(2,3) sequence minus 0.5 (`dlss.rs:1205-1214`, `:1264-1269`); GPU memory = 0 (`dlss.rs:1278-1283`). Unknown kinds warn once.
- `dispatch` (`dlss.rs:1842-2189`): the per-frame work, below.

### 7. One DLSS dispatch, step by step (`dlss.rs:1842-2189`)
1. Reads the title's `ffxDispatchDescUpscale` at fixed offsets: command list `0x10`, colour `0x18`, depth `0x48`, motion vectors `0x78`, exposure `0xA8`, reactive mask `0xD8`, output `0x138`, jitter `0x168`, motion-vector scale `0x170`, render size `0x178`, upscale size `0x180`, frame time `0x190`, pre-exposure `0x194`, reset `0x198`, near/far `0x19C`, FOV `0x1A4`, flags `0x1AC` (`dlss.rs:1858-1874`). `LARP_DLSS_JITTER=negate` flips jitter for DLSS only (`dlss.rs:1865-1867`).
2. Stores the sizes for the overlay in one atomic (`dlss.rs:1881`, `:1031-1045`) and the mip-bias ratio (`dlss.rs:1882-1884`). Logs the first dispatch once (`dlss.rs:1890-1912`).
3. FSR context: hand off to `crate::fsr::dispatch` (`dlss.rs:1924-1926`). XeSS context: `crate::xess::dispatch` then tell frame generation (`dlss.rs:1927-1978`).
4. DLSS: increments the context's dispatch counter (`dlss.rs:1983`). On a title reset, tells RR to drop guides except this frame's (`dlss.rs:1984-1986`).
5. Inside the title's host list (`crate::list::with_state`, `dlss.rs:1987`): resolves the host copies of colour, depth, motion vectors and output (`dlss.rs:1990-2006`), marking each as used in the shader-read or unordered-access state (`dlss.rs:1741-1787`). Missing any one → the dispatch records nothing, warns once, counts `SKIPPED`.
6. Exposure texture optional; without it DLSS is made with auto exposure (`dlss.rs:2023`).
7. Reactive mask (`dlss.rs:2008-2018`): only if `bias_mask` allows the title's mask and the mask has a host copy. The title may leave it in its producer's write layout, so `reactive_input` (`dlss.rs:1810-1837`) transitions it to shader-read for DLSS and a `RestoreMask` guard transitions it back after both RR and SR are done, even on an early return (`dlss.rs:1799-1808`, `:2135`). Unsupported states are skipped with one warning.
8. Builds the feature request (`feature_request`, `dlss.rs:1469-1492`): DLAA only if render equals output, not zero, and native is allowed; the NGX quality number from `perf_quality` (`dlss.rs:1316-1324`); the feature's size is the **maximum** render size the title declared (capped at output) so later smaller sizes reuse it.
9. Sharpening: if strength > 0, DLSS writes into a scratch texture instead of the title's output (`dlss.rs:2030-2034`).
10. **RR attempt** (`dlss.rs:2036-2101`): if `crate::rr::gather` returns guides, ensure the RR feature (`ensure_feature`), evaluate with the guides, camera matrices (`view_to_clip`, `dlss.rs:1682-1696`) and reactive mask. Reset if the title reset or the denoiser switched (`dlss.rs:2044`). On success: maybe release the idle SR feature (below), maybe prewarm SR, record `took(true)`. On failure: `rr::eval_failed`, fall through to SR in the same frame.
11. **SR** (`dlss.rs:2103-2133`): if RR did not evaluate. If RR is no longer wanted, release the RR feature and its guide textures (`dlss.rs:2104-2106`). Ensure the SR feature, evaluate with the common parameters (`set_eval_common`, `dlss.rs:1699-1729`; DLSS's own sharpness is fixed at 0, `:1723`; pre-exposure sanitised to 1 if not finite and positive, `:1734-1736`).
12. Releases the mask guard, counts, logs "DLSS: first frame evaluated" on dispatch 1 (`dlss.rs:2136-2146`), records the sharpen pass (`dlss.rs:2147-2149`) and hands depth, motion vectors and camera to frame generation (`dlss.rs:2152-2169`).
13. Returns `FFX_OK` only if something evaluated; otherwise tells frame generation the upscale was missed (`dlss.rs:2183-2188`).

### 8. Features: making, reusing, refusing, releasing
- `make_feature` (`dlss.rs:1328-1456`): allocates a parameter map, converts FidelityFX flags to DLSS flags (HDR, low-res motion vectors unless the title gives display-res vectors, jittered vectors, inverted depth, auto exposure) (`dlss.rs:1345-1360`), sets sizes, quality, `FreeMemOnReleaseFeature=1` (`dlss.rs:1370`). For RR also `DLSS.Denoise.Mode=1`, roughness packing and hardware depth (`dlss.rs:1371-1386`). Writes the preset letter into all six quality slots (`dlss.rs:1401-1403`). Logs video memory right before and after creation (`dlss.rs:1407-1423`) and "DLSS: feature made".
- `ensure_feature` (`dlss.rs:1507-1542`): reuses the slot's feature when output, quality, packing match, the render size fits and auto exposure is compatible. A request NGX refused is remembered and not retried until the request changes (`dlss.rs:1529-1531`). The old feature is dropped outside the slot lock because dropping calls NGX.
- `Feature::drop` (`dlss.rs:982-997`) releases the NGX handle and map under the NGX lock. Command lists hold an `Arc` share until they have run (`list.hold`, `dlss.rs:2064`, `:2128`).
- `evaluate_with_history` (`dlss.rs:1665-1680`): forces `Reset` when this feature's previous evaluation was not the previous dispatch (a gap, or the other denoiser ran). Only a success updates the history marker; a failure zeroes it so the next success resets.

### 9. Keeping or releasing the SR feature while RR runs (VRAM on 8 GB)
- `LARP_DLSS_KEEP_SR`: `1/true/on/yes` keep SR resident, `0/false/off/no` release it on the first RR success, anything else = auto (`dlss.rs:1557-1570`).
- Auto (`SrIdle::after_rr`, `dlss.rs:1605-1634`): needs at least 4 consecutive RR dispatches **and** 3 seconds, then asks DXGI for video memory. It keeps SR only if the budget is at least 10 GiB and 1 GiB is free (`keep_sr_room`, `dlss.rs:1637-1639`). **On the owner's 8 GB card the budget test always fails, so SR is released** after 3 s of steady RR, logging "DLSS: released idle SR while RR is active".
- Backoff (`dlss.rs:1574-1593`): if SR has to be made again less than 15 s after a release, auto-release is disabled for the session ("DLSS: SR needed again soon after release, keeping it resident for this session").
- Prewarm (`dlss.rs:2074-2091`, `LARP_RR_PREWARM_SR`, default on): when the RR feature was just made, also make a standby SR feature, but only with a 10 GiB budget and 2 GiB free (`prewarm_room`, `dlss.rs:1650-1652`). **Never happens on 8 GB.**

### 10. The reactive ("bias") mask policy (`dlss/bias_mask.rs`)
`LARP_DLSS_BIAS_MASK` (`bias_mask.rs:49-52`): unset/anything else = Auto, `0/off/false` = none, `title` = only the title's mask, `fallback` = only RR's luminance mask. Auto gives SR and RR the title's mask when present; RR without it gets the luminance mask that [[larp-gpu - rr (Ray Reconstruction)]] makes from bright pixels (`bias_mask.rs:38-46`). One log line per distinct path ("DLSS: current color bias mask", `bias_mask.rs:63-70`). Intended for diagnosing shimmer (`bias_mask.rs:1-3`).

### 11. Status for the F10 menu (`status`, `dlss.rs:273-298`)
Returns text such as "DLSS answers.", "FSR 3.1.x answers.", "DLSS not there: <why>.", "Waits for the title's frame reset.", "Taken at the next start.", "Series S native mode unavailable. Using Quality.", or "Not there: <why>. DLSS: <detail>." (`unavailable`, `dlss.rs:262-268`).

## File by file
- **`dlss.rs`**: everything above: upscaler/scale choice, frame-reset handshake, render sizing, NGX loading and layout probe, the four FidelityFX entry points, DLSS feature management, SR/RR orchestration, SR residency policy, diagnostics report (`dlss.rs:2198-2233`, diagnostics builds only). Tests (`dlss.rs:2235-2693`) cover: status text per backend; reset history across gaps and SR/RR switches; failed fallbacks; reactive-mask transitions including early exits; Auto scale per console and explicit scales surviving switches (run in a child process to isolate globals, `dlss.rs:2394-2403`); TAAU ignoring host scales; aligned sizes and NGX modes per mode; no partial 16-pixel tiles at many outputs; overlay size packing; Series S native rules; mip scale only for DLSS; standby SR rules; SR release after 3 s on 8 GB; SR kept on 12 GB; 15-second backoff; explicit keep/release overrides; prewarm room; pre-exposure sanitising; quality value per mode on the grid.
- **`dlss/bias_mask.rs`**: the `LARP_DLSS_BIAS_MASK` policy (`Policy`, `Source`, `for_dispatch`). Tests: default uses title then RR luminance; isolation modes never silently re-enable the other mask.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `wanted` | `dlss.rs:62` | `LARP_UPSCALER=off` check |
| `asked_upscaler` | `dlss.rs:131` | Default → DLSS, else FSR, else own |
| `default_scale` | `dlss.rs:176` | Series X 0.5, Series S 0.667 |
| `request_for` | `dlss.rs:190` | Packs upscaler + scale into the request |
| `render_frame_begins` | `dlss.rs:315` | Raises the title's frame-reset request |
| `resetting` | `dlss.rs:357` | Takes the new choice inside the reset |
| `render_size` / `scaled_size` | `dlss.rs:382` / `:413` | Render size on the 16-pixel grid |
| `prepare` | `dlss.rs:813` | Loads and initialises NGX |
| `probe` | `dlss.rs:747` | Detects the parameter-map vtable layout |
| `create_context` / `destroy_context` / `query` / `dispatch` | `dlss.rs:1137` / `:1187` / `:1218` / `:1842` | FidelityFX API replacements |
| `perf_quality` | `dlss.rs:1316` | Ratio → NGX quality number |
| `feature_request` | `dlss.rs:1469` | Feature size and mode from the active rectangle |
| `make_feature` / `ensure_feature` | `dlss.rs:1328` / `:1507` | Create / reuse NGX features |
| `SrIdle::after_rr`, `SrBackoff` | `dlss.rs:1605`, `:1574` | SR release policy while RR runs |
| `evaluate_with_history` | `dlss.rs:1665` | History-aware reset flag |
| `reactive_input`, `RestoreMask` | `dlss.rs:1810`, `:1799` | Title reactive mask layout handling |
| `Policy::select` | `bias_mask.rs:38` | Which reactive mask a dispatch gets |
| `status` | `dlss.rs:273` | F10 status line |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `LARP_UPSCALER` / settings `upscaler` | on (Default: DLSS, else FSR) | `off` leaves the title's upscaler unhooked; settings value 0/1/2/3 = own/DLSS/FSR/XeSS | `dlss.rs:64`; `ask_upscaler` `dlss.rs:216` |
| `LARP_UPSCALER_SCALE` / settings `upscaler_mode` | auto (Series X 0.5) | Render scale | `ask_scale` `dlss.rs:232` |
| `LARP_DLSS_PRESET` | K (11) | DLSS SR model letter A–O or number | `dlss.rs:769` |
| `LARP_DLSS_PATH` | unset | Folder searched for model DLLs | `dlss.rs:848` |
| `LARP_LATEWARP_PATH`, `LARP_STREAMLINE_DIR` | unset | Extra NGX search folders | `dlss.rs:851-852` |
| `LARP_DLSS_LOG` | off | `1` forwards NGX's log to debug log | `dlss.rs:872` |
| `LARP_DLSS_JITTER` | off | `negate` flips jitter sign for DLSS | `dlss.rs:929` |
| `LARP_DLSS_KEEP_SR` | auto | Keep/release SR while RR runs | `dlss.rs:1569` |
| `LARP_RR_PREWARM_SR` | on | `0`/`off` disables standby SR prewarm | `dlss.rs:2074` (`lib.rs:222`) |
| `LARP_DLSS_BIAS_MASK` | auto | Reactive mask source policy | `bias_mask.rs:51` |
| `LARP_TEST_UPSCALER_PROFILES` | test only | Child-process marker for a test | `dlss.rs:2394` |
| `GRID` | 16 | Tile size for render sizes | `dlss.rs:102` |
| `NATIVE` / `QUALITY` | 0.98 / 0.667 | Native threshold / Quality scale | `dlss.rs:172-173` |
| SR release timing | 4 RR frames and 3 s; 15 s backoff | Idle SR policy | `dlss.rs:1622`, `:1585` |
| Room thresholds | keep: ≥10 GiB budget & ≥1 GiB free; prewarm: ≥10 GiB & ≥2 GiB free | SR residency | `dlss.rs:1637-1652` |
| Registry | `HKLM\SYSTEM\CurrentControlSet\Services\nvlddmkm\(Parameters\)NGXCore\NGXPath`, `HKLM\SOFTWARE\NVIDIA Corporation\Global\NGXCore\FullPath` | Where `_nvngx.dll` is | `dlss.rs:672-681` |

## Log messages
- "upscaler: the settings' choice taken at the title's frame reset" (info): a new upscaler/scale took effect.
- "Series S native mode unavailable. Using Quality. DLAA requires DLSS, scale 1.0 and verified render pools…" (warn, once): Series S native refused.
- "NGX core …, model folder …, preset K, RR available/unavailable, parameter maps with …" (startup line returned by `prepare`).
- Prepare errors: "DLSS requires an NVIDIA adapter", "no NGX core (…)", "the NGX core has no …", "NGX init refused (0x…; core …)", "NGX's parameter maps have neither known layout", "NGX gave no capability parameters", "DLSS needs a newer driver", "DLSS is not available (SuperSampling.Available …, FeatureInitResult …; model folder …)".
- "NGX: the library says: …" (debug, with `LARP_DLSS_LOG=1`).
- "upscaler: the title's mode pick answered with FidelityFX in place of its own, run by DLSS or FSR" (debug, once).
- "upscaler: the title made its FidelityFX context" / "upscaler: the title destroyed its FidelityFX context".
- "DLSS: a FidelityFX description of a kind not answered (said once)".
- "DLSS: a call failed; the title's upscaled picture is not written (said once; counted)": an NGX create/evaluate failure; the output keeps the previous frame's picture.
- "DLSS: feature made" with render, output, perf_quality, preset, flags, ray_reconstruction.
- "DLSS: a feature could not be released".
- Video memory lines "right before/after the DLSS (Ray Reconstruction) feature is made" (from the host).
- "DLSS: SR needed again soon after release, keeping it resident for this session"; "DLSS: released idle SR while RR is active".
- "DLSS: skipping title reactive mask with unsupported texture state (said once)".
- "DLSS: a dispatch has FidelityFX flags DLSS has no input for (said once)".
- "upscaler: the title's first upscaler dispatch" (debug) and "DLSS: first frame evaluated" (info).
- "DLSS: a dispatch recorded nothing; a resource the title named has no host copy …" / "… the list the title named has no host list …" (warn, once, counted).
- "XeSS: a dispatch recorded nothing; …".
- "DLSS: current color bias mask" (info, per path).
- Diagnostics builds: "upscaler: a dispatch asks other than the one before it" (first 200 changes) and the periodic "upscaler (LARP_UPSCALER) per frame: …" report.

## Performance
- **GPU**: DLSS SR evaluation at 1080p output per frame (about 1 to 2+ ms on a 20-series card depending on preset, unsure). RR instead of SR: the owner measured 11 to 17 ms. Optional sharpen pass. Nothing else here costs GPU time.
- **CPU per frame**: a handful of atomics, two short mutex sections (jitter stats, feature slot), NGX parameter `Set` calls (about 20 virtual calls) under the global NGX lock. Negligible on a 6-core CPU.
- **Hitches**: feature creation (`make_feature`) is a synchronous NGX call that also records GPU work; it happens on the first dispatch after each frame reset, after a quality change, after RR/SR switches that need a new feature, and when SR is re-made after an 8 GB release (unsure how long; typically tens of ms). Each logs video memory twice via DXGI.
- **Video memory**: one SR feature sized for the maximum render size and the output (`dlss.rs:1486`). With RR: an RR feature plus RR guide textures; SR is released after 3 s of RR on 8 GB. `FreeMemOnReleaseFeature=1` frees NGX memory when a feature goes.
- **Locks**: NGX lock (`dlss.rs:656`) held during create and evaluate; the context's slot mutex held across creation.

## Risks, bugs and oddities
1. **The feature is created at the maximum render size, not the active one** (`dlss.rs:1486`). With 960x544 active and 1920x1080 maximum, NGX allocates its input-size buffers for 1920x1080 (unsure how much extra VRAM). Intentional (avoids recreation on resize), but on a card at 96% VRAM it may matter. Confidence: medium that it costs some memory, low on the amount.
2. **Ultra Quality is told to NGX as Quality** (`dlss.rs:1312-1319`) because NGX refuses UltraQuality. Fine, documented. Confidence high.
3. **XeSS can be asked for but is never the Default** (`dlss.rs:133`), and `create_context` with the title's own selection never picks XeSS (`dlss.rs:1147`). Intentional. High.
4. **`query` reports 0 bytes of GPU memory for DLSS** (`dlss.rs:1278-1283`). If the title budgets memory using this answer, it under-counts the upscaler's real use. Low impact. Medium confidence.
5. **Every RR/SR switch resets history** (`dlss.rs:2044`, `:2116`). Frequent fallbacks (G-buffer not seen) make the picture blur briefly each time. High confidence this is the behaviour; see [[larp-gpu - rr (Ray Reconstruction)]].
6. **SR re-creation hitch on 8 GB** after release: the first SR fallback after RR has run 3 s makes a feature mid-game. Backoff limits it to one cycle within 15 s, but a fallback after more than 15 s re-arms release (`dlss.rs:1588-1590`), so repeated cycles (release, then a later fallback, re-create) are possible. Medium.
7. **Preset letters are not validated** against what the installed DLL supports (`dlss.rs:769-783`); NGX decides (unsure what it does with an unknown preset). Low.
8. The jitter phase count uses a `powf(2.0)` and truncation (`dlss.rs:1251`) as FSR does; fine.
9. `once_failed` says the output keeps the previous picture: a persistent failure shows a frozen upscaled image. The return value is `FFX_ERROR`, which the title ignores. Medium.

## How it could be improved
1. **[low-end] [visual]** Add a "Balanced/Quality when RR is off, Performance when RR is on" hint in F10, or an "Auto (GPU-aware)" choice that picks 0.58 or 0.667 on Series X when RR is off. Impact high for the owner's blocky edges, effort small.
2. **[low-end] [stutter]** Dynamic render scale: DLSS already gets the actual size as a subrect and the feature is created for the maximum (`dlss.rs:1486`, `:1724`). A controller that lowers the scale when GPU time exceeds a target (for example between 0.5 and 0.667) could keep frame times steady without a frame reset, if the title's targets are allocated at the maximum and it accepts a smaller viewport (unsure whether the title supports that). Impact high, effort large.
3. **[low-end]** Let `LARP_DLSS_PRESET` be set from F10 with a hint that E (CNN) is cheaper on 20-series cards and K looks better in motion. Impact medium, effort small.
4. **[low-end]** Option to create the SR feature at the active render size instead of the maximum when not using dynamic resolution, to save VRAM on 8 GB cards. Impact low to medium, effort small.
5. **[stutter]** Prewarm the SR feature at load time rather than mid-game when RR is on and the card is 8 GB, or keep SR resident if VRAM headroom allows (current rule needs a 10 GiB budget). Impact medium, effort small.
6. **[visual]** Avoid a full history reset on an RR↔SR switch when the switch is only for one frame (keep RR history and skip RR for that frame instead of evaluating SR). Impact medium, effort medium.
7. **[maintainability]** The FidelityFX description is read by raw offsets in `dispatch` (`dlss.rs:1858-1874`) while `fsr.rs` has a `#[repr(C)]` struct with compile-time offset checks (`fsr.rs:61-89`). Reuse that struct here. Impact low, effort small.
8. **[stability]** Expose `once_failed` count in the F9 overlay so a frozen picture is explained. Impact low, effort small.

## Related
- [[larp-gpu - Upscaling guide (modes, presets, render sizes, costs)]]
- [[larp-gpu - rr (Ray Reconstruction)]]
- [[larp-gpu - sharpen (RCAS and CAS on DLSS output)]]
- [[larp-gpu - fsr and ffx (AMD FidelityFX upscaler)]]
- [[larp-gpu - mip_bias (texture LOD bias)]]
- [[larp-gpu - dlss nr (DLSS 5 neural rendering)]]
- [[larp-gpu - dlssfg (frame generation)]]
- [[larp-gpu - xess]]
