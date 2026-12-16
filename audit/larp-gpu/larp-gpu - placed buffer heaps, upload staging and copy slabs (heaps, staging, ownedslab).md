---
crate: larp-gpu
files:
  - crates/larp-gpu/src/heaps.rs (1274 lines)
  - crates/larp-gpu/src/staging.rs (500 lines)
  - crates/larp-gpu/src/ownedslab.rs (471 lines)
lines: 2245
tags: [audit, audit/larp-gpu, topic/video-memory, topic/uploads, topic/stutter, topic/low-end]
aliases: [placed buffers, buffer heaps, heap pool, upload heaps, upload arenas, staging, upload memory, spare heap, heap release, larp-heap-release thread, larp-upload-heaps thread, owned copy slabs, shadow slabs, LARP_CARD_HEAP_MB, LARP_HEAP_GROW_ONE, LARP_UPLOAD_HEAP_RETAIN, LARP_UPLOAD_TAILS, LARP_COPY_SLAB, LARP_SHADOW_SLABS, CardTilesFixed, ray tracing tile heaps]
---
# Placed buffer heaps, upload staging and copy slabs

**In one paragraph:** Every time a D3D12 program asks Windows for a separate GPU buffer ("committed resource"), the graphics kernel does real work; doing that hundreds of times a frame keeps the card busy with paging work and costs milliseconds on the game's render thread. These three files avoid that by making **big blocks of memory once and cutting small buffers out of them**. `heaps.rs` keeps pools of 64 or 128 MiB heaps (VRAM, upload RAM, read-back RAM, shared RAM, and small 4 MiB heaps for ray tracing) and cuts buffers of up to 32 MiB from them, giving each piece back when the buffer dies. `staging.rs` is the upload memory the CPU writes into before a GPU copy: 16 MiB *arenas* that are filled front to back and rewound once the GPU is done with them. `ownedslab.rs` places the many small host copies of GPU-owned title memory into shared 16 MiB heaps instead of one committed buffer each (a frame reset made about 210 of them, 190-370 ms of stall, before this).

## At a glance
| | |
|---|---|
| Job | Fast, low-overhead buffer and upload memory for everything VODKA makes per frame |
| Runs on | Any thread that makes buffers (render, translator, submit threads); a background `larp-upload-heaps` thread makes upload heaps ahead; a background `larp-heap-release` thread (below-normal priority) destroys emptied heaps; a once-a-second sweep (`heaps::second`) |
| Hot path? | Yes: `heaps::buffer` and `Staging::cut` are called many times a frame |
| Depends on | `crate::host` (device, `now_ms`, `finished`), [[larp-gpu - card memory budget (cardmem, hostmem, placeline)]] (account and figures), `crate::refill`, `crate::perf_flags`, `crate::pipeline::avail_memory_headroom`, [[larp-gpu - pager]], `crate::detile_gpu`, [[larp-gpu - poolheap (alias pool sharing)]] (`hold`) |
| Used by | `Host::upload_buffer` (all upload memory, `host.rs:15467`), read-back buffers, ray tracing (`crate::rt`, `crate::sparse` via `tiles`), geometry pieces, bind scratch, [[larp-gpu - heapfeed (fed graphics heap)]] and [[larp-gpu - shadow]] (staging), [[larp-gpu - shadow]] (owned copies, `ownedslab`) |

## How it works

### Part A: `heaps.rs`, buffers cut from heaps
**Kinds** (`Kind`, `heaps.rs:87`): `Card` (VRAM, DEFAULT heap), `Upload` (PC RAM the CPU writes, write-combined), `ReadBack` (PC RAM the GPU writes), `Shared` (PC RAM, CPU write-back cached, custom heap pool L0, that shaders can read and write), and `CardTilesFixed` (VRAM for ray tracing's tiles that never move). Card and CardTilesFixed are counted as on the card; the rest as PC memory.

**Sizes:**
- A heap is 128 MiB, or **64 MiB on a card with under 10 GiB of its own memory** (`SMALL_CARD_HEAP`, `heap_size_for`, `heaps.rs:113-121`). The owner's 8 GB RTX 2070 gets 64 MiB heaps for Card, Upload, ReadBack and Shared. Decided once from `DedicatedVideoMemory` (`heap_size`, `heaps.rs:125-133`).
- `LARP_CARD_HEAP_MB=32|64|128` overrides the Card kind only (`heaps.rs:138-172`); other values are ignored with a warning.
- `CardTilesFixed` heaps are 4 MiB (`FIXED_TILE_HEAP`, `heaps.rs:82`): ray tracing's 64 KiB structure tiles and 1 MiB positions-pool chunks live there apart from per-frame buffers, because they are freed in no order and kept big heaps from emptying. The comment reports about 90 MB returned to texture streaming on a 6 GB card (`heaps.rs:72-81`).
- A buffer larger than 32 MiB (`MOST`) is not placed; the caller makes a committed one (`buffer`, `heaps.rs:1135-1138`). Pieces are whole multiples of 64 KiB.

**Taking a piece** (`take`, `heaps.rs:509`): looks for the **fullest heap that still has room** (so pieces gather in few heaps and the others empty), first fit inside it (`Heap::first_fit`, `heaps.rs:199`). If none has room, a heap is made (`grow`, `heaps.rs:577`) **outside the pool lock**, then installed under the lock. With `LARP_HEAP_GROW_ONE` (on by default), only one heap per kind is made at a time (`take_or_grow`, `heaps.rs:549`); upload heaps use a shared gate (`UPLOAD_GROWTH`, waits up to 2 s) and are also made **ahead of need** by the `larp-upload-heaps` thread whenever fewer than two 32 MiB chunks remain free (`needs_room`, `request_growth`, `heaps.rs:323-366`), so a translator thread does not hit a synchronous `CreateHeap` stall.

**Failure:** an out-of-memory error puts the kind in "retry after 1 s"; any other error marks it unsupported for the run (`Growth`, `heaps.rs:244-267`); callers then fall back to committed buffers with a warning.

**Placing the buffer** (`buffer`, `heaps.rs:1127`): `CreatePlacedResource` at the piece; a `Piece` COM object (`heaps.rs:1065`) is attached as private data so that when Windows destroys the buffer, the piece goes back automatically (`Piece::release`, `heaps.rs:1109`). If the attach fails the piece is leaked on purpose (kept taken) so nothing else lands on top of a live buffer (`heaps.rs:1181-1187`). **Bytes are not zeroed**: only users that write every byte they read may use these (upload, read-back, ray-tracing scratch, indirect arguments; see `heaps.rs:17-25`).

**Tiles without a buffer** (`Tiles`, `tiles`, `heaps.rs:1202-1246`): memory that tiles of reserved resources are mapped to (`crate::sparse`). Ray tracing pieces of 4 MiB or less are redirected to `CardTilesFixed` (`fixed_kind`, `heaps.rs:1252`).

**Giving back and releasing heaps** (`put_back`, `heaps.rs:666`): pieces are merged with free neighbours (`give_back`, `heaps.rs:215`). A heap that becomes empty is released unless it is that kind's spare: by default **one empty spare per kind** is kept. For Upload, with `LARP_UPLOAD_HEAP_RETAIN` (on), up to `UPLOAD_LIMIT` = 8 empty upload heaps are kept as a burst reserve, cut down under RAM pressure (`retire_on_return`, `heaps.rs:655`).

**Deferred destruction** (`retire_heaps`, `heaps.rs:466`): destroying a heap can block for tens of milliseconds inside WDDM. So released heaps go to the `larp-heap-release` thread (below-normal priority, queue of 8 batches, at most 256 MiB pending, `MAX_DEFERRED_BYTES`). **But** if the upload reserve is reduced (RAM pressure) or **the card is at or above its target**, `reserve_release` refuses (`heaps.rs:428-441`) and the heap is destroyed **right there, on the calling thread**, to free memory at once.

**The once-a-second sweep** (`second`, `heaps.rs:379`):
- Samples RAM headroom (commit and physical). Under 2 GiB of either enters "low RAM" (leaves it only above 3 GiB) (`ram_pressure`, `heaps.rs:302`); low RAM also tells the pager to give back kept memory (`crate::pager::reclaim_kept`).
- Sets the upload spare limit (`upload_spares`, `heaps.rs:307`): 8 normally; 1 under low RAM; 0 under critical RAM (< 1 GiB) **or when shared (PC) video memory use is over 3/4 of its budget**.
- Trims idle `detile_gpu` resources, then releases cold empty upload heaps (idle 10 s, `UPLOAD_IDLE_MS`) one per tick, all eligible under pressure.
- `trim_idle_card_spare` (`heaps.rs:722`, called from elsewhere): on a tight-budget card at or above target, releases a Card/CardTilesFixed spare that has been empty 5 s; on any card past its budget, after 1 s.

### Part B: `staging.rs`, upload arenas
- A user (the fed heap, each of its 8 shards, its submit coalescer, buffer-object uploads in [[larp-gpu - shadow]]) owns a `Staging` behind its own lock (`staging.rs:92`).
- `cut(len)` (`staging.rs:213`): rounds to 16 bytes and appends to the current 16 MiB arena (`ARENA`). A piece over 4 MiB (`ARENA_PIECE_MOST`) gets an upload buffer of its own, which the caller retires after its copy.
- **It never makes memory itself** (that call may wait, and the submit thread waits on these locks). Instead it returns a `Want` (`staging.rs:277`); the user drops its lock, calls `Want::make` (`staging.rs:311`, which calls `Host::upload_buffer`, a 16 MiB piece of an upload heap from Part A), retakes the lock and cuts with `cut_from` (`staging.rs:253`). An extra arena made by a race becomes a spare.
- **Rewind rule:** an arena rewinds to 0 only when no piece in it is waiting and the highest submission that took a piece has finished (`Usage::reusable`, `staging.rs:82`). `taken(arena, number)` (`staging.rs:163`) is called by the submission that sends the copy.
- With `LARP_UPLOAD_TAILS=1` (off by default), when the current arena is full, the tightest unused tail of a busy arena is used before rewinding a free one (`next_arena`, `staging.rs:112`; from Whiskey v0.1.1).
- `trim(finished, now)` (`staging.rs:174`): spare arenas idle 5 s (`IDLE_MS`) or beyond 4 idle spares (`MAX_IDLE_ARENAS`) are given back (dropped outside the lock).
- `make_for_close` (`staging.rs:291`): when a whole arena cannot be made, retry with a buffer of exactly the piece's size.

### Part C: `ownedslab.rs`, copies of GPU-owned memory in shared heaps
- Switches: `LARP_COPY_SLAB` (on) for owned copies (`place`, `ownedslab.rs:194`) and `LARP_SHADOW_SLABS` (on) for small shadow buffers (`shadow_buffer`, `ownedslab.rs:215`), both read through `perf_flags::env_bool` (on unless `0`/`off`).
- 16 MiB heaps (`HEAP`), copies of at most 1 MiB (`LARGEST`), 64 KiB aligned. Copies are placed **one after another and a range is never reused**, so every copy starts zeroed exactly as a committed buffer would (`ownedslab.rs:11-14`).
- When a copy does not fit, a new heap is made and the old one is let go; each placed buffer holds its heap (`poolheap::hold`), so a heap is freed with its last copy.
- **Bound on waste** (`may_grow`, `ownedslab.rs:95`): a new heap is only made while heaps kept + 16 MiB <= 2 x (bytes of live copies + this copy) + 64 MiB (`SLACK`). Past that, copies are committed one by one until some are freed.
- Two separate slabs with separate budgets: VRAM (DEFAULT heaps) and shared PC memory (custom write-back L0 heaps) (`ownedslab.rs:177-185`, `properties`, `ownedslab.rs:233`). Heaps are counted in the `Copies` pool.
- The decision of VRAM versus PC memory for a copy is made by the caller ([[larp-gpu - shadow]], through `cardmem::may_place`), not here.

## File by file
- **`heaps.rs`** (1274 lines): kinds and sizes, the per-kind pools and growth state, fullest-first allocation, upload pre-growth worker, deferred heap destruction thread, RAM-pressure and upload-reserve policy, the once-a-second sweep, the idle card-spare trim, the `Piece` COM tag, `buffer`, `Tiles`/`tiles`, `fixed_kind`, `counts`. Tests (lines 741-1058): independent kind locks and coalescing; deferred-release byte cap and pressure bypass; heap names unique; upload gating does not block other kinds; OOM is temporary; upload burst spares; RAM thresholds; over-budget spare timeouts; spare-trim rules; fixed-tile heap routing; `LARP_CARD_HEAP_MB` parsing; one `#[ignore]` test needing a real D3D12 device; refill triggers; small cards get 64 MiB heaps.
- **`staging.rs`** (500 lines): `Piece`, `Arena`, `Usage`, `Staging` (`cut`, `cut_with`, `cut_from`, `taken`, `trim`, `next_arena`), `Want`/`Made`. Tests: tightest-tail choice, rewind/trim waiting for every piece and the highest fence, exact-size retry after a failed arena, close retries, spare expiry, trim limits.
- **`ownedslab.rs`** (471 lines): `Counts` (live, kept), `Book`, `Placed`, `fit`, `may_grow`, `Slabs::place_with_gone`, `place`, `shadow_buffer`, `make`. Tests: old heap released outside the lock, failed growth keeps placements, disabled path, shared vs VRAM properties, 64 KiB placement, a 200,000-copy churn test proving the 2x+64 MiB bound under short, staggered and permanent lifetimes.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `Kind` | `heaps.rs:87` | Card, Upload, ReadBack, Shared, CardTilesFixed |
| `heap_size_for`, `heap_size_of` | `heaps.rs:119`, `:155` | 64 vs 128 MiB, override, 4 MiB fixed |
| `take`, `take_or_grow`, `grow` | `heaps.rs:509`, `:549`, `:577` | Allocation and heap creation |
| `buffer` | `heaps.rs:1127` | A placed buffer (not zeroed) or `None` |
| `tiles`, `Tiles` | `heaps.rs:1238`, `:1202` | Heap memory for tile mappings |
| `put_back`, `retire_heaps` | `heaps.rs:666`, `:466` | Return and (deferred) destruction |
| `second`, `trim_idle_card_spare` | `heaps.rs:379`, `:722` | Periodic trimming |
| `ram_pressure`, `upload_spares` | `heaps.rs:302`, `:307` | RAM-based reserve policy |
| `Staging::cut` / `cut_from` / `taken` / `trim` | `staging.rs:213`, `:253`, `:163`, `:174` | Upload arenas |
| `Want::make` | `staging.rs:311` | Makes an arena or own buffer (no lock held) |
| `ownedslab::place`, `shadow_buffer`, `may_grow` | `ownedslab.rs:194`, `:215`, `:95` | Shared heaps for copies |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `LARP_CARD_HEAP_MB` | automatic (64 MiB on the owner's card) | 32, 64 or 128: VRAM buffer heap size | `heaps.rs:155-172` |
| `LARP_HEAP_GROW_ONE` | on | One heap creation per kind at a time; upload heaps made ahead | `perf_flags.rs:42` (used `heaps.rs:510`) |
| `LARP_UPLOAD_HEAP_RETAIN` | on | Keep up to 8 empty upload heaps as a burst reserve | `perf_flags.rs:69` (used `heaps.rs:391`, `:667`) |
| `LARP_UPLOAD_TAILS` | off | `1`: reuse the tightest busy arena tail before rewinding | `staging.rs:150-152` |
| `LARP_COPY_SLAB` | on | Owned copies in shared 16 MiB heaps | `ownedslab.rs:188-191` |
| `LARP_SHADOW_SLABS` | on | Small shadow buffers in shared heaps | `ownedslab.rs:216-219` |
| `HEAP` / `SMALL_CARD_HEAP` / `SMALL_CARD` | 128 / 64 MiB / 10 GiB | Heap sizes and small-card threshold | `heaps.rs:63`, `:113-114` |
| `MOST` | 32 MiB | Largest placed buffer | `heaps.rs:64` |
| `FIXED_TILE_HEAP` | 4 MiB | Ray tracing fixed-tile heaps | `heaps.rs:82` |
| `SPARE_IDLE_MS` / `OVER_BUDGET_IDLE_MS` | 5 s / 1 s | Card spare trim delays | `heaps.rs:68-70` |
| `UPLOAD_LIMIT` / `UPLOAD_IDLE_MS` / `UPLOAD_WAIT` | 8 / 10 s / 2 s | Upload reserve | `heaps.rs:289-291` |
| `MAX_DEFERRED_BYTES` / `REAPER_QUEUE` | 256 MiB / 8 | Background destruction limits | `heaps.rs:421`, `:468` |
| RAM thresholds | 2 GiB enter, 3 GiB leave, 1 GiB critical | Low-RAM policy | `heaps.rs:304`, `:316` |
| `ARENA` / `ARENA_PIECE_MOST` | 16 MiB / 4 MiB | Upload arena and own-buffer threshold | `staging.rs:32-34` |
| `MAX_IDLE_ARENAS` / `IDLE_MS` | 4 / 5 s | Arena trimming | `staging.rs:36-37` |
| `ownedslab` `HEAP` / `LARGEST` / `SLACK` | 16 MiB / 1 MiB / 64 MiB | Copy slabs | `ownedslab.rs:38-44` |

## Log messages
- "card buffer heap override: N MiB" / "LARP_CARD_HEAP_MB expects 32, 64 or 128, using automatic sizing".
- "heap growth failed, falling back to committed buffers" (warn, with kind, error, state). Seeing this on the owner's PC means VRAM or RAM ran out.
- "a buffer could not be placed in a heap of ours: committed instead (said once)".
- "host copies: no heap to place them in: each is made on its own (said once)" (`ownedslab.rs:264`).
- "host copies: a heap made for buffer copies" (debug, with `live_mb`, `kept_mb`).
- "perf: ... (LARP_...)" lines from `perf_flags::env_bool` show each switch's state at start.
- Heaps are named "placed buffer heap {Kind} gen=N bytes=N" for crash reports (DRED) (`heap_name`, `heaps.rs:569`).

## Performance
- **VRAM cost on the owner's card:** Card buffer heaps of 64 MiB plus one empty spare (64 MiB) kept unless the card is at target (then trimmed after 5 s idle). CardTilesFixed heaps of 4 MiB each. Owned-copy slabs bounded to 2x live + 64 MiB + one heap. Free space inside these heaps is counted as VODKA's ("free in the layer's heaps") in the account.
- **System RAM cost:** upload heaps 64 MiB each, up to 8 empty kept as reserve (512 MiB) when RAM is fine; 16 MiB arenas per staging user. With 64 GB RAM this is no concern.
- **CPU:** placing a buffer is a mutex, a `BTreeMap` first fit and one `CreatePlacedResource` (microseconds), against 1-3 ms for a committed buffer on some cards (`ownedslab.rs:4-8`). The fullest-heap search is linear over the kind's heaps (few on an 8 GB card).
- **Stutter source:** at or above the card target (where the owner's PC sits), emptied heaps are destroyed **synchronously on whatever thread gave the last piece back**, which may be a translator or submit thread; the comment at `heaps.rs:464` says this can take tens of milliseconds.

## Risks, bugs and oddities
1. **Synchronous heap destruction under VRAM pressure.** `reserve_release` returns `None` when the card is at or over target (`heaps.rs:434`), and `retire_heaps` then drops the batch on the caller's thread (`heaps.rs:473-476`). On a card that lives at its target (the owner's), every heap release becomes an inline WDDM call. Confidence high on behaviour, medium on how often it hitches.
2. **Placed buffers are not zeroed** (`heaps.rs:17-25`): any future caller that reads before writing would see old data. By design; documented. Low.
3. **Leaked piece on failed private data** is intentional (`heaps.rs:1181-1187`) and counted. Low.
4. **Upload reserve keyed on shared video memory** (`heaps.rs:308`): if the PC-shared GPU memory use passes 75% of its budget, upload spares go to 0 and every upload burst makes and frees heaps. With 64 GB RAM unlikely. Low.
5. **Ownedslab ranges are never reused** inside a heap (`ownedslab.rs:11-14`), so long-lived copies pin whole 16 MiB heaps; bounded by the 2x+64 MiB rule but up to that is waste in VRAM. Medium on an 8 GB card.

## How it could be improved
1. **Never destroy heaps inline on hot threads.** Under VRAM pressure, still hand the batch to the background thread but at normal priority and with a wait-free queue, or destroy at a known quiet point (after present). **[stutter] [low-end]** Impact medium, effort small.
2. **Try `LARP_CARD_HEAP_MB=32` on the 8 GB card.** Smaller VRAM buffer heaps empty sooner and the kept spare is half the size, giving 32 MiB+ back to textures; measure for extra `CreateHeap` calls. **[low-end]** Impact low to medium, effort small (env var).
3. **Reuse freed ranges in copy slabs when the freed copy is known zero-safe** (the caller re-uploads every byte), or zero reused ranges with a GPU clear; this would let slabs pack tighter on 8 GB cards. **[low-end]** Impact low to medium, effort medium.
4. **Make the card spare zero on tight cards at target** immediately rather than after 5 s idle, since VRAM is the bottleneck on the owner's PC and RAM is plentiful. **[low-end]** Impact low, effort small.
5. **Expose the heaps' counts** (`counts`, `heaps.rs:1263`) and free space on the overlay for tuning. **[maintainability]** Impact low, effort small.

## Related
- [[larp-gpu - video memory map (start here for VRAM)]]
- [[larp-gpu - card memory budget (cardmem, hostmem, placeline)]]
- [[larp-gpu - heapfeed (fed graphics heap)]]
- [[larp-gpu - poolheap (alias pool sharing)]]
- [[larp-gpu - shadow]]
- [[larp-gpu - host (submission and presents)]]
- [[00 Start here]]
