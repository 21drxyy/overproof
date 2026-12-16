---
crate: shaders
files:
  - shaders/replace/07c93bfb77fecebb.compute.hlsl (4110 lines)
  - shaders/replace/96ccb14ef981fd85.compute.hlsl (7451 lines)
  - shaders/replace/0e64f14fae060d04.compute.hlsl (5869 lines)
  - shaders/replace/002e93a6cc2aa355.compute.hlsl (4505 lines)
  - shaders/replace/dbdbf36298727135.compute.hlsl (8490 lines)
  - shaders/replace/559d9f0184e15fe3.compute.hlsl (2287 lines)
  - shaders/replace/4e816e1ef600ddcf.compute.hlsl (2201 lines)
  - shaders/replace/b1eb5db361c10621.compute.hlsl (1572 lines)
  - shaders/replace/c07823591d4c66c0.compute.hlsl (1576 lines)
  - shaders/replace/32ed072b9f845048.compute.hlsl (157 lines)
lines: 38218
tags: [audit, audit/shaders, topic/shadows, topic/ray-tracing, topic/lights]
aliases: [CS_TraceShadowRays, local light shadows, lamp shadows, headlight shadows, shadow-mask atlas, shadow atlas, issue 2806, TraceShadowRays_Fullres, Checkerboard shadows, laser light shadow]
---
# Replacement shaders, part 2: local-light shadows and the shadow-mask atlas

**In one paragraph:** Local lights (street lamps, headlights, interior lights) get ray-traced shadows written into a **shadow-mask atlas**, a big texture holding one shadow byte per pixel per light tile. Five **CS_TraceShadowRays** programs (Full, Half, Quarter, Eighth, FullAdaptive) cannot be translated at all, because the console code reads the ray-tracing structure's memory directly; the replacements make them work by tracing with D3D12 ray queries through the shared include `trace_shadow_rays.hlsli`. Two more trace variants (Checkerboard, Fullres), two filters that clean up the atlas, and a laser-light shadow tracer complete the set. Several of these also change the atlas byte layout (issue #2806) so the PC tiled-lighting pass reads it correctly. General mechanism: [[shaders - how replacement shaders work]].

## At a glance
| | |
|---|---|
| Job | Ray-traced shadows of local lights, and filtering of the shadow atlas |
| Runs on | GPU, every frame when lit local lights with shadows are on screen (night, interiors) |
| Hot path? | Yes at night and in interiors |
| Depends on | `shaders/replace/trace_shadow_rays.hlsli`, [[larp-gpu - rt (host ray tracing)]] (structures in view-heap slots, `heap` line), `.interface` files |
| Used by | Tiled deferred lighting (reads the atlas byte as visibility) |

## How it works
1. The five CS_TraceShadowRays programs do not translate, so each ships an `.interface` (group base at dword 7, strides, two samplers) and a `.views` with view 0 at root parameter 1 dword 24 plus `heap` ([[shaders - how replacement shaders work]]).
2. For each light record, the ray traces either the structure in the record's **view-heap slot** (`ResourceDescriptorHeap[slot]`, record +0x60 bits 0-23) or, when that slot is 0, the pass's **fixed view** (`t248`). A slot is traced only if `shows_structure(slot)` says the layer marked it as a structure (`shaders/replace/trace_shadow_rays.hlsli:57-59`): reading another kind of view as a structure page-faulted or hung AMD RDNA 2 at the world's first frames.
3. The trace is `shadow_rays_trace` (`shaders/replace/trace_shadow_rays.hlsli:629-688`): accept-first, back-face cull, mask 0xD5, and the game's alpha test (`shadow_rays_body_at`) for non-opaque candidates, capped at 65,534 candidates.
4. **Issue #2806, atlas byte layout:** the console stores `min(class,3) << 6 | round(63*sqrt(v))`; the layer stores `round(63*sqrt(v)) << 2 | min(class,3)` so the PC tiled-lighting pass can read the byte as plain visibility (`byte/255`). Every writer and reader of the atlas uses the layer's layout: the five trace programs, the two filters below, and the translated writers `e6ac855a4cddb16d` and `eb9a057a81d18c42` (`shaders/replace/07c93bfb77fecebb.compute.hlsl:22-27`, `crates/larp-shader/src/emit/by_hash/code.rs`).

## Catalogue
Origin codes: **HW** hand-written; **HP** structured hand port; **TR** translation turned into HLSL with walks hand-replaced by ray queries; **TS** translation turned into HLSL of the translator's own substitution; **PI** patched translation decompiled, using the shared include, with `.interface`.

| Hash | Stage | Lines | Console program / effect | What it fixes or speeds up | Origin | Cost or risk on an RTX 20 card |
|---|---|---|---|---|---|---|
| `07c93bfb77fecebb` | compute | 4,110 | CS_TraceShadowRays_Full: local-light shadows into the atlas, full rate | Makes an untranslatable program run; 2 trace copies (heap slot / fixed view) via the include; #2806 layout; vector loads and cached shifts (#3765) | PI | Moderate-high: alpha body per candidate. Every thread writes `_79[1024]` then all read it after a barrier (`:4070-4083`), likely faithful (low) |
| `96ccb14ef981fd85` | compute | 7,451 | CS_TraceShadowRays_Eighth (1/8 rate) | Same; plus pre-branch ballots (#3958) | PI | 7k flat lines; LDS store by several lanes to one index then read with no barrier (`:7294-7311`, low-medium, console pattern) |
| `0e64f14fae060d04` | compute | 5,869 | CS_TraceShadowRays_Quarter (1/4 rate) | Same | PI | LDS min/max/add reduction with no barrier (`:5582-5608`, medium; works in practice on NVIDIA) |
| `002e93a6cc2aa355` | compute | 4,505 | CS_TraceShadowRays_Half (1/2 rate) | Same | PI | `_79[512]` written in a branch by several lanes and read by all with no barrier (`:4442-4453`, low) |
| `dbdbf36298727135` | compute | 8,490 | TraceShadowRays_FullAdaptive: trace 1 for every lane, trace 2 (the light's own geometry) only in waves where trace-1 results differ | Same, 4 trace copies; record +0x6C bit 21 test taken as true for every lane (`:40-41`) | PI | Two traces in divergent waves; `_77[640]` with 1 dword used. Trace 2 relies on console hit kind 0xFE = host front face ("not established", `:43-45`) |
| `559d9f0184e15fe3` | compute | 2,287 | CS_TraceShadowRays_Checkerboard: one ray per checkerboard pixel, the other filled from neighbours via an f16 depth tile in LDS | 1 walk to query; LDS bytes only the walk wrote set to f16 +infinity (`:83-96`) | TR | Cheap opaque any-hit ray. **No barrier** between neighbour tile writes and reads (`:1869, :2166` vs `:2174`, medium) |
| `4e816e1ef600ddcf` | compute | 2,201 | TraceShadowRays_Fullres: per pixel of an 8x8 tile, then tile min occluder distance and average visibility | 1 walk to opaque query; walk-only LDS meetings removed | TR | Cheap ray. **Bug (high confidence):** the console's 64-lane tile reductions run as two 32-lane host waves and are never merged, so the tile result uses only pixel rows 0-3 (`:1761-1824`; the header admits it at `:47-50`) |
| `b1eb5db361c10621` | compute | 1,572 | (not named) Shadow-mask atlas spatial filter: 8 rotated depth/normal-weighted taps per pixel, re-packs the byte | Wave exchanges collapsed into one `xch[64]` LDS exchange and 1 barrier; #2806 layout (`:97-101`) | HP (register-level: every thread runs every branch with selects) | ~50 loads per lane, high register use; writes packed bits through `RWTexture2D<float4>` via `asfloat` (format must pass bits, medium) |
| `c07823591d4c66c0` | compute | 1,576 | (not named) Shadow-mask atlas filter/upsample, 2 tile records per group | Same approach as b1eb; #2806 layout | HP (register-level) | Wasted ALU on both sides of every branch; float adds of raw integers depend on denormal handling ("not established", `:91-98`) |
| `32ed072b9f845048` | compute | 157 | LaserLightShadowRaytracing: one ray per laser light, writes hit t + 0.04 or FLT_MAX | From the translator's substitution | TS | Trivial. May duplicate the translator if `table.rs` still has the entry (unsure) |

## File by file
- The five CS_TraceShadowRays files are decompiled patched translations: header (what changed, departures), helper declarations, `#include "trace_shadow_rays.hlsli"`, a long flat `main` that sets up `ShadowRaysPass` per lane, calls `shadow_rays_trace` once or twice per trace, then reduces and writes the atlas with atomics.
- `559d9f0184e15fe3` and `4e816e1ef600ddcf` are smaller translations with one opaque ray each.
- `b1eb5db361c10621` and `c07823591d4c66c0` are register-level translations with the wave tricks removed; no ray tracing.
- `32ed072b9f845048` is a tiny opaque tracer.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `ShadowRaysPass` | `shaders/replace/trace_shadow_rays.hlsli:77` | Per-lane inputs to the alpha body (records slot, palette slot, owner keys, LOD scale) |
| `shadow_rays_trace` / `_at` | `shaders/replace/trace_shadow_rays.hlsli:629, 684` | The ray query and candidate loop |
| `shows_structure` | `shaders/replace/trace_shadow_rays.hlsli:59` | Skip slots not marked as structures |
| `xch[64]` | `b1eb5db361c10621` / `c07823591d4c66c0` | Single LDS exchange replacing per-tap wave readlanes |

## Settings and environment variables
None in the shaders. Baked constants: candidate cap 65,534, mask 0xD5, `SHIFT_STRUCTURE` 0x80, `TITLE_LIMIT` 606,782 (`shaders/replace/trace_shadow_rays.hlsli:57-58, 645`).

## Log messages
Generic `shader does not translate: its replacement's interface is made ...` (debug) and `shader replaced` lines ([[shaders - how replacement shaders work]]).

## Performance
- The ray itself is cheap (accept-first). The cost is the alpha body per see-through candidate: ~20 dependent loads, a texture-size query and 1-2 texture samples (`shaders/replace/trace_shadow_rays.hlsli:124-571`).
- Rate variants (Full, Half, Quarter, Eighth) are chosen by the game. On a GPU-limited card the Eighth/Quarter variants are much cheaper.
- The two atlas filters are ALU heavy because they are register-level translations (every thread runs every region).

## Risks, bugs and oddities
1. **`4e816e1ef600ddcf` half-tile reductions** (high confidence): tile min/average use only one 32-lane wave's pixels. Visible as wrong per-tile shadow values for local lights. `shaders/replace/4e816e1ef600ddcf.compute.hlsl:1761-1824`.
2. **Missing barriers around group-shared memory** in `559d9f0184e15fe3`, `0e64f14fae060d04`, `96ccb14ef981fd85`, `002e93a6cc2aa355`: they rely on a 32-lane wave executing in lockstep, which HLSL does not promise (NVIDIA Volta and later can diverge). Medium; usually works.
3. **Atlas written as float bits** through `RWTexture2D<float4>` (`b1eb5db361c10621:423,1561`): correct only if the host view format passes bits through. Medium.
4. Oversized group-shared arrays with one word used (`dbdbf36298727135` `_77[640]`, `002e93a6cc2aa355` `_79[640]`). Low.

## How it could be improved
1. **[visual] [stability]** Fix `4e816e1ef600ddcf`: merge the two host-wave partial results through LDS (InterlockedMin on the float bits for non-negative distances, two sum slots) before lane 0 writes the tile. Impact medium (correct local-light shadows); effort small.
2. **[stability]** Add `GroupMemoryBarrierWithGroupSync()` (or replace LDS reductions with `WaveActiveMin/Max/Sum`) in the four files above. Impact low-medium; effort small.
3. **[low-end]** Lower the candidate cap in `trace_shadow_rays.hlsli:645` as a low-end option (one edit covers all five programs). Impact medium-high at night in vegetation; effort small.
4. **[low-end]** Option to remap `CS_TraceShadowRays_Full`/`FullAdaptive` to the `_Quarter` or `_Eighth` code. Impact high for night scenes; effort medium **(unsure the outputs line up)**.
5. **[low-end]** Rewrite `b1eb5db361c10621` and `c07823591d4c66c0` as structured code with real branches and a tap loop. Impact medium (they run every frame lights are on); effort medium.

## Related
- [[shaders - how replacement shaders work]] (the include `trace_shadow_rays.hlsli` is described there)
- [[shaders - catalogue 1 (sun and directional shadows)]]
- [[shaders - catalogue of every replacement]]
- [[larp-gpu - rt (host ray tracing)]]
