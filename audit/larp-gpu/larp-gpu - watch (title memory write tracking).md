---
crate: larp-gpu
files:
  - crates/larp-gpu/src/watch.rs (4369 lines)
lines: 4369
tags: [audit, audit/larp-gpu, topic/memory, topic/title-memory-copies, topic/stutter]
aliases: [write watch, GetWriteWatch, dirty pages, guards, guarded blocks, page guards, vectored exception handler, VEH, journal, ask once, ask ahead, title memory copies, MB per frame copied, views, aliases, Bink aliases, remap, LARP_DIRTY_4K, LARP_GUARD_HOT, LARP_LIGHT_REFRESH, LARP_EPOCH_SHIFT, hot blocks, title_memory_remapping, title_memory_reading]
---
# Watch: knowing which game memory changed since the GPU copy took it

**In one paragraph:** On the Xbox the CPU and GPU share one pool of memory, so the game writes vertex data, constants and textures directly where the GPU reads them. On a PC the GPU has its own memory, so Overproof keeps **host copies** of the game's GPU memory and must re-upload whatever the game changed before each submission. Copying everything every frame would be hundreds of MB per frame, so this module answers one question as cheaply as possible: **"which 64 KiB pages of this range did the game write since the copy last took them?"** It uses two mechanisms: Windows' **write watch** (the kernel keeps a dirty bit per 4 KiB page) for ordinary memory, and for "physical page views" (which cannot be write-watched) it makes the pages **read-only** and catches the first write with an exception handler. The "MB/frame" figure in the F9 panel and much of the CPU time on the submission thread come from this machinery, so it matters directly for stutter and CPU-side frame time.

## At a glance
| | |
|---|---|
| Job | Track which title-memory pages were written since a host copy took them; keep this answer shared between overlapping copies; keep in-place reads safe while the runtime remaps memory |
| Runs on | Submission/refresh threads (many calls per frame), any game thread that writes a guarded block (exception handler), runtime threads that map/unmap memory (`larp-hle` xmem) |
| Hot path? | **Yes, very.** Comments cite 2,644 to 6,664 kernel askings per frame in past runs (`watch.rs:553`, `watch.rs:657-660`); much of this file is fast paths and lock striping to cut that |
| Depends on | Windows `GetWriteWatch`, `VirtualProtect`, `VirtualQuery`, `AddVectoredExceptionHandler`; [[larp-gpu - shadow]] (`cold_skip::Written` journal type), [[larp-gpu - titleviews]] (aliases), [[larp-gpu - finals]], [[larp-gpu - texevents]], [[larp-gpu - heapfeed]], [[larp-gpu - bufobj]], [[larp-gpu - stall]], [[larp-gpu - vmcalls]] |
| Used by | [[larp-gpu - shadow]] / [[larp-gpu - texture]] refreshes (`writes_into`, `writes_marked`, `clean_*`), [[larp-gpu - host (submission and presents)]] (`ask_once`, `opening`, `our_write`), `larp-hle` xmem (`title_memory_remapping`, `title_memory_remapped`, `kernel_write_begins`), [[larp-gpu - safecopy]] (`read_only_why`) |

## How it works

### 1. Units and the journal
- Unit tracked: **64 KiB** (`PAGE`, `watch.rs:26`), the console's page; the kernel answers in 4 KiB pages which are folded in (`watch.rs:28`).
- `ASKED` is a global "asking number" that increases every time anyone asks (`watch.rs:100`).
- **Journal** (`JOURNALS`, `watch.rs:110`): for each 64 KiB page, the asking number at which it was last seen written. Because `GetWriteWatch` with reset **clears** the kernel's dirty bits when asked, one copy asking would hide the write from other overlapping copies; the journal remembers it for everyone. Sharded into 64 stripes of 64 MiB, each behind a `RwLock` (`watch.rs:105-111`).
- With `LARP_DIRTY_4K` (default on), `SUB_JOURNALS` also keep a 16-bit mask of which 4 KiB sub-pages were dirty, so a refresh can copy only the 4 KiB pieces that changed (`watch.rs:114-156`, `record_sub_entry`, `promote_sub_whole` at `watch.rs:246-276`). Non-kernel writes conservatively mark all 16 sub-pages.
- **Region epochs** (`REGION_EPOCHS`, `watch.rs:37-39`): a counter per 64 KiB block (1M buckets, wrapping), bumped on any write/remap; `region_epoch()` hashes the counters over a range so a copy can check "nothing changed" in O(blocks) with no locks (`watch.rs:74-97`).

### 2. Asking the kernel (write-watched memory)
- `query_write_watch_locked` calls `GetWriteWatch(WRITE_WATCH_FLAG_RESET)` into a thread-local buffer, folds 4 KiB hits into 64 KiB pages with masks (`watch.rs:770-850`). One call costs 30-70 microseconds regardless of size (`watch.rs:543`).
- Calls are serialized per 64 MiB stripe (`WRITE_WATCH_LOCKS`, `lock_write_watch`, `watch.rs:454-470`) so the reset and the journal update happen atomically.
- **Ask ahead** (`ask_ahead`, `watch.rs:555-574`): at the start of a submission, all ranges its lists will refresh are merged into runs (gaps under 8 MiB joined, runs up to 1 GiB) and asked about in a few calls; if a run fails (crosses reservations) it is split in halves recursively (`ask_run`, `watch.rs:753-766`).
- **Ask once** (`ask_once`, `watch.rs:702-715`): the same, but the answer stands for the **whole submission** (`kept`), including singletons (`ask_singletons`, `watch.rs:626-654`, fix from "victorportelada, VODKA #1019"). Layer writes during the submission are recorded via `wrote()` (`watch.rs:733-748`). `ask_once_end()` ends it.
- `writes_marked_into` (`watch.rs:973-1043`) is the main query used by refreshes, trying in order: (a) lock-free "published clean" guarded spans (`PUBLISHED` bitmap); (b) covered by the submission's ask-ahead: read the journal only; (c) known view memory: go to guards; (d) ask the kernel for this range; (e) if the kernel refuses, fall back to guards.
- Zero-allocation fast checks: `clean_ahead_or_journal`, `clean_guarded_or_journal` (epoch match or no journal entry newer than the copy's last asking) and `asked_any` (`watch.rs:874-947`, `watch.rs:1075-1104`; "LarpCity #5646").

### 3. Guards (view memory that cannot be write-watched)
- `larp-hle`'s xmem maps physical pages as file-mapping views; `GetWriteWatch` fails on them. `is_view` detects a view by walking `VirtualQuery` until it finds mapped or committed memory (`watch.rs:2212-2242`).
- `Guards` (`watch.rs:1476-1509`) keeps bitsets (a sparse 3-level radix bitmap `PageBits`, `watch.rs:1277-1450`) of blocks that are: protected (we made read-only), clean, absent (uncommitted, copied as zeros), covered, dirty, views; alias maps; and "hot" timers.
- `guard_view` (`watch.rs:1929-2041`): first time, every block in the range is reported written and made read-only (`protect`, `watch.rs:2247-2287`); next times, only blocks that faulted since are reported and re-armed. Re-arming of unaliased blocks happens **outside** the global lock, per 1 MiB stripe (`arm_stripes_off_lock`, `watch.rs:2083-2174`), re-validated by `remap_epoch` and `VIEW_EPOCH`.
- The **write-fault handler** (`install` / `on_write`, `watch.rs:3243-3287`): on an access-violation write to a protected block it removes protection, marks the block dirty, bumps its epoch, and lets the instruction run again (`try_open_guarded_inner`, `watch.rs:3184-3227`). Registered first in the handler chain.
- **Aliases** (`protect_aliases`, `watch.rs:2395-2424`): the game maps some physical pages at two addresses (e.g. Bink video planes decoded 0x600000000 below the texture the GPU samples, `watch.rs:1491-1497`); every other address of a guarded block is made read-only too, unless a page has 64+ views (`MANY_VIEWS`, `watch.rs:1780`).
- **Hot blocks** (`hot()`, `watch.rs:1539-1552`, ported from Darner `DARNER_GUARD_HOT`): if a block is written again within N ms of being guarded, it is left unguarded for N ms and always reported dirty, avoiding a fault + protection change storm. Default 20 ms under Wine, off on Windows.
- `PUBLISHED` (`watch.rs:1653`): a lock-free bitmap of blocks known clean and fully journaled, so refreshes of untouched view memory skip all locks (`LARP_LIGHT_REFRESH`, default on, `watch.rs:1661-1668`; `publish_clean`, `watch.rs:1735-1763`).
- `PendingNote` (`watch.rs:1670-1733`): counts in-flight journal updates per shard so a reader waits instead of reading a half-updated journal (bounded spin then sleep, `bounded_spin`, `watch.rs:1173-1183`, "MiniXS #501" to avoid livelock on 6-core CPUs).

### 4. Our own writes into game memory
- `writing()` / `kernel_write_begins()` (`watch.rs:2639-2732`): before the layer or the runtime writes title memory (file reads, decompression), guarded blocks there are opened so the write does not fault; afterwards `texevents` is told so textures are re-uploaded.
- `opening()` (`watch.rs:2502-2520`): opens all blocks of many ranges at once, one `VirtualProtect` per run of adjacent blocks, before GPU results (what shaders wrote) are copied back to title memory.
- `our_write()` (`watch.rs:2696-2718`): opens and writes while holding the guards' lock, so another thread cannot re-guard in between (which previously lost GPU results on Wine and kept stale bytes on Windows, `watch.rs:2687-2695`).

### 5. Safe in-place reads during remapping
- Windows cannot cut a mapped view, so to change one page the runtime unmaps the whole view and maps the rest again; for that moment other pages are unmapped (`watch.rs:2734-2754`).
- `title_memory_remapping` registers a "change" over a byte span and waits until no in-place read overlaps; `title_memory_reading` registers a read and waits for overlapping changes (`watch.rs:2988-3045`). Only overlapping spans wait: replacing one global lock cut refresh waits from 203 ms of an 801 ms frame to 0 ms (`watch.rs:2751-2754`).
- A second exception handler (`install_gap`, `watch.rs:2914-2961`) catches a game thread that touches a page in that gap: it waits for the change to end and retries the instruction.
- `title_memory_remapped` / `title_memory_view_again` drop guards over the remapped range (`unguarded`, `watch.rs:3071-3159`).
- `read_only_why` tells `safecopy` whether bytes can be read in place without faulting (`watch.rs:2341-2379`).

## File by file
- **`watch.rs`** - all of the above. Tests: `PageBits` sparse addresses, pruning, partial words, randomized comparison against a `BTreeSet`; block-stripe locking across wrap-around; copy-back stripes; journal across a 64 MiB boundary; 4 KiB sub-page accumulation and promotion; singleton asking matching eager merging over all 1,024 success/failure patterns; ahead coverage and clean checks; 8-thread concurrent fault hammering on a real mapped view; off-lock arming races; pending-note waits; stripe draining; buffer reuse in `asked_any`/`writes_into`; and an ignored micro-benchmark.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `PAGE` | `watch.rs:26` | 64 KiB tracking unit |
| `ask_ahead`, `ask_once`, `ask_once_end`, `wrote` | `watch.rs:555`, `:702`, `:719`, `:733` | Batch kernel askings per submission |
| `writes_into`, `writes_marked` | `watch.rs:956`, `:963` | "Which pages were written, and when" |
| `clean_ahead_or_journal`, `clean_guarded_or_journal`, `asked_any` | `watch.rs:874`, `:1075`, `:914` | Lock-free/zero-alloc "unchanged?" checks |
| `subpages`, `dirty4k` | `watch.rs:130`, `:123` | 4 KiB dirty masks |
| `region_epoch` | `watch.rs:74` | Cheap change counter over a range |
| `guard`, `guard_view`, `protect`, `arm_stripes_off_lock` | `watch.rs:1897-2287` | Read-only guarding of view memory |
| `install` (`on_write`) | `watch.rs:3243` | Write-fault handler |
| `views_mapped`, `protect_aliases` | `watch.rs:2294`, `:2395` | Alias handling |
| `opening`, `writing`, `our_write`, `kernel_write_begins/kernel_wrote` | `watch.rs:2502-2732` | Layer/runtime writes into title memory |
| `title_memory_remapping`, `title_memory_reading(_now)`, `title_memory_remapped` | `watch.rs:2988-3055` | Remap vs in-place read safety |
| `read_only_why` | `watch.rs:2341` | Can bytes be read in place |
| `locks_state` | `watch.rs:1871` | For the stall reporter |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `LARP_DIRTY_4K` | on | `0` disables 4 KiB sub-page masks (refresh copies whole 64 KiB pages) | `watch.rs:125` |
| `LARP_LIGHT_REFRESH` | on | `0` disables the lock-free "published clean" fast path | `watch.rs:1667` |
| `LARP_GUARD_HOT` | 20 ms under Wine, off on Windows | Milliseconds a re-written block stays unguarded; `0` off; max 10 000 | `watch.rs:1542` |
| `LARP_EPOCH_SHIFT` | 16 (64 KiB) | Region-epoch granularity, 16-30 | `watch.rs:45` |
| `AHEAD_GAP` | 8 MiB | Ranges closer than this are asked about together | `watch.rs:545` |
| `AHEAD_MAX` | 1 GiB | Largest single asking | `watch.rs:547` |
| `MANY_VIEWS` | 64 | Pages with more aliases are guarded at one address only | `watch.rs:1780` |
| `WW_SHARDS` / `JOURNAL_SHARDS` | 64 x 64 MiB | Lock striping | `watch.rs:105-108` |
| `STRIPE_BLOCKS` / `BLOCK_STRIPES` | 16 blocks (1 MiB) / 64 | Protection-change lock striping | `watch.rs:1157-1158` |
| `REGION_BUCKETS` | 1,048,576 | Epoch counters (8 MB static) | `watch.rs:37` |

## Log messages
- `guards: hot blocks rest unguarded` (info) with `ms=` - once at first use; shows the `LARP_GUARD_HOT` value in effect (`watch.rs:1549`). On Windows expect `ms=0`.
- Diagnostics only: `write watch calls by the range asked, per frame ... the most asked: ...` (debug, `watch.rs:3482-3486`).
- Counters `REMAPS`, `VIEW_CALLS`, `LOCK_WAITS`, `ALIASES` feed the host's per-second frame report lines (logged elsewhere).

## Performance
- **CPU, submission thread:** each kernel asking 10-70 microseconds; batching (ask once/ahead) turns thousands per frame into a handful. Lock-free published-clean and epoch fast paths avoid locks for unchanged memory.
- **Faults:** each first write to a guarded block costs an exception + `VirtualProtect` (several microseconds on Windows, far more under Wine). Streaming-heavy scenes (driving) cause many.
- **Memory:** `REGION_EPOCHS` is 8 MB static; `PUBLISHED` up to 256 KB of pointers plus 8 KB pieces; `PageBits` 2 KiB leaves; journals are B-tree-like maps sized by pages touched. Negligible against 64 GB RAM.
- **Locks:** `GUARDS` is one global `RwLock`; waits are counted (`LOCK_WAITS`, `watch.rs:1866`) and reported. On a 6-core CPU with the game's own threads busy, contention here shows up as submission-thread stalls.
- **Copy volume:** the 4 KiB sub-page masks reduce bytes copied for sparse writes (constant buffers) by up to 16x per page.

## Risks, bugs and oddities
1. **"A system call writing into a guarded block fails"** (`watch.rs:17`). Any kernel/driver write into a guarded view that is not announced via `kernel_write_begins` would fail or be missed. Mitigated by announcing known writers. Confidence medium.
2. **Exception handlers are first in the chain** (`watch.rs:2959`, `watch.rs:3284`) and run on every access violation in the process, including the game's own; each does a lock and a `VirtualQuery` for writes in the guarded range. Fine normally, but a crashing game thread first goes through these. Low.
3. **Global `GUARDS` lock** (`watch.rs:1554`): every fault and refresh of view memory takes it for writing at some point. Off-lock arming reduces hold time, but it is still a single point of contention. Medium.
4. **REGION_EPOCHS buckets wrap** at 64 GiB of address space (`watch.rs:37`): two distant blocks can share a bucket, causing false "changed" results (extra copies, never missed ones). Low.
5. `bounded_spin` falls back to 50 microsecond sleeps (`watch.rs:1181`); a long `VirtualProtect` on another thread can make waiters sleep in 50 us steps, adding latency in bursts. Low.
6. A page shown at 64+ addresses is guarded at only one (`watch.rs:2402-2405`); writes through the other addresses are not seen. Documented trade-off; could cause a stale texture if the game writes such a page. Low.

## How it could be improved
1. **Expose the per-second "MB copied per frame" and "guard faults per second" in the F9 Full panel** (the GPU row already shows MB/frame); add faults/s and kernel askings/s so players and devs can see streaming CPU cost. **[stutter] [maintainability]** Impact medium, effort small.
2. **Try `LARP_GUARD_HOT` on Windows** (e.g. 5-10 ms) for streaming-heavy driving scenes: it trades a few extra copied blocks for far fewer faults + protection changes; measure frame-time spikes over 50 ms. **[stutter] [pop-in]** Impact medium, effort small (testing only).
3. **Shard `GUARDS`** by address stripe like the journal, so faults in unrelated memory do not contend. **[stutter] [low-end]** Impact medium, effort large.
4. **Batch re-arming** across submissions (only re-guard blocks that are actually read by the next copy) to cut `VirtualProtect` calls further. **[low-end]** Impact medium, effort medium.
5. Replace the 8 MB static epoch array with a lazily allocated sparse table if memory ever matters on smaller systems. **[maintainability]** Impact low, effort small.

## Related
- [[larp-gpu - shadow]]
- [[larp-gpu - texture]]
- [[larp-gpu - titleviews]]
- [[larp-gpu - safecopy]]
- [[larp-gpu - host (submission and presents)]]
- [[larp-hle - xmem]]
