---
crate: larp-gpu
files:
  - crates/larp-gpu/src/rt.rs (8272 lines)
lines: 8272
tags: [audit, audit/larp-gpu, topic/ray-tracing, topic/gpu-memory, topic/performance]
aliases: [ray tracing, RT, DXR, BVH, acceleration structure, BLAS, TLAS, bottom level, top level, ray queries, RT shadows, RT lighting, compaction, rehydrate, positions pool, LARP_RT, LARP_RT_FAST_TRACE, LARP_RT_POSITIONS_MB, LARP_DROP_UNBUILT_RT, PREFER_FAST_TRACE, empty TLAS, instance pass, position copies]
---
# Host ray tracing (building the game's ray-tracing structures on your GPU)

**In one paragraph:** The game builds its ray-tracing "acceleration structures" (searchable trees of triangles the GPU fires rays into for shadows, reflections and bounce light) by calling an Xbox library, `XboxBvhBuilder.dll`. That library writes the console's own private tree format, which a PC GPU cannot use. `rt.rs` replaces every one of those library calls with real DirectX 12 ray-tracing (DXR) work on your graphics card: it answers the game's "how big will this be?" questions with your card's sizes, builds real DXR structures where the game asked, translates the game's instance lists so they point at those host structures, keeps a second copy of every triangle's position for the project's replacement shaders, and hands the finished top-level structure to the game's translated shaders when they trace rays. Almost all of the ray-tracing *building* cost you pay every frame is recorded here; the *tracing* cost is in the game's own shaders that this file binds.

## At a glance
| | |
|---|---|
| Job | Stand in for `XboxBvhBuilder.dll`: prebuild sizes, build/update, rehydrate, copy/compact; own the structure memory; bind top levels to shaders |
| Runs on | The game's render/recording threads (whichever thread calls the builder, inside `crate::list::with_recording`); one-time set-up on first call; the streaming thread for `released`; the submission thread for deferred publication (`defer_host`) and retirement |
| Hot path? | **Yes.** The game calls build every frame (at least one top-level build a frame, comment at `crates/larp-gpu/src/rt.rs:6415-6420`), plus updates of animated bottom levels, rehydrates as assets stream in, and binds at every ray-tracing dispatch (`structure`, `heap_structures`) |
| Depends on | [[larp-gpu - bvh and sparse (builder hooks and reserved buffers)]], [[larp-gpu - shadow (host copies of title memory)]], [[larp-gpu - host (submission, flights and the relay)]], `crate::heaps`, `crate::hostmem`, `crate::pager`, `crate::pieces`, `crate::descriptor`, `crate::list`, `larp_shader::emit::sites` |
| Used by | `crates/larp-gpu/src/bvh.rs` (the hooks), `draw.rs` (binding at dispatch), `descriptor` (heap slots), `pager` (`released`, `window_opened`), `list.rs` (`size_copied`) |

## Words used in this note
- **BLAS / bottom level**: a tree over one object's triangles (a car, a building piece). **TLAS / top level**: a tree over *instances* (placed copies of BLASes with a transform). Rays are traced against a TLAS.
- **Build / update (refit)**: a build makes a structure from scratch; an update (`PERFORM_UPDATE`) only moves the existing tree's boxes to follow moved triangles. Updates are cheaper but trace slower over time.
- **Compaction**: after a build the driver can tell you a smaller "compacted size"; copying into that size saves video memory.
- **Rehydrate**: the console ships some BLASes pre-built inside streamed asset files ("dehydrated"). On PC the layer ignores those bytes and does a full build from the geometry instead.
- **Scratch**: temporary GPU memory a build needs while it runs.
- **Title**: the game. **Title memory / title address**: the game's own (emulated) memory and addresses. **Host**: your real PC/GPU.
- **Reserved (sparse) buffer**: a buffer that has a big address range but only gets real video memory where it is used (see [[larp-gpu - bvh and sparse (builder hooks and reserved buffers)]]).
- **UAV barrier**: a GPU "wait until earlier writes are done" marker. A *global* one waits for everything; a *scoped* one only for one buffer.

## How it works

### 1. Switching on (first call)
1. `ready()` (`rt.rs:228`) is called from any builder hook. It returns nothing unless the builder hooks are installed (`crate::bvh::hooked()`, `rt.rs:229`).
2. `make_ready()` (`rt.rs:251`) asks the device for its ray-tracing tier (`rt.rs:254-263`), logs it, and refuses below tier 1.1 (inline ray queries; `rt.rs:266-269`). An RTX 2070 is tier 1.1, so it passes.
3. It compiles five small compute shaders of its own with `D3DCompile` (`pass`, `rt.rs:6020`): `DECODE` (packed indices), `POSITIONS` (quantised vertices), and in `make_copies` `TRIANGLES`, `COPY`, `INSTANCES` (`rt.rs:315-317`). Compiling at run time costs a few milliseconds once.
4. It makes the **positions pool** (`make_copies`, `rt.rs:314`): a reserved buffer of `LARP_RT_POSITIONS_MB` (default 512 MB, `rt.rs:116-130`) in 1 MB chunks (`POOL_CHUNK`, `rt.rs:134`), or a whole committed buffer if reserved buffers are not available (`rt.rs:329-332`).
5. It makes a mapped "counts" buffer for shader counters (`rt.rs:284-288`) and builds an **empty top level** on a list of its own and submits it immediately (`make_empty`, `rt.rs:563-597`). The empty TLAS is what shaders get when there is nothing real to trace.
6. It records whether the host is Wine and NVIDIA (`RtHost`, `rt.rs:295`, `1043-1057`); Wine-only workarounds do not apply on native Windows.

`LARP_RT=off` (`off()`, `rt.rs:203-219`) still runs set-up (so the empty TLAS exists) but builds nothing: see "Settings".

### 2. The prebuild: telling the game how big things are
`prebuild` (`rt.rs:4293`) replaces the library's `GetRaytracingAccelerationStructurePrebuildInfo`. It reads the game's 24-byte D3D12-style input header (`header`, `rt.rs:3914`) and each 56-byte geometry description (`describe`, `rt.rs:3954`) **without reading any vertex data**, converts console formats to what the host will actually build (quantised vertex format 16 becomes float3 with stride 12; packed index format 53 becomes 16-bit indices, `rt.rs:3975-3982`) and asks the real driver for sizes (`rt.rs:4327`). So every byte the game later allocates for structures and scratch is sized for *your* GPU. Unsupported inputs (procedural boxes, odd formats, pointer arrays, unreadable descriptions) get size 0, which the game treats as "no structure" and skips (`rt.rs:4345-4348`). A scratch of 0 for a real structure is bumped to 256 bytes because 0 means "none" to the game (`rt.rs:4338-4342`). Top-level asks are remembered by size in `TOP_ASKS` (`rt.rs:4333-4337`) so the instance array can be sized for the TLAS's full capacity later.

Under `LARP_RT=off` every prebuild answers the minimum 256 bytes (`OFF_SIZE`, `rt.rs:222`, `4294-4299`).

### 3. Structure memory: the game's allocations become GPU buffers
The game allocates structure memory through two title functions that `bvh.rs` detours:
- `block()` (`rt.rs:2596`) replaces `xmem_alloc_wc_256_or_break`: each block becomes a host buffer in the acceleration-structure state, normally a reserved buffer in 64 KB chunks (`BLOCK_CHUNK`, `rt.rs:138`), and the game is given its **GPU address** as the pointer. The game's own sub-allocator then hands out ranges of the arena block as offsets from that address, so structures are named by real GPU addresses.
- `structure_buffer()` (`rt.rs:2555`) makes sure no such buffer's address range overlaps the address window of streamed memory (`crate::pager::meets_window`); a buffer that overlaps is set aside and another made, up to 16 tries (`ASIDE_MOST`, `rt.rs:2542`). This keeps "structure the game allocated" and "prebuilt structure in streamed memory" from ever having the same name.
- `freed()` (`rt.rs:2642`) replaces `xmem_free_bvh`: an arena range ends the record there; a whole block releases its buffer after in-flight GPU work (`crate::host::retire`, `rt.rs:2673`).
- `placed()` (`rt.rs:2753`) checks each build or copy fits the range the game gave it. If the host size is bigger than that range it is **refused** and counted (`C_LARGER`, warning said 8 times, `rt.rs:2766-2779`), except an oversized *bottom* level, which is moved into a slab instead (`needs_blas_slab`, `rt.rs:2728`, `2765`): the TLAS instance pass translates the name anyway. A refused structure means a hole in ray-traced shadows/lighting.
- **Prebuilt (rehydrated) structures** live in shared 4 MB "slabs" (`SLAB`, `rt.rs:2362`), first-fit in 256-byte steps; anything over 2 MB gets its own buffer (`SLAB_OWN`, `rt.rs:2367`, `Lease::take`, `rt.rs:2426`). A slab is released when its last range goes (`rt.rs:2460-2480`). When streamed memory is taken back, `released()` (`rt.rs:2220`) ends every prebuilt structure named inside that range.

### 4. Build calls (the per-frame work)
`built()` (`rt.rs:3289`) replaces `BuildRaytracingAccelerationStructureBatched2X`. Per call (at most 4096 descriptions, `rt.rs:3290`):
1. Reads each 80-byte description's scratch address and compacted-size asks (`post_asks`, `rt.rs:3417`, at most 16 each).
2. `job()` (`rt.rs:3752`) turns it into a host job. For a **TLAS** it finds the host copy of the game's 64-byte-per-instance array through `crate::shadow::find` (`rt.rs:3789`). For a **BLAS** it handles each geometry (`geometry`, `rt.rs:4358`): finds host copies of the vertex and index buffers, reads the 48-byte transform from title memory *now* (`rt.rs:4385-4389`), and notes which geometries need decoding (format 16 positions, format 53 indices).
3. `size_job()` (`rt.rs:3843`) asks the driver for exact sizes and computes a layout signature (`geom_signature`, `rt.rs:7391`) used to decide whether an update is legal.
4. Works out whether an *update* is really possible (`resolved_build_flags`, `rt.rs:4042`): the old structure must exist, be updatable, have the same flags and geometry signature (`update_compatible`, `rt.rs:7383`). If not, the update becomes a full build (counted `C_UPDATE_WITHOUT`). On NVIDIA the `ALLOW_COMPACTION` flag is stripped from updates because NVIDIA can hang (Xid 109) on it (`rt.rs:4057-4059`).
5. Checks the scratch the game supplied (`title_scratch`, `rt.rs:3376`): it must be in memory the card owns, 256-byte aligned and big enough; otherwise the build is refused and counted.
6. `record()` (`rt.rs:4555`) then runs on the game's command list:
   - **Refreshes host copies** of every buffer the jobs read (`rt.rs:4562-4564`). This is where CPU-written vertex/instance data is uploaded to the GPU if it changed (see [[larp-gpu - shadow (host copies of title memory)]]).
   - `record_jobs()` (`rt.rs:4808`) does the rest, in this order:
     1. Puts each geometry's transform into the list's upload memory (`place_transforms`, `rt.rs:4479`).
     2. Claims the destinations so cross-list copies stay ordered (`ListAccess`, `rt.rs:4817-4821`).
     3. **Decode passes** (`rt.rs:4827-4905`): allocates one "ray tracing decoded inputs" buffer per call (`rt.rs:4837`), issues a *global* UAV barrier (`rt.rs:4843`), then one `DECODE` dispatch per packed index buffer (one GPU thread per two triangles, `rt.rs:4864`) and one `POSITIONS` dispatch per quantised geometry (one thread per vertex, `rt.rs:4885`). Identical back-to-back decodes in one call are reused (`LastDecode`, `rt.rs:4659`).
     4. **Instance tables** (`rt.rs:4906-4931`): for each TLAS a new "ray tracing instances" buffer of 64 bytes per instance (`rt.rs:4920`) and the snapshot of all live bottom levels (`live`, `rt.rs:1989`).
     5. Publishes all accepted builds into the structure map under one lock (`publish_builds`, `rt.rs:4736`).
     6. **Instance pass** (`INSTANCES`, `rt.rs:6194`; recorded `rt.rs:5210-5252`): one thread per instance binary-searches the live table and replaces the game's BLAS address with the host BLAS address, masks the flags byte to legal D3D12 flags, and writes the instance array (pool offset of that BLAS's position copy). An instance whose BLAS has no host structure gets **mask 0** (never hit) and is counted as a miss (`rt.rs:6233-6238`). Missing occluders show as light leaks.
     7. **Position copies** (`write_copies`, `rt.rs:5734`; shader `TRIANGLES`, `rt.rs:6257`): for every bottom level built *or updated*, one dispatch per geometry writes 36 bytes per triangle (three world-of-BLAS float3s) into the positions pool. Replacement shaders that declare `positions` in their `.views` files read these (six such shaders exist in `shaders/replace/`, including `6d7fe7745ab9c6d8` RaytraceVBuffer).
     8. **The builds** (`rt.rs:5296-5332`): one `BuildRaytracingAccelerationStructure` per job, with compacted-size queries where asked. `BuildBatch` (`rt.rs:5380`) lets consecutive builds of the same level with non-overlapping memory run together and only inserts a UAV barrier between conflicting ones; that barrier is *global* whenever any build used the game's scratch (`build_barriers`, `rt.rs:5911-5920`), which is the normal case for builds. A global UAV barrier always follows the batch (`rt.rs:5327-5331`).
     9. `give_sizes()` (`rt.rs:5580`) copies compacted sizes into the game's readback slots so the game can allocate compacted copies two "BVH frames" later.
   - Publication is deferred to submission (`Recordings::attach`/`submit`, `rt.rs:1730-1770`); after the build actually runs, heap slots that show the TLAS are remade (`Remake`, `rt.rs:2917-2955`).

### 5. Rehydrates
`rehydrated()` (`rt.rs:3480`) treats each rehydrate as a full build from the geometry descriptions (the dehydrated console bytes are not read), with scratch from a buffer of the layer's own (`rt.rs:5194-5204`), into a slab range. This happens when streamed assets with pre-built structures arrive, so it is bursty: driving into a new area makes many at once.

### 6. Copies and compaction
`copied()` (`rt.rs:3521`) replaces `CopyRaytracingAccelerationStructure`. Compact mode compacts to the driver's reported compacted size only when that size is final and stable (`copy_plan`, `rt.rs:1075`); otherwise it makes a full-size clone (counted by reason). Self-copies are ignored (`rt.rs:3531`). It also copies the position-copy range with the `COPY` shader (`rt.rs:3699-3715`) and uses scoped barriers (`pre_copy_uav_targets`, `rt.rs:5947`).

### 7. Binding for tracing (every RT dispatch)
- `structure()` (`rt.rs:2253`) is called from `draw.rs` for a translated shader that traces through a structure view. It returns the host GPU address of the TLAS at that title address plus its instance array address, and makes the command list hold every generation that may be read (`readers`, `rt.rs:2130`). If the host side is not ready the dispatch is **dropped** (`rt.rs:2261-2271`). If the title address is in structure memory but not built yet, then with `LARP_DROP_UNBUILT_RT` on (default only on AMD) the dispatch is dropped (`rt.rs:2294-2300`), otherwise it gets the empty TLAS (`rt.rs:2301-2303`).
- `heap_structures()` (`rt.rs:3072`) handles shaders that pick structures out of a descriptor heap: it checks every registered heap slot against the game's descriptor records each dispatch (`rt.rs:3086-3092`), and keeps what each slot shows alive.
- `show()` (`rt.rs:2872`) writes a heap slot's view: the newest published TLAS at that address, or the empty one.
- `walks_unbuilt()` (`rt.rs:3187`) handles game shaders that walk the *console's* tree format by hand (nothing builds that format on PC): they are dropped on AMD by default, run (and trace nothing useful) elsewhere.

### 8. Versioning and lifetime (why there is so much bookkeeping)
Command lists can be recorded out of order, cancelled, or submitted twice. Each structure address keeps `Versions` (`rt.rs:1173`): pending recordings per list and the last submitted one, each a `Generation` holding everything it needs (buffer, slab lease, sparse span, position range, held BLASes) (`rt.rs:969`). Lists hold generations until reset, so no memory is unmapped or reused while the GPU may read it. The many tests in `generation_tests` (`rt.rs:1259-1574`) pin these rules.

## File by file
**`crates/larp-gpu/src/rt.rs`** (8272 lines): the whole host ray-tracing layer. Lines 1-97 the design comment; 99-356 set-up, pool sizing, `LARP_RT`; 358-560 the positions pool allocator (`Runs`, `Pool`, `Range`); 562-650 helpers (`make_empty`, `buffer`); 651-855 counters and `Refusal`; 857-1574 structure records, versioning, copy ordering and their unit tests; 1576-2304 the map, live BLAS tables, `structure()` binding; 2313-2354 `drop_unbuilt`; 2356-2488 slabs for prebuilt structures; 2490-2812 the title's structure memory (blocks); 2814-3215 heap slots; 3217-3475 the build hook and scratch; 3477-3748 rehydrate and copy hooks; 3750-4472 input translation (`job`, `describe`, `geometry`, `prebuild`, `fast_trace_flags`, compaction rules and tests); 4474-5340 recording (`record_jobs`); 5342-5552 batching and tests; 5554-5985 compacted sizes, instance arrays, position copies, barrier helpers; 5987-6358 the five HLSL compute shaders; 6360-6982 diagnostics-only checking of traced hits against title memory; 6984-7378 the diagnostics report; 7380-7417 update compatibility; 7419-8272 GPU tests of the decode/positions/triangles shaders (they run on your real GPU if present, poisoning buffers and checking bounds and NaN handling) and CPU-overhaul tests (using a WARP software device).

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `Ready`, `ready`, `make_ready` | `rt.rs:163`, `228`, `251` | One-time set-up: tier check, passes, pool, empty TLAS |
| `off` | `rt.rs:203` | Reads `LARP_RT` |
| `pool_bytes`, `POOL_MB` | `rt.rs:116`, `130` | Positions pool size |
| `Runs` | `rt.rs:394` | First-fit free-range allocator (pool and slabs) |
| `Pool`, `Range`, `allocate` | `rt.rs:431`, `374`, `503` | Position-copy and instance-array ranges in the pool |
| `Structure` | `rt.rs:860` | Layer's record of one host structure |
| `Versions`, `Generation` | `rt.rs:1173`, `969` | Per-address recording history for out-of-order lists |
| `CopyAccess`, `ListAccess`, `copy_plan` | `rt.rs:990`, `1094`, `1075` | Keep copies reading exactly the source they were sized against |
| `Recordings` | `rt.rs:1702` | A list's builds, published on submit, rolled back on drop |
| `live`, `Live`, `LiveCache`, `LiveSlab` | `rt.rs:1989`, `1904`, `1929`, `1812` | Sorted table of all live BLASes for the instance pass, uploaded into CPU-visible VRAM |
| `structure` | `rt.rs:2253` | Bind a TLAS to a translated RT shader dispatch |
| `drop_unbuilt` | `rt.rs:2316` | `LARP_DROP_UNBUILT_RT` |
| `Slab`, `Lease` | `rt.rs:2371`, `2411` | Shared buffers for prebuilt structures |
| `Block`, `block`, `freed`, `placed`, `structure_buffer` | `rt.rs:2509`, `2596`, `2642`, `2753`, `2555` | The game's structure memory as host buffers |
| `show`, `Remake`, `heap_structures` | `rt.rs:2872`, `2917`, `3072` | Descriptor-heap slots that show TLASes |
| `built`, `rehydrated`, `copied`, `prebuild` | `rt.rs:3289`, `3480`, `3521`, `4293` | The four builder entry points |
| `job`, `header`, `describe`, `geometry` | `rt.rs:3752`, `3914`, `3954`, `4358` | Translate the game's descriptions to D3D12 |
| `fast_trace_flags` | `rt.rs:4010` | `LARP_RT_FAST_TRACE` |
| `resolved_build_flags`, `update_compatible` | `rt.rs:4042`, `7383` | Is an update legal, or must it be a full build |
| `record`, `record_jobs`, `publish_builds` | `rt.rs:4555`, `4808`, `4736` | Record all GPU work of one build call |
| `BuildBatch`, `build_barriers` | `rt.rs:5380`, `5911` | When to put UAV barriers between builds |
| `give_sizes`, `size_copied` | `rt.rs:5580`, `1593` | Compacted-size answers to the game |
| `instance_array` | `rt.rs:5711` | One fixed array per TLAS sized for its capacity |
| `write_copies` | `rt.rs:5734` | Position copies (TRIANGLES pass) |
| `DECODE`, `POSITIONS`, `INSTANCES`, `TRIANGLES`, `COPY` | `rt.rs:6087`, `6160`, `6194`, `6257`, `6349` | The layer's HLSL passes |
| `report` (diagnostics) | `rt.rs:7053` | The periodic RT report in launcher.log |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `LARP_RT` | unset = `hardware` (the launcher sets `hardware` explicitly, `launcher/src-tauri/src/process/environment.rs:356`) | `off`: no structures are built; prebuilds answer 256 bytes; compacted-size asks answered 256; every trace binds the **empty TLAS** so rays hit nothing (no RT shadows/occlusion; what the image looks like then depends on the game's shaders, **(unsure)**). Removes all build, decode, instance and position-copy GPU work. Positions pool shrinks to 1 MB. Anything else than `off`/`hardware`/empty logs a warning and uses hardware. Also part of the pipeline-cache key list (`crates/larp-gpu/src/pipeline/manifest.rs:1016`). | `rt.rs:203-219`, once |
| `LARP_RT_FAST_TRACE` | TLAS only | Adds `PREFER_FAST_TRACE` (and removes `PREFER_FAST_BUILD`). Default: top levels only. `all` or `blas`: also bottom levels built without `ALLOW_UPDATE` (static ones) — on NVIDIA these get about 1.47x larger, which made BLAS copies not fit the game's fixed slots and left **holes in RT shadows** (issue #66, comment `rt.rs:4006-4009`). `0` or `off`: never. Applies to prebuild sizes too, so sizes and builds agree. | `rt.rs:4010-4035`, once |
| `LARP_RT_POSITIONS_MB` | 512 | Positions pool size in MiB (1-4095). Reserved, so only used 1 MB chunks take VRAM; too small means copies refused (replacement shaders miss positions for those BLASes) and **instance arrays refused, which removes whole TLASes** (`rt.rs:5012-5016`). If reserved buffers are unavailable the whole size is committed VRAM. | `rt.rs:116-126`, at set-up |
| `LARP_DROP_UNBUILT_RT` | on for AMD, off otherwise | `1/on/true`: a trace of a TLAS not built yet, or a console-format tree walk, is dropped instead of tracing the empty TLAS (AMD hung otherwise, device removed 0x887A0006). `0/off/false`: run them. | `rt.rs:2316-2330` |
| `LARP_RT_WHOLE`, `LARP_WINE_NO_SPARSE` | off / on only for Wine+NVIDIA | Make the pool and structure memory whole buffers (see [[larp-gpu - bvh and sparse (builder hooks and reserved buffers)]]) | `crates/larp-gpu/src/sparse.rs:219-241` |
| `POOL_CHUNK` | 1 MiB | Pool mapping granularity | `rt.rs:134` |
| `BLOCK_CHUNK` | 64 KiB | Structure-memory mapping granularity | `rt.rs:138` |
| `SLAB` / `SLAB_OWN` | 4 MiB / 2 MiB | Prebuilt-structure buffer size and own-buffer threshold | `rt.rs:2362`, `2367` |
| `LIVE_SLAB_MIN` | 2 MiB | CPU-visible VRAM slab for BLAS tables | `rt.rs:1807` |
| `LIVE_SCOPED` | 4 | Per-list BLAS tables kept | `rt.rs:1924` |
| `ASIDE_MOST` | 16 | Retries to avoid streamed memory's range | `rt.rs:2542` |
| `MOST_GEOMETRIES` | 65536 | Geometries per BLAS built | `rt.rs:3901` |
| `MOST_GROUPS` | 65535 | Thread-group cap per dispatch | `rt.rs:5669` |
| per-call caps | 4096 descriptions, 16 post-build asks | Extra descriptions or asks are ignored | `rt.rs:3290`, `3420`, `3491` |
| `KEPT_BUILDS` (diagnostics) | 192 | TLAS builds kept for the hit report | `rt.rs:6424` |

Related switch elsewhere: `LARP_RT_PHASE_BOOST` (thread priority for the RT phase, `apps/larp/src/subrender.rs:2661`), not in this file.

## Log messages
| Message (search for) | Meaning |
|---|---|
| `host ray tracing: the device's ray-tracing tier` | Tier found at start (`rt.rs:265`). |
| `host ray tracing: needs tier 1.1` | GPU too old for DXR 1.1; RT off (`rt.rs:267`). |
| `host ray tracing: off, the title's build, rehydrate and copy calls make no structures` | Set-up failed or tier too low (`rt.rs:236`). |
| `host ray tracing: on, the triangles' positions are copied into a pool` | Normal start, with pool MB (`rt.rs:282`). |
| `host ray tracing: LARP_RT=off, rays trace against an empty TLAS` / `invalid LARP_RT` | The switch (`rt.rs:209`, `214`). |
| `the positions' pool or passes could not be made` | Pool allocation failed; RT off (`rt.rs:275`). |
| `host ray tracing: no buffer` | A buffer allocation failed (out of VRAM?) (`rt.rs:645`). |
| `a program translated with ray queries is dispatched before the host side is ready` | RT dispatches dropped at start-up (`rt.rs:2265`). |
| `a dispatch over structures nothing has built is dropped` | `LARP_DROP_UNBUILT_RT` dropped a dispatch (`rt.rs:2351`). |
| `every structure buffer made met streamed memory's address range` | 17 buffers overlapped streaming's window; none made (`rt.rs:2582`). |
| `no buffer for a block of the title's structure memory` | Block allocation failed; structures there never build (`rt.rs:2605`). |
| `the title frees structure memory at an address that is neither ...` | Unexpected free (first 8) (`rt.rs:2681`). |
| `a structure's host size is larger than the range the title gave it; refused` | **Hole in RT**: a structure did not fit (first 8) (`rt.rs:2774`). |
| `structure buffers made before streamed memory's range was reserved meet it` | Should never happen (`rt.rs:2799`). |
| `a program that picks structures from the view heap is dispatched while no heap slot shows a structure` | (`rt.rs:3127`). |
| `a program with query sites runs with its walks` | A listed program fell back to its non-query translation (`rt.rs:3171`). |
| `a program runs with its walks of the console's structures, which nothing builds` | Such a shader traces nothing useful (`rt.rs:3197`). |
| `a build's scratch is not in memory the card owns; refused` | (`rt.rs:3386`). |
| `post-build information of a type other than the compacted size` | (`rt.rs:3438`). |
| `a structure copy of a mode other than clone and compact` | (`rt.rs:3542`). |
| `a prebuild with a stream description` | (`rt.rs:4310`). |
| `a geometry transform changed in title memory between ...` (diagnostics) | (`rt.rs:4530`). |
| `a pass of ours does not compile` / `has no pipeline` | Set-up failure (`rt.rs:6045`, `6065`). |
| `host ray tracing (tier ...), per frame: builds ...` and the other `  host ray tracing...` lines | The diagnostics report every few seconds (`rt.rs:7053-7378`): builds, updates, TLAS builds, refusals, instance misses, memory, compaction, slab use, sparse mapping. **Look at "refused", "instances naming no host structure", "must be 0" items when RT looks wrong.** |

## Performance
What runs on the GPU each frame because of this file (on top of the game's own tracing shaders):
- **TLAS builds**: at least one per frame (`rt.rs:6415-6420`), with `PREFER_FAST_TRACE` by default. Each TLAS build is preceded by the `INSTANCES` pass (one thread per instance, a binary search over all live BLASes, `rt.rs:6219-6222`) and writes a fresh "instances" buffer.
- **BLAS updates/builds** for anything animated or newly streamed, each followed by a **position copy** dispatch per geometry (36 bytes per triangle written). For skinned characters and vegetation refitted every frame this doubles the triangle traffic of the refit.
- **Decode passes** for console-format indices/positions, re-run on every build or update that uses them (results are only shared within one call, `rt.rs:4652-4657`).
- **Barriers**: a global UAV barrier before decodes (`rt.rs:4843`) or before builds if no pass ran (`rt.rs:5269-5272`), global barriers between conflicting builds when the game's scratch is used (`rt.rs:5916-5918`), and one global after every build batch (`rt.rs:5327`). A global barrier makes the GPU drain all in-flight compute/graphics work; on a GPU-limited card several per frame can cost noticeable idle time (**(unsure)** of the exact cost; measure with `LARP_GPU_TIMING`).
- **Your card has no Resizable BAR (likely).** The live-BLAS table the `INSTANCES` pass binary-searches is meant to sit in CPU-visible video memory (`card_mapped_buffer`, `rt.rs:1865-1867`), which needs D3D12's GPU upload heap (`GPUUploadHeapSupported`, `crates/larp-gpu/src/host.rs:17205-17232`). NVIDIA never enabled Resizable BAR on Turing (RTX 20 series), so on an RTX 2070 this probably falls back to an upload buffer in system memory and every instance's binary search reads it across PCIe **(unsure: check the log for which buffer was made)**. Copying the table into a normal VRAM buffer with one small copy per change would avoid that.
- **Video memory**: host structures were 144-229 MB in two runs (`rt.rs:128-129`); the positions pool's used part (36 B/triangle); slabs; per-call decode, instance and scratch buffers. With ~96% VRAM use on an 8 GB card, everything here competes with textures. Compaction (when the game asks and the size is stable) saves memory.
- **CPU**: host-copy refreshes of vertex/index/instance buffers at every build call (cost lives in `shadow.rs`), the BLAS table rebuild whenever the BLAS set changes (O(number of BLASes), `rt.rs:1989-2059`), map locks (a `RwLock`), and per-call buffer allocations through `crate::heaps`. Rehydrate bursts while driving add CPU and GPU spikes.
- What makes lighting **grainy while turning** is the game's own ray counts and its denoiser/temporal accumulation (and DLSS Ray Reconstruction in your set-up), not this file; this file can only make it worse by *missing* geometry (refusals, instance misses, empty TLAS binds). **(unsure)** whether any of those happen on your PC: run a diagnostics build and read the report.

## Risks, bugs and oddities
1. `OFF_SLOTS` only ever grows under `LARP_RT=off` (`rt.rs:3468`): every compacted-size destination is inserted and never removed. Small leak, only with RT off. Confidence high.
2. `ListAccess::release` panics if the claim is missing (`expect("claimed job")`, `rt.rs:1129`); `Versions` deref and `readers_into` `unwrap` assume non-empty entries (`rt.rs:1253`, `2151`, `3550`). Fine if invariants hold; a panic here would crash the game. Confidence low.
3. A TLAS whose instance count grows past its array capacity gets a new array elsewhere; lists recorded earlier read the old shorter array (counted `X_ARRAYS_MOVED`, "must be 0", `rt.rs:5706-5728`). Could give wrong positions for a frame. Confidence medium that it is rare.
4. A BLAS updated in place whose position copy moved is read through its old copy until the next TLAS build (`rt.rs:5069-5073`): one frame of stale positions. Confidence high (documented).
5. Instances whose BLAS has no host structure get mask 0 (`rt.rs:6233-6238`): silently missing occluders (light leaks) rather than an error. Confidence high.
6. Description counts are capped at 4096 per call and 16 post-build asks; more are silently ignored (`rt.rs:3290`, `3420`). Confidence medium that the game never exceeds them.
7. `LARP_RT_POSITIONS_MB` too small removes entire TLASes, not just positions (`rt.rs:5012-5016`) — the name suggests only positions. Confidence high.
8. `released()` takes the map write lock while the game's pager lock is held (`rt.rs:2220-2240`); render threads waiting on the map read lock can stall during heavy streaming. Confidence low (lock held briefly).
9. Every build call allocates fresh decode, instance and scratch buffers (`rt.rs:4837`, `4920`, `5199`); these come from `crate::heaps` pieces so are usually cheap, but churn adds CPU and fragmentation. Confidence medium.
10. The decode passes re-decode static index buffers on every refit of animated BLASes. Confidence high.

## How it could be improved
1. **Measure first: per-frame RT build cost in release builds.** Add a cheap on-screen/log line with GPU time of the zones `layer: ray-tracing structure builds` and `layer: position copies for the builds` (`rt.rs:5293`, `5736`) plus counts of TLAS builds, BLAS updates and rehydrates. Today that is only in diagnostics builds. **[low-end] [maintainability]** impact high (tells you where the ms go), effort small.
2. **Replace global UAV barriers with scoped ones.** The game's scratch buffer *is* known (its host copy is found in `title_scratch`, `rt.rs:3381`), so `build_barriers` could barrier that resource instead of everything (`rt.rs:5916`); same for the barrier before decodes and after builds. Lets other GPU work keep running. **[low-end]** impact medium, effort small-medium.
3. **Cache decoded packed indices across frames** for BLASes that are refitted every frame (indices do not change during a refit): keep the decoded buffer per (source address, content version) instead of per call (`LastDecode`, `rt.rs:4659`). Saves a dispatch and memory traffic per animated object per frame. **[low-end]** impact low-medium, effort medium.
4. **Skip position copies nobody reads.** Only the six replacement shaders with `positions` in their `.views` read the pool. Track whether any such shader was bound recently and, if not, skip `write_copies` (`rt.rs:5282-5285`); or only copy for BLASes referenced by TLASes bound to those shaders. **[low-end]** impact medium (big with many skinned objects), effort medium.
5. **Optional RT instance culling for weak GPUs.** The `INSTANCES` pass already rewrites masks; a setting could give tiny or very distant instances mask 0 (or drop them from the TLAS), cutting both TLAS build and trace cost. Trades some distant shadow detail. **[low-end] [visual]** impact potentially high, effort medium; needs testing for shadow pop.
6. **Reuse per-call buffers from a ring** (decoded inputs, instance buffers, rehydrate scratch) instead of allocating each call (`rt.rs:4837`, `4920`, `5199`). Fewer allocations, steadier frame times while driving. **[stutter]** impact low-medium, effort medium.
7. **Spread rehydrate bursts.** When many streamed prebuilt BLASes arrive at once, building them all in the same frame spikes the GPU. A budget (N MB of builds per frame) with the TLAS binding the previous version until built would smooth frame times while driving, at the cost of RT objects appearing a few frames late. **[stutter] [low-end]** impact medium, effort large (must keep the game's order rules).
8. **Default `LARP_DROP_UNBUILT_RT` behaviour is fine on NVIDIA**; document `LARP_RT=off` in the launcher as a "max performance, no RT lighting" mode with a clear warning. **[low-end]** impact high for users who prefer fps, effort small.
9. **Rename/clarify `LARP_RT_POSITIONS_MB`** and warn in the log when an instance array is refused (today only counted), because it removes a whole TLAS. **[stability] [maintainability]** impact medium, effort small.
10. **Free `OFF_SLOTS` entries** after the readback copy is answered. **[stability]** impact low, effort small.
11. **Without Resizable BAR, put the live-BLAS table in plain VRAM.** When `card_mapped_buffer` is unavailable (`rt.rs:1865-1867`), upload the table once per change with a `CopyBufferRegion` into a default-heap buffer instead of letting the `INSTANCES` shader read system memory over PCIe every TLAS build. **[low-end]** impact low-medium (depends on instance count), effort small.

## Related
- [[larp-gpu - bvh and sparse (builder hooks and reserved buffers)]]
- [[larp-gpu - shadow (host copies of title memory)]]
- [[larp-gpu - host (submission, flights and the relay)]]
- [[larp-gpu - draw (bind)]]
- [[larp-shader - emit]]
