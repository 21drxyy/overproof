---
crate: larp-gpu
files:
  - crates/larp-gpu/src/fsrfg.rs (488 lines)
lines: 488
tags: [audit, audit/larp-gpu, topic/frame-generation, topic/amd]
aliases: [FSR frame generation, FSR FG, FSR 3 frame interpolation, FSR 4 frame generation, FidelityFX frame generation, ffxDispatchDescFrameGeneration, frame interpolation, frame_generator fsr]
---
# AMD FSR frame generation (driven by hand)

**In one paragraph:** This file wraps AMD's FidelityFX frame generation so the layer can make one extra picture between two real frames on any graphics card (NVIDIA included). AMD normally replaces the swap chain to do this, but here the layer keeps its own swap chain and paces the pictures itself ([[larp-gpu - dlssfg (frame generation and pacing)]]), so this file only makes the "context" (AMD's object for the effect) and records three calls per frame into the layer's command list: configure, prepare (depth, motion vectors, camera) and generate (picture in, in-between picture out). It always makes exactly 1 generated frame (2x).

## At a glance
| | |
|---|---|
| Job | Make, use and destroy an FSR frame generation context; record its calls |
| Runs on | The game's present thread, under `dlssfg`'s `PRESENTING` lock |
| Hot path? | Yes, once per real frame while FSR FG is on |
| Depends on | [[larp-gpu - ffx]] (AMD runtime loading, `Header`, `Resource`, states), [[larp-gpu - hdr]] |
| Used by | [[larp-gpu - dlssfg (frame generation and pacing)]] (`crates/larp-gpu/src/dlssfg.rs:1443`, `:1760`, `:1686`) |

## How it works
1. **Creation flags** (`flags`, `crates/larp-gpu/src/fsrfg.rs:157-170`): depth inverted, motion vectors jittered, motion vectors at output size, and HDR. HDR means a half-float picture (linear scRGB) or a 10-bit picture while the layer's HDR is active (`hdr`, `crates/larp-gpu/src/fsrfg.rs:175-178`). A change of flags makes `dlssfg` build a new context (`crates/larp-gpu/src/dlssfg.rs:1683-1687`).
2. **Make** (`Context::make`, `crates/larp-gpu/src/fsrfg.rs:325-356`): refuses early on a removed device or on sizes/format the runtime would mishandle (`unfit_context`, `crates/larp-gpu/src/fsrfg.rs:195-208`: zero sizes, render larger than the picture, unknown format). Creates the context with headers version 4.0.2 (`crates/larp-gpu/src/fsrfg.rs:51`), reads which FSR version runs ("provider", for example FSR 4 or FSR 3.1) and how much video memory it took (`crates/larp-gpu/src/fsrfg.rs:350-355`).
3. **Generate** (`Context::generate`, `crates/larp-gpu/src/fsrfg.rs:360-450`), per real frame:
   - check sizes again (`unfit_frame`, `crates/larp-gpu/src/fsrfg.rs:215-248`) so the runtime never reads outside a texture;
   - the frame number increases by one each time (`crates/larp-gpu/src/fsrfg.rs:378`); a skipped number or a reset makes FSR start over;
   - **configure**: enabled, `allow_async = false` (no async compute), no HUD-less picture, flag `NO_SWAPCHAIN_CONTEXT_NOTIFY` so the context does not touch the swap chain (`crates/larp-gpu/src/fsrfg.rs:381-400`);
   - **prepare**: render size, jitter, motion-vector scale (0 becomes 1), frame time in ms, reset, near/far/fov, camera position and axes, depth and MV in compute-read state; `meters = 0` (AMD's own unit, as its sample) (`crates/larp-gpu/src/fsrfg.rs:402-428`);
   - **generate**: the real picture in, 1 output, transfer function sRGB/PQ/scRGB with luminance range (`transfer_and_luminance`, `crates/larp-gpu/src/fsrfg.rs:180-188`) (`crates/larp-gpu/src/fsrfg.rs:429-448`).
   - Any non-OK result is returned as text; `dlssfg` counts failures and gives FSR up after 8 in a row (`crates/larp-gpu/src/dlssfg.rs:1792-1805`).
4. **Destroy** (`Drop`, `crates/larp-gpu/src/fsrfg.rs:276-289`): only after every list that used it has run (`dlssfg` retires it behind its fence).

Note on the HUD: unlike DLSS-G, the FSR path gets no HUD-less picture (`hudless: Resource::NONE`, `crates/larp-gpu/src/fsrfg.rs:390`). Instead `dlssfg` generates from the game's picture **before** the interface planes and draws the interface over every shown picture afterwards (`crates/larp-gpu/src/dlssfg.rs:42-49`, `:1335-1337`), so the HUD is not interpolated.

## File by file
**`crates/larp-gpu/src/fsrfg.rs`** (488 lines): flag constants and header layouts with size asserts (`crates/larp-gpu/src/fsrfg.rs:40-153`), flag/HDR helpers, two size guards, `Context` (make, generate, drop), `Frame` (what one generation gets, `crates/larp-gpu/src/fsrfg.rs:292-320`). Tests (`crates/larp-gpu/src/fsrfg.rs:453-488`): a context is only asked for valid sizes and format (including the crash case 2560x1440 from 1712x960), and a frame is only given as the context was made (picture sizes, render within max, depth/MV textures large enough).

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `flags` | `crates/larp-gpu/src/fsrfg.rs:157` | Creation flags from inputs and format |
| `unfit_context` / `unfit_frame` | `crates/larp-gpu/src/fsrfg.rs:195`, `:215` | Guards against runtime crashes |
| `Context::make` | `crates/larp-gpu/src/fsrfg.rs:325` | Creates the FSR FG context |
| `Context::generate` | `crates/larp-gpu/src/fsrfg.rs:360` | Configure + prepare + generate |
| `Frame` | `crates/larp-gpu/src/fsrfg.rs:292` | Per-frame inputs |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `frame_generator = fsr` | (see dlssfg) | Picks this generator | `crates/larp-gpu/src/dlssfg.rs:230` |
| `allow_async` | false | No async compute for FSR | `crates/larp-gpu/src/fsrfg.rs:389` |
| `HEADERS_VERSION` | 4.0.2 | FidelityFX FG headers | `crates/larp-gpu/src/fsrfg.rs:51` |
| Generated frames | 1 | Always 2x | `crates/larp-gpu/src/fsrfg.rs:437` |

## Log messages
None directly; failures are returned as text and logged by `dlssfg` as `FSR frame generation: <why> ...` (`crates/larp-gpu/src/dlssfg.rs:1452`, `:1798`). One warning here: `FSR frame generation: the context could not be destroyed` (`crates/larp-gpu/src/fsrfg.rs:286`).

## Performance
- All FSR work is on the graphics queue in the same list as the picture copy (`crates/larp-gpu/src/dlssfg.rs:1702-1770`); on a GPU-limited RTX 2070 it directly lowers the real frame rate. The context's video memory is logged at creation (`card_memory_mb`, `crates/larp-gpu/src/dlssfg.rs:1464`).
- Context remade on size/flag change only.

## Risks, bugs and oddities
1. **No async compute** (`crates/larp-gpu/src/fsrfg.rs:389`): simpler and safe, but FSR's work cannot overlap the next frame's rendering. Confidence high (design choice).
2. **`meters = 0`** (`crates/larp-gpu/src/fsrfg.rs:416`): relies on the runtime treating 0 as "default unit" **(unsure)** of the exact effect on FSR 4's camera handling.
3. **`frame_ms` passed in is the raw last step** from `dlssfg` (`crates/larp-gpu/src/dlssfg.rs:1701`), so one hitch gives FSR a large frame time for one frame. Low impact.

## How it could be improved
1. **Allow async compute** (`allow_async = true` with a compute queue) so FSR overlaps the next frame **[low-end] [stutter]**. Impact medium, effort large (needs queue sync in `dlssfg`).
2. **Pass a smoothed frame time** (the pacing interval) instead of the raw step **[visual]**. Impact low, effort small.
3. **Pass the HUD-less picture and UI to FSR** only if the layer ever lets AMD present; not needed now **[maintainability]**.

## Related
- [[larp-gpu - dlssfg (frame generation and pacing)]]
- [[larp-gpu - ffx]]
- [[larp-gpu - fsr]]
