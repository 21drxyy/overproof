---
crate: larp-gpu
files:
  - crates/larp-gpu/src/pager.rs (3403 lines)
lines: 3403
tags: [audit, audit/larp-gpu, topic/streaming, topic/memory, topic/allocator, topic/pop-in]
aliases: [streamed memory allocator, stream pager, xmem pager, pager arena, buddy allocator, warm pool, elastic budget, stream budget, category budgets, g_mem_stream_pool_used, g_mem_stream_pool_budget, g_mem_stream_starved, alloc_map, free_map, LARP_ARENA_KEEP, --stream-budget, streamed memory per frame, broken invariant]
---
# The streamed memory allocator (the game's "pager", replaced)

**In one paragraph:** When the game streams the open world in (textures, meshes, buffers loaded from disk as you move), it asks its own "pager" for memory to put them in. On the console that pager maps physical memory pages into two address windows with special system calls. Overproof replaces those pager functions completely: one big reserved block of ordinary PC memory (the **arena**) serves both windows, and this file hands out pieces of it, gives them back, keeps the game's streaming budget counters exactly as the game expects, and decides how much memory the game's streaming *categories* may use. It also contains the **elastic budget** (lets the game borrow extra streaming memory for a moment when a new scene loads) and a **warm pool** (keeps recently freed memory committed so the next load does not pay for a Windows call). On a GPU-limited 8 GB card this file matters for pop-in: it decides how small the game thinks its streaming budget is.

## At a glance
| | |
|---|---|
| Job | Hand out and take back streamed memory (blocks of 64 KiB pages, or 4 KiB slots), keep the game's budget counters, scale category budgets to the card, grow/shrink the budget per frame |
| Runs on | The game's streaming threads (each `alloc_map`/`free_map` call), the card-memory pressure tick once a frame (`elastic_tick`), the host's low-RAM sweep (`reclaim_kept`), the frame-line logger |
| Hot path? | Yes for streaming: every resource map the game loads or frees comes through `alloc_map`/`free_map` under the game's own pager lock. Not per draw. |
| Depends on | Windows `VirtualAlloc`/`VirtualFree`; the storage queue's "is a read still writing here" callback (`IN_FLIGHT`); [[larp-gpu - cardmem]] figures; [[larp-gpu - host (submission and presents)]] (`available_commit_headroom`, `adapter_memory`, `on_wine`); [[larp-gpu - heaps]] (`low_ram`) |
| Used by | `apps/larp/src/hooks.rs:1038` (`open`), `hooks.rs:1059` (`alloc_map`), `hooks.rs:1065` (`free_map`), `hooks.rs:1233` (`install`); [[larp-gpu - pieces (streamed buffers on the card)]] (`in_arena`); [[larp-gpu - cardmem]] (`pressure_sample`, `elastic_tick`, `cardmem.rs:470-476`); [[larp-gpu - heaps]] (`reclaim_kept`, `heaps.rs:384`); [[larp-gpu - rt]] (`meets_window`); [[larp-gpu - resource (heaps, resources, host textures)]] (`in_arena`) |

## How it works

### 1. Words used here
- **Arena**: one reservation of address space the size of the game's streaming window, made in the title's own address range (`pager.rs:15-21`). *Reserved* means the addresses exist but no RAM backs them yet; *committed* means Windows has backed them with RAM/pagefile.
- **Page**: 64 KiB (`PAGE`, `pager.rs:94`). **Slot**: 4 KiB, 16 per page (`SLOT`, `pager.rs:95`).
- **Chunk**: one piece of a *resource map*, the game's request structure (`chunk()`, `pager.rs:1273`: 24 bytes `{source, destination, size}` starting at +16; virtual (CPU) chunks first, then physical (GPU) chunks).
- **Block**: a power-of-two run of pages from the buddy allocator, for a chunk of 61,442 bytes or more (`BIG`, `pager.rs:98`).
- **Small page**: a 64 KiB page cut into 16 slots for small chunks; CPU and GPU chunks never share one (`pager.rs:43-46`, `Small`, `pager.rs:688`).

### 2. Setup: `install` and `open`
1. Before the game runs, the front end calls `install(title, in_flight, budget)` (`pager.rs:410-414`). `title` holds the addresses of the game's own lock and counters inside its image (`Title`, `pager.rs:318-334`): `g_xmem_pager_lock` plus its lock/unlock functions, `g_mem_stream_pool_used`, `g_mem_stream_pool_budget`, `g_mem_stream_starved`, a peak counter, and the 10 category budgets (`CATEGORIES`, `pager.rs:337`). `budget` is the launch option `larp run --stream-budget <MB>` (`apps/larp/src/run.rs:292`).
2. In place of the game's `xmem_pager_init`, `open(base, len)` (`pager.rs:554-582`) closes any old arena (waiting for in-flight decommits, `pager.rs:537-545`), builds a fresh `State` (`pager.rs:878-905`), publishes the window through a seqlock (`ArenaPublication`, `pager.rs:348-386`; readers never take a lock), then:
   - `lower_categories()` scales the category budgets (section 7),
   - `elastic_arm()` sets the elastic budget's floor and ceiling (section 8),
   - tells [[larp-gpu - rt]] the window exists (`pager.rs:581`).
3. If the arena could not be reserved, `not_reserved` logs an error and the windows stay unset (`pager.rs:586-592`).

### 3. Handing out a resource map: `alloc_map`
`alloc_map(map)` replaces `xmem_pager_alloc_resource_map` (`pager.rs:1544-1575`). All chunks get memory, or none do.
1. Sample the warm-pool cap **before** taking any lock (`cached_warm_cap`, `pager.rs:149-170`).
2. Take the **game's own pager lock** through its own functions (`Locked::take`, `pager.rs:601-609`), then this module's `STATE` mutex (`pager.rs:833`).
3. `alloc_map_locked_inner` (`pager.rs:1593-1681`):
   - Adds up the budget for all big chunks, each rounded up to 64 KiB, with overflow checks (`pager.rs:1599-1614`). An overflow is treated as a budget refusal.
   - Checks the total against the game's budget (`Locked::allows`, `pager.rs:643-651`). A refusal sets the game's `g_mem_stream_starved` byte (`pager.rs:652-655`), which is how the game learns it must shed streamed content.
   - Charges that total to `g_mem_stream_pool_used` up front (`pager.rs:1618`).
   - For each chunk: under 61,442 bytes → slots in a small page (`State::slots`, `pager.rs:1178-1200`); otherwise a block (`State::block`, `pager.rs:1113-1123`). The address goes into the chunk's destination field (`pager.rs:1638`).
   - If any chunk fails, everything already handed out is given back in reverse order and the up-front charge is returned (`pager.rs:1641-1666`).
   - On success it updates the peak (`pager.rs:1676`) and writes the first chunk's address as the map's base at +8 (`pager.rs:1679`).
4. After unlocking, pending decommits are run **outside** both locks (`finish_decommits`, `pager.rs:273-313`).
5. If the failure was "no room, but the warm pool is holding memory that would coalesce", it evicts the whole warm pool and retries, at most 2 extra times (`MAX_RECLAIM_RETRIES`, `pager.rs:124`; `pager.rs:1556-1567`).
6. On a final refusal, `backoff_refusal` counts a per-thread streak; after 16 refusals of the same kind with no memory freed in between it calls `std::thread::yield_now()` (`pager.rs:1431`, `pager.rs:1487-1503`, `pager.rs:1524-1528`). The game then retries on its own. (A real timed wait on a condition variable exists but is compiled only in tests, `pager.rs:1349-1371`, `pager.rs:1507-1515`.)

### 4. Blocks: the buddy allocator and the warm pool
- `order_for(bytes)` rounds a chunk up to a power of two of pages (`pager.rs:768-771`). Orders go to 20 (`MAX_ORDER`, `pager.rs:100`), so up to 64 GiB blocks.
- **Only the pages the chunk needs are committed and charged**, not the whole power of two (`pager.rs:1111-1123`). A 3-page chunk reserves a 4-page buddy block but commits 3 pages.
- `take_pages` (`pager.rs:1019-1059`):
  1. `settle_for_take` first: inherited pages and resting blocks whose storage read finished go back to circulation (`pager.rs:1009-1017`).
  2. **Warm pool hit**: the newest freed block of the same order (LIFO, `WarmPool::pop_for`, `pager.rs:241-245`). If it has fewer committed pages than needed, only the missing tail is committed (`pager.rs:1027-1031`); if more, the extra tail is queued for an off-lock decommit (`pager.rs:1032-1040`).
  3. **Miss**: the buddy gives the lowest free address that fits (`Buddy::take`, `pager.rs:742-751`), then `commit` calls `VirtualAlloc(MEM_COMMIT)` (`pager.rs:1062-1082`).
- `Buddy::give` merges a freed block with its buddy repeatedly (`pager.rs:753-763`).
- **Warm pool** (`WarmPool`, `pager.rs:220-268`): freed blocks stay committed, one LIFO queue per order. When the pool's bytes exceed the cap, the oldest block across all orders is evicted (only the 21 queue heads are compared, `pager.rs:247-259`) and queued for decommit.
- The cap (`pager.rs:105-112`, `pager.rs:129-170`):
  - 512 MiB normally; 128 MiB when Windows' commit headroom is under 6 GiB; 0 under 3 GiB; 0 when the host's low-RAM flag is set (`pager.rs:157-159`).
  - Headroom is re-read at most every 250 ms, and only by a thread that wins a `try_lock` (others reuse the last sample) (`pager.rs:161-168`).
  - `LARP_ARENA_KEEP` (MB) is a ceiling on top: the result is `min(headroom cap, LARP_ARENA_KEEP)` (`pager.rs:169`). See Risks: it can only lower the cap.

### 5. Small chunks: slots
- `slots_for(size)` = size / 4 KiB rounded up, clamped 1..16 (`pager.rs:1685-1687`). A 0-byte chunk still takes one slot so its address is its own.
- For up to 15 slots, the lowest small page (of the same CPU/GPU class) whose **longest free run** is long enough is found through an index `runs[class][run length]` (`pager.rs:1179-1190`, `index`/`set_small`, `pager.rs:1155-1173`), and the first fitting run in it is taken (`first_fit`, `pager.rs:714-717`).
- Otherwise a new page is taken; that adds 64 KiB to the game's used counter, if the budget allows (`pager.rs:1191-1199`).
- `unslot` (`pager.rs:1207-1266`) frees slots. A one-page block can be converted into a small page first (the game frees part of a page it got whole, `pager.rs:1219-1235`). An emptied small page goes back (warm pool or decommit), returns 64 KiB to the game's count, and tells [[larp-gpu - texevents]] the page was "unmapped" (`pager.rs:1255-1264`).

### 6. Giving back: `free_map`, `trim`, resting blocks
- `free_map(map)` replaces `xmem_pager_free_resource_map` (`pager.rs:1696-1754`). If the map has a page count at +2 (`small_pages`), its last virtual chunk is trimmed to that many slots instead of freed (`trim`, `pager.rs:1767-1809`).
- Each block release (`unblock`, `pager.rs:1127-1153`) is checked: the address must be the start of a live block of the same CPU/GPU kind and page count, or it is refused and reported as a **breach** (an allocator invariant broken; first 64 logged as errors, `breach`, `pager.rs:1813-1821`). Releases also tell [[larp-gpu - pieces (streamed buffers on the card)]] and [[larp-gpu - rt]] that the memory is gone (`pager.rs:1150-1151`, `pager.rs:1249-1250`). GPU blocks tell [[larp-gpu - texevents]] they were unmapped (`unmap_block`, `pager.rs:1756-1760`).
- `release_used` saturates instead of wrapping, so a bad count cannot turn into a near-infinite charge (`pager.rs:631-637`).
- **Storage reads in flight**: before freed memory is reused, cached or decommitted, `written()` asks the storage queue (`IN_FLIGHT`, set by `install`) whether a disk read the layer is serving still writes into it (`pager.rs:967-978`). If yes, the block goes to `resting` instead (`pager.rs:989-991`) and is re-checked at every later take (`pager.rs:1009-1017`).
- After freeing, waiting threads are woken by kind: budget freed wakes everyone; slots freed wake only waiters that would now fit (`notify_freed`, `pager.rs:1433-1442`; the generation counters `FreeSignal`, `pager.rs:1309-1376`).

### 7. Category budgets (auto stream budget)
The game splits its streaming pool into 10 categories, each with its own budget, set by the console model it detects. When a category goes over budget, the game lowers the level (detail) caps of its lowest-priority owners in it (`pager.rs:452-454`). That is pop-in/blurriness by design.
- `auto_category_target(asked, process_budget, physical, nvidia_wine)` (`pager.rs:426-441`):
  - `--stream-budget` given → that target.
  - Else, a card with 10 GiB or more → no change.
  - Else → **one third of the smaller of the card's dedicated memory and the process's video-memory budget**, rounded down to 64 KiB.
  - NVIDIA under Wine/Proton → that third capped at 3000 MB on any card size (`NVIDIA_WINE_MOST`, `pager.rs:444`) because bigger budgets crashed the Linux driver (`pager.rs:420-425`).
- `lower_categories` (`pager.rs:467-502`) scales **each category** by `target / native pool` (`scale_categories`, `pager.rs:510-529`) but deliberately keeps the native total pool, because some loads (opening the map or phone) must fit even after categories shrink (`pager.rs:456-461`; test `pager.rs:2174-2193`).
- **On the owner's RTX 2070 8 GB** (Windows, no Wine): physical 8 GiB < 10 GiB, so the target is about a third of the DXGI budget (typically ~7 to 7.5 GB on an 8 GB card, so roughly 2.3 to 2.5 GB) (unsure of the exact DXGI budget). The test at `pager.rs:2356` gives 2730 MB for a full 8 GiB budget. The game's categories are scaled down to that fraction of the native pool.

### 8. The elastic budget
(`pager.rs:1900-2003`, LarpCity PR #5691.) A new scene asks for a lot at once while the old one is still held.
- Floor = the game's own pool budget, ceiling = the arena's size if larger (`elastic_arm`, `pager.rs:1933-1939`).
- Once per frame (`elastic_tick`, `pager.rs:1971-1989`, called from `cardmem.rs:476`):
  - If the game was refused for budget this frame **and** the card's use minus free room in the texture heaps plus 32 MiB is still under the card's target, the budget rises by 32 MiB (`ELASTIC_STEP`, `pager.rs:1927`; `elastic_next`, `pager.rs:1957-1959`).
  - After 300 calm frames (`ELASTIC_CALM`, `pager.rs:1928`), or when the card is past its target, it falls 32 MiB per frame, never below what the pool uses (rounded up to a step) (`pager.rs:1960-1964`).
  - The new value is re-checked under the game's lock so a hand-out that raced the tick is respected (`apply_elastic_step`, `pager.rs:1993-2003`; test `pager.rs:2125-2140`).
- `pressure_sample` gives [[larp-gpu - cardmem]] the running totals of budget vs space refusals (`pager.rs:1871-1898`).

### 9. Arena re-opening and retired pages
Pages that could not be decommitted (a storage read still writing, or `VirtualFree` failed) when an arena closes are remembered in `RETIRED_PAGES` (`pager.rs:118`, `retire_pages`, `pager.rs:179-183`). A later arena overlapping them **inherits** them: the buddy skips them (`Buddy::new`, `pager.rs:726-739`) until they are safely decommitted (`settle_inherited`, `pager.rs:999-1007`; `State::new`, `pager.rs:878-905`). `Drop for State` cleans everything up (`pager.rs:855-875`).

### 10. Low-RAM sweep
`reclaim_kept()` (`pager.rs:840-853`), called by the host's low-RAM sweep (`heaps.rs:384`): skips if the pager is busy (`try_lock`), and decommits at most 16 warm/inherited blocks per call.

## File by file
**`crates/larp-gpu/src/pager.rs`** (3403 lines). Lines 1-86: the design comment. 88-313: constants, warm-cap logic, decommit batching (`PendingDecommit`, `DecommitGuard`, `WarmPool`, `finish_decommits`). 315-602: the game's counters (`Title`), the arena publication seqlock, `install`, auto category target, `lower_categories`, `scale_categories`, `open`/`not_reserved`. 594-666: `Locked`, the wrapper around the game's own lock. 668-1266: blocks, small pages, `Buddy`, `State` and all its methods (take, give, commit, decommit, slots, unslot). 1268-1681: refusal signalling (`FreeSignal`, `RefusalKind`, back-off) and `alloc_map`. 1683-1821: `free_map`, `trim`, `breach`. 1823-1898: per-frame counters and pressure totals. 1900-2003: the elastic budget. 2005-2071: the frame line `line()`. 2073-3403: tests, which cover: elastic budget maths and the lock re-check; category scaling keeps the native pool; budget checks for small pages; rollback keeps earlier slots; overflow rejection of huge sizes; auto category target for small cards and NVIDIA-under-Wine; warm-pool LIFO and global-oldest eviction; reuse without commit churn; growing/shrinking reuse; headroom-driven eviction; storage destinations kept committed until written; seqlock publication never tears; reopen at same/shifted base; failed decommits; races between a tail decommit retry and a free; bounded reclaim; refusal back-off and wake-ups.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `install` | `pager.rs:410` | Stores the game's lock/counter addresses, the storage in-flight callback, the `--stream-budget` |
| `open` | `pager.rs:554` | Arena reserved: new state, publish window, scale categories, arm elastic budget |
| `alloc_map` | `pager.rs:1544` | Replaces `xmem_pager_alloc_resource_map`; all-or-nothing, with reclaim retries |
| `free_map` | `pager.rs:1696` | Replaces `xmem_pager_free_resource_map`; trims, frees, wakes waiters |
| `State::take_pages` | `pager.rs:1019` | Warm hit or buddy block, commit only needed pages |
| `State::give` | `pager.rs:981` | Freed block → resting (read in flight), warm pool, or decommit |
| `State::slots` / `unslot` | `pager.rs:1178` / `1207` | Small chunks in 4 KiB slots |
| `Buddy` | `pager.rs:721` | Power-of-two page allocator, lowest address first |
| `WarmPool` | `pager.rs:220` | LIFO per order, evicts globally oldest |
| `cached_warm_cap` | `pager.rs:149` | Warm cap from commit headroom, low-RAM flag and `LARP_ARENA_KEEP` |
| `auto_category_target` | `pager.rs:426` | Third of card memory on cards under 10 GiB |
| `lower_categories` / `scale_categories` | `pager.rs:467` / `510` | Scale the 10 category budgets |
| `elastic_next` / `elastic_tick` | `pager.rs:1946` / `1971` | Grow/shrink the pool budget by 32 MiB a frame |
| `pressure_sample` | `pager.rs:1892` | Cumulative refusals and pool use for [[larp-gpu - cardmem]] |
| `reclaim_kept` | `pager.rs:840` | Low-RAM sweep, at most 16 decommits |
| `in_arena` / `meets_window` | `pager.rs:401` / `394` | Lock-free range tests |
| `breach` | `pager.rs:1813` | Logs a broken allocator invariant |
| `line` | `pager.rs:2007` | Per-frame debug line (every build) |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `LARP_ARENA_KEEP` (MB) | unset (= 512 MiB) | Upper limit for the warm pool. Can only lower it below the headroom cap (`min`) | `pager.rs:141`, applied `pager.rs:169` |
| `larp run --stream-budget <MB>` | none | Category-scaling target; overrides the auto third | `apps/larp/src/run.rs:292` → `pager.rs:413` |
| `WARM_CAP_NORMAL` / `LOW` / `CRITICAL` | 512 MiB / 128 MiB / 0 | Warm pool caps by commit headroom | `pager.rs:105-109` |
| `HEADROOM_LOW` / `HEADROOM_CRITICAL` | 6 GiB / 3 GiB | Headroom thresholds | `pager.rs:110-111` |
| `HEADROOM_REFRESH` | 250 ms | How often headroom is re-read | `pager.rs:112` |
| `MAX_RECLAIM_RETRIES` | 2 | Extra attempts after evicting the warm pool | `pager.rs:124` |
| `NVIDIA_WINE_MOST` | 3000 MB | Cap of the auto target on NVIDIA under Wine | `pager.rs:444` |
| 10 GiB threshold | 10 GiB | Cards at or above it get no auto category scaling | `pager.rs:437` |
| `ELASTIC_STEP` / `ELASTIC_CALM` | 32 MiB / 300 frames | Elastic budget step and calm period | `pager.rs:1927-1928` |
| `REFUSAL_SPIN_THRESHOLD` | 16 | Refusals in a row before a thread yields | `pager.rs:1431` |
| `BIG` | 61,442 bytes | Smallest chunk that gets a block | `pager.rs:98` |

## Log messages
- `streamed memory: the native total pool stays X MB; category target Y MB (--stream-budget | auto for this card's memory), category budgets from [...] MB to [...] MB` (info, `pager.rs:495`): categories were scaled. Search this to see what your 2070 got.
- `streamed memory: the category target (...) is not below the native pool; category budgets stay unchanged` (warn, `pager.rs:485`).
- `streamed memory: the pager arena is empty, exceeds the address space, or exceeds the page limit; it stays closed` (error, `pager.rs:559`).
- `streamed memory: the layer's allocator serves the pager's hand-outs from this arena (both of the pager's windows)` (debug, `pager.rs:577`).
- `streamed memory: the arena could not be reserved; the pager's windows stay unset` (error, `pager.rs:590`).
- `streamed memory: the host refused to commit pages of the arena; the hand-out is refused` (error, `pager.rs:1075`): Windows ran out of commit (pagefile too small?).
- `streamed memory: the host refused to decommit pages of the arena; they stay committed` (error, `pager.rs:1102`).
- `streamed memory: <what> (an invariant of the allocator broken; N so far)` (error, `pager.rs:1817`) and `further broken invariants are counted in the report only` (`pager.rs:1819`): the game released something the allocator does not think it handed out. Should be 0.
- `streamed memory per frame (the layer's allocator): handed out ... refused ... warm pool ... asks whether a storage read writes a block ...` (debug, `pager.rs:2024`): the frame line with hand-outs, refusals ("for the budget" = game is starved), commits/decommits and their ms, warm-pool hits/misses.

## Performance
- **Locks**: every hand-out/free holds the **game's own pager lock** plus `STATE`. While both are held it may call `VirtualAlloc(MEM_COMMIT)` (`pager.rs:1028`, `pager.rs:1054`, `pager.rs:1068`) and ask the storage queue (`written`, which walks storage requests under the scheduler's lock, `pager.rs:964-966`). Decommits are already off-lock (`pager.rs:270-313`). Other streaming threads wait meanwhile.
- **Warm pool**: on the owner's 64 GB PC, commit headroom is large, so the cap is 512 MiB and most re-loads skip `VirtualAlloc` entirely (`WARM_HITS` in the frame line).
- **Memory**: committed arena bytes are exactly what the game has handed out, plus up to 512 MiB warm. This is system RAM, not VRAM. The card copies live in [[larp-gpu - pieces (streamed buffers on the card)]] and texture modules.
- **Pop-in on an 8 GB card**: the auto category target (third of VRAM budget) makes the game shed detail sooner. Combined with the measured 96% VRAM use, this is a trade-off: a bigger target means sharper/sooner-loaded content but more VRAM pressure.
- **CPU**: refusal back-off only yields (no sleep), so a starved game thread can spin through many retries per frame on a 6-core CPU (`pager.rs:1522-1528`). The frame line shows "refused N for the budget" per frame.

## Risks, bugs and oddities
1. **`LARP_ARENA_KEEP` cannot raise the warm pool** (high confidence). `cached_warm_cap` returns `LAST_WARM_CAP.min(limit)` (`pager.rs:169`), and `LAST_WARM_CAP` is at most 512 MiB (`pager.rs:105`, `pager.rs:134`). Setting `LARP_ARENA_KEEP=2048` on a 64 GB PC still gives 512 MiB. The name suggests "keep more".
2. **`VirtualAlloc` under the game's lock** (medium). A slow commit (memory pressure, Wine's memory-map lock) blocks every other streaming thread and any game thread waiting for `g_xmem_pager_lock` (`pager.rs:1054`, `pager.rs:1068`).
3. **Storage in-flight checks scale with resting blocks** (medium). `settle_for_take` re-asks the storage queue about every resting/inherited block on every take (`pager.rs:1009-1017`), with both locks held. On a slow SATA SSD many reads are in flight, so resting lists grow. The frame line's "asks whether a storage read writes a block, X ms" shows the cost.
4. **Buddy takes the lowest address across all orders** (low-medium). `Buddy::take` picks the lowest-addressed free block of any order >= the request (`pager.rs:743-744`), so it may split a big free block instead of using an exact-size block higher up. It keeps memory low but can fragment large free runs.
5. **Back-off spins** (low). Production back-off is `yield_now` (`pager.rs:1524-1528`); the condvar wait exists only in tests. A starved game can burn a core retrying.
6. **Category budgets are scaled once at `open`** (medium). They are not re-scaled if the VRAM budget changes later (another app, DLSS frame generation turned on). Only the elastic budget moves after that.
7. **The game's counters are read without its lock for logs and the elastic tick** (`pager.rs:1884-1888`, `pager.rs:2019-2020`). Safe for logs; the tick re-checks under the lock (`pager.rs:1993`).

## How it could be improved
1. **Make `LARP_ARENA_KEEP` a real override (raise or lower)**, and default to a larger warm pool when commit headroom is huge (for example 1 to 2 GB on a 64 GB PC). Fewer commit/decommit system calls while driving. **[stutter]** Impact: low-medium. Effort: small.
2. **Commit outside the locks**: take the buddy range under the lock, mark it "being committed", release both locks, call `VirtualAlloc`, then publish. Frees other streaming threads during the system call. **[stutter]** Impact: medium. Effort: medium.
3. **Ask the storage queue once per pass**, not once per resting block per take: collect resting ranges and ask in one call, or have the storage queue push "read finished" events. **[stutter]** Impact: low-medium on a SATA SSD. Effort: medium.
4. **A user-visible "streaming quality" setting** mapped to the auto target fraction (today hard-coded at 1/3, `pager.rs:433`): e.g. 0.30 / 0.33 / 0.40 of VRAM budget, with the F9 VRAM meter as the guide. Lets an 8 GB owner choose less pop-in vs. less VRAM pressure. **[pop-in] [low-end]** Impact: medium. Effort: small.
5. **Re-scale categories when the VRAM budget changes** (DXGI budget notifications already reach [[larp-gpu - cardmem]]). **[pop-in] [stability]** Impact: medium. Effort: medium (must be done while the game's streaming is paused or under its lock).
6. **Park instead of yield after a long refusal streak** (short timed wait on `BUDGET_FREE`, as the test code already does). Saves CPU on a 6-core. **[low-end]** Impact: low. Effort: small.
7. **Show "streaming refused for budget per frame" in the F9 panel** so pop-in can be linked to the budget. **[maintainability] [pop-in]** Impact: low. Effort: small.

## Related
- [[larp-gpu - pieces (streamed buffers on the card)]]
- [[larp-gpu - cardmem]]
- [[larp-gpu - heaps]]
- [[larp-gpu - texevents]]
- [[larp-gpu - mips]]
- [[larp-gpu - streamed]]
- [[larp-gpu - rt]]
- [[larp-gpu - regions (title reservations and GPU-owned memory)]]
