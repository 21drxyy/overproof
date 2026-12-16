---
crate: larp-gpu
files:
  - crates/larp-gpu/src/list.rs (3227 lines)
  - crates/larp-gpu/src/list/wait_tests.rs (360 lines)
lines: 3587
tags: [audit, audit/larp-gpu, topic/command-lists, topic/frame-submission, topic/copies, topic/barriers]
aliases: [command lists, command list, ID3D12GraphicsCommandList, command allocator, list methods, ExecuteIndirect, indirect draw dropped, CopyTextureRegion, read back, resolve queries, occlusion query, WaitValue, memory value wait, bottom-of-pipe write, WriteValue, list cut, host list pool, IDLE pool, allocate_upload, DispatchX, DispatchMesh, vtable slots, list table]
---
# Command lists: how the game's draw calls reach the real GPU

**In one paragraph:** On the Xbox, the game builds "command lists" (a command list is a recorded sequence of GPU work: set this shader, bind these textures, draw 3,000 triangles, copy this buffer). It writes most commands as raw packets straight into memory. This file makes the game believe it has a console command list, but every command becomes a function call into VODKA instead (the "put pointer" trick, below). Each call is then turned into the equivalent Windows D3D12 call on a real PC command list (the "host list"). This file is the heart of the per-draw hot path: every draw, every texture bind, every copy, every barrier the game issues passes through here (or through its "thin" twin, [[larp-gpu - list thin (deferred list translators)]], which writes calls down first and translates them on other threads). It also handles the tricky console-only features: waiting on a memory value mid-list, writing a value "at the bottom of the pipe", query results, and copies into memory the game reads back.

## At a glance
| | |
|---|---|
| Job | Implements the console's command allocator and command list COM objects; translates each list method into D3D12 calls on a host command list; cuts lists at cross-queue waits; recycles host lists |
| Runs on | The game's render worker threads (when `LARP_DEFER_LISTS=0`), or VODKA's `larp-list-N` translator threads and the submitting thread (default, deferred mode). Every method runs once per call: thousands of times per frame |
| Hot path? | Yes, the hottest in the layer: every draw, dispatch, state set and copy of every frame |
| Depends on | [[larp-gpu - draw (draw calls, indirect and fixed-function state)]] (`crate::draw::State` does the real draw work), [[larp-gpu - host (submission, flights and the relay)]] (`HostList`), [[larp-gpu - barriers (GPU sync and texture layouts)]], [[larp-gpu - resource]], [[larp-gpu - shadow (host copies of title memory)]], [[larp-gpu - query heaps (occlusion queries)]], [[larp-gpu - signature]], [[larp-gpu - indirect (ExecuteIndirect argument validation)]] |
| Used by | [[larp-gpu - queue and queues (command queues, submission routing)]] (detach, recycle, tables_done), [[larp-gpu - list thin (deferred list translators)]], `crate::rt`, `crate::dlssfg`, `crate::copyback` |

## How it works

### 1. Why every command is a call (the put-pointer trick)
The game's compiled code (inlined from the Xbox SDK) writes GPU packets straight into a list's memory while a "put pointer" is below a "limit"; otherwise it calls the list's method. VODKA keeps the put pointer and all four limits at zero (`put: [u64; 5]`, `crates/larp-gpu/src/list.rs:104`), so every inline check fails and every command is a method call (`crates/larp-gpu/src/list.rs:3-6`). The struct layout is pinned with compile-time asserts: `put` at offset 0x18 and the pipeline shadow ending at 0x560 (`crates/larp-gpu/src/list.rs:170-171`). Newer game builds copy 32 bytes of pipeline state to +0x544..+0x564, so a 1 KB `newer` pad keeps VODKA's own fields clear of whatever the game writes (`crates/larp-gpu/src/list.rs:110-114`).

### 2. Creating allocators and lists
- `create_allocator` boxes an `Allocator` (just a kind) (`crates/larp-gpu/src/list.rs:840-851`). Allocators do nothing; `allocator_reset` returns S_OK (`crates/larp-gpu/src/list.rs:975-977`), because the host list owns its own D3D12 allocators.
- `create_list` (PC style) and `create_list_x` (console style with a `ListDesc` of type, flags, node mask, barrier batch size) both go to `new_list` (`crates/larp-gpu/src/list.rs:854-912`). Lists start open, as in D3D12.
- `new_list` picks how the list is made (`Made`, `crates/larp-gpu/src/list.rs:916-924`): if deferred lists are on (`thin::on()`), the game gets a **Front** list that only writes calls down; otherwise a **Title** list that records directly into a host list made at once (`crates/larp-gpu/src/list.rs:906-911`, `crates/larp-gpu/src/list.rs:934-940`). A third kind, **Back**, is VODKA's own list that a written-down stream is replayed onto (`crates/larp-gpu/src/list.rs:927-929`).
- `boxed` picks one of four method tables (older vs newer game layout, plain vs thin) (`crates/larp-gpu/src/list.rs:949-954`).

### 3. The method table (vtable slot map)
The game calls methods by slot number. `METHODS` (52 entries) and `MORE_METHODS` (9) map slots to functions for the 2020-era layout (`crates/larp-gpu/src/list.rs:3044-3111`). Newer game builds inserted two methods before `ExecuteIndirect`, so every slot from 59 on moves by 2 (`newer_slot`, `crates/larp-gpu/src/list.rs:3120-3122`). Newer-only methods: quad sample mask (142), enhanced barrier groups (146), `allocate_upload` (148) (`crates/larp-gpu/src/list.rs:3134-3138`). Unlisted slots stay "missing" stubs that log once with their caller (`crates/larp-gpu/src/list.rs:9-10`, `crates/larp-gpu/src/list.rs:3140-3158`). Ignored state (root signatures, pixel-shader depth order, shading-rate hints) goes to an empty function (`crates/larp-gpu/src/list.rs:2257`, slots 33, 34, 73, 124).

### 4. Recording state: one owner at a time
Each list holds a `Recorded` (`crates/larp-gpu/src/list.rs:124-138`): upload blocks, the current host list (`HostLease`), the draw state, earlier "parts" (pieces cut at waits), pending waits (`gate`), and flags. While open, only one thread records, so methods take an unlocked exclusive borrow (`recording`, `crates/larp-gpu/src/list.rs:145-148`). Closed-list access (submission, inspection) uses the mutex (`locked_recording`, `crates/larp-gpu/src/list.rs:152-156`). `with_state` / `recording_host` first call `thin::for_external`, which, for a deferred list, waits until everything written down so far is translated and then gives the back list (`crates/larp-gpu/src/list.rs:187-196`, `crates/larp-gpu/src/list.rs:239-246`). That is how any method not written down still works in deferred mode.

### 5. Draw state setters (`mod state`)
Topology, viewports, scissors, blend factor, stencil ref, depth bounds, quad mask, descriptor heaps, root tables, root constants, root views (CBV/SRV/UAV), index and vertex buffers, render targets, draws, dispatches and mesh dispatches all forward to `crate::draw::State` (`crates/larp-gpu/src/list.rs:2261-2536`). Notes:
- `targets` copies up to 8 render-target handles onto the stack; with "one range" the handles are 128 bytes apart (`crates/larp-gpu/src/list.rs:2425-2468`).
- Root SRV/UAV binds look up the size the engine stored for the view (`root_size`, via `crate::rootsize`) (`crates/larp-gpu/src/list.rs:2371-2402`).
- `dispatch_mesh` runs only the x group count; y or z other than 1 is logged once and ignored (`crates/larp-gpu/src/list.rs:2494-2502`).
- `dispatch_mesh_x` with an indirect argument (group count in GPU memory) is **dropped** (logged once) (`crates/larp-gpu/src/list.rs:2506-2521`).
- `DispatchX` follows only flag bit 5 ("x, y, z count threads, not groups") (`crates/larp-gpu/src/list.rs:2063`, `crates/larp-gpu/src/list.rs:2079-2084`).

### 6. Draw and dispatch counters
Draw and dispatch counts go into 16 cache-line-padded shards (128-byte aligned), one picked per thread, so translator threads never fight over one counter (`crates/larp-gpu/src/list.rs:2556-2622`). `take_counts` sums and resets them for the per-frame report (`crates/larp-gpu/src/list.rs:2772-2780`). When card zones timing is on, each draw also notifies `framewaits::happened(Then::Draw)` (`crates/larp-gpu/src/list.rs:2599-2603`, see [[larp-gpu - fences and waits (fence, framewaits, submitahead, submitzones)]]).

### 7. ExecuteIndirect (GPU-driven draws)
`execute_indirect_with` (`crates/larp-gpu/src/list.rs:2625-2709`) reads the command signature's layout. Only signatures with exactly one argument are run: draw (stride 16), indexed draw (20), dispatch (12), mesh dispatch (12) and the console's single-pass dispatch type 105, run as a plain dispatch (`crates/larp-gpu/src/list.rs:2647-2650`, doc `crates/larp-gpu/src/list.rs:2733-2741`). The argument and count buffers are validated by [[larp-gpu - indirect (ExecuteIndirect argument validation)]] (`crate::indirect::records`), then `State::execute_indirect` records it. A zero `max` returns early (`crates/larp-gpu/src/list.rs:2657-2659`). Anything not run is **dropped**: counted in `INDIRECT` and logged once per signature, using a 16-entry thread-local recent cache before the global `SEEN` set to avoid a mutex per call (`crates/larp-gpu/src/list.rs:2683-2708`). Non-dispatch indirect calls also tell the state whether the query they are under ran (`s.queried`, `crates/larp-gpu/src/list.rs:2670-2672`).

### 8. Barriers
- Legacy `ResourceBarrier` (`barrier`, `crates/larp-gpu/src/list.rs:1115-1159`): each barrier is converted by `host_barrier` (`crates/larp-gpu/src/list.rs:1050-1102`). Transitions (type 0) become texture-layout barriers through `crate::barriers::title_transition`; split-barrier "begin only" halves are skipped. Aliasing (1) and UAV (2) barriers are mapped to host resources; a depth texture's UAV barrier goes on its colour "twin". **Any barrier naming a buffer becomes a full UAV barrier on everything** (`crates/larp-gpu/src/list.rs:1131-1137`), because title buffers are host copies, not resources a barrier can name.
- Enhanced barrier groups (newer slot 146) go to `crate::barriers::title_groups` (`crates/larp-gpu/src/list.rs:2923-2939`).
- Pipeline syncs: `sync_cache` records nothing (`crates/larp-gpu/src/list.rs:2192-2198`); `sync_wait` records a global barrier ALL to ALL and counts the list's `syncs` (`crates/larp-gpu/src/list.rs:2202-2216`).

### 9. Copies
- **Buffer to buffer** (`copy_buffer_region`, `crates/larp-gpu/src/list.rs:1316-1333`): title buffers live in title memory. If either side is "memory the GPU owns" (`crate::regions::owned`, the fed heap, or GPU-only "pieces"), or the source is a buffer object, `copy_owned` records a real GPU copy between the host shadow copies (`crates/larp-gpu/src/list.rs:1199-1283`); same-buffer copies bounce through a temporary UAV buffer (`crates/larp-gpu/src/list.rs:1261-1276`). Otherwise the copy is a CPU `memcpy` deferred to submission (`defer_copy`).
- **Resource to resource** (`copy_resource`, `crates/larp-gpu/src/list.rs:1349-1383`): textures with host copies get `CopyResource`; buffers fall back as above. A copy between a "stand-in format" target and real-format texels is skipped (logged once) (`unlike`, `crates/larp-gpu/src/list.rs:1338-1347`).
- **Texture region** (`copy_texture_region`, `crates/larp-gpu/src/list.rs:1402-1544`): texture to texture on the GPU; buffer to texture through an upload buffer filled at submission, or from the owned shadow copy (`owned_footprint_source`, `crates/larp-gpu/src/list.rs:1551-1588`; a 512-byte placement alignment is required, else it bounces through a temporary buffer).
- **Read back** (texture to buffer, `read_back`, `crates/larp-gpu/src/list.rs:1593-1697`): only a texture subresource into a placed footprint at corner (0,0,0). The texels go into a read-back buffer and are copied into title memory after the list runs (`defer_read_back`). The game reads two tiny float targets back every frame (5x1 and 1x1 RGBA32F) (`crates/larp-gpu/src/list.rs:1425-1427`).
- `copy_into_block` serves `crate::copyback`'s readback items and brackets title-managed textures with a COPY_SOURCE layout transition or copy barriers (`crates/larp-gpu/src/list.rs:1705-1768`).
- `CopyMemoryToMemoryX` (`copy_memory`, `crates/larp-gpu/src/list.rs:1961-1978`): GPU copy if owned, else a deferred CPU copy that checks both ranges are committed first.
- `resolve` (MSAA resolve) clips a larger source to the destination with `ResolveSubresourceRegion` (`crates/larp-gpu/src/list.rs:1784-1846`).
- Clears: `clear_rtv` and `clear_dsv` make a fresh host view and call the D3D12 clear (`crates/larp-gpu/src/list.rs:1856-1957`).

### 10. Waits on memory values: cutting a list in pieces
On the console a queue can stop mid-list until a memory word holds a value (how the game syncs its five queues). D3D12 cannot do that inside one list, so `cut` (`crates/larp-gpu/src/list.rs:511-554`) closes the host list so far as a `Part`, starts a fresh host list (from the idle pool, `fresh_list`), replays the draw state onto it (`State::replay`) and moves open queries across (`crate::query::hand_over`/`take_over`). The wait stands before the new part. A wait before any work just joins the gate (`crates/larp-gpu/src/list.rs:523-526`). The address is remembered in `WAITED` (`crates/larp-gpu/src/list.rs:563-576`).

`ValueWait::met` reads the word "through the kernel" (`crate::host::read_into`) so unmapped memory reports false instead of crashing, and deliberately avoids `VirtualQuery`, which took about 8 ms per call on the game's 1.1 GB block and once cost 1.0 to 2.2 s per cutscene frame (`crates/larp-gpu/src/list.rs:2794-2834`). Comparison codes 1 (never) to 8 (always); **an unknown code, or memory that is not mapped, counts as met** (`crates/larp-gpu/src/list.rs:2795-2797`, `crates/larp-gpu/src/list.rs:2851-2864`). 32-bit waits mask the word; 64-bit waits compare all bits (`crates/larp-gpu/src/list.rs:2846-2852`).

### 11. Bottom-of-pipe value writes
`write32`/`write64` (`crates/larp-gpu/src/list.rs:2953-2977`) are writes made "when all earlier work has run". Flag 1 writes the GPU timestamp, flag 2 the system timestamp. If submissions are sent ahead (`crate::host::late()`, on unless `LARP_GPU_TIMING` is set) and a value wait has named that address, `end_at_write` ends the host list there so another queue can wait just behind it (`crates/larp-gpu/src/list.rs:2983-2990`, `crates/larp-gpu/src/list.rs:604-659`). All other writes land in title memory when the submission has run (`defer_write_on`, `crates/larp-gpu/src/list.rs:3023-3038`); without a host GPU they are written at once (`crates/larp-gpu/src/list.rs:3017-3019`).

### 12. Submission: detaching the host side
When the game submits, the queue calls `detach` (no waits) or `detach_parts` (lists with waits) (`crates/larp-gpu/src/list.rs:804-838`, `crates/larp-gpu/src/list.rs:691-757`). Both use `take_recording` (`crates/larp-gpu/src/list.rs:769-796`): the host list (and earlier parts, upload memory, draw state) move into `Detached` objects that live until the GPU has run them, and the game's list gets a closed spare host list for its next reset (`spare_list`). A list submitted twice runs twice (no waits) or once with a logged warning (waits) (`crates/larp-gpu/src/list.rs:700-714`). Setup lists resubmitted without a reset are marked `Repeat { again }` so only their syncs repeat (`crates/larp-gpu/src/list.rs:773-792`).

### 13. Recycling host lists (the IDLE pool)
Making a host list is expensive: in one run "104 host lists made 21.2 ms" a frame (`crates/larp-gpu/src/list.rs:327-336`). So run host lists go back to `IDLE` (split graphics/compute) when the last `HostLease` drops, if the lease's `ran` flag is set (`crates/larp-gpu/src/list.rs:458-487`). Caps: 1,024 lists and 256 MiB of kept upload scratch (`IDLE_MOST`, `crates/larp-gpu/src/list.rs:353`). `IDLE_FULL` skips locking when full (`crates/larp-gpu/src/list.rs:341`). Cleared draw states are kept too, up to 128 (`SPARE_STATES_MOST`, `crates/larp-gpu/src/list.rs:357-369`). `recycle` (called after a submission ran) clears states and marks leases `ran` (`crates/larp-gpu/src/list.rs:416-435`).

### 14. Queries
`begin_query`/`end_query` go to `crate::query` (occlusion queries run on the host) (`crates/larp-gpu/src/list.rs:2088-2105`). `resolve_queries` (`crates/larp-gpu/src/list.rs:2119-2166`) writes host-counted occlusion answers when the heap is one the layer answers; otherwise it writes **plausible fake values**: occlusion 1<<20 (about a million samples, "visible"), binary occlusion 1, timestamp = GPU clock at run time, pipeline statistics 0. So nothing is culled by an unanswered query.

### 15. Upload blocks
`allocate_upload` (newer slot 148) hands the game CPU memory that the GPU reads at the same address (the ray-tracing BVH builder puts instance descriptions there) (`crates/larp-gpu/src/list.rs:2224-2252`). It allocates a fresh zero-filled `Vec` per call, keeps it in the recording until reset, and tells the draw state its range.

### 16. Reset and close
`close` flushes kept state and closes the host list (`crates/larp-gpu/src/list.rs:989-1001`). `reset` clears uploads, parts, gate, pins and flags, resets the host list and draw state, and names the calling thread "title: records lists" for Tracy (`crates/larp-gpu/src/list.rs:1002-1031`).

## File by file
- **`crates/larp-gpu/src/list.rs`** (3227 lines): everything above: the console allocator and list objects, their layout, all list methods, list cutting at waits and writes, detach/recycle for submission, the host-list and draw-state pools, ExecuteIndirect dispatch, queries, copies, barriers, diagnostics counters, the method tables, and thin wrappers into `list::thin` (`crates/larp-gpu/src/list.rs:3168-3224`).
- **`crates/larp-gpu/src/list/wait_tests.rs`** (360 lines): tests for memory-value waits. `fence_wait_releases_the_following_signal_without_a_present` checks a queue wait on a fence releases the later signal (`crates/larp-gpu/src/list/wait_tests.rs:74-95`). `wait32_mask_on_guest_queues` (ignored by default; needs `LARP_DEFER_LISTS=0`, enhanced barriers and two host queues) checks masked 32-bit EQUAL waits on both table layouts, CPU-published values, a 64-bit wait, a cross-queue GPU producer/consumer, and a zero mask (`crates/larp-gpu/src/list/wait_tests.rs:269-327`). `masks_the_observed_word_only` unit-tests `ValueWait` masking (`crates/larp-gpu/src/list/wait_tests.rs:329-360`).

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `List` | `crates/larp-gpu/src/list.rs:98-119` | The console list object the game sees (layout pinned) |
| `Recorded` | `crates/larp-gpu/src/list.rs:124-138` | Per-list recording: host list, draw state, parts, waits, uploads |
| `HostLease` | `crates/larp-gpu/src/list.rs:439-487` | Shared owner of a host list; on drop returns it to `IDLE` if it ran |
| `Made` | `crates/larp-gpu/src/list.rs:916-924` | Title / Front (deferred) / Back list kinds |
| `with_state`, `recording_host` | `crates/larp-gpu/src/list.rs:187`, `:239` | Give a method the host list and draw state (draining deferred work first) |
| `cut`, `end_at_write` | `crates/larp-gpu/src/list.rs:511`, `:604` | Split a list at a memory wait or a waited-for write |
| `ValueWait` | `crates/larp-gpu/src/list.rs:2786-2865` | A wait for a memory word; `met`, `holds_for`, `now` |
| `detach`, `detach_parts` | `crates/larp-gpu/src/list.rs:804`, `:691` | Take submitted lists' host side for the queue |
| `recycle` | `crates/larp-gpu/src/list.rs:416` | After a run: keep draw states, mark host lists reusable |
| `copy_owned` | `crates/larp-gpu/src/list.rs:1199` | GPU-side copy when memory is owned by the GPU |
| `read_back` | `crates/larp-gpu/src/list.rs:1593` | Texture to buffer read back |
| `execute_indirect_with` | `crates/larp-gpu/src/list.rs:2625` | ExecuteIndirect, or a logged drop |
| `resolve_queries` | `crates/larp-gpu/src/list.rs:2119` | Query results, real or plausible |
| `take_counts`, `take_indirect` | `crates/larp-gpu/src/list.rs:2772`, `:2765` | Per-frame draw, dispatch and dropped-indirect counts |
| `METHODS`, `MORE_METHODS`, `NEWER_METHODS`, `list_table` | `crates/larp-gpu/src/list.rs:3044-3158` | The vtable slot map |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `LARP_DEFER_LISTS` | on | Whether lists are "Front" (written down) or "Title" (recorded directly); see the thin note | `crates/larp-gpu/src/list/thin.rs:73` via `thin::on()` at `crates/larp-gpu/src/list.rs:906` |
| `LARP_GPU_TIMING` | unset | When set, `host::late()` is false, so bottom-of-pipe writes never end a host list (`write_value`) | `crates/larp-gpu/src/host.rs:5262`, used `crates/larp-gpu/src/list.rs:2984` |
| `IDLE_MOST` (constant) | 1024 lists, 256 MiB | Most idle host lists and their kept upload memory | `crates/larp-gpu/src/list.rs:353` |
| `SPARE_STATES_MOST` (constant) | 128 | Cleared draw states kept | `crates/larp-gpu/src/list.rs:357` |
| `LIST_COUNTER_SHARDS` (constant) | 16 | Draw/dispatch counter shards | `crates/larp-gpu/src/list.rs:2556` |
| `RECORDING_SHARDS` (constant, diagnostics) | 32 | DispatchX counter shards | `crates/larp-gpu/src/list.rs:1986` |
| `LARP_WRITERS` | off | Mentioned: with `=1`, a root view's binder is noted (diagnostics builds) | comment `crates/larp-gpu/src/list.rs:2369`; see [[larp-gpu - diagnostics helpers (fillclose, vmcalls, writers, made)]] |

## Log messages
- `command lists: made` / `command lists: console command list made` (debug): a list was created.
- `command lists: no host command list` (warn): D3D12 refused a command list; this list records nothing (`crates/larp-gpu/src/list.rs:937`).
- `command lists: a list waits for a memory value` (debug, first 12): shows address, comparison, reference, mask and whether already met (`crates/larp-gpu/src/list.rs:2876-2885`).
- `command lists: a list is cut at a wait for a memory value` (debug, first 4) (`crates/larp-gpu/src/list.rs:540`).
- `command lists: a host list ends at a bottom-of-pipe write a queue may wait for` (debug, first 4) (`crates/larp-gpu/src/list.rs:643`).
- `command lists: no host list for the part after a wait; the wait moves to the part's start (said once)` (warn): out of host lists; sync gets coarser (`crates/larp-gpu/src/list.rs:531`).
- `command lists: no host list for the part after a bottom-of-pipe write; it counts when its list has run (said once)` (warn) (`crates/larp-gpu/src/list.rs:627`).
- `command lists: a list named twice by a submission that waits for memory values runs once (said once)` (warn) (`crates/larp-gpu/src/list.rs:707`).
- `copies: a range reaches outside its buffer` (warn, every time) (`crates/larp-gpu/src/list.rs:1180`).
- `copies: a copy between a stand-in target and title-format texels skipped (said once)` (warn) (`crates/larp-gpu/src/list.rs:1343`).
- `copies: a texture to buffer copy (a read back)` (debug, first 16, every 4096th, and up to 16 failures) (`crates/larp-gpu/src/list.rs:1431-1450`).
- `mesh dispatches: one with y or z groups; only x is run (said once)` and `mesh dispatches: an indirect one dropped (said once)` (warn).
- `indirect execution: dropped (said once per signature)` (warn): a GPU-driven draw or dispatch was skipped; can mean missing geometry or effects (`crates/larp-gpu/src/list.rs:2698-2707`).
- `DispatchX calls per frame by their flags: [...]` (debug, diagnostics builds) (`crates/larp-gpu/src/list.rs:2052-2057`).

## Performance
- **CPU:** every method is a call through a function table plus, in deferred mode, a check `is_front` and a possible wait. The real cost is in `crate::draw::State` (descriptor and pipeline work). Counters are sharded and padded so translator threads do not contend (`crates/larp-gpu/src/list.rs:2553-2591`).
- **Locks on the hot path:** `waited()` takes the global `WAITED` mutex on every `write32`/`write64` when `late()` (`crates/larp-gpu/src/list.rs:580-586`, `:2984`). `IDLE` and `SPARE_STATES` are global mutexes taken per list per submission. `barrier` reuses a thread-local Vec (no allocation per call) (`crates/larp-gpu/src/list.rs:1117-1119`).
- **Allocations:** `allocate_upload` makes a zero-filled heap block per call (`crates/larp-gpu/src/list.rs:2242`). `detach` builds small `Vec`s and a `FastMap` per submission.
- **Host-list pool memory:** up to 1,024 idle host lists, each with two command allocators, and up to 256 MiB of upload scratch kept (`crates/larp-gpu/src/list.rs:337-353`). Upload heaps are normally CPU-side memory the GPU reads over PCIe, not video memory **(unsure: depends on the `HostList` implementation in host.rs)**. Command allocators keep driver memory that grows to the largest list recorded on them.
- **GPU cost that matters on an RTX 2070:** over-synchronization. A barrier naming any buffer becomes a global UAV barrier (`crates/larp-gpu/src/list.rs:1131-1137`) and each `sync_wait` is an ALL-to-ALL global barrier (`crates/larp-gpu/src/list.rs:2211`). Global barriers drain the GPU between passes; on a GPU-limited card this is lost throughput. Each list cut at a wait also splits work into more `ExecuteCommandLists` calls.

## Risks, bugs and oddities
1. **Unknown wait comparison or unmapped memory counts as met** (`crates/larp-gpu/src/list.rs:2795-2797`, `:2825-2832`, `:2862`). A wait could open too early, letting a consumer read half-written data (flicker, wrong frame). Confidence: medium that this can happen, low that it does with this game.
2. **Fake query results** (`crates/larp-gpu/src/list.rs:2147-2165`): timestamps are not measured and occlusion counts for unanswered heaps always say "visible". Any game logic using these (dynamic resolution from GPU timings, occlusion culling) gets wrong inputs: more drawn than needed, or a dynamic-resolution system that never reacts. Confidence: high that values are fake; medium on impact (the comment says the game resolves none of them).
3. **Dropped work:** indirect mesh dispatches (`crates/larp-gpu/src/list.rs:2515-2518`), mesh dispatch y/z (`:2497-2500`), ExecuteIndirect with multi-argument signatures (`:2676-2708`), texture-to-buffer copies at non-zero corners (`:1608-1610`). Missing objects or effects are possible. Confidence: high that they are dropped; impact depends on use.
4. **Full UAV barrier for buffer barriers** (`crates/larp-gpu/src/list.rs:1131-1137`): correct but expensive. Confidence: high.
5. `dispatch_mesh` computes `y * z` with plain `u32` multiply (`crates/larp-gpu/src/list.rs:2497`): overflow panics in debug builds, wraps in release. Confidence: high, impact low.
6. `buffer_range` warns on **every** out-of-range copy with no rate limit (`crates/larp-gpu/src/list.rs:1180`): could spam launcher.log. Confidence: medium.
7. `WAITED` only grows (`crates/larp-gpu/src/list.rs:563-576`). The game uses fixed slots so it stays small. Confidence: medium.
8. The exclusive `recording()` borrow relies on the game never recording one list on two threads (`crates/larp-gpu/src/list.rs:140-148`). That is the D3D12 rule, so it is fine for a well-behaved title. Confidence: low risk.

## How it could be improved
1. **Targeted buffer barriers instead of global UAV barriers.** Track which host shadow buffer a title buffer maps to and emit a buffer barrier on just that resource (`crates/larp-gpu/src/list.rs:1131-1137`). **[low-end] [stutter]** Impact medium (GPU time back on a GPU-limited card), effort large.
2. **Measure real timestamps** for `TIMESTAMP` queries with a host timestamp query heap (`crates/larp-gpu/src/list.rs:2150`). If the game drives dynamic resolution or LOD from GPU time, it could then lower load on an RTX 2070 by itself. **[low-end] [visual]** Impact unknown to medium, effort medium.
3. **Pool `allocate_upload` blocks** per list instead of a zero-filled `Vec` per call (`crates/larp-gpu/src/list.rs:2242`); skip the zero fill since the game writes the block. **[stutter]** Impact low to medium (BVH builds each frame), effort small.
4. **Make the IDLE pool caps adaptive** (for example 256 lists / 64 MiB on 8 GB cards) and report idle bytes in the frame report (`crates/larp-gpu/src/list.rs:353`). **[low-end]** Impact low to medium (memory headroom when video memory is 96% full), effort small.
5. **Rate-limit `copies: a range reaches outside its buffer`** like the other messages. **[maintainability]** Impact low, effort small.
6. **Support indirect mesh dispatches** via ExecuteIndirect with a mesh signature (`crates/larp-gpu/src/list.rs:2515`). **[visual] [pop-in]** Impact unknown, effort medium.
7. **Log the first wait with an unknown comparison code** instead of treating it silently as met. **[stability]** Impact low, effort small.
8. **Replace the `WAITED` mutex with a lock-free set** (fixed small array of addresses) to take a global lock off every bottom-of-pipe write. **[stutter]** Impact low, effort small.

## Related
- [[larp-gpu - list thin (deferred list translators)]]
- [[larp-gpu - queue and queues (command queues, submission routing)]]
- [[larp-gpu - indirect (ExecuteIndirect argument validation)]]
- [[larp-gpu - fences and waits (fence, framewaits, submitahead, submitzones)]]
- [[larp-gpu - draw (draw calls, indirect and fixed-function state)]]
- [[larp-gpu - host (submission, flights and the relay)]]
- [[larp-gpu - barriers (GPU sync and texture layouts)]]
