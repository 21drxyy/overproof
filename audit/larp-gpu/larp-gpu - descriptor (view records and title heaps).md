---
crate: larp-gpu
files:
  - crates/larp-gpu/src/descriptor.rs (2278 lines)
  - crates/larp-gpu/src/descriptor/setnames.rs (229 lines)
lines: 2507
tags: [audit, audit/larp-gpu, topic/descriptors, topic/views, topic/hot-path]
aliases: [descriptor heap, descriptor heaps, view records, view table, VIEWS table, shapes, placed views, constant buffer views, CBV, SRV, UAV, sampler, CopyDescriptors, copy_simple, record stripes, ring names, setnames, LARP_VIEW_SHAPES, LARP_VIEW_SHAPES_FRAMES, view slot freed, make_waiting]
---
# Descriptors: the title's view records and descriptor heaps

**In one paragraph:** On the console, a "descriptor" is a small block of bytes (32 bytes for a texture or buffer "view", 16 for a "sampler") that tells the GPU where a texture or buffer is and how to read it. The game writes millions of these into "descriptor heaps" (big arrays of descriptors) and often copies them around as raw bytes. A PC GPU cannot read console descriptors, so this file gives the game fake heaps made of plain memory, and writes a tiny **record** into each slot instead of a real descriptor: a tag (`vVIE`), an index and a "generation" number that name the view in a table kept by Overproof. Later, when a draw needs the slot, the PC ("host") descriptor is built from that record (see [[larp-gpu - descriptor host (host view heaps)]] and [[larp-gpu - descriptor stage (staged views)]]). Because records survive being copied as bytes, the game's own byte copies keep working. `setnames.rs` adds a short-lived naming ring for the huge number of per-frame buffer views.

## At a glance
| | |
|---|---|
| Job | Implements the game's descriptor-heap object and every "create view / copy descriptors" device call; encodes each view into a 32-byte record; keeps the table that turns records back into views; tracks which slots need host descriptors |
| Runs on | The game's own threads (view creation, descriptor copies, tens of thousands of calls per frame), the recording threads (reading records at binds), the submit thread (`make_waiting` before each submission) |
| Hot path? | **Yes.** Every view the game creates and every descriptor it copies goes through `record`/`copy_simple`; every bind reads records with `read_record` |
| Depends on | [[larp-gpu - descriptor host (host view heaps)]], [[larp-gpu - descriptor stage (staged views)]], [[larp-gpu - descriptor tables and freed slots (tablefill, slotfree, tableslots)]], `crate::texevents`, `crate::mips`, `crate::resource`, `crate::regions`, `crate::fence`, `crate::draw`, `crate::memory` |
| Used by | The device vtable (create_cbv/srv/uav/sampler, copy, create_heap), `crate::draw`, `crate::slotfree`, `crate::texevents`, `crate::rt`, `crate::poolheap` |

## How it works

### 1. Making a descriptor heap (`create_heap`)
- The game calls the device's CreateDescriptorHeap. `create_heap` (`crates/larp-gpu/src/descriptor.rs:2029`) reads the 16-byte description (kind, count, flags, nodes, `:42`).
- Bytes per slot are fixed by kind: views 32, samplers 16, render-target and depth views 128 (`increment`, `:368-370`). 32 and 16 match the console GPU's (RDNA 2) descriptor sizes so a game that copies descriptors itself moves whole ones (`:4-7`).
- Newer titles pass their own memory for the descriptors right after the description. The code detects this by reading 16 bytes past the description and checking that the size matches exactly (`:2045-2050`). It is marked as a "shortcut": a guess based on the size (`:2046-2049`). If not placed, zeroed memory is allocated, 64-byte aligned (`:2055`).
- CPU and GPU handles are the same plain address (`start`, `:2090-2092`; vtable entries 0x48 and 0x50 both return it, `:2101-2102`).
- If the heap is "shader visible" (shaders can index it) and is a view or sampler heap, its address range is registered in `SHADER_HEAPS` (`:2069-2072`). The host heap (the real PC heap) is **not** made yet: it is made lazily on first draw use because a host heap the size of the title's costs over 100 MB of commit, which the game's boot needs for its page pool (`:85-87`, `Heap::host` `:88-115`). Writes before that are queued in `pending` and replayed when the host heap is made (`:103-105`).

### 2. Registry of shader-visible heaps (lock-free reads)
- `SHADER_HEAPS` is an RwLock'd list of (start, end, heap) (`:156`). Because every recording thread asks it at every descriptor write, a copy is published whole into an atomic pointer `SHADER_HEAPS_READ` on every change (`shader_heaps_change`, `:186-191`) and read with no lock (`shader_slot`, `:194-204`).
- Each published list is leaked on purpose ("stays for the run", `:178-181`, `Box::leak` at `:189`). Only a few heaps are made per run, so the leak is tiny.
- `VIEW_HEAPS` keeps weak references to host view heaps for frame resets (`unmake_reset_views`, `:163-172`).

### 3. Writing a view: the record format
- Device methods: `create_cbv` (`:1754`), `create_srv` (`:1763`), `create_uav` (`:1774`), `create_placed_srv` / `create_placed_uav` (device methods 0x230/0x238, views of memory with no resource object, `:1789`, `:1880`), `create_sampler` (`:1914`), `create_sampler_x` (console sampler, method 0x1e8, `:1921`), render-target/depth views `create_rtv`/`create_dsv` (`:436`, `:458`).
- A view is first described as a `View` enum (`:475-491`): `Constant(address,size)`, `Shader(resource, desc)`, `Unordered(resource, counter, desc)`, `Sampler`, `ConsoleSampler` (27 words), `Placed(unordered, resource desc, view desc)`.
- `words_for` (`:954-997`) turns a view into two 32-bit words. The top 2 bits of the second word say what kind of record it is (`:567-580`):
  - **0 = table entry**: index `i` into the `VIEWS` table plus its generation. Used for views of resource objects and samplers (bounded in number).
  - **CONSTANT (1)**: a constant buffer view stored *whole* in the record: a 47-bit address plus a 15-bit size code (bytes below 16 KiB, else units of 256 up to 4 MiB) (`constant_words`, `:769-781`). No table entry at all.
  - **PLACED (2)**: a placed view stored as a 40-bit address plus a 22-bit "shape number" (the description minus its address) (`placed_words`, `:846-848`).
  - **MIP (3)**: like PLACED but the address bits hold a mip-handle number from `crate::mips` (`mip_words`, `:870-873`).
- Why: the comment at `:525-537` records a real measurement: the game writes about 14,000 constant buffer views a frame, each at a new address. Keeping each as a table entry reached **2,450,139 entries and 1,047 MB after four minutes of play**. Encoding them whole fixed that leak.
- The record is written as `[tag, i, generation]` plus, for 32-byte view slots, five "carried" words (`write_words_in_table`, `:1237-1250`). The carried words are used by [[larp-gpu - descriptor stage (staged views)]] to remember a staging slot, a table entry, or a place in the fed heap, so a later bind needs no lookup (`Record`, `:1683-1697`).
- `record` (`:1206-1210`) writes the record then makes the host slot right away (`mirror(handle, By::Write)`), queueing it if the host heap is not made yet (`with_host_or_pending`, `:208-231`).

### 4. The VIEWS table (views of resource objects)
- `Views` (`:538-550`): a `Vec` of (view, generation), a `BTreeMap<View,u32>` index for de-duplication, a reverse map resource -> entries, a free list, and a FIFO of "ownerless" entries. It is one global `Mutex` (`VIEWS`, `:557`).
- `entry_kept` (`:902-933`) finds or makes an entry. Ownerless entries (constant/placed views that did not fit a compact record) are capped at `ownerless_cap()` = 1,048,576 (`:553-555`); past that the oldest is freed with a new generation (`free_ownerless`, `:935-950`), so old records naming it become "ended".
- When the game releases a resource, `forget` (`:1567-1609`) bumps the generation of every entry naming it (generations stay below the kind bits, `GENERATIONS`, `:577`), pushes the entry on the free list, logs it in `ENDED` (a history of up to 2^18 entries, `:1479-1489`) and tells the staging layer (`stage::forgot`, `retire_released`). Records naming the old generation now resolve to nothing, so a host slot never names whatever the game makes at the same address next (`:517-523`).
- `pool_view_keys` (`:1546-1563`) lists keys about to expire, for `poolheap`.

### 5. Shapes of placed views (lock-free numbering)
- A placed view's "shape" is its descriptions without the address (`Shape`, `:592`; `shape_of`, `:834-842`). Before numbering, padding and unused union words are zeroed so stack garbage from the game does not create duplicate shapes (`normalize_placed_desc`, `:794-831`).
- Up to `SHAPES` = 4,194,304 shapes (`:587`), stored in pages of 1,024 made on demand (`SHAPE_PAGES`, `:597-599`) and found through a lock-free open-addressed hash index of 8,388,608 atomic words (`SHAPE_INDEX`, `:614-615`) with a 9-bit tag per entry to reject collisions cheaply (`:632-662`).
- Each thread first checks its own 2-way cache of 4,096 sets (`SHAPE_NUMBERS`, `:665`, `:690-696`), then the index, and only takes the `VIEWS` lock for a brand-new shape (`shape_number`, `:701-744`). Diagnostics builds count which path answered (`shapes_line`, `:674-681`).

### 6. Ring names for per-frame buffer views (`setnames.rs`)
- Placed **buffer** views in the game's graphics heap often have sizes that change every frame and never recur. Numbering each as a permanent shape would fill the shape table. So, when enabled, a view whose shape is not numbered yet, lies in the graphics heap, and has not recurred enough, is given a temporary **ring name** instead (`descriptor.rs:972-986`).
- The ring (`crates/larp-gpu/src/descriptor/setnames.rs:28-44`): starts at 262,144 slots and doubles up to 1,048,576 (`RING`, `LIMIT`), each slot holds the 31-word view plus a state word with last-used frame, a write flag and a 20-bit epoch. A slot can be reused only after **300 idle frames** (`AGE`, `:40`; check in `Slot::write`, `:61-76`). Reading a slot refreshes its last-used frame (`Slot::read`, `:78-104`), so slots in use are not recycled. A stale record (epoch changed) resolves to no view (`view`, `:162-167`).
- `name` (`:140-158`) tries up to 192 slots from a shared cursor, doubling the ring every 64 failed looks.
- `recurring` (`:194-212`) remembers, per hash bucket (1,048,576 buckets, `SEEN`, `:172-173`), in how many distinct frames a shape was seen. A shape seen in `LARP_VIEW_SHAPES_FRAMES` frames (default 8, range 2-255; `frames_to_number`, `:179-188`) is numbered permanently instead. The comment records that with 2 (an older rule) 15 shapes a frame were being numbered, nearly all one-off views (`:176-178`).
- While the ring is enabled the last shape number (`FRAMED_SHAPE`, `:30`) is reserved as the ring's marker (`descriptor.rs:884`), and `placed_of` / `placed_address` decode ring names back (`:852-865`, `:1667-1681`).

### 7. Copying descriptors (`copy_simple`, `copy`)
- `copy_simple` (`:1928-1955`) copies `count` slots one at a time, each inside a write guard (`writing`), going backwards when ranges overlap like `memmove`. It then calls `mirror` for every destination slot, and tells `crate::tablefill` before and after so persistent tables are kept from draws while rewritten (`will_write` / `written`).
- `copy` (`:1960-2007`) splits the game's scattered ranges into `copy_simple` calls.

### 8. Reading records safely from many threads (striped seqlock)
- A record is several words; a reader that met a half-done write would mix two records. So every write the layer makes bumps a counter in one of 4,096 "stripes" (each on its own 128-byte line, `:1278-1289`) chosen by a hash of the slot address (`stripe`, `:1292-1295`).
- Readers (`read_record` -> `read_striped`, `:1355-1397`) read the stripe word, the record, and the stripe again, and retry if a write was in progress or finished meanwhile. After 64 spins they yield; after 128 they park with `WaitOnAddress` and the last writer wakes them (`wait_for_writer`, `:1331-1343`; wake in `Writing::drop`, `:1300-1310`). The comment explains why: boosted translation threads spinning could otherwise keep a descheduled writer off the CPU for a whole time slice (`:1325-1329`).
- The game's *own* stores into records are not counted; the reader uses one aligned 16-byte load (`read_words`, `:1402-1436`), which AVX CPUs perform whole, so it sees either the old or the new record (`:1270-1277`).

### 9. Texture views that wait for a host texture
- A texture gets its PC copy only when first used. Writing every texture's view at creation would otherwise create every host texture at once (`:1062-1068`). So a slot written with a view of a texture that has no host copy is left null and recorded in `WAITING` (`wait_for`, `:1148-1168`). If more than 64 slots wait for one texture, it is assumed in use and its host copy is made at once (`MOST`, `:1151`).
- `texture_made` (`:1139-1144`) queues textures that got their copy; `make_waiting` (`:1173-1204`), run by the submit thread before each submission, makes the waiting slots, but only if the slot still holds a view of that texture. `stated_late` (`:1094-1096`) handles textures whose fill must go in the *next* submission.

### 10. Freed slots, texture events and helpers
- `view_slot_freeing` / `view_slot_freed` / `view_slot_returning` (`:257-300`) are called around the game's `desc_view_pool_free` (see [[larp-gpu - descriptor tables and freed slots (tablefill, slotfree, tableslots)]]). Returning a slot that still holds a host resource rebuilds it as null so the old memory can go; the comment notes the game releases every render-size target on a settings change and the old targets' memory used to stay (`:285-292`).
- `event_record` (`:1838-1852`) writes records for `crate::texevents` textures under the host heap's slot lock (`apart_from_makings`, `:1860-1878`) so a concurrent making sees both or neither.
- `placed_record` (`:1896-1911`) always remakes the slot after a placed write; without this, a new texture placed where an old one of the same shape was would keep the old copy and turn **black** when the old one was released (`:1904-1909`).
- `structure_view_at` / `structure_address` (`:312-325`) read ray-tracing acceleration-structure views (dimension 11) for `crate::rt`.
- Render-target and depth views are stored as a 112-byte `RtvRecord` (`:379-433`) with tags `vRTV`/`vDSV`, turned into host descriptions when a command uses them; formats are mapped to stand-in formats (`target_format`, `:429`).

## File by file
- **`descriptor.rs`**: everything above: the descriptor-heap COM object (`FUNCTIONS` vtable `:2095-2104`), all view-creation device methods, record encoding (table entries, whole constant/placed/mip records), the `VIEWS` table and its release handling, the shape index, the record stripes, waiting texture slots, and diagnostics counters (`MAKINGS`, `RECORDS`, `views_kept`). Tests (`:1503-1513`, `:2106-2278`): history window math for the ended log; stripe spreading (different heap offsets never share a stripe); parked readers wake only when the last writer finishes; a completion before parking leaves no waiter; event writes keep carried words; normalization keeps address and buffer fields; `pool_view_keys` excludes counters and reused entries; ownerless entries reuse slots with a new generation; and a stress test that concurrent reads never see a torn record.
- **`descriptor/setnames.rs`**: the ring of temporary names for per-frame placed buffer views and the "seen in N frames" counter that decides when a shape is numbered for good. Test: a slot read recently cannot be recycled, recycling changes the epoch and invalidates old names.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `Heap` | `descriptor.rs:61` | The game's descriptor heap object; lazily owns a host heap |
| `Heap::host` | `descriptor.rs:88` | Makes the host heap on first use and replays queued writes |
| `create_heap` | `descriptor.rs:2029` | Device method; allocates or adopts heap memory |
| `View` | `descriptor.rs:475` | A view as the game described it |
| `View::is_buffer` | `descriptor.rs:498` | Buffer-like views get host slots only for draws |
| `words_for` | `descriptor.rs:954` | Encodes a view into the two record words |
| `Views::entry_kept` | `descriptor.rs:902` | Find-or-insert in the global view table |
| `forget` | `descriptor.rs:1567` | Ends all views of a released resource |
| `view_at` / `view` | `descriptor.rs:1613`, `:1654` | Decodes record words back to a `View` (table lookup takes the `VIEWS` lock) |
| `shape_number` | `descriptor.rs:701` | Shape numbering: thread cache, lock-free index, then lock |
| `read_record` / `writing` | `descriptor.rs:1355`, `:1316` | Torn-read-proof record reads and write guards |
| `copy_simple` / `copy` | `descriptor.rs:1928`, `:1960` | CopyDescriptors device methods |
| `make_waiting` | `descriptor.rs:1173` | Makes slots that waited for a texture's host copy (submit thread) |
| `mirror_now`, `remake` | `descriptor.rs:248`, `:306` | Rebuild a host slot from its record |
| `setnames::name` / `view` / `recurring` | `setnames.rs:140`, `:162`, `:194` | Ring naming of per-frame views |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `LARP_VIEW_SHAPES` | on | `0` or `off` disables ring names; all placed views get permanent shape numbers | `setnames.rs:15-20` (once) |
| `LARP_VIEW_SHAPES_FRAMES` | 8 (min 2, max 255) | Frames a per-frame shape must recur in before it is numbered for good | `setnames.rs:179-188` (once) |
| `ownerless_cap()` | 1,048,576 | Max constant/placed table entries before the oldest is evicted | `descriptor.rs:553` |
| `SHAPES` | 4,194,304 | Max permanent shapes | `descriptor.rs:587` |
| `SHAPE_NUMBERS_SETS` | 4,096 sets x 2 ways | Per-thread shape cache | `descriptor.rs:665` |
| `STRIPES` | 4,096 | Record write stripes | `descriptor.rs:1283` |
| `READ_RECORD_YIELD` / `READ_RECORD_SPINS` | 64 / 128 | Reader spin budget before yield / park | `descriptor.rs:1348-1349` |
| `STREAM_HISTORY` (`ENDED_LOG`) | 262,144 | Entries kept in the ended-view log | `descriptor.rs:1489` |
| `MOST` (in `wait_for`) | 64 | Waiting slots that force a texture's host copy | `descriptor.rs:1151` |
| `RING` / starting `LIMIT` | 1,048,576 / 262,144 | Ring name slots | `setnames.rs:33-34` |
| `AGE` | 300 frames | Idle frames before a ring slot is reused | `setnames.rs:40` |
| `SEEN_BITS` | 20 (1,048,576 buckets) | Recurrence counter table | `setnames.rs:172` |

## Log messages
- `descriptor heap: created` (debug, `descriptor.rs:2051`): each heap the game makes, with its description and whether it is in game memory.
- Diagnostics builds only (debug lines in the periodic report): `placed views' shapes numbered per frame...` (`:678`), `texture views made at the title's statements since the start...` (`:1129`), `view records per frame: ... reads read again for a write under way...` (`:1466`). A high "reads read again" means record write contention.

## Performance
- **Global `VIEWS` mutex.** Taken for every new table-entry view (`words_for` -> `entry`, `:996`), every release (`forget`), and **every** decode of a table-entry record (`view_at`, `:1616`), which clones the view. `view_at` is called on the draw path by the host heap's fast path (see [[larp-gpu - descriptor host (host view heaps)]]) and by `make_waiting`. On a 6-core/12-thread CPU with several recording threads this is a shared lock on a hot path.
- Constant buffer views (about 14,000 a frame) and most placed views avoid the lock completely.
- `copy_simple` calls `mirror` per destination slot; each does a linear scan of the shader-visible heap list (a handful) and may take the host heap's slot lock.
- Memory: `SHAPE_INDEX` is a 32 MB static array, `SEEN` 8 MB, both zero pages that Windows only commits when touched. Each thread that names placed views gets a ~1 MB shape cache (`SHAPE_NUMBERS`; estimate from 8,192 entries of roughly 128 bytes). The ring grows to at most about 138 MB of RAM (1,048,576 slots x 132 bytes) only if it doubles all the way. History logs: up to ~4 MB (`ENDED`). With 64 GB RAM none of this matters; it is RAM, not video memory.
- Descriptor heaps the game makes are plain zeroed RAM (`Memory::zeroed`).

## Risks, bugs and oddities
- **Heap placement detection by guess** (`descriptor.rs:2045-2050`): reads 16 bytes past the description pointer and treats them as placement if the size matches. A coincidental match would use garbage as heap memory. Confidence low that it happens; the code itself calls it a shortcut.
- **Silent eviction of ownerless entries** (`:922-927`): past 1,048,576 constant/placed views that did not fit a record, the oldest is ended even if a descriptor still names it; that slot then reads as no view (null, reads zeros). Normally rare because most fit a record, but no release-build log says it happened. Confidence medium that it is silent; low that it happens in normal play.
- **Shape table can fill in long sessions** (`Views::shape`, `:878-894`): once 4,194,303 shapes exist, new placed views fall back to table entries, which then hit the ownerless cap above. No release-build warning. Confidence low-medium (depends on the game's view sizes and `LARP_VIEW_SHAPES` being on).
- **Lock-free heap list can outlive a heap** (`:177-181`, `:200-202`): a record write into a heap being destroyed on another thread could read freed memory. The comment argues the game never does this. Confidence low.
- **Diagnostics builds behave differently**: several fast paths elsewhere are compiled out with `diagnostics`, so timing measured on a diagnostics build is not representative.
- Leaked registry snapshots (`Box::leak`, `:189`): intentional; a few small vectors per run.

## How it could be improved
1. **Make table-entry lookups lock-free** [stutter] [low-end]. Store `VIEWS.list` in append-only pages (like `SHAPE_PAGES`) with an atomic generation per entry, so `view_at` reads with no mutex and no clone. Removes the one global lock still on the draw path. Impact medium, effort medium.
2. **Warn once in release builds when shapes or ownerless entries overflow** [stability] [visual]. A one-line `tracing::warn!` in `Views::shape` when the limit is hit and in `entry_kept` on the first eviction would explain "textures go missing after an hour". Impact low-medium, effort small.
3. **Mirror whole ranges in `copy_simple`** [stutter]. Look up the shader-visible heap once per copy and call the host heap directly for the range instead of `mirror` per slot. Impact low-medium (big copies at streaming time), effort small.
4. **Replace the `BTreeMap<View,u32>` index with a hash map keyed by a precomputed hash** [stutter]. Comparing large `View` enums in a tree costs many word compares under the global lock. Impact low-medium, effort small.
5. **Detect placed heaps by an explicit flag** [stability]. Find the real flag that distinguishes the extended heap description (the code asks for this at `:2048`). Impact low, effort medium (needs reverse engineering).
6. **Consider `LARP_VIEW_SHAPES_FRAMES` tuning** [low-end]. Higher values keep more views on the ring (fewer permanent shapes, less memory, slightly more ring traffic). Test only; the default looks reasonable. Impact low, effort small.

## Related
- [[larp-gpu - descriptor host (host view heaps)]]
- [[larp-gpu - descriptor stage (staged views)]]
- [[larp-gpu - descriptor tables and freed slots (tablefill, slotfree, tableslots)]]
- [[larp-gpu - view helpers (nullviews, formatviews, byteviews, halves)]]
- [[larp-gpu - texevents]] (texture events registry), [[larp-gpu - draw]], [[larp-gpu - resource]], [[larp-gpu - mips]]
