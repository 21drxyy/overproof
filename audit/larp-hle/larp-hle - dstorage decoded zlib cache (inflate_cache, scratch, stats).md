---
crate: larp-hle
files:
  - crates/larp-hle/src/modules/dstorage/inflate_cache.rs (924 lines)
  - crates/larp-hle/src/modules/dstorage/scratch.rs (150 lines)
  - crates/larp-hle/src/modules/dstorage/stats.rs (376 lines)
lines: 1450
tags: [audit, audit/larp-hle, topic/streaming, topic/dstorage, topic/memory, topic/pop-in, topic/diagnostics]
aliases: [decoded zlib cache, inflate cache, zlib working set, zlib reuse, 16 GB cache, LARP_INFLATE_CACHE_MB, LARP_INFLATE_STATS, scratch buffers, archive retry, RPF retry, Adler-32 trailer, dstorage stats, dstorage diagnostics report]
---
# Decoded zlib RAM cache, worker scratch buffers and storage statistics

**In one paragraph:** When the camera turns or you drive back and forth, the game often asks DirectStorage for the *same* compressed blocks again. Even when Windows still has the file bytes in its own memory cache, each repeat costs a full zlib inflate. `inflate_cache.rs` keeps recently inflated zlib blocks in RAM so a repeat is just a memory copy. Overproof raised its size to **16 GB on PCs with about 64 GB of RAM** (the owner's). The same file also contains a careful "re-read and retry" for damaged-looking archive records. `scratch.rs` gives each worker thread two reusable buffers so it does not allocate memory for every read. `stats.rs` is the diagnostics-build report of what storage requests are doing and where their time goes.

## At a glance
| | |
|---|---|
| Job | RAM cache of inflated zlib blocks; archive-record retry; per-worker reusable buffers; diagnostics counters |
| Runs on | The DirectStorage worker threads (see [[larp-hle - dstorage (DirectStorage scheduler and workers)]]); the report runs on the GPU side's 5-second report hook |
| Hot path? | Yes: every plain zlib request between 4 KiB and 4 MiB goes through `serve` |
| Depends on | `dstorage.rs` (`inflate`, `inflate_zlib`, `unpacked_source`, `Request`, `File`), `blake3`, `zlib_rs` |
| Used by | `execute` (`dstorage.rs:1594`), `unpack` (`dstorage.rs:1700`), `read_exact_at` (`dstorage.rs:1899`) |

## How it works

### The decoded zlib cache (`inflate_cache.rs`)

**What is cached.** Only requests whose options are exactly "zlib" or "zlib from memory" (`inflate_cache.rs:194`). BCPack texture requests go to the separate disk store instead ([[larp-hle - dstorage BCPack store (decoded-result disk cache)]]). Destinations must be **4 KiB to 4 MiB** (`MAX_RECORD_BYTES`, `inflate_cache.rs:16`, and `inflate_cache.rs:198-201`), and also no bigger than one shard's budget.

**How big.** `budget_mb` (`inflate_cache.rs:75`), by total RAM in GiB:
| RAM reported | Budget |
|---|---|
| 60 GiB or more (a 64 GB PC reports ~63) | **16,384 MB (16 GB)**, the Overproof change |
| 48-59 | 768 MB |
| 24-47 | 512 MB |
| 15-23 | 192 MB |
| less, or unknown | 0 (cache off) |

`LARP_INFLATE_CACHE_MB` overrides it, but never above 16,384 (`MAX_BUDGET_MB`, `inflate_cache.rs:12`, applied at `inflate_cache.rs:98`). The budget is split evenly over **16 shards** (`SHARDS`, `inflate_cache.rs:9`): 1 GiB each on the owner's PC. Each shard holds at most `MAX_ENTRIES` = 16,384 entries (`inflate_cache.rs:15`), chosen so 64 KiB archive blocks can fill the full 16 GB (test at `inflate_cache.rs:687-693`). Log line at first use: `dstorage: decoded zlib working set mb=16384`.

**The key** (`Key`, `inflate_cache.rs:29`): for a file, the file's open "generation" number, the offset and the compressed size; for a memory source, a BLAKE3 hash of the compressed bytes (`inflate_cache.rs:223`); plus the destination size. The generation changes every time a file is opened (`dstorage.rs:322`), so:
- the cache never survives a restart (it is RAM only), and
- if the game closes and reopens an archive, every block of that archive misses and the old entries linger until evicted. **(unsure how often the game reopens archives; the `dstorage: file opened` debug log would show it)**

**Lookup and fill** (`serve_with_limit`, `inflate_cache.rs:193`):
1. Pick the shard by mixing offset and generation (`shard`, `inflate_cache.rs:120`), lock it, look up. A hit marks the entry "recently used" and returns a shared pointer (`Arc`) to the bytes; the copy into game memory happens outside the lock.
2. On a miss, with no lock held: read and inflate into a fresh, zero-filled vector of the destination size, keep only the bytes produced, insert into the shard (`inflate_cache.rs:242-259`).
3. Failed decodes are never cached; instead an `Entry::Replay` keeps the compressed source so the recovery path and the final error use the same bytes (`inflate_cache.rs:248-250`).
4. Requests too small, too large or with the cache off still decode into a private buffer (`Entry::Uncached`) so that a decoder that wrote past its returned length (libdeflate's fast loop can) never leaks those bytes into game memory (`inflate_cache.rs:201-216`, test `padded_short_stream_publishes_only_the_returned_prefix`).

**Eviction: "second chance" (CLOCK).** `Shard::insert` (`inflate_cache.rs:50`): entries sit in a FIFO; to make room, the oldest is checked: if it was used since it was inserted, it gets its flag cleared and goes to the back; otherwise it is dropped. So frequently re-requested blocks (things you keep looking at) survive a one-off scan of new world data. A value bigger than the whole shard budget, or a key already present, is not inserted. Memory is charged by the vector's capacity (the full destination size).

**Releasing memory.** `release_decoded` (`inflate_cache.rs:109`) empties every shard (each dropped outside its lock). Copies already handed to workers stay alive until they finish. It is called from exactly one place: the DirectStorage file read, when Windows returns `ERROR_NO_SYSTEM_RESOURCES` (1450) (`dstorage.rs:1921-1925`). The comment at `inflate_cache.rs:78` says "under memory pressure release_decoded gives all of it back", but nothing else watches memory pressure.

**Reuse statistics.** With `LARP_INFLATE_STATS=1`, every 1,024 cacheable requests it logs `dstorage: zlib reuse requests=... memory=... hits=... reused_mb=...` (`count`, `inflate_cache.rs:131`). This is the way to see if 16 GB is earning its keep.

### The archive retry (`recover`, `retry_archive`)
When an inflate fails on a file source (`recover`, `inflate_cache.rs:265`, called from `unpack` and `Entry::fill`):
1. Bounds check: record and output at most 4 MiB, else give up before reading (`inflate_cache.rs:333`).
2. Re-read the record with the file's **original** handle, not the per-worker one (`inflate_cache.rs:278`), and BLAKE3-hash it (`inflate_cache.rs:351`) to tell "the read was bad" from "the data really is bad".
3. Decode it with zlib-rs into a separate buffer.
4. If that fails, and the output is exactly 64 KiB, and the archive name ends in `.rpf`, read up to 4 extra bytes past the record: some RPF records leave the end of the 4-byte Adler-32 checksum out of their stated size (#827, `inflate_cache.rs:359-374`). The record must then decode completely, fill the whole 64 KiB, and pass the checksum (`finish_record`, `inflate_cache.rs:304`).
5. Only a verified, complete stream is copied to the output; the first decoder's partial writes are otherwise left alone (`inflate_cache.rs:353-356`, `387`).
6. It always logs `dstorage: retried archive read with zlib-rs` (warn) with archive, offset, digest, whether the bytes changed, and the reason. A record of all zeros on both reads gets its own reason `archive record was all zeros on both reads` (`inflate_cache.rs:382-384`), which usually means a damaged or incomplete game file.

### Worker scratch buffers (`scratch.rs`)
- Each worker thread keeps two idle vectors, one for **file reads** and one for the **intermediate** buffer between zlib and BCPack (`IDLE`, `scratch.rs:17-19`).
- Together they retain at most `RETAIN_CAP` = **8 MiB** (`scratch.rs:9`). A request needing more allocates fresh and frees it afterwards, without evicting the warm buffers (`scratch.rs:40-56`, `83-98`).
- A read may borrow an idle intermediate buffer if it is big enough (`scratch.rs:45-49`).
- Buffers keep their old bytes (no zeroing); only the requested prefix is visible, and file reads must fill it completely before use (`scratch.rs:21-23`). This avoids zeroing megabytes per request.
- Also used by the BCPack store for hits (`store.rs:862`).
- 8 MiB per worker, 4 workers: at most 32 MiB retained on the owner's PC.

### Storage statistics (`stats.rs`)
- In ordinary builds every function is an empty stub (`mod off`, `stats.rs:47-71`); no cost.
- In builds with the `diagnostics` feature (`mod on`, `stats.rs:74`), each worker charges time to the phase it is in: Read, Inflate, Unpack (BCPack), Write, Store (`Phase`, `stats.rs:14`; `boundary`/`timed`, `stats.rs:130-148`). Phases are exclusive: nested phases take their own time.
- Every 5 seconds (registered at `dstorage.rs:690`), `report` (`stats.rs:281`) logs at debug level:
  - `dstorage requests, last N s: count (MB of destination; file sources, memory), failed, by kind: zlib, BCn, zlib+BCn ...`
  - `dstorage destination sizes: to 4 KiB ..., 4-16 KiB ..., ... over 16 MiB ...`
  - `dstorage time per request, ms by phase (workers busy on average X): plain ..., decoded ..., from the store ...`
  - `dstorage waits: in the queue median/99%/worst; Submit to status entry ...; queue now N waiting, M running, most waiting after a Submit; staging refusals; max_head_bypasses capped_starts capped_probes`
  - then the BCPack store's line (`store::report`).
- "Workers busy on average" near the worker count (2 to 4 on the owner's PC) plus a growing "in the queue" wait means the workers are the bottleneck, not the disk.
- The wait lists are unbounded vectors between reports (`QUEUE_US`, `STATUS_US`, `stats.rs:117-118`), fine for 5-second windows.

## File by file
- `inflate_cache.rs`: the 16-shard CLOCK cache of inflated zlib blocks, its RAM-based budget, `release_decoded`, the optional reuse counter, and the archive re-read/retry with the RPF Adler-32 trailer fix. Tests (`inflate_cache.rs:391-924`) check cached output equals direct output, partial writes on damaged streams, short and truncated records, eviction order, pressure release keeping in-flight copies, the 16 GB budget tiers, retry bounds, zero-record diagnosis and memory sources that change between calls.
- `scratch.rs`: per-thread reusable read and intermediate buffers capped at 8 MiB together; tests check reuse, the shared cap and that outliers do not displace warm buffers.
- `stats.rs`: diagnostics-only counters and the 5-second report; one test of the head-of-line bypass counters.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `MAX_BUDGET_MB`, `MAX_ENTRIES`, `MAX_RECORD_BYTES`, `SHARDS` | `inflate_cache.rs:9-16` | Size limits |
| `Shard::get`, `Shard::insert` | `inflate_cache.rs:42-72` | Lookup and second-chance eviction |
| `budget_mb`, `budget` | `inflate_cache.rs:75-102` | RAM tiers and env override |
| `release_decoded` | `inflate_cache.rs:109` | Drops the whole cache |
| `count` | `inflate_cache.rs:131` | `LARP_INFLATE_STATS` reuse log |
| `Entry`, `Entry::fill` | `inflate_cache.rs:159-184` | Decoded, uncached or replay result |
| `serve`, `serve_with_limit` | `inflate_cache.rs:189-260` | Cache front door |
| `recover`, `retry_archive`, `finish_record` | `inflate_cache.rs:265-389` | Archive re-read and RPF trailer fix |
| `Scratch::read`, `Scratch::intermediate` | `scratch.rs:31-37` | Get a reusable buffer |
| `RETAIN_CAP` | `scratch.rs:9` | 8 MiB per thread |
| `timed`, `started`, `finished`, `report` | `stats.rs:143-360` | Diagnostics |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `LARP_INFLATE_CACHE_MB` | by RAM: 16,384 at 60+ GiB, 768, 512, 192, else 0 | Cache size in MB, max 16,384; `0` turns it off | `inflate_cache.rs:94` |
| `LARP_INFLATE_STATS` | off | `1`: log reuse every 1,024 requests | `inflate_cache.rs:133` |
| `SHARDS` | 16 | Lock shards | `inflate_cache.rs:9` |
| `MAX_RECORD_BYTES` | 4 MiB | Largest cached block and retry limit | `inflate_cache.rs:16` |
| min cached size | 4 KiB | Smaller blocks are not cached | `inflate_cache.rs:201` |
| `RETAIN_CAP` | 8 MiB | Scratch kept per worker | `scratch.rs:9` |
| report interval | 5 s (GPU side's report) | Diagnostics builds | `stats.rs:3` |

## Log messages
- `dstorage: decoded zlib working set mb=N` (info, once): the cache size chosen. Owner should see 16384.
- `dstorage: zlib reuse requests= memory= hits= reused_mb=` (info, with `LARP_INFLATE_STATS=1`): hit rate.
- `dstorage: retried archive read with zlib-rs` (warn): a zlib block failed and was re-read; `recovered=true` means it was saved.
- `dstorage: archive retry read failed` (warn): the re-read itself failed.
- Reasons in `dstorage: request failed: zlib (...)`: `archive record was all zeros on both reads`, `record size outside archive retry limits`, `no archive retry for a memory source`, `completed record did not fill destination`, `incorrect data check`.
- Diagnostics builds: the four `dstorage ...` report lines described above.

## Performance
- **RAM:** up to 16 GB of private, committed memory on the owner's PC once filled, plus about 1.6 KB of bookkeeping per 64 KiB entry **(unsure: rough estimate of HashMap/VecDeque overhead)**. The memory is only allocated as blocks are decoded.
- **Commit charge:** every cached byte counts against the Windows commit limit (RAM + page file). It is only given back on error 1450 during a storage read. If commit runs out somewhere else first (for example while `xmem` commits physical pages, which logs a crash, `xmem.rs:1484`), the cache is not shed. See [[larp-hle - xmem (console memory and physical pages)]].
- **Interaction with the game's memory report:** `XMemGetWorkingSetStatistics` tells the game its "used" memory is the whole process's commit (`xmem.rs:1650-1651`), which includes this cache. A full 16 GB cache makes the game believe it is even further over its ~13.5 GB budget. Whether the game reduces streaming because of that is not known. **(unsure)**
- **Interaction with Windows' file cache:** Windows keeps recently read archive bytes (compressed) in its standby memory for free. Memory taken by this cache is memory Windows cannot use for that. A GB of compressed archive in the OS cache saves SSD reads; a GB here saves CPU inflate time only. On a SATA SSD, saving disk reads may be worth more than saving inflate time. With 64 GB this trade is probably fine, but it is worth measuring. **(unsure)**
- **CPU:** hits are a lock, a hash lookup and a memcpy. Memory sources pay a BLAKE3 hash of the compressed bytes on every request (fast, several GB/s).
- **Locks:** 16 shard mutexes, held only for lookup/insert, never during I/O or decode.

## Risks, bugs and oddities
- **Cache only shrinks on error 1450 in a storage read** (`dstorage.rs:1921`). On a PC near its commit limit, other allocations (GPU driver, `xmem` page commits) can fail first. Confidence: high.
- **Comment and behaviour differ:** `inflate_cache.rs:78` promises release "under memory pressure", but there is no general memory-pressure watcher. Confidence: high.
- **Reopened files waste cache space** because keys include the open generation (`inflate_cache.rs:228`). Confidence: high that it happens if the game reopens; unsure how often it does.
- **Eviction scan can be long:** `insert` loops while over budget, each second-chance entry being moved to the back (`inflate_cache.rs:55-68`). With 16,384 entries all marked used, one insert can rotate the whole queue once. That is a few microseconds to a millisecond under the shard lock in the worst case **(unsure: not measured)**. Confidence: medium.
- **`count` is only per 1,024 requests and never resets**, so short sessions may log nothing. Confidence: high.
- The RPF trailer fix only applies to 64 KiB outputs from files whose name ends `.rpf` (`inflate_cache.rs:361`): narrow but deliberate. Confidence: high.

## How it could be improved
1. **Measure, then size the cache** **[pop-in] [low-end]**: run with `LARP_INFLATE_STATS=1` for a drive; if `reused_mb` grows slowly compared with requests, try `LARP_INFLATE_CACHE_MB=4096` so Windows keeps more compressed archive data in its file cache. Impact medium, effort small.
2. **Real memory-pressure release** **[stability]**: register `CreateMemoryResourceNotification(LowMemoryResourceNotification)` or check `GlobalMemoryStatusEx` every few seconds and halve the cache when available memory or commit headroom is low; also call `release_decoded` from `xmem::commit` before giving up on `ERROR_COMMITMENT_LIMIT` (`xmem.rs:1484`). Impact medium-high, effort small.
3. **Key by file identity, not open generation** **[pop-in]**: use the `store::FileId` (path, size, time) the file already has (`dstorage.rs:165`) so a reopened archive still hits. Impact medium (if the game reopens), effort small.
4. **Exclude the cache from the game's "used" figure** **[pop-in]**: subtract cache bytes in `XMemGetWorkingSetStatistics` (`xmem.rs:1650`), or better, report only the title's own memory. Impact unknown, possibly high; effort small to medium.
5. **Cache BCPack-after-zlib intermediates or small BCPack outputs in RAM too** **[pop-in]**: textures are what pop in most visibly; a RAM tier in front of the disk store would avoid SATA reads for repeats. Impact medium, effort medium.
6. **Bound eviction work per insert** **[stutter]**: cap second-chance rotations per insert (for example 64) and evict the next entry regardless. Impact low, effort small.

## Related
- [[larp-hle - dstorage (DirectStorage scheduler and workers)]]
- [[larp-hle - dstorage BCPack store (decoded-result disk cache)]]
- [[larp-hle - world streaming and pop-in (overview)]]
- [[larp-hle - xmem (console memory and physical pages)]]
