---
crate: shaders
files: []
lines: 0
tags: [audit, audit/shaders, topic/shader-replacement, index]
aliases: [shader catalogue, replacement shader list, shader hash list, which shaders are replaced, shader replacement index]
---
# Catalogue of every replacement shader (index)

**In one paragraph:** This is the searchable index of all 113 `.hlsl` files under `shaders/` (109 in `shaders/replace/`, 4 in `shaders/disabled/`). Search a hash from the log (`hash=` in "shader replaced") to find what it is. Each row links to the part note with the full row (what it fixes or speeds up, cost and risk on an RTX 20 card, bugs, improvement ideas). The files are listed in the part notes' `files:`; this note owns none. How the mechanism works: [[shaders - how replacement shaders work]].

## Summary
| | Count |
|---|---|
| `.hlsl` files | 113: 94 compute, 8 pixel, 5 vertex, 6 mesh (4 of the mesh ones in `disabled/`) |
| Active on the owner's PC (Windows, NVIDIA RTX 2070) | 94 |
| Active only with `LARP_PROMOTE_BINDINGS` on (default on) | 4 of those 94 |
| Inactive on this PC (AMD + Wine + wave64 only) | 1 (`0aa7934094794dbf`) |
| Retired at load (`retired_shaders.rs`) | 14 (all graphics-stage except `6697dff15287e544`) |
| Disabled (not built) | 4 |
| Trace rays (ray queries; each has a `.views` file) | 60 |
| Programs that do not translate at all (`.interface`) | 6 |

Origin codes: **HW** hand-written; **HP** structured hand port of the translation; **TR** translation turned into HLSL with walks hand-replaced by ray queries; **TS** translation turned into HLSL of the translator's own ray-query substitution; **PI** patched translation using `trace_shadow_rays.hlsli` with an `.interface`.

## Index
| Hash | Stage | Lines | What it is | Origin | Status | Part |
|---|---|---|---|---|---|---|
| `002e93a6cc2aa355` | compute | 4,505 | CS_TraceShadowRays_Half: local-light RT shadows, half rate | PI | Active | [[shaders - catalogue 2 (local light shadows and shadow atlas)\|2]] |
| `02737aba304c298a` | compute | 414 | ComputeClosestDepth: 8 rays per record, probe/surfel validity | TR | Active | [[shaders - catalogue 3 (global illumination, reflections and probes)\|3]] |
| `07c93bfb77fecebb` | compute | 4,110 | CS_TraceShadowRays_Full: local-light RT shadows | PI | Active | [[shaders - catalogue 2 (local light shadows and shadow atlas)\|2]] |
| `07fb4c723c4241ed` | compute | 209 | CombineFacingCountWithNearPlaneContribution: underwater mask | HP | Active | [[shaders - catalogue 4 (volumetrics, water, decals, post and utility)\|4]] |
| `0873f80dd84a3c5c` | compute | 620 | CS_RaytraceShadows_Mixed: opaque sun shadow rays | TS | Active | [[shaders - catalogue 1 (sun and directional shadows)\|1]] |
| `08e50a381bf0a55d` | compute | 6,103 | RaytraceVBuffer_RayBinning_ShaderBinning_Shared: GI/reflection hit V-buffer | TR | Active | [[shaders - catalogue 3 (global illumination, reflections and probes)\|3]] |
| `0908c3a85098c08c` | compute | 188 | CS_CloudDensityField: volumetric cloud density | HW | Active | [[shaders - catalogue 4 (volumetrics, water, decals, post and utility)\|4]] |
| `0aa7934094794dbf` | compute | 143 | CS_FormulaOperation: facial-rig evaluator | HW | Inactive here (AMD/Wine only) | [[shaders - catalogue 4 (volumetrics, water, decals, post and utility)\|4]] |
| `0e64f14fae060d04` | compute | 5,869 | CS_TraceShadowRays_Quarter | PI | Active | [[shaders - catalogue 2 (local light shadows and shadow atlas)\|2]] |
| `0f9382de73901605` | compute | 3,419 | ScreenProbes_TraceRays_BVH_Shared_ShaderBinning: screen-probe GI | TR | Active | [[shaders - catalogue 3 (global illumination, reflections and probes)\|3]] |
| `0fa0a1fcb90a8d21` | compute | 6,119 | RaytraceVBuffer_ShaderBinning | TR | Active | [[shaders - catalogue 3 (global illumination, reflections and probes)\|3]] |
| `1250dc0656b3c091` | compute | 38,872 | RTShadowTrace32TemporalHQ_Tiled: RT sun shadows | TR | Active | [[shaders - catalogue 1 (sun and directional shadows)\|1]] |
| `136986812880cead` | compute | 582 | CS_GatherDensityAreaForReadBack: fog/cloud density for CPU | HW | Active | [[shaders - catalogue 4 (volumetrics, water, decals, post and utility)\|4]] |
| `17829ac71aab4e8d` | compute | 2,362 | CS_RTDistantShadowTraceTemporalUpsample4X32_Tiled | TR | Active | [[shaders - catalogue 1 (sun and directional shadows)\|1]] |
| `191ecaed66eea3b1` | compute | 1,648 | CS_ShadowRenderTiledCascades: cascaded shadow maps, PCSS, contact shadows | HP | Active | [[shaders - catalogue 1 (sun and directional shadows)\|1]] |
| `1aa247ed3653b616` | compute | 216 | Water volumetrics tile lists (fixes dark water lit by local lights) | HW | Active | [[shaders - catalogue 4 (volumetrics, water, decals, post and utility)\|4]] |
| `1d7b30217b395cd8` | vertex | 2 | Tiled-lighting rectangle VS | HW | Retired | [[shaders - catalogue 5 (retired and disabled)\|5]] |
| `1f1fbd86759b3da2` | compute | 437 | CS_ProjDecalReduceClassification_Scalarized | HW | Active | [[shaders - catalogue 4 (volumetrics, water, decals, post and utility)\|4]] |
| `221925bf9ed4e06e` | compute | 21,907 | RTShadowTrace32TemporalHQ_OneOver8RPP_TiledFarOnly | TR | Active | [[shaders - catalogue 1 (sun and directional shadows)\|1]] |
| `22f3f0f74693bff9` | compute | 16,823 | RTShadowTrace32TemporalHQ_OneOver4RPP_TiledFarOnly | TR | Active | [[shaders - catalogue 1 (sun and directional shadows)\|1]] |
| `23f70fe3863757dc` | vertex | 2 | Tiled-lighting rectangle VS | HW | Retired | [[shaders - catalogue 5 (retired and disabled)\|5]] |
| `2561af9577c47289` | compute | 10,036 | ptfx_CS_lightAtlas_Sprite: particle lighting | HP | Active | [[shaders - catalogue 4 (volumetrics, water, decals, post and utility)\|4]] |
| `25ebc92075b62822` | vertex | 2 | Tiled-lighting rectangle VS | HW | Retired | [[shaders - catalogue 5 (retired and disabled)\|5]] |
| `2d0cace65bc05bb2` | pixel | 108 | PS_HairStrandVBuffer | HP | Retired | [[shaders - catalogue 5 (retired and disabled)\|5]] |
| `2dc364df5d3278b8` | compute | 748 | Screen-space radiance probe GI resolve | HW | Active (promotion only) | [[shaders - catalogue 3 (global illumination, reflections and probes)\|3]] |
| `306e8053bb5c7b83` | compute | 4,022 | ScreenProbes_TraceRays_RayBinning_BVH_Shared_ShaderBinning_WithFar | TR | Active | [[shaders - catalogue 3 (global illumination, reflections and probes)\|3]] |
| `32ed072b9f845048` | compute | 157 | LaserLightShadowRaytracing | TS | Active | [[shaders - catalogue 2 (local light shadows and shadow atlas)\|2]] |
| `34fb51b8a0312e82` | compute | 586 | Temporal GI reprojection and accumulation | HW | Active (promotion only) | [[shaders - catalogue 3 (global illumination, reflections and probes)\|3]] |
| `3592426e3e9142d8` | compute | 9,054 | Primary_GatherVBuffer_WithFar: probe gather | TS | Active | [[shaders - catalogue 3 (global illumination, reflections and probes)\|3]] |
| `36f04a4ed0ad1d9b` | compute | 3,146 | GatherAlphaVBuffer_WithFar | TS | Active | [[shaders - catalogue 3 (global illumination, reflections and probes)\|3]] |
| `381ef16494cc782d` | compute | 11,913 | RaytraceVBuffer_ShaderBinning_WithFar | TR | Active | [[shaders - catalogue 3 (global illumination, reflections and probes)\|3]] |
| `3adb6fc86da11a5b` | compute | 2,826 | ScreenProbes_TraceRays_RayBinning_BVH_Shared_ShaderBinning | TR | Active | [[shaders - catalogue 3 (global illumination, reflections and probes)\|3]] |
| `3d121c93c7f9a057` | compute | 1,632 | GatherAlphaVBuffer | TS | Active | [[shaders - catalogue 3 (global illumination, reflections and probes)\|3]] |
| `41d9434155880e8a` | compute | 8,591 | RaytraceVBuffer_RayBinning_ShaderBinning_Mixed (reflections trace) | TR | Active | [[shaders - catalogue 3 (global illumination, reflections and probes)\|3]] |
| `43ce3255529b200a` | compute | 15,564 | RTShadowTrace32TemporalHQ | TR | Active | [[shaders - catalogue 1 (sun and directional shadows)\|1]] |
| `43e24028d4a1faef` | pixel | 464 | PS_DeferredTextured: main G-buffer | HW | Retired | [[shaders - catalogue 5 (retired and disabled)\|5]] |
| `43fc2af1f70920f1` | pixel | 257 | PS_DeferredTexturedStdNC: terrain G-buffer | HW | Retired | [[shaders - catalogue 5 (retired and disabled)\|5]] |
| `456f02b52910aabc` | pixel | 309 | PS_CompositeIndirectDrawBlend: depth-of-field composite | HP | Retired | [[shaders - catalogue 5 (retired and disabled)\|5]] |
| `47c46db387f30d7e` | compute | 1,956 | DeferredGather_Shared_Wave32 | TR | Active | [[shaders - catalogue 3 (global illumination, reflections and probes)\|3]] |
| `4e816e1ef600ddcf` | compute | 2,201 | TraceShadowRays_Fullres (half-tile reduction bug) | TR | Active | [[shaders - catalogue 2 (local light shadows and shadow atlas)\|2]] |
| `51ada146938b49a2` | compute | 637 | RaytraceShadows_Shared: opaque sun shadow rays | TS | Active | [[shaders - catalogue 1 (sun and directional shadows)\|1]] |
| `534b3645dd344ab2` | compute | 24,378 | RTShadowTrace32HQ_TiledFarOnly | TR | Active | [[shaders - catalogue 1 (sun and directional shadows)\|1]] |
| `559d9f0184e15fe3` | compute | 2,287 | CS_TraceShadowRays_Checkerboard | TR | Active | [[shaders - catalogue 2 (local light shadows and shadow atlas)\|2]] |
| `5bd95fdec765c0d6` | mesh | 5 | Ped pre-skinned mesh shader (variant 5BD9) | HW | Retired | [[shaders - catalogue 5 (retired and disabled)\|5]] |
| `5f13c9550dc4ab39` | compute | 219 | IrradianceCache_ShadowTrace | TS | Active | [[shaders - catalogue 3 (global illumination, reflections and probes)\|3]] |
| `645f920002a6a43f` | compute | 1,938 | DeferredGather_Mixed_Wave32 | TR | Active | [[shaders - catalogue 3 (global illumination, reflections and probes)\|3]] |
| `64ea0f3428db6a24` | pixel | 5 | PS_PropFoliageDeferredTo_GBuffer (rigid) | HW | Retired | [[shaders - catalogue 5 (retired and disabled)\|5]] |
| `6539386abadf88c7` | pixel | 5 | PS_PropFoliageDeferredTo_GBuffer (skinned) | HW | Retired | [[shaders - catalogue 5 (retired and disabled)\|5]] |
| `6697dff15287e544` | compute | 3 | Volumetric froxel light march (nightclub fog blocks) | HW | Retired | [[shaders - catalogue 5 (retired and disabled)\|5]] |
| `6871d6e4b3ac9a10` | compute | 2,647 | CS_TransmissionVolumetrics: water volumetrics | HP | Active | [[shaders - catalogue 4 (volumetrics, water, decals, post and utility)\|4]] |
| `693d1d787d4a22eb` | compute | 23,023 | RTShadowTrace32TemporalHQ_OneOver4RPP_Tiled | TR | Active | [[shaders - catalogue 1 (sun and directional shadows)\|1]] |
| `6d7fe7745ab9c6d8` | compute | 11,999 | RaytraceVBuffer_RayBinning_ShaderBinning_Mixed_WithFar | TR | Active | [[shaders - catalogue 3 (global illumination, reflections and probes)\|3]] |
| `72c739b61097456d` | vertex | 2 | Tiled-lighting rectangle VS | HW | Retired | [[shaders - catalogue 5 (retired and disabled)\|5]] |
| `7c1419b5888b6d38` | compute | 4,162 | CS_Gather_Classified_4: volumetric march | HP | Active | [[shaders - catalogue 4 (volumetrics, water, decals, post and utility)\|4]] |
| `7c649c422f6208e4` | pixel | 535 | Final tonemap and colour grade | HW | Active (USER_ZERO pattern, check) | [[shaders - catalogue 4 (volumetrics, water, decals, post and utility)\|4]] |
| `7ec122fc9eedf367` | compute | 28,378 | RTShadowTrace32TemporalHQ_OneOver8RPP_Tiled | TR | Active | [[shaders - catalogue 1 (sun and directional shadows)\|1]] |
| `813783478ebb80e6` | compute | 25,287 | RTShadowTrace32TemporalHQ_TiledFarOnly | TR | Active | [[shaders - catalogue 1 (sun and directional shadows)\|1]] |
| `881646f629ed5b13` | compute | 11,111 | RTShadowTrace32HQFarOnly | TR | Active | [[shaders - catalogue 1 (sun and directional shadows)\|1]] |
| `89a622617919c92a` | mesh | 14 | Skinned prop foliage mesh shader | HW | Disabled | [[shaders - catalogue 5 (retired and disabled)\|5]] |
| `8e5d070d8d4793ea` | compute | 11,861 | RaytraceVBuffer_RayBinning_ShaderBinning_Shared_WithFar | TR | Active | [[shaders - catalogue 3 (global illumination, reflections and probes)\|3]] |
| `926c46bab3b86bd6` | compute | 2,321 | CS_TransmissionVolumetricsSubmerged: underwater volumetrics | HW | Active | [[shaders - catalogue 4 (volumetrics, water, decals, post and utility)\|4]] |
| `940c2635dc1312f4` | compute | 880 | Radiance probe GI resolve (SSS/translucent) | HW | Active (promotion only) | [[shaders - catalogue 3 (global illumination, reflections and probes)\|3]] |
| `96ccb14ef981fd85` | compute | 7,451 | CS_TraceShadowRays_Eighth | PI | Active | [[shaders - catalogue 2 (local light shadows and shadow atlas)\|2]] |
| `9701445db7a7e2f9` | compute | 8,681 | RTShadowTrace32TemporalHQ_OneOver4RPPFarOnly | TR | Active | [[shaders - catalogue 1 (sun and directional shadows)\|1]] |
| `9ac4b1d124bf5473` | compute | 2,866 | ScreenProbes_TraceRays_RayBinning_BVH_Mixed_ShaderBinning | TR | Active | [[shaders - catalogue 3 (global illumination, reflections and probes)\|3]] |
| `9ad3577822ed8af2` | compute | 10,294 | RTShadowTrace32TemporalHQ_OneOver4RPP | TR | Active | [[shaders - catalogue 1 (sun and directional shadows)\|1]] |
| `a10179ab7eda0dc3` | compute | 2,642 | CS_TransmissionVolumetrics_VolumePortalsOnly | HW | Active | [[shaders - catalogue 4 (volumetrics, water, decals, post and utility)\|4]] |
| `a1b20bc47e3c9597` | compute | 1,959 | CS_RTDistantShadowTrace32_Tiled | TR | Active | [[shaders - catalogue 1 (sun and directional shadows)\|1]] |
| `a1bf269d5b19f025` | compute | 235 | CS_SortRayTiles: radix sort | HW | Active | [[shaders - catalogue 4 (volumetrics, water, decals, post and utility)\|4]] |
| `a25ed0e3d4d521ba` | compute | 119 | CS_ProjectionIteration: fluid Jacobi step | HW | Active | [[shaders - catalogue 4 (volumetrics, water, decals, post and utility)\|4]] |
| `a41f0b553a07e79d` | compute | 26,892 | RTShadowTrace32TemporalHQ_OneOver2RPP_TiledFarOnly | TR | Active | [[shaders - catalogue 1 (sun and directional shadows)\|1]] |
| `a6a6702e5c2a8ba9` | mesh | 983 | Ground-cover (grass) mesh shader | HW | Disabled | [[shaders - catalogue 5 (retired and disabled)\|5]] |
| `a74a0746279f960d` | compute | 3,851 | IrradianceCache_GatherVBuffer | TS | Active | [[shaders - catalogue 3 (global illumination, reflections and probes)\|3]] |
| `a96bb7e19625fc8d` | compute | 12,747 | RTShadowTrace32TemporalHQ_OneOver2RPPFarOnly | TR | Active | [[shaders - catalogue 1 (sun and directional shadows)\|1]] |
| `adc5c689b0552cc2` | mesh | 14 | Rigid prop foliage mesh shader | HW | Disabled | [[shaders - catalogue 5 (retired and disabled)\|5]] |
| `aeb93e0888250bd3` | compute | 4,562 | Primary_GatherVBuffer | TS | Active | [[shaders - catalogue 3 (global illumination, reflections and probes)\|3]] |
| `afeea48bbb9913ad` | compute | 2,620 | CS_RTDistantShadowTraceLeakPlugTemporalUpsample4X32_Tiled | TR | Active | [[shaders - catalogue 1 (sun and directional shadows)\|1]] |
| `b0f711280e298008` | compute | 2,626 | RTDistantLODLightShadow | TR | Active | [[shaders - catalogue 1 (sun and directional shadows)\|1]] |
| `b1317a69b11072be` | compute | 125 | Radix histogram / scatter | HW | Active | [[shaders - catalogue 4 (volumetrics, water, decals, post and utility)\|4]] |
| `b1e1f8b58b12a8bb` | compute | 11,814 | RTShadowTrace32TemporalHQFarOnly | TR | Active | [[shaders - catalogue 1 (sun and directional shadows)\|1]] |
| `b1eb5db361c10621` | compute | 1,572 | Shadow-mask atlas spatial filter | HP | Active | [[shaders - catalogue 2 (local light shadows and shadow atlas)\|2]] |
| `b58eb3ca6ee46427` | compute | 8,200 | IrradianceCache_GatherVBuffer_WithFar | TS | Active | [[shaders - catalogue 3 (global illumination, reflections and probes)\|3]] |
| `b7a81f5b96f4ca93` | mesh | 362 | Standard deferred-PBR meshlet shader | HW | Disabled | [[shaders - catalogue 5 (retired and disabled)\|5]] |
| `b8f3f7979d6bbc50` | compute | 307 | CS_WriteRasterClassificationResults | HW | Active | [[shaders - catalogue 4 (volumetrics, water, decals, post and utility)\|4]] |
| `b96880482a17f632` | compute | 335 | CS_ProjDecalReduceClassification_Vectorized | HW | Active | [[shaders - catalogue 4 (volumetrics, water, decals, post and utility)\|4]] |
| `be1e7049f0bd75d0` | compute | 1,939 | DeferredGather_Shared | TR | Active | [[shaders - catalogue 3 (global illumination, reflections and probes)\|3]] |
| `be59cd593738e557` | compute | 1,819 | PPR_Raytrace: ray-traced reflections | TS | Active | [[shaders - catalogue 3 (global illumination, reflections and probes)\|3]] |
| `c07823591d4c66c0` | compute | 1,576 | Shadow-mask atlas filter/upsample | HP | Active | [[shaders - catalogue 2 (local light shadows and shadow atlas)\|2]] |
| `c2d3fdeffa839418` | compute | 16,528 | RTShadowTrace32TemporalHQ_OneOver2RPP | TR | Active | [[shaders - catalogue 1 (sun and directional shadows)\|1]] |
| `c3f65a5eb6b8cbb3` | pixel | 1,773 | Clustered/froxel item binning by rasterisation | TS-style decompile | Active | [[shaders - catalogue 4 (volumetrics, water, decals, post and utility)\|4]] |
| `c4183d3cbee28e8e` | compute | 1,077 | CS_ProjDecalResolve_Vectorized | HW | Active | [[shaders - catalogue 4 (volumetrics, water, decals, post and utility)\|4]] |
| `c44697c4f620d86e` | compute | 1,936 | DeferredGather_Mixed | TR | Active | [[shaders - catalogue 3 (global illumination, reflections and probes)\|3]] |
| `ca91c1392fd098a4` | compute | 5,244 | ScreenProbes_TraceRays_BVH_Shared_ShaderBinning_WithFar | TR | Active | [[shaders - catalogue 3 (global illumination, reflections and probes)\|3]] |
| `caf96a3229145fa6` | compute | 4,941 | CollisionRaytraced: particle collision | TR | Active | [[shaders - catalogue 4 (volumetrics, water, decals, post and utility)\|4]] |
| `d3c330847c597f3c` | compute | 338 | CS_ClassifyTilesOptimised_v2: water tiles | HW | Active | [[shaders - catalogue 4 (volumetrics, water, decals, post and utility)\|4]] |
| `d50c03da6d935d87` | compute | 13,744 | RTShadowTrace32TemporalHQ_OneOver8RPP | TR | Active | [[shaders - catalogue 1 (sun and directional shadows)\|1]] |
| `d5f6125b52723fc9` | compute | 5,243 | ScreenProbes_TraceRays_BVH_Mixed_ShaderBinning_WithFar | TR | Active | [[shaders - catalogue 3 (global illumination, reflections and probes)\|3]] |
| `d72397c79be4bd1a` | compute | 217 | CombineFacingCount..._BoundsCheck: underwater mask | HP | Active | [[shaders - catalogue 4 (volumetrics, water, decals, post and utility)\|4]] |
| `dbdbf36298727135` | compute | 8,490 | TraceShadowRays_FullAdaptive | PI | Active | [[shaders - catalogue 2 (local light shadows and shadow atlas)\|2]] |
| `e4a9f58e3acfcf7b` | compute | 1,172 | CS_ProjDecalResolve_Scalarized | HW | Active | [[shaders - catalogue 4 (volumetrics, water, decals, post and utility)\|4]] |
| `e732a8b4bea4c0dd` | vertex | 84 | VS_TileGridDefaultPass: DOF tile grid without GS | HW | Retired | [[shaders - catalogue 5 (retired and disabled)\|5]] |
| `e8c962358d862e3f` | compute | 2,141 | CS_RTDistantShadowTraceLeakPlug32_Tiled | TR | Active | [[shaders - catalogue 1 (sun and directional shadows)\|1]] |
| `e9c39e7efe3c508d` | compute | 14,818 | RTShadowTrace32HQ | TR | Active | [[shaders - catalogue 1 (sun and directional shadows)\|1]] |
| `eae3498e6553afa8` | compute | 181 | CS_CalcRasterClassificationListCounts | HW | Active | [[shaders - catalogue 4 (volumetrics, water, decals, post and utility)\|4]] |
| `ecbdc68c0c21db6f` | compute | 342 | CS_ClassifyTilesOptimised_v2 (BoundsCheck) | HW | Active | [[shaders - catalogue 4 (volumetrics, water, decals, post and utility)\|4]] |
| `f0c91b4d2578f5bf` | compute | 1,017 | CS_GenerateMaterialMasks | HW | Active (promotion only) | [[shaders - catalogue 3 (global illumination, reflections and probes)\|3]] |
| `f22a76fcb967ee59` | compute | 4,078 | ScreenProbes_TraceRays_RayBinning_BVH_Mixed_ShaderBinning_WithFar | TS | Active | [[shaders - catalogue 3 (global illumination, reflections and probes)\|3]] |
| `f607780aa8e502d0` | compute | 293 | IrradianceCache_ShadowTrace_WithFar | TS | Active | [[shaders - catalogue 3 (global illumination, reflections and probes)\|3]] |
| `f656e96a62bb116b` | compute | 12,082 | RTShadowTrace32TemporalHQ_OneOver8RPPFarOnly | TR | Active | [[shaders - catalogue 1 (sun and directional shadows)\|1]] |
| `f76abe011ea678b3` | compute | 3,418 | ScreenProbes_TraceRays_BVH_Mixed_ShaderBinning | TR | Active | [[shaders - catalogue 3 (global illumination, reflections and probes)\|3]] |
| `f841ad74ec6e7367` | mesh | 4 | Ped pre-skinned mesh shader | HW | Retired | [[shaders - catalogue 5 (retired and disabled)\|5]] |
| `fb515ca95d694c18` | compute | 37,483 | RTShadowTrace32HQ_Tiled | TR | Active | [[shaders - catalogue 1 (sun and directional shadows)\|1]] |
| `ffd9788ba9fec033` | compute | 40,324 | RTShadowTrace32TemporalHQ_OneOver2RPP_Tiled | TR | Active | [[shaders - catalogue 1 (sun and directional shadows)\|1]] |

## The five biggest levers for a GPU-limited RTX 2070
1. **Cap see-through (alpha-tested) candidates per shadow ray** (65,534 today) behind a low-end option, in the RTShadowTrace32 family and `trace_shadow_rays.hlsli`: [[shaders - catalogue 1 (sun and directional shadows)]], [[shaders - catalogue 2 (local light shadows and shadow atlas)]].
2. **Stop forcing every triangle through shader code** in GI/probe rays (FORCE_NON_OPAQUE sites): split into hardware-only opaque queries, or mark always-opaque geometry in the host structures: [[shaders - catalogue 3 (global illumination, reflections and probes)]].
3. **Cheaper alpha tests**: sample alpha at a coarser mip and treat far-structure casters as opaque.
4. **Offer lower ray-rate variants** (map OneOver2RPP/Tiled hashes to OneOver4/8RPP code) as a shadow-quality setting (needs checking per pair).
5. **De-duplicate the huge generated families** (20 RTShadowTrace32 files, 8 screen-probe files, 6 V-buffer files) into shared includes: less register pressure, faster PSO compile, fewer first-run stutters.

## Related
- [[shaders - how replacement shaders work]]
- [[shaders - catalogue 1 (sun and directional shadows)]]
- [[shaders - catalogue 2 (local light shadows and shadow atlas)]]
- [[shaders - catalogue 3 (global illumination, reflections and probes)]]
- [[shaders - catalogue 4 (volumetrics, water, decals, post and utility)]]
- [[shaders - catalogue 5 (retired and disabled)]]
