---
crate: shaders
files:
  - shaders/replace/7c1419b5888b6d38.compute.hlsl (4162 lines)
  - shaders/replace/136986812880cead.compute.hlsl (582 lines)
  - shaders/replace/0908c3a85098c08c.compute.hlsl (188 lines)
  - shaders/replace/a25ed0e3d4d521ba.compute.hlsl (119 lines)
  - shaders/replace/926c46bab3b86bd6.compute.hlsl (2321 lines)
  - shaders/replace/a10179ab7eda0dc3.compute.hlsl (2642 lines)
  - shaders/replace/6871d6e4b3ac9a10.compute.hlsl (2647 lines)
  - shaders/replace/1aa247ed3653b616.compute.hlsl (216 lines)
  - shaders/replace/d3c330847c597f3c.compute.hlsl (338 lines)
  - shaders/replace/ecbdc68c0c21db6f.compute.hlsl (342 lines)
  - shaders/replace/07fb4c723c4241ed.compute.hlsl (209 lines)
  - shaders/replace/d72397c79be4bd1a.compute.hlsl (217 lines)
  - shaders/replace/a1bf269d5b19f025.compute.hlsl (235 lines)
  - shaders/replace/2561af9577c47289.compute.hlsl (10036 lines)
  - shaders/replace/c3f65a5eb6b8cbb3.pixel.hlsl (1773 lines)
  - shaders/replace/e4a9f58e3acfcf7b.compute.hlsl (1172 lines)
  - shaders/replace/c4183d3cbee28e8e.compute.hlsl (1077 lines)
  - shaders/replace/1f1fbd86759b3da2.compute.hlsl (437 lines)
  - shaders/replace/b96880482a17f632.compute.hlsl (335 lines)
  - shaders/replace/eae3498e6553afa8.compute.hlsl (181 lines)
  - shaders/replace/b8f3f7979d6bbc50.compute.hlsl (307 lines)
  - shaders/replace/b1317a69b11072be.compute.hlsl (125 lines)
  - shaders/replace/0aa7934094794dbf.compute.hlsl (143 lines)
  - shaders/replace/7c649c422f6208e4.pixel.hlsl (535 lines)
  - shaders/replace/caf96a3229145fa6.compute.hlsl (4941 lines)
lines: 35580
tags: [audit, audit/shaders, topic/volumetrics, topic/water, topic/decals, topic/post-processing]
aliases: [volumetric clouds, cloud density, fog, froxels, water volumetrics, underwater, caustics, projected decals, decal resolve, tile classification, radix sort, tonemap, colour grading, LUT, particle light atlas, particle collision, facial rig, CS_FormulaOperation, clustered light binning]
---
# Replacement shaders, part 4: volumetrics, water, decals, post-processing and utility passes

**In one paragraph:** These 25 replacements are mostly **hand-written** rewrites of passes the translator handles badly: programs that assume the console's 64-lane waves, that need dozens of group barriers when translated, or that hit the translator's 4,096-pass loop guard (which ends the program early and leaves the output black or wrong). They cover volumetric clouds and fog, water and underwater volumetrics, the underwater mask, projected decals, tile classification and sorting, particle lighting and collision, clustered binning, the final tonemap, and the facial-rig evaluator (AMD/Linux only). None of them trace rays except particle collision. General mechanism: [[shaders - how replacement shaders work]].

## At a glance
| | |
|---|---|
| Job | Correctness and speed fixes for non-ray-tracing compute and a few pixel passes |
| Runs on | GPU, every frame (water passes only near or under water; collision with particles) |
| Hot path? | Moderate: the volumetric marches are expensive, the classification/sort passes are tiny |
| Depends on | [[shaders - how replacement shaders work]] |
| Used by | Clouds, fog, water rendering, decals, tiled lighting, final image |

## How it works (common themes)
- **Wave-width independence.** The console runs 64 lanes per wave; NVIDIA runs 32. Code that relies on `v_readfirstlane`, `ds_swizzle` or "one wave = whole group" breaks or needs heavy emulation when translated. Several files here are written "for any host wave width" with explicit LDS exchanges (`e4a9f58e3acfcf7b`, `c4183d3cbee28e8e`, `b96880482a17f632`, `a1bf269d5b19f025`, `d3c330847c597f3c`, `ecbdc68c0c21db6f`). `1aa247ed3653b616` exists because the translator's wave64 emulation on 32-lane waves left water lit by local lights **dark** (only tiles at bits 0 and 16 survived; `shaders/replace/1aa247ed3653b616.compute.hlsl:29-36`).
- **Removing the 4,096 guard.** The translator bounds unbounded loops at 4,096 passes and ends the program when that trips; marches with up to 10,000 steps (`136986812880cead`, `7c1419b5888b6d38`) needed their own port to finish.
- **Fewer barriers / hoisted setup.** For example `7c1419b5888b6d38` computes 247 dispatch-invariant values once into `groupshared march_k[247]` instead of per lane per step; `e4a9f58e3acfcf7b` uses 2 barriers instead of 83.

## Catalogue
Origin codes: **HW** hand-written (usually from the console disassembly, cross-checked against the translation); **HP** structured hand port of the translation; **TR**/**TS** see part 1.

| Hash | Stage | Lines | Console program / effect | What it fixes or speeds up | Origin | Cost or risk on an RTX 20 card |
|---|---|---|---|---|---|---|
| `7c1419b5888b6d38` | compute | 4,162 | CS_Gather_Classified_4: tile-classified volumetric march (two spheres, likely atmosphere/cloud shell, unsure), up to 10,000 steps, 5 3D volumes, shadow compares; 7 dispatches per frame | 247 invariant values hoisted to LDS (console reloads 78 descriptors + 106 constants per step); guards removed from march loops | HP | **Potentially very high** per lane; every value `precise` (blocks fusing); every thread recomputes all 247 preload values (32x redundant, medium); shadow loops keep the 4096 guard |
| `136986812880cead` | compute | 582 | CS_GatherDensityAreaForReadBack: marches eye-to-cell through clouds/fog/lights, packs 8 bytes per cell for a CPU readback | Replaces the 4097-pass guard (ended with nothing stored) with the console's 10,000-step stop; wave ORs become one LDS meeting per pass | HW | Latency bound, small grid; up to 10,000 steps with a barrier each |
| `0908c3a85098c08c` | compute | 188 | CS_CloudDensityField: builds the volumetric-cloud 3D density field (0.113 ms per header) | Samples only needed channels, skips channel 2/3 loops by height | HW | Small; equivalence with the console asserted, not shown (unsure) |
| `a25ed0e3d4d521ba` | compute | 119 | CS_ProjectionIteration: one Jacobi pressure step of a 3D fluid grid (volumetric fluid, unsure) | 1 barrier instead of 4 emulated; native 4x4x4 groups | HW | Cheap (~0.1 ms per header) |
| `926c46bab3b86bd6` | compute | 2,321 | CS_TransmissionVolumetricsSubmerged: underwater in-scatter/transmittance, 8-segment march, froxel slices | Translation did not decompile; 4 identical console copies folded into `run_copy`; 4096 guards removed | HW | ~23 samples + 3 compares per step, ~6 barrier meetings per pass; only underwater |
| `a10179ab7eda0dc3` | compute | 2,642 | CS_TransmissionVolumetrics_VolumePortalsOnly: water-volume volumetrics, 6 segments per pixel | Samples 68->49, loads 12->8; 4096 guards removed (a run had stopped at them: a fix); LDS identity fix | HW | Heavy ALU/texture per pixel; many barrier meetings |
| `6871d6e4b3ac9a10` | compute | 2,647 | CS_TransmissionVolumetrics: water transmission volumetrics with clustered lights, gobo/projection maps | Started from a10179's file; samples 72->51 | HP | Divergent per-lane light loops; `#define P` is **empty** (`:116`), so the `precise` markers are no-ops unlike siblings (medium, unsure if intended) |
| `1aa247ed3653b616` | compute | 216 | water_shading:CS_TransmissionVolumetrics_GenerateTiles: builds local-light and main tile lists for water volumetrics | **Fix:** per-tile atomics instead of per-wave64 slot reservation; the translation left local-light-lit water dark (RTX 4080, 2026-12-06) | HW | Negligible |
| `d3c330847c597f3c` | compute | 338 | CS_ClassifyTilesOptimised_v2: classifies 16x16 tiles against water volumes, appends to class lists | Per-lane loads instead of LDS/first-lane broadcasts; exact integer division | HW | Tiny |
| `ecbdc68c0c21db6f` | compute | 342 | CS_ClassifyTilesOptimised_v2 (BoundsCheck variant) | Same | HW | Tiny |
| `07fb4c723c4241ed` | compute | 209 | CS_CombineFacingCountWithNearPlaneContribution_neither: underwater mask (16x16 tile, near-plane point vs water volumes, R16 masks) | 4096 guard removed; slots read once | HP | Small; writes R16_UINT through float views (bits must pass through) |
| `d72397c79be4bd1a` | compute | 217 | Same, `_BoundsCheck` variant | Same | HP | Small; volume loop unbounded by n (console behaviour) |
| `a1bf269d5b19f025` | compute | 235 | CS_SortRayTiles: 2-pass 8-bit LDS radix sort of ray-tile lists | Serial per-thread scan instead of the console's DPP scan, wave-width independent | HW | Only group 0 works (console behaviour); O(64) serial LDS reads per thread |
| `2561af9577c47289` | compute | 10,036 | ptfx_CS_lightAtlas_Sprite: lights particle sprites in the light atlas | Host-wave count, first-lane exchanges and extra barriers removed; 7 LDS meetings | HP (register-level) | Every thread runs every region (selects); assumes host waves are threads 0-31 / 32-63 ("not established") |
| `c3f65a5eb6b8cbb3` | pixel | 1,773 | (not named; drawn with VS 022926508d7aa8ba) Clustered/froxel binning by rasterisation: ORs item bits into 32 depth slices per cell with image atomics | Removes the translator's 128-pass guard that discarded pixels; slot words read once | TS-style decompile | Up to 32 slices x 3-4 atomics per cell; `precise` + legacy multiply selects block FMA; two duplicated body copies |
| `e4a9f58e3acfcf7b` | compute | 1,172 | CS_ProjDecalResolve_Scalarized: applies projected decals into 6 G-buffer targets in place | Any-wave-width rewrite: 2 barriers instead of 83; has an `.interface` | HW | Up to 128 decals x 7 samples per pixel; no non-finite guards unlike its sibling (`:882, :1069-1079`, low) |
| `c4183d3cbee28e8e` | compute | 1,077 | CS_ProjDecalResolve_Vectorized: same, per-pixel decal masks | 3 barriers, none in loops | HW | Up to 132 rounds x 7 samples; 6 in-place RMW texture ops per pixel |
| `1f1fbd86759b3da2` | compute | 437 | CS_ProjDecalReduceClassification_Scalarized: per-tile decal culling, writes 4 mask words or removes the tile | Waterfall loops -> per-lane non-uniform indices; exact pairwise `tree_sum`; 4096 guard dropped | HW | ~200 LDS reads per thread (every thread repeats the 64-slot scans); admitted 420-byte record overrun for part >= 3 (`:106`) |
| `b96880482a17f632` | compute | 335 | CS_ProjDecalReduceClassification_Vectorized | Wave64 dependencies removed; 1 barrier | HW | Moderate |
| `eae3498e6553afa8` | compute | 181 | CS_CalcRasterClassificationListCounts: counts tiles per raster class (25 bins) | Wave ballot + LDS atomics instead of 800 serial LDS stores and a 400-step single-thread reduction | HW | Trivial |
| `b8f3f7979d6bbc50` | compute | 307 | CS_WriteRasterClassificationResults: scatters tiles into per-class lists | Wave32 count/prefix + exchange between halves | HW | 1024-thread groups limit Turing to 64 registers per thread; `below[25]` array may spill (medium) |
| `b1317a69b11072be` | compute | 125 | (not named) 256-bucket radix histogram + prefix + scatter, single group | 4 TGSM barriers instead of 5 device barriers; 4096 cap removed | HW | One group does everything; serialises on large counts |
| `0aa7934094794dbf` | compute | 143 | CS_FormulaOperation: facial-rig expression evaluator | Caches 4,096 workspace words in LDS because a typed UAV returned stale values under vkd3d-proton on RADV | HW | **Inactive on Windows/NVIDIA** (AMD + Wine + wave64 only, `crates/larp-gpu/src/shader_replace.rs:350-354`) |
| `7c649c422f6208e4` | pixel | 535 | (not named; paired VS 7affbd5bbaa830f3) Final full-screen tonemap and colour grade: exposure, local-exposure grid, bloom, 1D/3D LUTs, vignette, sRGB/HDR output with dither | 50 legacy multiply emulations removed; auto-exposure and depth work sunk into branches | HW | Cheap. **Reads table dwords straight from user-data rows in a graphics stage** - the same pattern that got 13 other graphics replacements retired for the NVIDIA USER_ZERO bug (#2811). Still active (medium, unsure if affected) |
| `caf96a3229145fa6` | compute | 4,941 | CollisionRaytraced: particle collision; one ray per particle record, push back along the hit normal and reflect velocity | 1 walk to a closest-hit query with alpha body; 4096 guard dropped | TR | Light unless many particles; `_61[1027]` LDS with 3 words used |

## File by file
Each row is one file. The hand-written ones open with a header naming the console program, the "why" (wave width, guards, barriers), sometimes a measured time, and a "Not established" list; then structured code with named helpers. `2561af9577c47289` and the two underwater-mask files are cleaned decompiles.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `run_copy` | `926c46bab3b86bd6`, `6871d6e4b3ac9a10` | One copy of the march, replacing 2-4 identical console copies |
| `march_k[247]` | `shaders/replace/7c1419b5888b6d38.compute.hlsl` | Hoisted invariant values in LDS |
| `tree_sum` | `shaders/replace/1f1fbd86759b3da2.compute.hlsl:301` | Exact pairwise sum matching the console's order |

## Settings and environment variables
None read by these shaders. The face-rig gate is in Rust (`crates/larp-gpu/src/shader_replace.rs:484-492`).

## Log messages
Generic replacement lines only.

## Performance
- The heaviest here are the volumetric marches (`7c1419b5888b6d38`, the three water volumetrics, `2561af9577c47289`) and the decal resolves. Classification and sort passes are negligible.
- Blanket `precise` (`7c1419b5888b6d38`, `c3f65a5eb6b8cbb3`) prevents the compiler from fusing multiply-adds; on a GPU-limited card that is wasted ALU.

## Risks, bugs and oddities
1. **`7c649c422f6208e4` uses the user-data pattern that caused the retirements** (#2811 USER_ZERO on NVIDIA: black objects, flicker). It is still active; worth checking on the owner's NVIDIA card. Medium, unsure.
2. **`6871d6e4b3ac9a10` has `#define P` empty** (`:116`) while its siblings keep `precise`; values may differ slightly from the console. Medium, unsure if intended.
3. **`1f1fbd86759b3da2` admits a 420-byte record overrun** for decal part >= 3 (`:106`). Low.
4. Translator wave64-on-wave32 emulation is a live bug source (proved by `1aa247ed3653b616`); other untouched programs with the same pattern may be wrong too. Medium.

## How it could be improved
1. **[stability] [visual]** Fix the translator's wave64 slot-reservation emulation that `1aa247ed3653b616` works around, so other programs with the same pattern are fixed too. Impact medium; effort medium (translator work).
2. **[low-end]** In `7c1419b5888b6d38`, spread the 247-value preload across lanes and drop `precise` outside compare-sensitive code; optionally a lower step cap as a low-end setting. Impact medium; effort small-medium.
3. **[stability]** Verify `7c649c422f6208e4` against the translation on NVIDIA; retire or fix if affected. Effort small.
4. **[low-end]** Every-thread 64-slot scans in `1f1fbd86759b3da2` and `e4a9f58e3acfcf7b` can be wave ops plus one LDS word per wave. Impact low; effort small.
5. **[low-end]** Run `136986812880cead` (CPU readback) at a reduced rate. Impact low-medium; effort small.

## Related
- [[shaders - catalogue of every replacement]]
- [[shaders - how replacement shaders work]]
- [[shaders - catalogue 5 (retired and disabled)]]
