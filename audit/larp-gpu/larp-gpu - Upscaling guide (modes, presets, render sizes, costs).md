---
crate: larp-gpu
files: []
lines: 0
tags: [audit, audit/larp-gpu, audit/guide, topic/upscaling, topic/dlss, topic/ray-reconstruction, topic/performance]
aliases: [upscaler guide, DLSS modes, DLSS presets, render resolution, render scale, upscaler_mode, LARP_UPSCALER_SCALE, 960x544, blocky edges, Ray Reconstruction cost, DLAA, Performance mode, Quality mode, Balanced mode, which upscaler setting should I use]
---
# Upscaling guide: every mode, preset, render size and switch, and what each costs

**In one paragraph:** this is a plain-language map of the whole upscaling system, written for the owner's RTX 2070 / Ryzen 5 5600G at 1920x1080. It does not describe one source file; it pulls together what the notes [[larp-gpu - dlss (upscaler switch, DLSS Super Resolution)]], [[larp-gpu - rr (Ray Reconstruction)]], [[larp-gpu - sharpen (RCAS and CAS on DLSS output)]], [[larp-gpu - fsr and ffx (AMD FidelityFX upscaler)]], [[larp-gpu - mip_bias (texture LOD bias)]] and [[larp-gpu - dlss nr (DLSS 5 neural rendering)]] explain in depth, and answers "which setting should I pick and why". Every claim points to the line that does it in those notes. Numbers marked **(unsure)** are general knowledge, not measured in this code.

## The short answer for this PC

| Problem the owner measured | Cause in the code | What to change |
|---|---|---|
| Ray Reconstruction costs 11 to 17 ms per frame | RR is a much heavier neural network than DLSS Super Resolution and runs at the **output** size (1920x1080) every frame; on a 20-series card it has no FP8 hardware (unsure) | Turn `ray_reconstruction` **off**. DLSS SR then upscales instead (`crates/larp-gpu/src/dlss.rs:2103`). This is by far the biggest GPU saving available in this area. |
| Edges break into blocks at 960x544 while turning | The Series X profile's "Auto" render scale is 0.5 (Performance, `dlss.rs:179`), which at 1080p is 960x544 (`dlss.rs:2427`): one real pixel for every four on screen. While turning, newly revealed areas have no history, so DLSS has only that quarter of the detail | Use `upscaler_mode = balanced` (1120x624, +34% pixels) or `quality` (1280x720, +76% pixels). Only affordable if RR is off. |
| Frame generation smears at 15 to 25 fps | Not in these files (see [[larp-gpu - dlssfg (frame generation)]]); generated frames need a good base frame rate | Leave frame generation off until the base frame rate is above about 40 (unsure). |
| Video memory about 96% full | Upscaler features and their textures are small next to the title, but RR adds guide textures and its own model memory; NR adds a lot | RR off, NR off. The idle SR feature is already released on 8 GB cards (`dlss.rs:1637`). |

## The switches (settings.ini keys, F10 menu, environment variables)

All of these are defined in `crates/larp-game/src/settings.rs:552-640` and passed to this crate by `crates/larp-hle/src/settings.rs:337-343`.

| settings.ini key | F10 label | Choices | Env var | Taken | Code |
|---|---|---|---|---|---|
| `upscaler` | Upscaler | off (title's own TAAU), dlss, fsr, xess. Default: DLSS where the card has it, else FSR | `LARP_UPSCALER` | At the title's next frame reset | `dlss.rs:216` `ask_upscaler` |
| `upscaler_mode` | Upscaler mode | native 1.0, ultra quality 0.77, quality 0.667, balanced 0.58, performance 0.5, ultra performance 0.333; "auto" = console default | `LARP_UPSCALER_SCALE` | At the next frame reset | `dlss.rs:232` `ask_scale` |
| `upscaler_sharpening` | Upscaler sharpening | off, 0.1 to 1.0. Default 0.2 | `LARP_SHARPENING` | Next dispatch | `sharpen.rs:78` |
| `upscaler_sharpener` | DLSS sharpener | rcas (default), cas | `LARP_SHARPENER` | Next dispatch | `sharpen.rs:90` |
| `ray_reconstruction` | Ray Reconstruction | off (default), on | `LARP_RR` | Next dispatch | `rr.rs:61` |
| `neural_rendering` | Neural Rendering (DLSS 5) | off (default), on | none | Next present | `dlss/nr.rs:110` |
| `neural_rendering_scale` | Neural Rendering resolution | 100%, 75%, 50%, 25% | none | After 250 ms of no further change | `dlss/nr.rs:134`, `:174` |

Environment-only switches that matter for tuning: `LARP_DLSS_PRESET` (DLSS SR model letter, default K, `dlss.rs:769`), `LARP_RR_PRESET` (RR model letter, default F, `rr.rs:107`), `LARP_MIP_BIAS` (texture sharpness, default off, `mip_bias.rs:75`), `LARP_DLSS_KEEP_SR` (keep the SR feature resident while RR runs, `dlss.rs:1567`), `LARP_DLSS_BIAS_MASK` (which "reactive" mask DLSS gets, `dlss/bias_mask.rs:49`). Full lists are in each note.

### Why a mode change needs a "frame reset"
The title builds its render targets at a fixed size. A new upscaler or scale is only taken when the title destroys and rebuilds them (its "frame reset"). The layer asks the title for one by writing the title's own reset-request byte from the render thread at the start of a frame (`dlss.rs:315-324`), and the new choice is read inside the reset (`dlss.rs:357-372`). Expect one hitch when you change `upscaler` or `upscaler_mode`; nothing costs anything per frame afterwards.

## Render size for every mode at 1920x1080

The render size is the output size times the scale, rounded to whole 16x16 tiles (the title's spatial filters and 1/16-size targets work on 16-pixel tiles, `dlss.rs:101-102`, `:413-423`). Only DLSS at exactly 1.0 skips the rounding (`dlss.rs:417`). Values below are from the tests at `dlss.rs:2453-2469` and the formula.

| Mode (`upscaler_mode`) | Scale | Render size | Pixels vs 1080p | NGX quality value told to DLSS (`dlss.rs:1316`) | `LARP_MIP_BIAS=auto` offset |
|---|---|---|---|---|---|
| native (DLAA, DLSS only) | 1.0 | 1920x1080 | 100% | 5 (DLAA) | -1.0 |
| native with FSR or XeSS | 1.0 | 1920x1072 (tile rounding, `dlss.rs:420`) | 99% | n/a | -1.0 |
| ultra quality | 0.77 | 1472x832 | 59% | 2 (told as Quality, NGX refuses UltraQuality, `dlss.rs:1312-1315`) | -1.38 |
| quality | 0.667 | 1280x720 | 44% | 2 (MaxQuality) | -1.585 |
| balanced | 0.58 | 1120x624 | 34% | 1 | -1.78 |
| performance (Series X Auto) | 0.5 | 960x544 | 25% | 0 (MaxPerf) | -2.0 |
| ultra performance | 0.333 | 640x368 | 11% | 3 | -2.585 |

Notes:
- "Auto" means the console profile's default: **Series X = 0.5 Performance**, Series S = 0.667 Quality (`dlss.rs:176-181`). The owner runs the default Series X profile (`crates/larp-gpu/src/console.rs:10`), so Auto gives 960x544.
- 960x544 is not exactly half of 1080 (540): 1080 x 0.5 / 16 = 33.75 tiles, rounded to 34 tiles = 544 lines (`dlss.rs:419`).
- On a Series S profile, any scale of 0.98 or more that is not exactly 1.0, or 1.0 without DLSS and a checked output size, falls back to Quality (`dlss.rs:183-188`). Not relevant on the Series X profile.
- The DLSS feature itself is always created for the largest size the title allows (up to the output size), and the real size is passed per frame as a "subrect" (`dlss.rs:1486`, `:1724-1725`). So changing between modes never re-creates the feature unless the quality value changes.

## What each mode costs and buys

Plain words first: the game's own rendering (geometry, lighting, ray tracing) scales roughly with the number of pixels rendered. The upscaler's own cost scales mostly with the **output** size, which stays 1920x1080 whatever the mode.

- **Performance (960x544)**: cheapest game rendering. With only a quarter of the pixels, the network must invent three of every four output pixels from previous frames. When the camera turns, newly visible parts of the screen have no previous frames, so they look like the 960x544 image, magnified: blocky, stair-stepped edges. At 15 to 25 fps each frame moves the view further, so more of the screen is "new" every frame. This is the owner's "blocky edges while turning".
- **Balanced (1120x624)**: 34% more pixels than Performance. Noticeably fewer blocks while turning (unsure how much; depends on the scene).
- **Quality (1280x720)**: 76% more pixels than Performance. Same internal size the title itself uses with its own TAAU at 1080p (`settings.rs:556`).
- **Native / DLAA (1920x1080)**: four times the pixels of Performance. Not realistic on a 2070 in this title.

Rough GPU cost for DLSS Super Resolution itself at 1080p output on a 20-series card: about 1 ms for the older CNN presets and around 2 ms or more for the transformer presets J/K (unsure: NVIDIA's published tables as remembered, not measured here). Ray Reconstruction measured on the owner's PC: 11 to 17 ms. Moving from Performance to Quality will cost the game itself more than it costs DLSS.

**Budget arithmetic for this PC (approximate):** at 20 fps a frame is 50 ms. Turning RR off returns 9 to 15 ms (RR's cost minus the SR that replaces it, unsure), which is more than enough to move from Performance to Balanced or Quality and still gain frame rate.

## Presets (which neural network DLSS uses)

- **DLSS SR preset**: `LARP_DLSS_PRESET`, a letter A to O or a number; default **K** (value 11) (`dlss.rs:454`, `:769-783`). The same letter is written to every quality slot (DLAA, Quality, Balanced, Performance, Ultra Performance, Ultra Quality) (`dlss.rs:1390-1403`), so the preset does not change with the mode. K is NVIDIA's first transformer model. J is the other first-gen transformer; E is the last CNN model and is cheaper on 20-series cards (unsure); L and M are the later "second-gen transformer" presets aimed at Ultra Performance and Performance, which are reportedly much slower on 20/30-series cards (unsure). Whether a letter exists depends on the `nvngx_dlss.dll` the driver or model folder provides.
- **RR preset**: `LARP_RR_PRESET` (default, a to g, j to m); unset or unknown means **F** (value 6) (`rr.rs:107-127`, test `rr.rs:698-701`). Which network "F" names depends on the installed `nvngx_dlssd.dll` (unsure).
- **NR preset**: fixed at 0 (`dlss/nr.rs:211-220`); no switch.

## Ray Reconstruction (RR) in one page
RR replaces DLSS SR with a combined denoiser and upscaler that also reads the scene's albedo (surface colour), normals and roughness. It needs the title's G-buffer pass to be found every frame (`rr.rs:497-644`). Frames where it is not found fall back to SR for that frame, and each switch between RR and SR resets the network's history (`rr.rs:398-402`, `dlss.rs:2044`, `:2116`), which shows as a brief blur. After 30 refusals in a row RR gives up for the run (`rr.rs:22`, `:437-442`). On an 8 GB card the idle SR feature is released 3 seconds after RR starts running steadily (`dlss.rs:1605-1639`); if RR then falls back within 15 seconds, SR is made again (a hitch) and kept for the rest of the session (`dlss.rs:1583-1592`). Cost on this PC: 11 to 17 ms per frame. Recommendation: off.

## Sharpening
Default strength 0.2 with AMD RCAS on DLSS's picture (`settings.rs:111`). It is one extra compute pass over the 1920x1080 output plus one output-sized scratch texture (`sharpen.rs:534-592`, `:635-706`). Cost is small (well under 1 ms at 1080p, unsure). It does not fix blocky edges; it can make them more visible. Leave at 0.2 or lower; 0 removes the pass and the scratch texture.

## Texture sharpness (mip bias)
`LARP_MIP_BIAS=auto` or `auto-soft` makes the title pick sharper texture levels while upscaling, as NVIDIA recommends (`mip_bias.rs:1-27`). Off by default. Sharper textures at 960x544 can shimmer. Negative bias reads larger texture levels, which costs texture bandwidth and may make the streamer keep larger mips resident (unsure) on a card that is already 96% full. Try `auto-soft` (half the strength) first if textures look blurry.

## DLSS 5 Neural Rendering
Off by default (`dlss/nr.rs:1-2`). The RTX 2070 is eligible for the "openNR" path (`dlss/nr/runtime.rs:104-105`), but it runs a large network on the finished 1080p picture every frame. On a GPU-limited 2070 at 15 to 25 fps it will cost a lot of frame time (unsure how much; the code logs GPU timing at debug level, `dlss/nr/timing.rs:85-90`). Keep it off. If tried, use 50% or 25% resolution.

## Related
- [[larp-gpu - dlss (upscaler switch, DLSS Super Resolution)]]
- [[larp-gpu - rr (Ray Reconstruction)]]
- [[larp-gpu - sharpen (RCAS and CAS on DLSS output)]]
- [[larp-gpu - fsr and ffx (AMD FidelityFX upscaler)]]
- [[larp-gpu - mip_bias (texture LOD bias)]]
- [[larp-gpu - hdr (HDR10 output)]]
- [[larp-gpu - dlss nr (DLSS 5 neural rendering)]]
- [[larp-gpu - dlssfg (frame generation)]]
