---
crate: larp
files:
  - apps/larp/src/heap_events.rs (1693 lines)
lines: 1693
tags: [audit, audit/larp, topic/heap-feed, topic/title-hooks, topic/frame-submission, topic/stutter]
aliases: [heap events, heap feed hooks, fed heap, graphics heap, transient pool, frame heap, frameheap_flip, material bind wait, setters_done, view finish, instance map, no frame begun, heapfeed, Event::WriteBack, Event::Flip, Event::TransientKick, Event::Material, Reflex frame_built, CARD_RANGES]
---
# Heap events: telling the GPU copy which parts of the game's graphics memory changed

**In one paragraph:** on the console the CPU and GPU share one memory, so when the game writes draw data (constants, material parameters, draw records, instance lists) the GPU simply sees it. On a PC the GPU has its own video memory, so VODKA keeps one copy of the game's "graphics heap" in video memory (the **fed heap**, see [[larp-gpu - heapfeed]]) and must copy every changed range over before the GPU reads it. Copying everything every frame would be far too slow, so this file **hooks 17 of the game's own functions** that mark "this range is now final" (end of frame, command list kicks, material setters, draw record builders...) and turns each call into a byte range that the feed copies. It also contains one safety fix that is always on: it stops the game's "view finish" job from looping forever when an object is missing from its instance map.

## At a glance
| | |
|---|---|
| Job | Turn the title's own "this memory is written" moments into byte ranges for the fed heap; guard the view-finish job against an endless loop |
| Runs on | The title's own threads: update thread (flip), render/recording threads (kicks, enqueues, material binds), stream/job threads (write-back, draw packets, view finish) |
| Hot path? | **Yes.** The material bind hook runs once per draw; view finish runs per view per frame; announced bytes are copied on the calling thread |
| Depends on | [[larp-gpu - heapfeed]] (`written`, `cards_own`, `transient_pool`, `flipped`), [[larp-game - hooks]] (the build's `HeapEvents` table), [[larp-loader - detour]], [[larp-hle - reflex]] |
| Used by | `apps/larp/src/run.rs:325` (`heap_events(&hash, image.base())`, before the title starts) |

## How it works

### Installation (`heap_events`, `heap_events.rs:1530-1610`)
1. Looks up the hook table for this exact game build by its BLAKE3 hash. If there is none: warn "hook: none for this build (heap events); the graphics heap is not fed" and stop; the heap then keeps per-buffer copies instead (`heap_events.rs:1531-1534`).
2. Stores the table and image base once (`TABLE`, `heap_events.rs:18`, `heap_events.rs:1535`).
3. Places 17 detours (a detour replaces the start of a game function with a jump to ours, keeping the original callable through a "trampoline") in a fixed order: enqueues and discard first, then kicks, flip, write-back, materials, record rebuild, draw packet, view finish (`heap_events.rs:1541-1579`). The original function pointers go into `ORIGINALS` (`heap_events.rs:26-45`).
4. If any detour fails, it warns and stops placing the rest; the feed is not switched on (`heap_events.rs:1583-1593`). The detours already placed only call through, because every hook first checks `heapfeed::on()`.
5. Diagnostics builds also hook the hit-record builder (`heap_events.rs:1597-1607`).
6. Calls `heapfeed::hooked()` (`heap_events.rs:1608`). From then on `heapfeed::on()` is true unless the feed later decides it cannot be used (`crates/larp-gpu/src/heapfeed.rs:222-224`).

### Every hook follows the same pattern
`if !heapfeed::on() { return original(...) }` then work out ranges, call `heapfeed::written(start, len, Event::...)`, and call the original before or after as the comments require. Reading game memory uses `load` (unaligned read) for structure fields and `global` (volatile aligned read) for game globals that other threads may change (`heap_events.rs:56-73`).

### The frame heaps and the flip
- **Write-back** (`written_back`, in place of `xmem_cache_writeback_range`, `heap_events.rs:184-204`): the range is announced (`Event::WriteBack`). If it starts at the current base of one of the heaps the write-back job handles, its end is remembered as that heap's mark (`Marks::job_wrote`, `heap_events.rs:145-147`).
- **Flip** (`flipping`, in place of `frameheap_flip`, `heap_events.rs:210-229`):
  - Always calls `larp_hle::reflex::frame_built()` first, even when the feed is off: this tells NVIDIA Reflex-style frame pacing that the game finished building a frame (`heap_events.rs:213-214`).
  - `flip_ranges` (`heap_events.rs:254-337`): for frame heaps 1 to 3, announces from the write-back job's mark (or the heap base) up to the bottom cursor (`Event::Flip`); collects the buffers of heaps 4 and 5 as **card-owned** ranges (the GPU alone writes them, so they are never overwritten by a copy) in a reused thread-local vector (`CARD_RANGES`, `heap_events.rs:20-23`, `push_card_range` at `heap_events.rs:245-249`); tells the feed the transient pool's range and that a flip happened.
  - Every 300 flips (`FLIPS_PER_LINE`, `heap_events.rs:101`) prints the "what was seen" debug line (`print_seen`, `heap_events.rs:340-356`).

### The transient pool (per-command-list scratch pages)
The game hands each recording context pages from a pool; it writes constants into them with a moving cursor and releases pages when the GPU work is queued.
- `Pool` (`heap_events.rs:111-126`) knows the pool's base, page size and a **mark** per page: the cursor at the page's last kick. It is built lazily the first time the pool exists (`Marks::pool`, `heap_events.rs:157-177`).
- **Kick** (`kicking`, in place of `gctx_kick_q`, `heap_events.rs:725-735`) and **end of phase submit** (`phase_submitting`, `heap_events.rs:739-755`, only when the context's flag says it enqueues): save the context's page state in a thread-local note (`KEEPING`, `KeepNote`, `heap_events.rs:606-634`).
- **Enqueue lists** (`enqueueing_lists`, `heap_events.rs:668-682`), nested inside the kick: reads the kept page (`kept`, `heap_events.rs:561-594`): from the current cursor up to the previous mark (or page end) is final (`Event::TransientKick`), and the mark moves to the cursor. Counts if the cursor fell below the expected "trim" (`kept_at_enqueue`, `heap_events.rs:645-662`). Then `enqueue_pages` (`heap_events.rs:469-493`):
  - every page on the batch's **freed** chains is final: announced whole, or below its mark (`release_page`, `heap_events.rs:496-520`, `Event::TransientRelease`);
  - every page **taken** since the context's previous enqueue that is neither freed nor the kept page is announced whole (`Event::TransientRetired`). The long comment at `heap_events.rs:445-466` explains the real bug this fixes: with the map open, post-processing constants sat on a page the GPU read with stale contents (174 of 299 map frames in one run);
  - the page kept at the previous keep-enqueue, if the context has left it, is announced up to its old cursor.
- **Enqueue batch** (`enqueueing_batch`, `heap_events.rs:686-697`): only the freed pages are final.
- **Discard** (`discarding`, `heap_events.rs:703-720`): pages go back unexecuted; nothing is announced, marks are forgotten.
- **Async compute kick** (`kicking_async`, `heap_events.rs:762-788`): announces the kept page at entry (the batch may be enqueued on another thread before return); after the original, if the cursor fell further on the same page, announces those bytes too and lowers the mark.
- Page walks are bounded: at most the pool's page count, or 65,536 (`WALK_GUARD`, `heap_events.rs:107`) before the pool is known; hitting the bound is counted (`walk_pages`, `heap_events.rs:377-418`).
- `LAST_KEPT` (`heap_events.rs:443`) remembers per context the page and cursor of its last keep-enqueue.

### Materials (shader parameters of objects)
- `instances` (`heap_events.rs:802-824`) reads a material's parameter blocks, handles and texture-index table size.
- **Create** (`material_created`, `heap_events.rs:985-994`): after the original, every block and the table are final (`Event::Material`).
- **Set parameter** (`material_param_set`, `heap_events.rs:1001-1029`) and **copy parameter** (`material_param_copied`, `heap_events.rs:1034-1063`): after the original, the parameter's block is final (copy only for constant parameters).
- **Set texture index** / **rebuild texture indices** (`heap_events.rs:1068-1095`): after the original, the table is final.
- **Bind** (`material_binding`, in place of `gbuf_material_bind_instances_q`, `heap_events.rs:1110-1150`), **once per draw**: before the original, every block (and the table) the bind names whose stamp is still 0 (first bind since written) is announced. After the original: a full memory fence, then if any setter is in flight anywhere (`SETTING`, a lock-free counter, `heap_events.rs:916`), `setters_done` (`heap_events.rs:949-959`) **waits** until no setter of this same material is running. The long comment (`heap_events.rs:877-906`) explains why: a setter on another thread may store a new handle before filling it; if the bind's copy were taken in between, the GPU would read a half-written instance. Each setter registers itself with `Setting` (`heap_events.rs:920-945`) from before its function to after its announcement.

### Other single-purpose hooks
- **Record rebuild** (`record_rebuilt`, `heap_events.rs:1211-1240`): if the set is marked for rebuild at entry, after the original the written 48-byte record is announced (`Event::RecordPool`).
- **Draw packet build** (`drawpacket_built`, `heap_events.rs:1245-1263`): after the original, the item's 92-byte draw record is announced (`Event::WriteBack`).
- **View finish** (`view_finished`, in place of `frameheap_view_finish_fill_items`, `heap_events.rs:1462-1523`): after the original, for each CPU-path entity of the view (consecutive duplicates told once), the per-LOD instance lists of its draw item are announced (`Event::InstanceLists`).

### Always-on safety fix: the view-finish infinite loop (`without_unheld`, `heap_events.rs:1378-1456`)
- The game's finish job looks up each object of a view's list in the frame's instance map with a probe that has no end. An object missing from the map makes it loop forever, so no frame ever begins ("no frame begun" from the stall reporter, then the game's watchdog).
- Before calling the original, it checks every entry with the same hash and probe the game uses (`instance_key`, `heap_events.rs:1300-1321`; `map_holds`, `heap_events.rs:1328-1361`). If all are held, nothing changes. If some are not, it builds a filtered copy of the list, points the game's list globals at it for the duration of the call, and puts the originals back afterwards. Those objects are simply not drawn in that view for that frame.
- Each case is logged (first 32, then at powers of two) with what the map and the object say (`heap_events.rs:1424-1441`).
- This runs **even when the heap feed is off** (`heap_events.rs:1466`), as long as the view-finish hook was placed.

### Diagnostics only
`table_looked` and `hit_record_built` (`heap_events.rs:1152-1206`) report which texture slots material tables name, for `larp_gpu` `tableslots`. A per-frame list of frame-heap buffer names (`FRAME_HEAP_BUFFERS`, `heap_events.rs:234-241`; `heap_events.rs:293-331`) feeds the diagnostic heap comparison (`LARP_HEAP_CHECK=1` in [[larp-gpu - heapfeed]]); it is compiled out of release builds.

## File by file
- **`apps/larp/src/heap_events.rs`**: everything above. Tests (`heap_events.rs:1612-1693`): `card_ranges_filter_null_entries_and_reuse_capacity` checks null buffers and zero sizes are dropped and the per-flip scratch vector never grows over 10,000 flips; `benchmark_card_range_scratch_reuse` (ignored, manual) compares a fresh vector per flip against the reused one over 1,000,000 flips.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `TABLE` | `heap_events.rs:18` | Build's hook table and image base |
| `ORIGINALS` + row constants | `heap_events.rs:26-45` | Original function pointers |
| `SEEN` + constants | `heap_events.rs:86-98` | Counters of things the design says should not happen |
| `Pool`, `Marks`, `MARKS` | `heap_events.rs:111-178` | Transient pages' marks and frame heaps' write-back ends |
| `written_back` | `heap_events.rs:184-204` | Write-back hook |
| `flipping`, `flip_ranges` | `heap_events.rs:210-337` | End-of-frame hook |
| `walk_freed`, `walk_pages`, `release_freed`, `release_page` | `heap_events.rs:365-520` | Page chain walks |
| `enqueue_pages` | `heap_events.rs:469-493` | Final pages at an enqueue |
| `PageState`, `page_state`, `trimmed`, `kept` | `heap_events.rs:523-594` | Context's current page |
| `Keeping`, `KEEPING`, `KeepNote`, `kept_at_enqueue` | `heap_events.rs:599-662` | Kick-to-enqueue hand-off on one thread |
| `enqueueing_lists`, `enqueueing_batch`, `discarding`, `kicking`, `phase_submitting`, `kicking_async` | `heap_events.rs:668-788` | Queue hooks |
| `Instances`, `block_written`, `table_written`, `material_written` | `heap_events.rs:791-981` | Material ranges |
| `Setters`, `SETTING`, `Setting`, `setters_done` | `heap_events.rs:907-959` | Bind waits for an in-flight setter |
| `material_*` hooks | `heap_events.rs:985-1150` | Material hooks |
| `record_rebuilt`, `drawpacket_built` | `heap_events.rs:1211-1263` | Record and draw packet hooks |
| `view_item`, `instance_key`, `map_holds`, `without_unheld`, `view_finished` | `heap_events.rs:1272-1523` | View finish and the endless-loop guard |
| `heap_events` | `heap_events.rs:1530-1610` | Installer |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| (none read in this file) | | The feed's own switches (`LARP_HEAP_CHECK`, `LARP_HEAP_DIRECT`) are in [[larp-gpu - heapfeed]] | |
| `FLIPS_PER_LINE` | 300 | Debug "seen" line rate | `heap_events.rs:101` |
| `WALK_GUARD` | 65,536 | Bound for page and list walks | `heap_events.rs:107` |
| `CARD_RANGES` capacity | 3 | Initial per-flip scratch | `heap_events.rs:22` |

## Log messages
- `hook: none for this build (heap events); the graphics heap is not fed` (warn): unknown game build; heap buffers use per-buffer copies instead.
- `hook: <name> at title+0x… not placed: <error>; the hooks after it are not placed and the graphics heap is not fed (heap events)` (warn).
- `hook: <name> at title+0x… (heap events)` (debug) per hook; `hook: heap events: all 17 hooks in; …` (debug) when done.
- `heap events: since the start: page walks stopped at the pool's length N, pages or cursors outside the pool N, marks of a page's earlier lifetime N; bytes below the trimmed cursor at the nested enqueue: kicks N, ends of phase N; transient bytes allocated inside an async kick N; material binds ended while a material setter ran N, waiting for a setter of the bound material N` (debug, every 300 flips). Non-zero numbers in the first groups mean the game's behaviour differs from what the code assumes. The last number counts **how often a draw had to wait** for another thread.
- `view finish: the frame's instance map does not hold the object of entry I of view V's N (object …, pool …, key …, entity …, has an item: …); held under pool …: …; map … groups, … entries; left out so the finish job does not turn for ever (case K)` (warn): an object was hidden for one frame to avoid a hang.
- Diagnostics: `hook: the hit records' builder at title+0x… (material tables' slots)`.

## Performance
- **Per draw:** `material_binding` does a few loads per named block, one `SeqCst` fence (on x86 a locked instruction, tens of cycles), and one atomic load (`heap_events.rs:1145-1148`). Cheap. But when another thread is setting the same material, **the draw thread blocks** on a condition variable until that setter finishes (`heap_events.rs:956-958`). If the setter thread is descheduled, that is a frame-time spike on the recording thread.
- **Bytes copied:** every `heapfeed::written` copies the range from game memory into upload memory immediately on the caller's thread, and queues a GPU copy (`crates/larp-gpu/src/heapfeed.rs:9-15`). CPU cost and PCIe traffic scale with how much the game announces per frame. On a GPU-limited RTX 2070 the extra copy-queue work competes a little with rendering; on the CPU side it lands on the game's own threads.
- **Allocations:** `enqueue_pages` allocates a `Vec` of freed pages on every enqueue (`heap_events.rs:471`) and uses `Vec::contains` per taken page (quadratic in small numbers). `without_unheld` allocates only when a missing object is found. The per-flip card range list was already changed to reuse memory (`CARD_RANGES`).
- **Locks:** `MARKS.heaps` mutex per write-back and per flip; `LAST_KEPT` mutex per keep-enqueue; `SETTERS` mutex per setter and only for binds while setters are in flight.
- **View finish guard:** one hash probe per list entry per view per frame, always (`heap_events.rs:1411`). With thousands of entries this is measurable CPU work on the game's job thread, but it is what prevents a hard hang.

## Risks, bugs and oddities
- **Bind waits can stall draws** (`setters_done`, `heap_events.rs:949-959`). Correctness requires it, but there is no timeout and no measurement of wait time, only a count. Confidence medium that it causes visible hitches; unknown how often.
- **Partial install leaves some hooks active but inert** (`heap_events.rs:1586-1591`): fine for the feed, but `view_finished`'s endless-loop guard is the **last** hook in the list, so any earlier failure also loses that guard. Confidence high.
- **The view-finish guard drops objects for a frame** (intended); a persistent missing object will flicker or stay invisible in that view. Confidence high that this is the behaviour.
- `without_unheld` swaps the game's list pointer and count globals during the call and restores them afterwards (`heap_events.rs:1447-1453`). Safe only if no other thread reads that list meanwhile, which the comment asserts. Confidence medium.
- `LAST_KEPT` never removes contexts that close without a final keep-enqueue (`heap_events.rs:443`, removed only at `heap_events.rs:650`). Bounded by the number of contexts; negligible. Confidence medium.
- `print_seen` is `tracing::debug!`: in release builds with info logging, these counters are never visible to users. Confidence high.
- All layouts come from the per-build table; a wrong offset reads wrong memory. The walk guards limit damage. Confidence high that this depends entirely on table accuracy.

## How it could be improved
1. **[stutter]** Measure how long `setters_done` waits (max and total per 300 flips) and print it in the "seen" line; if waits are common, spin briefly before blocking or have the bind copy only after the setter publishes. Impact medium, effort small.
2. **[stutter] [low-end]** Coalesce adjacent `heapfeed::written` ranges per thread per frame before copying, to cut per-call overhead and copy-queue commands. Impact medium, effort medium.
3. **[stability]** Place the `view_finish` detour first (or independently) so the endless-loop guard survives a failure of an unrelated hook. Impact medium, effort small.
4. **[low-end]** Replace the per-enqueue `freed` `Vec` with a reused thread-local or `SmallVec` (as done for `CARD_RANGES`). Impact low, effort small.
5. **[stability]** Promote the "seen" line to info when any of the "should not happen" counters becomes non-zero, so user logs show layout mismatches. Impact low, effort small.
6. **[visual]** When the view-finish guard drops the same object many frames in a row, log it at info with the entity so the underlying instance-map bug can be found. Impact low, effort small.

## Related
- [[larp-gpu - heapfeed]]
- [[larp-game - hooks]]
- [[larp - hooks]]
- [[larp - copyback and pieces (GPU-written textures and streamed buffers)]]
- [[larp - mips (mip streaming replacements)]]
