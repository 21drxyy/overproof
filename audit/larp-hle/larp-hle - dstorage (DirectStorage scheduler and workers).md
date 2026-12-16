---
crate: larp-hle
files:
  - crates/larp-hle/src/modules/dstorage.rs (3157 lines)
lines: 3157
tags: [audit, audit/larp-hle, topic/streaming, topic/dstorage, topic/pop-in, topic/threads]
aliases: [DirectStorage, XCRDAPI, xcrdapi.dll, dstorage workers, storage workers, burst workers, staging buffer, world streaming, asset loading, pop-in loader, LARP_DSTORAGE_WORKERS, DARNER_DSTORAGE_WORKERS, LARP_DSTORAGE_PRIORITY, LARP_INFLATE, libdeflate, zlib-rs, DStorageGetFactory]
---
# DirectStorage: how the game's world data is read and unpacked

**In one paragraph:** On the Xbox, the game asks a hardware-assisted service called DirectStorage to "read these bytes from this archive file, unzip them, maybe unpack the compressed texture format, and put the result at this address". This file is Overproof's replacement for that service (`XCRDAPI.dll`). It accepts the game's request queues, runs every request on a small pool of CPU worker threads (2 normal "primary" workers plus 2 low-priority "burst" helpers on the owner's PC), reads the archive with ordinary Windows file reads, inflates zlib data (with libdeflate) and decodes BCPack texture data, writes the bytes into game memory, and tells the game when each batch is done. Everything the game streams while you drive (buildings, props, textures) passes through here, so how fast this file drains its queue is directly tied to the pop-in the owner sees on a SATA SSD.

## At a glance
| | |
|---|---|
| Job | Emulate the console's DirectStorage: queues, priorities, file reads, zlib inflate, BCPack decode, completion status in queue order |
| Runs on | The game's threads (enqueue and Submit), plus a worker pool started on first use: on the owner's PC 2 primaries ("dstorage 0", "dstorage 1") and 2 burst helpers ("dstorage burst 2", "dstorage burst 3") |
| Hot path? | Yes. Every streamed asset goes through `execute` (`dstorage.rs:1536`). Lock contention, worker count and I/O depth decide how fast the world fills in |
| Depends on | [[larp-hle - dstorage decoded zlib cache (inflate_cache, scratch, stats)]], [[larp-hle - dstorage BCPack store (decoded-result disk cache)]], [[larp-hle - files and storage (virtual drives and title paths)]] (file opening), [[larp-hle - placement (CPU cores, thread affinity and priorities)]] (core counts), `larp_gpu::mips` (texture mip buffers), `larp_gpu::list` (translator priority and stream pressure), `larp-formats` BCPack decoder, `larp-deflate` (libdeflate) |
| Used by | The game, through `DStorageGetFactory` (`dstorage.rs:70`); `larp_gpu::pager` asks `destination_in_flight` (`dstorage.rs:1302`) |

## How it works

### 1. The game gets the factory
- `DStorageGetFactory` (`dstorage.rs:70`) only answers one interface id, `FACTORY` (`dstorage.rs:53`). Anything else logs `DStorageGetFactory: unknown interface` and returns `E_NOINTERFACE`.
- The factory is a fake COM object with a method table `FACTORY_VTABLE` (`dstorage.rs:272`). Only four slots are real: open a file (slot 0x20), create a status array (0x28), set the staging buffer size (0x40), create a queue (0x50). Everything else is `missing::<N>` and logs its slot (the 2020 interface had CPU affinity and debug flags at 0x30 and 0x38; the game never calls them).
- The module registers for the DLL name `xcrdapi.dll` (`dstorage.rs:2009`).

### 2. Opening an archive file
- `open_file` (`dstorage.rs:135`) opens the path through Overproof's own `files::CreateFileW` so that game paths on virtual drives such as `G:\...` work (see [[larp-hle - files and storage (virtual drives and title paths)]]). It opens read-only with `FILE_SHARE_READ` (other programs can read the archive but not write it).
- It builds a `store::FileId` (path in lower case, size, last-write time, `dstorage.rs:165`) so the BCPack disk store can recognise the same file across runs.
- `File::new` (`dstorage.rs:319`) records the file length once (so workers never ask Windows for it on the hot path) and a unique "generation" number (`dstorage.rs:322`) used by the zlib RAM cache as part of its key. A file that is closed and opened again gets a new generation, so its old cache entries are never hit again.
- **Per-worker file handles.** Windows serialises concurrent reads on one file handle (a kernel lock on the `FILE_OBJECT`). `File::reader` (`dstorage.rs:333`) gives each worker its own handle made with `ReOpenFile` (`dstorage.rs:357`), lazily, one slot per worker (`READER_SLOT`, `dstorage.rs:296`). The code comment cites about 4x faster reads (#3951). If `ReOpenFile` fails once, the file stops trying and every worker shares the original handle (log `dstorage: ReOpenFile failed; using shared handle`, debug level).

### 3. Queues, lanes and priorities
- `create_queue` (`dstorage.rs:203`) reads the game's `QueueDesc` (source type, capacity, priority, name, plus an unknown field the game sets to 1) and creates a **lane** in the shared scheduler. The game's queues log `dstorage: queue` at debug level with their capacity and priority.
- Priority is mapped into 4 classes (`Lane::new`, `dstorage.rs:1090`): -1 Low = class 0, 0 Normal = 1, 1 High = 2, 2 Realtime = 3.
- **Weighted round robin.** `COST` (`dstorage.rs:453`) is `[1000, 100, 10, 1]`: each class has a "virtual clock" that advances by `bytes x cost` every time it starts a read (`dstorage.rs:981-985`). The class with the smallest clock goes next, so a High lane gets about 10 times the bytes of a Normal lane, which gets 10 times the bytes of a Low lane. Inside a class, the lane that has started the fewest bytes goes first (`lane.clock`). Bytes counted are `max(destination_size, source_size)`.
- When a class had nothing waiting, its clock is moved up to "now" at Submit so it cannot cash in old credit and flood the workers (`dstorage.rs:1026-1032`).
- Each lane keeps one console slot free: usable capacity is `capacity - 1` (`dstorage.rs:1087`). The game's stream queue is 4,159 slots and it fills batches of up to 4,095 (comment at `dstorage.rs:1408`).

### 4. Enqueue and Submit
- `enqueue_request` (`dstorage.rs:1373`) copies the game's 0x48-byte `Request` (`dstorage.rs:1224`), asks `larp_gpu::mips::destination` where the destination lies (game memory, a transient mip buffer of Overproof's, or refused), and holds a reference on the file so the game can release the file object early without it being freed under a worker (larp #5461, `QueuedRequest`, `dstorage.rs:1262`).
- `enqueue_status` (`dstorage.rs:1384`) sets a status entry to `E_PENDING` and queues it behind the reads.
- **Enqueue only takes the queue's own small lock** (`Batch`, `dstorage.rs:422`), not the scheduler lock, so the game's thread is never blocked by workers. Only when the batch is full does it take the scheduler lock, recheck how much room completions made, auto-submit the previous batch, or wait (`Scheduler::enqueue`, `dstorage.rs:1440`).
- Nothing starts until the game calls **Submit** (`submit`, `dstorage.rs:1480`), which moves the batch into the lane (`Lanes::submit`, `dstorage.rs:1020`) with one shared timestamp, reuses the batch's memory allocation (#1984), then wakes all workers *after* dropping the lock.
- The long comment at `dstorage.rs:1405-1428` documents a real ordering hazard in the game: if a request started before the game's own Submit, it could write to pages the game has not mapped yet. That is why requests are held until Submit.

### 5. How many workers (the important numbers)
Started once, in `scheduler()` (`dstorage.rs:627`):
1. `memory_cap` (`dstorage.rs:556`) by installed RAM: up to 16 GB gives 4, up to 24 GB gives 6, up to 32 GB gives 12, **up to 64 GB gives 16**, more gives 24, unknown gives 8.
2. `dstorage_workers_for` (`dstorage.rs:567`): `min(logical processors, memory_cap)`. Owner's PC: `min(12, 16) = 12`.
3. `streaming_workers` (`dstorage.rs:575`): with 4+ background E-cores use that many; **on 12 or fewer logical processors cap primaries at 2**; else keep the base. Owner's PC (6C/12T, no E-cores): **2 primary workers**. The comment says two workers kept a camera transition smooth on a 6C/12T host.
4. `burst_workers_for` (`dstorage.rs:589`): no E-cores, so `min(base - primary, 2)` = **2 burst workers**.
5. `LARP_DSTORAGE_WORKERS` (or the old name `DARNER_DSTORAGE_WORKERS`) overrides everything (`dstorage.rs:652`), clamped 1 to 64, and then **no burst workers at all**: every worker is a primary.
6. `spawn_workers` (`dstorage.rs:611`) spends spawn attempts on primaries first; if any thread fails to start, survivors are counted as primaries first so a lone survivor never waits on "burst demand".
7. Log line: `dstorage: workers workers=2 requested=2 burst=2` (info).

| PC | primaries | burst |
|---|---|---|
| Owner: 64 GB, 6C/12T, no E-cores | 2 | 2 |
| 32 GB, 8C/16T | 12 | 0 |
| 16 GB, 8C/16T | 4 | 0 |
| hybrid with 6+ E-cores | min(base, E-cores) | 0 |

(Values from the tests at `dstorage.rs:2053-2093`.)

### 6. Burst workers: when they wake
- Burst workers sleep unless `burst_needed` (`dstorage.rs:891`): at least `burst_threshold` reads are waiting across all lanes, **or** all primaries are busy and a High/Realtime lane has something waiting.
- `burst_threshold` is `max(2 x primaries, 4)` = **4** on the owner's PC (`dstorage.rs:681`).
- When the last free primary takes a job and burst help is now needed, it wakes everyone (`dstorage.rs:884-886`) so a sleeping helper notices.
- A burst worker that declines for low load does not mark staging as "starved" (`start_for`, `dstorage.rs:875`).

### 7. Worker thread priorities
In `work` (`dstorage.rs:779`):
- Primary base priority: `NORMAL`, unless `LARP_DSTORAGE_PRIORITY` is `match`, `above`, `1` or `on` (case-insensitive), which copies the command-list translators' priority (never below normal) (`worker_priority`, `dstorage.rs:600`). Any other value keeps normal.
- Burst base priority: `BELOW_NORMAL` (`dstorage.rs:790`).
- "Adaptive" boosting is on only when `LARP_DSTORAGE_PRIORITY` is unset, and only for burst workers and readers 0 and 1 (`dstorage.rs:794`).
- Each started read gets a `ReadBoost` (`dstorage.rs:742`): **Urgent** if the GPU side's stream-yield mode is on and the read waited 30 ms (or 10 ms for High/Realtime); **Normal** if it is a burst job, 8+ reads are waiting, or the read waited 4 ms; otherwise None.
- `active_priority` (`dstorage.rs:755`): Urgent on reader 0 (or "large host" readers 0 and 1) goes to `ABOVE_NORMAL`; everything else boosted goes to at least `NORMAL`.
- "Large host" means more than 16 frame threads (`dstorage.rs:795`). On the owner's 12-thread PC that is false.
- Stream-yield is `LARP_THIN_STREAM_YIELD`, read in `larp-gpu` (`crates/larp-gpu/src/list/thin.rs:560`), **off by default** (the CHANGELOG says default-off measured better).
- **Net effect on the owner's PC with defaults:** primaries run at NORMAL all the time; burst workers sit at BELOW_NORMAL while idle and go to NORMAL while working; nothing ever goes above normal.
- Priority is restored to base only when a worker finds no job (`dstorage.rs:803-820`), never while holding the scheduler lock.

### 8. Staging (memory admission control)
- "Staging" is a byte budget for how much compressed source data may be in flight at once (on the console, a real buffer). Default `STAGING` is 32 MiB (`dstorage.rs:455`).
- `staging_floor` (`dstorage.rs:244`): 14+ GiB of RAM gives 64 MiB, **20+ GiB gives 96 MiB**. The game asks for 32 MiB (`set_staging_buffer_size`, `dstorage.rs:253`); the larger of the two wins, so the owner gets **96 MiB**.
- What counts (`staging_bytes`, `dstorage.rs:1137`): memory sources count 0; plain uncompressed reads up to 8 MiB (`scratch::RETAIN_CAP`) count 0; everything else counts its source size.
- A read starts if it fits, or if nothing is staged at all (so one oversized read can always run alone, `dstorage.rs:918`).
- **Head-of-line bypass** (`start_read`, `dstorage.rs:913`): if the most deserving read does not fit, up to `MAX_HOL_BYPASS` = 4 (`dstorage.rs:458`) smaller reads from other lanes may jump ahead; then bypassing stops until staging drains, so the big read cannot starve. Many tests (`dstorage.rs:2472-2803`) pin this behaviour.
- Staging is released early for reads into mip buffers, before the slow "land the mip" step (`dstorage.rs:843-847`).
- With 4 workers and 96 MiB, staging is almost never the limit on the owner's PC; the worker count is.

### 9. Running one request (`execute`, `dstorage.rs:1536`)
In order:
1. Requests naming **physical pages** as destination (`PAGE_DESTINATION`, bit 21) fail with `E_NOTIMPL`, logged once as an error (`dstorage.rs:1540-1552`). Every other unsupported option bit fails too (`dstorage.rs:1553`).
2. **Plain read** (no zlib, no BCPack): the file is read into a side buffer first, then copied into game memory from user mode (`dstorage.rs:1577-1592`). Reason (comment at `dstorage.rs:1569`): a kernel read straight into a page the GPU side has write-protected fails with `ERROR_INVALID_USER_BUFFER`, and the game stops; a user-mode copy faults into the guard handler and works. This costs one extra memory copy per plain read.
3. **Plain zlib**: offered to the decoded zlib RAM cache first (`inflate_cache::serve`, `dstorage.rs:1594`).
4. **BCPack** (with or without zlib in front): looks up the on-disk decoded store (`store::wanted` / `get`, `dstorage.rs:1604-1623`). On a hit the stored bytes are copied in (`Served::Stored`).
5. Otherwise: read the source, inflate zlib into an intermediate buffer if both stages are used (`unpacked_source`, `dstorage.rs:1678`), then BCPack-decode or inflate straight into the destination (`unpack`, `dstorage.rs:1693`), and hand a copy to the store writer (`dstorage.rs:1626-1637`).
6. **Writing the destination** (`into_destination`, `dstorage.rs:1941`): game memory is opened with `larp_gpu::kernel_write_begins`, written, then `larp_gpu::kernel_wrote` tells the GPU side the bytes changed (after, not before, so the GPU never copies a half-written resource). Mip buffers are Overproof's own memory and the unwritten tail is zeroed (`zero_rest`, `dstorage.rs:1986`).

### 10. Inflate (zlib) engines
- Default: **libdeflate 1.27** through `larp_deflate::Decompressor`, one per worker thread (`inflate_libdeflate`, `dstorage.rs:1737`). Log at first use: `dstorage: zlib streams inflated with libdeflate 1.27 (set LARP_INFLATE=zlib for zlib-rs)`.
- `LARP_INFLATE=zlib`, `zlib-rs` or `0` switches to the Rust `zlib-rs` streaming inflater (`inflate_zlib`, `dstorage.rs:1759`).
- A stream that ends short of the destination is accepted (`dstorage.rs:1706-1708`).
- On a zlib failure, `inflate_cache::recover` re-reads the record once with the original handle and retries with zlib-rs (see the cache note). The first decoder's error code is kept if recovery fails (`dstorage.rs:1698-1702`).

### 11. File reads and the out-of-resources retry
- `read_file_bytes` (`dstorage.rs:1836`) checks the range against the cached file length first, so a bogus request (up to 4 GiB) fails with `END_OF_FILE` before any allocation.
- `read_exact_with` (`dstorage.rs:1904`) loops `seek_read` (synchronous positioned reads). If Windows returns `ERROR_NO_SYSTEM_RESOURCES` (1450), it **drops the whole decoded zlib RAM cache once** (`inflate_cache::release_decoded`) and resumes at the first unread byte. A second failure fails the request. **This is the only place the 16 GB zlib cache is ever given back.**

### 12. Completion, in order
- A worker finishing a read (`Lanes::finish`, `dstorage.rs:1003`) records any failure, then `Lane::flush` (`dstorage.rs:1113`) writes every status entry whose earlier reads (by sequence number) have all finished, with the first failure since the previous status, or `S_OK`.
- The game polls `is_complete` in a `Sleep(1)` loop (`dstorage.rs:398-402`). So a batch is "done" only when its slowest read is done: one slow read holds back everything submitted with it.
- `close` (`dstorage.rs:1498`) drops unstarted work, wakes other lanes, and waits for running reads.

### 13. Telling the GPU side about pressure
`publish_pressure` (`dstorage.rs:1069`) is called on every start, finish and submit and passes "how many reads are waiting, how old is the oldest, is any High/Realtime waiting" to `larp_gpu::list::update_dstorage_pressure`, which is a no-op unless `LARP_THIN_STREAM_YIELD` is on.

### 14. Streaming allocator safety
`destination_in_flight` (`dstorage.rs:1302`) lets `larp_gpu::pager` ask "is any queued or running read still going to write this memory range?" before reusing a block. It scans every lane's unsubmitted, queued and running reads under the scheduler lock (`in_flight`, `dstorage.rs:1309`).

## File by file
- `crates/larp-hle/src/modules/dstorage.rs`: the whole DirectStorage emulation: factory, file objects with per-worker handles, status arrays, queues/lanes, the weighted scheduler with staging and bypass limits, worker threads and their priorities, request execution (read, inflate, BCPack, write), zlib engines, and about 1,140 lines of tests (`dstorage.rs:2017-3157`) covering worker counts per RAM/CPU, priority rules, burst wake-up, staging, head-of-line bypass fairness, queue fill/close, BCPack decode against GDK vectors, per-worker readers, short reads, the error-1450 retry, and past-end-of-file requests.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `DStorageGetFactory` | `dstorage.rs:70` | Entry point the game calls |
| `open_file` | `dstorage.rs:135` | Opens an archive through virtual drives |
| `File`, `File::reader`, `reopen` | `dstorage.rs:300-366` | Per-worker reopened handles |
| `create_queue`, `QueueDesc` | `dstorage.rs:195-240` | Makes a lane per game queue |
| `set_staging_buffer_size`, `staging_floor` | `dstorage.rs:244-260` | Staging budget (96 MiB on 20+ GB RAM) |
| `Scheduler`, `Lanes`, `Lane` | `dstorage.rs:443-504` | Shared scheduler state under one mutex |
| `memory_cap`, `dstorage_workers_for`, `streaming_workers`, `burst_workers_for` | `dstorage.rs:556-595` | Worker count rules |
| `scheduler()` | `dstorage.rs:627` | Starts the worker pool once |
| `work` | `dstorage.rs:779` | Worker loop |
| `Lanes::start_for`, `burst_needed`, `start_read` | `dstorage.rs:875-997` | Picks the next read |
| `ReadBoost::for_read`, `active_priority` | `dstorage.rs:742-764` | Temporary priority boosts |
| `Lanes::submit`, `Lane::flush`, `finish` | `dstorage.rs:1003-1131` | Submit and in-order completion |
| `staging_bytes` | `dstorage.rs:1137` | What a request costs in staging |
| `Scheduler::close_lane` | `dstorage.rs:1167` | Queue close |
| `Request`, `QueuedRequest` | `dstorage.rs:1224-1296` | The game's request, file ref held |
| `destination_in_flight` | `dstorage.rs:1302` | Asked by the streaming pager |
| `Scheduler::enqueue`, `submit`, `close` | `dstorage.rs:1440-1501` | Game-facing queue calls |
| `execute` | `dstorage.rs:1536` | Runs one request |
| `unpacked_source`, `unpack`, `inflate`, `inflate_libdeflate`, `inflate_zlib` | `dstorage.rs:1678-1806` | Decompression |
| `bcpack_tables` | `dstorage.rs:1810` | Built-in BCPack tables, parsed once |
| `read_file_bytes`, `read_source`, `read_from`, `read_exact_with` | `dstorage.rs:1836-1931` | File reads, error-1450 retry |
| `into_destination`, `zero_rest` | `dstorage.rs:1941-1990` | Writing game memory or mip buffers |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `LARP_DSTORAGE_WORKERS` | unset (2 primary + 2 burst on owner's PC) | Exact worker count 1-64, all primaries, no burst workers | `dstorage.rs:652` |
| `DARNER_DSTORAGE_WORKERS` | unset | Old name for the same | `dstorage.rs:653` |
| `LARP_DSTORAGE_PRIORITY` | unset (normal, adaptive boosting on) | `match`/`above`/`1`/`on`: primaries take the translators' priority (min normal) and adaptive boosting turns off. Any other value: normal, adaptive off | `dstorage.rs:783` |
| `LARP_INFLATE` | libdeflate | `zlib`, `zlib-rs`, `0`: use zlib-rs | `dstorage.rs:1720` |
| `LARP_THIN_STREAM_YIELD` | off | Enables Urgent read boosts and the GPU-side streaming-pressure shedding | `crates/larp-gpu/src/list/thin.rs:562` |
| `COST` | `[1000,100,10,1]` | Priority weights per class | `dstorage.rs:453` |
| `STAGING` | 32 MiB | Console staging default | `dstorage.rs:455` |
| `staging_floor` | 64 MiB at 14+ GiB RAM, 96 MiB at 20+ | Minimum staging | `dstorage.rs:244` |
| `MAX_HOL_BYPASS` | 4 | Smaller reads allowed past a blocked one | `dstorage.rs:458` |
| `memory_cap` tiers | 4/6/12/16/24, unknown 8 | Max workers by RAM | `dstorage.rs:556` |
| burst threshold | `max(2 x primaries, 4)` | Waiting reads that wake burst workers | `dstorage.rs:681` |
| ReadBoost ages | 4 ms Normal, 30 ms (10 ms High) Urgent | Priority boost triggers | `dstorage.rs:743-745` |
| `LARP_DSTORAGE_CACHE_GB`, `LARP_INFLATE_CACHE_MB`, `LARP_INFLATE_STATS`, `LARP_DSTORAGE_CACHE_CHECK` | see cache notes | | |

## Log messages
- `dstorage: workers workers=N requested=N burst=N` (info): pool size at start. Owner should see 2/2/2.
- `dstorage: zlib streams inflated with libdeflate 1.27 ...` (info): libdeflate in use.
- `dstorage: queue` (debug): each game queue with capacity and priority.
- `dstorage: status array`, `dstorage: file opened`, `dstorage: staging buffer size size=33554432 effective=100663296` (debug).
- `dstorage: opening a file failed` (warn): an archive could not be opened; the game will likely fail to load something.
- `dstorage: request failed: <why>` (warn): with archive name, offset, sizes and HRESULT. Reasons include `source range past EOF`, `reading the source`, `zlib (...)`, `zlib before BCPack`, `copying`, `unsupported options`.
- `dstorage: requests that name their destination by physical pages are not supported ...` (error, once).
- `dstorage: BCPack requests fail: ...` (warn, once): the built-in BCPack tables failed to parse; every texture decode then fails.
- `dstorage: setting worker priority failed` (warn).
- `dstorage: ReOpenFile failed; using shared handle` (debug): reads of that archive serialise.
- `dstorage: status entry out of range` (warn).
- Diagnostics builds only, every 5 s: the `dstorage requests, last ...`, `dstorage time per request ...`, `dstorage waits: in the queue ...` lines (see the stats section of the cache note). These are the best tool to measure pop-in causes.

## Performance
- **One mutex for the whole scheduler** (`Scheduler::lanes`). Every start, finish and submit takes it, and `start_read` walks all lanes twice. With a handful of game queues that is cheap.
- **I/O depth = number of busy workers.** Reads are synchronous `seek_read` on the worker thread, and the same thread then decodes. So at most 2 reads (4 with burst help) are ever outstanding on the SSD. SATA SSDs deliver their full ~550 MB/s only with many requests in flight (NCQ depth up to 32); with 64 KiB-sized records at depth 2 they typically reach a fraction of that. **(unsure: not measured on the owner's drive)**. This is likely the biggest pop-in lever on a SATA drive.
- Plain reads cost an extra copy (read beside, then copy in, `dstorage.rs:1577`).
- Completion is in order per queue: one slow request (a big texture, a cache miss) delays the status of every request submitted with it.
- Memory: per worker, up to 8 MiB of reusable scratch (two slots, see the cache note); staging bounds compressed bytes in flight at 96 MiB.
- On a GPU-limited PC like the owner's (15-25 fps, GPU-bound), the CPU has spare time. The 2-primary cap was tuned for a CPU-busy case (smooth camera transitions); for driving through the world, more readers may help more than it hurts. **(unsure: needs an A/B test)**

## Risks, bugs and oddities
- **Physical-page destinations always fail** (`dstorage.rs:1540`). The game's own pager does not run in this layer, so it is said to be unused; if a title path ever used it, those assets would silently never load. Confidence: medium (documented as intended).
- **Explicit `LARP_DSTORAGE_WORKERS` removes the burst helpers and adaptive priority stays on unless `LARP_DSTORAGE_PRIORITY` is set.** Setting workers to 2 is therefore not the same as the default 2+2. Confidence: high (`dstorage.rs:657`).
- `File::reopen` permanently gives up for that file after one `ReOpenFile` failure (`dstorage.rs:359`); reads of that archive then serialise on one handle. Confidence: high.
- `READER_SLOT` count is `workers + burst` requested, while slot numbers count started threads (`dstorage.rs:664-676`). If a spawn fails, slots are still unique, just one spare. Harmless. Confidence: high.
- The 16 GB zlib cache is only released on error 1450 during a storage read (`dstorage.rs:1921`), not on commit-limit errors elsewhere (for example `xmem` page commits). See the cache note. Confidence: high.
- Burst workers stay at NORMAL after finishing a job until they next find the queue empty; fine in practice. Confidence: high.
- `is_complete` is polled with `Sleep(1)` by the game: on Windows `Sleep(1)` can sleep up to ~15.6 ms if the system timer resolution is coarse. Whether the layer raises timer resolution is outside these files. **(unsure)**

## How it could be improved
1. **Raise reader count on GPU-limited 6-core PCs** **[pop-in] [low-end]**: test `LARP_DSTORAGE_WORKERS=4` and `=6` against the default while driving the same route; or change `streaming_workers` (`dstorage.rs:575`) to allow 3-4 primaries when the GPU is the bottleneck (for example when frame time is dominated by GPU wait, which `larp_gpu` knows). Impact high, effort small.
2. **Decouple I/O from decoding** **[pop-in]**: issue reads with overlapped I/O (or an I/O-only thread pool) so 8-16 reads are in flight on the SATA SSD while 2 workers decode. Today depth equals busy workers. Impact high, effort large.
3. **Read-ahead of adjacent records** **[pop-in]**: archive records are usually read in nearby offsets; coalescing neighbouring requests of one file into one larger read would cut per-request overhead on SATA. Impact medium, effort medium.
4. **Out-of-order completion within a batch when safe** **[pop-in]**: the console semantics require in-order status, but `larp_gpu::mips` buffers could be landed as each read finishes (it already lands before status). Measure how long statuses wait on the slowest read (`dstorage waits` line) first. Impact medium, effort medium.
5. **Give the first primary a real boost on small CPUs when the GPU is the limit** **[pop-in]**: `allow_above_normal` requires more than 16 frame threads (`dstorage.rs:795`); a GPU-limited 12-thread PC could allow reader 0 `ABOVE_NORMAL` for aged reads. Impact low-medium, effort small.
6. **Log the effective policy once** **[maintainability]**: print base priorities, adaptive on/off, stream-yield, staging and burst threshold in the `dstorage: workers` line so users can see what their settings did. Impact low, effort small.
7. **Avoid the extra copy for plain reads into unguarded memory** **[stutter]**: only reads into GPU-guarded blocks need the side buffer (`dstorage.rs:1569`). Impact low, effort medium.

## Related
- [[larp-hle - world streaming and pop-in (overview)]]
- [[larp-hle - dstorage decoded zlib cache (inflate_cache, scratch, stats)]]
- [[larp-hle - dstorage BCPack store (decoded-result disk cache)]]
- [[larp-hle - placement (CPU cores, thread affinity and priorities)]]
- [[larp-hle - xmem (console memory and physical pages)]]
- [[larp-gpu - mips]] and [[larp-gpu - list]] (other agents)
