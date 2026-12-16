---
crate: larp-gpu
files:
  - crates/larp-gpu/src/sharpen.rs (1611 lines)
lines: 1611
tags: [audit, audit/larp-gpu, topic/upscaling, topic/sharpening, topic/post-processing]
aliases: [sharpening, sharpen, RCAS, CAS, AMD RCAS, AMD CAS, contrast adaptive sharpening, upscaler_sharpening, upscaler_sharpener, LARP_SHARPENING, LARP_SHARPENER, LARP_SHARPEN_RCAS_TILE, DLSS sharpening, HDR sharpening, scratch texture]
---
# Sharpening the upscaled picture (AMD RCAS or CAS on DLSS's output)

**In one paragraph:** DLSS has no usable sharpening of its own (the layer sets its `Sharpness` to 0, `dlss.rs:1723`), so when a sharpening strength above 0 is set, DLSS writes its picture into a private "scratch" texture and one small compute shader of ours reads it and writes a sharpened copy into the title's real output. Two filters are offered, both AMD FidelityFX algorithms rewritten here in HLSL: **RCAS** (default; sharpens with a limit that prevents ringing halos and damps single-pixel noise) and **CAS** (3x3 contrast-adaptive). In HDR (the upscaler runs before tone mapping) the math is wrapped in a brightness compression so bright edges do not get dark halos or fireflies. Under FSR the strength is passed to FSR's own RCAS instead (`fsr.rs:396-398`); with the title's own upscaler nothing is sharpened.

## At a glance
| | |
|---|---|
| Job | Sharpen DLSS's output with RCAS or CAS |
| Runs on | `prepare_dlss_target` and `record_from` inside every DLSS dispatch (`dlss.rs:2030`, `:2147`) |
| Hot path? | Yes, once per frame when strength > 0 |
| Depends on | [[larp-gpu - host (core state, copy queue and object lifetimes)]], [[larp-gpu - barriers]], [[larp-gpu - list (command lists and their methods)]], [[larp-gpu - cardmem]] (memory pool `Sharpen`) |
| Used by | [[larp-gpu - dlss (upscaler switch, DLSS Super Resolution)]], [[larp-gpu - fsr and ffx (AMD FidelityFX upscaler)]] (reads `strength`), [[larp-hle - settings]], [[larp-gpu - sharpen replay (RCAS GPU replay benchmark)]] |

## How it works

### 1. Settings
- `ask(strength)` (`sharpen.rs:78-81`): clamps to 0..1; NaN becomes 0. Settings default **0.2** (`crates/larp-game/src/settings.rs:111`; `crates/larp-hle/src/settings.rs:339`).
- `ask_mode(0|1)` (`sharpen.rs:90-92`): 0 RCAS (default), 1 CAS; anything else is RCAS (`sharpen.rs:52-57`).
- Both are taken at the next dispatch; switching is live.

### 2. Before DLSS evaluates (`prepare_dlss_target`, `sharpen.rs:614-630`)
Records that DLSS ran and whether it is HDR (for status). If strength > 0 and not given up: makes or reuses the pass (root signature + 64-descriptor heap, `sharpen.rs:418-483`), the pipeline for (mode, HDR) (`sharpen.rs:486-493`), and the **scratch texture** matching the output's size and format with unordered access, created in UAV state (`Pass::copy`, `sharpen.rs:534-592`). Returns it so DLSS writes into it (`dlss.rs:2031-2034`). The texture is checked for being a plain 2D texture whose format supports typed UAV load/store (`usable`, `sharpen.rs:597-607`); otherwise sharpening is given up for the run.

### 3. After DLSS evaluates (`record_from`, `sharpen.rs:635-706`)
Transitions the scratch from UAV to shader-read (enhanced barriers), binds a descriptor pair from the ring (`slot = next % 32 * 2`, `sharpen.rs:656`), sets 4 root constants (width, height, strength, pad, `sharpen.rs:155-163`), dispatches 8x8 groups over the output (`sharpen.rs:761`), transitions the scratch back, keeps it alive on the list, and tells the draw state that a foreign pass changed list state (`state.after_foreign`). No full-frame copy is needed ("zero-copy", `sharpen.rs:20-24`).

### 4. The shader (`SHADER_BODY`, `sharpen.rs:165-383`)
Four variants are compiled on demand: {RCAS, CAS} × {SDR, HDR} (`source`, `sharpen.rs:389-396`; `Mode::index`, `:66-68`).
- `sanitize` clamps negatives/NaN to 0 and caps at 65 000 (`sharpen.rs:176-182`).
- **HDR work space**: `tm = sqrt(m / (1 + m))` on the pixel's brightest channel, scaling the colour so its hue is kept (`sharpen.rs:199-205`). After filtering, inverted back with the peak limited to 1.25 × the local neighbourhood maximum + 0.25 so highlights do not spike (`sharpen.rs:216-233`).
- **RCAS** (`sharpen.rs:240-265`): 5 taps (cross). Computes a negative "lobe" weight per channel that cannot push the result outside the neighbours' min/max, limited to −0.1875 (`0.25 − 1/16`), scaled by strength and by a noise factor that halves sharpening on isolated single-pixel spikes.
- **CAS** (`sharpen.rs:347-375`): 9 taps. Soft min/max over the cross and the 3x3; weight from 0 to −1/5 linearly with strength (`sharpen.rs:370-373`), so low strengths are subtle.
- **Tiled HDR RCAS** (opt-in `LARP_SHARPEN_RCAS_TILE=1`, `sharpen.rs:104-128`, `:268-323`): each 8x8 group loads a 10x10 tile into group-shared memory once, so each pixel's conversion to work space is done once instead of five times. Default off "until benchmarked"; the replay tool exists to measure it ([[larp-gpu - sharpen replay (RCAS GPU replay benchmark)]]).

### 5. Status (`status`, `sharpen.rs:771-787`)
"Off (DLSS filter: AMD RCAS).", "AMD RCAS failed: <why>.", "AMD RCAS on DLSS's picture (linear HDR).", "FSR's own sharpening (RCAS).", "The title's own upscaler is not sharpened."

## File by file
- **`sharpen.rs`**: settings, shader source, pass/pipeline/scratch management, recording, status, diagnostics report (`sharpen.rs:791-804`). Tests (`sharpen.rs:806-1611`): all 4 variants plus the tiled one compile and differ; the tile switch parses only `1/on/true`; mode/strength round-trip and clamping; a CPU simulation proving the tiled RCAS matches the direct RCAS bit for bit, including odd edges, sub-extents, every group thread reaching the barrier and exactly 96 tile cells written; and an ignored GPU test running both shaders on a real device across RGBA32F, RGBA16F, R11G11B10F and RGBA8 and comparing bytes, with D3D12 debug-layer error checks.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `Mode` | `sharpen.rs:43` | RCAS or CAS |
| `ask`, `strength`, `ask_mode`, `mode` | `sharpen.rs:78-97` | Settings |
| `rcas_tile_enabled` | `sharpen.rs:114` | `LARP_SHARPEN_RCAS_TILE` |
| `SHADER_BODY`, `source` | `sharpen.rs:165`, `:389` | HLSL and its defines |
| `Pass` | `sharpen.rs:400` | Heap, root signature, 4 pipelines, scratch |
| `Pass::copy` | `sharpen.rs:534` | Scratch texture |
| `prepare_dlss_target` | `sharpen.rs:614` | Gives DLSS the scratch target |
| `record_from` | `sharpen.rs:635` | Records the sharpen pass |
| `Pass::dispatch` | `sharpen.rs:714` | Views, root params, dispatch |
| `give_up` | `sharpen.rs:147` | Disables for the run |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| settings `upscaler_sharpening` / `LARP_SHARPENING` | 0.2 | Strength 0 (off) to 1 | `sharpen.rs:78` |
| settings `upscaler_sharpener` / `LARP_SHARPENER` | rcas | rcas or cas | `sharpen.rs:90` |
| `LARP_SHARPEN_RCAS_TILE` | off | `1/on/true`: tiled HDR RCAS shader | `sharpen.rs:117` |
| `VIEWS` | 64 | Descriptor ring (32 passes) | `sharpen.rs:132` |
| `GROUP_DIM` | 8 | Thread group edge | `sharpen.rs:99` |
| RCAS limit | −0.1875 | Max negative lobe | `sharpen.rs:263` |
| CAS peak | −0.2 | Max negative weight | `sharpen.rs:373` |
| HDR peak cap | 1.25 × local max + 0.25 | Highlight limit | `sharpen.rs:228` |

## Log messages
- "perf: groupshared 10x10-tile linear HDR RCAS (LARP_SHARPEN_RCAS_TILE)" (info, once, with on).
- "sharpening: AMD RCAS on DLSS's picture; scratch target made" (info, with size, format, filter, space, strength).
- "sharpening: DLSS sharpening given up for the run; DLSS's picture is not sharpened: <why>" (warn). Reasons: "its heap or root signature (…)", "<filter> pipeline, HDR … (…)", "the output is no plain 2D texture (…)", "the output's format N cannot be loaded and stored by shaders on this host", "a scratch target (WxH, format N: …)".
- Diagnostics builds: "sharpening (… on DLSS's picture) per frame: … passes; strength …".

## Performance
- **GPU**: one compute pass over the output (1920x1080 = 2.07 M pixels), 5 loads per pixel for RCAS, 9 for CAS, one store. Small, likely 0.1 to 0.3 ms on an RTX 2070 (unsure; not measured here). The replay tool can measure it exactly.
- **Video memory**: one scratch texture the size and format of DLSS's output. At 1080p RGBA16F that is about 16.6 MB (unsure of the title's output format; the replay code assumes RGBA16F for the linear HDR case, `replay/record.rs:89-98`).
- **CPU**: two descriptor writes and a few calls per frame. A pipeline is compiled with FXC the first time a (mode, HDR) pair is used: a one-off hitch on the first frame after switching filter (unsure how long; FXC compiles of this size take milliseconds to tens of milliseconds).
- Sharpening does **not** fix blocky edges at 960x544; it can make stair-steps more visible.

## Risks, bugs and oddities
1. **Descriptor ring without a fence check** (`sharpen.rs:656`): 32 pass slots are reused round-robin. Safe as long as fewer than 32 sharpen passes are in flight on the GPU, which normal frame pacing guarantees. Low.
2. **Pipeline compile on the render thread** the first time a variant is needed (`sharpen.rs:486-493`, `:508`). One hitch per variant. Low.
3. **Give-up is permanent for the run** (`sharpen.rs:138`, `:147-151`). Low.
4. **Status says "FSR's own sharpening (RCAS)" for FSR but XeSS gets no sharpening and the status falls to "The title's own upscaler is not sharpened."** (`sharpen.rs:778-786`): the `_` arm covers XeSS too, so the text is wrong for XeSS. Confidence high that the text is misleading; whether XeSS sharpens elsewhere is not in this file (unsure).
5. In SDR the work space is `saturate`, so values above 1 are clipped before sharpening (`sharpen.rs:212`); fine for SDR outputs.

## How it could be improved
1. **[low-end]** Compile all four pipelines at startup (or on a background thread) to avoid the first-use hitch. Impact low, effort small.
2. **[visual]** Lower the default strength for Performance mode or tie a hint in F10: sharpening 960x544 upscales exaggerates block edges. Impact low-medium, effort small.
3. **[maintainability]** Fix the XeSS status text (`sharpen.rs:784-786`). Impact low, effort small.
4. **[low-end]** Benchmark the tiled RCAS with the replay tool on a 20-series card and enable it by default if faster. Impact low, effort small.
5. **[stability]** Use a fence or the list's hold mechanism (as RR's ring does, `convert.rs:248-270`) for descriptor reuse instead of a fixed round-robin. Impact low, effort small.

## Related
- [[larp-gpu - Upscaling guide (modes, presets, render sizes, costs)]]
- [[larp-gpu - dlss (upscaler switch, DLSS Super Resolution)]]
- [[larp-gpu - sharpen replay (RCAS GPU replay benchmark)]]
- [[larp-gpu - fsr and ffx (AMD FidelityFX upscaler)]]
