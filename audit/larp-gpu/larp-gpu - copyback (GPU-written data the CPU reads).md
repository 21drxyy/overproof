---
crate: larp-gpu
files:
  - crates/larp-gpu/src/copyback.rs (387 lines)
  - crates/larp-gpu/src/copyback/buffers.rs (800 lines)
  - crates/larp-gpu/src/copyback/readbacks.rs (959 lines)
  - crates/larp-gpu/src/copyback/readbacks/tests.rs (386 lines)
lines: 2532
tags: [audit, audit/larp-gpu, topic/readback, topic/water, topic/exposure, topic/submission]
aliases: [copy back, readback buffers, read Map, texture read lock, water query readback, ocean region map, exposure readback, trail map, readback items, studio shot, capture target, readback objects, readback rings, gbuf_readback_create, gbuf_readback_try_lock, vfx triangle collection, land readbacks, CPU reads GPU output]
---
# Copying GPU results back for the CPU (water, exposure, trail map, readback rings)

**In one paragraph:** Some things the GPU computes are read by the game's CPU code: water heights and ocean region maps (so boats and swimming know the waves), the exposure value targets (auto-exposure), the trail map's byte grids, a 1k block, screenshots and "studio shots", and the game's **readback rings** (small buffers like the vfx triangle collection). On the console the CPU just reads the same memory. On a PC the GPU's results live in video memory, so this module records a **copy behind each submission** that wrote such data into a CPU-readable buffer. Textures get their own readback buffer that the game reads directly (the game's pointer is redirected to it). Readback buffer objects are copied back and **landed** into game memory after the submission has run. Nothing ever waits: the game itself reads results 1 to 3 frames late, as on the console, so there is no stall.

## At a glance
| | |
|---|---|
| Job | Record copies of GPU-written textures/buffers into readback memory behind submissions; answer read Maps with the readback buffer; land readback-object data in game memory; detect CPU writes to readback objects |
| Runs on | Submission thread (`behind`, `host.rs:11824`), the thread that lands finished submissions (`readbacks::land`, `host.rs:7880`), game threads at Map/lock/unlock |
| Hot path? | Per submission when such data was written; small. No waits on the CPU (reported "waits for no copy (0 ms)") |
| Depends on | [[larp-gpu - host (submission and presents)]] (`SubmissionTail`, `read_back_buffer`, `retire`, `finished`, `write_mapped`), [[larp-gpu - barriers]] (`bracket`, `record_textures`), [[larp-gpu - resource (heaps, resources, host textures)]], [[larp-gpu - shadow]], [[larp-gpu - list]] (`copy_into_block`), [[larp-gpu - watch]] (`our_write`) |
| Used by | [[larp-gpu - resource (heaps, resources, host textures)]] (`map` → `copyback::mapped`, `resource.rs:3399`; `buffers::forget`, `resource.rs:2656`), [[larp-gpu - host (submission and presents)]], [[larp-gpu - wcheap]] (readback object creation), front end (`texture_buffer`, `item_block`, `item_copy`, `item_free`, water hooks) |

## How it works

### 1. Textures read through a readback buffer (`buffers.rs`)
- One **readback buffer** (`Kept`, `buffers.rs:183-198`) per texture the GPU writes and the CPU reads: a committed buffer in the readback heap, mapped for its whole life, zeroed until its first copy (`Block::make`, `buffers.rs:126-169`). It is its own committed resource (not a piece of a shared heap) so a reader of a released buffer faults instead of reading someone else's data (`buffers.rs:121-125`).
- The game reaches it two ways (`buffers.rs:5-29`):
  - **By address**: the front end replaces the water functions (`tex_rtgt_cpu_view_init_q`, `tex_water_query_readback_step_q`, `tex_water_uav_target_create_cpu_view_q`) so they ask `texture_buffer(resource, case)` (`buffers.rs:294-305`).
  - **By a read Map**: `copyback::mapped` (`copyback.rs:149-207`) is called from the resource's `Map` (`resource.rs:3398-3403`). It reads the game's lock structure to find the lock mode (`lock_mode`, `copyback.rs:114-130`: lock+0x30 texture, +0x20 resource, +0x3C mode). Mode 1 (read) of a texture the host writes → the Map returns the readback buffer's address. Write locks, title-filled textures, nonzero subresource offsets and refusals keep title memory.
- Made on first ask (`make_kept`, `buffers.rs:307-422`): refuses depth, multisampled, handle-backed textures; only **subresource 0** is copied (more is said once, `buffers.rs:327-338`); checks that the console's plain layout row pitch equals the copy's 256-aligned pitch, else readers find texels at wrong places (said once, `buffers.rs:363-381`). A host copy made before the ask is copied once behind the next submission (`first`, `buffers.rs:407-409`).
- `written(runs)` (`buffers.rs:458-483`): textures the submission's lists moved into a write state, plus owed first copies. `will_copy` is a non-consuming check (`buffers.rs:446-453`).
- Readback **items** (capture target, studio shot): a buffer at the item's row pitch, its copy recorded in the game's own list at `gctx_copy_from_texture_memory_q` (`item_block`, `item_copy`, `item_free`, `buffers.rs:569-635`).
- Released with the texture (`forget`, `buffers.rs:425-440`) or item, once no submission copies into it (`host::retire`, `buffers.rs:176-180`).

### 2. Recording behind a submission (`copyback.rs`)
`behind(host, runs, number, moved, tail)` (`copyback.rs:220-277`), after the runs' layouts are applied:
1. Collect texture work (`buffers::written`) and readback-object copies (`readbacks::copies`).
2. Open a "tail" list behind the last list of the submission (`open_behind`).
3. Barrier each texture into copy-source layout and back (`barriers::bracket`, `copyback.rs:254-263`); record `CopyTextureRegion` of subresource 0 into each buffer (`buffers::record`, `buffers.rs:488-507`); record readback-object `CopyBufferRegion`s after a UAV barrier (`readbacks::record`, `readbacks.rs:532-547`).
4. Note frames sent, defer counting/landing until the submission has run (`copyback.rs:272-276`, `ran`, `copyback.rs:281-285`).
If no tail list could be opened, the copies are owed to the next submission (`buffers::not_recorded`, `buffers.rs:520-528`).

### 3. Readback objects (`readbacks.rs`)
- Buffers created with the readback mark and a GPU-write bind (members of `gbuf_readback_create` rings) are taken as the GPU's from creation (`created`, `readbacks.rs:329-383`): one card buffer, never refreshed, compared or snapshotted.
- The ranges each list declares written (`Writes`, joined and sorted, `readbacks.rs:416-433`) are copied behind the submission into a readback buffer (up to 4 reused per object, `MOST`, `readbacks.rs:158-177`) and **landed** after it runs: `land` maps the buffer and writes each range into game memory as the layer's own write (`watch::our_write`, `write_mapped`) (`readbacks.rs:594-650`).
- A **seqlock + hash** (`seq`, `hash`, `begin_land`/`finish_land`/`finish_upload`/`compare_seqlocked`, `readbacks.rs:179-222`) records what the layer last left in game memory.
- The game's read lock (`gbuf_readback_try_lock`, 2-3 frames after the write, no fence) waits for nothing: `locked` counts whether the newest copy had landed (`readbacks.rs:663-705`).
- At a lock's **close**, title memory is hashed and compared with what the layer last left; a difference is a **CPU write** (the vfx triangle collection's seed records) and the whole member is sent up to the card before the next submission (`closing`, `readbacks.rs:710-733`, via `shadow::readback_written`).
- Diagnostics `check`/`verify` (`readbacks.rs:742-816`): every 8 frames, with nothing in the air, a compare-only copy checks that the card's bytes equal title memory.

## File by file
- **`copyback.rs`** (387): design comment; `writes()` (which host states write a texture, `copyback.rs:64-67`); Map counters; `lock_mode`, `mapped`; `behind`, `ran`; diagnostics water read checks (`check` module, `copyback.rs:289-342`: `read_buffer`, `read_views`, `read_water` for water sets A and B); `report`.
- **`copyback/buffers.rs`** (800): texture readback buffers, item blocks, counts, the diagnostics read judge (`judge_read`, `buffers.rs:644-665`: a read before any copy ran, or with a copy two frames old still in the air), report, and one unit test (`readback_includes_owed_copies_and_only_buffered_writes`, `buffers.rs:789-799`).
- **`copyback/readbacks.rs`** (959): readback objects, copies, landing, lock handling, diagnostics check/verify, report, and an inline test of the seqlock (`readbacks.rs:44-80`).
- **`copyback/readbacks/tests.rs`** (386): an `#[ignore]` hardware test (needs a real D3D12 GPU with enhanced barriers, `tests.rs:266`). It simulates a guest coherent-heap object, records GPU writes in one or two lists, runs `behind`, waits for the GPU, lands, and checks bytes and counters: disjoint writes in one list, across two lists, overlapping/adjacent writes, the diagnostics full-object compare, and delivery after the guest address was released and reused (the old copy must not land, counted `GONE`).

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `behind` | `copyback.rs:220` | Records all copy-backs behind a submission |
| `mapped` | `copyback.rs:149` | Answers a read Map with the readback buffer |
| `buffers::texture_buffer` | `buffers.rs:294` | Readback buffer address for a texture |
| `buffers::item_block` / `item_copy` / `item_free` | `buffers.rs:569` / `609` / `628` | Readback items |
| `buffers::card_written` | `buffers.rs:550` | Is this texture one the card writes |
| `readbacks::created` / `released` | `readbacks.rs:329` / `401` | Readback object lifetime |
| `readbacks::copies` / `record` / `land` | `readbacks.rs:467` / `532` / `594` | Copy and land |
| `readbacks::locked` / `closing` | `readbacks.rs:663` / `710` | Game lock handling, CPU-write detection |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `MOST` (readback buffers kept per object) | 4 | Reused per object; more are made per submission and dropped | `readbacks.rs:159` |
| `VERIFY_EVERY` | 8 frames | Diagnostics compare-only copies | `readbacks.rs:755` |
None from the environment.

## Log messages
- `readback buffers: none could be made for a texture the card writes and the CPU reads (said once)` (warn, `buffers.rs:152`).
- `a texture the card writes and the CPU reads has more than one subresource: its first alone is copied` (warn once per case, `buffers.rs:331-337`).
- `... is not in the plain layout with rows at its buffer's pitch ... its readers find texels elsewhere than the console's` (warn once per case, `buffers.rs:372-380`): possible wrong water/exposure data.
- `a readback item's row pitch is not one the host's copy can write ...` (warn, `buffers.rs:593`); `a readback item's copy into its block was not recorded` (warn, `buffers.rs:621`).
- `readback buffers: made for a texture the card writes and the CPU reads` (debug, `buffers.rs:413-420`).
- `a read Map of a texture the card writes adds an offset to its answer: answered with title memory ...` and `... has no readback buffer: answered with title memory ...` (warn once, `copyback.rs:181-186`, `198-203`).
- `a readback object: the GPU's, copied back behind its writers` (debug, `readbacks.rs:377-382`).
- `a readback object's read-back buffer could not be mapped: not written` (warn once, `readbacks.rs:620`).
- `readback objects: a lock that may write on one ...` (debug once, `readbacks.rs:668-672`).
- Diagnostics: `texture Maps per frame: ...`, `readback buffers ...`, `copies back of readback objects ...`, `readback objects' locks per frame ...`, `readback objects checked ...`, and the two `readback objects checked: ...` messages (`readbacks.rs:771`, `811`).

## Performance
- **No CPU waits** anywhere (by design, `copyback.rs:18-23`).
- GPU: one small copy per written texture/object per submission. Readback textures are small (water fields, exposure).
- `closing` hashes the whole readback object with blake3 at **every** lock close in every build (`readbacks.rs:712`); objects are small (the vfx collection is 8 KB, `readbacks.rs:21-22`).
- `land` re-reads title memory to hash it unless the copy covered the whole object (`readbacks.rs:632-643`).
- When more than 4 readback buffers per object are in flight, a new readback buffer is created per submission and not kept (`readbacks.rs:158-177`): allocation churn.
- Memory: one readback buffer per read texture for its life, in system RAM.

## Risks, bugs and oddities
1. **Only subresource 0 is copied** (medium). A read-mapped texture with mips/slices gets other subresources wrong (`buffers.rs:327-338`). Said once.
2. **Pitch premise** (medium). If the console's layout pitch differs from the host's 256-aligned pitch, readers read the wrong texels (water heights wrong → boats/swimming off) (`buffers.rs:365-381`).
3. **Data 1-3 frames old** (by design). Matches the console's own lag.
4. **Readback buffer churn past 4 in flight** (low) (`readbacks.rs:173-176`).
5. **Race on double creation** handled: a second thread's buffer is retired (`buffers.rs:397-403`).
6. In `make_kept`, the `before` host copy is cloned twice (`buffers.rs:320-321`); harmless.

## How it could be improved
1. **Copy all subresources** (or the ones the game's lock asks for) for read-mapped textures. **[visual]** Impact: low-medium. Effort: small.
2. **Re-layout on pitch mismatch**: when the console pitch differs, copy into a buffer at the console's pitch (copy with a custom footprint, or a tiny compute pass). **[visual]** Impact: medium where it happens (check the log). Effort: medium.
3. **Keep a small ring per object** sized to frames in flight instead of a fixed 4 with churn. **[stutter]** Impact: low. Effort: small.
4. **Skip the close-time hash when no write lock mode was used** (read locks cannot write). **[low-end]** Impact: low. Effort: small.

## Related
- [[larp-gpu - resource (heaps, resources, host textures)]]
- [[larp-gpu - bufobj (uploaded buffer objects)]]
- [[larp-gpu - wcheap]]
- [[larp-gpu - shadow]]
- [[larp-gpu - host (submission and presents)]]
- [[larp-gpu - barriers]]
