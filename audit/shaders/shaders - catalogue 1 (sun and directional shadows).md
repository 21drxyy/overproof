---
crate: shaders
files:
  - shaders/replace/1250dc0656b3c091.compute.hlsl (38872 lines)
  - shaders/replace/ffd9788ba9fec033.compute.hlsl (40324 lines)
  - shaders/replace/693d1d787d4a22eb.compute.hlsl (23023 lines)
  - shaders/replace/7ec122fc9eedf367.compute.hlsl (28378 lines)
  - shaders/replace/813783478ebb80e6.compute.hlsl (25287 lines)
  - shaders/replace/a41f0b553a07e79d.compute.hlsl (26892 lines)
  - shaders/replace/22f3f0f74693bff9.compute.hlsl (16823 lines)
  - shaders/replace/221925bf9ed4e06e.compute.hlsl (21907 lines)
  - shaders/replace/43ce3255529b200a.compute.hlsl (15564 lines)
  - shaders/replace/c2d3fdeffa839418.compute.hlsl (16528 lines)
  - shaders/replace/9ad3577822ed8af2.compute.hlsl (10294 lines)
  - shaders/replace/d50c03da6d935d87.compute.hlsl (13744 lines)
  - shaders/replace/b1e1f8b58b12a8bb.compute.hlsl (11814 lines)
  - shaders/replace/a96bb7e19625fc8d.compute.hlsl (12747 lines)
  - shaders/replace/9701445db7a7e2f9.compute.hlsl (8681 lines)
  - shaders/replace/f656e96a62bb116b.compute.hlsl (12082 lines)
  - shaders/replace/fb515ca95d694c18.compute.hlsl (37483 lines)
  - shaders/replace/534b3645dd344ab2.compute.hlsl (24378 lines)
  - shaders/replace/e9c39e7efe3c508d.compute.hlsl (14818 lines)
  - shaders/replace/881646f629ed5b13.compute.hlsl (11111 lines)
  - shaders/replace/a1b20bc47e3c9597.compute.hlsl (1959 lines)
  - shaders/replace/e8c962358d862e3f.compute.hlsl (2141 lines)
  - shaders/replace/17829ac71aab4e8d.compute.hlsl (2362 lines)
  - shaders/replace/afeea48bbb9913ad.compute.hlsl (2620 lines)
  - shaders/replace/b0f711280e298008.compute.hlsl (2626 lines)
  - shaders/replace/191ecaed66eea3b1.compute.hlsl (1648 lines)
  - shaders/replace/51ada146938b49a2.compute.hlsl (637 lines)
  - shaders/replace/0873f80dd84a3c5c.compute.hlsl (620 lines)
lines: 465323
tags: [audit, audit/shaders, topic/shadows, topic/ray-tracing, topic/gpu-performance]
aliases: [RTShadowTrace32, ray-traced sun shadows, RT shadows, directional shadows, distant shadows, cascaded shadow maps, CS_ShadowRenderTiledCascades, PCSS, contact shadows, OneOver2RPP, OneOver4RPP, OneOver8RPP, FarOnly, rays per pixel]
---
# Replacement shaders, part 1: sun and directional-light shadows

**In one paragraph:** These 28 replacements compute the sun's shadows. 20 of them are the **RTShadowTrace32** family: the game's ray-traced sun shadow pass in many variants (full rate, one ray per 2, 4 or 8 pixels, tiled or not, "FarOnly" for the distant structure only, temporal "HQ" or not). On the console each of these walks the ray-tracing structure in software; the replacements swap each walk for a D3D12 **inline ray query** (a hardware-accelerated "trace this ray" call that any shader can make) and keep the game's alpha test (leaves, fences) as code that runs for each see-through candidate triangle. Five more trace **distant** sun shadows, one is the classic **cascaded shadow map** pass (no ray tracing) and two are cheap opaque-only RT shadow passes. These are among the heaviest GPU work in the game on an RTX 2070. How replacement works in general: [[shaders - how replacement shaders work]].

## At a glance
| | |
|---|---|
| Job | Sun / directional shadows, mostly ray-traced |
| Runs on | GPU, every frame (which variants run depends on the game's shadow quality and the scene) |
| Hot path? | Yes: among the most expensive dispatches per frame |
| Depends on | [[larp-gpu - rt (host ray tracing)]] (host acceleration structures bound at t248/t249), [[shaders - how replacement shaders work]] |
| Used by | The game's deferred lighting (reads the shadow textures) |

## How the RTShadowTrace32 family works
All 20 share one generated template (identical headers, for example `shaders/replace/1250dc0656b3c091.compute.hlsl:3-27`):
- Origin: the translator's output with the console walks left in, turned into HLSL (dxil-spirv then SPIRV-Cross), then **each walk replaced by hand** with a ray query. Each site's candidate body (the game's alpha test of a non-opaque shadow caster) is extracted as its own `siteN_commits()` function, because the decompile orders each copy differently.
- Each "ray" is up to three traces: a **near** trace and a **near continuation** on the near structure (`scene0`, `t248`, mask 0xE5, `ACCEPT_FIRST_HIT_AND_END_SEARCH`, no culling) and a **far** trace on the distant structure (`scene1`, `t249`, mask 0xA0, flags chosen per lane: accept-first plus face cull and sometimes `CULL_NON_OPAQUE`). FarOnly variants have only the far form.
- t max is 4096 (`asfloat(1166016512u)` = 0x45800000); t min is `max(t min, 0)` because D3D12 rejects negative t min.
- Each candidate loop stops at the console's literal cap 0xFFFF candidates (for example `shaders/replace/ffd9788ba9fec033.compute.hlsl:7021-7026`), which is effectively no cap.
- Title memory (`t254/u253`) and the walk's group-shared stack are gone, but every file still declares an unused `groupshared uint _NN[512]` (2 KB; DXC probably strips it).
- Every file is `[WaveSize(32)] [numthreads(32,1,1)]`: one wave covers an 8x4 pixel block.
- Each header has a "Not established" list: scratch registers assumed equal to their value at entry, the `max(t min,0)` clamp unmeasured, the far-flag bit meaning assumed, record bit 13 unknown (for example `shaders/replace/a41f0b553a07e79d.compute.hlsl:79-87`).

**Name decoder:** `TemporalHQ` = temporal accumulation, high quality; `OneOverNRPP` = one ray per N pixels (cheaper); `Tiled` = works on a tile list; `FarOnly` = only the far structure. On a GPU-limited RTX 2070 the cheapest variants are `OneOver8RPP...FarOnly` and `OneOver4RPPFarOnly`; the most expensive are `HQ_Tiled`, `TemporalHQ_Tiled` and `TemporalHQ_OneOver2RPP_Tiled` (36 trace sites each).

## Catalogue
Origin codes: **HW** hand-written; **HP** structured hand port of the translation; **TR** translation turned into HLSL with walks hand-replaced by ray queries; **TS** translation turned into HLSL of the translator's own ray-query substitution.

| Hash | Stage | Lines | Console program / effect | What it fixes or speeds up | Origin | Cost or risk on an RTX 20 card |
|---|---|---|---|---|---|---|
| `1250dc0656b3c091` | compute | 38,872 | RTShadowTrace32TemporalHQ_Tiled: tiled temporal sun shadows; 16x16 tiles split into 8x4 groups (`:4617`) | 36 software walks become ray queries (12 near/continuation/far triples); `.views` `0 1 24`, `1 1 8` | TR | Probably the single most expensive file: 39k flat lines, 172 non-uniform texture indices, alpha body per see-through candidate. Miss writes 0 for barycentrics/hit kind where the header says "value at entry" (`:7004-7006`, medium) |
| `ffd9788ba9fec033` | compute | 40,324 | RTShadowTrace32TemporalHQ_OneOver2RPP_Tiled: half-rate tiled sun shadows | Same, 36 sites (24 near, 12 far) | TR | Largest file in the repo; extreme register pressure, likely spills; same miss-value mismatch (`:7046-7048`) |
| `693d1d787d4a22eb` | compute | 23,023 | RTShadowTrace32TemporalHQ_OneOver4RPP_Tiled | 18 sites (12 near, 6 far) | TR | High; 91 non-uniform indices; miss values 0 (`:4320-4326`) |
| `7ec122fc9eedf367` | compute | 28,378 | RTShadowTrace32TemporalHQ_OneOver8RPP_Tiled | 18 sites | TR | Cheapest of the tiled near+far variants per pixel, still a huge flat entry |
| `813783478ebb80e6` | compute | 25,287 | RTShadowTrace32TemporalHQ_TiledFarOnly | 12 far sites; `.views` `0 1 8` | TR | Large; alpha bodies sample textures |
| `a41f0b553a07e79d` | compute | 26,892 | RTShadowTrace32TemporalHQ_OneOver2RPP_TiledFarOnly (checkerboard jitter `_75[0..3]`) | 12 far sites | TR | Very high code size (~2 MB source); 12 inlined alpha bodies |
| `22f3f0f74693bff9` | compute | 16,823 | RTShadowTrace32TemporalHQ_OneOver4RPP_TiledFarOnly | 6 far sites | TR | Lightest RTShadow tiled variant per pixel |
| `221925bf9ed4e06e` | compute | 21,907 | RTShadowTrace32TemporalHQ_OneOver8RPP_TiledFarOnly | 6 far sites | TR | Moderate per pixel, large code |
| `43ce3255529b200a` | compute | 15,564 | RTShadowTrace32TemporalHQ: full-res, not tiled | 12 sites in 4 triples | TR | As 1250dc at a third of the size |
| `c2d3fdeffa839418` | compute | 16,528 | RTShadowTrace32TemporalHQ_OneOver2RPP (not tiled) | 12 sites (8 near, 4 far) | TR | Most expensive non-tiled variant per pixel |
| `9ad3577822ed8af2` | compute | 10,294 | RTShadowTrace32TemporalHQ_OneOver4RPP | 6 sites (4 near, 2 far) | TR | About half of HQ |
| `d50c03da6d935d87` | compute | 13,744 | RTShadowTrace32TemporalHQ_OneOver8RPP; writes 8 texels per thread `min(count,15)<<8 \| 255*sqrt(v)` | 6 sites | TR | Heavy cross-lane work (54 ballots); accept-first rays are the cheap kind |
| `b1e1f8b58b12a8bb` | compute | 11,814 | RTShadowTrace32TemporalHQFarOnly | 4 far sites | TR | Moderate |
| `a96bb7e19625fc8d` | compute | 12,747 | RTShadowTrace32TemporalHQ_OneOver2RPPFarOnly | 4 far sites | TR | Moderate |
| `9701445db7a7e2f9` | compute | 8,681 | RTShadowTrace32TemporalHQ_OneOver4RPPFarOnly | 2 far sites | TR | Cheapest of the family |
| `f656e96a62bb116b` | compute | 12,082 | RTShadowTrace32TemporalHQ_OneOver8RPPFarOnly | 2 far sites; bulk is temporal filter code | TR | Cheap traces, big filter |
| `fb515ca95d694c18` | compute | 37,483 | RTShadowTrace32HQ_Tiled (non-temporal); writes shadow, tile class, tile params | 36 sites; 24 in the "depth==0, nearest of 4" branch | TR | Very high; 197 non-uniform indices |
| `534b3645dd344ab2` | compute | 24,378 | RTShadowTrace32HQ_TiledFarOnly | 12 far sites | TR | High |
| `e9c39e7efe3c508d` | compute | 14,818 | RTShadowTrace32HQ: full-rate, writes 8x8 tile classification | 12 sites; two 8x4 groups write the same 8x8 tile texel, last wins (`:14786-14788`, low, likely console behaviour) | TR | Very high |
| `881646f629ed5b13` | compute | 11,111 | RTShadowTrace32HQFarOnly | 4 far sites | TR | 53 non-uniform indices |
| `a1b20bc47e3c9597` | compute | 1,959 | CS_RTDistantShadowTrace32_Tiled: distant sun shadow, pixel and neighbour pixel | 4 walks to ray queries; alpha test in `candidate_commits` (`:114-202`) | TR | Four sequential queries per lane; neighbour path reuses first pixel's normal terms (`:1119-1147`, low, may be console behaviour) |
| `e8c962358d862e3f` | compute | 2,141 | CS_RTDistantShadowTraceLeakPlug32_Tiled: distant shadow plus a short (t max 20) "leak plug" contact ray | 5 walks to queries | TR | Up to 5 queries per pixel; documented `v12` difference from console (`:36-47`) |
| `17829ac71aab4e8d` | compute | 2,362 | CS_RTDistantShadowTraceTemporalUpsample4X32_Tiled: traces 1 of 4 pixels, temporal 4x upsample | 2 walks to queries | TR | Moderate, a good low-end shape |
| `afeea48bbb9913ad` | compute | 2,620 | CS_RTDistantShadowTraceLeakPlugTemporalUpsample4X32_Tiled | 3 walks to queries (contact, far in two parts) | TR | Moderate; site 1 has no NaN check (`:506`, low) |
| `b0f711280e298008` | compute | 2,626 | RTDistantLODLightShadow: shadows from distant LOD lights | 4 walks to queries | TR | Some lanes return every alpha candidate to the shader though the body commits all; group-shared light list read across lanes with **no barrier** (medium) |
| `191ecaed66eea3b1` | compute | 1,648 | CS_ShadowRenderTiledCascades: classic cascaded shadow maps per 16x16 tile, 3-tap PCF, 12-tap PCSS soft shadows, 12-step contact-shadow march, cloud shadow | Structured -O3 port of the flat translation: 27-way material switch collapsed to `MAT_FLAGS[32]`, duplicated bodies merged, loops re-rolled; tile flag set with `InterlockedOr` (v0.2.2 fix); credits #5603, #939 (`:11-26`) | HP | Heavy per pixel; `precise` everywhere blocks fusing; 256-thread groups. A separate `-Od` copy exists only for Blackwell drivers 616-620 |
| `51ada146938b49a2` | compute | 637 | RaytraceShadows_Shared: sun shadow ray per tile pixel, structure 0 then 1 | Converted from the translator's substitution | TS | Cheap: opaque + accept-first is the ideal RT shape on Turing |
| `0873f80dd84a3c5c` | compute | 620 | CS_RaytraceShadows_Mixed (header says "name not recorded"): same idea, 3 opaque sites | From the translator's substitution; `table.rs:76` still has its entry, so it may duplicate the translator (unsure) | TS | Cheap; dead group-shared stores |

## File by file
Each row above is one file. Common shape of the 20 RTShadowTrace32 files: a 60-110 line header (site table, what changed, "Not established"), the `siteN_commits()` bodies, a huge flat `main` with the query sites inline, packed shadow outputs at the end. The 5 distant-shadow files are smaller translations with a single shared candidate function. `191ecaed66eea3b1` is the only structured, readable one; `51ada146938b49a2` and `0873f80dd84a3c5c` are short opaque tracers.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `siteN_commits()` | every RTShadowTrace32 file, e.g. `shaders/replace/1250dc0656b3c091.compute.hlsl` | Alpha test of one non-opaque candidate; returns commit/reject |
| `candidate_commits` | `shaders/replace/a1b20bc47e3c9597.compute.hlsl:114` | Distant-shadow alpha test |
| `MAT_FLAGS[32]` | `shaders/replace/191ecaed66eea3b1.compute.hlsl:58` | Material-flag lookup replacing a 27-branch switch |

## Settings and environment variables
None read by the shaders. Which variant runs is the game's choice. `191ecaed66eea3b1` has an `nvidia-od` build selected only on Blackwell + driver 616-620 ([[shaders - how replacement shaders work]]). Tunables baked in: t max 4096, candidate cap 0xFFFF, near mask 0xE5, far mask 0xA0.

## Log messages
Only the generic `shader replaced` / `shader replacement refused` lines ([[shaders - how replacement shaders work]]).

## Performance
- These are **GPU-bound** and run every frame. On first-generation RT cores (Turing) the box and triangle tests are hardware, but every **non-opaque** candidate (alpha-tested leaves, grass, fences) hands control back to the shader for the alpha test: about 15 buffer loads and one non-uniformly indexed texture sample per candidate. In forests this dominates.
- Code size: 8,000-40,000 lines per file inlined into one entry point means very high register use, so few waves fit per SM and memory latency is badly hidden. Compilation (DXC at build and the driver at PSO creation) is also slow, which matters for first-run stutter.
- Accept-first (any hit ends the ray) is the right choice for shadows and keeps the per-ray cost down.

## Risks, bugs and oddities
1. **Miss values**: headers say barycentrics and hit kind keep "their value at entry" on a miss, code writes 0 (for example `shaders/replace/1250dc0656b3c091.compute.hlsl:7004-7006`, `ffd9788ba9fec033.compute.hlsl:7046-7048`, `693d1d787d4a22eb.compute.hlsl:4320-4326`). Only matters if entry value is non-zero and the code after reads it. Medium-low.
2. **Cap effectively unbounded** (0xFFFF candidates) in all 20; on PC it counts candidates, not node visits. Medium (performance).
3. **Missing barrier** on a cross-lane group-shared list in `b0f711280e298008` (relies on wave lockstep). Medium.
4. **Possible duplicates of the translator**: `0873f80dd84a3c5c` still has a `table.rs` entry, so the translator would substitute it anyway. Low (just an extra file).
5. Unused 2 KB `groupshared` arrays in every RTShadowTrace32 file. Low.

## How it could be improved
1. **[low-end]** Lower the candidate cap (for example 64-256 per ray, then treat as shadowed) behind a setting. Impact high in foliage; effort small (one constant per site; a regex across the family).
2. **[low-end]** Sample alpha textures at a coarser mip in `siteN_commits()` (shadow edges do not need full-resolution alpha). Impact medium; effort small.
3. **[low-end]** Map the expensive variants (`..._Tiled`, `..._OneOver2RPP...`) to the code of the cheaper `OneOver4RPP` / `OneOver8RPP` variants as a "shadow quality" option. Impact high; effort medium-large (constants and outputs differ; needs checking per pair). **(unsure it is safe)**
4. **[low-end] [stutter]** Generate the family from one template with a shared trace helper (as `trace_shadow_rays.hlsli` already does for local lights): cuts tens of thousands of lines, register pressure, PSO compile time. Impact medium; effort large.
5. **[low-end]** Treat far-structure candidates as opaque (`RAY_FLAG_FORCE_OPAQUE` or `CULL_NON_OPAQUE` on far sites) as a low-quality option. Impact medium-high; effort small.
6. **[stability]** Add `GroupMemoryBarrierWithGroupSync()` after the light-list writes in `b0f711280e298008`. Effort small.
7. **[maintainability]** Delete unused `groupshared` arrays and check whether `0873f80dd84a3c5c` is still needed. Effort small.

## Related
- [[shaders - catalogue of every replacement]]
- [[shaders - catalogue 2 (local light shadows and shadow atlas)]]
- [[shaders - how replacement shaders work]]
- [[larp-gpu - rt (host ray tracing)]]
