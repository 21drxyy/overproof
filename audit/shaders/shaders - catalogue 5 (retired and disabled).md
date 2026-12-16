---
crate: shaders
files:
  - shaders/replace/64ea0f3428db6a24.pixel.hlsl (5 lines)
  - shaders/replace/6539386abadf88c7.pixel.hlsl (5 lines)
  - shaders/replace/43e24028d4a1faef.pixel.hlsl (464 lines)
  - shaders/replace/43fc2af1f70920f1.pixel.hlsl (257 lines)
  - shaders/replace/456f02b52910aabc.pixel.hlsl (309 lines)
  - shaders/replace/2d0cace65bc05bb2.pixel.hlsl (108 lines)
  - shaders/replace/e732a8b4bea4c0dd.vertex.hlsl (84 lines)
  - shaders/replace/1d7b30217b395cd8.vertex.hlsl (2 lines)
  - shaders/replace/23f70fe3863757dc.vertex.hlsl (2 lines)
  - shaders/replace/25ebc92075b62822.vertex.hlsl (2 lines)
  - shaders/replace/72c739b61097456d.vertex.hlsl (2 lines)
  - shaders/replace/f841ad74ec6e7367.mesh.hlsl (4 lines)
  - shaders/replace/5bd95fdec765c0d6.mesh.hlsl (5 lines)
  - shaders/replace/6697dff15287e544.compute.hlsl (3 lines)
  - shaders/disabled/89a622617919c92a.mesh.hlsl (14 lines)
  - shaders/disabled/adc5c689b0552cc2.mesh.hlsl (14 lines)
  - shaders/disabled/a6a6702e5c2a8ba9.mesh.hlsl (983 lines)
  - shaders/disabled/b7a81f5b96f4ca93.mesh.hlsl (362 lines)
lines: 2625
tags: [audit, audit/shaders, topic/retired-shaders, topic/foliage, topic/gbuffer]
aliases: [retired shaders, disabled shaders, RETIRED list, retired_shaders.rs, USER_ZERO, issue 2811, issue 16, vertex explosions, foliage mesh shader, ped mesh shader, zero-GS rectangle, tiled light rectangles, depth of field composite, hair strand vbuffer, nightclub fog bright blocks, issue 663, issue 675]
---
# Replacement shaders, part 5: retired and disabled

**In one paragraph:** These 18 shaders are **never used**. 14 sit in `shaders/replace/` and are still compiled by the build, but the layer skips them by name at load time because they shipped broken (`crates/larp-gpu/src/retired_shaders.rs:5-30`). The 4 in `shaders/disabled/` are not built at all. They are kept as starting points: most were real speed-ups (exact mesh output counts, no geometry shader for tile rectangles, native `discard`), and fixing their specific bug would bring that speed back. General mechanism: [[shaders - how replacement shaders work]].

## At a glance
| | |
|---|---|
| Job | None at run time (kept for reference and revival) |
| Runs on | Nothing (build compiles the 14 in `replace/`) |
| Hot path? | No |
| Depends on | `retired_shaders.rs`, includes `tiled_light_rect.hlsli`, `ped_mesh_common.hlsli`, `prop_foliage_gbuffer.hlsli`, `volumetric_froxel_march.hlsli`, `shaders/disabled/foliage_mesh_common.hlsli` |
| Used by | Nobody |

## Why they were retired
1. **Issue #16, "vertex explosions" on palms, plants and ground cover (v0.4.6-v0.4.8):** the four mesh shaders in `shaders/disabled/`. Confirmed bug in `foliage_mesh_common.hlsli` and `a6a6702e5c2a8ba9`: with packed meshlets (`packShift != 0`) the meshlet is chosen from the vertex-side `subV` but triangles index with `localP/subP` and per-meshlet strides, so triangles join the wrong vertices (`shaders/disabled/foliage_mesh_common.hlsli:838-840, 928-936, 963`; `shaders/disabled/README.md:11-15`). `b7a81f5b96f4ca93` was removed in the same user test and was "not shown to be faulty" (`shaders/disabled/README.md:9`).
2. **Issues #109, #123, #31, #63, #80 (black objects, red foliage flicker, tree model swapping on NVIDIA):** hand-written **graphics-stage** replacements read the per-draw "user data" constants straight from constant-buffer rows. The layer's fix #2811 ("USER_ZERO" on NVIDIA) works by changing how translated code reads those values, so these hand-written files bypass it (`crates/larp-gpu/src/retired_shaders.rs:11-27`). The two foliage pixel shaders were also orphaned when their mesh shaders were disabled.
3. **Issues #663, #675:** the 0.6.0 local-light volumetric march `6697dff15287e544` left **bright blocks in nightclub fog** (`crates/larp-gpu/src/retired_shaders.rs:28-29`).

## Catalogue
| Hash | Stage | Lines | Effect | What it sped up or fixed | Origin | Why retired / risk if revived |
|---|---|---|---|---|---|---|
| `64ea0f3428db6a24` | pixel | 5 | PS_PropFoliageDeferredTo_GBuffer (rigid foliage G-buffer); wrapper of `prop_foliage_gbuffer.hlsli` with offsets 192/320 | Native `discard`, `ddx_coarse` instead of 31 quad swizzles, skips zero-weight voxel taps | HW | USER_ZERO bypass + orphaned; hard-coded `SamplerDescriptorHeap[82,75,67]` |
| `6539386abadf88c7` | pixel | 5 | Same, skinned foliage (offsets 224/384) | Same | HW | Same |
| `43e24028d4a1faef` | pixel | 464 | PS_DeferredTextured: main PBR G-buffer pixel shader for buildings, props, roads, vehicles (~95 draws/frame, 0.452 ms per header) | Removes software `cmp_class`, f16 round trips, quad-read derivatives | HW | USER_ZERO bypass; hard-coded sampler indices 66/67/75/82 |
| `43fc2af1f70920f1` | pixel | 257 | PS_DeferredTexturedStdNC: terrain/ground-cover G-buffer (paired with mesh `a6a6702e5c2a8ba9`) | Removes f16 round trips, ballot and quad emulation | HW | USER_ZERO bypass; hard-coded samplers 67/82; LOD computed after the first discard |
| `456f02b52910aabc` | pixel | 309 | PS_CompositeIndirectDrawBlend: depth-of-field bicubic composite (with VS `e732a8b4bea4c0dd`) | Early discards, near-field fast path | HP | USER_ZERO bypass (`:78-79`) |
| `2d0cace65bc05bb2` | pixel | 108 | PS_HairStrandVBuffer: hair visibility buffer (packed depth/instance/strand) | Early discard; i64 packing as 32-bit ops | HP | USER_ZERO bypass; one load skips the offset clamp (`:80`, low) |
| `e732a8b4bea4c0dd` | vertex | 84 | VS_TileGridDefaultPass: expands DOF tile rectangles to 2 triangles without a geometry shader | Removes the rect-list geometry shader | HW | USER_ZERO bypass; the zero-GS host path is gated on this being active, so the GS path runs instead |
| `1d7b30217b395cd8` | vertex | 2 | Tiled-lighting rectangle VS (include `tiled_light_rect.hlsli`) | No geometry shader; culled tiles as NaN positions | HW | USER_ZERO bypass |
| `23f70fe3863757dc` | vertex | 2 | Same | Same | HW | Same; mask textures read as float then `asuint` (unsure if formats match) |
| `25ebc92075b62822` | vertex | 2 | Same | Same | HW | Same; divides by `cbVpt` when the host already expanded to 6 (low) |
| `72c739b61097456d` | vertex | 2 | Same | Same | HW | Same |
| `f841ad74ec6e7367` | mesh | 4 | MS_VS_PedTransformPreSkinD (TANGENT0/1 variant), via `ped_mesh_common.hlsli` | Exact output counts, early kill, coalesced loads, ~35% fewer instructions | HW | USER_ZERO bypass |
| `5bd95fdec765c0d6` | mesh | 5 | Same, TEXCOORD13/19 decal-UV variant | Same | HW | Same |
| `6697dff15287e544` | compute | 3 | Volumetric froxel light march (tile stride 16), via `volumetric_froxel_march.hlsli` | Hand port of the local-light fog march | HW | Bright blocks in nightclub fog (#663, #675). The include's `rw3d` read-modify-write has no atomics and may race (`shaders/replace/volumetric_froxel_march.hlsli:1583-1587`, unsure if this is the cause) |
| `89a622617919c92a` | mesh (disabled) | 14 | Skinned 4-bone prop foliage with wind, via `foliage_mesh_common.hlsli` | Replaced a 10,961-line translation | HW | #16 packed-meshlet bug |
| `adc5c689b0552cc2` | mesh (disabled) | 14 | Rigid prop foliage (indirect meshlet lists) | Replaced a 10,305-line translation | HW | #16 packed-meshlet bug |
| `a6a6702e5c2a8ba9` | mesh (disabled) | 983 | Ground-cover instanced mesh shader (grass), full 5-stage wind for two frames | Exact counts, integer division, hoisted wind/PRNG | HW | #16 packing bug; also heap indices **not clamped** (`:74, :83, :181...`), hard-coded samplers 64-67, `packCount` underflow when flag 0x08000000 is clear (`:430-436`, medium) |
| `b7a81f5b96f4ca93` | mesh (disabled) | 362 | Standard deferred-PBR meshlet shader (paired with `43e24028d4a1faef`) | 1,396 -> ~420 lines, exact counts | HW | Removed with the others; ignores the `Other(259)` byte bias on root SRV `t3` (`:155-221`), a plausible cause of misplaced vertices (medium) |

## File by file
Wrappers (2-14 lines) only set `#define`s and include a shared body; the bodies are described in [[shaders - how replacement shaders work]]. `43e24028d4a1faef`, `43fc2af1f70920f1`, `456f02b52910aabc`, `2d0cace65bc05bb2`, `e732a8b4bea4c0dd`, `a6a6702e5c2a8ba9` and `b7a81f5b96f4ca93` are complete files.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `RETIRED` | `crates/larp-gpu/src/retired_shaders.rs:5` | The 18 names skipped at load |
| `retired()` | `crates/larp-gpu/src/shader_replace.rs:621` | Whole-name match (`<hash>.<stage>.`) |

## Settings and environment variables
None. There is no switch to re-enable a retired file; it must be removed from `RETIRED`.

## Log messages
None: retired files are skipped silently before loading (`crates/larp-gpu/src/shader_replace.rs:634`).

## Performance
No run-time cost. Build cost: the 14 in `replace/` are compiled by DXC on every clean build (`apps/larp/build.rs:209-247`).

## Risks, bugs and oddities
1. Retired files still compile and ship in `shader-replace/`; anyone reading the folder sees them as live. High confidence, low impact.
2. The USER_ZERO cause is shared by 13 files, so one helper that reads user data the way the #2811 fix expects would allow reviving all of them. `7c649c422f6208e4` (still active, [[shaders - catalogue 4 (volumetrics, water, decals, post and utility)]]) uses the same pattern.
3. `e71c92f2a86c8760` (the stride-24 sibling of `6697dff15287e544`) is named in the include but has no file here, so it is translated normally.

## How it could be improved
1. **[low-end]** Revive the four zero-geometry-shader tile rectangle VSs and `e732a8b4bea4c0dd` after routing user data through the USER_ZERO-safe path: geometry shaders are slow on NVIDIA, and these run for 240 pipelines. Impact medium; effort medium.
2. **[low-end] [pop-in]** Revive the foliage/ground-cover mesh shaders with the packing bug fixed (derive indexing from `packV/packP`), heap indices clamped, samplers from the table, and the `t3` bias added. Foliage is a large share of draws in the open world; the translations are 10,000+ lines each. Impact medium-high; effort large; must be checked at the gas station with plants as `shaders/disabled/README.md:14-15` says.
3. **[maintainability]** Move retired `.hlsl` files to `shaders/disabled/` (or have `build.rs` skip `RETIRED`) so the build and the folder reflect what runs. Effort small.

## Related
- [[shaders - how replacement shaders work]]
- [[shaders - catalogue of every replacement]]
- [[larp-gpu - pipeline host (host PSO building and root signatures)]]
