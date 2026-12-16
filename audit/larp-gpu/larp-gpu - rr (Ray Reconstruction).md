---
crate: larp-gpu
files:
  - crates/larp-gpu/src/rr.rs (742 lines)
  - crates/larp-gpu/src/rr/convert.rs (801 lines)
  - crates/larp-gpu/src/rr/gbuffer.rs (461 lines)
lines: 2004
tags: [audit, audit/larp-gpu, topic/upscaling, topic/dlss, topic/ray-reconstruction, topic/denoising]
aliases: [Ray Reconstruction, RR, DLSS-RR, DLSS RR, DLSSD, nvngx_dlssd.dll, denoiser, G-buffer guides, ray_reconstruction, LARP_RR, DARNER_RR, LARP_RR_PRESET, LARP_RR_GBUFFER, DARNER_RR_GBUFFER, LARP_RR_FRESH_FRAMES, LARP_RR_CAMERA, LARP_RR_TRANSLATION, LARP_RR_HIT, DARNER_RR_HIT, LARP_RR_PROBE, DARNER_RR_PROBE, LARP_RR_PROBE_DIR, oct24 normals, EnvBRDFApprox, specular hit distance, RR fallback]
---
# DLSS Ray Reconstruction (RR)

**In one paragraph:** Ray Reconstruction is NVIDIA's combined denoiser and upscaler. Normal DLSS Super Resolution (SR) only sees the colour picture; RR also sees "guide" images that describe the surfaces: their base colour (albedo), how shiny they are (specular albedo and roughness) and which way they face (normals). With these it can clean the grain out of ray-traced lighting better than the title's own denoisers. This code finds the title's G-buffer pass (the pass that writes those surface properties) by watching which render targets it binds, converts those targets into the formats NGX wants with one compute shader, and hands them to [[larp-gpu - dlss (upscaler switch, DLSS Super Resolution)]] for each dispatch. Any frame where something is missing falls back to SR. **On the owner's RTX 2070 RR cost 11 to 17 ms per frame**; it is off by default.

## At a glance
| | |
|---|---|
| Job | Track the G-buffer, build RR guide textures, report RR state |
| Runs on | `gbuffer::bound` on every `OMSetRenderTargets` while RR is ready (title recording threads); `gather` and the conversion pass once per upscaler dispatch |
| Hot path? | Yes when on: per-binding checks, per-frame compute pass at render size, and the RR network itself |
| Depends on | [[larp-gpu - dlss (upscaler switch, DLSS Super Resolution)]], [[larp-gpu - resource]], [[larp-gpu - barriers]], [[larp-gpu - host (core state, copy queue and object lifetimes)]], [[larp-gpu - queue]] |
| Used by | `dlss::dispatch` (`dlss.rs:2036`), the render-target binding path (`gbuffer::bound`/`active`), camera constant capture (`note_view`), reflection hit-distance capture (`note_hit_distance`), [[larp-hle - settings]] |

## How it works

### 1. On or off
- `asked()` (`rr.rs:73-82`): settings override (`ask`, `rr.rs:61-71`: 0 unset, 1 off, 2 on), else `LARP_RR`, else `DARNER_RR`, else **off**. Turning it off releases the guides and their textures (`rr.rs:68-70`, `:432-435`).
- `ready()` (`rr.rs:84-86`): asked, RR available from NGX (`dlss::rr_available`, which also needs `nvngx_dlssd.dll`, `dlss.rs:798-807`), and not given up.
- Given up after 30 NGX evaluation refusals in a row (`GIVE_UP_AFTER`, `rr.rs:22`, `:437-442`); then SR for the rest of the run.

### 2. Which targets are the G-buffer (`Map`, `rr.rs:150-276`)
The layout is a small text spec. Built-in (`rr.rs:19`):
`pass:29/28/28/28/34/28,albedo:0,specular:2f0sq,normals:1oct24,roughness:1gloss`
- `pass`: the DXGI format numbers of each bound render target slot, `_` for an empty slot. 29 = RGBA8 sRGB, 28 = RGBA8, 34 = RG16F.
- `albedo:0`: slot 0 is base colour.
- `specular:2f0sq`: slot 2 holds the square root of F0 (reflectance at normal incidence); the shader squares it (`convert.rs:156-159`).
- `normals:1oct24`: slot 1's G, B, A channels hold a 24-bit octahedral-encoded normal (`convert.rs:86-95`).
- `roughness:1gloss`: slot 1's R channel holds gloss; roughness = 1 − gloss (`convert.rs:152-155`).
- optional `specmv:<slot>`: specular motion vectors.
`Map::parse` validates keys, suffixes and slot collisions (`rr.rs:168-244`). `LARP_RR_GBUFFER` (or `DARNER_RR_GBUFFER`) replaces the spec; `none` disables detection (`rr.rs:278-293`).

### 3. Watching render-target bindings (`gbuffer.rs`)
- `active(targets, has_depth)` (`gbuffer.rs:93-95`) tells the binding path whether to call `bound` at all: only when a probe runs, or RR is ready and the slot count matches the spec.
- `bound` (`gbuffer.rs:262-320`) runs for each binding with a depth target: checks every slot's format against the spec, resolves each slot's host texture and size (no heap allocation: `SmallVec<[Slot; 8]>`), and `fits` (`gbuffer.rs:167-188`) requires all used slots to be the same size. A match is stored per render size in a cache of up to 8 sizes (`gbuffer.rs:31-63`), with the frame number. First match logs "Ray Reconstruction: G-buffer pass matched".
- The size cache keeps the main render size separate from auxiliary passes (test `gbuffer.rs:420-429`).

### 4. Gathering guides for one dispatch (`gather`, `rr.rs:497-644`)
Falls back to SR for this frame (returns `None` and logs the reason once per new reason, `fallback`, `rr.rs:458-471`) when:
- RR not ready; spec `none` or invalid;
- the colour input is not HDR (`rr.rs:511-513`);
- no G-buffer seen at exactly this render size (`rr.rs:515-524`);
- the G-buffer was not bound in the last `LARP_RR_FRESH_FRAMES` frames (max and default 4, `rr.rs:27-36`, `:525-529`);
- any slot's texture was released or has no host copy, or is smaller than the render size (`prepared_texture`, `rr.rs:473-495`);
- plain (non-oct24) normals in a format other than RGB16F/RGBA16F/RGBA32F (`rr.rs:272-275`, `:579-581`);
- the conversion pass fails.

Extras:
- **Specular hit distance**: the reflection pass's hit-distance texture, noted by `note_hit_distance` (`rr.rs:353-355`), used if fresh and R16F/R32F (`rr.rs:532-541`). `LARP_RR_HIT=0` turns it off.
- **Camera**: `note_view` (`rr.rs:343-351`) captures the view matrix from the title's constants when they look like an orthonormal rotation with its transposed inverse (`View::of_constants`, `rr.rs:312-340`). Used for world-to-view matrix and per-pixel N·V. `LARP_RR_CAMERA=0` turns it off; `LARP_RR_TRANSLATION=0` drops the camera position (`rr.rs:378-390`).
- Converting spec (the built-in one converts): runs the conversion pass and returns packed normals+roughness (`rr.rs:547-605`). Non-converting specs bind the title's textures directly (`rr.rs:606-643`).

### 5. The conversion pass (`convert.rs`)
One compute shader (HLSL compiled with FXC `cs_5_1`, `convert.rs:186`) runs over the render size in 8x8 groups (`convert.rs:577`). Per pixel (`convert.rs:121-172`):
- If normals, albedo and specular are all zero (sky or unwritten), writes neutral values (albedo 0.5, `UNWRITTEN`).
- Decodes oct24 normals and normalises them.
- Roughness from gloss.
- Specular: squares F0, then integrates the specular albedo with `EnvBRDFApprox2` (a polynomial fit of the split-sum BRDF) using N·V from the camera or a constant 0.5 (`NOV`, `convert.rs:19`, `:160-168`).
- If hit distance is present: resamples the half-size reflection hit distance to render size (`convert.rs:125-129`).
- If colour is present: writes an 8-bit **reactive mask** = saturate((luminance − 4) / 12) × 0.85, so very bright pixels (above 4) tell RR to trust history less (`convert.rs:130-135`).
Outputs (`convert.rs:21-23`, `:364-415`): albedo, specular and normals+roughness as RGBA16F; hit distance R16F; reactive R8. Made once per render size and kept; a new size frees the old set first (`fill`, `convert.rs:387-415`). Each texture is counted in the `RayReconstruction` memory pool (`convert.rs:463`).
Descriptors come from a ring heap of 6 slots × 11 views that grows ×2 up to 48 slots when all slots are held by lists in flight, then falls back to a heap per conversion (`convert.rs:234-342`).

### 6. Switching between RR and SR
- `took(by_rr)` (`rr.rs:404-413`) records which denoiser ran last and logs switches (first 10, then every 100th): "DLSS: switched denoiser".
- `switching(by_rr)` (`rr.rs:398-402`) tells `dlss::dispatch` to reset history when the denoiser changed.
- `reset_guides(keep)` (`rr.rs:426-430`) drops cached G-buffer, hit-distance and view addresses on a title reset (keeping the current frame's on a camera cut) and on every frame reset (`dlss.rs:360`).

### 7. Status for F10 (`status`, `rr.rs:88-105`)
"Unavailable (NGX SuperSamplingDenoising missing; check bin/dlss/nvngx_dlssd.dll).", "Fell back to DLSS SR after driver refusals.", "Off (DLSS Super Resolution active).", "Active (N upscalings, M SR fallbacks).", "On (waiting for G-buffer pass)."

### 8. The G-buffer probe (`LARP_RR_PROBE`)
`LARP_RR_PROBE=<n>` (1 means 120 frames, max 10 000, `gbuffer.rs:110-121`) records every render-target binding once the first upscaler evaluation happened and a G-buffer-like binding (3+ targets at least 640x360, `gbuffer.rs:154-165`) appears, then writes `rr-gbuffer-<secs>.txt` to `LARP_RR_PROBE_DIR` or the temp folder (`gbuffer.rs:237-259`). Used to build a `LARP_RR_GBUFFER` spec for unknown builds.

## File by file
- **`rr.rs`**: on/off, preset, the G-buffer spec parser, camera capture, fallback/switch bookkeeping, `gather`. Tests: fresh-frames override can only shorten; built-in map parses as expected; invalid slots rejected; switching resets only on a change; default preset F; world-to-view maps the camera to the origin.
- **`rr/convert.rs`**: the HLSL conversion shader, its pipeline, the descriptor ring, guide texture lifetime and recording. Tests: shader compiles; optional outputs written only under their flags; oct24 bit layout; ring slot arithmetic, reuse, growth and cap; a GPU test (ignored by default) that two conversions share the ring; target creation per size and optional outputs.
- **`rr/gbuffer.rs`**: binding watcher, size cache, probe. Tests: eligibility re-checked; separate roughness must match size; a finished probe cannot restart (including a two-thread race); null slots and optional motion size; cut vs reset cache behaviour; auxiliary pass does not overwrite main size; eviction past 8 sizes; pass key formatted only when needed.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `asked`, `ready`, `ask` | `rr.rs:73`, `:84`, `:61` | On/off state |
| `preset` | `rr.rs:107` | `LARP_RR_PRESET`, default F (6) |
| `Map::parse` | `rr.rs:168` | G-buffer spec parser |
| `View::of_constants` | `rr.rs:312` | Camera from title constants |
| `gather` | `rr.rs:497` | Builds `Guides` or falls back |
| `fallback` | `rr.rs:458` | Count + log reason |
| `took`, `switching` | `rr.rs:404`, `:398` | Denoiser switch tracking |
| `eval_failed` | `rr.rs:437` | Refusal count, give up at 30 |
| `convert::record` | `convert.rs:543` | Records the conversion pass |
| `convert::fill` | `convert.rs:387` | Guide texture cache per size |
| `convert::ring_slot` | `convert.rs:287` | Descriptor ring |
| `gbuffer::bound` | `gbuffer.rs:262` | Binding watcher |
| `gbuffer::fits` | `gbuffer.rs:167` | Layout and size match |
| `SizeCache` | `gbuffer.rs:34` | Last binding per render size |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| settings `ray_reconstruction` | off | On/off, live | `rr.rs:61` |
| `LARP_RR` / `DARNER_RR` | off | On/off when settings unset | `rr.rs:79` |
| `LARP_RR_PRESET` | F (6) | RR model: default/a–g/j–m | `rr.rs:110` |
| `LARP_RR_GBUFFER` / `DARNER_RR_GBUFFER` | built-in spec | G-buffer layout; `none` disables | `rr.rs:281-282` |
| `LARP_RR_FRESH_FRAMES` | 4 (max 4, min 1) | How old a G-buffer binding may be | `rr.rs:35` |
| `LARP_RR_CAMERA` | on | `0` drops camera matrices and per-pixel N·V | `rr.rs:365` |
| `LARP_RR_TRANSLATION` | on | `0` zeroes camera position | `rr.rs:370` |
| `LARP_RR_HIT` / `DARNER_RR_HIT` | on | `0` drops specular hit distance | `rr.rs:375` |
| `LARP_RR_PROBE` / `DARNER_RR_PROBE` | off | Binding dump for n frames | `gbuffer.rs:113` |
| `LARP_RR_PROBE_DIR` | temp folder | Where the dump goes | `gbuffer.rs:124` |
| `GIVE_UP_AFTER` | 30 | Refusals before giving up | `rr.rs:22` |
| `MAX_CACHED_SIZES` | 8 | G-buffer sizes remembered | `gbuffer.rs:31` |
| `RING_SLOTS` / `RING_MOST` | 6 / 48 | Descriptor ring size | `convert.rs:238-241` |
| `NOV` | 0.5 | N·V without camera | `convert.rs:19` |
| Reactive mask | (luma − 4)/12 × 0.85 | Bright-pixel history rejection | `convert.rs:134` |

## Log messages
- "Ray Reconstruction: <why>; DLSS SR upscales this frame" (warn, once per new reason, with used/fell_back counts). Reasons include "colour input is not HDR", "G-buffer size WxH != render WxH", "G-buffer pass:… not yet seen", "G-buffer pass:… not bound in the last 4 frames", "albedo: texture released", "… no host copy", "… is WxH, smaller than render WxH", "LARP_RR_GBUFFER invalid: …", "NGX could not create the Ray Reconstruction feature", "NGX EvaluateFeature refused Ray Reconstruction (0x…)".
- "Ray Reconstruction: 30 consecutive NGX refusals; falling back to DLSS SR for this run".
- "DLSS: switched denoiser" (info; first 10 then every 100th).
- "Ray Reconstruction: captured camera view" (once).
- "Ray Reconstruction: G-buffer pass matched" (once, with pass key, size, slots).
- "Ray Reconstruction: G-buffer conversion pass ready" / "…: conversion pass failed: …".
- "Ray Reconstruction: guide texture made".
- "Ray Reconstruction: a ring of N guide views made"; "…: all 48 guide view slots are held by lists; a heap of their own (said once)".
- "LARP_RR_PROBE: wrote G-buffer bindings" / "LARP_RR_PROBE: write failed: …".

## Performance
- **GPU (the big one)**: the RR network runs at output size every frame. **Owner measured 11 to 17 ms per frame on an RTX 2070**, compared with DLSS SR's roughly 1 to 2+ ms (unsure). Turing has no FP8 and RR's transformer networks are heavy there (unsure). Lowering the render scale reduces the title's work but RR's cost is tied mostly to the 1080p output (unsure).
- **Conversion pass**: one compute dispatch over the render size (960x544 = 0.52 M pixels), reading 4 to 6 textures, writing up to 5. Small, well under 1 ms (unsure).
- **Video memory**: 3 × RGBA16F at render size (960x544 × 8 B ≈ 4.2 MB each, ≈ 12.5 MB) + R16F + R8 ≈ 14 MB; plus the RR feature's own memory (not counted in any pool; the host logs video memory before and after it is made). SR is released after 3 s of RR on 8 GB cards ([[larp-gpu - dlss (upscaler switch, DLSS Super Resolution)]]).
- **CPU**: one `bound` call per render-target binding while RR is ready: format compare and up to 8 texture lookups; mutex `LATEST` on a match. `gather` takes three small mutexes and pins textures. Fine on 6 cores.
- **Visual cost of fallbacks**: every RR↔SR switch resets history (blurry frame or two). Fades, menus, cutscenes and frames where the G-buffer is not bound cause switches.

## Risks, bugs and oddities
1. **RR preset default F** (`rr.rs:124`) is not documented in the settings text; what network F selects depends on the DLL version (unsure). If F is not a valid RR preset in the installed DLL, NGX may fall back to its default (unsure). Medium.
2. **Freshness and address reuse**: caches hold title addresses, not resource identities (`rr.rs:24-27`). A freed and reused address within 4 frames could bind the wrong texture; `prepared_texture` re-pins by address (`rr.rs:480`) and checks size, which limits but does not remove this. Low.
3. **The reactive mask threshold (luma > 4)** assumes the title's HDR colour scale; with a different pre-exposure, bright pixels may never or always trigger it (`convert.rs:134`). Low.
4. **`converts()` precedence** (`rr.rs:268`): `a || b || c || d && e || f` relies on `&&` binding tighter than `||`; it reads as intended but is easy to misread. Low.
5. **Probe never re-arms** (`gbuffer.rs:202`, `:232`), by design.
6. **Give-up is per run** (`rr.rs:439-441`): after 30 refusals the user must restart to retry. Medium usability.

## How it could be improved
1. **[low-end]** Show RR's measured GPU cost in F10/F9 next to the toggle (the host already has timestamp support) and warn on 20-series cards that RR typically costs 10+ ms. Impact high (owner would have known), effort small.
2. **[low-end] [visual]** Offer a cheaper denoise path for 8 GB / 20-series cards: keep SR and let the title's own denoisers run (that is what "off" does), and document that RR off is the recommended setting for RTX 20. Impact high, effort small (text only).
3. **[visual]** Reduce RR↔SR switching: when the G-buffer is missing for one frame, reuse the previous frame's guides (within the 4-frame freshness rule) instead of switching to SR and resetting both histories. Impact medium, effort medium.
4. **[stability]** Re-try RR after a give-up on the next frame reset instead of requiring a restart. Impact low, effort small.
5. **[maintainability]** Name the format numbers in the built-in spec (29 = RGBA8 sRGB, 28 = RGBA8, 34 = RG16F) in the F10 help or a comment. Impact low, effort small.
6. **[low-end]** Make the RR preset choosable in F10 with the cost trade-off explained. Impact medium, effort small.

## Related
- [[larp-gpu - Upscaling guide (modes, presets, render sizes, costs)]]
- [[larp-gpu - dlss (upscaler switch, DLSS Super Resolution)]]
- [[larp-gpu - sharpen (RCAS and CAS on DLSS output)]]
