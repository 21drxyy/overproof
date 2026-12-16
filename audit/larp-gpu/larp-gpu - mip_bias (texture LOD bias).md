---
crate: larp-gpu
files:
  - crates/larp-gpu/src/mip_bias.rs (381 lines)
lines: 381
tags: [audit, audit/larp-gpu, topic/upscaling, topic/textures, topic/samplers]
aliases: [mip bias, LOD bias, texture LOD bias, MipLODBias, LARP_MIP_BIAS, auto-soft, blurry textures, texture sharpness, negative mip bias]
---
# Texture LOD bias for upscaling (`LARP_MIP_BIAS`)

**In one paragraph:** when a game renders at a lower resolution and upscales, the GPU picks texture detail levels (mips) for the low resolution, so textures look blurrier than at native. NVIDIA recommends shifting the "LOD bias" negative so the GPU picks sharper mips. This module optionally adds such an offset to every sampler (the object describing how a texture is filtered) the title creates. It is **off by default**: the descriptor is returned untouched at the cost of one cached read.

## At a glance
| | |
|---|---|
| Job | Add an LOD bias offset to the title's samplers |
| Runs on | Whenever the title creates a sampler (`CreateSampler`/`CreateSamplerX` paths call `adjust`/`adjust_console`) |
| Hot path? | Only at sampler creation; lock-free after the first summary |
| Depends on | [[larp-gpu - sampler]] (`sampler::console` decoding) |
| Used by | Sampler creation in [[larp-gpu - host (core state, copy queue and object lifetimes)]]; ratio set by [[larp-gpu - dlss (upscaler switch, DLSS Super Resolution)]] (`set_scale`) |

## How it works
1. `LARP_MIP_BIAS` parsed once (`mip_bias.rs:60-78`): `auto`, `auto-soft`, a number (clamped to ±16), anything else off.
2. The render/display width ratio is pushed in by `dlss.rs` at frame reset (`dlss.rs:363`), at `render_size` (DLSS only, `dlss.rs:405-409`), at each dispatch (`dlss.rs:1882-1884`) and before the first dispatch (`dlss.rs:241-243`, `:149-152`) via `set_scale` (`mip_bias.rs:83-86`).
3. `offset` (`mip_bias.rs:104-117`): `auto` = log2(ratio) − 1 (NVIDIA's DLSS guide), `auto-soft` = log2(ratio), number = that value; 0 when no upscaler ratio is known.
4. `apply` (`mip_bias.rs:133-157`) adds the offset to the title's own bias and clamps to D3D12's range, **except** for comparison samplers (shadow maps), min/max reduction samplers, samplers with a flat LOD range, and pure point samplers. These are counted.
5. First use logs the mode; after 256 samplers or 30 s a histogram of the title's own biases and changed/kept counts is logged once, then the path stops touching the stats mutex (`mip_bias.rs:215-243`).

Offsets at 1080p output: Performance (0.5) auto −2.0 / auto-soft −1.0; Quality (0.667) −1.585 / −0.585; Balanced (0.583) −1.78 / −0.78.

**Timing caveat** (`mip_bias.rs:21-27`): samplers made before the ratio is known get offset 0 until the title re-creates them; root-signature static samplers are never touched.

## File by file
- **`mip_bias.rs`**: parser, offset maths, sampler adjustment, statistics. Tests: parsing; offsets match the guide at 720→1080/1440/2160; offset adds and clamps; kept kinds untouched; off leaves descriptors alone; histogram buckets; `set_scale` validation.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `parse` / `Mode` | `mip_bias.rs:60` / `:52` | Off, Auto, AutoSoft, Offset |
| `set_scale` | `mip_bias.rs:83` | Store render/display ratio |
| `offset` | `mip_bias.rs:104` | Offset for mode and ratio |
| `apply` | `mip_bias.rs:133` | Apply to one descriptor |
| `adjust` / `adjust_console` | `mip_bias.rs:215` / `:209` | Entry points |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `LARP_MIP_BIAS` | off | `auto`, `auto-soft`, or a number | `mip_bias.rs:77` |
| `SUMMARY_SAMPLERS` / `SUMMARY_AFTER` | 256 / 30 s | When the summary logs | `mip_bias.rs:39-40` |
| `MAX_OFFSET` | 16 | Offset clamp | `mip_bias.rs:42` |

## Log messages
- "LARP_MIP_BIAS: <mode>; offset now ±x (render/display r)" (info, once).
- "LARP_MIP_BIAS: N samplers; the title's own biases …; changed …, unchanged by the sum …, kept: comparison …, min/max …, flat LOD range …, point …" (info, once).

## Performance
- CPU: negligible (sampler creation only).
- GPU: a negative bias samples larger mips: more texture cache misses and bandwidth (small, unsure), and on a texture streamer that reacts to sampled mips it may raise resident texture memory (unsure for this title). The owner's card is already at ~96% VRAM, so start with `auto-soft`.
- Visual: sharper textures, possible shimmer on fine patterns at 960x544.

## Risks, bugs and oddities
1. **The ratio is width-only and global**; samplers made at one scale keep that offset after a mode change until re-created (`mip_bias.rs:21-25`). Medium.
2. **Not exposed in settings.ini/F10**; env var only. Low.
3. The ratio is updated even when the mode is off (cheap atomic). Fine.

## How it could be improved
1. **[visual] [low-end]** Add `mip_bias` to F10 (off / auto-soft / auto) with a note on shimmer and VRAM. Impact medium, effort small.
2. **[visual]** Re-create the title's cached samplers (or patch their descriptors) at each frame reset so the offset always matches the current mode. Impact low-medium, effort medium.

## Related
- [[larp-gpu - Upscaling guide (modes, presets, render sizes, costs)]]
- [[larp-gpu - dlss (upscaler switch, DLSS Super Resolution)]]
- [[larp-gpu - sampler]]
