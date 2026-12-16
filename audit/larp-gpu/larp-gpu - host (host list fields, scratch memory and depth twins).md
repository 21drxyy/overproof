---
crate: larp-gpu
files:
  - crates/larp-gpu/src/host.rs lines 2673-4121 (of 19951)
lines: 1449
tags: [audit, audit/larp-gpu, topic/command-lists, topic/gpu-memory, topic/depth, topic/diagnostics]
aliases: [HostList, host command list, list fields, dirty bits, held_lately, used_lately, Named, Repeat, SubmissionTail, LARP_DEFER_CLOSE, pending close, depth twin, depth plane pass, PlanePass, record_plane_pass, record_twin_copy, stencil twin, compile, D3DCompile, DRED, LARP_D3D12_DRED, LARP_GPU_TIMING, LARP_NAME_OBJECTS, object names, scratch chunks, SCRATCH_ON_CARD, Spare, SPARE_MOST, card constants, CARD_CONST_SPARE, ReBAR, GPU upload heap]
---
# Host lists: their fields, scratch memory and the depth-twin passes

**In one paragraph:** Each command list the game records is shadowed by a `HostList`, the PC-side D3D12 list plus everything Overproof must remember about it until it is submitted: which textures it uses, which layouts its barriers leave them in, its scratch memory for small per-draw data, and more. This part of `host.rs` defines that struct and its helper pools. It also contains two special GPU passes for **depth twins**: the Xbox can read and write depth buffers in ways PC D3D12 does not allow, so Overproof keeps a colour "twin" copy of some depth textures and copies or redraws between the twin and the real depth texture when needed. Finally it has the switches for GPU crash reporting (DRED, object names) and the pools that hand out upload memory ("scratch chunks") and small card-memory slabs to lists so they are reused instead of created and destroyed every frame.

## At a glance
| | |
|---|---|
| Job | Define `HostList` and its small helpers; depth-twin copy and draw passes; crash-report switches; scratch and constant-slab pools |
| Runs on | Recording threads (the game's own threads, through `crate::list`) while recording; the submitting thread at submission |
| Hot path? | Yes: `held_lately`, `used_lately`, `mark_fields`, scratch allocation run per draw or per bind |
| Depends on | [[larp-gpu - resource]] (HostTexture, Twin), [[larp-gpu - barriers]], [[larp-gpu - allocators]], [[larp-gpu - cardzones]], [[larp-gpu - query]], [[larp-gpu - shadow]], [[larp-gpu - hostmem]] |
| Used by | [[larp-gpu - host (HostList recording methods)]], [[larp-gpu - host (HostList recording methods)]], [[larp-gpu - list]], [[larp-gpu - draw]], [[larp-gpu - indirect]] |

## How it works

### Lock-free "recently seen" caches
- `HeldSet` / `HeldLately` (`host.rs:2673-2700`): 64 sets of two slots each. A list keeps the pointer of each "copy" (host copy of game memory) it already holds; `contains` checks two atomics with no lock, so a draw that binds the same buffer again skips the `deferred` mutex. `held_lately_set` hashes a pointer with the golden-ratio multiplier to pick a set (`host.rs:2706-2708`).
- `USED_LATELY` (32 places, `host.rs:2703`) with `used_lately_slot` (`host.rs:2711-2713`): a direct-mapped cache of (texture, wanted state) for `HostList::uses`, so repeat draws to the same render targets skip locking `named` and hashing.

### Dirty bits (`DIRTY_*`, `mark_fields`)
Fifteen bits (`host.rs:2717-2731`) mark which mutex-protected fields a recording touched (twin sync, barrier batches, named textures, entries, away, twins, pipelines, card reads, card constants, notes, scratch, card fills, declared, closed, GPU writes). `clear()` and the submission scans only lock the fields that are dirty. `mark_fields` only does the atomic OR when at least one requested bit is missing (`host.rs:2736-2740`).

### The `HostList` struct (`host.rs:2744-2902`)
In plain words, each field:
- `list` / `list7`: the D3D12 list, and the same list as `ID3D12GraphicsCommandList7` for enhanced barriers.
- `compute`: recorded for the compute queue (`LARP_ASYNC_COMPUTE=1`, read elsewhere).
- `deferred`: work saved for submission time (see [[larp-gpu - host (HostList recording methods)]]).
- `held_lately`, `used_lately_copy`, `used_lately_wanted`: the caches above.
- `scratch`: upload memory for data the draws make (expanded vertices, constants).
- `named`: every game texture this list touches, holding a reference so it cannot be freed before the list is reset; also the last use (read or write) for cross-queue ordering.
- `entries`: the layouts the game's barriers leave textures in, applied when the list is submitted.
- `away`: the layer's own textures currently out of their resting state; returned before the list closes.
- `twins`: depth-texture twins the list names.
- `pass_state`: the plane pass left its own heap/pipeline/targets set (the game's state must be set again).
- `uses_changed`, `texture_writes`: counters.
- `behind`: an extra list run after the submission to copy back textures read through readback buffers (`crate::copyback`).
- `leases`: allocator leases for the list and its "behind" list.
- `pipelines`: names of pipelines bound, for slow-submission reports (a `Vec<Arc<str>>`, deduplicated only when printed, to avoid allocation on every pipeline switch).
- `budget`, `card_budget`, `indirect_args`: buffers for clamping indirect draws (`crate::indirect`).
- `card_constants`, `card_reads`: card-memory slabs for constant copies and what they read.
- `rt_read`, `rt_write`: whether the list used ray-tracing structures, for cross-queue ordering.
- `repeat`: `Repeat` bits (below).
- `card_fills`, `card_declared`, `card_closed`: work done on the card instead of the CPU for `fill_late`, `copy_late`, `refresh_late` modes (see [[larp-gpu - host (submission, flights and the relay)]]).
- `id`, `refresh_epoch`, `indirect_epoch`: never-repeating ids for cache validity.
- `gpu_work`: `GPU_EMPTY`, `GPU_BARRIERS`, `GPU_COMMANDS` or `GPU_TWIN_SYNCED` (`host.rs:2961-2964`). Lists with nothing for the GPU are skipped at `ExecuteCommandLists`.
- `synced_twin`, `barrier_batches`, `has_pending_barriers`, `pending_barriers`: barrier coalescing; barrier-only lists can be replayed in a submission prelude instead of executing the list.
- `pending_close`: the game's worker finished recording but left the native list open; only the submitter may close it.
- `dirty`, `_alive` (`Counted`), `queries`, `zones`, `notes`, and diagnostics-only `stamps`, `barrier_marks`.

### `SubmissionTail` (`host.rs:2909-2955`)
The last recording in a submission's final fence group: a game list, a copy-back list, or a prelude (the layer's own small list). `close` closes each kind properly and pushes it to the execution list; a prelude that fails to close is fatal.

### Deferred close (`LARP_DEFER_CLOSE`)
`defer_close()` (`host.rs:2971-2978`) is on unless `LARP_DEFER_CLOSE` is `0/false/off/no`. Game worker threads may leave the native list open for the submitter to close, so the submitter can still append commands. An open list holds its allocator exclusively, so at most `MOST_PENDING_CLOSES` = 64 may be parked (`host.rs:2968-2969`).

### `Repeat` and `Named`
- `Repeat` (`host.rs:2990-3004`): `syncs`: the game recorded a "wait for earlier work" (pipeline sync 0x420) in the list, so it goes behind everything earlier on both queues. `again`: submitted again with no reset, so the host list is not run again and the wait is recorded anew. `worked`: its first submission did other work too.
- `Named` (`host.rs:3007-3025`): per texture: the held reference, the last use state, all states seen since, and whether anything writes it. `WRITE_STATES` (`host.rs:3031`) lists the D3D12 states that mean "written".

### Depth plane pass (`PlanePass`, `record_plane_pass`)
Some depth textures have a 16-bit or 32-bit **colour twin** that shaders write. To put the twin's values back into the real depth buffer, Overproof draws one big triangle per mip and slice whose pixel shader outputs the twin's value as depth, with the depth test set to "always" (`host.rs:3033-3063`, `host.rs:3263-3369`).
- The long comment (`host.rs:3038-3046`) explains a precision trick: a 16-bit twin stores whole steps of 1/65535, and the depth written is step x the float nearest to 1/65535 (`0x37800080`), exactly how the game's tiled lighting computes the depth of the rectangles it later tests with "equal". This keeps the "equal" test working.
- `PlanePass` (`host.rs:3074-3119`) holds a shader-visible heap of 256 views used as a ring (`PLANE_VIEWS`, `host.rs:3069`), and creates one pipeline per (twin kind, depth format) on first use (`PlanePass::pipeline`, `host.rs:3172-3191`; `make`, `host.rs:3193-3253`). Shaders are compiled at run time with `D3DCompile` (`compile`, `host.rs:3123-3167`), shader model 5.1.
- The pass sets heap, root signature, pipeline and topology once, then per mip/slice writes an SRV, sets the DSV (through `Host::dsv`, the cached view path), updates viewport/scissor only when the size changes, and draws 3 vertices (`host.rs:3293-3368`). It counts in `crate::resource::PLANES[0]`.
- It does **not** restore the game's state; `pass_state` records that so the game's state is set again.

### Twin copies (`record_twin_copy`, `host.rs:3377-3499`)
Copies between a depth texture and its twin in either direction. If both have the same format family it is a plain `CopyResource` / `CopyTextureRegion` per subresource. For a **stencil** plane twin it goes through a buffer (`twin.through`): query copy footprints (on the stack for up to 16 subresources, heap otherwise), copy each selected subresource into the buffer, transition, copy out, transition back. The comment at `host.rs:3393-3398` notes a deliberate shortcut: the depth plane's twin is not refreshed from the plane, because in this game nothing writes that plane except the twin's own pass (counted in `PLANES[1]`).

### Crash-report switches
- `dred_on()` (`host.rs:3508-3514`): `LARP_D3D12_DRED` set to anything other than `hw` turns on per-command notes (marker texts), which also disables some barrier folding and list parking elsewhere.
- `dred_hw_on()` (`host.rs:3519-3522`): any value of `LARP_D3D12_DRED` (including `hw`) turns on hardware DRED breadcrumbs and page-fault data only, without markers.
- `names_on()` / `name()` (`host.rs:3600-3622`): name D3D12 objects (for DRED, Aftermath, or `LARP_NAME_OBJECTS`) so crash dumps say which resource a bad address was in.
- Diagnostics-only: `timing()` (`LARP_GPU_TIMING`, `host.rs:3548-3557`), each list run and timed alone; `heap_kind` (`host.rs:3563-3590`) describes which memory a resource lives in.
- Indirect-draw statistics: `MESH_GROUPS`, `BUDGET_SPENT`, `GATHER_ASKED` (diagnostics), `CLAMP_NOTES` (`host.rs:3527-3542`), read one run late from list budget buffers.

### Scratch memory chunks
Small data a list needs at draw time (constants filled at submission, root views not 256-byte aligned, generated rectangles, replay tables) goes in **scratch chunks**:
- First chunk 256 KiB (`SCRATCH_FIRST`), later ones 4 MiB (`SCRATCH_CHUNK`) (`host.rs:3688-3692`). The comment says every list used to take 4 MiB even for a few constants, and before pooling some 57 buffers of 4 MiB were made, zeroed and freed every frame (`host.rs:3838-3844`).
- `scratch_buffer` (`host.rs:3869-3877`) prefers **card memory the CPU can write** (`card_mapped_buffer`, a "GPU upload heap", which needs Resizable BAR) and falls back to normal upload memory. The long comment (`host.rs:3846-3862`) explains why: with vkd3d-proton, once anything is made in a GPU upload heap all later upload buffers land in system RAM and every draw's constants are read over PCIe; asking for GPU-upload memory directly avoids that. Counted in `SCRATCH_ON_CARD`.
- `Chunk` (`host.rs:3657-3664`): buffer, CPU pointer, GPU address, whether it is in card memory.
- `Spare` pool (`host.rs:3881-3930`): returned chunks of both sizes are kept up to `SPARE_MOST` = 64 MiB total, most-recent first; anything beyond is freed after the lock is released (`give_chunks_to`, `host.rs:3969-3992`). `take_chunk` (`host.rs:3933-3958`) reuses or creates, and keeps the `ALIVE` counters.

### Card constant slabs
`CardConstants` (`host.rs:3790-3819`) gives a list small card-memory slabs (256 KiB first, then 1 MiB) for constant copies; they go back to `CARD_CONST_SPARE` (cap 32 MiB) on reset or drop (`return_card_constants`, `host.rs:3774-3785`), so idle lists pin no video memory. Larger requests than 1 MiB fail (`host.rs:3810-3811`). `zeros_copy_source` (`host.rs:3824-3836`) is a shared 64 KiB zero buffer used to pad truncated root views.

### `Counted` (`host.rs:3626-3653`)
Increments `ALIVE[0]` (lists alive) and `LISTS[3]` (never reset) while a list lives.

## File by file
- **`host.rs` lines 2673-4121**: the caches, dirty bits, `HostList` and helper types, plane pass and twin copy, DRED/name switches, indirect statistics, scratch and constant pools. Tests `scratch_pool_tests` (`host.rs:3994-4118`): pools return the most recently given chunk of a size, both sizes share the 64 MiB limit, unsupported sizes never enter the pool or break the counters, slot vectors are reused without regrowing, and rejected chunks are freed only after the pool lock is released.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `HeldSet`, `held_lately_set` | `host.rs:2678`, `host.rs:2706` | Lock-free "already holds this copy" check |
| `mark_fields` | `host.rs:2736` | Dirty-bit set |
| `HostList` | `host.rs:2744` | PC side of one game command list |
| `SubmissionTail` | `host.rs:2909` | Last list in a submission |
| `defer_close` | `host.rs:2971` | `LARP_DEFER_CLOSE` switch |
| `Repeat`, `Named` | `host.rs:2990`, `host.rs:3007` | Per-list repeat flags; per-texture use |
| `PLANE_CORNERS`, `PLANE_STEPS`, `PLANE_FLOATS` | `host.rs:3047-3063` | HLSL of the plane pass |
| `PlanePass`, `record_plane_pass` | `host.rs:3074`, `host.rs:3263` | Draw twin into depth |
| `record_twin_copy` | `host.rs:3377` | Copy depth to/from twin |
| `compile` | `host.rs:3123` | Run-time HLSL compile |
| `dred_on`, `dred_hw_on`, `names_on`, `name` | `host.rs:3508-3622` | Crash-report switches |
| `Chunk`, `Scratch`, `Spare`, `take_chunk`, `give_chunks` | `host.rs:3657-3992` | Scratch memory pool |
| `scratch_buffer` | `host.rs:3869` | Prefer card memory for scratch |
| `CardConstants`, `CardConstPool` | `host.rs:3790`, `host.rs:3709` | Card-memory constant slabs |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `LARP_DEFER_CLOSE` | on | `0/false/off/no` stops workers leaving lists open | `host.rs:2974` |
| `LARP_D3D12_DRED` | unset | Any value: hardware DRED; any value except `hw`: also per-command notes | `host.rs:3511`, `host.rs:3521` |
| `LARP_NAME_OBJECTS` | unset | Name D3D12 objects for external crash dumps | `host.rs:3610` |
| `LARP_GPU_TIMING` | unset | Diagnostics builds: time each list | `host.rs:3550` |
| `MOST_PENDING_CLOSES` | 64 | Lists that may be parked open | `host.rs:2968` |
| `PLANE_VIEWS` | 256 | Ring of views for the plane pass | `host.rs:3069` |
| `SCRATCH_FIRST` / `SCRATCH_CHUNK` | 256 KiB / 4 MiB | Scratch chunk sizes | `host.rs:3688-3692` |
| `SPARE_MOST` | 64 MiB | Spare scratch kept | `host.rs:3695` |
| `CARD_CONST_FIRST` / `FULL` / `SPARE_MOST` | 256 KiB / 1 MiB / 32 MiB | Card constant slabs | `host.rs:3699-3705` |
| `STAMPS` | 4096 | Timestamps per list (diagnostics) | `host.rs:2982` |

## Log messages
- `shaders of ours: one did not compile: ...` (warn): a run-time HLSL compile failed.
- `depth planes: no pipeline to draw one from its twin; such planes stay as they are` (warn): the plane pass cannot be built; depth from twins will be stale (possible visual errors in lighting).

## Performance
- The lock-free caches and dirty bits exist because these paths run per draw; they reduce mutex traffic on the game's recording threads (important on a 6-core CPU).
- The scratch pool means up to 64 MiB of upload/card memory stays reserved while idle. Because scratch prefers **card memory**, on the owner's 8 GB card at about 96% use this 64 MiB, plus up to 32 MiB of constant slabs, competes with textures. On the other hand, constants in card memory are faster for the GPU to read than over PCIe.
- `record_plane_pass` issues one draw per mip per slice; it runs "a handful a frame" per the comment.
- `compile` uses the legacy FXC compiler at run time, once per pipeline kind.

## Risks, bugs and oddities
- `PLANE_VIEWS` is a 256-slot ring with no check that a slot's earlier user has finished running (`host.rs:3065-3069`, `host.rs:3304`). The comment calls it a shortcut. If many depth twins are written in one frame (more than 256 mip-slices in flight), a view could be overwritten while still in use, causing wrong depth. Medium confidence in the risk, low likelihood.
- `record_twin_copy` stencil path assumes the buffer `through` is in COMMON state between copies (`host.rs:3479-3480`); a missed transition elsewhere would be a validation error. Low.
- `record_plane_pass` maps depth formats by raw numbers (44 to 45, 19 to 20) (`host.rs:3278-3282`); readable but fragile. Low.
- `CardConstants::alloc` returns `None` for requests over 1 MiB (`host.rs:3810-3811`); the caller must fall back **(unsure what the fallback is; outside this range)**.
- `LARP_D3D12_DRED` meaning: `=hw` gives hardware DRED only, any other value also turns on notes that change barrier behaviour. Easy to misuse. Low.

## How it could be improved
1. **[low-end] [stutter]** Make `SPARE_MOST` (64 MiB) and `CARD_CONST_SPARE_MOST` (32 MiB) shrink when the video memory budget is nearly full, and release spare chunks first when the card is over budget. On an 8 GB card at 96%, 96 MiB matters. Impact medium, effort small.
2. **[stability]** Tie `PlanePass` ring slots to the submission number (like `retire`) and wait or grow if a slot is reused before its submission finished. Impact low, effort small.
3. **[low-end]** Precompile the three plane-pass shaders at build time instead of `D3DCompile` at run time; avoids a first-use stall and the FXC dependency. Impact low, effort small.
4. **[maintainability]** Replace magic format numbers in `record_plane_pass` with `DXGI_FORMAT_*` names. Impact low, effort small.
5. **[low-end]** Log once whether scratch chunks landed in card memory (`SCRATCH_ON_CARD`) or system RAM, so users can tell whether Resizable BAR is helping. Impact low, effort small.

## Related
- [[larp-gpu - host (core state, copy queue and object lifetimes)]]
- [[larp-gpu - host (HostList recording methods)]]
- [[larp-gpu - host (HostList recording methods)]]
- [[larp-gpu - resource]], [[larp-gpu - barriers]], [[larp-gpu - indirect]]
