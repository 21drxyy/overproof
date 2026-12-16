---
crate: larp-gpu
files:
  - crates/larp-gpu/src/descriptor/stage.rs (3779 lines)
lines: 3779
tags: [audit, audit/larp-gpu, topic/descriptors, topic/views, topic/hot-path, topic/frame-submission]
aliases: [staged views, staging slots, staged region, kept views, Kept, FrameSet, per-frame views, order of lists, Live, retire, sweep, IDLE_FRAMES, LARP_STRIPED_SWEEP, changed, MOVED, SEQ, PLACED_TABLE, carried words, fed heap bytes, take, find, quick, staged region is full]
---
# Staged views: one host descriptor per record, shared by all lists

**In one paragraph:** When the game draws, it copies 32-byte view records into a small "descriptor table" for that draw. The PC heap cannot use those copies directly, so something must point the GPU at a real descriptor for each entry. Making a fresh PC descriptor at every draw would cost a lot of CPU. This file makes **one** host descriptor per distinct record, in a reserved "staged region" of 262,144 slots in the PC heap, and lets every command list point at that same slot. The hard part is knowing when a staged descriptor can be thrown away: lists already sent to the GPU may still read it. The file solves this with an "order of lists": every list that may read staged slots gets a serial number, and a staged view that ends waits until every list that could have seen it has finished. It also handles the flood of per-frame buffer views (made per thread, thrown away per frame) and lets views of bytes in the "fed heap" need no descriptor at all.

## At a glance
| | |
|---|---|
| Job | Make, find, share and safely retire host descriptors for the records in draw tables |
| Runs on | Recording threads (`take`, `find`, `quick` at every table bind), the game's threads (`carry` at view creation), whatever thread changes host buffer copies (`changed`, under the copies' table lock), the submit thread (`sweep` before each submission) |
| Hot path? | **Yes.** Every table entry of every draw goes through `quick`/`take`. The common case is lock-free |
| Depends on | [[larp-gpu - descriptor (view records and title heaps)]], [[larp-gpu - descriptor host (host view heaps)]], `crate::shadow`, `crate::texevents`, `crate::mips`, `crate::pieces`, `crate::regions`, `crate::frame`, `crate::host::retire` |
| Used by | `crate::draw` (`table_lists`, `Built`, `Memo`, `readable`), `crate::shadow` (`changed`), `crate::texevents` (`left`, `mips_changed`), `crate::resource` |

## How it works

### 1. The staged region
- The first shader-visible view heap hands over slots `dynamic_base + SINGLES .. + STAGED` (262,144 slots) via `use_region` (`crates/larp-gpu/src/descriptor/stage.rs:208-233`). A second view heap gets none (warning).
- Each thread grabs slots in blocks of 256 (`BLOCK`, `:137`) into its own list (`Mine::slot`, `:2354-2380`): first from its own spares, then from the shared free list, then fresh slots from the region. When the region is exhausted the thread warns once and views are made in the list's own single slots instead (`Got::Direct`).

### 2. Kinds of records and where their staged view is kept
- **Table entries** (views of resource objects): a `Table` of 1,024 pages x 4,096 `Entry`s indexed by the record's index (`TABLE`, `:1036-1076`). Each `Entry` has one atomic key word (generation + slot + a texture flag), a last-used frame, a pointer to the kept view and a mutex used only while making (`:1018-1035`).
- **Placed views whose end is told** (placed textures, mip handles, pieces of streamed buffers): given an entry in a second table `PLACED_TABLE` at the game's write (`named`, `:1249-1273`); the entry number and generation ride in the record's carried words (`entry_words`, `:1436-1438`). `left` (`:1283-1304`) ends entries when what lies at the address goes away.
- **Other placed views** (no end is ever told): kept in 64 hash-map shards by the record words (`SHARED`, `:1309-1311`) and in a range index (`RANGED_PLACED`, `:1317`).
- **Per-frame buffer views** (placed buffer views inside the game's graphics heap, made anew every frame): made at the game's write by the calling thread into a slot of that thread's **FrameSet** for this frame; the record carries the slot, the set's serial and a check word (`carry`, `:2166-2224`; `carried_words`, `:1416-1426`).
- **Bytes of the fed heap**: raw or structured placed views whose bytes lie in the graphics heap that `crate::heapfeed` copies to video memory get **no descriptor at all**: the record carries the address and length, and the list names them by offset in the heap view (`carry` -> `bytes_words`, `:2193-2199`; `carried_bytes`, `:1464-1471`). Counted by reason in `ways` (`:2646-2728`).

### 3. Using a record at a bind
- `quick` (`:1370-1401`): one or two atomic loads, no lock. A table-entry record checks its entry's key; a placed record checks the carried entry or the carried slot's owner.
- `take` (`:1634-1649`): find or make. For table entries `take_kept` (`:1760-1829`) first reads lock-free (`kept_answering`, `:1727-1733`), otherwise locks the entry, makes the view once (`make_kept`, `:2050-2153`), publishes the view pointer then the key (`put_kept`, `:1739-1751`), and retires whatever it replaced. `take_entry` (`:1836-1908`) does the same for `PLACED_TABLE`; `take_placed` (`:1919-2024`) handles per-frame fallbacks and the shared maps.
- `find` (`:1653-1674`): look only, never make.
- Results are `Got` (`:1613-1627`): `Staged` slot, `Direct` (make at a single slot), `Refused` (null of its kind), `Unavailable` (upload not possible now: retry next bind), `Gone` (null slot), `Other` (constant views and samplers that the list makes itself).
- `make_kept` creates the descriptor through `host::make_resolved` into the staging slot (via the CPU shadow), stores the raw-view shift, the resolved buffer copy (so later binds need no lookup) and, for textures, what a use would find (`TextureUse`) (`:2078-2152`). The game's own null views (views of resource 0) are staged as host nulls (`of_nothing`, `:2442-2444`).

### 4. Invalidation: when a staged view stops being right
A staged view is valid until one of these is told (module comment `:14-33`):
- The game releases the resource (`forgot`, `:2387-2392`; `retire_released`, `:2427-2436`).
- The host copy that answers for an address range changes (`changed`, `:768-853`). This bumps `SEQ`, logs the change (up to 2^18 kept, `CHANGES`), clears keys of kept views whose range meets it (range index `Ranged`, `:1100-1222`, bucketed by size class with a coarse "near" block filter), marks kept-by-address views as met, and clears the owner of per-frame slots that meet it. Per-frame sets are skipped quickly with a min/max plus 256-bit Bloom filter per set (`RangeFilter`, `:298-377`); a benchmark test shows the speedup.
- A mip handle's texture changes (`mips_changed`, `:715-743`), tracked with 16,384 version stripes instead of `SEQ` so mip swaps do not invalidate unrelated buffer memos (`:687-692`).
- A view made while a change happened checks itself after publishing (`met_while_made`, `:2028-2031`).
- `MOVED` (`:867-876`) counts every invalidation so `crate::draw` can tell whether a cached list must be walked again.

### 5. The order of lists (safe retirement)
- A draw state becomes **live** (`Live::begin`, `:645-654`) before its first look at a staged view, getting the next serial under the global `ORDER` mutex (`:529`). It ends when its submission has run, or it is reset or dropped (`Live::end`, `:662-673`).
- A view that ends is first made unreachable (key cleared / removed from its map / owner cleared), then `retire` stamps it with the current serial (`:589-627`). It is really freed (slot nulled and returned, host resource handed to `crate::host::retire`) only when no live list has a serial at or below the stamp (`Order::ready`, `:534-543`).
- This is why a list can read staged views through plain pointers with no locks or reference counts (`Taken`, `live_ref`, `:1518-1610`).
- If more than 65,536 ended items wait (`WAITING_MOST`, `:630`), a warning says one old list is holding everything back.
- On drop, a kept view's slot is overwritten with a null of the right kind before returning it (`Kept::drop`, `:1004-1013`); a FrameSet's slots likewise (`Ended::drop`, `:558-581`).

### 6. Per-frame sets
- Each thread has `Mine` (`:2228-2260`): spare slots, its current `FrameSet`, a fallback map of views it made at binds, and the graphics heap's address runs.
- A new set begins at each new frame or after 32,768 views (`FRAMED_MOST`, `:145`; `Mine::begin`, `:2271-2281`). Dropping the old set clears its slot owners and retires it as one unit.

### 7. Sweep (garbage collection), on the submit thread
- `sweep` (`:2543-2624`) runs before submissions. By default every 4 frames it walks **all** live pages of both tables and all 64 shards, letting go views unused for 4 frames (`IDLE_FRAMES`, `SWEEP_FRAMES`, `:140-141`) or no longer answering, and ends per-frame sets of threads that stopped making views (after 16 frames).
- With `LARP_STRIPED_SWEEP=1` (`:2546-2547`) the same work is split into four stripes, one per frame (`Sweep`, `:2488-2513`, adapted from Whiskey v0.1.1), so no single frame pays for the whole sweep.

## File by file
- **`descriptor/stage.rs`**: everything above, plus diagnostics counters (`N`, `:2733-2796`) and a long report (`line`, `:2826-2980`), and the always-available `ways::report` for `LARP_CARD_TIMES`. Tests (`:2982-3779`): idle windows start at publication; idle claims recheck under the lock; idle extraction keeps the boundary and defers release; striped sweep visits each page/shard once per cycle and bounds retention; skipped frames catch up; one submitter claims a frame; failed uploads return only the unpublished slot; kept drop writes a null from the retained resource (GPU, ignored); batched mip changes match point changes; mip exchanges catch concurrent makings without touching buffer history; Bloom range filter has no false negatives (edge, random and concurrent tests); `forget` retires outside the `VIEWS` lock and only after the last live list (runs in a child process); `forgot_in` keeps newer generations; a benchmark of the set filter.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `use_region` | `stage.rs:208` | Receives the staged slot range |
| `quick` | `stage.rs:1370` | Lock-free "which slot shows this record" |
| `take` / `find` | `stage.rs:1634`, `:1653` | Find-or-make / find-only for a live list |
| `take_kept`, `take_entry`, `take_placed` | `stage.rs:1760`, `:1836`, `:1919` | Per-kind paths |
| `make_kept` | `stage.rs:2050` | Builds a staged host descriptor |
| `carry` | `stage.rs:2166` | At the game's write: per-frame view, entry, or fed bytes |
| `changed` | `stage.rs:768` | Invalidates views over a changed address range |
| `mips_changed`, `left`, `forgot` | `stage.rs:715`, `:1283`, `:2387` | Other invalidations |
| `Live` | `stage.rs:640` | A list's place in the order of lists |
| `retire` / `retire_all` | `stage.rs:589`, `:594` | Deferred freeing of ended views |
| `sweep` | `stage.rs:2543` | Idle collection on the submit thread |
| `FrameSet`, `Mine` | `stage.rs:386`, `:2228` | Per-thread per-frame views |
| `Ranged` | `stage.rs:1100` | Size-class range index |
| `RangeFilter` | `stage.rs:298` | Bloom filter for per-frame sets |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `LARP_STRIPED_SWEEP` | off | `1` spreads the 4-frame sweep over 4 frames | `stage.rs:2547` (once) |
| `LARP_CARD_TIMES` | off (read in `crate::cardzones`) | Enables `ways` counting and its info line | `stage.rs:2669` |
| `BLOCK` | 256 | Staging slots a thread takes at once | `stage.rs:137` |
| `IDLE_FRAMES` | 4 | Frames unused before a kept view is let go | `stage.rs:140` |
| `SWEEP_FRAMES` | 4 | Sweep period (frames) | `stage.rs:141` |
| `FRAMED_MOST` | 32,768 | Views per per-frame set before a new set | `stage.rs:145` |
| `LOG` (`STREAM_HISTORY`) | 262,144 | Change history kept | `stage.rs:148` |
| `MET_LOOK` | 4,096 | Max history a single check scans | `stage.rs:150` |
| `SHARDS` | 64 | Maps for placed views kept by address | `stage.rs:1309` |
| `WAITING_MOST` | 65,536 | Ended items before a warning | `stage.rs:630` |
| `PAGE` x `PAGES` | 4,096 x 1,024 | Table capacity (about 4.2 million entries) | `stage.rs:1036-1037` |

## Log messages
- `staged views: a second shader-visible view heap, the lists of its tables name single slots, not staged views` (warn): only one view heap can use staging.
- `staged views: the staged region is full; views are made at single slots of their lists` (warn once): all 262,144 staged slots are in use. Lists then use the 131,072 single slots, which can run out too ("no free run" in the host note). Likely cause: a list that stays live (next message).
- `staged views: ended views and sets wait for a list made live that many lists ago, their slots are not given back while it is live` (warn once): a list never ended, so nothing is being recycled.
- `placed buffer views at the title's making (LARP_CARD_TIMES), per frame over N frames: ...` (info, with `LARP_CARD_TIMES`): how many per-frame buffer views were served as fed-heap bytes (no descriptor) versus made as views.
- Diagnostics only: the long `staged views per frame...`, `views of per-frame memory per frame...`, `the order of lists...` lines.

## Performance
- The common bind is lock-free: `quick` is one or two atomic loads; `take_kept` on a hit is a load plus a pointer check, and `touch` writes the used frame at most once per frame per view (`:1703-1709`).
- Locks that remain: the per-entry mutex only while making; the per-thread `Mine` mutex on per-frame paths; the global `ORDER` mutex at every list's begin and end and at each retirement; `RANGED` / `RANGED_ENTRIES` / `RANGED_PLACED` mutexes when a ranged view is made and on every `changed`; shard RwLocks for placed views.
- `changed` runs **while `crate::shadow` holds its buffers table write lock** (`:762-767`, comment at `:293-297`), so its cost delays every thread that needs a buffer copy. The Bloom filter and size-class index exist to keep it short.
- The default full sweep every 4 frames walks every live page (4,096 entries each) and all 64 shards on the submit thread: a periodic CPU spike on the thread that feeds the GPU. On a 6-core CPU at 15-25 fps it is probably small next to GPU time, but it lands every 4th frame.
- Staged views hold their host resources until retired; a long-lived list delays all retirement (video memory held longer).
- RAM: table pages are 4,096 entries of about 40 bytes, made on demand; history logs are a few MB.

## Risks, bugs and oddities
- **A stuck live list stops all recycling** (`retire_all`, `:612-623`): staging slots fill, then single slots, then binds drop (missing draws). Only a once-only warning. Confidence medium that it would show as a progressive slowdown or missing objects in a very long session if it ever happens.
- **`IDLE_FRAMES` is in frames, not time**: at 15 fps a view lives 270 ms unused; at 120 fps only 33 ms, causing more re-creation churn on fast PCs. Low impact for the owner.
- **Sweep spike on the submit thread** (`:2543-2624`) with the default unstriped mode. Confidence medium that it is measurable; low that it matters while GPU-bound.
- `retire` relies on every `Live` ending; `Live` ends on drop (`:676-680`), which is robust.
- `Taken` uses raw pointers kept valid only by the order of lists (`live_ref`, `:1534-1539`); correctness depends on every caller holding a live `Live` during use. The debug assertions check this only in debug builds (`:1635`, `:1654`).

## How it could be improved
1. **Turn on striped sweep by default, or try it** [stutter]. Set `LARP_STRIPED_SWEEP=1` and compare frame-time spikes every 4th frame. It is already tested (`:3051-3132`). Impact low-medium, effort small (just an environment variable to test).
2. **Make the idle window time-based** [low-end]. Use milliseconds (for example 250 ms) instead of 4 frames so high-fps machines do not churn and low-fps machines do not hold memory needlessly. Impact low, effort small.
3. **Release staged holds early under video-memory pressure** [low-end] [stutter]. When the memory budget is near full (owner sees about 96%), sweep with a shorter idle window so retired textures can be freed or evicted sooner. Impact medium on 8 GB cards, effort medium.
4. **Warn with numbers when the staged region passes 75%** [stability]. Today only "full" is logged; an earlier warning with the oldest live list's age would point at leaks before draws drop. Impact low, effort small.
5. **Move `changed` work out of the shadow write lock** [stutter]. Record the range under the lock and do the index walks after it (the `SEQ` log already lets makers detect changes). Impact low-medium, effort medium, needs care.

## Related
- [[larp-gpu - descriptor (view records and title heaps)]]
- [[larp-gpu - descriptor host (host view heaps)]]
- [[larp-gpu - descriptor tables and freed slots (tablefill, slotfree, tableslots)]]
- [[larp-gpu - draw]], [[larp-gpu - shadow]], [[larp-gpu - heapfeed]], [[larp-gpu - texevents]], [[larp-gpu - mips]], [[larp-gpu - pieces]]
