---
crate: shaders
files:
  - shaders/replace/3592426e3e9142d8.compute.hlsl (9054 lines)
  - shaders/replace/aeb93e0888250bd3.compute.hlsl (4562 lines)
  - shaders/replace/b58eb3ca6ee46427.compute.hlsl (8200 lines)
  - shaders/replace/a74a0746279f960d.compute.hlsl (3851 lines)
  - shaders/replace/5f13c9550dc4ab39.compute.hlsl (219 lines)
  - shaders/replace/f607780aa8e502d0.compute.hlsl (293 lines)
  - shaders/replace/36f04a4ed0ad1d9b.compute.hlsl (3146 lines)
  - shaders/replace/3d121c93c7f9a057.compute.hlsl (1632 lines)
  - shaders/replace/6d7fe7745ab9c6d8.compute.hlsl (11999 lines)
  - shaders/replace/41d9434155880e8a.compute.hlsl (8591 lines)
  - shaders/replace/8e5d070d8d4793ea.compute.hlsl (11861 lines)
  - shaders/replace/08e50a381bf0a55d.compute.hlsl (6103 lines)
  - shaders/replace/381ef16494cc782d.compute.hlsl (11913 lines)
  - shaders/replace/0fa0a1fcb90a8d21.compute.hlsl (6119 lines)
  - shaders/replace/f22a76fcb967ee59.compute.hlsl (4078 lines)
  - shaders/replace/306e8053bb5c7b83.compute.hlsl (4022 lines)
  - shaders/replace/9ac4b1d124bf5473.compute.hlsl (2866 lines)
  - shaders/replace/3adb6fc86da11a5b.compute.hlsl (2826 lines)
  - shaders/replace/d5f6125b52723fc9.compute.hlsl (5243 lines)
  - shaders/replace/ca91c1392fd098a4.compute.hlsl (5244 lines)
  - shaders/replace/f76abe011ea678b3.compute.hlsl (3418 lines)
  - shaders/replace/0f9382de73901605.compute.hlsl (3419 lines)
  - shaders/replace/c44697c4f620d86e.compute.hlsl (1936 lines)
  - shaders/replace/be1e7049f0bd75d0.compute.hlsl (1939 lines)
  - shaders/replace/645f920002a6a43f.compute.hlsl (1938 lines)
  - shaders/replace/47c46db387f30d7e.compute.hlsl (1956 lines)
  - shaders/replace/be59cd593738e557.compute.hlsl (1819 lines)
  - shaders/replace/02737aba304c298a.compute.hlsl (414 lines)
  - shaders/replace/2dc364df5d3278b8.compute.hlsl (748 lines)
  - shaders/replace/940c2635dc1312f4.compute.hlsl (880 lines)
  - shaders/replace/34fb51b8a0312e82.compute.hlsl (586 lines)
  - shaders/replace/f0c91b4d2578f5bf.compute.hlsl (1017 lines)
lines: 136944
tags: [audit, audit/shaders, topic/global-illumination, topic/reflections, topic/ray-tracing, topic/gpu-performance]
aliases: [GI, global illumination, ray-traced reflections, PPR_Raytrace, screen probes, irradiance cache, RaytraceVBuffer, GatherVBuffer, DeferredGather, GatherAlphaVBuffer, FORCE_NON_OPAQUE, radiance probes, temporal GI, material masks, promoted bindings, LARP_PROMOTE_BINDINGS]
---
# Replacement shaders, part 3: global illumination, reflections and probes

**In one paragraph:** These 32 replacements cover the game's ray-traced indirect light ("GI", light bouncing off surfaces) and reflections. Most trace rays and write a compact **hit record** or **V-buffer** (instance, triangle, barycentrics, distance) that a later pass shades; some trace from **probes** (points in space that store incoming light) or from **screen probes**; one is the ray-traced **reflections** pass. Four hand-written ones resolve and accumulate the GI result and classify materials, and run only with "promoted bindings" on. These are the passes whose noisy output DLSS Ray Reconstruction cleans up, and the ones that look grainy while turning. General mechanism: [[shaders - how replacement shaders work]].

## At a glance
| | |
|---|---|
| Job | Ray-traced GI and reflection rays, probe gathers, GI resolve and accumulation |
| Runs on | GPU, every frame (probe updates may be spread over frames by the game) |
| Hot path? | Yes: closest-hit rays and forced non-opaque rays are the most expensive ray type on Turing |
| Depends on | [[larp-gpu - rt (host ray tracing)]] (structures at t248-t250, `positions` pool at u254 and instance arrays at u248/u249), [[shaders - how replacement shaders work]] |
| Used by | GI shading, DLSS Ray Reconstruction inputs ([[larp-gpu - rr (Ray Reconstruction)]]) |

## How it works (families)
- **Hit-record / V-buffer tracers** (`RaytraceVBuffer_*`, `DeferredGather_*`, `*_GatherVBuffer*`): one ray per pixel/probe texel, **closest hit** (not accept-first), writes a 3-dword record. Several read the hit triangle's vertex positions from the layer's **position pool** (`.views` `positions`) to compute a facing/normal without reading console memory (for example `shaders/replace/381ef16494cc782d.compute.views:7-12`).
- **FORCE_NON_OPAQUE sites:** many probe and screen-probe programs trace with `RAY_FLAG_FORCE_NON_OPAQUE` and mask 0xFF, t max 10,000, so **every triangle the ray touches** returns to shader code ("nearest front-face t, commit on a back face": an inside-geometry test). On first-generation RT cores this is the worst case: the hardware can do none of the triangle decisions itself.
- **Caps:** the console's walk caps are restored (0xFFFE, 0xFFFF, a title constant set to 0xFFFF, or 0xFFFFFFFF = none). Files differ on "increment then test" vs "test then increment" (off by one, harmless at 0xFFFF).
- **Translator substitutions turned into HLSL (TS)** exist "for a build whose `table.rs` no longer has the entry" (`shaders/replace/README.md:246-255`); they also replace the translator's 4096-pass guard (which ended the program) with the console's own stop.
- **Promoted-binding replacements** (`2dc364df5d3278b8`, `940c2635dc1312f4`, `34fb51b8a0312e82`, `f0c91b4d2578f5bf`) bind constant buffers and textures as native root/table descriptors via `.cbvs/.srvs/.tsrvs/.tuavs`; they are skipped when `LARP_PROMOTE_BINDINGS` is off (default on).

## Catalogue
Origin codes: **HW** hand-written; **HP** structured hand port; **TR** translation turned into HLSL with walks hand-replaced by ray queries; **TS** translation turned into HLSL of the translator's own substitution.

| Hash | Stage | Lines | Console program / effect | What it fixes or speeds up | Origin | Cost or risk on an RTX 20 card |
|---|---|---|---|---|---|---|
| `3592426e3e9142d8` | compute | 9,054 | Primary_GatherVBuffer_WithFar: probe gather (wave = probe, lane = ray), near/far/third structures, 3-dword hit record | 8 ray queries; console caps restored instead of the 4096 guard; slots hoisted, 11 wave reads removed | TS | **Very high:** all 8 sites FORCE_NON_OPAQUE closest hit; site 7 mask 0xFF uncapped (`:8301`); dead 2 KB LDS stores |
| `aeb93e0888250bd3` | compute | 4,562 | Primary_GatherVBuffer (no far structure) | 3 queries; per-lane texture reads instead of waterfall loops | TS | High: all sites forced non-opaque; site 3 effectively uncapped; on the optional `LARP_GUARD_RT_DISPATCH` list (`crates/larp-gpu/src/indirect.rs:795`) |
| `b58eb3ca6ee46427` | compute | 8,200 | IrradianceCache_GatherVBuffer_WithFar: irradiance-cache probe rays | 8 queries; slot reads 67->23, shifts 45->12 | TS | Very high (forced non-opaque, 116-byte record per candidate); stray LDS stores |
| `a74a0746279f960d` | compute | 3,851 | IrradianceCache_GatherVBuffer | 3 queries (subset of b58eb's sites) | TS | High; site 3 uncapped (`:3142`) |
| `5f13c9550dc4ab39` | compute | 219 | IrradianceCache_ShadowTrace: probe visibility to the sun (0.5 lit / 0) | 1 opaque accept-first query | TS | Cheap; dead LDS store; 64-bit divide emulation |
| `f607780aa8e502d0` | compute | 293 | IrradianceCache_ShadowTrace_WithFar | 2 opaque queries; `table.rs:13` still has its entry (may duplicate the translator, unsure) | TS | Cheap; dead LDS stores |
| `36f04a4ed0ad1d9b` | compute | 3,146 | GatherAlphaVBuffer_WithFar: GI voxel-grid cell rays along 16 directions plus an up ray | 4 queries | TS | High: 3 forced non-opaque sites |
| `3d121c93c7f9a057` | compute | 1,632 | GatherAlphaVBuffer: grid-cell rays sampling hit albedo/alpha, sky-up ray, 3D texture and counters | 2 queries; console stops restored; per-lane texture size reads | TS | Site 1 forced non-opaque; dead `_65` LDS writes |
| `6d7fe7745ab9c6d8` | compute | 11,999 | RaytraceVBuffer_RayBinning_ShaderBinning_Mixed_WithFar: reflection/GI hit V-buffer with ray and shader bins | 7 walks hand-converted to queries (the README's worked example); positions from the pool; list reads 99->30 | TR | High: closest hit with alpha bodies, 133 non-uniform indices, 9.4 KB static table `_140` |
| `41d9434155880e8a` | compute | 8,591 | RaytraceVBuffer_RayBinning_ShaderBinning_Mixed (reflections trace) | 3 queries; positions from pool; list reads 83->29 | TR | High: site 3 forced non-opaque, result depends on traversal order (admitted) |
| `8e5d070d8d4793ea` | compute | 11,861 | RaytraceVBuffer_RayBinning_ShaderBinning_Shared_WithFar (32-bit node-test form) | 7 queries; per-lane candidate fields | TR | High; 165 non-uniform indices |
| `08e50a381bf0a55d` | compute | 6,103 | RaytraceVBuffer_RayBinning_ShaderBinning_Shared | 3 queries; positions from pool | TR | High; site 3 forced non-opaque |
| `381ef16494cc782d` | compute | 11,913 | RaytraceVBuffer_ShaderBinning_WithFar: secondary-ray V-buffer with normals from the hit triangle | 7 queries; texture waterfalls made per-lane | TR | **Heaviest of the batch:** up to 3 closest-hit traces per lane, site 7 forced non-opaque; `_138` table repeats one sequence ~4 times; possible wrong normal where no position copy exists (`:121-123`, medium) |
| `0fa0a1fcb90a8d21` | compute | 6,119 | RaytraceVBuffer_ShaderBinning | 3 queries | TR | As 8e5d, smaller |
| `f22a76fcb967ee59` | compute | 4,078 | ScreenProbes_TraceRays_RayBinning_BVH_Mixed_ShaderBinning_WithFar: screen-probe GI rays with binning | 5 queries; slots read once (44->1), console stop restored | TS | Sites 4-5 forced non-opaque; dead `_48` writes |
| `306e8053bb5c7b83` | compute | 4,022 | ScreenProbes_TraceRays_RayBinning_BVH_Shared_ShaderBinning_WithFar | 5 queries; LDS stack removed | TR | Sites 4-5 forced non-opaque; 4096 guards remain in cascade/waterfall loops |
| `9ac4b1d124bf5473` | compute | 2,866 | ScreenProbes_TraceRays_RayBinning_BVH_Mixed_ShaderBinning | 3 queries; slot reads 41->15 | TR | Sites 2-3 forced non-opaque; dead `_47[512]` stores |
| `3adb6fc86da11a5b` | compute | 2,826 | ScreenProbes_TraceRays_RayBinning_BVH_Shared_ShaderBinning (32-bit form of 9ac4) | 3 queries | TR | Sites 2-3 forced non-opaque |
| `d5f6125b52723fc9` | compute | 5,243 | ScreenProbes_TraceRays_BVH_Mixed_ShaderBinning_WithFar | 5 queries; console wave64 run as two wave32 halves exchanging through LDS words 1024-1026 | TR | `_50[1027]` = 4 KB LDS for 3 useful words (occupancy); waterfall loop with ~10 barriers per pass |
| `ca91c1392fd098a4` | compute | 5,244 | ScreenProbes_TraceRays_BVH_Shared_ShaderBinning_WithFar | Same as d5f6 | TR | Sites 4-5 forced non-opaque; on the optional RT dispatch guard list (`indirect.rs:797`) |
| `f76abe011ea678b3` | compute | 3,418 | ScreenProbes_TraceRays_BVH_Mixed_ShaderBinning | 3 queries | TR | Sites 2-3 forced non-opaque; guard list (`indirect.rs:800`) |
| `0f9382de73901605` | compute | 3,419 | ScreenProbes_TraceRays_BVH_Shared_ShaderBinning | 3 queries | TR | As d5f6 (oversized LDS) |
| `c44697c4f620d86e` | compute | 1,936 | DeferredGather_Mixed: one closest-hit ray per pixel of an 8x8 tile, 3-word hit record | 1 opaque query; cap's sentinel record can no longer happen | TR | Closest hit is the dearest opaque query; record index computed in float, exact only below 2^24 (`:1917-1921`, fine at 1080p) |
| `be1e7049f0bd75d0` | compute | 1,939 | DeferredGather_Shared (same code as c446) | Same | TR | Same; cascade loops reload slots per pass |
| `645f920002a6a43f` | compute | 1,938 | DeferredGather_Mixed_Wave32 | Same | TR | Same; float index |
| `47c46db387f30d7e` | compute | 1,956 | DeferredGather_Shared_Wave32 | Same | TR | Same; 4096 guards in probe-cascade loops |
| `be59cd593738e557` | compute | 1,819 | PPR_Raytrace: **ray-traced reflections**: screen-space march first, then up to 2 reflection rays, then reads screen colour at the hit | 3 queries; translator's 4096 bound replaced by the title's `walk_cap` | TS | Closest hit with material body per candidate; dead `_50` LDS stores (`:832,1174,1324`) |
| `02737aba304c298a` | compute | 414 | ComputeClosestDepth: 8 rays around a record's normal; stores max t if >6 back-face hits (probe/surfel validity, unsure) | 1 query in an 8-ray loop; console cap dropped (admitted) | TR | 8 sequential closest-hit traces per thread; could stop after 2 misses |
| `2dc364df5d3278b8` | compute | 748 | Screen-space radiance probe GI resolve (RIS probe selection, L2 SH, sky fallback, specular probes); header: #1 compute shader by time, 0.278 ms | Collapses 3x reservoir loops, 3x SH evaluators, 2x specular samplers; native wave32 8x4 | HW | Uses promoted bindings: **only active when `LARP_PROMOTE_BINDINGS` is on**. `selectedProbe = -1` used as an index when no probe found (`:527, :612-637`, low-medium) |
| `940c2635dc1312f4` | compute | 880 | Same GI resolve, SSS/translucent variant; 0.243 ms per header | Same | HW | Promoted bindings; same -1 probe issue (`:741, :766`); edge pixels read out of bounds (`:536-538`, low) |
| `34fb51b8a0312e82` | compute | 586 | Temporal GI reprojection and accumulation (diffuse, specular, translucent); 0.207 ms per header | Batched loads, vector taps, skips history gathers when disoccluded | HW | Promoted bindings; clear path leaves some outputs stale (low); `int2()` truncation vs `floor` mismatch (`:316` vs `:266`, low) |
| `f0c91b4d2578f5bf` | compute | 1,017 | CS_GenerateMaterialMasks: material class, normals/roughness, half-res quad mask, RT reflection eligibility; 0.160 ms per header | Native wave32 quad reduction, MAT_FLAGS table instead of two 27-branch switches | HW | Promoted bindings; dead helpers; sky pixels write some outputs unclamped (`:298-306`, unsure) |

## File by file
Each row above is one file. Common layout of the translated ones: a header listing the sites (ray, flags, mask, t range, cap), the changes made and a "Not established" list; then helpers; then one flat `main` with the sites inline; output writes and wave-aggregated bin atomics at the end. The four hand-written ones are structured code with named helpers.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `rt_triangle` / position-pool reads | `6d7fe7745ab9c6d8`, `08e50a381bf0a55d`, `381ef16494cc782d`, `41d9434155880e8a`, `8e5d070d8d4793ea`, `0fa0a1fcb90a8d21` | Reads the hit triangle's vertices from `u254` through the instance array `u248+k` |
| `_138` / `_140` static tables | same files | Large constant direction/code tables (1,186-2,348 entries) |
| bin waterfall loops | end of each RaytraceVBuffer / ScreenProbes file | Wave-aggregated `InterlockedAdd` per bin |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `LARP_PROMOTE_BINDINGS` | on | Off disables `2dc364df5d3278b8`, `940c2635dc1312f4`, `34fb51b8a0312e82`, `f0c91b4d2578f5bf` | `crates/larp-gpu/src/shader_replace.rs:481` |
| `LARP_GUARD_RT_DISPATCH` | off | Optional guard covering `aeb93e0888250bd3`, `ca91c1392fd098a4`, `f76abe011ea678b3` (unsure of its exact behaviour; see the indirect note) | `crates/larp-gpu/src/indirect.rs:795-800` |
| `LARP_RT_COUNTS` (diagnostics builds) | off | Enables `u252` counters in position-reading files | per-file headers |

## Log messages
Generic replacement lines; position-reading files add `positions=read` and `+positions(u248,u254)` to `shader replaced` ([[shaders - how replacement shaders work]]).

## Performance
- **This is the biggest GPU cost centre after sun shadows.** Closest-hit rays (no early exit) and especially **FORCE_NON_OPAQUE** rays (`3592426e3e9142d8`, `b58eb3ca6ee46427`, `aeb93e0888250bd3`, `a74a0746279f960d`, `36f04a4ed0ad1d9b`, `3d121c93c7f9a057` and the inside-geometry sites of all screen-probe and V-buffer programs) make the RT cores hand every candidate triangle back to the SM.
- The four hand-written GI passes are measured in their headers at 0.16-0.28 ms each (on the author's card) and are efficient; they help only while promoted bindings stay on.
- Large flat files (6,000-12,000 lines) cost registers and PSO compile time.

## Risks, bugs and oddities
1. **Translation-order dependence** of front-face/back-face sites (admitted in `41d9434155880e8a`, `306e8053bb5c7b83`, `3adb6fc86da11a5b`, `8e5d070d8d4793ea`): GI hit records can differ from the console's. Medium.
2. **`selectedProbe = -1` used as an index** in `2dc364df5d3278b8` and `940c2635dc1312f4`: relies on out-of-bounds reads returning zero. Medium.
3. **Oversized LDS** in `d5f6125b52723fc9`, `0f9382de73901605` (4 KB for 3 words), dead 2 KB stores in many. Low-medium (occupancy).
4. **Float index math** in DeferredGather files breaks above 2^24 records (4K). Low on a 1080p PC.
5. Possible duplicates of the translator: `f607780aa8e502d0` (`table.rs:13`). Low.

## How it could be improved
1. **[low-end]** For the "inside-geometry" FORCE_NON_OPAQUE sites (nearest front-face t, commit a back face), try two hardware-only opaque queries (`CULL_FRONT` and `CULL_BACK` with `FORCE_OPAQUE`) instead of a shader loop over every candidate. Impact high on Turing; effort medium; not bit-exact (results already depend on order). **(unsure it is acceptable visually)**
2. **[low-end]** Host-side: mark geometries whose material records can never reject as opaque in the bottom levels ([[larp-gpu - rt (host ray tracing)]]), so the RT core resolves them without the shader. Impact high; effort medium-large.
3. **[low-end]** Lower the probe/screen-probe trace distance (t max 10,000) or candidate caps behind a low-end setting. Impact medium; effort small.
4. **[low-end]** `02737aba304c298a`: stop the 8-ray loop once 2 rays fail (result needs at least 7 back-face hits). Same output, up to 6 fewer traces. Impact low-medium; effort small.
5. **[maintainability]** Share `rt_triangle`, the bin loops and the big tables between the six RaytraceVBuffer files, and the screen-probe bodies between the 8 screen-probe files. Effort large.
6. **[low-end]** Shrink `_50[1027]` to 3 words in `d5f6125b52723fc9`, `0f9382de73901605`, `ca91c1392fd098a4`, `f76abe011ea678b3` and remove dead `[512]` stores. Effort small.
7. **[stability]** Guard the `-1` probe index in the GI resolve passes. Effort small.

## Related
- [[shaders - catalogue of every replacement]]
- [[shaders - how replacement shaders work]]
- [[larp-gpu - rt (host ray tracing)]]
- [[larp-gpu - rr (Ray Reconstruction)]]
