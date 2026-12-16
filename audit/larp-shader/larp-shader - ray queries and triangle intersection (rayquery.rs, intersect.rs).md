---
crate: larp-shader
files:
  - crates/larp-shader/src/emit/rayquery.rs (572 lines)
  - crates/larp-shader/src/emit/intersect.rs (541 lines)
lines: 1113
tags: [audit, audit/larp-shader, topic/ray-tracing, topic/shader-lowering]
aliases: [RayQuery, TraceRayInline, AllocateRayQuery, Proceed, CommitNonOpaqueTriangleHit, inline ray tracing, DXR 1.1, image_bvh_intersect_ray, image_bvh64_intersect_ray, BVH node test, box test, slab test, watertight triangle test, RAY_FLAG_SKIP_PROCEDURAL_PRIMITIVES, emulated BVH walk]
---
# Ray tracing in translated shaders: hardware ray queries and the emulated node test

**In one paragraph:** Two ways a console ray-tracing shader can run on the PC. **Fast path (`rayquery.rs`)**: for programs listed in [[larp-shader - ray query site table (sites table.rs)]], [[larp-shader - ray query sites (sites.rs)]] has already cut the console's walk loop out and left synthetic instructions; this file turns them into DXIL inline ray queries (`AllocateRayQuery`, `TraceRayInline`, `Proceed`, `CommitNonOpaqueTriangleHit`, committed/candidate getters), which run on the RTX 2070's RT cores against the host acceleration structure built by `larp-gpu` `rt`. **Slow path (`intersect.rs`)**: every other use of the console instruction `image_bvh_intersect_ray` / `image_bvh64_intersect_ray` (test one ray against one node of the console's own BVH) is emulated in ordinary shader math: read the node from the host copy of console memory, do a 4-box slab test with a sorting network, or a watertight triangle test. The slow path is correct but costs many memory reads and ALU per node, per step of the walk loop.

## At a glance
| | |
|---|---|
| Job | Lower synthetic ray-query instructions to DXIL ray queries; emulate console BVH node tests |
| Runs on | Shader translation threads (once per program); the generated code runs on the GPU every dispatch |
| Hot path? | Translation: no. **GPU: yes**, these are the inner loops of the game's RT shadows and GI probes |
| Depends on | [[larp-shader - ray query sites (sites.rs)]], `crate::bvh` (node format, `MISS`, `NONE`, `vertex_map`), `crate::resource::BvhNodes`, `Lower::memory` (title-memory lookup), [[larp-shader - shader module builder (shader.rs)]] (`rtas_handle`, `root_uav_handle`) |
| Used by | `crates/larp-shader/src/emit/lower.rs:25-29` (declared as submodules of the lowering) |

## How it works

### Fast path: synthetic instructions → ray queries (`rayquery.rs`)
`Lower::synthetic` (`rayquery.rs:82-107`) dispatches on the synthetic `Kind`:

**Site without a body: `Query`** (`rayquery.rs:92-99`, `ray_query` at `129-171`). Under the instruction's lane guard:
1. Read the ray (`site_ray`, `rayquery.rs:174-208`): picks the structure slot `k` (`sites::view_slot`), finds which root table slot and dword the console's view load reads (`rtas_view`, `rayquery.rs:247-262`, must be a fixed place in a table, 32-byte aligned), writes a host user-data word `USER_RTAS + k` so `larp-gpu` binds the right host structure (`host_word`, `rayquery.rs:182`), and takes the handle of `t<248+k>` (`rtas_handle`, `rayquery.rs:183`). t min: a constant (≤0 becomes 0) or a register, clamped by `clamp_tmin` (`rayquery.rs:72-78`) so negatives and -0 become +0.
2. `ray_valid` (`rayquery.rs:214-226`): no NaN in t min, t max, origin or direction, and t min ≤ t max compared as **ordered integers** (`order_key`, `rayquery.rs:230-243`) so the check agrees with the host even when the GPU flushes denormals (cites larp #4550).
3. Valid lanes: `AllocateRayQuery(flags)` (DXIL op 178), `TraceRayInline` (179) with `site.flags | RAY_FLAG_SKIP_PROCEDURAL_PRIMITIVES` (0x200, `rayquery.rs:35-39`, `140`) and the instance mask; then `while Proceed(q) {}` (180) with nothing to decide (every candidate is opaque); then `CommittedStatus == COMMITTED_TRIANGLE_HIT` (184) and, if needed, `CommittedRayT` (200).
4. Invalid or unguarded lanes: a miss. Outputs (`output`, `rayquery.rs:111-125`): `Hit` → 1/0, `Zero` → 0, `CommittedTOrEntry` → t on a hit else the register's old value.

**Site with a candidate body** (the per-lane loop built by `sites.rs` `body_loop`):
- `Init` (`rayquery.rs:85-91`): zero the 16 spare registers.
- `Trace` at E (`ray_trace`, `rayquery.rs:266-294`): allocate, compute `traced = guard && valid`, trace in those lanes; remember `OpenQuery { rq, traced, ray }` in `ray_queries` keyed by site.
- `Proceed` at P (`ray_proceed`, `rayquery.rs:305-329`): flag = traced && `Proceed(q)`, zero-extended into the spare flag register.
- `Candidate` at P' (`ray_candidate`, `rayquery.rs:369-410`): `CandidateTriangleRayT` (199), `CandidateTriangleFrontFace` (191), barycentrics if asked (193), and the five candidate fields (`query_fields`, `rayquery.rs:333-350`: InstanceID 202, InstanceContributionToHitGroupIndex 214, InstanceIndex 201, GeometryIndex 203 shifted left by 8 to match the console's word, PrimitiveIndex 204). Pointers are given as 1; hit kind as 0xFE front / 0xFF back (`hit_kind`, `rayquery.rs:363-366`).
- `Commit` at J (`ray_commit`, `rayquery.rs:414-441`): `CommitNonOpaqueTriangleHit` (182) in lanes where the decision register `==` / `!=` the table value.
- `Committed` at X' (`ray_committed`, `rayquery.rs:446-527`): committed status, t, front face (192), barycentrics (194), committed fields (207-210, 215); on a miss each output keeps its value at E; fields are 0 on a miss.

**Diagnostics counters** (only `feature = "diagnostics"`): `body_count` (`rayquery.rs:530-537`) does an `atomicBinOp` add on the `u252` buffer at `(site*4 + cell)*4` for traced (0), candidates (1), commits (2), hits (3). `body_sample` (`rayquery.rs:542-571`) stores up to 16 hit records per site for the first 16 sites.

### Slow path: emulated node test (`intersect.rs`)
`Lower::bvh` (`intersect.rs:51-217`) handles one `image_bvh*_intersect_ray`:
1. Refuses 16-bit operands, partial results (`dmask != 0xf`) (`intersect.rs:66-68`) and structures in "triangle id" mode (no barycentrics, `intersect.rs:101-105`): no title program uses it.
2. Reads operands: node pointer (1 or 2 dwords), extent (t max), origin, direction, inverse direction (`intersect.rs:73-123`).
3. Finds where the node lives, from resource tracking (`BvhNodes`): **Resource** (a host raw buffer, byte = `(pointer & ~7) << 3`, plus the view's early-start shift, `intersect.rs:126-145`) or **Memory** (title memory: address = descriptor base (40 bits in 256-byte units) + `(pointer >> 3) << 6`, `bvh_address`, `intersect.rs:269-284`; one directory lookup `Lower::memory` for the first 64 bytes, `intersect.rs:157-161`). Uses 64-bit integer math (sets the `INT64` shader flag, `intersect.rs:282`).
4. Branches on node kind = `pointer & 7` (`intersect.rs:173-185`): 4/5 = box node, 0-3 = triangle, 6/7 = returns `bvh::MISS` (instances and procedural nodes; the console's real result is not known, the title does not read it, `intersect.rs:195-197`).
5. **Box node** (`bvh_boxes`, `intersect.rs:291-400`): 4 child pointers; kind 5 = 24 fp32 box coordinates (dwords from byte 16, the second half may need a second memory lookup), kind 4 = 24 fp16 halves widened with `legacyF16ToF32`. Inverse direction clamped to ±FLT_MAX so an axis-parallel ray on a box face cannot make NaN (`intersect.rs:341-352`). Standard slab test per box; hit if `leave >= max(enter,0)` and `enter < extent` and the box's min x is not NaN (NaN = disabled child). If the descriptor's sort bit is set, a 5-comparator sorting network orders the 4 children nearest first (`intersect.rs:388-398`).
6. **Triangle node** (`bvh_triangle`, `intersect.rs:409-540`): reads the id dword at byte 60, picks which three of the node's vertices form this triangle (`bvh::vertex_map`), reads 3×3 floats, and runs a **watertight** test (shear so the ray runs along its largest axis; signs of the three edge functions decide, so a ray between two triangles that share an edge cannot miss both). Returns t numerator, denominator, I and J numerators, or `MISS`. Edge-on triangles and NaNs miss. Float ops are emitted in a fixed order with no fast-math so the host cannot reorder (`intersect.rs:5-7`).
7. `bvh_node_words` (`intersect.rs:223-264`) reads 4 dwords per `rawBufferLoad`; a lane reads only what its node kind needs (28 dwords for fp32 box, 16 for fp16 box, 10 for a triangle, per `intersect.rs:23-24`).

## File by file
- **`rayquery.rs`**: lowering of the seven synthetic instructions to DXIL ray-query ops, ray validation, structure binding via user-data words, and diagnostics counters/samples. No tests.
- **`intersect.rs`**: emulation of the console BVH node test (box and triangle) in DXIL, reading nodes from host buffers or the host copy of title memory. No tests.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `RAY_FLAG_SKIP_PROCEDURAL_PRIMITIVES` | `rayquery.rs:39` | 0x200 added to every query's flags (host BLASes are triangle-only) |
| `clamp_tmin` | `rayquery.rs:72` | t min ≤ 0 (and -0) → +0 |
| `Lower::synthetic` | `rayquery.rs:82` | Dispatch on synthetic kind |
| `ray_query` | `rayquery.rs:129` | Body-less query (trace + proceed loop + committed status) |
| `site_ray`, `rtas_view` | `rayquery.rs:174`, `247` | Structure binding and ray operands |
| `ray_valid`, `order_key` | `rayquery.rs:214`, `230` | Ray validity guard |
| `ray_trace`, `ray_proceed`, `ray_candidate`, `ray_commit`, `ray_committed` | `rayquery.rs:266-527` | Steps of the per-lane candidate loop |
| `body_count`, `body_sample` | `rayquery.rs:530`, `542` | Diagnostics counters |
| `Lower::bvh` | `intersect.rs:51` | Emulated node test |
| `bvh_boxes` | `intersect.rs:291` | 4-box slab test and sort |
| `bvh_triangle` | `intersect.rs:409` | Watertight triangle test |
| `bvh_address` | `intersect.rs:269` | Title address of a node |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| cargo feature `diagnostics` | off | Adds atomics and sample stores to body sites | `rayquery.rs:287`, `314`, `435`, `507` via `sites::counted()` |
| `RAY_FLAG_SKIP_PROCEDURAL_PRIMITIVES` | always on | Triangle-only traversal | `rayquery.rs:140`, `271` |
No environment variables.

## Log messages
None written here. Errors returned (as `Why` strings) end up in translation-failure messages, e.g. `a ray-query site not in the table`, `more structure views in a program than structure slots`, `a structure view not at a fixed place of a table`, `a ray query used before its trace`, `a ray-tracing structure that returns triangle ids`, `an untracked ray-tracing structure`. A failure in the fast path makes `emit/mod.rs:646` log `RT-HOST <hash>: translated with its walks: <reason>` and fall back to the slow path.

## Performance
On the owner's RTX 2070 (Turing, first-gen RT cores):
- **Fast path, no body** (shadow programs): one hardware traversal per lane, `ACCEPT_FIRST_HIT` + `FORCE_OPAQUE`: the cheapest possible RT.
- **Fast path with body**: hardware finds candidates, but each non-opaque candidate returns to the shader (`Proceed` loop) to run the game's material test and possibly `CommitNonOpaqueTriangleHit`. With `FORCE_NON_OPAQUE` (most probe-gather sites) this happens for every triangle the ray touches: heavy divergence and many shader round trips. The probe gathers trace up to 8 such queries per lane.
- `AllocateRayQuery` in `ray_trace` is emitted unconditionally before the guard (`rayquery.rs:272`); harmless (it is a handle), but each site allocates its own query object, so a program with 8 body sites holds 8 ray-query objects (**unsure** whether the driver shares their storage; register pressure may lower occupancy).
- **Slow path**: per walk step, per lane: 1-2 directory lookups into title-memory copies, 3-7 `rawBufferLoad`s, ~100+ ALU ops, and a branchy loop that the console code drives. On a GPU-limited PC this can be many times slower than the hardware path. Any RT shader that logs `RT-HOST ... translated with its walks` runs this way.

## Risks, bugs and oddities
- Kinds 6/7 return `MISS` (`intersect.rs:195-197`): if a future title program reads instance nodes through the emulated test, results would be wrong silently. Low (comment says no current program does).
- Triangle-id mode refused (`intersect.rs:101-105`): a program using it fails translation entirely (not just slow). Low.
- `ray_committed` reads barycentrics only if an output needs them but always reads all five committed fields and the geometry index (`rayquery.rs:461-467`), even when no load uses them. The DXIL compiler likely removes unused reads (**unsure**). Low.
- The `ray_queries` map is keyed by site only (`rayquery.rs:292`); if one site's Trace were emitted twice (block copies share offsets), the second would overwrite the first. Medium-low, **unsure** whether block duplication can happen to E.
- `clamp_tmin` turns a negative t min into 0 (`rayquery.rs:72-78`), matching the console's behaviour only if the console also clamps (**unsure**).

## How it could be improved
1. **[low-end]** Per-site "ray budget" switch: for GI probe gathers, trace only phase one (skip the second phase sites) or halve rays per probe on low-end GPUs, filling the rest from the previous frame. Impact high on GPU time, effort medium; visual cost: noisier GI.
2. **[low-end]** Opaque fast path for body sites: if the candidate body's decision depends only on per-geometry material flags, mark those geometries opaque in the host BLAS (`larp-gpu` `rt`) and use `RAY_FLAG_NONE` instead of `FORCE_NON_OPAQUE`, so most triangles never leave the RT core. Impact high, effort large.
3. **[low-end]** For body-less shadow queries, add `RAY_FLAG_CULL_NON_OPAQUE` is unnecessary (already forced opaque), but a shorter `t max` for far-structure shadow sites (the `f607` far query) behind a quality switch would cut traversal. Impact medium, effort small.
4. **[low-end]** Make the slow path rarer: log at startup every RT program that took the emulated path, with its hash and failed check, and track per-dispatch GPU time for them. Impact high for diagnosis, effort small.
5. **[low-end]** In the slow path, the triangle branch does 4 dependent loads (id dword, then one 3-dword load per vertex whose byte depends on the id, `intersect.rs:414`, `441`); prefetching the whole 64-byte triangle node in 4 wide loads up front would remove the dependency chain. Impact low-medium (only matters when the slow path is used), effort medium.
6. **[maintainability]** Skip reading committed fields nobody uses in `ray_committed` (pass the set of used `Field`s from the site). Impact low, effort small.

## Related
- [[larp-shader - ray query sites (sites.rs)]]
- [[larp-shader - ray query site table (sites table.rs)]]
- [[larp-shader - shader module builder (shader.rs)]]
- [[larp-shader - bvh]]
- [[larp-gpu - rt]]
- [[larp-shader - lower]]
