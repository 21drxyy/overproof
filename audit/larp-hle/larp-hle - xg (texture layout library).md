---
crate: larp-hle
files:
  - crates/larp-hle/src/modules/xg.rs (662 lines)
lines: 662
tags: [audit, audit/larp-hle, topic/textures, topic/streaming]
aliases: [xg_xs.dll, XG, XGCreateTextureComputer, XGSuggestSwizzleMode, texture computer, swizzle, tiling, detile, texture layout, mip tail, 64KB tiles, texture streaming]
---
# Console texture layout library (xg_xs.dll)

**In one paragraph:** Console GPUs store textures "swizzled" (pixels rearranged into tiles so the GPU reads them faster). Games ask a console library, `xg_xs.dll`, questions like "which tiling mode should this texture use?", "how big is it and where does each mip level start?", and "copy these plain (linear) pixels into the tiled layout" (or back out). This file answers those questions using Overproof's texture-format code in [[larp-formats - texture]]. It matters for **texture streaming**: when the game streams textures in while you drive, it can use these copies on the CPU, so their speed and correctness affect pop-in and scrambled textures.

## At a glance
| | |
|---|---|
| Job | Emulate `xg_xs.dll`: suggest swizzle mode, create "texture computer" objects that report layouts and tile/detile data |
| Runs on | Whatever title thread calls it (likely its streaming/loading threads **(unsure)**) |
| Hot path? | Possibly, during texture streaming: each `copy_into`/`copy_from` touches every byte of a mip |
| Depends on | [[larp-formats - texture]] (`Texture`, `Layout`, `tile`, `detile`, `offset`) |
| Used by | Title code (imports `XGCreateTextureComputer` and `XGSuggestSwizzleMode`, `xg.rs:6-9`) |

## How it works
1. **`XGSuggestSwizzleMode`** (`xg.rs:72-86`) returns `0x100 | mode` using `suggested` (`xg.rs:58-68`): linear for 1D textures, `SW_64KB_Z_X` for depth targets, `SW_64KB_R_X` for render targets, otherwise `SW_4KB_S`. This is the rule of the library's *older* function; the file warns to revisit it if streamed textures come out scrambled (`xg.rs:54-57`).
2. **`XGCreateTextureComputer`** (`xg.rs:104-135`) takes a D3D12-style resource description (`ResourceDesc`, `xg.rs:24-41`; layout field `0x100 | swizzle`, `1` row major, `0` pick one), builds a `Texture` (`texture`, `xg.rs:137-163`; 1D/2D/3D only; at most 15 mips) and returns a reference-counted `Computer` object with a 13-slot method table (`xg.rs:584-598`).
3. **Layout** (slot 0x10, `layout`, `xg.rs:292-331`) fills a 0x1b40-byte structure: total size and alignment, up to 4 planes (data, depth, stencil), each with up to 15 mips (`mip_out`, `xg.rs:233-276`: offset, size, pitch, padded sizes, whether the mip is in the packed "tail", tail position for 3D). Tail mips report a 256-byte swizzle mode (`tail_swizzle`, `xg.rs:224-231`).
4. **Copies** (slots 0x40 into tiled, 0x48 out of tiled, `xg.rs:375-443`): `copy_args` (`xg.rs:343-364`) maps the subresource index to plane/mip/slice and computes how many bytes each side touches; then `Layout::tile` / `detile` does the work. Failures log a warning.
5. **64 KiB tiling** (slot 0x50, `tiling`, `xg.rs:470-539`): for 2D 64 KiB modes only (others `E_FAIL`, 3D `E_NOTIMPL`), reports total tiles, the packed mip tail, tile shape and per-subresource tile starts. Used for reserved/tiled resources (partially resident textures).
6. **Element offset** (slot 0x30, `element_offset`, `xg.rs:545-570`): byte offset of one texel; the title reads a 128x4 texture on the CPU through it. Returns 0 outside the texture (an error returned as an offset once made the title read wild memory, `xg.rs:541-544`).
7. Other slots (size, alignment, mip offset, element coordinate, view descriptor, tiled-resource query) log "method not implemented" and return `E_NOTIMPL` (`xg.rs:572-577`).

## File by file
- **`xg.rs`** (662 lines): all of the above. One test (`xg.rs:611-662`): a GFX10 3D "cloud" texture (64x64x32, 7 mips) written mip by mip through `copy_into`, an element offset check, and every mip read back unchanged through `copy_from` (issue #991).

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `ResourceDesc` | `xg.rs:24-41` | Title's texture description |
| `suggested`, `XGSuggestSwizzleMode` | `xg.rs:58-86` | Swizzle choice |
| `Computer`, `XGCreateTextureComputer`, `texture` | `xg.rs:88-163` | Texture computer object |
| `MipOut`, `PlaneOut`, `LayoutOut`, `layout`, `mip_out` | `xg.rs:167-331` | Layout report |
| `copy_into`, `copy_from`, `copy_args` | `xg.rs:333-443` | Tile / detile |
| `tiling` | `xg.rs:461-539` | 64 KiB tile info |
| `element_offset` | `xg.rs:545-570` | One texel's offset |

## Settings and environment variables
None. Constants: `MIPS = 15` (`xg.rs:165`), `TILE = 64 KiB` (`xg.rs:461`).

## Log messages
| Message | Level | Meaning |
|---|---|---|
| `texture computer: no layout for the description` | warn | Unsupported dimension, layout value or too many mips |
| `texture computer: made` | trace | Computer created (size, format) |
| `texture computer: copy into a texture failed` / `copy out of a texture failed` | warn | Tile/detile error; texture may be garbage |
| `texture computer: texel outside its texture` | warn | Element offset out of range |
| `texture computer: method not implemented` | warn | Unused slot called |

## Performance
- Each computer is a heap object built per texture description; creating one computes the full layout (cheap compared with copying).
- `copy_into`/`copy_from` cost is proportional to the mip size and depends entirely on how fast `Layout::tile`/`detile` in [[larp-formats - texture]] are (not in this file). If the title streams textures through these calls on its streaming threads, slow tiling means textures arrive later, which shows up as **pop-in while driving** on the owner's PC **(unsure how much of this title's streaming uses CPU tiling versus GPU copies)**.
- No locks, no threads. Video memory: none directly (it writes into title memory that later becomes GPU memory).

## Risks, bugs and oddities
1. **Swizzle suggestion uses the older rule** (`xg.rs:54-57`); wrong choices would scramble streamed textures. Medium (self-flagged).
2. **3D tiling not implemented** (`xg.rs:484-486`). Low for this title.
3. **No bounds check of title buffers** beyond trusting sizes from the layout (`xg.rs:392-398`, `429-435`), as the real library. Low.
4. Unimplemented slots return `E_NOTIMPL` and log every call. Low.

## How it could be improved
1. **[pop-in] [low-end]** Profile `tile`/`detile` in [[larp-formats - texture]] and add fast paths (whole 256-byte/4 KiB micro-tile copies with SIMD, or parallel slices) so streamed textures are ready sooner on a 6-core CPU. Impact potentially medium for pop-in, effort medium.
2. **[pop-in]** Add a debug counter of bytes tiled per second and time spent, to find out whether CPU tiling is actually on the streaming critical path. Impact enabling, effort small.
3. **[visual]** Verify `suggested` against the newer library's rule with captured textures. Impact low to medium, effort medium.

## Related
- [[larp-formats - texture]]
- [[larp-gpu - host]]
