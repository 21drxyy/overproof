---
crate: larp-gpu
files:
  - crates/larp-gpu/src/pipeline/host.rs (2930 lines)
  - crates/larp-gpu/src/pipeline/compiler_guard.rs (308 lines)
  - crates/larp-gpu/src/pipeline/samplers.rs (317 lines)
lines: 3555
tags: [audit, audit/larp-gpu, topic/pipelines, topic/root-signature, topic/stutter]
aliases: [HostPipeline, GraphicsState, root signature, root signature cache, static samplers, sampler places, 64 DWORD limit, promoted bindings, lean fallback, sun-tile guard, zero-GS rectangles, TOPO(19), rect_list_gs, depth bounds, integer blend, dual-source blend, compiler guard, LARP_COMPILER_GUARD, LARP_PSO_BIND_TRACE_US, is_depth_tested_geometry]
---
# Building one host PSO and its root signature (host.rs, compiler_guard.rs, samplers.rs)

**In one paragraph:** This code turns one game pipeline (its translated shaders and its fixed settings) into a real D3D12 pipeline on the PC. It builds a *root signature* (the list of "slots" the shaders read constants and resources from; D3D12 caps it at 64 DWORDs), fixes up settings the PC refuses but the console accepts (blending on integer targets, dual-source blending, the console's own "rectangle" and "quad" primitive types), and asks the driver to compile, going through the on-disk blob cache (see [[larp-gpu - pipeline blobs (on-disk PSO cache)]]). If the driver refuses, it retries in a fixed order: without shader replacements, then without "promoted" bindings, then gives up. `samplers.rs` fixes a real NVIDIA bug where cached pipelines sampled through the wrong texture samplers on the second launch (blocky shadows, dark skin). `compiler_guard.rs` catches crashes inside AMD's shader compiler so one bad shader does not kill the game.

## At a glance
| | |
|---|---|
| Job | `GraphicsState` (copy of the title's fixed settings), `HostPipeline::new/build` (root signature + PSO), root signature cache, per-stage binding `Plan`, static sampler ordering, AMD compiler crash guard |
| Runs on | Pipeline worker threads and title threads that compile in place (see [[larp-gpu - pipeline make (compile queue, workers and memory limits)]]); `GraphicsState::read` runs on title threads during pipeline creation; `samplers::prime` once right after the device is made |
| Hot path? | Building: no (once per PSO, but it is where compile time is spent). `Plan`, `Stage`, `pso_unk/root_unk` are read on every draw bind. `BindTrace::measure` runs per bind only when `LARP_PSO_BIND_TRACE_US` is set |
| Depends on | `larp_shader::emit` (binding layout constants, `rect_list_gs`, `link_mesh`, `create_pipeline`), [[larp-gpu - pipeline blobs (on-disk PSO cache)]], [[larp-gpu - pipeline (title pipelines and shader translations)]], [[larp-gpu - shader replace (replacement shaders)]], `crate::host`, `crate::resource` (format mapping), `crate::rt` |
| Used by | `make::Pending::make`, `crate::draw` (binding using `Stage`/`Plan`/`RectMode`/`inputs`), `pipeline.rs::create_stream` (`GraphicsState::read`) |

## How it works

### 1. Capturing the title's fixed settings (`GraphicsState`)
`GraphicsState` (`crates/larp-gpu/src/pipeline/host.rs:29`) owns blend, sample mask, rasterizer, depth/stencil, depth-bounds flag, input layout (with its own copies of semantic name strings), strip cut, topology, render target formats, depth format and sample count. Defaults are D3D12's (`host.rs:46-101`).

`read(kind, at)` (`host.rs:202`) copies one stream subobject: 8 blend, 9 sample mask, 10 rasterizer, 11 depth-stencil, 21 depth-stencil1 (with depth bounds), 12 input layout (formats mapped from console to PC by `resource::pc_format`), 13 strip cut, 14 topology, 15 render target formats (mapped by `resource::target_format`), 16 depth format, 17 sample desc. Other kinds return false (not recorded). It invalidates the cached text description first.

`describe()` (`host.rs:286`) renders the whole state as a debug-format string, cached in a `OnceLock`. This string goes into the pipeline's **cross-run key** and its **blob name**, so any change to how D3D12 types print (for example a `windows` crate upgrade) would change every key and invalidate the cache **(unsure; inferred from `{:?}` formatting at `host.rs:294-316`)**. A test checks it matches the older `describe_legacy` output byte for byte (`host.rs:2742`).

`is_depth_tested_geometry()` (`host.rs:111`): depth test on, a depth format set, and at least one color target. This is the switch that decides whether a missing PSO **drops the draw** (async, pop-in) or **makes the frame wait** (see the make note). Shadow maps (no color targets), full-screen lighting, post effects and UI are not "geometry", so they wait. Test at `host.rs:2678`.

### 2. Fixing PC-incompatible blend settings (`host_blend`)
`host_blend` (`host.rs:167`):
- The console ignores blending on integer render targets; the PC (vkd3d-proton especially) rejects it. If any integer target has blending on, blending is switched to per-target and turned off on the integer ones (`host.rs:176-185`). `integer_format` lists them (`host.rs:119`).
- With one target using dual-source blending (`SRC1_*` factors), blending on the unused targets 1..7 is turned off because D3D12 can reject the PSO otherwise (`host.rs:186-191`, credited to other forks).
Tests at `host.rs:2370-2435`.

### 3. Building the host pipeline (`HostPipeline::build`)
`HostPipeline::new` (`host.rs:942`) applies the **sun-tile guard** first: two compute shaders (`2f03a2df10503cef`, `9991e29feaa26e3e`, `host.rs:916-919`) misclassify whole 16x16 tiles on several vendors with promoted bindings, so they are always built "lean" (unpromoted). Logs "sun-tile guard active: using unpromoted bindings" once.

`build` (`host.rs:956`), step by step:
1. Labels this thread's work for the device-removed report (`blobs::label`).
2. Refuses anything but vertex/mesh/pixel or one compute stage ("only vertex, mesh, pixel and compute stages are translated"); quad variants of compute; mesh pipelines on GPUs without mesh shaders / SM 6.6 (`host.rs:972-1007`). Each refusal reason is logged once (`refuse`, `host.rs:928`).
3. Picks each stage's translation: lean, quad variant, unreplaced fallback, or normal (`translation`, `host.rs:1008-1018`), and fetches the DXIL bytes (reloaded from the disk shader cache if shed; "host pipeline: shader DXIL unavailable" if not).
4. For mesh + pixel pipelines, links the two signatures (`link_mesh`, `link_pixel`) so outputs line up; refuses if the binding layout changed ("linked mesh binding ABI changed").
5. Refuses graphics with no kept state (the plain description, see [[larp-gpu - pipeline (title pipelines and shader translations)]]).
6. **Builds root parameters per stage** (`host.rs:1100-1487`): user data as root constants; the title's root CBVs/SRVs as root descriptors; root UAVs and the `SLOT_TABLES` view as one-descriptor tables; "promoted" table CBVs, SRVs, samplers and UAVs (bindings the translator pulled out of the game's descriptor tables into dedicated root slots for speed) as root descriptors or small tables, with bundles when several are consecutive. The three system SRVs (`SLOT_SHIFTS`, `SLOT_STRIDES`, `SLOT_MEMORY`) are shared by both stages with `VISIBILITY_ALL` to save DWORDs (`host.rs:1076-1089`, `1218-1238`). Data-static flags are chosen so the NVIDIA driver can use faster constant loads when no stage writes memory (`host.rs:1239-1252`, `table_srv_range_flags` `host.rs:636`).
7. Static samplers are appended, and `samplers::places` records where NVIDIA put each one (section 5).
8. Root signature flags deny unused stages (hull, domain, geometry, pixel when absent, vertex for mesh, amplification) and allow the input assembler only when there are vertex inputs (`root_flags`, `host.rs:2118`). This lets NVIDIA skip per-stage state updates.
9. **64-DWORD budget**: `root_param_dwords` counts constants 1 each, root descriptors 2, tables 1 (`host.rs:2259`). Over 64 with promotions present and the guard on: warn once "host root signature: its stages' parameters pass 64 DWORDs with promoted bindings..." and rebuild lean (`host.rs:1504-1518`). Still over: refuse.
10. `root_signature` (`host.rs:2271`) looks up `ROOT_CACHE` (an `RwLock<HashMap>` keyed by device, flags, every parameter and sampler, `host.rs:2187`) and serializes/creates only on a miss. Root signatures are shared across thousands of PSOs.
11. If root signature creation fails: retry without shader replacements if any stage used one, else retry lean if the error is `E_INVALIDARG` and promotions remain, else refuse (`host.rs:1522-1555`).
12. Creates the PSO through `blobs::pipeline` (load from cached blob or compile), with three shapes:
    - compute (`host.rs:1592-1648`), records where the group base user-data word is;
    - mesh, as a pipeline-state stream with triangle topology (`mesh_pipeline`, `host.rs:2039`);
    - graphics (`host.rs:1722-1896`). Console **rectangle** topology (19) gets a generated geometry shader that completes each 3-vertex rectangle (`rect_list_gs`), unless the vertex shader is one of five known replacements that expand rectangles to 6 vertices without a GS (`ZERO_GS_RECT_VS`, `zero_gs_rect_eligible`, `host.rs:455-567`), which avoids NVIDIA's geometry shader overhead. Rectangles and quads (32) become triangle lists. If the driver refuses the GS version, it retries without it ("host pipeline: refused with the rectangle geometry stage, made again without it"). Depth bounds need the stream form (`graphics_depth_bounds_pipeline`, `host.rs:1972`); GPUs without depth bounds draw at every depth (warns up to 4 times).
13. PSO creation failure goes through `rejected` (`host.rs:1558`): if the blob was merely "passed over" (it exists on disk and this was a warm-only pass) return quietly; else log driver messages and retry without replacements, then lean, else "host pipeline: refused".
14. Fills `HostPipeline` (`host.rs:869`): PSO, root signature, pre-cast `IUnknown` handles so binds skip `QueryInterface` (`host.rs:877-879`), stages with their `Plan`, vertex slots and per-slot input ranges (`input_layout`, `host.rs:417`), rectangle mode, a short state string for frame listings, sample count/mask, and an optional `BindTrace`.

### 4. Per-stage binding plan (`Plan`)
`Plan::of` (`host.rs:705`) precomputes, once per translation, what a draw bind must read: whether the stage reads view tables through lists, title memory by address, or ray-tracing structures; which root SRVs need a bias; which user-data words hold structure addresses; and per descriptor table the named entries (bitsets), root-indexed views, half-precision views and "slot-only" views. This keeps per-draw binding work small. `Stage::translated` (`host.rs:799`) returns the exact translation the PSO was built from.

### 5. Static sampler order on NVIDIA (`samplers.rs`)
Problem (`samplers.rs:1-18`): NVIDIA's Windows driver numbers each distinct static sampler first-come-first-served when root signatures are created, and a compiled PSO (and its cached blob) remembers those numbers. Workers create root signatures in a different order each run, so a blob from an earlier run could sample with the **wrong samplers** silently: blocky shadows and dark skin on the second launch.

Fix: `prime` (`samplers.rs:86`), right after the device is made on native-Windows NVIDIA, creates a tiny root signature for each of the title's 27 known static samplers (`TITLE`, `samplers.rs:34-63`, append-only) in a fixed order and keeps them alive. `places` (`samplers.rs:110`) adds each sampler's place to the blob name; a sampler not in the list gets this run's own random tag, so its blob is never reused ("static samplers: one not in the list, its pipelines are compiled at every start"). `GENERATION = 1` (`samplers.rs:69`) can be bumped to invalidate old blobs. `identity` (`samplers.rs:147`) feeds the manifest identity. `take_run_own` (`samplers.rs:139`) tells the manifest not to trust a run-specific name. AMD, Intel and Wine are untouched.

### 6. AMD compiler crash guard (`compiler_guard.rs`)
On native AMD (not Wine), PSO creation is called through small C shims with structured exception handling (`larp_guard_compute/graphics/stream`, `compiler_guard.rs:126-148`). An access violation near null inside `amdxc64.dll` is caught and turned into a failed PSO instead of a crash, logging "host pipeline: driver shader compiler fault caught by LARP_COMPILER_GUARD (0xc0000005)" with the offset (`compiler_guard.rs:150-185`). `LARP_COMPILER_GUARD=0/off/false` disables it; it can never be turned on for non-AMD GPUs (`policy`, `compiler_guard.rs:95`). `with_offline_shader` (`compiler_guard.rs:16`) labels which container is being checked during offline cache preparation. **Not active on the owner's NVIDIA card.**

### 7. First-bind tracing (`BindTrace`)
`LARP_PSO_BIND_TRACE_US=<microseconds>` (`host.rs:822-840`) attaches a tracker to each PSO that classifies binds as first, concurrent first or repeat and returns their time, so draw code can report slow first binds (drivers sometimes finish compiling lazily on first use). 0/invalid disables (tested `host.rs:2438`).

## File by file
- **`crates/larp-gpu/src/pipeline/host.rs`**: everything in sections 1 to 4 and 7. Tests (`host.rs:2323-2930`): sun-tile guard scope; lean retry only on `E_INVALIDARG` while promotions remain; dual-source and integer blend fixes; bind trace parsing and first/concurrent/repeat classification; root flags per stage mix; serializing a mesh + shared-system-SRV root signature on the real system serializer; `ZERO_GS_RECT_VS` sorted; zero-GS eligibility with synthetic DXBC containers (rejects vertex-buffer inputs, primitive ID, barycentrics, missing attributes); depth-tested geometry classification; `describe` equals legacy format and is invalidated by every `read`; table SRV range flags keep buffer bounds checks; DWORD counting; root keys distinguish descriptor counts.
- **`crates/larp-gpu/src/pipeline/compiler_guard.rs`**: the AMD SEH guard and offline labels (section 6). Included into `host.rs` via `#[path]` (`host.rs:24-25`). Tests: failed HRESULTs preserved; policy only native AMD; the C exception filter only accepts near-null reads inside the compiler image; offline labels are scoped and nested correctly.
- **`crates/larp-gpu/src/pipeline/samplers.rs`**: NVIDIA static sampler ordering (section 5). Tests: the 27 samplers are distinct; place encoding for listed and unlisted samplers, including the run tag and that an empty list leaves blob names unchanged.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `GraphicsState` / `read` / `describe` | `host.rs:29`, `202`, `286` | Owned copy of the title's fixed settings; text used in keys and blob names |
| `is_depth_tested_geometry` | `host.rs:111` | Decides async (drop) vs blocking wait for a missing PSO |
| `host_blend` | `host.rs:167` | Integer and dual-source blend fixes |
| `zero_gs_rect_eligible` / `ZERO_GS_RECT_VS` | `host.rs:504`, `455` | Rectangle expansion without a geometry shader |
| `Stage` / `Plan` / `TablePlan` / `BundlePlan` | `host.rs:570`, `654`, `675`, `621` | Per-stage binding layout used by draws |
| `HostPipeline` | `host.rs:869` | The built PSO and everything binds need |
| `HostPipeline::new` / `build` | `host.rs:942`, `956` | Root signature + PSO with retries |
| `sun_tile_lean_compute_guard` | `host.rs:916` | Forces unpromoted bindings for two shaders |
| `root_flags` | `host.rs:2118` | Deny unused stages |
| `root_param_dwords` | `host.rs:2259` | 64-DWORD budget check |
| `root_signature` / `ROOT_CACHE` | `host.rs:2271`, `2187` | Cached root signature creation |
| `graphics_depth_bounds_pipeline` / `mesh_pipeline` / `stream_pipeline` | `host.rs:1972`, `2039`, `1926` | Stream-form PSO creation |
| `with_cached` / `cached_pso` | `host.rs:1911`, `1901` | Inserts the cached blob into a description |
| `BindTrace` | `host.rs:815` | Optional first-bind timing |
| `samplers::prime` / `places` / `identity` | `samplers.rs:86`, `110`, `147` | NVIDIA sampler ordering |
| `compiler_guard::create` / `offline` / `with_offline_shader` | `compiler_guard.rs:62`, `51`, `16` | Guarded PSO creation |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `LARP_PSO_BIND_TRACE_US` | 0 (off) | Microsecond threshold for first-bind timing reports | `host.rs:829` |
| `LARP_COMPILER_GUARD` | on for native AMD | `0/off/false` disables the AMD compiler crash guard | `compiler_guard.rs:113` |
| `ROOT_SIGNATURE_DWORDS` | 64 | D3D12 root signature size limit (from `larp_shader`) | `host.rs:1504` |
| `larp_shader::emit::root_budget_guard()` | (in `larp_shader`) | Whether over-budget pipelines are rebuilt lean | `host.rs:1506` |
| `TITLE` static samplers | 27 | Fixed creation order on NVIDIA | `samplers.rs:34` |
| `GENERATION` | 1 | Bump to invalidate sampler-carrying blobs | `samplers.rs:69` |

## Log messages
- "host pipeline: none for this pipeline, <reason>" (warn, once per reason): e.g. "only vertex, mesh, pixel and compute stages are translated", "the host GPU has no mesh shaders (or no shader model 6.6)", "graphics state not kept (plain description)", "root signature still exceeds 64 DWORDs", "linked mesh binding ABI changed".
- "host pipeline: shader DXIL unavailable" (warn).
- "host root signature: its stages' parameters pass 64 DWORDs with promoted bindings..." (warn, once).
- "host root signature: refused with a shader replacement, retrying with the translation" / "retrying invalid layout without promotions" / "refused" / "not serialized: ..." (warn).
- "host pipeline: retrying without shader replacements" / "retrying without promotions" / "refused" (warn): the driver rejected the PSO.
- "host pipeline: refused with the rectangle geometry stage, made again without it" (warn).
- "rectangle geometry stage: not made, the draws fall back" (warn).
- "depth bounds test: a pipeline enables it and the host GPU does not support it..." (warn, up to 4).
- "sun-tile guard active: using unpromoted bindings" (info, once).
- "static samplers: made first, in a fixed order (NVIDIA)" (info) / "one was refused..." / "one not in the list, its pipelines are compiled at every start" (warn).
- "host pipeline: driver shader compiler fault caught by LARP_COMPILER_GUARD (0xc0000005)" (error, AMD).
- trace: "host pipeline: creating" / "made" / "graphics state" (a "creating" without "made" before a crash points at the driver compiler).

## Performance
- Build cost is dominated by the driver compile inside `blobs::pipeline`; the Rust side does several small allocations (boxed ranges, parameter vectors, debug-formatted names: `format!("{shaders:?}")` is computed 2 to 3 times per PSO, `host.rs:966`, `1618`, `1636`).
- `ROOT_CACHE` is an `RwLock`: reads are concurrent; a miss serializes and creates under no lock, then takes the write lock (two workers can both create the same root signature; the second result is discarded, harmless).
- Each `HostPipeline` holds a `state` string (hundreds of bytes) and a name string, kept for every resident PSO (~18k at startup in auto preload mode). Small compared to driver memory.
- Retry paths (`build` called recursively up to two more times) re-translate (lean/unreplaced) and recompile, so a refused pipeline can cost 2 to 3 compiles.
- The zero-GS rectangle path and denied-stage root flags reduce GPU-side overhead on NVIDIA, which is good for a GPU-limited RTX 2070.

## Risks, bugs and oddities
1. **Debug-format strings as cache keys** (`host.rs:294-316`, `1671-1674`): blob names and pipeline keys depend on `{:?}` output of `windows` crate structs. A dependency upgrade that changes Debug formatting would silently invalidate every cached PSO and every "drawn" history, causing a full recompile and lots of first-run stutter. Confidence medium.
2. **Root signature cache key includes the raw device pointer** (`host.rs:2253`): fine within a run; device recreation leaves stale entries (memory only). Confidence high, impact low.
3. **`with_cached` copies descriptions bit for bit and never drops them** (`host.rs:1911-1920`): correct as documented, but fragile if a field ever becomes owned. Confidence low.
4. **Hard-coded shader hashes** for the sun-tile guard and zero-GS list (`host.rs:455-461`, `917`) are game-build specific. Confidence high.
5. **Mesh/pixel linking refusal** ("linked ... binding ABI changed") silently removes a pipeline; logged only once per reason for all pipelines, so counts are lost. Confidence medium.
6. **The zero-GS rectangle path is effectively dead**: it requires an active replacement for one of the five `ZERO_GS_RECT_VS` vertex shaders (`host.rs:505`), but all five (`e732a8b4bea4c0dd`, `1d7b30217b395cd8`, `23f70fe3863757dc`, `25ebc92075b62822`, `72c739b61097456d`) are on the retired-replacement list (`crates/larp-gpu/src/retired_shaders.rs:21-25`), so those pipelines always use the generated geometry shader. Confidence high.
7. **Depth bounds unsupported** makes draws pass at every depth (`host.rs:1652-1667`): visual difference, not a crash. RTX 2070 supports depth bounds, so not relevant to the owner.

## How it could be improved
1. **[stability] [stutter]** Replace `{:?}`-based state descriptions in keys with a stable explicit serializer plus a version number, so crate upgrades cannot invalidate the cache. Impact medium (avoids a surprise full recompile), effort medium.
2. **[stutter]** When a PSO is refused and retried lean/unreplaced, record the outcome in the manifest so the next run goes straight to the working variant instead of paying failed compiles again. Impact low-medium, effort small.
3. **[maintainability]** Count refusals per reason (not just log once) and show them in the diagnostics report. Impact low, effort small.
4. **[low-end] [visual]** Extend the zero-GS rectangle list (currently 5 vertex shaders) by detecting eligible vertex shaders automatically (the eligibility check already inspects signatures); geometry shaders are slow on NVIDIA Turing (RTX 2070). Impact low-medium on GPU time, effort medium.
5. **[stutter]** Compute the debug name strings once per PSO instead of 2 to 3 times. Impact very low, effort small.

## Related
- [[larp-gpu - pipeline make (compile queue, workers and memory limits)]]
- [[larp-gpu - pipeline blobs (on-disk PSO cache)]]
- [[larp-gpu - pipeline (title pipelines and shader translations)]]
- [[larp-gpu - pipeline created and manifest (creation lists and cache manifest)]]
- [[larp-gpu - shader replace (replacement shaders)]]
