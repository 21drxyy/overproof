---
crate: larp-shader
files:
  - crates/larp-shader/src/emit/by_hash/code.rs (1766 lines)
lines: 1766
tags: [audit, audit/larp-shader, topic/per-shader-fixes, topic/code-patches, topic/reflections, topic/water, topic/shadows, topic/fog]
aliases: [CODE table, code replacements, shader binary patches, full resolution reflections fix, global_illumination_quality ultra, reflection lines every 8 pixels, issue 1474, water resolve, CS_TemporalResolve2_Water, defrag heap, tessellation empty draws, CalcChunkOffsets, POPS, rasterizer ordered, PS_PedTexturedCutOutTint_Zero, PS_VoxelizeVisiblity, CS_TV_Tiled, water black blocks, VS_WaterResolveTiled, water holes, TV_GenerateTiles, RT local shadows atlas, issue 2806, fog tile bounds, CS_GenerateRayCoords, issue 271]
---
# Code replacements: hand patches to individual console shaders

**In one paragraph:** for a few shaders the clean fix is to change a handful of their original GFX10 machine-code words before translation. Each entry of `CODE` names one shader by the length and FNV-1a hash of its code (so it cannot hit another shader), a byte range, and the new words; shorter replacements are padded with `s_nop`. The comment above each entry explains, instruction by instruction, what the console code does, why it goes wrong on PC, and why the patch is equivalent where it matters. Applied by `by_hash::replace_code` ([[larp-shader - emit by_hash (per-shader fixes)]]) from `NativeProgram::patched_code` (`native.rs:177`). `every_host: false` entries apply only on 32-lane GPUs (always on an RTX 2070); `true` on every host. Every entry is part of the shader cache key.

## At a glance
| | |
|---|---|
| Job | Data: list of `Code { len, fnv, from, to, words, every_host }` |
| Runs on | Read at translation; applied once per program build |
| Hot path? | No |
| Depends on | `by_hash/defrag_scan.rs`, `by_hash/fog_tile_bounds.rs` (included words) |
| Used by | [[larp-shader - emit by_hash (per-shader fixes)]] |

## How it works: every replacement
| Program (hash) | Code key (len / fnv) | Range(s) | Hosts | What and why |
|---|---|---|---|---|
| CS_TemporalResolve2_Water (9a33a94e28209a2f) | 78528 / 50dd1599dd208467 | 0x88-0xe0 | all | Full resolution dispatches four groups per tile; recompute tile (`s6`), quarter (`s17`) and a shift `s96` (1 half / 0 full) from `s75` (`code.rs:47-64`). From Nerr/larp-nerr f73e22b via VODKA #533 |
| same | same | 0x1d0-0x1d8 | all | Coordinates shifted by `s96` instead of always doubled (`code.rs:65-75`) |
| same | same | 0x11e8c-0x11ea8 | all | History candidates: convert first, halve only on the half-res reconstruction path (PoolBoyVI, VODKA #1285; `code.rs:76-96`) |
| same | same | 0x12f7c-0x12f80, 0x12f8c-0x12fa4 | all | At full resolution only the lane's own pixel is stored; the three extra half-res stores raced neighbouring lanes and tiles (`code.rs:97-126`) |
| CS_TemporalResolve2_Opaque_FrameStatistics (71883e40620a567a) | 8512 / 425f4f8eab8c7578 | 0x2a8, 0x3a8, 0x478, 0x668, 0x7e8, 0x868, 0x938, 0xa08, 0xad8, 0xba4 | all | Reflection texel cache in LDS widened from 8 to 16 entries per column (`x*16+y`, 192 entries, 3 fill passes), positions moved to offset 3332. At `global_illumination_quality` ultra (full-res reflections) the console layout read unwritten entries: **dark vertical and fainter horizontal lines every 8 render pixels on every reflective surface (issue #1474)**. Needs `LDS_BYTES` 4608 (`code.rs:127-299`). zeldapkmn LarpCity #5225, MarkPorohnja VODKA #902 |
| TemporalResolve1_Alpha (34992f2b65a789a5) | 9728 / 4a913b36d8c4f41d | 0x2d0, 0x39c, 0x470, 0x8c8, 0xa48, 0xab0, 0xb6c, 0xbd0, 0xc98, 0xd00, 0xdd8, 0x1008, 0x1020, 0x12b8, 0x12d0 | all | Same cache fix for the alpha reflections (`code.rs:173-184`, `300-467`) |
| SpatialFilter_Std (63381c3250b287fa) | 5504 / 576082ffa6c8171c | 0xcc; 0x13dc, 0x1410, 0x145c, 0x14a4 | all | New `s90 = 2 - s6` (1 half, 0 full); the four colour stores use `<< s90` so at full res the texel's colour lands at the texel, not at `2x+i, 2y+j` (`code.rs:468-570`) |
| SpatialFilter (ff6fdf23ce0b9048) | 14336 / 0af38db405c59ec3 | 0xcc; 0x366c, 0x36a0, 0x36ec, 0x3734 | all | Same (`code.rs:571-629`) |
| SpatialFilter_Std | 5504 / 576082ffa6c8171c | 0x0-0x28, 0x64-0xc0, 0xf0-0x100, 0x29c, 0x14dc | all | At full res a group was only a quarter of its tile and the right/lower halves of the screen were **never filtered** (reflections froze until something reflective was at twice their place). Now a group is one tile and loops over `s6*s6` passes (1 or 4) using spare registers s91-s96 (`code.rs:630-766`) |
| SpatialFilter | 14336 / 0af38db405c59ec3 | 0x0-0x28, 0x64-0xc0, 0xf0-0x100, 0x2a8, 0x376c | all | Same, table address in `s[76:77]` (`code.rs:767-841`) |
| CS_DefragHeap_ComputeRelocations (02384a60fda6f2d0) | 2880 / bb0a7864d4805479 | 0xcc-0x5dc → `DEFRAG_SCAN` | 32-lane only | Two console waves run different scan loops for different rounds; no barrier can join them. Replaced by a serial walk done by thread 0 (free blocks up) and thread 64 (used blocks down), same LDS results, same loop rounds (`code.rs:842-916`) |
| same, other build (22338086ea4c5364) | 2880 / d18d1f34952702ae | 0xcc-0x5dc | 32-lane only | Same (`code.rs:917-930`) |
| CalcChunkOffsets, tessellation (792af18f4ca4c474) | 768 / 89a2528db86659d0 | 0x1c4-0x1cc | all | It wrote the mesh dispatch record as (x, 0, 0); console reads only x, but `DispatchMesh(x,0,0)` on PC runs nothing: **every tessellated draw was empty**. Now (x, 1, 1) (`code.rs:931-961`) |
| PS_PedTexturedCutOutTint_Zero, 10 builds (8c5ae9ea0f2158eb, a76619e2dcb45652, aafcf40b30b9df18, c1dacd75698a5db8, c94ff21793ffd81e, f0296ce9fbe481cb at 0x2d3c-0x2dc8; 09cee52e3ebbdf51, 1b1bee1ab00a82b5, 5ac9e7769a54e90c, bb3f113d13bd2788 at 0x2f94-0x3020) | 12544 or 13120 / per build | as listed | all | Console "primitive-ordered pixel shading" reads a collision wave id the PC lacks; patch decodes "nothing to wait for" (`POPS_NOTHING_TO_WAIT_FOR`, `code.rs:5-45`), ordering then comes from ROVs (`ORDERED_VIEWS`) (`code.rs:962-1080`) |
| PS_VoxelizeVisiblity (405bfb31f54125ae) | 17024 / a936ffd2ae9059be | 0x2df8-0x318c | all | `s59` parked in lane 5 of v56 instead of lane 3, which also held a lane mask; the translator refused the program ("an opaque lane mask") (`code.rs:1081-1337`) |
| CS_TV_Tiled, water transmission (5dc3b25986622949) | 14528 / dd96a4a916a162b7 | 0x224 | all | `v_cmpx` → `s_nop`: every water lane initialises LDS min/max words, not only thread 0 (which may be a dry pixel), so they are never undefined (`code.rs:1338-1375`) |
| TV_Tiled_LocalLights (6f225b641c5b0708) | 22592 / 8ea43934218a8a8f | 0x238 | all | Same init fix (`code.rs:1376-1394`) |
| same | same | 0x3030-0x3044 | 32-lane only | Light-bit loop carried its bit set through a VGPR read back with `v_readfirstlane`; a half-wave with no lane read stale data and looped to the limit, **losing stores**. Now the scalar is moved directly (`code.rs:1395-1427`) |
| CS_TransmissionVolumetrics (6871d6e4b3ac9a10) | 44800 / 19f95310bb6c3a94 | 0x1c0, 0x58b8 | all | Same init fix in both copies; fixes **black 16x16 blocks along the waterline** (`code.rs:1428-1477`) |
| CS_TransmissionVolumetrics_VolumePortalsOnly (a10179ab7eda0dc3) | 44032 / 31678bb596b1579e | 0x1c0, 0x5728 | all | Same (`code.rs:1478-1503`) |
| VS_WaterResolveTiled_Variant (24abbd85477b8da6) | 704 / 38bf6bf8a1762414 | 0x1a4-0x1dc | all | The host mis-evaluated a rebuilt `vcc`; triangles crossed and left **diamond and rectangle holes in water stencil/colour**. Corner offset now computed arithmetically without `vcc` (`code.rs:1504-1547`) |
| TV_GenerateTiles (1aa247ed3653b616) | 2112 / 377a8d974fb8631f | 0x6c8-0x700, 0x72c-0x76c | 32-lane only | Tile-list slot reservation by an elected lane broke when halves arrived on different passes (**dark blocks on water**); now each lane atomically adds 1 for its own slot (`code.rs:1548-1606`) |
| CS_TraceShadowRays_ScreenSpaceOnlyFullRes (eb9a057a81d18c42) | 29632 / 40c310aabce182f4 | 0x60d8-0x60f0, 0x6318 | all | Shadow-mask atlas layout: lighting reads `byte/255`, writers stored class in the top bits, so full shadow lit at 192/255 – **lost RT local shadows, 16x16 blocks around lights at `rt_local_shadows` medium+ (issue #2806)**. Value shifted left 2 to the layer's layout (`code.rs:1607-1661`) |
| CS_TraceShadowRays_ScreenSpaceOnlyCheckerboard (e6ac855a4cddb16d) | 32896 / 342a9848c7dc1377 | 0x6cd4-0x6cf0, 0x6f94-0x6f9c | all | Same layout fix for both checkerboard values (`code.rs:1662-1704`) |
| CS_GenerateRayCoords, atmospheric fog classifier (022eb4531da1421b) | 2240 / 344d95a200f626b7 | 0x708-0x718, 0x750-0x75c (`fog_tile_bounds.rs`), 0x76c-0x780, 0x798 | all | Padded lanes past the tile grid took list slots, leaving valid tiles out: **rectangular patches of last frame's sky while panning (issue #271, larp #2998)**. Bounds check before the reservation (`code.rs:1705-1765`) |

## File by file
**`by_hash/code.rs`** – a Rust expression (block) included by `by_hash.rs:54`: the shared `POPS_NOTHING_TO_WAIT_FOR` word list and the `&[Code]` array above. Covered by `reflection_tests.rs` (reflections, water) and `crates/larp-shader/tests/fog_tile_bounds.rs` (mentioned at `code.rs:1718-1719`, not read here).

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `POPS_NOTHING_TO_WAIT_FOR` | `code.rs:9-45` | 35 words decoding "no earlier wave overlaps" |
| `Code` entries | `code.rs:46-1765` | The replacements |

## Settings and environment variables
None in this file. (Related opt-in patches `LARP_SUN_TILE_PACK`, `LARP_WATER_TAPS` live in `by_hash.rs`.)

## Log messages
None.

## Performance
- Several patches *add* GPU work only at full-resolution reflections (`global_illumination_quality` ultra): the reflection cache fills 192 entries instead of 64 even at half resolution (`code.rs:166-171`), and the spatial filters run 4 passes per group at full res. On a GPU-limited 2070 the owner is unlikely to run ultra GI; at half resolution the extra fill is small LDS work.
- The defrag scan replacement loads each heap tag once instead of up to 64 times (`code.rs:892-896`).
- TV_GenerateTiles: one atomic per lane instead of one per wave: more atomics, but small.

## Risks, bugs and oddities
- Patches depend on exact byte offsets; they are keyed by length + FNV so a different build is simply not patched (safe), but a missed build silently shows the old bug. Medium.
- The reflection cache fill does 192 entries also at half resolution (`code.rs:170-171`) – a small permanent cost even when unneeded. Low.
- `SUN_TILE_PACK` comment admits "Whether that view saturates to a byte is unverified" (`by_hash.rs:63-64`). Opt-in only.

## How it could be improved
1. **Make the reflection cache fill conditional** on `s46 == 1` (full-res) so half-res keeps 64 entries. **[low-end]** Impact low, effort small-medium (more patched words, retest).
2. **Report applied patches** in launcher.log once per program ("code patch applied to <hash>") so missing builds are visible. **[maintainability]** Impact low, effort small.

## Related
- [[larp-shader - emit by_hash (per-shader fixes)]]
- [[larp-shader - native]]
- [[larp-shader - emit (translation entry and form selection)]]
