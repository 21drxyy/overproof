---
crate: larp-shader
files:
  - crates/larp-shader/src/emit/by_hash.rs (1266 lines)
  - crates/larp-shader/src/emit/by_hash/whole.rs (277 lines)
  - crates/larp-shader/src/emit/by_hash/rules.rs (246 lines)
  - crates/larp-shader/src/emit/by_hash/alike.rs (22 lines)
  - crates/larp-shader/src/emit/by_hash/batched_lane_reads.rs (8 lines)
  - crates/larp-shader/src/emit/by_hash/bounded_scalar_reads.rs (15 lines)
  - crates/larp-shader/src/emit/by_hash/chosen_samplers.rs (56 lines)
  - crates/larp-shader/src/emit/by_hash/counted_views.rs (11 lines)
  - crates/larp-shader/src/emit/by_hash/defrag_scan.rs (97 lines)
  - crates/larp-shader/src/emit/by_hash/exchanged_adds.rs (20 lines)
  - crates/larp-shader/src/emit/by_hash/fog_tile_bounds.rs (7 lines)
  - crates/larp-shader/src/emit/by_hash/half_wave_lds.rs (17 lines)
  - crates/larp-shader/src/emit/by_hash/idle_lds_reads.rs (68 lines)
  - crates/larp-shader/src/emit/by_hash/lds_bytes.rs (14 lines)
  - crates/larp-shader/src/emit/by_hash/ordered_views.rs (27 lines)
  - crates/larp-shader/src/emit/by_hash/own_barriers.rs (94 lines)
  - crates/larp-shader/src/emit/by_hash/profiles.rs (67 lines)
  - crates/larp-shader/src/emit/by_hash/stripped_gone.rs (84 lines)
  - crates/larp-shader/src/emit/by_hash/reflection_tests.rs (855 lines)
  - crates/larp-shader/src/emit/by_hash/sun_tile_tests.rs (139 lines)
lines: 3390
tags: [audit, audit/larp-shader, topic/per-shader-fixes, topic/wave64, topic/shader-cache, topic/shadows, topic/reflections, topic/water]
aliases: [by_hash, per shader fixes, shader hash rules, WHOLE, Rule LanePairs, WaveWide, WaveWideMade, ConsoleBranches, LocalWaves, rules_for, cache key rules, OptProfile, LARP_SHADER_PROFILES, LARP_PAIRED_SHADOWS, LARP_CLASSIFIER_UINT, LARP_SUN_TILE_PACK, LARP_WATER_TAPS, IDLE_LDS_READS, STRIPPED_GONE, LOOPS_OPEN, CHOSEN_SAMPLERS, OWN_BARRIERS, ORDERED_VIEWS, EXCHANGED_ADDS, BOUNDED_SCALAR_READS, tiled shadows, staircase shadows, water resolve]
---
# Per-shader fixes keyed by hash (`by_hash`)

**In one paragraph:** the game's shaders never change (the title is not updated), so when one particular shader needs special treatment the translator keys the fix to that shader's **hash** (a fingerprint of its bytes) and the fix is permanent. This module holds every such exception: which translation form a wave64 program must use on a 32-lane GPU, small lowering tweaks for named programs, per-program optimisation profiles, a few hand-written GFX10 code patches (detailed in [[larp-shader - emit by_hash code replacements (code.rs)]]), and the digest of all of it (`rules_for`) that goes into the shader cache key so changing a rule re-translates exactly the affected shaders. The data lives in small `by_hash/*.rs` files (included with `include!`) and each entry has a comment explaining what in the console code justifies it.

## At a glance
| | |
|---|---|
| Job | Look up per-program rules; scope them thread-locally during emission; digest them for the cache key; patch code bytes |
| Runs on | Translation threads (lookups per translation), cache-key computation in `larp-gpu` (`rules_for`, `code_key`, `classifier_uint` re-exported at `mod.rs:110`) |
| Hot path? | No. `hash()` BLAKE3 of the container is computed many times per translation (every `rule(c)`, `lowering(c)`, `stripped_gone(c)` … call re-hashes, see Performance) |
| Depends on | `blake3`, [[larp-shader - sites]] (`sites::feed`), [[larp-shader - native]] (`patched_code` calls `replace_code`, `native.rs:177`) |
| Used by | [[larp-shader - emit (translation entry and form selection)]], [[larp-shader - lower]] (`current_lowering`, `current`), [[larp-shader - emit bitcode optimiser (opt.rs)]] (`current_opt_profile`, `opt.rs:2084`, `2103`), [[larp-gpu - shader cache]] |

## How it works

### Three kinds of key (`by_hash.rs:1-32`)
1. **Code key** = (length, FNV-1a 64 of the stored GFX10 code) (`code_key`, `by_hash.rs:180-184`) for **code replacements** (`CODE`, `SUN_TILE_PACK`, `WATER_TAPS`) and `LDS_BYTES`. Applied by `replace_code` before decoding (`by_hash.rs:164-176`): words written over `from..to`, rest padded with `s_nop`. Rules with `every_host: false` apply only on 32-lane hosts (`by_hash.rs:157-160`) – i.e. **always on the owner's RTX 2070**.
2. **DXIL-part key** = first 8 bytes of BLAKE3 of the container's `DXIL` part (`key`, `by_hash.rs:230-236`) for `TABLE` (`Rules`: `swizzle_exec`, `unread` edges).
3. **Program hash** = first 8 bytes of BLAKE3 of the whole container (`hash`, `by_hash.rs:815-818`) – the 16-hex name used in logs, saved shaders and crash reports – for everything else.

### Scoping
`emit_forms` enters the rules, hash and lowering details as thread-locals with RAII guards (`enter`, `enter_hash`, `enter_lowering`, `by_hash.rs:249-297`, `734-770`), so every form tried for a program sees them, and they are restored afterwards.

### Forms (`Rule`, `by_hash.rs:301-354`; table `WHOLE` from `whole.rs`)
- `WaveWide`: per-lane branches around cross-lane code taken by the whole console wave, halves exchange through LDS; tried before stripped/approximate forms.
- `LanePairs`: each host thread runs two console lanes (see [[larp-shader - emit bitcode loops and lane pairs]]); tried first.
- `ConsoleBranches`: like WaveWide but after the exact forms, with per-lane resource tracking and console-branch rules.
- `WaveWideMade`: WaveWide plus first-lane reads of scalar-made values without exchange ([[larp-shader - emit wave analyses (alike and made)]]).
- `LocalWaves`: each half-wave as its own wave when only the allocation idiom is wave-wide.
`rule_of` (`by_hash.rs:825-832`): with `LARP_PAIRED_SHADOWS=0`, `922e1d0ee1e19a85` and `be6ce5d849d51127` get no rule and `2620618869072a85` gets `WaveWide` instead of `LanePairs`.

### Lowering details (`Lowering`, `by_hash.rs:652-695`)
Flags read by `lower.rs` through `current_lowering()`: `alike`, `halves`, `batch`, `counted`, `chosen_samplers`, `own_barriers`, `ordered_views`, `exchanged_adds`, `bounded_scalar_reads`, `uint_buffer`. Separate lists: `IDLE_LDS_READS` (`by_hash.rs:570-579`), `STRIPPED_GONE` (`by_hash.rs:781-812`), `LOOPS_OPEN` (inline, `by_hash.rs:788-803`).

### Optimisation profiles (`OptProfile`, `by_hash.rs:362-560`)
21 profiles trading cross-block CSE, hoisting, LICM, `DOM_LOADS`, sinking, rematerialisation and wide loads against register pressure (occupancy). `Auto` = the optimiser's own heuristic. Table `PROFILES` (`profiles.rs`, adapted from Whiskey v0.1.1). **`LARP_SHADER_PROFILES`** overrides: a spec like `hash=profile, *=Standard` with `#` comments, or `@path` to a file (`parse_profile_spec`, `by_hash.rs:483-536`); env entries beat the table, `*` beats the table for all programs (`opt_profile_of`, `by_hash.rs:540-555`).

### Cache-key digest (`rules_for`, `by_hash.rs:900-986`)
BLAKE3 over a tagged canonical encoding (`Feed`, `by_hash.rs:1017-1060`) of everything that applies to the program: code rules (tag 1) and LDS bytes (10), `TABLE` (2), `WHOLE` (3), lowering lists (4, with 8 for `uint_buffer`, 9 for bounded reads), idle LDS reads (5), stripped gone (6), sites (7), water fallback (11), profile (12). `NO_RULES` (32 zero bytes) when nothing applies (`by_hash.rs:889`). The data files are deliberately not in `crate::sources`, so editing a comment or adding an entry re-keys only the affected programs.

### Water resolve fallback guard (`by_hash.rs:834-886`)
For `CS_TemporalResolve2_Water` (`9a33a94e28209a2f`): the two five-tap fallback searches skipped the ray-ID check the guided taps do (iceboerg00/larp-amd #720). Ten load offsets (`WATER_FALLBACK_LOADS`) get the reject-bit-29 test using the ray-ID view at table (1, 48) if the same table supplies it next to radiance (1, 104) (`water_ray_view`). Used by `lower` (unsure of exact lines).

### Classifier UINT flags (`by_hash.rs:697-711`)
`LARP_CLASSIFIER_UINT` (default: on for AMD only): three classifier programs read their packed tile flags through an R32_UINT view at (user data 4, dword 480). Comment: "This loses tiled shadows on RTX 5060", hence NVIDIA default off.

## Table of every hash-keyed fix

### Translation forms (`whole.rs`, consulted by `rule_of`)
| Hash | Program | Rule | Why (from the entry comment) |
|---|---|---|---|
| 804b342cb4b9d1e9 | CS_ShadowRenderTiledMiscCB | LanePairs | Stripped form showed 16x16 "staircase" blocks in local-light shadows on RTX 5070 Ti (#391); tile word, `s_bcnt1` decisions and flag epilogue are wave-wide (`whole.rs:5-15`) |
| ab5455fc6abb804f | CS_ShadowRenderTiledCascadesAlpha | LanePairs | Tile writers with independent waves, no LDS: keep 64-lane ballots without barriers (`whole.rs:17-30`) |
| 31d703207b51549a | CS_ShadowRenderTiledMiscAlpha | LanePairs | same |
| 1d44a723bdebbf27 | CS_ShadowRenderTiledMiscHairAlpha | LanePairs | same |
| 65de113e23fa4fdd | CS_ShadowRenderTiledMisc | LanePairs | same |
| 466ec41d3f9d24c0 | CS_ShadowRenderTiledMiscPPPC | LanePairs | same |
| 56f3bf2d9388e5a7 | CS_ShadowRenderTiledMiscCBPPPC | LanePairs | same |
| 240cb516c1af0bc3 | CS_ShadowRenderTiledMiscHair | LanePairs | same |
| b4b0427232707598 | CS_ShadowRenderTiledMiscHairPPPC | LanePairs | same |
| abd7a22106898c66 | CS_ShadowRenderTiledMiscHairAlphaPPPC | LanePairs | same |
| d7db57731ada919b | CS_ShadowRenderTiledCascadesAlphaPPPC | LanePairs | same |
| 922e1d0ee1e19a85 | CS_ShadowRenderTiledCascadesAlphaCB | LanePairs (none if `LARP_PAIRED_SHADOWS=0`) | Sun tiled shadows: 144 group barriers per pass stripped vs 1 paired (`whole.rs:32-38`) |
| be6ce5d849d51127 | CS_ShadowRenderTiledCascadesCB | LanePairs (none if `LARP_PAIRED_SHADOWS=0`) | same |
| 0a5ecfee6b79e13b | CS_GenerateShadowMasks_HairOnly | WaveWide | Wave = 8x8 tile: bounding-box reductions, 64 list workers, tile-wide choices; halves would give half tiles (`whole.rs:40-55`) |
| bc76c37f9fa3672b | CS_GenerateShadowMasks | WaveWide | same code at other offsets |
| 12b0005a30bc18a9 | CS_GenerateShadowMasks_Raytraced | WaveWide | same |
| c4183d3cbee28e8e | CS_ProjDecalResolve_Vectorized | ConsoleBranches | "Is the whole tile on one decal" decides derivatives vs explicit LOD (`whole.rs:60-71`) |
| e4a9f58e3acfcf7b | CS_ProjDecalResolve_Scalarized | ConsoleBranches | Tile goes by its first lane's records; lane 32 is another pixel (`whole.rs:72-80`) |
| 136986812880cead | CS_GatherDensityAreaForReadBack | ConsoleBranches | Wave OR of light bits walked by every lane (`whole.rs:81-88`) |
| 8dd8d739047fe557 | CS_GenerateShaderBinOffsets | ConsoleBranches | 64-lane prefix sums; lane 63 adds totals (`whole.rs:89-97`) |
| ce2378e5e8711aad | CS_GatherDiffusion | ConsoleBranches | Wave OR of light masks (`whole.rs:98-102`) |
| 2561af9577c47289 | ptfx_CS_lightAtlas_Sprite | WaveWideMade | Min/max z-bins and mask OR are data; skip at 0x377c kept (loop needs a lane in EXEC) (`whole.rs:103-116`) |
| b7953a05b189dfc1 | CS_DeferredFallbacksAlpha_SkyProbe | WaveWideMade | Wave OR of probe masks blended by every lane (`whole.rs:117-124`) |
| 40bc5fd052acfdf4 | CS_DeferredFallback_Fallback | WaveWideMade | Same, two word loops (`whole.rs:125-137`) |
| f8f712930c606707 | CS_DeferredFallback_BVH | WaveWideMade | same code |
| 294e7cdd91ebd1f1 | CS_DeferredFallback_Voxels | WaveWideMade | same code |
| b2711644ca5566cc | CS_Gather | WaveWide | Word/cell ORs walked bit by bit; wave min/max bins (`whole.rs:143-150`) |
| 0903802745985664 | CS_Gather_Reference | WaveWide | same walks |
| a893b565f10994b2 | CS_ResolveVBuffer_Voxels | WaveWide | Two probe walks (`whole.rs:154-159`) |
| d3e5b737ea7cc150 | CS_ClusterLightsWorldSpace | WaveWideMade | 64 lanes test 64 lights, answer read as a 64-bit number (`whole.rs:160-169`) |
| 55d2bce91ec9abcc | CS_ClusterLightsWorldSpaceIntensityBased | WaveWideMade | identical code |
| a53a7977fe762268 | CS_IrradianceCache_Shade | WaveWide | Volume and light loops over wave ORs; 35 branches made wave-wide; all loops bounded (`whole.rs:173-200`) |
| be14e72d86362031 | CS_IrradianceCache_ShadeSecondary | WaveWide | same, 34 branches |
| 2cc4c197ee29e291 | CS_Tiling_Generate_Opaque | ConsoleBranches | Class loop through LDS[0] needs both halves every round (`whole.rs:207-230`) |
| 6f225b641c5b0708 | TV_Tiled_LocalLights | WaveWide | Tile sums; skips kept or loops ran to the limit and lost stores (`whole.rs:231-242`) |
| 1aa247ed3653b616 | TV_GenerateTiles | LocalWaves | Exchanged form lost tiles on native D3D12: black 8x4-tile blocks on water transmission (`whole.rs:243-254`) |
| 2620618869072a85 | CS_RTConstantCostShadowsTileClassificationNormalCones | LanePairs (WaveWide if `LARP_PAIRED_SHADOWS=0`) | RT local shadows classifier, otherwise per-half-wave form (`whole.rs:256-262`) |
| eb9a057a81d18c42 | CS_TraceShadowRays_ScreenSpaceOnlyFullRes | WaveWide | `s_bcnt1` choose the tile's path (`whole.rs:263-267`) |
| 7168dd781ca7efb9 | CS_RayPrePass_Opaque_SSR | WaveWide | Stripped form gave 4x4 stair-steps (small squares) in reflections (`whole.rs:269-275`) |
| d2b169b82f67ec5b | CS_RayPrePass_Alpha | WaveWide | same |

### Lowering overrides by DXIL-part key (`rules.rs`, `TABLE`)
| Code key (container) | Program | Override | Why |
|---|---|---|---|
| cdbef7a4c5a6bfb2 (2da4beb386509b77) | CS_AlphTransmissionPrefilterMip | `swizzle_exec`: `ds_swizzle` reads 0 from lanes outside EXEC | v0 holds a thread index in off-image lanes; edge blocks took it as neighbour max (`rules.rs:5-19`) |
| 1009d1166a927375 (0ae69044bfd15035) | CS_RaytracingResolve_ae7b7f3c_Wrapped | unread s1, s7 on edge 0x4314→0x4318 | Material layer's `valid` flag 0 on that edge; registers hold descriptor/mask junk no lane reads (`rules.rs:20-59`) |
| 49d42693dffe5a15 (be85f65a58656cec) | same | unread s1, s7 on 0x431c→0x4320 | same, 8 bytes on |
| c0252be536973bb0 (4e69dc8770bf27fc) | same | s1 on 0x3fb0→0x4020; s1, s6 on 0x4b18→0x4b98 | same |
| 3e8378347ebfd6ef (a73284b60aa303ed) | same | s1 on 0x4128→0x4198; s1, s6 on 0x4c90→0x4d10 | same |
| 2888ef2125613a27 (f018c205b5199d39) | same | s1 on 0x40f8→0x4168; s1 on 0x4c60→0x4cd8 | same |
| f2e4d715aed9aaa5 (203f78efece5bbdf) | CS_RaytracingResolve_b1139868_Wrapped | s1 on 0x3b70→0x3be0; s1 on 0x4754→0x4758 | same |
| 3c892f752a0ec7b1 (52ab310c43b9f99c) | same | s1 on 0x3cb0→0x3d20; s1, s9 on 0x4818→0x4890 | same |
| a9b16f07d49b0865 (a1266cc7391ae0d6) | same | s1 on 0x3cc0→0x3d30; s1 on 0x48a4→0x48a8 | same |
| 21f414fca24daada (3d10c5ac254b9a3d) | same | s12 on 0x277c→0x2780 | Layer test without index (`rules.rs:204-221`) |
| 7dbc0571bb32c1b7 (11eeb27c2d15980d) | CS_PrescalarizeLightLoop_68be7063_Wrapped | v15-v18 unread on 0xe4→0x280 | M0 ≤ 11 so `movrel` never touches v15-18; descriptor dwords there have no host form (`rules.rs:222-245`) |

### Lowering lists (program hash)
| List | Hash | Program | Effect / why |
|---|---|---|---|
| ALIKE | 0a5d4f9047b3dce4 | CS_IrradianceCache_IntegrateIrradianceSH | Use `alike` analysis: first-lane reads are the probe's own data, no exchange (`alike.rs:5-15`) |
| ALIKE | a53a7977fe762268, be14e72d86362031 | CS_IrradianceCache_Shade / ShadeSecondary | Same, plus scalar branches in wave-wide regions |
| HALF_WAVE_LDS | 0a5d4f9047b3dce4 | IntegrateIrradianceSH | LDS tree reduction rounds only in lanes < 32: one host wave, halves meet between rounds (`half_wave_lds.rs`) |
| BATCHED_LANE_READS | 0a5d4f9047b3dce4 | IntegrateIrradianceSH | 27 `v_readlane` of lane 0 share 2 barriers instead of 54 |
| COUNTED_VIEWS | ceb5eb68cd99cb07 | ShallowWaterSim CS_MinTimestepReduce | View loaded only to read its record count: use host view size / stride |
| EXCHANGED_ADDS | 7f61193d2c0e5f22 | CS_BeginUpdate (particles) | LDS add of a negated value as compare-exchange loop: NVIDIA's driver refused the pipeline (0x8007000E) |
| BOUNDED_SCALAR_READS | fd67a8f1ed9dbd52, 99c77b686a2d332c | Mirror makeup decoration blur (H, V) | Scalar reads past a 16-byte view must read 0 (console range check); in-heap reads saturated the face's alpha (#3259) |
| ORDERED_VIEWS | 8c5ae9ea0f2158eb, a76619e2dcb45652, aafcf40b30b9df18, c1dacd75698a5db8, c94ff21793ffd81e, f0296ce9fbe481cb, 09cee52e3ebbdf51, 1b1bee1ab00a82b5, 5ac9e7769a54e90c, bb3f113d13bd2788 | PS_PedTexturedCutOutTint_Zero (10 builds) | Its 3 UAVs declared rasterizer-ordered (ROV) to replace the console's ordered-section wait (paired with code replacements) |
| OWN_BARRIERS | 6b82bc7d22016cb5 (8187 dw) | CS_CollectTriangles_Meshlets | 16 console waves, local waves need no extra barriers; LDS cut to 8187 dwords + counter |
| OWN_BARRIERS | 6832a9da15c2e584 (8187) | CS_CollectTriangles | same |
| OWN_BARRIERS | 1d434307d981352a (5123) | CS_BuildProjDecalTrailVertexBufferFromNodes | 8 waves; appends by atomics, bitonic sort with own barriers |
| OWN_BARRIERS | 3b02415f67c6b0d8 (5123) | CS_BuildProjDecalTrailProjectionBoxInstances | same |
| uint_buffer | 9991e29feaa26e3e, 67353810417f6c19, 4e9b58cc637d9272 | Tile classifiers | R32_UINT flags view (4, 480) if `LARP_CLASSIFIER_UINT` (AMD default) |
| LOOPS_OPEN | d7db57731ada919b, b4b0427232707598, abd7a22106898c66, f133e35efed2a48a, 20b78ee12ecdb57d, ce79e9eba7ae0348, fa0bd10a35bfef3c, 922e1d0ee1e19a85, be6ce5d849d51127 | Tiled shadow programs | Stripped forms drop the cautious half of the stall guard (water program 5dc3b25986622949 keeps it) |

**IDLE_LDS_READS** (`idle_lds_reads.rs`; LDS reads in lanes outside EXEC are kept inside group memory, avoiding "Out-Of-Range Address" faults with NVIDIA shader error reporting): 3c196d81eca7ff15 CS_ScanMip0, acf14a70f37fb012 ScanMip1, f79824724d8e2daf ScanMip2, f0aa2b1e79275592 ScanMip3, 71883e40620a567a CS_TemporalResolve2_Opaque_FrameStatistics, 0a5ecfee6b79e13b / bc76c37f9fa3672b / 12b0005a30bc18a9 CS_GenerateShadowMasks*, 2cc4c197ee29e291 CS_Tiling_Generate_Opaque, eb9a057a81d18c42 CS_TraceShadowRays_ScreenSpaceOnlyFullRes, 5b2ce592c3a5dd09 CS_DensityShadowMapMips, 5dc3b25986622949 CS_TV_Tiled, 6f225b641c5b0708 TV_Tiled_LocalLights, 03e3e26783a5799b CS_RayBudgeting_Cull_RayBinning, 119ee96f602f1668 CS_MergeQuads, 55679a0547649d0b CS_Tree_BatchCull, 647443e8b7b68415 CS_GeneratePowerOfTwoMips, 7168dd781ca7efb9 CS_RayPrePass_Opaque_SSR, 78c04f8d197a2904 CS_AmbientMapSkyClassified32, 7c4002c5baa28f33 CS_GenerateNonPowerOfTwoAlongYMips, 89d08e561897d4e5 CS_Tree_BatchCull_ImposterOnly, d2b169b82f67ec5b CS_RayPrePass_Alpha, dd411d22d78b3625 CS_GenerateRayBins, df3cf10a274e26ca CS_Emit_Static_Cylinder, e24dff38794241ab CS_AmbientMapSkyClassified16, eae3498e6553afa8 CS_CalcRasterClassificationListCounts, e798cc38df9dabc0 CS_LightMapPropagate, f8f50ab85e7b10bb CS_DrawBatch, cbf9b65f2249ba96 CS_CullWaterPatchesUsingCalmingInfo (#3531/#2404), bad01f53f53248e5 plane-shot LDS fault (#3531/#2410), 34992f2b65a789a5 TemporalResolve1_Alpha, 67353810417f6c19 CS_CalcRTClassificationListCounts.

**STRIPPED_GONE** (`stripped_gone.rs`; in forms that drop `s_cbranch_execz` skips, a wave with no lane left does nothing behind the mark instead of walking scalar code on junk and looping to the limit): e75ab410050ae3e0 CSVegetationPtFxOBBGpuSpawn, 5c6224a6bc3a4066 / 9bdd33d77fb8ca0f CS_AlphaTransmissionDepthTileGenerationMip1/Mip25, e24dff38794241ab / 78c04f8d197a2904 CS_AmbientMapSkyClassified16/32, eae3498e6553afa8 CS_CalcRasterClassificationListCounts, 058b0f6379a8e312 CS_ComputeFeedbackList, 5b2ce592c3a5dd09 CS_DensityShadowMapMips, a1f6cdf8874960a9 CS_DistanceWindowEmissivesCulling, f8f50ab85e7b10bb CS_DrawBatch, df3cf10a274e26ca CS_Emit_Static_Cylinder, 92c12c7a7d607a9a CS_GenBlurArgs, 7c4002c5baa28f33 / 647443e8b7b68415 mip generators, 9d1d228b02e56a96 / 2809db6c31de483d CS_GenerateRayBinOffsets, dd411d22d78b3625 CS_GenerateRayBins, bfad8c6743ac5977 CS_HairTileClassify, e07a678d3f79d4cd CS_IrradianceCache_RegisterAllocationRequests, e798cc38df9dabc0 CS_LightMapPropagate, 119ee96f602f1668 CS_MergeQuads, 14264103296aa43a CS_Primary_RegisterAllocationRequests, 0e90505eff274aa4 CS_ProjDecalClassify, 1f1fbd86759b3da2 / b96880482a17f632 CS_ProjDecalReduceClassification_Scalarized/Vectorized, 03e3e26783a5799b CS_RayBudgeting_Cull_RayBinning, d2b169b82f67ec5b / 7168dd781ca7efb9 CS_RayPrePass_Alpha/Opaque_SSR, the 18 tiled shadow programs (f133e35efed2a48a, 20b78ee12ecdb57d, ce79e9eba7ae0348, fa0bd10a35bfef3c, 922e1d0ee1e19a85, be6ce5d849d51127, d7db57731ada919b, ab5455fc6abb804f, 191ecaed66eea3b1, 31d703207b51549a, 56f3bf2d9388e5a7, 804b342cb4b9d1e9, abd7a22106898c66, 1d44a723bdebbf27, b4b0427232707598, 240cb516c1af0bc3, 466ec41d3f9d24c0, 65de113e23fa4fdd), 0c028454b58543f0 CS_ShadowUnifiedClearRaster, a1bf269d5b19f025 CS_SortRayTiles, 5dc3b25986622949 CS_TV_Tiled, 2b17036bf3a1d615 / f8a6133bfedc5759 tile classification neighbourhood, b22a16a178976e1b CS_TransposeVecMatMulAlignedOperation, 89d08e561897d4e5 / 55679a0547649d0b CS_Tree_BatchCull(_ImposterOnly), 369cbe906ea72764 CS_Visibility, b8f3f7979d6bbc50 CS_WriteRasterClassificationResults, c9da71da40af2e28 ptfx_CS_PreRenderSprite.

**CHOSEN_SAMPLERS** (`chosen_samplers.rs`; immediate sampler picked by a scalar branch, clamp vs wrap: sample with both static samplers and pick per channel by the edge taken, since the host has no "phi of sampler handles"; 101 places in 40 programs): 925d917ce78662eb MST_DS_CascadeShadows_PNTriTexture; efce39ec51c443c0, f4fd42dc10ebd74d MST_DS_TerrainTransform; 028198219db43888, 386771306a526f9e, 433fb2aeec8a63f2, 4909ccd69ef29ded, 6c3a24ab3406c760, 95d14fac2a5b5840, cbfeba8fce1dd1ae PS_MirrorReflectionTexturedDeferred; 023e53b08ce01357, 5a94c88f2ee40bc8, 86c214405bf22736, a7dc32bf2185e215, bc78a82ba2382a71, d54ba0ff001dabdd PS_PuddleDetect; 006267451f43e7de, 103ee468bb36e9f7, 45fa76191e66c3ce, 481ab63a1473061d, 54fac5d3e86f9aa3, 70b1e733c912c8e9, 7da1402abc1d4af4, 91321f9948435001, ce86cdeea9f1b2c7, f70d4e2a8eb354a6 PS_TexturedDeferred; 17cb5f1075a00ef9, 5ff5fd0611b044d1, 70cb520ef8275799, 71f318decc1233b0, bb23eaac564f1d86, c8bf259e98736faf, d7f87775f42fab9f PS_TexturedLit_8; 36fcfa1f850bdcf1, 4336a35992d1fa4b, 58899977d59e95c9, 676c77fe81c73ce6, 8f0871129b4f3061, cbf2f85a3c0e5043, e2f95452ecaeb5e6 PS_TexturedLit_ReflectionMap.

**PROFILES** (`profiles.rs`, optimisation profile per program; NoHoist, BalancedRemat, …): compute 922e1d0ee1e19a85 NoHoist, 5cf00dc39042edaf BalancedRemat, be6ce5d849d51127 BalancedSinkRemat, 6bb493a39685ddcc AggressiveRemat, 919bafe017d59512 NoHoistWide, f133e35efed2a48a AggressiveSinkRemat, df11dcd012cd7382 BalancedRematWide, 0a5ecfee6b79e13b AggressiveSinkRemat, a3d1a26ad0c8c2cd NoFixed, 1c8165626a581de4 NoHoist, 20b78ee12ecdb57d BalancedSinkRemat, cf7a9d328289d2a8 LoopOnlyDescWide, 348e1e8c414c7eca NoFixed, 9938c251a313fe28 LoopOnlyDescWide, ab5455fc6abb804f NoFixed, 9c15f00bc28065f6 AggressiveSinkRematWide, 5a51983c7d66607b WideLoads, d6dba265fd10bc2b AggressiveSinkRematWide, 7a071f906f98311b / 407e2119439e40e1 / 9be0368502fe75a0 WideLoads, b6df66af105d8b2d / bba90b2f0ff2eada LoopOnlyDescWide, 5b6eed17c131f881 NoHoistWide, 231d2daa66789312 LoopOnlyDescWide, d9978c76c746d809 WideLoads, 9a6eb0b35e956927 LoopOnlyDescWide; pixel/mesh 48e74d16cbfa45e3 / a944b2f732760372 BalancedRematWide, e5a6ec7657990b89 NoHoistWide, 21e71a8255a23fba NoHoist, 94d281151ca58b4f / ef5409053e14aa82 LoopOnlyDescWide, 6695d7f5e3f6d351 WideLoads, 818a9a0ec6a53abb / 093c64546c55554e AggressiveSinkRemat, 78a7a69c077ecfdc / b36c288fccc767b0 BalancedSinkRemat, 3488a0567a9d10df / 8fc72d8fa74c12f0 WideLoads, a0f0a3c97bd2074d / 4ee6e34d8e008c63 NoHoistWide, 398971d1222d8f95 Aggressive, 1cd9bc634417a981 BalancedRemat, 3711fdad456538a1 / ea2eadde55090b27 RematOnly; Standard pins bad01f53f53248e5, 117143a278e9a631, 6318f669e4f17d65, 1af4a50c7fb40c97, 8cb27ccf2d50c606, 982f3cccd5c04294, 488b12f581b37bfc.

**Code-key rules** (full detail in [[larp-shader - emit by_hash code replacements (code.rs)]]): `CODE` entries; `LDS_BYTES` (8512/425f4f8eab8c7578 → 4608 bytes for 71883e40620a567a; 9728/4a913b36d8c4f41d → 4608 for 34992f2b65a789a5, the full-res reflection cache); `SUN_TILE_PACK` (7424/7c6dae8c1b0c607b, program 2f03a2df10503cef, only with `LARP_SUN_TILE_PACK=1`: keep the OR-reduction's low nibble in s9 and pack with `s_lshl4_add_u32`, `by_hash.rs:60-93`); `WATER_TAPS` (78528/50dd1599dd208467, CS_TemporalResolve2_Water, only with `LARP_WATER_TAPS=1`: at full resolution all four tap passes reuse tap 0, `by_hash.rs:95-133`). `defrag_scan.rs` holds the replacement words for CS_DefragHeap_ComputeRelocations; `fog_tile_bounds.rs` the guard words for CS_GenerateRayCoords.

## File by file
- **`by_hash.rs`** – all lookup logic, `Rule`, `Rules`, `Lowering`, `OptProfile`, `rules_for`/`Feed`, water fallback, classifier flags. Inline tests: classifier flags (`by_hash.rs:713-732`), water fallback guard and key (`by_hash.rs:1068-1133`), `LOOPS_OPEN` contents, each table names a program once, bounded reads list (`by_hash.rs:1135-1219`), tiled shadow routes and profile spec parsing (`by_hash.rs:1221-1266`).
- **`whole.rs`** – `WHOLE` form table (above).
- **`rules.rs`** – `TABLE` lowering overrides (above).
- **`alike.rs`, `half_wave_lds.rs`, `batched_lane_reads.rs`, `counted_views.rs`, `exchanged_adds.rs`, `bounded_scalar_reads.rs`, `ordered_views.rs`, `own_barriers.rs`, `chosen_samplers.rs`, `idle_lds_reads.rs`, `stripped_gone.rs`, `profiles.rs`, `lds_bytes.rs`** – the lists above, each with a justification comment.
- **`defrag_scan.rs`** – 92 GFX10 words: a one-lane serial version of the defrag heap scan, up and down (`defrag_scan.rs:5-96`), used by two `CODE` entries.
- **`fog_tile_bounds.rs`** – 3 words: `v_cmpx_gt_u32 s12, v0`, `v_cmpx_gt_u32 s13, v5`, `s_cbranch_execz 0x7b4`.
- **`reflection_tests.rs`** – tests for the full-resolution reflection and water rules using a tiny instruction interpreter (`Lane`, `reflection_tests.rs:452-503`): only the stored code matches and LDS is keyed; the cache has 16 entries a column and fits 4608 bytes; filter stores shift by `s90` (at half res the title's pixels, at full the texel); a group filters its tile in 1 or 4 passes; water history halves only half-res candidates; water taps at adjacent tiles; taps keyed only for the resolve; each water pixel written once at both resolutions.
- **`sun_tile_tests.rs`** – sun tile pack only on exactly `1`; both edits keyed in order without LDS; only the two words replaced; packed byte preserves both nibbles.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `Code` | `by_hash.rs:38-51` | One code replacement |
| `replace_code`, `code_rules`, `code_key` | `by_hash.rs:139-184` | Patch bytes before decoding |
| `lds_bytes` | `by_hash.rs:195-200` | LDS override for replaced code |
| `Rules`, `Unread`, `rules` | `by_hash.rs:204-247` | DXIL-key overrides |
| `Rule`, `rule`, `rule_of` | `by_hash.rs:301-354`, `820-832` | Forced form |
| `OptProfile`, `opt_profile_of` | `by_hash.rs:362-560` | Optimiser profile |
| `Lowering`, `lowering_of` | `by_hash.rs:652-695` | Lowering flags |
| `hash` | `by_hash.rs:815-818` | Program hash (BLAKE3 of container) |
| `rules_for` | `by_hash.rs:900-986` | Cache-key digest |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `LARP_PAIRED_SHADOWS` | on | `0/false/off`: sun tiled shadows and RT shadow classifier leave lane pairs | `lib.rs:196`, used `by_hash.rs:826-830` |
| `LARP_SHADER_PROFILES` | unset | `hash=profile,…`, `*=profile`, or `@file` | `by_hash.rs:522` |
| `LARP_CLASSIFIER_UINT` | AMD on / others off | R32_UINT tile flags for 3 classifiers | `by_hash.rs:703` |
| `LARP_SUN_TILE_PACK` | off | Exactly `1`: sun tile byte pack fix | `by_hash.rs:88` |
| `LARP_WATER_TAPS` | off | Exactly `1`: water resolve tap reuse | `by_hash.rs:122` |

## Log messages
None written here. Program hashes in this module are the same 16-hex names that appear in launcher.log and crash reports, so a log line naming a hash can be searched in this note.

## Performance
- `hash(c)` (BLAKE3 over the whole container) is recomputed by every lookup: `emit` calls `stripped_gone`, `loops_open`, `rule` (up to 5 times in `choose_form`), `lowering`, `idle_lds_reads` per attempt, plus `differs_by_diagnostics` and `rules_for`. Each is microseconds for a 50-100 KB shader, so tens of hashes per translation are still small, but wasteful.
- `OWN_BARRIERS`, `HALF_WAVE_LDS`, `BATCHED_LANE_READS`, `LanePairs` entries exist to **cut group barriers** – GPU time on the owner's 32-lane card.
- `ORDERED_VIEWS` uses rasterizer-ordered views: correct but ROVs serialise overlapping pixels; usually cheap for a small number of character pixels.

## Risks, bugs and oddities
- **Contradiction about tiled shadows (high value):** `stripped_gone.rs:48-54` says the tiled shadow programs "took lane pairs before" and lane pairs produced **dark blocks on foliage, fences and clothes** on an RTX 4080 under Proton, fixed by the stripped form (2026-12-05). But `whole.rs:17-38` assigns `LanePairs` to 12 of those same programs, and `tiled_shadow_tests` (`by_hash.rs:1226-1249`) enforces it. `LARP_PAIRED_SHADOWS=0` only reverts two of them (plus the RT classifier). If the owner sees dark square blocks in shadows on foliage/fences/clothes, these entries are the prime suspects. Medium-high confidence the comments conflict; unsure which is right on Windows/NVIDIA.
- Stale comment: `stripped_gone.rs:12` says the loop limit is 4,096 iterations; the actual limit is 2^20 (`lower.rs:1603`, `mod.rs:164-165`). High confidence the comment is outdated.
- `classifier_uint` comment says R32_UINT "loses tiled shadows on RTX 5060" (`by_hash.rs:697-699`): never set `LARP_CLASSIFIER_UINT=1` on NVIDIA.
- `rule_of` hard-codes three hashes for `LARP_PAIRED_SHADOWS` in code instead of the table (`by_hash.rs:826`). Maintainability, low.
- `LARP_SHADER_PROFILES=@path` reads a file silently; a bad path yields no profiles without a warning (`by_hash.rs:529-531`). Low.
- `PROFILES` were tuned by another fork (Whiskey) on unknown hardware; register-pressure trade-offs differ on Turing. Medium confidence some are not optimal for a 2070.

## How it could be improved
1. **Make the tiled-shadow route switchable per family**: extend `LARP_PAIRED_SHADOWS` (or a new list switch) to cover all 12 LanePairs shadow programs, so the owner can A/B the "dark blocks" vs "staircase" behaviour on his card without a rebuild. **[visual]** Impact medium-high (shadow quality everywhere), effort small.
2. **Hash once per translation**: compute `hash(c)` once in `translate_for_host` and pass it, or cache it in `Container`. **[stutter]** Impact low, effort small.
3. **Tune `PROFILES` on the 2070** with `LARP_SHADER_PROFILES` for the heaviest compute/pixel shaders (GI, shadows, reflections), measuring GPU time in a fixed scene. **[low-end]** Impact medium, effort medium (mostly testing; no code).
4. **Consider `LARP_WATER_TAPS=1`** on a GPU-limited card: it removes redundant tap fetches at full resolution in the water resolve (`by_hash.rs:95-133`); verify no visual change. **[low-end]** Impact low, effort small.
5. **Fix stale comments** (`stripped_gone.rs:12`, shadow history) so future rules are judged on correct facts. **[maintainability]** Impact low, effort small.

## Related
- [[larp-shader - emit by_hash code replacements (code.rs)]]
- [[larp-shader - emit (translation entry and form selection)]]
- [[larp-shader - emit bitcode loops and lane pairs]]
- [[larp-shader - emit wave analyses (alike and made)]]
- [[larp-shader - emit bitcode optimiser (opt.rs)]]
- [[larp-shader - lower]]
- [[larp-gpu - shader cache]]
