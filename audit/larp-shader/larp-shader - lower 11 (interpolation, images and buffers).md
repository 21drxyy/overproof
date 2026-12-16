---
crate: larp-shader
files:
  - crates/larp-shader/src/emit/lower.rs lines 15666-17560 (of 19945)
lines: 1895
tags: [audit, audit/larp-shader, topic/shader-translation, topic/textures, topic/buffers, topic/gpu-cost]
aliases: [interp, v_interp, attribute interpolation, attributeAtVertex, 16-bit interpolation, LARP_INTERP_HIGH_HALF, image, image_sample, texture sampling, sampleGrad, sampleLevel, image_gather4_l, depth pyramid, occlusion culling, image_load, textureLoad, integer textures, vkd3d-proton, image_store, image atomics, cube_direction, d16, buffer, buffer_load, buffer_store, buffer_atomic, typed buffer, structured buffer, raw buffer, byte buffer access, water ray, CS_TemporalResolve2_Water]
---
# Shader lowering, part 11: interpolation, image (texture) and buffer instructions

**In one paragraph:** These are the console instructions that touch memory through textures and buffers, plus the pixel-shader attribute interpolation instructions. Interpolation reads a value the vertex shader produced and blends it across the triangle. Image instructions sample, load, store or atomically update textures; buffer instructions do the same for linear buffers. This part maps each one to the matching DXIL operation, fixing the places where the PC API works differently: compute shaders cannot sample with automatic mip selection, the PC `Gather` cannot pick a mip level, cube maps are addressed differently, and 16-bit texture results must be rounded to 16 bits exactly. Two of these fixes changed what the game draws: the depth-pyramid gather fix (most of the world was being culled against the wrong depths) and the integer texture fix (shadow masks and light grids were corrupted under Vulkan translation).

## At a glance
| | |
|---|---|
| Job | `v_interp*`, `image_*`, `buffer_*`/`tbuffer_*` translation |
| Runs on | Compile worker threads |
| Hot path? | The generated sampling and loads are the core GPU work of most shaders |
| Depends on | part 9 (`handle`, `view_shift`, `slot_stride`, `format_load`, `table_constants`), part 7 (`quad_lanes`, guards), part 6 (`f16_bits`), [[larp-shader - 16-bit float handling (f16native.rs, halves.rs, interphigh.rs)]], [[larp-shader - emit by_hash (per-shader fixes)]] (water rules, `uint_buffer`) |
| Used by | `inst` (part 8) |

## How it works

### Interpolation: `interp` (`lower.rs:15666-15972`)
Console pixel shaders interpolate attributes with `v_interp_p1`/`p2` (two halves of `P0 + i*(P1-P0) + j*(P2-P0)`), `v_interp_mov` (read one vertex) and f16 variants. The I/O pass ([[larp-shader - io]]) has already classified each site:
- **Interpolated** with a known barycentric kind: normally a DXIL `loadInput` with the right interpolation mode (`Eval::Mode`). If the same attribute is also read per vertex elsewhere, it is declared constant and recomputed from `attributeAtVertex` (op 137) and `SV_Barycentrics` weights (`Eval::Weights`) (`lower.rs:15693-15720`).
- **Vertex P0**: a flat (nointerpolation) input. **P10/P20** (differences used by programs that also interpolate): weights. Non-provoking vertices otherwise refused.
- **Weighted** (computed i/j): `P0 + i*P10`, then `old + j*P20`.
- 16-bit inputs: packed or one-per-dword (`packed_half`, part 3); f16 results go through `f16_narrow`; with `LARP_INTERP_HIGH_HALF=1` (via `interphigh`), output modifiers and the destination half follow op_sel (`lower.rs:15822-15838`). Flat 16-bit dwords assemble both halves.
- `per_vertex`, `interpolated`, `eval_channel` (refuses one input interpolated two ways), `vertex_input`, `low_half` (`lower.rs:15869-15972`).

### Images: `image` (`lower.rs:15974-16801`)
- Dimensions map to DXIL kinds 1D, 2D, 3D, cube (sample/gather/size only), 1D array, 2D array; MSAA and cube loads refused.
- Address VGPRs are unpacked (`a16`: two 16-bit coordinates per register).
- **Atomics** (`lower.rs:16051-16153`): add/sub/and/or/xor/min/max/swap/cmpswap, 32- or 64-bit (64-bit sets the int64 atomic flags); old value with `glc`.
- **Stores** (`lower.rs:16154-16206`): only `image_store` of all four channels (shortcut: float format). d16 data widened.
- **Sizes** (`image_get_resinfo`): `getDimensions`, missing channels read 1.
- **Loads** (`lower.rs:16705-16738`): `textureLoad`; integer textures use `textureLoad.i32` with a UINT element type when every use is integer (`image_load_read_as_int`, `lower.rs:16842-16908`). The comment explains that declaring integer textures as float broke under vkd3d-proton (Vulkan), "corrupting integer texel reads such as local-light shadow masks and tiled light grids". The water resolve's ID texture is forced integer by hash.
- **Samples** (`lower.rs:16287-16704`):
  - Pixel shaders: `sample`, `sampleBias`, `sampleLevel`, `sampleGrad`, `sampleCmp`, `sampleCmpLevelZero`, `calculateLOD`, `textureGather`.
  - **Compute shaders with implicit derivatives** (`image_sample`, `_b`): the PC forbids `Sample` in compute, so the translator reads the coordinates of quad lanes 0, 1, 2 (`quad_lanes`, three `waveReadLaneAt` per coordinate) and calls `sampleGrad` with computed gradients, scaled by `2^bias` (`lower.rs:16474-16512`).
  - Vertex/mesh shaders: implicit samples read level 0 (shortcut) or the bias as level.
  - Texture offsets: folded to immediates when constant and in -8..7, else extracted at run time (only gathers allow that).
  - Cube with explicit gradients: converted to a level from the longer gradient (no anisotropic filtering, shortcut, `lower.rs:16537-16574`).
  - Unnormalised (texel) coordinates: divided by the level-0 size (`getDimensions` + division per coordinate).
  - **`image_gather4_l` at a named level** (`lower.rs:16619-16686`): the PC gather has no level argument and read level 0. The comment explains the consequence: the depth pyramid used for occlusion tests was read at the wrong level, "most of the world was culled against the wrong depths", and meshlet culling tested a quarter of the area. Now emulated with `getDimensions` and four `textureLoad`s at the rounded level, clamped at the edges.
  - Samplers chosen by control flow (`CHOSEN_SAMPLERS` rule): one sample per possible sampler, then select (`lower.rs:16694-16764`).
  - **d16 results**: each channel narrowed with `f16_bits` (`lower.rs:16773-16777`), then two per register.
- `water_ray_valid` (`lower.rs:16806-16829`): for CS_TemporalResolve2_Water, loads the ID texture at the same coordinates and rejects misses (returns black) so the search tries the next neighbour.
- `cube_direction` (`lower.rs:16916-16946`): turns the console's face coordinates (s, t in [1,2] and face id) back into a direction vector by a 6-way select table (shortcut: not cube arrays).

### Buffers: `buffer` (`lower.rs:16951-17559`)
- `buffer_gl0_inv`/`gl1_inv` (cache invalidates) are no-ops (`lower.rs:16983-16986`).
- Address = offset + `offen` VGPR + `soffset` + built-root offset. Heap-picked buffers multiply the index by the stride read from the host table; structured buffers by their known stride; stride-1 by byte. All become raw byte accesses ("a raw read through a structured view gives zeros on NVIDIA", `lower.rs:17103-17106`).
- Constant buffers read per lane (dynamically indexed arrays): promoted root CBV (`cbuffer_dword`) or table constants (`constants_dword`), 16-byte stride assumed (`lower.rs:17118-17159`).
- Raw accesses add the view shift (`shifted`, saturating).
- On AMD, raw loads from heap-picked slots are guarded so a texture descriptor is never read as a buffer (`raw_heap_load_guard`).
- **Byte/short** loads read one or two dwords and shift; stores use two atomics (AND then OR) per dword, plus two more if a 16-bit value straddles a dword (`lower.rs:17199-17289`).
- **Atomics** (`lower.rs:17290-17359`): raw `atomicBinOp`/`atomicCompareExchange`; for heap views that the host made typed 32-bit integer views, a runtime branch picks a typed uint, typed sint or raw atomic.
- **Stores** (`lower.rs:17360-17439`): typed stores only of all four channels at offset 0 (float, uint for `uint_buffer` rule, or 16-bit halves); raw stores with a mask.
- **Typed-format loads** (`tbuffer_load_format_*`): `format_load` (part 9).
- **Loads** (`lower.rs:17462-17558`): typed `bufferLoad` (float, or i32 for uint/halves) or `rawBufferLoad` with a mask; d16 results narrowed with `f16_bits` per channel unless moving raw halves.

## File by file
- **`crates/larp-shader/src/emit/lower.rs` lines 15666-17560**: `interp`, `per_vertex`, `interpolated`, `eval_channel`, `vertex_input`, `low_half`, `image`, `water_ray_valid`, `image_load_read_as_int`, `cube_direction`, `buffer_atomic`, `buffer`. No tests in this range (integer image load tests are in part 13).

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `interp` | `lower.rs:15666` | Attribute interpolation |
| `eval_channel` | `lower.rs:15891` | Load or reconstruct one input channel |
| `image` | `lower.rs:15974` | All image instructions |
| `image_load_read_as_int` | `lower.rs:16842` | Integer texture detection |
| `cube_direction` | `lower.rs:16916` | Face coords to direction |
| `water_ray_valid` | `lower.rs:16806` | Water resolve miss rejection |
| `buffer` | `lower.rs:16966` | All buffer instructions |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `LARP_INTERP_HIGH_HALF` | see [[larp-shader - 16-bit float handling (f16native.rs, halves.rs, interphigh.rs)]] | f16 interpolation honours omod/clamp/op_sel | `lower.rs:15822` |
| by_hash `water_ray_load`, `water_fallback_load`, `water_ray_view`, `uint_buffer`, `CHOSEN_SAMPLERS` | off | Per-shader fixes | `lower.rs:16269`, `16726`, `16811`, `17068`, `16300` |
No environment variables are read directly in this range.

## Log messages
None. Refusals include "the first half of an interpolation", "interpolation operand modifiers", "pull-model interpolation", "a non-provoking vertex value", "a 16-bit read of a 32-bit input", "a packed input half no element holds", "32-bit interpolation of a 16-bit input", "one input interpolated two ways", "an image access with tfe or lwe", "an image dimension (cube loads or MSAA)", "a 16-bit image atomic", "an image atomic data mask", "an image store to a mip level", "an image store of some channels", "sampling a UAV", "a comparison sample of 16-bit coordinates or several channels", "a cube sample with texel coordinates or a level query", "a gather with implicit level", "a gather of several channels", "a buffer access to LDS or with tfe", "a byte or 16-bit buffer access by index", "a structured buffer of unknown stride", "a typed buffer store of some channels or at an offset", "a typed-format load by index", "a typed buffer load at an offset".

## Performance
- **d16 texture/buffer results**: each 16-bit channel goes through the exact f16 narrowing (about 20 ops by default, part 6). A 4-channel d16 sample adds about 80 ALU ops after the texture fetch. The console returns these for free from the texture unit. This is likely a measurable cost in pixel shaders that sample to half precision (medium confidence).
- **Compute sampling with derivatives**: three lane reads per coordinate and a `sampleGrad` (gradient samples can be slower than implicit ones on NVIDIA, and grads disable some fast paths) (low-medium).
- **`image_gather4_l` emulation**: one gather becomes `getDimensions` + four `textureLoad`s and about 20 ALU ops. Used in occlusion and meshlet culling (not per pixel), so cheap overall, and it fixes wrong culling.
- **Chosen samplers**: N samples instead of 1 where the rule applies.
- **Unnormalised coordinates**: a `getDimensions` and a float division per coordinate.
- **Byte/short buffer stores**: two to four atomics each.
- **Typed-view atomics on heap views**: a three-way runtime branch per atomic.
- **Interpolation of per-vertex attributes** uses `attributeAtVertex` and manual FMADs instead of hardware interpolation; only where the shader needs it.

## Risks, bugs and oddities
- Vertex/mesh implicit samples read level 0 (shortcut `lower.rs:16514`): textures sampled in vertex shaders with a bias could pick the wrong level (low).
- Cube gradient samples lose anisotropic filtering (`lower.rs:16543-16544`): reflections sampled with explicit gradients may look blurrier at angles (low-medium visual).
- `image_gather4_l` rounds the level and clamps coordinates "whatever the sampler says" (`lower.rs:16637-16639`) (low).
- d16 results assumed float, rounded nearest even "untested" (`lower.rs:16774-16775`) (low-medium).
- Image and typed buffer stores only support full 4-channel float stores (`lower.rs:16158-16162`, `lower.rs:17391-17394`); other shapes are refused (shader falls back).
- `cube_direction` ignores cube arrays (`lower.rs:16914-16915`) (low).
- Mojibake `Ã—` in a comment (`lower.rs:16915`), cosmetic.

## How it could be improved
1. **Skip f16 narrowing for d16 results that are only widened again** (most d16 sample results feed f16 maths that immediately widens them). With native 16-bit types this could use the texture unit's own conversion. **[low-end]** impact medium, effort medium.
2. **Use `SampleLevel` with a computed LOD instead of `SampleGrad` in compute** where the quad's gradients are axis-aligned (common in full-screen compute passes), which can be faster on NVIDIA. **[low-end]** impact low-medium, effort medium (needs image checks).
3. **Cache `getDimensions` per handle per block** for unnormalised coordinates and gathers. **[low-end]** impact low, effort small.
4. **Log every `image_gather4_l` and integer-texture fix site** so pop-in or culling problems can be traced to the shader. **[pop-in] [maintainability]** impact medium, effort small.

## Related
- [[larp-shader - lower 09 (descriptors, constant buffers and binding promotion)]]
- [[larp-shader - lower 07 (cross-lane, guards and LDS)]] (`quad_lanes`)
- [[larp-shader - lower 06 (operands and float helpers)]] (`f16_bits`)
- [[larp-shader - lower 13 (helpers and tests)]] (integer image load tests, `is_int_only_consumer`)
- [[larp-shader - io]], [[larp-shader - 16-bit float handling (f16native.rs, halves.rs, interphigh.rs)]], [[larp-shader - 16-bit float handling (f16native.rs, halves.rs, interphigh.rs)]]
