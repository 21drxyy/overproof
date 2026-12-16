---
crate: larp-gpu
files:
  - crates/larp-gpu/src/mips.rs (4458 lines)
  - crates/larp-gpu/src/mips/allocation_tests.rs (578 lines)
  - crates/larp-gpu/src/mips/read_tests.rs (110 lines)
  - crates/larp-gpu/src/mips/volume_tests.rs (265 lines)
lines: 5411
tags: [audit, audit/larp-gpu, topic/texture-streaming, topic/pop-in, topic/vram, topic/threads]
aliases: [mip handles, mips.rs, streamed mip levels, kept textures, kept mip cache, texture cache, loaded handles, hand_out, set_levels, read_into, landed, LARP_MIPS_READ_POOL, LARP_KEPT_MIPS_MB, LARP_KEPT_CHECK, larp-mips-textures, larp-detile, larp-mips-burst, made early, premises, mip handles premises]
---
# Mip handles: streamed mip levels held on the card, and the kept-texture cache

**In one paragraph:** On the console, the game streams a texture's finer levels into a range of its own memory and points the GPU at that memory. Overproof replaces those streaming functions: instead of a memory range the game gets a **handle** (a number with bit 62 set), the bytes the game reads from disk land in a private buffer, are detiled (reordered for a PC GPU) and copied into a real Direct3D 12 texture, and the game's texture views of that handle are turned into views of that texture. This file also owns the **kept-texture cache** (complete textures kept on the card after the game lets them go, so driving back past something does not re-read it from disk) and **loaded handles** (textures that arrive whole with a streamed resource). It is the core of how streamed textures reach your GPU, and of how fast finer levels appear (pop-in).

## At a glance
| | |
|---|---|
| Job | Hand out mip handles, receive disk reads into private buffers, detile them, queue uploads and card copies, publish the new texture; keep finished textures for reuse; serve loaded textures and CPU readers |
| Runs on | Game stream-tick thread (changes, under the game's `g_tex_mip_lock`, `crates/larp-gpu/src/mips.rs:21-23`); storage workers (bytes landing, CPU detile); `larp-mips-textures-N` (2 on your PC); `larp-detile-N` (2); `larp-mips-burst` (up to 3); submission thread (drain, once per submission) |
| Hot path? | Yes. Thousands of views and hundreds of changes a second while driving; detile and texture creation are the expensive parts |
| Depends on | [[larp-gpu - texevents (placed textures and texture events)]] (`Hosted`, `Shape`, registry), [[larp-gpu - detile_gpu (GPU mip detiling)]], [[larp-gpu - texheap and residency (where host textures live in VRAM)]], [[larp-gpu - cardmem]], [[larp-gpu - texture helpers and texlevels (alias copies, detiling, missing-level diagnostics)]] |
| Used by | `apps/larp` front end mip and place detours, larp-hle dstorage (`destination`, `landed`), [[larp-gpu - host (submission and presents)]] (`take`, `prepare_burst`, `sent`, `submission`, `line`), `crate::resource` (`object_asked`), `crate::descriptor` (`to_record`), [[larp-gpu - streamed chunks, write-combined heap and upload refill]] (`placed_pages`, `given_up`) |

## How it works

### Handles
- A handle is `HANDLE` (bit 62) | 16-bit generation << 24 | 24-bit index (`crates/larp-gpu/src/mips.rs:248-266`). The 40 low bits fit where a view's record keeps an address (`RECORD_BITS`, `:261`; `to_record` `:279`, `from_record` `:287`).
- Records live in `Mips.slots` (`:637-643`) behind one global `RwLock` (`MIPS`, `:645`). A released index goes to the back of a free queue and its generation moves on, never to 0 (`free` `:854-861`), so a stale handle is detected (`record_ref` `:706-716`, premise `STALE`).
- If all 16.7 million indexes are in use, `insert` hands out a bare `HANDLE` and counts the premise (`:825-841`).

### Kinds of handle
- **`Kind::Whole`**: a level set the game loads whole into a fresh range (one handle per load) (`:293-300`).
- **`Kind::InPlace`**: a texture's in-place memory from first residency to release; the level set changes under the same handle (`set_levels` `:913`).
- **Loaded** (`Record.loaded`, `:411-416`): a texture placed by `tex_init_loaded_q`, uploaded once, never changes its levels (see "Loaded handles").
- `Range` (`:304-331`) carries the texinfo address, class key, the console description (14 words), the first level, size, `cpu_read` (the game's CPU reads level 0), `shifted` (cube view's shifted image, `:321-327`) and `content` (file path hash + index, for the cache).

### Changes (a level set going up or down)
1. `hand_out` (`:795-821`) or `set_levels` (`:913-923`) calls `open_change` (`:738-786`).
2. `open_change` gets the **shape** (how the levels map to a host texture, `crate::texevents::handle_shape`) and the content **name** (`Name {path, index, first}`, `:344`). It asks the store (`Store::find`, `:2493`). Found: the change reuses that texture (no read, no detile, no upload). Not found: it describes a new host texture (`Hosted::for_handle`) and, if the change brings new levels, sends it to be **made early** on `larp-mips-textures` (`:748-757`, comment cites larpcity #3092: avoiding a stall on D3D12MA `CreateResource` at the drain).
3. `level_delta` (`:868-879`) works out which levels are new. For a 3D (volume) texture whose current source is uncertain (a growth failed earlier), it asks for the whole suffix again so a gap can be filled.
4. `wants_reads` (`:929-934`) tells the front end to skip disk reads for a found change; `not_read` counts the saved bytes (`:938`).
5. `issued` (`:1021-1046`) marks all reads asked. A pure drop (no reads) hands its allocation confirmation to the creation worker so the game thread does not wait; if that queue is full it runs inline.
6. `reads_pending` (`:1051`) answers the game's `tex_mip_release_ready_q`/`tex_mip_drop_ready_q`.
7. Changes of one handle complete strictly in the order opened (`advance_until`, `:2195-2243`).

### Disk reads into private buffers
- `read_into` (`:949-1016`) allocates a buffer **before** taking the lock (`Memory::for_read`, `:533`), registers it by address and returns its pointer for the game's read.
- `Memory` (`:455-604`): with `LARP_MIPS_READ_POOL` on (default) blocks are power-of-two size classes from 4 KiB to 2 GiB (`class_of` `:481`), and freed blocks are kept up to 128 MiB total (`POOL_BYTES` `:477`) for reuse with no zeroing (the storage queue writes every byte, `:445-454`). The comment cites 14 ms in one traced frame saved by not zeroing and faulting pages. Off: each buffer is zeroed fresh.
- `destination` (`:1167-1194`) is asked by the storage queue at enqueue: game memory, a buffer (returns a `Hold` that keeps the memory alive until the request ends, `:610-614`), or refused (a handle used as an address, or a request straddling a buffer).
- `landed` (`:1220-1379`) is called on the storage worker when each request ends. `cover` (`:1199-1212`) merges landed ranges and detects overlaps. When the last byte lands, the buffer is detiled **on that worker** outside the lock, then the uploads are queued and the change advanced under the lock.
- A read with a failure is counted (`UNLANDED`) and its levels are not uploaded (`:1273-1275`).

### Detiling a buffer
`detile` (`:1938-2098`):
1. Works out which (level, slice) pieces lie whole in the buffer (`place` `:1852`; `relocated` `:1907` for partial buffers). Partial reads of 3D, thick or multisampled layouts are refused (`:1968-1971`).
2. Gets each piece's host footprint (`footprint` `:1882`, via `GetCopyableFootprints`).
3. **GPU path** (`:2012-2040`): when `gpu` is true and the change is not a CPU-read or hash-checked one, a piece whose rows match the layout is handed to `crate::detile_gpu::prepare`; accepted pieces become `Op::GpuUpload`.
4. **CPU path** (`:2041-2096`): remaining pieces are detiled with `crate::texture::detile_into` into upload memory from `crate::texevents::upload_memory` (32 MiB arenas). For `cpu_read` it also keeps a plain image of level 0 (`:2082-2091`).
5. With `LARP_KEPT_CHECK`, each piece is hashed with blake3 (`piece_hash` `:1824`).

### Completing a change and showing it
- `advance_until` (`:2195-2243`): the oldest change that is issued and has no open reads goes next. Changes that cannot be shown are discarded: a growth whose source has a gap, a drop to what is already shown, a change that got none of its new levels (`:2203-2216`). If the host texture is not made yet, the change reserves itself (`open = 1`) and returns an `Allocation` so the texture is made **outside** the handle lock (`confirm_allocations` `:2148-2173`).
- `complete` (`:2266-2374`): levels the change keeps are copied on the card from the texture shown now (`Op::Copy`); for volumes and once a complete texture is shown, an incomplete new texture never replaces it (`:2351-2356`). The texture enters the store if it holds every piece (`Store::enter`).
- `exchange` (`:2383-2389`) queues `Op::Shows` and calls `crate::texevents::handle_shows` under the ops lock, so a drain takes both or neither.

### The op queue and the drain
- `Op` (`:672-685`): `Upload`, `GpuUpload`, `Copy`, `Shows`. One `OPS` vector (`:689`) in queue order.
- `take` (`:696`) is called by `Host::mips_send` (`crates/larp-gpu/src/host.rs:9083`).
- `prepare_burst` (`:1386-1429`): when a drain has 64 or more ops and 64 or more unmade textures, they are split across up to `burst_workers(cpus) = min(cpus/2 - 1, 3)` helpers (3 on your 12 logical threads, `:1431-1443`) named `larp-mips-burst`, each with a queue of 1 batch, working from the back while the drain works from the front.
- `sent` (`:3529`) marks loaded handles' readback source as the submitted texture.

### Worker pools
- `pool_workers(logical)`: 2 when 16 logical threads or fewer, else `logical/6` clamped 3-4 (`:1555-1557`).
- `WorkQueue` (`:1559-1606`): bounded, never blocks a producer (returns the job so mandatory work runs inline after locks are released, `:1579-1593`).
- `texture_maker` (`:1468-1493`): `larp-mips-textures-N`, capacity 512. Jobs: `Early` (make a texture ahead) and `Confirm` (finish a drop's allocation).
- `make_early` (`:1508-1542`) refuses when more than 512 early-made textures are waiting for a drain (`EARLY_MOST` `:1544`), to bound video memory taken ahead.
- `Ahead` (`:1752-1796`) is a one-thread sync channel worker, used by burst helpers and compaction.

### The kept-texture store (cache)
- `Store` (`:2445-2458`): `by_name` (every complete mip texture on the card by content name), `kept` (textures with no users, oldest first), `kept_bytes`, `going` (bytes dropped but maybe not freed yet).
- `find` (`:2493-2519`): a hit moves a kept texture back to users (`FROM_KEPT`) or adds a user to a shown one (`FROM_SHOWN`). A name with another description is refused (`KEPT_OTHER_DESC`).
- `release` (`:2543-2559`): last user gone, it becomes kept (if the host made it) and `trim` runs.
- `trim` (`:2567-2598`): once a frame it reads the card figures. Ceiling = `kept_limit(target, LARP_KEPT_MIPS_MB)` = target/24 clamped 128-512 MiB (`:2651-2653`): about **290-300 MB on an 8 GB card**. Then, if `used + reserve > target`, it drops the oldest kept textures until the heaps' free space (plus bytes still "going", up to 3 frames, `GOING_FRAMES` `:2426`) covers it. With no budget figure, nothing is kept.
- `try_trim` (`:2690-2709`) runs from the submission path once a frame and **never waits** for the lock (cites VODKA #947).
- Comment at `:2676-2679`: never call `SetResidencyPriority` on these placed textures (it errors with `DXGI_ERROR_INVALID_CALL`).

### Compaction pieces kept in this file
Mode parsing, pressure test and limits are here (`:2711-2889`); the work itself is in [[larp-gpu - mips maintenance (texture heap compaction)]]. `compaction_mode` (`:2771-2781`): `0`/`off` Off, `1`/`sync` UnderPressure, `always` Always, anything else (including unset) **Worker**. `compaction_pressure` (`:2876-2882`) starts scanning once use passes `cardmem::compaction_threshold` (target - 256 MiB, or lower).

### Loaded handles
1. `hand_out_loaded` (`:3079-3184`): the texture is shown at once. Its bytes are copied into a **snapshot** (bounded to 1/8 of free RAM, at most 256 MiB, `STAGED_MAX` `:3188-3197`) and detiled on `larp-detile-N` (`send_loaded_detile` `:3233-3244`); if no room or the queue is full, detiled inline on the placing thread (`FALLBACK`).
2. Up to the first `row_prefix_len` bytes are saved for the game's CPU row reader (`:3095-3096`, `memory_start` `:3654-3723`).
3. The handle lives while the texture's memory field or a layer resource object names it (`field_names` `:3312`, `object_asked` `:3346-3430`, `object_gone` `:3435`).
4. `level_image` / `read_level` (`:3554-3648`) give a CPU reader one level: from upload memory if not yet sent, else by a read-back copy on the graphics queue that the asking thread waits for (`host.read_now`).
5. `placed_pages` (`:3814-3858`) returns the 4 KiB pages that hold only loaded textures' bytes so `crate::streamed::give_up` can discard them (saves RAM).

### Premises (what the design assumes)
19 counted assumptions (`:3895-3935`), each logged once with `premise` (`:3941-3949`) and summarised in the periodic line (`line` `:4160-4169`). If any count is non-zero, something the design relies on was wrong in your run.

## File by file
- **`mips.rs`**: everything above, plus unit tests for burst sizing (`:1435-1443`), the work queue (`:1647-1750`), kept-drop accounting (`:2460-2475`), readback/row tests (`:4181-4317`), kept limit and compaction mode (`:4319-4404`) and the read pool (`:4406-4457`).
- **`mips/allocation_tests.rs`**: tests that a growth whose texture creation is still unknown holds the change queue (FIFO) until the allocation is known; that failed allocations never replace a complete texture; that a full read can bridge a failed growth only after every piece lands; partial arrays keep the old texture; failed store hits release only their hold. Two tests (`hardware_read_drop_and_recovery_queue_only_allocated_textures` `:193-282`, `hardware_read_partial_array_keeps_old_then_recovers` `:294-360`) need a real D3D12 adapter and are `#[ignore]`.
- **`mips/read_tests.rs`**: a cancelled read split into two halves closes only after both land, in reverse order, and frees memory and texture; dropping one half without landing it leaves the change pending.
- **`mips/volume_tests.rs`**: volume (3D) textures: a refused first read publishes nothing; a refused growth cannot supply a level to the next; a whole read recovers in FIFO order; a queued drop can be the last complete source; non-volume growth uses only the asked delta.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `HANDLE`, `is_handle` | `mips.rs:248-255` | handle bit and test |
| `Range`, `Kind`, `Content` | `mips.rs:293-339` | what the game asks for |
| `Change`, `Record` | `mips.rs:356-417` | one level-set change; one handle |
| `Memory`, `Pool`, `class_of` | `mips.rs:455-604` | pooled CPU read buffers |
| `Op` | `mips.rs:672-685` | what the drain sends |
| `hand_out` / `set_levels` / `issued` / `release` | `mips.rs:795`, `:913`, `:1021`, `:1063` | game-facing change API |
| `read_into` / `destination` / `landed` | `mips.rs:949`, `:1167`, `:1220` | disk-read plumbing |
| `view` / `view_of` | `mips.rs:1103-1148` | game view writes of a handle |
| `detile` | `mips.rs:1938` | cut, GPU-or-CPU detile, queue uploads |
| `advance_until` / `complete` / `exchange` | `mips.rs:2195`, `:2266`, `:2383` | publish changes in order |
| `Store` (`find`, `enter`, `release`, `trim`) | `mips.rs:2445-2648` | kept-texture cache |
| `kept_limit` / `kept_cap` | `mips.rs:2651-2664` | cache ceiling |
| `prepare_burst` / `burst_workers` | `mips.rs:1386-1433` | burst texture creation helpers |
| `pool_workers` | `mips.rs:1555` | worker count per pool |
| `made_ahead` / `make_early` | `mips.rs:1497-1542` | early texture creation |
| `hand_out_loaded` | `mips.rs:3079` | loaded textures |
| `level_image` / `memory_start` | `mips.rs:3554`, `:3654` | CPU readers |
| `placed_pages` / `given_up` | `mips.rs:3814`, `:3867` | give RAM back after a place |
| `premise` / `line` | `mips.rs:3941`, `:4041` | diagnostics |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `LARP_MIPS_READ_POOL` | on (anything but `0`/`off`) | pooled, unzeroed read buffers | `mips.rs:525-528` |
| `LARP_KEPT_MIPS_MB` | unset: target/24 clamped 128-512 MiB | kept cache ceiling in MiB; `0` keeps nothing | `mips.rs:2656-2664` |
| `LARP_KEPT_CHECK` | off; diagnostics builds only, `=1` | read found textures again and compare hashes | `mips.rs:2897-2905` |
| `LARP_COMPACT_TEXTURES` | `worker` | compaction mode (see maintenance note) | `mips.rs:2809-2812` |
| `POOL_BYTES` | 128 MiB | read buffer pool size (constant) | `mips.rs:477` |
| `POOL_CLASSES` / `POOL_MIN_SHIFT` | 20 / 4 KiB | pool size classes (constant) | `mips.rs:473-475` |
| `EARLY_MOST` | 512 | queue capacity and early-made limit (constant) | `mips.rs:1544` |
| `MIN_BATCH` | 64 | burst helpers threshold (constant) | `mips.rs:1387` |
| `pool_workers` | 2 for 16 or fewer threads | `larp-mips-textures`, `larp-detile` thread counts | `mips.rs:1555` |
| `burst_workers` | min(cpus/2-1, 3) = 3 | `larp-mips-burst` helpers | `mips.rs:1431` |
| `GOING_FRAMES` | 3 | frames a dropped texture's bytes count as free | `mips.rs:2426` |
| `STAGED_MAX` | 256 MiB (and 1/8 free RAM) | loaded-texture snapshot cap | `mips.rs:3188-3197` |
| `ARENA_NOTED` / `ARENA_SAID` | 256 / 64 | diagnostic note caps | `mips.rs:3511-3517` |
| `DIFFERENCES_SAID` | 8 | check differences logged | `mips.rs:2908` |
| `COMPACT_*`, `SPARSE_MILLI` | see maintenance note | compaction slices | `mips.rs:2746-2757` |

## Log messages
- `mip handles: a premise is wrong: <name>: <detail> (said once; counted ...)` (`mips.rs:3943`): one of the 19 assumptions failed once. Names are in `PREMISE_NAMES` (`:3915-3935`), for example "a handle used after its release", "a buffer never completed", "no budget reported for the card's memory (nothing is kept)".
- `mip handles: premises found wrong since the start (each said once): ...` (`:4168`): summary, printed when a count moves.
- `mips: read buffers from the pool` hits/misses (debug, at powers of two from 1024, `:556-560`).
- `larp-mips-textures-N: work panicked, continuing with next job` (`:1634`), `<name>: its work panicked ...` (`:1768`), `<name>: worker unavailable` (`:1640`), `<name>: no thread of its own: its work is left undone` (`:1777`), `<name>: its thread stopped ...` (`:1790`).
- `mips: loaded texture detiling panicked` (`:3254`).
- Diagnostics builds, per report: `mip handles per frame: ...` (`:4051`), `loaded handles per frame: ...` (`:4076`), `mip handles' textures made early per frame: ...` (`:4101`), `kept mip textures per frame: ...` (`:4135`, includes "MB in use against a target of ... MB" and "the host textures' heaps ... MB free").
- `kept mip textures: the check: ...` (debug, `LARP_KEPT_CHECK`, `:2932`).
- `mip handles: a texture view/object in a resource's chunk of a description not seen there before` (`:3502`).

## Performance
- **Locks**: one global `RwLock` (`MIPS`) for all handles and buffers. Views and `destination` take it for reading; changes, landings and drains take it for writing. Detile and texture creation run outside it (`:85-88`, `:2150-2156`). The kept-cache trim from the submission thread uses `try_write` and skips if busy (`:2690-2698`).
- **CPU detile runs on storage worker threads** (`landed`), so a big burst can slow further disk completions on those workers.
- **RAM**: read pool up to 128 MiB plus power-of-two rounding (a 3 MiB read takes a 4 MiB block); snapshots up to 256 MiB. Fine with 64 GB.
- **Video memory**: every change creates a new host texture of its whole level set and copies retained levels on the card (`:55-62` explains why: tiled/reserved textures are not guaranteed for arrays and volumes at this feature level). So during a growth, old and new textures exist together, briefly doubling that texture's footprint. Kept textures (about 300 MB at most here) also sit in video memory.
- **Early creation** moves driver allocation off the submission thread; up to 512 textures may be created ahead.
- **Threads on 6 cores**: 2 + 2 + up to 3 helper threads from this file alone.

## Risks, bugs and oddities
- **Kept cache is effectively off at 96% video memory** (`mips.rs:2587-2597`): when `used + reserve > target`, `trim` drops kept textures oldest first until heaps have that much free; at your use level this likely empties the cache, so re-visited areas re-stream. Confidence medium (depends on exact budget numbers).
- **Comment vs code on the compaction default**: the comment at `mips.rs:2740-2743` says "By default, submit places textures under pressure", but `compaction_mode(None)` returns `Worker` (`:2779`, test `:4339`). The worker is the real default. Confidence high (documentation only).
- **Doubled video memory during growth**: a new texture of the full suffix is made per change and the old one lives until slots stop showing it (`:55-62`, `:2266-2374`). Under a tight budget this adds pressure exactly when driving fast. Confidence high (by design).
- **`Memory` pool rounding** can waste up to half of a block of RAM (`:481-485`). Low impact with 64 GB. Confidence high.
- **`insert` on index exhaustion returns bare `HANDLE`** (`:832-836`), whose index 0 / generation 0 names no record. Practically unreachable. Confidence high.
- **Diagnostic-only per-frame counters** (`add`, `:4024-4030`) compile to nothing in release builds, so most "per frame" lines exist only in diagnostics builds; only premises are always counted.

## How it could be improved
1. **Keep a minimum kept cache under pressure** (for example 64-128 MB that `trim` never drops below unless the card is over budget, not merely over target). Driving back past a block would not re-read from a 550 MB/s SATA SSD. **[pop-in] [low-end]** impact medium, effort small.
2. **Prefer dropping coarse kept textures first** (by size or by first level) rather than strictly least-recently-kept. **[pop-in]** impact low-medium, effort small.
3. **Make `POOL_BYTES` and `STAGED_MAX` adjustable** (environment variables) so 64 GB machines can keep more read buffers and snapshots. **[stutter]** impact low, effort small.
4. **Move CPU detile off the storage workers** into a dedicated bounded pool so disk completion is not delayed by detile bursts. **[pop-in] [stutter]** impact medium, effort medium.
5. **Use reserved (tiled) textures for plain 2D textures** where the hardware supports them, so a growth maps new levels in place instead of making a new texture and copying the rest. Saves video memory and GPU copy time on 8 GB cards. **[low-end] [pop-in]** impact high, effort large.
6. **Fix the compaction default comment** at `:2740-2743`. **[maintainability]** impact low, effort small.

## Related
- [[larp-gpu - streamed textures (overview and pop-in guide)]]
- [[larp-gpu - mips maintenance (texture heap compaction)]]
- [[larp-gpu - texevents (placed textures and texture events)]]
- [[larp-gpu - detile_gpu (GPU mip detiling)]]
- [[larp-gpu - texheap and residency (where host textures live in VRAM)]]
- [[larp-gpu - streamed chunks, write-combined heap and upload refill]]
- [[larp-gpu - cardmem]]
- [[larp-gpu - host (submission and presents)]]
