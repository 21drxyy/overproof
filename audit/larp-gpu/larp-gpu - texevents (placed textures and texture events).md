---
crate: larp-gpu
files:
  - crates/larp-gpu/src/texevents.rs (6468 lines)
lines: 6468
tags: [audit, audit/larp-gpu, topic/texture-streaming, topic/pop-in, topic/descriptors, topic/threads, topic/stutter]
aliases: [texture events, texevents, texture registry, placed views, Hosted, host textures, upload arena, holds, slot hold, linger, freed slots, video planes, bink, lock written, texture objects fed, LARP_FILLED_LEVELS, LARP_TEXEVENT_THREADS, LARP_UPLOAD_ARENA_SHARED, LARP_UPLOAD_ARENA_AHEAD, larp-textures, larp-upload-arenas, mip slots diagnostics, mip job limits, mip stream memory]
---
# Texture events: placed textures, the registry, holds and texture objects

**In one paragraph:** On the console a texture can simply be "placed" at an address and viewed; the GPU reads that memory at every draw. On a PC the layer must keep a separate real texture for it. This file decides **when** those textures are filled: only at the game's own events (a view written, a level rewrite, a memory release, a lock/unlock, a video frame written back), never by re-reading memory at every use. It keeps a **registry** of placed textures by address (and of mip handles' shown textures), two reader threads that read and detile their bytes, the **upload arenas** those bytes go through, and the careful rules (**holds**, **lingers**, **freed-slot holds**) that stop a draw from reading a texture before its copy has run. It also feeds "texture objects" the game fills by locking them and video planes from the Bink player. In diagnostics builds it carries the mip-streaming monitor that reads the game's own streamer state.

## At a glance
| | |
|---|---|
| Job | Turn the game's texture events into host-texture uploads in order; decide what every host descriptor slot shows and when it may switch |
| Runs on | Game threads that write views (`placed`, one event at a time behind the `EVENT` mutex); `larp-textures-0/1` readers; `larp-upload-arenas`; the submission thread (`take`, `due`, `lingered`, `handles_sent`) |
| Hot path? | Yes. `placed` runs "thousands a second while the title streams" (`crates/larp-gpu/src/texevents.rs:1971-1972`) |
| Depends on | `crate::resource` (layouts, host descriptions, texture objects), `crate::descriptor` (slots, staged views), [[larp-gpu - mips (streamed mip handles and kept textures)]], [[larp-gpu - texture helpers and texlevels (alias copies, detiling, missing-level diagnostics)]], [[larp-gpu - texheap and residency (where host textures live in VRAM)]] (via `crate::resource::placed_host_texture`) |
| Used by | [[larp-gpu - host (submission and presents)]] (`take` `host.rs:8934`, `due` `:8937`, `lingered` `:8948`, `handles_sent` `:9322`, `take_objects` `:9372`), `crate::descriptor::host` (`hold`, `lookup`, `freed_held`, `linger_over`), [[larp-gpu - mips (streamed mip handles and kept textures)]] (`Hosted`, `Shape`, `handle_shows`, `upload_memory`), [[larp-gpu - streamed chunks, write-combined heap and upload refill]] (`released`) |

## How it works

### Shapes: how a texture's levels map to a host texture
- `Shape` (`texevents.rs:133-155`): the console layout, `base` (game level that is host level 0), `held` (first level uploaded), number of levels, bytes to read, `runs` (pieces of memory read), host description, cached footprints.
- `make_shape` (`:378-404`) refuses XOR-swizzled layouts. A placed view showing levels from `first` holds only those levels if they sit at the start of memory; a mip handle's shape always does. If a block-compressed top level would not be a multiple of the block size and the driver lacks "unaligned block textures" support (`unaligned_blocks` `:340-357`, D3D12 options 8), the texture keeps the game's top level.
- Shapes are cached by (description, first level, handle?) in `SHAPES` (`:362-371`).
- `runs` (`:252-273`) gives the memory pieces holding levels from `first` per slice.

### `Hosted`: a host texture that is described first, made later
- `Hosted` (`:428-475`) holds the description, a `OnceLock` for the real texture, drain state (`ready`, `sent`, `queued`), registry membership (`entries`, `left`), an `Early` slot for creation ahead of time, the resting state (shader read; plus copy source for loaded handles), its heap number (for compaction) and `present` (first level whose bytes were there at the last read).
- `texture(by)` (`:791-807`) makes it on first need, taking one made early if any. The comment at `:419-427` explains why: placing a texture in a heap inside the game's call cost 3.5 ms of a 20 ms stretch of the game's serial thread.
- `make_texture` (`:841-870`) calls `crate::resource::placed_host_texture` (which uses [[larp-gpu - texheap and residency (where host textures live in VRAM)]]) and logs once if the made texture differs from the description its footprints came from.
- `copied_before_any_reader` (`:917-920`): its first copy was sent ahead of submission `sent`, and every submission before that has finished. This is the rule that ends a hold.
- `Drop` (`:923-939`) retires the texture through `crate::host::retire`, so a running submission can still read it.

### A placed-view event: `placed`
`placed(view)` (`:1969-2100`), called by device method 0x230 before the record is written:
1. Skips address 0 (a mip slot before its first levels, `:1983-1986`) and mip handles (they are `crate::mips::view`'s).
2. Notes a view inside the streaming arena as a broken premise (`:1994-1996`).
3. Classifies against the registry: `NEW` address, same description other `LEVELS`, `OTHER` description, or `AGAIN` (same texture and levels, refilled in place) (`:2006-2025`).
4. Describes a new `Hosted` (or reuses the entry's for `AGAIN`), checks footprints, inserts the entry (`:2051-2081`).
5. Under the registry lock, creates a `Late` read and enqueues it on the upload queue and on one reader shard (`:2091-2094`). **The bytes are not read in the game's call.**

### Reading and detiling: `Late`, shards and `read_bytes`
- `Late` (`:1097-1190`) has states `Waiting`, `Reading`, `Cancelled`, `Read`, `Dropped`. Exactly one reader (a shard thread or the drain) reads it; `read_with` keeps per-address order and hands work over safely if a reader panics.
- Shards (`:1291-1366`): `texture_threads` reader threads named `larp-textures-N`. Count = `LARP_TEXEVENT_THREADS` (1-8) or `pool_workers(logical)` = **2 on your PC**. An address always goes to the same shard (`shard_index` `:1338`), so events of one address stay in order.
- `read_bytes` (`:1199-1285`): makes the host texture if needed; asks upload memory with `upload_then`, refusing on a reader thread if the queue already waits for **256 MiB** (`BOUND`, `:107`, `:1224-1234`), in which case the drain will read it; reads the game's memory with `with_runs` (`:1694-1719`: unreadable pages become zeros) and detiles with `crate::texture::detile_into`.
- `with_runs` uses a per-thread reusable buffer (`READ`, `:1670-1672`).

### Upload memory: arenas
- `upload_then` (`:1542-1622`) cuts space from a 32 MiB upload arena (`ARENA` `:110`), or a buffer of its own above 8 MiB (`OWN_UPLOAD` `:111`). Driver calls happen with no lock held, and decisions are re-checked after re-locking.
- With `LARP_UPLOAD_ARENA_SHARED` (default on) a thread short of room takes a spare, waits up to 2 s for another thread's arena (`ARENA_WAIT`, `:1480`), or makes one (`short` `:1495`).
- With `LARP_UPLOAD_ARENA_AHEAD` (default on) the `larp-upload-arenas` thread makes the next arena once a quarter of the current one is used, keeping up to 2 spares (`SPARES` `:1477`, `ahead` `:1507-1512`, `make_ahead` `:1627-1660`).
- `upload_memory` (`:3337`) is the same memory for `crate::mips` CPU detiles.

### The drain: `take`
`take()` (`:4398-4475`) runs at each submission:
1. Every 8 frames, `filled_watch` re-checks textures whose finer pages were missing (`:1852-1896`).
2. Any upload not yet read is **read and detiled right here on the submission thread** (`:4418-4446`). This is the stutter risk if the readers fall behind or the 256 MiB bound was hit.
3. Returns uploads, mirrors (slots to make), unbinds (released textures) and remakes, de-duplicated (`distinct_handles` `:4350`).

### Holds: why a finer texture can appear late
`hold(handle, key, view, for_draw)` (`:2642-2807`), asked by every path that makes a host slot. The full reasoning is in the comment at `:2573-2641`:
- Host descriptor slots are written immediately by the CPU, and a list already submitted reads the slot when it runs. If the slot is switched to a new texture whose upload copy is queued for a *later* submission, that older list would read an unfilled texture (the comment notes users saw "textures flashing garbage", 1.8 such makings a frame).
- So when the slot showed the **same texture at other levels** (a mip swap-in or drop), the **same view at another address** (`same_but_place` `:2562-2571`), or **nothing**, the slot is **held** on what it shows until `copied_before_any_reader` is true; then `due` (`:2862-2874`) marks it and the drain remakes it.
- A slot that showed another texture, or a copied record, is made at once (as on the console).
- `same_texture` (`:2827-2856`) recognises one texture at two residencies, including a cube's shifted description.

### Mip handles in the registry
- `handle_shows` (`:3205-3242`): a mip handle's new texture that no drain has sent **waits behind** the current entry; makings keep showing the old texture.
- `handles_sent` (`:3247-3298`): the drain that sends it makes it the entry, passing over older waiting ones.
- `handle_released` (`:3171`) removes the entry; slots then linger.

### Releases, lingers and freed slots
- `release` (`:3345-3398`) runs on a chunk release (`released` `:3004`), a pager unmap (`unmapped` `:3013`) or a mip handle release. Entries go; queued reads of that memory are cancelled; slots showing them **linger** on the old texture.
- `linger` / `lingered` (`:2896-2953`): a lingering slot is made null only after the submission at the release has finished and **2 frames** have passed (`LINGER_FRAMES` `:2884`, the game's own `g_frame_render_counter + 2` wait).
- `slot_freed` / `freed_held` / `slot_returning` (`:3040-3166`): when the game frees a view slot, the host slot keeps showing its texture until `crate::slotfree` gives the slot back to the game, because lists that pick textures by index may still read it.

### `LARP_FILLED_LEVELS` (default on)
Ported from DILIH (`:1768-1782`). If a read found the pages of finer levels missing (zeros, which look black), views start at the first level whose bytes were all there (`shown_from` `:1788-1794`). Such textures are watched every 8 frames (up to 256 per pass) and read again when more pages arrive (`filled_watch` `:1852-1896`); slots are remade when the first level with bytes changes (`filled_read` `:1822-1847`). Visible effect: a blurrier texture instead of a black one, improving later.

### Writes of the layer's own
`ours` (`:3403-3434`): a layer write into memory a registry entry covers queues a **drain-only** re-read of that entry.

### Texture objects the game fills, locks and video
- `object_mapped` / `object_unmapped` (`:3669-3774`): the last Unmap after a lock that may write is the event; the whole texture memory is uploaded into every host copy at that address (`feed` / `feed_made` `:3948-4110`). Unmaps with no mode count as writes for game-filled textures. Maps open more than 2 frames are treated as kept by the game (`KEPT_OPEN` `:3545`).
- `lock_written` (`:3798-3878`): a lock that writes a texture the host renders to or copied into is uploaded into its own host copy (depth and multisampled are left out).
- `object_made` (`:3885-3908`): a host copy made after an event is filled from memory at its making; until the first event it holds zeros.
- `video_written` / `video_plane` (`:4155-4192`): Bink write-back planes are read whole at their GPU-window address and uploaded.
- `take_objects` (`:4309`) gives these uploads to `Host::object_send`.

### Diagnostics (diagnostics builds)
- A rolling hash **check** (`check` `:4494-4536`, 64 MiB a frame) and **doubts** followed for 120 frames (`:4538-4730`).
- Per-report lines (`report` `:4937-5243`).
- **The mip streaming monitor** (`mod mips`, `:5252-6083`): reads the game's globals (`g_tex_mip_slots`, job limits, `g_mem_stream_starved`, `g_mem_stream_pressure`, pool used/budget, frame step, viewport/scales/mip bias, motion state) from detours in `apps/larp` `hooks.rs`. It counts swap-ins, loads/drops, **reversals** (a load and drop within 120 frames, `REVERSAL` `:5259`), add-entry outcomes, eligibility refusals by reason (fresh-load limit, entry limit, page limit, one job per texture), budget lowering, record expiry and band changes. This is the tool for answering "is the game's streamer refusing work while I drive?".

## File by file
- **`texevents.rs`**: all of the above, plus tests: reader sizing and routing (`registry_tests` `:6090-6103`), same-address ordering across shards, drain-only reads blocking later same-address reads, FIFO publication between drain and shard, `handles_sent` advancing only through a matching texture, an unchanged view staying coarse until the fine texture drains (`:6273-6328`), rebinding keeping reverse indexes, distinct-handle de-dup, `shown_from_levels`, and arena policy (`arena_tests` `:6430-6467`). The diagnostics `mod mips` has its own tests for job-frame accounting and refusal order (`:5961-6082`).

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `takes` | `texevents.rs:126` | is this view the registry's |
| `Shape`, `make_shape`, `runs` | `:133`, `:378`, `:252` | level-to-host mapping |
| `Hosted` | `:428` | lazily made host texture with drain state |
| `Early`, `EarlyTrack`, `UNDRAINED` | `:508-625` | creation ahead of the drain |
| `Registry`, `Entry` | `:947-1073` | textures by address and slots by handle |
| `Late`, `read_late`, `read_bytes` | `:1097-1285` | deferred read and detile |
| `Shard`, `texture_shards` | `:1291-1366` | `larp-textures-N` readers |
| `Queue`, `upload_then`, `make_ahead` | `:1375-1660` | upload arenas |
| `placed` | `:1969` | the main event |
| `lookup` / `find_entry` / `from_level` | `:2245-2336` | what a slot shows, with level clamp |
| `hold` / `due` / `same_texture` | `:2642`, `:2862`, `:2827` | slot holds |
| `linger` / `lingered` / `slot_freed` / `freed_held` | `:2896-3166` | released and freed slots |
| `handle_shows` / `handles_sent` | `:3205`, `:3247` | mip handle publication |
| `release` / `ours` | `:3345`, `:3403` | memory released / layer writes |
| `object_unmapped` / `lock_written` / `object_made` / `feed` | `:3692-4110` | texture objects |
| `video_written` | `:4155` | Bink planes |
| `take` | `:4398` | the drain |
| `mips::asked/eligible/swapped/frame/report` | `:5601-5959` | game streamer monitor |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `LARP_TEXEVENT_THREADS` | `pool_workers` (2 on 12 threads) | reader threads, 1-8; other values ignored | `texevents.rs:1331-1348` |
| `LARP_FILLED_LEVELS` | on (`0`/`off` disables) | show from the first level with bytes | `:1775-1782` |
| `LARP_UPLOAD_ARENA_SHARED` | on | share arenas between threads | `:1543` via `perf_flags` |
| `LARP_UPLOAD_ARENA_AHEAD` | on | background arena refill | `:1516` via `perf_flags` |
| `BOUND` | 256 MiB | upload bytes waiting before readers hand off to the drain | `:107` |
| `ARENA` / `OWN_UPLOAD` | 32 MiB / 8 MiB | arena size; own buffer above | `:110-111` |
| `SPARES` / `ARENA_WAIT` | 2 / 2 s | spare arenas; wait for another thread's arena | `:1477-1480` |
| `WATCH_FRAMES` / `WATCH_MOST` | 8 / 256 | filled-levels watch cadence and batch | `:1803-1805` |
| `LINGER_FRAMES` | 2 | frames a released texture lingers | `:2884` |
| `KEPT_OPEN` | 2 | frames after which an open Map is "kept" | `:3545` |
| `WAIT` / `OPEN_BOUND` | 120 frames / 65536 | doubts (diagnostics) | `:4555`, `:4603` |
| `CHECK_BYTES_A_FRAME` / `OBJECT_BYTES` | 64 MiB each | check budget (diagnostics) | `:4496`, `:4224` |
| `REVERSAL` / `HISTORY` | 120 frames / 12 | mip slot monitor (diagnostics) | `:5259-5261` |

## Log messages
- `textures: views start at the first level whose bytes are there (LARP_FILLED_LEVELS)` (info, once, `:1779`).
- `textures: a read found levels without bytes; its views start at the first level with bytes ...` (info at powers of two, `:1829-1837`): how often finer pages were missing at a read. Frequent messages while driving mean the game's pages arrive after its views.
- `texture events: block-compressed host textures that start at a level smaller than the block ...` (debug, once, `:350-354`).
- `texture events: a host texture was made with another description ...` (error, once, `:852-857`): should never appear.
- `texture events: reader panicked, leaving unread bytes to the drain` (warn, `:1181`).
- `texture events: reader unavailable` / `no arena thread ...` (warn, `:1361`, `:1650`).
- `texture events: a video plane written back with no texture the title fills at its address` (warn, first 16, `:4178-4185`).
- `texture events: the first lock that writes a texture the host writes or wrote ...` (debug, first 64, `:3837-3854`); `... a lock wrote a texture a list recorded in a write state ...` (warn, first 16, `:3861-3869`).
- Diagnostics: `texture events: the levels an entry shows were not all there at its read ...` (warn, first 16, `:1740-1745`); `texture events: <doubt>, 120 frames on` (`:4709-4715`); the report lines starting `  texture events per frame` (`:4946-5243`); `  mip slots:`, `  mip job limits:`, `  mip job frames:`, `  mip stream scales`, `  mip stream memory:`, `  mip slot N reversed ...` (`:5845-5957`).

## Performance
- **Game thread cost per event**: one `EVENT` mutex, the registry mutex and the queue mutex; no byte reads, no driver calls. This was the point of the design (3.5 ms saved, `:419-427`).
- **Reader threads**: 2 on your PC; each event's read and detile is CPU work proportional to the texture's bytes.
- **Submission thread**: reads any upload the readers have not reached (`take`, `:4418-4446`). If the readers are behind (many textures while driving fast) this lands on the frame.
- **Head-of-line blocking**: a reader that hits the 256 MiB bound hands the read to the drain and then **waits for the drain** before reading anything else on that shard (`:1184-1188`). With 2 shards, that can stall half the reading for up to a frame.
- **Video memory**: upload arenas are CPU-side upload heaps (32 MiB each plus 2 spares = up to 96 MiB of upload memory); host textures themselves live in [[larp-gpu - texheap and residency (where host textures live in VRAM)]].
- **Holds** cost latency, not throughput: a finer level shows once the submission carrying its copy is behind every list. At 15-25 fps with 1-2 submissions in flight, roughly 40-130 ms.

## Risks, bugs and oddities
- **Drain-side reads can stutter**: `take` reads every unread upload inline (`:4418-4446`). Confidence high (by design; impact depends on reader backlog).
- **Reader stalls behind the drain** after the bound (`:1184-1188`). Confidence high.
- **`LARP_FILLED_LEVELS` hides black but adds a visible blur-then-sharpen step** while pages arrive; intended. Confidence high.
- **`exposure`'s "idle" case still holds** (`:2732-2733`): when nothing is running on the GPU and the copy is not sent yet, a hold still begins for the in-place classes, adding a frame of delay where none was needed. Confidence medium.
- **`Hosted::leave` resets `entries` to 0 if it underflows** (`:893-899`), which hides a double leave rather than reporting it. Confidence low.

## How it could be improved
1. **Never read on the submission thread when readers merely lag**: let the drain send what is ready and defer unread uploads (and their slot makings) to the next submission, unless their memory is being released. **[stutter]** impact medium-high, effort medium.
2. **Raise `LARP_TEXEVENT_THREADS` to 3 on 6-core machines** and measure "read and detiled ... by a drain" in the diagnostics line. **[stutter] [pop-in]** impact medium, effort small (no code).
3. **Skip the hold when nothing is running on the GPU** (`early == Some(true)`), since no list can read the slot early. **[pop-in]** impact low-medium, effort small.
4. **Prioritise reads by screen importance** (for example mip handles' changes before far placed views) instead of strict event order per shard. **[pop-in]** impact medium, effort large.
5. **Write a fresh descriptor slot for the new texture** instead of holding the old one, removing hold latency entirely. **[pop-in]** impact high, effort large.

## Related
- [[larp-gpu - streamed textures (overview and pop-in guide)]]
- [[larp-gpu - mips (streamed mip handles and kept textures)]]
- [[larp-gpu - texture helpers and texlevels (alias copies, detiling, missing-level diagnostics)]]
- [[larp-gpu - texheap and residency (where host textures live in VRAM)]]
- [[larp-gpu - streamed chunks, write-combined heap and upload refill]]
- [[larp-gpu - descriptor]]
- [[larp-gpu - host (submission and presents)]]
