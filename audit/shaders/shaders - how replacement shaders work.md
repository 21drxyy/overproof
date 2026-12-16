---
crate: shaders
files:
  - shaders/replace/README.md (296 lines)
  - shaders/disabled/README.md (16 lines)
  - shaders/replace/view_heap_layout.hlsli (13 lines)
  - shaders/replace/trace_shadow_rays.hlsli (689 lines)
  - shaders/replace/tiled_light_rect.hlsli (170 lines)
  - shaders/replace/ped_mesh_common.hlsli (670 lines)
  - shaders/replace/prop_foliage_gbuffer.hlsli (489 lines)
  - shaders/replace/volumetric_froxel_march.hlsli (1950 lines)
  - shaders/disabled/foliage_mesh_common.hlsli (1390 lines)
  - shaders/replace/*.views (60 files, 2-17 lines each)
  - shaders/replace/*.interface (6 files, 3-8 lines each)
  - shaders/replace/*.cbvs, *.srvs, *.tsrvs, *.tuavs (4 sets of 4 files, 2-26 lines each)
lines: 5683
tags: [audit, audit/shaders, topic/shader-replacement, topic/ray-tracing, topic/gpu-performance]
aliases: [replacement shaders, shader replace, shader-replace folder, hand-written shaders, LARP_SHADER_REPLACE, LARP_SHADER_SAVE, LARP_PROMOTE_BINDINGS, .views file, .interface file, .cbvs, .srvs, .tsrvs, .tuavs, DXC, retired shaders, nvidia-od, shared include files]
---
# How replacement shaders work (the `shaders/` folder)

**In one paragraph:** The layer normally runs every console GPU program through its own translator, which turns the console's machine code into DXIL (the GPU code format D3D12 accepts). For about 110 programs that translation is the wrong shape: too slow, broken on PC hardware, or impossible because the console program walks ray-tracing structures in memory by hand. For those, the project ships its own HLSL source in `shaders/replace/`. The build compiles each file with Microsoft's DXC compiler into a `.dxil` file. At run time, when the game asks for a program whose 16-digit hash matches a file name, the layer still translates the program (to learn its "interface", meaning which slots, constants and samplers it uses), then swaps the translated code for the compiled replacement. `shaders/disabled/` holds four old foliage mesh shaders that broke foliage and are no longer built. For what each individual shader does, see [[shaders - catalogue of every replacement]].

## At a glance
| | |
|---|---|
| Job | Swap selected translated GPU programs for compiled hand-made or cleaned-up HLSL, keeping the translation's binding interface |
| Runs on | Build time: `apps/larp/build.rs` compiles with DXC (up to 4 parallel DXC processes). Run time: the folder is read once at start (`shader_replace::open`), then `apply` runs once per program the first time it is translated (pipeline translation thread) |
| Hot path? | No on the CPU (once per program, results cached). **Yes on the GPU**: these programs run every frame, and the biggest ones are the ray-traced shadow passes, which are among the most expensive work in a frame |
| Depends on | [[larp-gpu - pipeline (title pipelines and shader translations)]], [[larp-gpu - pipeline host (host PSO building and root signatures)]], [[larp-gpu - rt (host ray tracing)]], [[larp-gpu - descriptor host (host view heaps)]] |
| Used by | Every frame's shadow, lighting, GI, volumetric and some post passes (see the catalogue) |

## How it works

### 1. File naming and the folder
- Each source is `shaders/replace/<hash>.<stage>.hlsl`. `<hash>` is the program's 16 lower-case hex digits exactly as the log prints them (`hash=` in "first bind" and "shader translated" lines); `<stage>` is `compute`, `pixel`, `vertex` or `mesh` (`shaders/replace/README.md:10-13`).
- Entry point is always `main`; profiles are `cs_6_6`, `ps_6_6`, `vs_6_6`, `ms_6_6` (Shader Model 6.6, needed for `ResourceDescriptorHeap[]` direct heap indexing) (`apps/larp/build.rs:55`).
- Sidecar files with the same stem add information the HLSL cannot carry (below): `.views`, `.interface`, `.cbvs`, `.srvs`, `.tsrvs`, `.tuavs`.
- `.hlsli` files are shared include files; they are not compiled on their own.

### 2. Compiling (build time)
`apps/larp/build.rs` does this on every `cargo build` of the `larp` app:
1. Finds DXC: the `DXC` environment variable, else the newest `C:\Program Files (x86)\Windows Kits\10\bin\<ver>\x64\dxc.exe`, else `dxc` on PATH (`apps/larp/build.rs:83-103`).
2. For each `<16 hex>.<stage>.hlsl`, recompiles into `target/shader-replace/<hash>.<stage>.dxil` if the output is missing or older than the source **or older than any `.hlsli`/`.h` anywhere under `shaders/`** (`apps/larp/build.rs:204-237`). Flags: `-T <profile> -E main -HV 2021 -O3 -Qstrip_reflect`, validation on (so the container gets the hash native D3D12 checks) (`apps/larp/build.rs:110`).
3. One special case: `191ecaed66eea3b1.compute` (the tiled sun-shadow shader) is compiled a second time with `-Od` (no optimisation) into `target/shader-replace/nvidia-od/`, for Blackwell (RTX 50) cards on NVIDIA drivers 616-620 where compiling the optimised one could exhaust system memory (`apps/larp/build.rs:238-246`).
4. Sidecars (`.views`, `.interface`, `.cbvs`, `.srvs`, `.tsrvs`, `.tuavs`) are copied beside the output (`apps/larp/build.rs:215-232`).
5. Up to `min(NUM_JOBS, 4)` DXC processes run in parallel; output is written to `.dxil.part` and renamed so a reader never sees half a file (`apps/larp/build.rs:107-181`). A lock file `target/shader-replace.lock` serialises concurrent builds (`apps/larp/build.rs:200-203`).
6. Any failure or misnamed file **fails the build** (`apps/larp/build.rs:249`).

Note: `build.rs` compiles **every** `.hlsl` in `shaders/replace/`, including the 14 that are retired at run time (below). They cost build time and ship in the folder but are skipped when loading.

### 3. Finding the folder (start of a run)
`shader_replace::open()` (called at the start of `larp run` and `translate`) reads the folder once (`crates/larp-gpu/src/shader_replace.rs:440-445`). The folder is (`crates/larp-gpu/src/shader_replace.rs:600-616`):
1. `LARP_SHADER_REPLACE=<folder>` if set (the launcher always sets it, even for the default);
2. else `shader-replace` beside the executable (a release install);
3. else `..\..\shader-replace` from the executable (the dev build tree).
If none exists, the run **stops** with the folders it looked for: replacements are treated as required, not optional.

"Bundled" (`bundled_dir`, `crates/larp-gpu/src/shader_replace.rs:449-456`) means the folder is the default one beside the executable. Bundled files are checked more strictly (digest must be valid; sidecars must match the compiled-in contract).

### 4. Loading and checking each file (`read`, `load_file`)
For every file in the folder (`crates/larp-gpu/src/shader_replace.rs:625-846`):
- **Retired names are skipped first** (`retired`, `crates/larp-gpu/src/shader_replace.rs:618-623`, list in `crates/larp-gpu/src/retired_shaders.rs:5-30`). An installer update only adds and overwrites files, so old broken `.dxil`s could linger; skipping by name keeps the translation in use.
- The `.dxil` must parse as a DXIL container whose size matches the file, contain a `DXIL` part of the stage its name says, and **must not** contain a root signature (`RTS0`), because the host builds the root signature from the translation (`crates/larp-gpu/src/shader_replace.rs:1182-1200`).
- Its bindings are read from the container's `PSV0` part (`bindings`, `crates/larp-gpu/src/shader_replace.rs:1233-1261`). That is why `PSV0` must be present even though reflection is stripped.
- Digest: if the container's 16-byte hash is wrong (for example compiled with `-Vd`), a bundled file is **refused**; a custom folder's file gets the digest fixed and the log says "set (the file's did not match)" (`crates/larp-gpu/src/shader_replace.rs:1203-1210`).
- Sidecars are attached to their `.dxil`. A sidecar with no `.dxil` beside it is refused; a sidecar that fails to parse **removes its `.dxil` too** (the container was written to rely on it) (`crates/larp-gpu/src/shader_replace.rs:662-825`).
- Finally `validate_sidecars` checks every promoted register is declared in a sidecar, raw shift fields don't collide, and (bundled only) that the sidecars equal the copies compiled into the executable and that every `t248+k` structure the DXIL binds has a `.views` line (`crates/larp-gpu/src/shader_replace.rs:298-333, 826-835`). Failure prints "Reinstall with VODKA-Setup.exe or extract the full vodka-win64.zip."

The summary line `shader replacements: folder read` gives `usable`, `with_structure_views`, `with_interface` and `refused` counts (`crates/larp-gpu/src/shader_replace.rs:837-844`).

### 5. Choosing whether a file is active (`active`)
Even a loaded file may not be used (`crates/larp-gpu/src/shader_replace.rs:479-515`):
- **Promoted-binding replacements** (the four with `.cbvs/.srvs/.tsrvs/.tuavs`: `2dc364df5d3278b8`, `34fb51b8a0312e82`, `940c2635dc1312f4`, `f0c91b4d2578f5bf`) are skipped when `LARP_PROMOTE_BINDINGS` is off (default **on**, `crates/larp-shader/src/emit/lower.rs:341-349`).
- **The face-rig shader `0aa7934094794dbf` (CS_FormulaOperation)** is used only on AMD, under Wine/Proton, with wave64, and the standard heap layout (null slot 999,999, heap view 606,783) (`crates/larp-gpu/src/shader_replace.rs:350-354, 484-492`). **On the owner's Windows + NVIDIA PC it is never used.**
- **The tiled sun-shadow shader `191ecaed66eea3b1`** switches to the `nvidia-od/` `-Od` copy only on native-Windows NVIDIA Blackwell with driver 616.00-620.99, and only if the main file is not the known "structured" 40,636-byte build (which does not need the workaround) (`crates/larp-gpu/src/shader_replace.rs:345-391, 473-475`). Not relevant to an RTX 2070.

### 6. Matching by hash and swapping the code (`apply`)
When a program is first translated (`crates/larp-gpu/src/pipeline.rs:317-363`):
1. The translator runs as usual (or the program comes from the shader cache, which never holds a replacement). With `LARP_SHADER_SAVE=<dir>`, the console container (`.cdxil`) and the translator's own DXIL (`.dxil`) are saved **before** replacement, which is how replacement authors get their starting point (`crates/larp-gpu/src/pipeline.rs:341-351`).
2. If the program's screen effects are stripped by a post-effects option (`postfx_strips`), the replacement is **not** used and the stripped translation runs instead (`crates/larp-gpu/src/pipeline.rs:699-731`).
3. `shader_replace::apply(hash, stage, host)` (`crates/larp-gpu/src/shader_replace.rs:1390-1556`):
   - looks up `(hash, stage)` (`file`, line 431-435);
   - adds declared structure views from `.views` to the interface (`with_views`, lines 1356-1385): root SRV `t248+k`, a user-data dword `Other(261+k)` telling the host which title view to bind there, and with `positions` the root UAVs `u248+k` (instance array), `u254` (triangle-position pool) and `u252` (counters);
   - **normalises the translation's interface**: hand-written replacements read tables through `t252` and shifts through `t253`, not through the translator's "promoted" root CBVs/SRVs; promotions are stripped and `t252/t253` put back (lines 1405-1457);
   - re-adds the replacement's own promoted bindings from its `.cbvs/.srvs/.tsrvs/.tuavs` (lines 1458-1497), refusing if the shift dword collides with user data;
   - checks **every binding in the replacement's PSV0 is declared** by the (adjusted) host interface (`declared`, lines 1270-1293). If not: log "shader replacement refused: it binds ..., which the host does not declare" and the translation runs;
   - swaps `host.dxil` for the file's bytes, clears the translation's half-precision view list, slot-view and LDS bookkeeping that only applied to the translated code (lines 1514-1532);
   - logs `shader replaced` with hash, stage, file, size, a blake3 prefix, the vkd3d-proton hash (FNV-1, the name vkd3d dumps would use), digest status, structure views, `heap_structures`, `positions`, and the final interface (lines 1541-1554).
4. A program that **does not translate at all** can still be replaced if it has an `.interface` file: `without_translation` builds the interface from the console layout plus that file (lines 1598-1699). Five CS_TraceShadowRays programs use this (they read structure memory directly, which the translator cannot handle). Without an `.interface`, the log says "shader replacement not used: the program does not translate".

### 7. Binding at draw/dispatch time
The host then builds the root signature and PSO from the (modified) interface exactly as for a translation ([[larp-gpu - pipeline host (host PSO building and root signatures)]]). Per dispatch, the host fills the user-data root constants, binds `t252` (table slot lists), `t253` (per-slot byte shifts), `t255` (strides) and, for programs with structure views, binds the host top-level acceleration structure for that title view at `t248+k` ([[larp-gpu - rt (host ray tracing)]]). A `heap` line in `.views` means the shader also picks structures straight out of the view heap; the host then keeps structure views visible in those heap slots (`crates/larp-gpu/src/pipeline/host.rs:1122`, `shader_replace::heap_structures`).

### 8. The warm-cache identity
`identity()` hashes every **active** replacement (bytes and all sidecars) with blake3 (`crates/larp-gpu/src/shader_replace.rs:465-595`). The pipeline warm manifest stores it, so updating any replacement invalidates pre-built PSO lists ([[larp-gpu - pipeline created and manifest (creation lists and cache manifest)]]).

## The binding contract (what a replacement may use)
From `shaders/replace/README.md:16-149`, in plain words:
- **You replace the code, not the interface.** The replacement may bind only what the translation binds (plus declared ray-tracing structures). No `[RootSignature]`.
- **User data** `cbuffer UserData : register(b0, space0) { uint4 ud[N/4]; }`: dword i is the console's user-data dword i. The interface lists what each dword is: `Constants`, `Table` (offset into the `t252` slot list x 8), `Other(256)` (title-memory slot), `Other(257/258)` (address words), `Other(259)` (raw-view bias), `Other(260)` (group-base for dispatches split over 65,535 groups), `Other(261+k)` (structure view).
- **Descriptors** are read directly from `ResourceDescriptorHeap[]` / `SamplerDescriptorHeap[]` (SM 6.6). A table entry at byte b is `min(t252.Load(((ud + b) >> 5) << 2), null)`. A table **constant view** with the top bit set lives inside the "heap view" (slot 606,783 in a 1,000,000-slot heap) at offset `e << 4`.
- **Raw buffers** must add the slot's shift from `t253` (0/4/8/12 bytes) to every offset, because host raw views start on a 16-byte boundary at or below the console's start.
- **Root SRV/UAV** are raw only, at `t/u<root parameter> space1`.
- **Layer registers in space1:** `t255` strides, `t253` shifts, `t254`/`u253` title memory pages and fault notes, `t252` table lists, `t248..t251` acceleration structures, `u252` counters, `u248..u251` instance arrays, `u254` position pool.
- **Per stage:** compute keeps the console's group size; NVIDIA waves are 32 lanes and `[WaveSize(64)]` needs hardware that supports it (Turing does not). Vertex/pixel/mesh must match the translated signatures exactly or the log shows "host pipeline refused".
- **Ray tracing:** a ray query traces `t248+k`. Candidate loops must stop where the console's software walk stopped (they count passes against the console's cap and `Abort()`).

## Sidecar file formats
| File | Read by | Format | Used by |
|---|---|---|---|
| `.views` | `views()` `crates/larp-gpu/src/shader_replace.rs:862-906` | One line per structure view: `<k> <root parameter> <dword> [positions]`; `k` 0-3, dword a multiple of 8; optional line `heap`; `#` comments. Must declare at least one view | 60 replacements (every one that traces rays) |
| `.interface` | `read_interface()` lines 1130-1173 | `user <i> group-base`, `strides`, `sampler <n> <4 hex words> [compare]` | Programs that do not translate: `002e93a6cc2aa355`, `07c93bfb77fecebb`, `0e64f14fae060d04`, `96ccb14ef981fd85`, `dbdbf36298727135` (the CS_TraceShadowRays family) and `e4a9f58e3acfcf7b` |
| `.cbvs` | `cbvs_of()` lines 916-946 | `<b_reg> <table slot> <entry>`, b_reg >= 128 | 4 promoted replacements |
| `.srvs` | `srvs_of()` lines 957-1011 | `shift <dword>` once, then `<t_reg> <table slot> <entry> <max_bytes>` (16-65,536) | same 4 |
| `.tsrvs` | `tsrvs_of()` lines 1019-1078 | `<t_reg> <table slot> <entry> <shape>`; shapes `raw buf bufu tex1d(u) tex2d(u) tex3d(u) texcube tex1darray tex2darray(u)` in space2; optional `shift` | same 4 |
| `.tuavs` | `tuavs_of()` lines 1088-1127 | `<u_reg> <table slot> <entry> <shape>`, at most 16, compute or pixel only | same 4 |

What the sidecars in this repo actually say:
- Every `.views` file uses root parameter 1 (the console's second descriptor table) and dwords 0, 8, 16, 24, 32, 40, 48 or 56 (that is, table offsets +0x00 to +0xE0). The newer ones carry the console addresses of the `s_load_dwordx4` that loaded the view (for example `shaders/replace/381ef16494cc782d.compute.views:7-12`).
- Seven declare `positions` (the shader reads the hit triangle's vertex positions from the host pool): `08e50a381bf0a55d`, `0fa0a1fcb90a8d21`, `381ef16494cc782d` (views 0 and 1), `41d9434155880e8a`, `6d7fe7745ab9c6d8` (views 0 and 1), `8e5d070d8d4793ea` (views 0 and 1). These are the GI/reflection-style traces that need a surface normal at the hit.
- Five declare `heap`: the CS_TraceShadowRays family (`002e93a6cc2aa355`, `07c93bfb77fecebb`, `0e64f14fae060d04`, `96ccb14ef981fd85`, `dbdbf36298727135`): each light record names its own acceleration structure by heap slot.
- All five CS_TraceShadowRays `.interface` files are identical apart from the header comment: group base at dword 7, strides on, sampler 0 `0 00c00000 18500000 0`, sampler 1 `92 00c00000 14000000 0`. `e4a9f58e3acfcf7b.compute.interface` is three lines with no comment: group base at dword 8, strides, one sampler `92 00c00000 14500000 0`.
- `2dc364df5d3278b8` and `940c2635dc1312f4` share identical `.cbvs` and `.srvs` (the same constant buffers and buffers), differing only in table SRVs (18 vs 24) - two variants of the same pass. `34fb51b8a0312e82` has 20 texture SRVs and 11 texture UAVs; `f0c91b4d2578f5bf` has 20 SRVs (4 raw) and 7 UAVs. All four put the raw-bias shift field at user-data dword 7.

## The shared include files

### `view_heap_layout.hlsli` (13 lines)
Defines the view-heap geometry once: `LARP_VIEW_HEAP_SIZE` default 1,000,000; `NULL_SLOT = size-1` (999,999); `TITLE_LIMIT = NULL_SLOT - 1 - 2^17 - 2^18` (606,782); `HEAP_VIEW_SLOT = TITLE_LIMIT + 1` (606,783) (`shaders/replace/view_heap_layout.hlsli:6-11`). The comment says "the build supplies the descriptor count for each installed variant", but `build.rs` passes no `-D` define (`apps/larp/build.rs:110`), so the default is always used. Included by `0aa7934094794dbf`, `191ecaed66eea3b1`, `1aa247ed3653b616`, `b1317a69b11072be` and `volumetric_froxel_march.hlsli`.

### `trace_shadow_rays.hlsli` (689 lines) - the most important include
Shared by the five CS_TraceShadowRays replacements: `_Full` `07c93bfb77fecebb`, `_Eighth` `96ccb14ef981fd85`, `_Quarter` `0e64f14fae060d04`, `_Half` `002e93a6cc2aa355`, `FullAdaptive` `dbdbf36298727135` (`shaders/replace/trace_shadow_rays.hlsli:1-5`). These trace shadow rays for local lights (lamps, headlights, spot lights) against each light's own acceleration structure.
- `shadow_rays_trace_at` (lines 629-681) runs a D3D12 **inline ray query** (`RayQuery`, the DXR 1.1 way of tracing a ray from any shader) with flags ACCEPT_FIRST_HIT_AND_END_SEARCH + CULL_BACK_FACING_TRIANGLES + SKIP_PROCEDURAL_PRIMITIVES and instance mask 0xD5, matching the console walk's flags (lines 597-628, 638-640). Accept-first is correct for shadows: any hit means "in shadow".
- Rays with NaN or an empty range are not traced; `t min` is clamped to 0 (D3D12 refuses negative) (lines 633-637).
- For each non-opaque candidate (alpha-tested leaves, fences) the loop runs `shadow_rays_body_at` (lines 124-571), the game's own alpha-test code taken from `07c9`'s translation: it looks up a 116-byte material record, decodes the triangle's UVs from the vertex buffer (16-bit snorm or float), interpolates them with the barycentrics, computes a mip level from distance, samples the alpha texture and, for some materials, a second "palette" texture, and commits the hit if alpha >= the record's cutoff.
- The loop stops after **65,534 candidates** per ray, matching the console's 0xFFFF cap, and reports a capped lane as shadowed (lines 641-650).
- `shows_structure(slot)` (lines 57-59) only traces heap slots the layer marked with the structure shift `0x80`; other slots are a miss. This exists because on AMD RDNA 2 a non-structure view read as a structure page-faulted or hung the GPU at the first frames.
- Constants `HEAP_VIEW_SLOT 606783`, null `999999`, `TITLE_LIMIT 606782` are **hard-coded** rather than taken from `view_heap_layout.hlsli` (lines 38, 42, 57).
- Credits in the header: vector loads and cached view shifts (#3765), pre-branch ballots (#3958) (lines 119-121).

### `tiled_light_rect.hlsli` (170 lines) - retired users only
Shared vertex shader for four identical tiled-lighting vertex programs (`25ebc92075b62822`, `1d7b30217b395cd8`, `72c739b61097456d`, `23f70fe3863757dc`, 60 pipelines each) (`shaders/replace/tiled_light_rect.hlsli:1-6`). The console draws one "rectangle" primitive (3 vertices) per 16x16 screen tile; PC has no rectangle primitive, so the host expands each into 6 triangle-list vertices and this shader places them without a geometry shader. Culled tiles output NaN positions (lines 8-17, 87-91). Tiles are culled by a material bitmask texture `t85`, a group mask `t86` and an optional float test `t87` (lines 112-163). **All four users are retired** (`crates/larp-gpu/src/retired_shaders.rs:21-25`: the constant-row user-data reads bypass the NVIDIA "USER_ZERO" fix and caused black objects / flicker). Hard-codes the heap slots (lines 36-37).

### `ped_mesh_common.hlsli` (670 lines) - retired users only
Mesh shader (the newer replacement for vertex shaders, which processes small "meshlets" of up to 128 vertices) for pre-skinned pedestrians (`MS_VS_PedTransformPreSkinD`), used by `f841ad74ec6e7367` and `5bd95fdec765c0d6` (`shaders/replace/ped_mesh_common.hlsli:1-4`). Header claims about 35% less bytecode than the translation: exact output counts instead of 128 fixed, early exit for killed vertices, merged buffer loads, native `sincos` (lines 14-23). Keeps `precise` unfused math so positions match the depth pre-pass bit for bit (lines 164-172, 460-501), which is required because the later pass uses depth-test EQUAL. **Both users are retired** (`crates/larp-gpu/src/retired_shaders.rs:26-27`).

### `prop_foliage_gbuffer.hlsli` (489 lines) - retired users only
Pixel shader `PS_PropFoliageDeferredTo_GBuffer` for `6539386abadf88c7` and `64ea0f3428db6a24`, the pixel half of the disabled foliage mesh shaders (`shaders/replace/prop_foliage_gbuffer.hlsli:1-13`). Uses real `discard` instead of the translation's software quad-kill tracking, skips voxel-occlusion taps that have zero weight, and replaces 31 manual quad swizzles with `ddx_coarse/ddy_coarse` (lines 15-25). **Both users are retired** (`crates/larp-gpu/src/retired_shaders.rs:15-16`). Samplers are hard-coded heap indices 82, 75, 67 (lines 132, 376-377).

### `volumetric_froxel_march.hlsli` (1,950 lines) - retired user only
Hand-written port of the volumetric local-light fog march ("froxels" are frustum-shaped voxels used to store fog lighting), for `6697dff15287e544` (tile stride 16) and the absent `e71c92f2a86c8760` (stride 24) (`shaders/replace/volumetric_froxel_march.hlsli:1-6`). One 32-lane wave per 8x4 pixel tile (`[WaveSize(32)] [numthreads(32,1,1)]`, lines 1626-1628). For each light touching the tile (12 chunks of 32 lights, lines 1810-1930) it intersects the view ray with the light shape (sphere, spot cone with flare, capsule, or rectangle frustum: `intersect_shape1/2/3`, lines 253-630), then marches 2 to 32 steps through the segment (`march_segment`, lines 632-1624) accumulating in-scattering with fog density, participating-media boxes, shadow-map lookups, cookies (light textures) and a Henyey-Greenstein phase function. **Retired** because the 0.6.0 light march left bright blocks in nightclub fog (#663, #675; `crates/larp-gpu/src/retired_shaders.rs:28-29`).

### `shaders/disabled/foliage_mesh_common.hlsli` (1,390 lines) - not built
Mesh shader for prop foliage (rigid `adc5c689b0552cc2`, skinned `89a622617919c92a`), including the full wind simulation: 5-stage wind field (local 3D grids, overlay, medium-range fallback, global gust emitters, terrain deflection and wind volumes; `eval_wind_field`, `shaders/disabled/foliage_mesh_common.hlsli:223-480`), hierarchical branch bending with a cantilever-beam polynomial (lines 185-220, 483-762), leaf flutter, 4-bone skinning (lines 765-802), and per-instance culling. Shipped v0.4.6-v0.4.8, removed in v0.4.9 for "vertex explosions" on palms and plants (issue #16, `shaders/disabled/README.md:3-5`). The bug is confirmed in the code: when meshlets are packed (`packShift != 0`), the meshlet is chosen from the vertex-side index `subV` (line 840) but triangles use `localP/subP` with that meshlet's own counts (lines 928-936, 963-964), so triangles join vertices of the wrong meshlet.

## File by file
- **`shaders/replace/README.md`** - the binding contract for replacement authors: naming, the "replace the code, not the interface" rule, user data, descriptors, root views, layer registers, per-stage rules, ray tracing, hit-triangle positions, programs that do not translate, translations turned into HLSL, compiling, and every log line.
- **`shaders/disabled/README.md`** - why the four mesh shaders are disabled and the exact bug to fix before moving them back.
- **`view_heap_layout.hlsli`** - heap slot constants (above).
- **`trace_shadow_rays.hlsli`** - shared ray-query trace and alpha-test body for CS_TraceShadowRays (above).
- **`tiled_light_rect.hlsli`**, **`ped_mesh_common.hlsli`**, **`prop_foliage_gbuffer.hlsli`**, **`volumetric_froxel_march.hlsli`** - shared bodies whose only users are retired (above).
- **`shaders/disabled/foliage_mesh_common.hlsli`** - shared body of the disabled foliage mesh shaders (above).
- **`*.views`, `*.interface`, `*.cbvs`, `*.srvs`, `*.tsrvs`, `*.tuavs`** - sidecars (table above).
- Every `.hlsl` is described in [[shaders - catalogue of every replacement]] and its part notes.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `open` | `crates/larp-gpu/src/shader_replace.rs:440` | Reads the folder once at start |
| `folder` | `crates/larp-gpu/src/shader_replace.rs:600` | Picks the folder (env var, beside exe, build tree) |
| `read` / `load_file` | `crates/larp-gpu/src/shader_replace.rs:625`, `:1182` | Loads, checks and attaches sidecars |
| `active` | `crates/larp-gpu/src/shader_replace.rs:479` | Per-adapter / per-setting choice (promotion, face rig, Blackwell -Od) |
| `apply` | `crates/larp-gpu/src/shader_replace.rs:1390` | Swaps the code and adjusts the interface |
| `without_translation` | `crates/larp-gpu/src/shader_replace.rs:1598` | Builds an interface for programs that do not translate |
| `declared` | `crates/larp-gpu/src/shader_replace.rs:1270` | Is this binding declared by the host interface? |
| `identity` | `crates/larp-gpu/src/shader_replace.rs:465` | Digest for the PSO warm manifest |
| `RETIRED` | `crates/larp-gpu/src/retired_shaders.rs:5` | Names skipped at load |
| `shadow_rays_trace_at` | `shaders/replace/trace_shadow_rays.hlsli:629` | Ray query + alpha-test loop for light shadows |
| `shadow_rays_body_at` | `shaders/replace/trace_shadow_rays.hlsli:124` | The game's alpha test for one candidate |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `LARP_SHADER_REPLACE` | unset (launcher sets it to the default folder) | Folder of compiled replacements | `crates/larp-gpu/src/shader_replace.rs:601` |
| `LARP_SHADER_SAVE` | unset | Saves each console program (`.cdxil`) and its translation (`.dxil`) before replacement | `crates/larp-gpu/src/pipeline.rs:343` |
| `LARP_PROMOTE_BINDINGS` | on | Off disables the 4 promoted-binding replacements (and promotions in translations) | `crates/larp-shader/src/emit/lower.rs:348` |
| `DXC` (build) | newest Windows Kits dxc | Which compiler builds the replacements | `apps/larp/build.rs:84` |
| `NUM_JOBS` (build, set by cargo) | 1 | Parallel DXC processes, clamped 1-4 | `apps/larp/build.rs:161-166` |
| `LARP_VIEW_HEAP_SIZE` (HLSL define) | 1000000 | Heap size for slot constants; never passed by the build | `shaders/replace/view_heap_layout.hlsli:6-8` |
| `VOL_TILE_STRIDE` (HLSL define) | 24 | Per-variant tile stride for the froxel march | `shaders/replace/volumetric_froxel_march.hlsli:5-7` |
| Candidate cap | 65,534 per ray | Shadow-ray candidate loop stop | `shaders/replace/trace_shadow_rays.hlsli:645` |
| Retired list | 18 names | Files never used even if present | `crates/larp-gpu/src/retired_shaders.rs:5-30` |

## Log messages
- `shader replacements: folder read` (usable, with_structure_views, with_interface, refused) - once at start.
- `shader replacement refused: <why>; the translation is used` - a misnamed, broken, digest-invalid, root-signature-carrying, or sidecar-broken file; or at first use, a binding the host does not declare.
- `shader replacement refused: ... Reinstall with VODKA-Setup.exe or extract the full vodka-win64.zip.` - bundled sidecars do not match the executable (a partial update).
- `shader replacement interface refused` - bad `.interface`.
- `shader replaced` - one per program replaced, with hash, size, blake3, vkd3d_hash, digest, structure_views, heap_structures, positions, interface.
- `shader replacement not used: the program does not translate, and its binding interface comes from the translation` - no `.interface` for an untranslatable program.
- `shader replacement not used: screen effects are left out of this program` - a post-effects strip option is on for that program.
- `Blackwell 616-620: using -Od shadow replacement` / `skipping shadow replacement`.
- Diagnostics builds: `shader replacements since the start: ...` counts (`crates/larp-gpu/src/shader_replace.rs:1715-1727`).

## Performance
- **CPU:** negligible. The folder is read once (about 110 files, a few MB); `apply` runs once per program on the translation worker; one blake3 hash of the bytes per replaced program for the log line (`crates/larp-gpu/src/shader_replace.rs:1546`), which is wasted work for each replacement but small.
- **Build time:** about 110 DXC compiles, several of 20,000 to 40,000 lines; the biggest (`ffd9788ba9fec033`, `1250dc0656b3c091`, `fb515ca95d694c18`) take the longest. Any `.hlsli` edit rebuilds **all** of them because freshness compares against the newest include anywhere under `shaders/` (`apps/larp/build.rs:204-235`).
- **GPU (what matters on an RTX 2070):** the replaced programs are mostly ray-traced shadow and lighting passes. Inline ray queries run on Turing's first-generation RT cores, but the **alpha-test candidate loop runs on the normal shader cores**, with about 20 dependent buffer loads and one or two texture samples per non-opaque candidate. Through trees and foliage one ray can hit dozens of candidates. Many of the "translation turned into HLSL" files are 10,000 to 40,000 lines of flat code: high register use means few waves in flight per SM, so memory latency is poorly hidden. The variant families (RTShadowTrace32 1/2, 1/4, 1/8 rays per pixel, FarOnly, Tiled) let the game choose a cheaper ray rate, which the layer does not override.

## Risks, bugs and oddities
1. **14 retired sources are still compiled and shipped** (`apps/larp/build.rs:209-247` builds everything in `shaders/replace/`; `crates/larp-gpu/src/retired_shaders.rs:15-29` skips them at load). Wasted build time and confusing for anyone reading the folder. High confidence.
2. **Hard-coded heap slot numbers** (606,782 / 606,783 / 999,999 / 2,097,151) in `trace_shadow_rays.hlsli:38,42,57`, `tiled_light_rect.hlsli:36-37`, `ped_mesh_common.hlsli:34-37`, `prop_foliage_gbuffer.hlsli:35-38`, `foliage_mesh_common.hlsli:25-29` instead of `view_heap_layout.hlsli`. If the heap size ever changes, the active trace include breaks silently (wrong slots, misses or garbage reads). The face-rig gate checks exactly these numbers (`crates/larp-gpu/src/shader_replace.rs:353`), but the trace shaders have no such guard. Medium confidence that it matters (today the size never changes).
3. **`view_heap_layout.hlsli` promises a build-supplied size that the build never supplies** (`shaders/replace/view_heap_layout.hlsli:4`, `apps/larp/build.rs:110`). Low impact, misleading. High confidence.
4. **Candidate cap of 65,534 is effectively no cap** on PC (`shaders/replace/trace_shadow_rays.hlsli:645`). A ray through dense foliage can run the expensive alpha body many times; on the console the cap counted node visits, here it counts candidates (the include admits it "may let one go on that the console would have ended", lines 623-626). Medium confidence this is a measurable cost in forests.
5. **Hard-coded sampler heap indices** in retired/disabled includes (`prop_foliage_gbuffer.hlsli:132,376-377`, `foliage_mesh_common.hlsli:1239-1242`). Would break if the title's sampler heap order changes. Low (retired).
6. **Froxel march read-modify-write without atomics** on `rw3d` (`volumetric_froxel_march.hlsli:1583-1587`): two lanes mapping to the same `out3_coord` slice would race. Possibly related to the "bright blocks" that retired it (unsure). Low-medium confidence.
7. **`min_slice`/`max_slice` names are swapped** in the froxel march (`volumetric_froxel_march.hlsli:1584-1585, 1935-1937`); consistent, so harmless, but confusing. High confidence it is only naming.
8. **The disabled foliage meshlet bug** is real (`shaders/disabled/foliage_mesh_common.hlsli:838-840, 928-936, 963`). High confidence.
9. **A bundled sidecar mismatch removes the replacement silently except for one warning**; a partial update (new `.dxil`, old sidecars) means the slow translation runs with no in-game notice (`crates/larp-gpu/src/shader_replace.rs:826-835`). Medium.

## How it could be improved
1. **[low-end] [stutter]** Add a low-end cap on shadow-ray alpha candidates (for example 16-64 per ray, then treat as shadowed) as an opt-in setting. The alpha body is the expensive part of every CS_TraceShadowRays and RTShadowTrace dispatch. Impact high in forests/foliage, effort small (one constant in `trace_shadow_rays.hlsli:645` plus the same in the per-file candidate loops).
2. **[low-end]** Offer a "force opaque shadows for distant lights" option: add `RAY_FLAG_FORCE_OPAQUE` when the ray's t max is large or the light is far, skipping the alpha body entirely (leaves become solid blockers far away). Impact medium-high, effort small-medium.
3. **[low-end]** Force the cheaper RTShadowTrace32 variants (1/4 or 1/8 rays per pixel) by mapping the full-rate hashes to the reduced-rate replacement code, as a "shadow quality" setting. Impact high on GPU time, effort medium (the reduced-rate programs read different constants; needs checking).
4. **[maintainability]** Stop compiling retired sources: have `build.rs` read `retired_shaders.rs` (or move retired `.hlsl` files into `shaders/disabled/`). Effort small.
5. **[maintainability] [stability]** Make every include use `view_heap_layout.hlsli` constants, and pass `-D LARP_VIEW_HEAP_SIZE` from the same Rust constant the host uses. Effort small.
6. **[maintainability]** Generate the large "translation turned into HLSL" files from one template per family (RTShadowTrace32 variants differ by rays-per-pixel and near/far sites) instead of 10 copies of 10,000-40,000 lines. Faster builds, fewer places to fix a bug. Effort large.
7. **[maintainability]** Track include dependencies per file in `build.rs` instead of "newest include anywhere", so editing one `.hlsli` does not rebuild all ~110. Effort small-medium.
8. **[stability]** Show a launcher-visible warning (not only a log line) when bundled sidecars mismatch, since a partial update silently swaps a fast replacement for the slow translation. Effort small.

## Related
- [[shaders - catalogue of every replacement]]
- [[larp-gpu - pipeline (title pipelines and shader translations)]]
- [[larp-gpu - pipeline host (host PSO building and root signatures)]]
- [[larp-gpu - rt (host ray tracing)]]
- [[larp-gpu - pipeline created and manifest (creation lists and cache manifest)]]
- [[larp - translate and shader-info (offline shader survey tools)]]
- [[larp-gpu - crate overview]]
