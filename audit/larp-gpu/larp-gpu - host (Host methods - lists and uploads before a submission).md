---
crate: larp-gpu
files:
  - crates/larp-gpu/src/host.rs lines 8099-9670 (of 19951)
lines: 1572
tags: [audit, audit/larp-gpu, topic/frame-submission, topic/uploads, topic/textures, topic/command-lists]
aliases: [new_list, make_list, HostList creation, own_pair, small_list, small_send, readback_up_send, heap_send, heap_scatter_send, copy_list, copy_send, signal_copies, behind_copies, pieces_send, texture_send, texture_drain, mips_send, mip uploads, object_send, video planes, card_sent, card_ready, make_card_work, make_card_inflight, flush_prelude_sends, record_prelude, flush_prelude, format_casting, relaxed format casting, depth_bounds, device10, texture streaming uploads]
---
# Host methods (part 1): making lists and the uploads sent ahead of a submission

**In one paragraph:** Before the game's own command lists for a submission can run on the GPU, Overproof has to get a lot of data in place: changed buffer bytes, new texture data the game streamed in (this is what fixes **pop-in**: textures and mip levels arrive here), video frames uploaded into textures, the descriptor heap, sparse "tile" mappings. This first block of `impl Host` creates host command lists and contains every "send ahead" helper: small layer-owned lists that copy those uploads in, each placed on the right queue (graphics or the dedicated copy queue) and ordered so the game's lists see the new data. It also sets up the GPU compare machinery for card-memory copies and has a few one-time feature queries.

## At a glance
| | |
|---|---|
| Job | Create host lists; record "prelude" work; send uploads (buffer objects, taken buffers, readback objects, fed heap, pieces, streamed textures and mips, video planes) before a submission; copy-queue signalling and waits; card clock signals; build the card-compare pipeline |
| Runs on | Submitting thread, under the submission lock (called from `Host::submit`); `new_list` on recording threads |
| Hot path? | Yes, every submission. `mips_send` / `texture_drain` scale with how much texture data streams in (driving fast = more) |
| Depends on | [[larp-gpu - texevents]], [[larp-gpu - mips]], [[larp-gpu - detile_gpu]], [[larp-gpu - heapfeed]], [[larp-gpu - pieces]], [[larp-gpu - sparse]], [[larp-gpu - poolheap]], [[larp-gpu - shadow]], [[larp-gpu - barriers]], [[larp-gpu - residency]], [[larp-gpu - cardzones]], [[larp-gpu - descriptor]] |
| Used by | [[larp-gpu - host (Host methods - submit, queue order and crash data)]] |

## How it works

### One-time feature queries
- `mesh_shaders()` (`host.rs:8102-8109`): logs `host device: mesh shaders`.
- `format_casting()` (`host.rs:8116-8136`): `D3D12_OPTIONS12.RelaxedFormatCastingSupported` and `ID3D12Device10`, used by `crate::formatviews` to view a texture in a format outside its family.
- `device10()` (`host.rs:8140-8143`), `depth_bounds()` (`host.rs:8146-8164`, logs `host device: depth bounds test`).

### Making host lists
- `new_list`, `new_list_for(compute)`, `new_closed_list_for(compute)` (`host.rs:8168-8184`) all go through `counted_list` (`host.rs:8187-8206`), which counts `LISTS[0]` and (diagnostics) private memory growth.
- `make_list` (`host.rs:8260-8324`) creates the D3D12 list either open on a thread allocator lease or closed, casts to `ID3D12GraphicsCommandList7`, and builds a `HostList` with every field empty (see [[larp-gpu - host (host list fields, scratch memory and depth twins)]]).
- `own_pair` (`host.rs:8212-8233`): a private allocator + closed list for the card-copy lists and the relay's fetch.
- `closed_list(kind)` / `copy_back_list` (`host.rs:8239-8256`).
- `small_list` / `small_list_for(compute)` (`host.rs:8370-8400`): reuses a list from `SMALL_LISTS` whose submission has finished (returning its old lease outside the lock), else makes one, and opens it on this thread's allocator.

### The card clock's signal (`card_clock`, `card_sent`)
`card_clock()` (`host.rs:8327-8364`) lazily creates the `CardClock` and its 4 threads (`larp-card-clock-<queue>` and `...-held`). `card_sent(queue)` (`host.rs:9472-9490`) is called after every send: it signals the clock fence and ends the queue's idle stretch, adding to "nothing of ours queued" if both were idle. This is the only cost the card clock adds to the hot path: a mutex and a `Signal` per send.

### Prelude work (`flush_prelude`, `open_prelude`, `record_prelude`)
"Prelude" work is layer maintenance that must run between the game's lists: re-recorded waits (`PreludeWork::Sync`), folded game barriers (`TitleBarriers`) and fills done on the card (`Fills`).
- `flush_prelude` (`host.rs:8404-8428`): if there is an open game list at the tail of the group, the work is **appended to that list** (saving a separate list); otherwise a small list is opened (`open_prelude`, `host.rs:8430-8437`).
- `record_prelude` (`host.rs:8439-8499`): records each piece. For fills: orders UAV inputs, `CopyBufferRegion` from the host copy into scratch, then one transition per scratch chunk to a read state. On compute lists it uses a read state without `INDEX_BUFFER`/`PIXEL_SHADER_RESOURCE` (issue #206: those states are invalid on compute lists).

### Small sends ahead of a submission
Each of these records a small layer list, closes it, then either executes it at once on the graphics queue ("ahead") or, with coalescing (`LARP_COALESCE_SENDS`, see [[larp-gpu - host (relay thread, landing and settling)]]), pushes it into `PreludeSends` to be prepended to the submission's single `ExecuteCommandLists`. Each keeps its list until the submission finishes (`keep_small`) and retires its upload buffers.
- **`small_send`** (`host.rs:8527-8564`): bytes of buffer objects and "taken" buffers of the write-combined heap go to the **copy queue** (`CopyClass::Object`/`Taken`), after flushing alias-pool tile mappings (`crate::poolheap::send`). Every later host submission goes behind these copies. The long comment (`host.rs:8507-8526`) explains why that ordering is safe (the game itself guarantees no in-flight list depends on the old bytes).
- **`readback_up_send`** (`host.rs:8566-8637`): readback objects' bytes stay on the **graphics** queue (behind compute flights via `graphics_send`); when coalesced, an explicit transition back to `COMMON` is added because there is no submit boundary to decay states.
- **`heap_send`** (`host.rs:8642-8658`): drains the fed descriptor heap through `crate::heapfeed::send`; tries `heap_scatter_send` first, otherwise records copies on the copy queue, waiting for an earlier scatter if needed to keep last-writer-wins.
- **`heap_scatter_send`** (`host.rs:8663-8797`): only with `LARP_HEAP_SCATTER` and 64 or more copies, all to one heap buffer, 4-byte aligned and under 4 GiB. Builds scatter entries in 16 KiB chunks grouped by source, writes them to a mapped buffer, and dispatches the scatter compute shader (max 65,535 groups per dispatch) on the graphics queue between UAV transitions; when coalesced adds an aliasing barrier because later lists may read the heap through a typed alias.
- **`copy_list`, `copy_send`, `signal_copies`, `behind_copies`** (`host.rs:8802-8885`): the copy queue's lists, sends, a single fence signal per preparation, and making a host queue `Wait` for the copy fence (only when not already waited and not yet reached; counted in `COPY_WAITS`).
- **`pieces_send`** (`host.rs:8899-8916`): geometry "pieces" (chunks of reserved buffers) go on the copy queue after their tile mappings (`crate::sparse::send`), behind the tiles fence.
- **`texture_send`** (`host.rs:8929-8962`): mips first (`mips_send`), then the texture-event drain, then descriptor slots due to be rebuilt (`mirror_now`), and finally slots that showed released textures are nulled once no list can read them (lingering).
- **`texture_drain`** (`host.rs:8965-9062`): one list: transition textures to `COPY_DEST`, `CopyTextureRegion` every upload, transition to shader-read; mark each texture sent at this submission; retire each upload arena buffer once (issue larpcity/larp#5399); remake slots (`LARP_FILLED_LEVELS` slots whose first level with data changed).
- **`mips_send`** (`host.rs:9078-9362`): the streaming mip uploads and GPU-detiled uploads (`crate::detile_gpu`). It resolves each op's texture once (`mip_texture_slot`, avoiding re-hashing; issue larpcity #4404), then groups ops into **waves**: consecutive ops whose textures stay in compatible states share one barrier batch; a conflicting state forces a flush. GPU detile scratch writes may run ahead within a wave (`crate::detile_gpu::record_wave`). Finally every texture returns to its resting state, handles are published as sent only after `ExecuteCommandLists` (also when coalesced), arenas are retired once (`dedup_buffers_by_key`), and every slot showing an updated handle is remade.
- **`object_send`** (`host.rs:9370-9466`): uploads into game texture objects (video planes) with an enhanced-barrier bracket; when coalesced, an explicit global barrier COPY to ALL makes later lists in the batch see the copies.

### Card-memory copies set-up (`card_ready`, `make_card_work`, `make_card_inflight`)
- `card_ready()` (`host.rs:9495-9507`): once; if the compare shader cannot be built, card-memory copies are turned off with a warning.
- `make_card_work` (`host.rs:9509-9576`): compiles `CARD_COMPARE_WIDE`, makes a 1 MiB readback "differs" buffer (262,144 pieces, so 16 GB of declared ranges per submission), root signature, pipeline, and one sync, one check and one fetch list.
- `make_card_inflight` (`host.rs:9580-9649`): compiles `CARD_FETCH`, makes the ticket table and the 64 MiB slots buffer in readback memory, zeroes the counter.
- `flush_prelude_sends` (`host.rs:9654-9669`): executes coalesced helper lists now (needed when `card_before` must submit in queue order).

## File by file
- **`host.rs` lines 8099-9670**: the first part of `impl Host`: feature queries, list creation, card clock signal, small lists, preludes, and every pre-submission send (`small_send`, `readback_up_send`, `heap_send`, `heap_scatter_send`, copy queue helpers, `pieces_send`, `texture_send`, `texture_drain`, `mips_send`, `object_send`), and card-compare setup. No tests in this range.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `format_casting`, `depth_bounds`, `device10` | `host.rs:8116-8164` | Feature queries |
| `new_list`, `make_list` | `host.rs:8168`, `host.rs:8260` | Create a HostList |
| `own_pair`, `small_list_for` | `host.rs:8212`, `host.rs:8374` | Layer-owned lists |
| `card_clock`, `card_sent` | `host.rs:8327`, `host.rs:9472` | Card clock |
| `flush_prelude`, `record_prelude` | `host.rs:8404`, `host.rs:8439` | Maintenance between game lists |
| `small_send`, `readback_up_send` | `host.rs:8527`, `host.rs:8566` | Buffer bytes up |
| `heap_send`, `heap_scatter_send` | `host.rs:8642`, `host.rs:8663` | Fed heap up |
| `copy_send`, `signal_copies`, `behind_copies` | `host.rs:8834-8885` | Copy queue |
| `pieces_send` | `host.rs:8899` | Geometry pieces up |
| `texture_send`, `texture_drain`, `mips_send` | `host.rs:8929`, `host.rs:8965`, `host.rs:9078` | Streamed textures and mips |
| `object_send` | `host.rs:9370` | Video planes into texture objects |
| `card_ready`, `make_card_work`, `make_card_inflight` | `host.rs:9495-9649` | Compare/fetch set-up |
| `flush_prelude_sends` | `host.rs:9654` | Send coalesced helpers now |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `LARP_HEAP_SCATTER` | off | Enables `heap_scatter_send` (64+ copies) | via `heap_scatter_on`, `host.rs:8670` |
| `LARP_COALESCE_SENDS` | on | Helper lists prepended to the submission | via `coalesce_sends` |
| `LARP_FILLED_LEVELS` | (read elsewhere) | Mentioned: slots remade when a texture's first filled level changes | `host.rs:9058` |
| Scatter chunk | 16 KiB | Max bytes per scatter entry | `host.rs:8688` |
| Compare results | 1 MiB | 262,144 pieces per submission | `host.rs:9548` |

## Log messages
- `host device: mesh shaders`, `host device: depth bounds test` (info).
- `copies in the card's memory: no allocator and list` (warn); `copies in the card's memory: off; the compare pass could not be made` (warn); `card compare: its shader did not compile: ...` (warn).
- `card copies' pieces: flagged ones are fetched inside their flights` (debug, with slot count) / `... no fetch inside flights; they are fetched after their flight lands` (warn).
- `host lists: no list of our own`, `submissions: a list sent ahead of one did not open`, `copy queue: no list` (warn).
- `card's clock: no thread; its idle times stay 0` (warn).
- Fatal: `no host list for the submission prelude`, `readback objects' bytes could not be sent up`, `heap scatter could not be sent on the graphics queue`, `the texture events' uploads could not be sent`, `the mip handles' copies could not be sent`, `the texture events' uploads into texture objects could not be sent`, `the copy queue's fence could not be signalled`, `a host queue could not be told to wait for the copy queue`.

## Performance
- Texture and mip uploads run on the **graphics queue** inside the submission (not the copy queue). On a GPU-limited card that means streaming competes with drawing for GPU time, but it is ordered correctly and needs no extra cross-queue waits. Coalescing removes extra `ExecuteCommandLists` calls.
- `mips_send` batches barriers by waves; fewer barrier batches = less GPU idle between copies.
- `behind_copies` makes the graphics queue wait for the copy queue when it has not caught up; the `copy_line` log ("of them N it had not reached") shows how often that stalls.
- On the owner's SATA SSD, streaming bursts while driving produce big `mips_send` lists; the CPU side (descriptor remakes for every slot showing an updated handle, `host.rs:9357-9361`) grows with texture count.

## Risks, bugs and oddities
- `readback_up_send` and others call `fail` on any recording error: a single bad upload ends the run. Intended (a missing upload would corrupt rendering), but harsh. Low.
- `heap_scatter_send` requires all copies to target one buffer; otherwise silently uses copies. Fine.
- `make_card_inflight` compiles with no error blob, so a compile failure logs only the HRESULT (`host.rs:9588-9600`). Low.
- `texture_send` nulls lingering slots last; if a game keeps many released textures alive in slots, memory is held until all lists that could read them finish. Expected.

## How it could be improved
1. **[pop-in] [low-end]** Move texture/mip uploads (`texture_drain`, `mips_send` copies) to the **copy queue** where states allow, with a fence wait only before the first list that samples them. On a GPU-bound RTX 2070 the DMA engine is idle while the graphics engine is saturated; this would let streaming overlap with drawing and reduce pop-in while driving. Impact high, effort large (state handling on copy queues is restricted to COMMON).
2. **[pop-in]** Prioritize mip uploads by on-screen need (lowest mips first, nearest objects first) with a per-frame byte budget so a burst does not delay a frame; current order is queue order. Impact medium, effort medium.
3. **[stutter]** Remaking every descriptor slot that shows an updated handle (`host.rs:9357-9361`) can be many slots in a streaming burst; batch or defer those not used by this frame. Impact medium, effort medium.
4. **[maintainability]** The five sends repeat the same "record, close, execute or coalesce, card_sent or layer_prepend, keep_small" pattern; one helper would remove ~150 lines and the risk of a missed step. Impact low, effort small.

## Related
- [[larp-gpu - host (Host methods - submit, queue order and crash data)]]
- [[larp-gpu - host (core state, copy queue and object lifetimes)]]
- [[larp-gpu - host (card-memory copies, compare and fetch)]]
- [[larp-gpu - mips]], [[larp-gpu - texevents]], [[larp-gpu - heapfeed]]
