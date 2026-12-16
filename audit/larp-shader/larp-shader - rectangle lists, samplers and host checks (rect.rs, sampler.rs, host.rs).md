---
crate: larp-shader
files:
  - crates/larp-shader/src/emit/rect.rs (442 lines)
  - crates/larp-shader/src/emit/sampler.rs (74 lines)
  - crates/larp-shader/src/emit/host.rs (788 lines)
lines: 1304
tags: [audit, audit/larp-shader, topic/geometry, topic/samplers, topic/pipelines]
aliases: [rectangle list, rect list, RECTLIST, geometry shader, rect_list_gs, full-screen pass, tiled lighting, static sampler, SQ_IMG_SAMP, anisotropy, LOD bias, border colour, create_pipeline, PipelineDesc, root signature, LARP_WARP, LARP_D3D12_DEBUG, stub_vs, stub_ps]
---
# Rectangle lists, immediate samplers and D3D12 pipeline checks

**In one paragraph:** Three support pieces. **`rect.rs`** builds a small geometry shader for the console's "rectangle list" primitive (3 corners of a screen-aligned rectangle; the hardware fills in the 4th), which PC GPUs do not have; the game uses it for full-screen passes and tiled lighting. **`sampler.rs`** decodes the console's 4-word texture sampler descriptors into D3D12 static samplers (filter, wrap mode, anisotropy, LOD range, bias, border colour). **`host.rs`** (cargo feature `host`) is the D3D12 side used to build root signatures and create pipeline objects for translated shaders; its `create_pipeline`/`PipelineDesc` are also what `larp-gpu` calls at run time to create every pipeline (PSO, the bundle of shaders and settings the GPU needs before it can draw).

## At a glance
| | |
|---|---|
| Job | Rectangle-list GS; sampler decoding; pipeline/root-signature creation and offline checks |
| Runs on | Translation threads (rect GS, sampler decode); pipeline compile threads (`create_pipeline`) |
| Hot path? | `create_pipeline` is the PSO creation call: a cause of stutter when a PSO is first needed. The rect GS runs on the GPU for every rectangle draw |
| Depends on | [[larp-shader - shader module builder (shader.rs)]], `crate::dxbc`, `windows` D3D12 bindings |
| Used by | `larp-gpu` `pipeline/compiler_guard.rs:5`, `pipeline/host.rs:15`, `pipeline/blobs.rs:712` (PipelineDesc); translation and pipeline code for rect GS and static samplers |

## How it works

### rect.rs: rectangle lists as a geometry shader
- Console topology 17 / pipeline type 19: the draw is sent as a triangle list with this GS behind the translated vertex shader, so vertex counts, indices and indirect arguments stay the game's (`rect.rs:1-9`).
- `rect_list_gs(vs, ps)` (`rect.rs:50-83`) reads the VS outputs and the PS inputs and interpolation modes. If the PS uses barycentrics or per-vertex attributes (`SV_Barycentrics` kind 28 or SFI0 bit 0x20000), `vertex_order = true`: emit two separate triangles (6 vertices); otherwise a 4-vertex strip (`rect.rs:72-77`, `116-120`).
- `build` (`rect.rs:87-299`): requires a 4-component position; GS inputs = VS outputs. A PS-declared primitive ID is added as an output carrying the rectangle number (`rect.rs:124-148`). Max 1 024 output scalars (`MAX_SCALARS`, `rect.rs:41`, `149-154`).
- Detects which vertex is the right-angle corner: the one sharing x with one neighbour and y with the other, only if all w are equal and positive and no two vertices coincide (`rect.rs:168-203`). The 4th vertex = `a + b - corner` for position and every float output (`rect.rs:220-233`); flat/integer outputs copy the first vertex (`rect.rs:209-218`). Non-rectangles stay one triangle (in strip mode the GS branches out when `!is_rect`, `rect.rs:290-297`).
- `strip_vertices` (`rect.rs:303-317`) keeps the same diagonal and winding as the two-triangle form.
- Shortcut noted: flat values from the first vertex is assumed from the triangle provoking-vertex setting, not measured on rectangles (`rect.rs:26-28`).

### sampler.rs: console sampler words → D3D12 static sampler
`StaticSampler::from_words` (`sampler.rs:38-73`): address modes (wrap, mirror, clamp, mirror once; half-border modes mapped to nearest D3D mode), anisotropy `1 << min(log2, 4)` (max 16x), comparison func, reduction (min/max), min/max LOD (4.8 fixed point; both 0 when there is no mip filter), signed 5.8 LOD bias, filter (anisotropic if either mag/min is anisotropic), border colour. **Shortcut**: a custom border colour becomes transparent black (`sampler.rs:67-69`).

### host.rs: D3D12 pipelines
- `PipelineDesc` + `create_pipeline` (`host.rs:17-34`): one D3D12 call (compute, graphics or stream), kept as a plain function so `larp-gpu` can wrap it in SEH protection.
- `Host::new` (`host.rs:105-160`): default adapter (refuses the software/Basic Render adapter) or WARP with `LARP_WARP=1`; optional D3D12 debug layer with `LARP_D3D12_DEBUG`; requires Shader Model 6.6.
- `root_signature_for` (`host.rs:178-419`): root constants for user data per stage at `b0`; root CBV/SRV/UAVs; `SLOT_TABLES` SRV and UAVs below slot 64 as 1-descriptor tables; promoted table SRVs, bundles, samplers and UAVs; static samplers from `sampler.rs`; root signature 1.1 with heap-directly-indexed flags.
- `compute_pipeline(_with)`, `pipeline(_with)`, `mesh_pipeline(_with)` (`host.rs:422-680`): test PSOs with generic R32G32B32A32 targets, D32 depth if the PS writes depth, no culling. Tracy zones `pipeline: create (compute|graphics|mesh)`.
- `explained` (`host.rs:453-476`) appends debug-layer messages to a refused pipeline's error. `stub_vs`, `stub_ps` (`host.rs:684-788`) build minimal partner shaders for checking a lone stage.

## File by file
- **`rect.rs`**: rectangle-list geometry shader generator; tests: strip keeps faces and winding for each corner choice (`rect.rs:356-401`), GS declares 4 or 6 vertices and validates with `dxil.dll` (`rect.rs:403-441`).
- **`sampler.rs`**: `StaticSampler` decoding. No tests.
- **`host.rs`**: pipeline creation, offline host device, root signatures, stub shaders. No tests.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `rect_list_gs` | `rect.rs:50` | Build the rectangle GS |
| `strip_vertices` | `rect.rs:303` | Strip order preserving faces |
| `StaticSampler::from_words` | `sampler.rs:38` | Decode console sampler |
| `create_pipeline`, `PipelineDesc` | `host.rs:25`, `17` | The PSO creation call |
| `Host::new`, `root_signature_for` | `host.rs:105`, `178` | Offline device and root signatures |
| `stub_vs`, `stub_ps` | `host.rs:684`, `714` | Partner stubs for checks |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `LARP_WARP` | unset | `1`: offline checks use the WARP software device | `host.rs:106` |
| `LARP_D3D12_DEBUG` | unset | Any value: enable D3D12 debug layer for offline checks | `host.rs:111` |
| `MAX_SCALARS` | 1024 | GS output limit | `rect.rs:41` |
| Max anisotropy clamp | 16x | From the console word | `sampler.rs:65` |

## Log messages
None written. Error strings: `the default device is the software adapter`, `the device supports SM 0x.. only`, `a rectangle list without a four-component position`, `a rectangle list with more output components than a geometry shader emits`.

## Performance
- **Geometry shaders are relatively slow on NVIDIA** and disable some fast paths. Full-screen rectangles are few, so cheap; **tiled lighting** draws one rectangle per tile, so the GS runs for every tile every frame (**unsure** of the count; likely thousands at 1080p).
- Static samplers keep the game's anisotropy (up to 16x). On a GPU-limited card, capping anisotropy would save texture bandwidth, but static samplers are baked into the root signature, so a change means new root signatures and PSOs.
- `create_pipeline` is where PSO compilation happens on the driver; it is the classic source of first-time stutter (see [[larp-gpu - pipeline]]).

## Risks, bugs and oddities
- Custom border colours become transparent black (`sampler.rs:67-69`): visible only if the game uses them (low).
- Half-border address modes mapped to nearest D3D modes (`sampler.rs:42`) (low).
- Rectangle flat values from the first vertex is an assumption (`rect.rs:26-28`) (low).
- `host.rs` test PSOs use `CullMode NONE` and generic formats; they only check that compilation succeeds, not that the real pipeline will.

## How it could be improved
1. **[low-end]** Replace the rect GS with an index-expansion path: since rectangles are 3 vertices each, a tiny compute pre-pass or an index buffer of `(0,1,2, 0,2,3)` patterns with the 4th vertex computed in the VS (via `SV_VertexID`) would avoid the GS stage entirely. Impact medium for tiled lighting, effort large.
2. **[low-end]** Add an optional anisotropy cap (e.g. `LARP_MAX_ANISO=4/8`) applied in `from_words`. Saves texture bandwidth on an 8 GB / GPU-limited card; slight blur at grazing angles. Impact low-medium, effort small (changes root signatures, so cache keys must include it).
3. **[low-end]** Add an optional negative/positive mip LOD bias offset (e.g. +0.5 at low render scale to reduce shimmer and bandwidth, or -0.5 with upscaling). Impact low-medium, effort small.
4. **[visual]** Support custom border colours via `D3D12_STATIC_BORDER_COLOR_*_UINT` or dynamic samplers when the game uses them. Impact low, effort medium.

## Related
- [[larp-shader - shader module builder (shader.rs)]]
- [[larp-gpu - pipeline]]
- [[larp-shader - lower]]
