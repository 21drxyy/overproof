---
crate: larp-gpu
files:
  - crates/larp-gpu/src/host.rs lines 12616-14699 (of 19951)
lines: 2084
tags: [audit, audit/larp-gpu, topic/command-lists, topic/recording, topic/depth, topic/gpu-memory]
aliases: [HostList methods, close_title, close, reset, release, clear, uses, texture use tracking, stated, layouts_submitted, own_use, own_back, queue_barriers, flush_pending_barriers, barrier coalescing, fold_barriers, twin_copy, twin_in, twin_out, LARP_PLANE_RANGES, LARP_TWIN_STRIPS, note_op, marker, DRED markers, defer_copy, defer_fill, defer_refresh, defer_gpu_write, defer_read_back, defer_write, card_constants, card_srv_padded, scratch, scratch_view, scratch_words, budget, indirect budget, WriteBufferImmediate, indirect_scratch, indirect_slot, hold_copy, keep, run_deferred, copy_mapped]
---
# HostList methods: what happens while the game records a command list

**In one paragraph:** Every time the game records a draw, copy, barrier or dispatch, the translation code (`crate::list`, `crate::draw`) calls into the matching `HostList` to note what that command needs: which textures it touches and whether it writes them, which buffer ranges must be refreshed from game memory at submission, which ranges shaders will write (so they get copied back), small constant data in scratch memory, extra copies needed for depth "twins", and so on. This block of `host.rs` is all of those methods, plus closing, resetting and recycling lists, and `run_deferred`, which actually performs a list's saved CPU work at submission time.

## At a glance
| | |
|---|---|
| Job | Track per-list texture uses and layouts; coalesce barriers; depth/twin copies and the plane pass; defer CPU work to submission; hand out scratch, constant and indirect memory; close/reset lists; run the deferred steps |
| Runs on | The game's recording threads (many in parallel, one per list); `run_deferred` on the submitting thread |
| Hot path? | Extremely: `uses`, `hold_copy`, `keep`, `scratch_at`, `defer_refresh` run per draw/bind |
| Depends on | [[larp-gpu - barriers]], [[larp-gpu - resource]], [[larp-gpu - shadow]], [[larp-gpu - query]], [[larp-gpu - cardzones]], [[larp-gpu - copyback]], [[larp-gpu - fillclose]], [[larp-gpu - indirect]], [[larp-gpu - safecopy]], [[larp-gpu - watch]] |
| Used by | [[larp-gpu - list]], [[larp-gpu - draw]], [[larp-gpu - host (Host methods - submit, queue order and crash data)]] |

## How it works

### Closing, resetting, releasing
- `close()` (`host.rs:12712-12715`): `prepare_close` then `close_native`.
- `close_title()` (`host.rs:12721-12735`): for game lists; if `LARP_DEFER_CLOSE` is on, the list did real GPU work, the relay is on and DRED notes are off, it **parks** the list open (`pending_close`, at most 64 lists) so the submitter can append maintenance commands to it; else closes now.
- `prepare_close` (`host.rs:12749-12758`): flush coalesced barriers, close occlusion queries, return the card budget to COMMON, run fills held for the close, move the layer's own textures back to rest.
- `close_native` (`host.rs:12760-12783`): diagnostics timestamps, `Close()`; failure is fatal ("a command recorded into it was invalid").
- `reset()` / `open()` / `release()` / `released()` (`host.rs:12789-12824`): reopen on this thread's allocator; `release` gives allocators back and leaves the list empty and closed (a released list is never executed).
- `clear()` (`host.rs:12858-12929`): new id, `GPU_EMPTY`, and only for dirty fields: clear twin-sync tracker, barrier batches, pending barriers, deferred (and the `held_lately` cache if anything was held), queries, zones, named textures (and `used_lately`), entries, away, twins, pipelines, card reads, RT flags, repeat; return card constant slabs; clear notes; give scratch chunks back to the pool.

### Tracking texture use (`uses`, `stated`, `layouts_submitted`, `layout_of_now`)
- `uses(resource, copy, wanted)` (`host.rs:13082-13154`): called before a command uses a game texture in legacy state `wanted`. Updates GPU-work state (and twin sync tracking; `LARP_TWIN_VERSIONING` keeps unrelated depth/twin pairs synced), checks the lock-free `used_lately` cache to skip repeats, moves the layer's own textures (`own_use`), records textures moved to a write state for copy-back, and in `named` records the last use class, all states seen and whether written. Returns true when the use class changed (the draw code then knows a barrier-relevant change happened).
- `stated(copy, sub, layout, written)` (`host.rs:13199-13206`): a game barrier leaves subresources in `layout`; kept in `entries` and applied at submission by `layouts_submitted` (`host.rs:13211-13218`). `layout_of_now` (`host.rs:13223-13238`) answers "what layout is it in at this point of recording".
- `own_use` / `own_back` (`host.rs:13245-13305`): the layer's own textures (with a resting state) are transitioned as needed and returned before close. On compute lists only compute-legal states are used (issue #206).
- `note_rt_read` / `note_rt_write` (`host.rs:13167-13175`), `texture_writes`, `uses_key`, `last_use` (diagnostics).

### Barrier coalescing and folding
- `queue_barriers` (`host.rs:12955-12967`): back-to-back enhanced barriers with no GPU work between are merged into one `Barrier` call; `flush_pending_barriers` (`host.rs:12972-12989`) records them before any GPU action, query or close.
- `note_gpu_commands` / `note_gpu_work` / `note_gpu_barrier_work` (`host.rs:12949-13008`): move `gpu_work` forward (`work_after_command`, defined later).
- `note_barriers` (`host.rs:13039-13048`): while the list has only barriers, keep a copy of each batch so the list can be **folded**: `fold_barriers` (`host.rs:13058-13065`) returns the batches so `submit` replays them in a prelude instead of executing a whole list.
- `bump_indirect_epoch` / `indirect_epoch` (`host.rs:13071-13079`).

### Depth twins (`twin_copy`, `twin_in`, `twin_out`)
- `twin_copy` (`host.rs:13320-13402`): copies depth to colour twin or back. Skips work when the twin-sync tracker proves the pair is already equal (`GPU_TWIN_SYNCED`). Stencil twins copy whole planes unless `LARP_PLANE_RANGES` is set; with `LARP_TWIN_STRIPS` (single-slice depth, no stencil buffer) a partial copy can extend a known-synced strip. Records `record_twin_copy` between `own_use` transitions of the twin.
- `twin_in` (`host.rs:13407-13417`): when the game moves depth to UNORDERED_ACCESS, the twin gets the depth contents.
- `twin_out` (`host.rs:13427-13463`): when leaving UNORDERED_ACCESS, the twin goes back; for a depth plane twin, the plane pass draws it (outside occlusion queries), which leaves the pass's pipeline state on the list (`pass_state_left`, `host.rs:13469-13471`). On compute lists the plane pass is skipped with a one-time warning.

### Notes and DRED markers
`note_op`, `note_read`, `note` (diagnostics), `note_program` (release), `marker` (`host.rs:13491-13551`): with `LARP_D3D12_DRED` (not `hw`), each draw/dispatch gets a `SetMarker` and the text is kept, so the crash report can say which pipeline was running.

### Repeat, untouched, pipelines
`mark` / `repeat` (`host.rs:13554-13563`) pack `Repeat` flags; `untouched` (`host.rs:13569-13589`) is true when nothing was recorded; `used_pipeline`, `used_pipeline_static` (`host.rs:13593-13605`).

### Deferring CPU work to submission
- `defer_copy` (`host.rs:13618-13625`): a game buffer copy is done at submission through the kernel (`copy_mapped`), which reports a missing page instead of crashing. Comment: 14,042 such ~480-byte copies a frame in one run. Clears `refreshed`.
- `defer_fill` (`host.rs:13800-13809`): fills of upload memory; pieces read from their system copy; may be held for the list close (`fillclose`).
- `defer_refresh` / `defer_refresh_batch` / `defer_exact` / `defer_gpu_write` / `defers_gpu_write` (`host.rs:13829-13890`).
- `defer_read_back`, `defer_write`, `end_at_write`, `ends_at_write`, `defer_texture_backs`, `note_readback`, `readback_writes`, `defer_readback_backs`, `wrote` (`host.rs:13896-13982`).
- `defer`, `defer_host`, `defer_host_read` (`host.rs:14446-14465`).
- `open_behind` / `close_behind` (`host.rs:13907-13921`): the trailing "behind" list for copy-backs.

### Memory a list hands out
- `card_constants` / `card_constants_at` (`host.rs:13640-13681`): copies constant bytes from a host copy **on the GPU** into the list's card slab (256-byte aligned) so a draw does not have to wait for a flight to land (comment: fills waiting for flights cost 52-80 ms a frame in the open world). `card_srv_padded` (`host.rs:13686-13742`) does the same with zero padding up to 64 KiB.
- `copy_on_card` (`host.rs:13748-13780`) and `fill_chunk` (`host.rs:13784-13793`): support for `copy_late`/`fill_late`.
- `upload` (`host.rs:13988-13993`): one upload buffer per call (comment marks it as a shortcut to pool later).
- `scratch`, `scratch_view`, `scratch_words`, `scratch_at` (`host.rs:13997-14076`): bump allocation in pooled chunks (256 KiB first, then 4 MiB; bigger requests get a dedicated buffer). `scratch_words` uses 16-byte alignment to cut scratch use of small table lists up to 16x. Buffers are "lent" without AddRef/Release (that refcount traffic was costly under vkd3d-proton).
- `budget` / `budget_with_notes` / `make_card_budget` / `zero_card_budget` / `card_budget_out` (`host.rs:14087-14240`): the indirect-draw budget words. Preferred in card memory, zeroed in the list with `WriteBufferImmediate` (avoids atomics over PCIe); copied to a mapped buffer only when debug logging needs the statistics.
- `indirect_scratch` / `indirect_slot` (`host.rs:14246-14292`): device-local buffer for clamped indirect arguments, at least 64 KiB, doubling; each clamp gets a fresh place so it never overwrites arguments an earlier execution in the list reads.

### Holding objects alive
`note_open_use`, `take_open_uses` (`host.rs:14297-14321`), `refresh_key`, `hold_copy` (lock-free fast path via `held_lately`, `host.rs:14346-14369`), `keep`, `keep_batch` (one lock for many), `first`, `hold`, `first_use` (`host.rs:14378-14442`).

### `run_deferred` (`host.rs:14470-14697`)
At submission, for each step in order:
- **Copy**: if planned for the card, `copy_on_card` (also into other copies over the destination); else `copy_mapped` through `safecopy` and tell the write-watch journal.
- **Fill**: if planned for the card, refresh the source and queue a card fill; else `copy_mapped`.
- **Refresh**: if planned, close the bytes other copies write and queue card copies; then add to the refresh `Batch`.
- **Exact**: `batch.add_exact`.
- **Run/Host/HostRead**: run the closure; a `Run` ends the write-watch query (title memory changed somewhere).
- **GpuWrite**: flush this copy's pending refresh, then `shadow.writing` (snapshot for copy-back).
Times only copies, fills and runs (a clock read per step was 2.3% of the submitting thread).

## File by file
- **`host.rs` lines 12616-14699**: `Drop for HostList` and the whole `impl HostList` block listed above. Test-only helpers: `land_readbacks_for_test` (`host.rs:13963`), `kept_for_test` (`host.rs:14405`).

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `close_title`, `close_native` | `host.rs:12721`, `host.rs:12760` | Close or park a list |
| `reset`, `release`, `clear` | `host.rs:12789`, `host.rs:12813`, `host.rs:12858` | Recycle a list |
| `uses` | `host.rs:13082` | Per-use texture tracking |
| `stated`, `layouts_submitted`, `layout_of_now` | `host.rs:13199-13238` | Layout tracking |
| `queue_barriers`, `flush_pending_barriers` | `host.rs:12955`, `host.rs:12972` | Barrier coalescing |
| `fold_barriers` | `host.rs:13058` | Barrier-only lists replayed in a prelude |
| `twin_copy`, `twin_in`, `twin_out` | `host.rs:13320-13463` | Depth twins |
| `marker`, `note_program` | `host.rs:13539`, `host.rs:13530` | DRED markers |
| `defer_*` family | `host.rs:13618-14465` | Saved CPU work |
| `card_constants_at`, `card_srv_padded` | `host.rs:13649`, `host.rs:13686` | Constants copied on the GPU |
| `scratch_at` | `host.rs:14033` | Scratch bump allocator |
| `budget_with_notes`, `zero_card_budget` | `host.rs:14091`, `host.rs:14177` | Indirect budget |
| `indirect_scratch`, `indirect_slot` | `host.rs:14246`, `host.rs:14287` | Indirect argument memory |
| `hold_copy`, `keep`, `keep_batch` | `host.rs:14346`, `host.rs:14378`, `host.rs:14391` | Keep objects alive |
| `run_deferred` | `host.rs:14470` | Do saved steps at submission |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `LARP_DEFER_CLOSE` | on | Park game lists open for the submitter | `host.rs:12723` |
| `LARP_PLANE_RANGES` | off (via `opt_flag`) | Allow partial stencil-twin copies | `host.rs:13332` |
| `LARP_TWIN_STRIPS` | off (via `opt_flag`) | Extend synced twin strips for partial copies | `host.rs:13362` |
| `LARP_TWIN_VERSIONING` | see `twin_versioning()` (defined later) | Keep unrelated twin pairs synced on writes | `host.rs:13084` |
| `LARP_ASYNC_COMPUTE` | (read in crate::queues) | Compute lists use compute allocators | `host.rs:12833` |
| Indirect scratch minimum | 64 KiB, doubling | Indirect argument buffer growth | `host.rs:14247-14258` |
| Card SRV padding max | 64 KiB | `card_srv_padded` limit | `host.rs:13694` |

## Log messages
- `depth twin plane pass skipped on a compute command list (said once)` (warn).
- Fatal: `a host command list did not close (...): a command recorded into it was invalid`, `a host command list did not reset`, `a host list of texture copies back did not open`, `the submission's trailing maintenance list did not close`.

## Performance
- The fast paths (`used_lately`, `held_lately`, dirty bits, lent scratch buffers, `keep_batch`) exist because these run tens of thousands of times a frame on the game's threads; contention here directly costs CPU frame time on a 6-core CPU.
- Copying constants on the GPU (`card_constants`) avoids CPU waits for flights but adds small copies plus barriers to the graphics queue (the diagnostics line notes a card copy is three legacy barrier calls and ends an open render pass). On a GPU-limited card each barrier is a small GPU stall.
- `defer_copy` uses the kernel for every copy (~14,000 per frame); a big CPU item in the submitting thread.
- Depth twin copies are whole-subresource copies; the sync tracker avoids repeats.

## Risks, bugs and oddities
- `upload()` makes one upload buffer per call (`host.rs:13986-13993`, marked as a shortcut). If called often, allocation churn and memory spikes. Medium.
- `scratch_view` lends a buffer without a reference; safe only because lists are reset only after submission (documented `host.rs:14004-14011`). A future change resetting a list while a recording call holds it would be a use-after-free. Medium severity, low likelihood.
- Park limit of 64 open lists is global; with heavy multithreaded recording, later lists close eagerly and lose prelude appending. Low.
- `twin_out` silently skips the plane pass on compute lists (only one warning), which could leave depth stale if a game does this on async compute. Low-medium.

## How it could be improved
1. **[low-end]** Pool `upload()` buffers like scratch chunks (the comment already suggests it). Impact low-medium, effort small.
2. **[stutter]** Batch `defer_copy` kernel copies that are adjacent into one call (many 480-byte copies per frame). Impact medium on CPU time, effort medium.
3. **[low-end]** Make `card_constants` group several constant copies per draw batch behind one barrier pair, reducing GPU barrier count on GPU-limited cards. Impact medium, effort medium.
4. **[maintainability]** Replace raw state constants (`0x8`, `0x400`, `COMPUTE_STATES`) with named D3D12 constants shared in one place. Impact low, effort small.

## Related
- [[larp-gpu - host (host list fields, scratch memory and depth twins)]]
- [[larp-gpu - host (submission, flights and the relay)]]
- [[larp-gpu - host (refresh batch, title memory copies and host buffers)]]
- [[larp-gpu - draw]], [[larp-gpu - list]], [[larp-gpu - barriers]]
