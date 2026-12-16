---
crate: larp-hle
files:
  - crates/larp-hle/src/modules/dstorage/store.rs (1482 lines)
lines: 1482
tags: [audit, audit/larp-hle, topic/streaming, topic/dstorage, topic/disk-cache, topic/pop-in, topic/textures]
aliases: [BCPack store, decoded-result store, dstorage cache, data.bin, index.bin, texture decode cache, LARP_DSTORAGE_CACHE_GB, LARP_DSTORAGE_CACHE_CHECK, dstorage store, launcher dstorage cache option]
---
# The BCPack decoded-result store (texture decode cache on disk)

**In one paragraph:** Many of the game's textures are stored in BCPack, an Xbox-only compression of GPU texture blocks that a PC GPU cannot read, so Overproof decodes them on the CPU. This store keeps the *decoded* bytes of each BCPack request on disk, in the cache folder (`dstorage\data.bin` and `index.bin`), across runs. The next time the same request comes, it is served by reading the decoded bytes and copying them, with no inflate and no BCPack decode. It is capped at **256 GB by default**, never deletes anything, and simply stops storing when full. On the owner's SATA SSD this is a trade: less CPU work, but more bytes read from the disk.

## At a glance
| | |
|---|---|
| Job | Persist decoded BCPack results; serve them on later runs |
| Runs on | DirectStorage workers (lookups, reads, making the copy to store); one writer thread `dstorage store` (loads the index at start, then appends) |
| Hot path? | Yes for BCPack requests: a lookup per request; a disk read per hit |
| Depends on | `dstorage.rs` (`Request`, options), `scratch.rs`, `larp_formats::bcpack::IDENTITY`, `zlib_rs::crc32`, `blake3` |
| Used by | `execute` (`dstorage.rs:1604-1637`); opened by the app at `apps/larp/src/run.rs:52` with `cfg.cache_subdir("dstorage")` |

## How it works

### Start-up
1. `open` (`store.rs:240`) reads `LARP_DSTORAGE_CACHE_GB` (default 256, `DEFAULT_CAP_GB`, `store.rs:63`; the launcher's DirectStorage cache option sets this variable, `launcher/src-tauri/src/process/environment.rs:465-466`) and starts the thread `dstorage store`.
2. While it loads, the state is `LOADING`: requests can still be queued for writing, but nothing is served (counted as "store not read yet").
3. `load` (`store.rs:316`) opens both files read/write with share mode read-only (so a second Overproof process cannot write the same store).
4. Each file starts with a 48-byte header: the magic `larp dstorage` and a BLAKE3 **identity** of the store format, the BCPack decoder's source and tables, and the BC7 reading switch (`identity`, `store.rs:268`). If either header does not match (a new decoder version, first run), **both files are emptied** (`store.rs:335-352`) and the log says `dstorage store: new (another decoder, format or none before)` with how many MB were thrown away.
5. Otherwise the index is read in ~64 KiB chunks (`INDEX_CHUNK_RECORDS`, `store.rs:70`). Each 72-byte record (`INDEX_RECORD`, `store.rs:57`) has its own CRC-32; a bad record or one that points past the data is skipped. A torn index tail and unindexed data tail (a crash mid-write) are cut off (`store.rs:391-397`). A later record for the same key wins.
6. The in-memory index is 16 sharded hash maps behind read/write locks (`INDEX_SHARDS`, `store.rs:124`), so writers publishing one shard do not block lookups in others.
7. Log: `dstorage store: read entries=... mb=... cap_gb=... bad_records=... torn_index_bytes=... unindexed_data_bytes=...`. Then the state becomes `READY` and the thread becomes the writer.

### Which requests are stored
`wanted` (`store.rs:703`): only requests with BCPack bits set (with or without zlib in front), from a file (not memory), whose file identity is known. Plain zlib is **not** stored: per the comment, its inflate is cheap and a hit would read more bytes than the compressed source it replaces (`store.rs:699-702`).

The 48-byte **key** (`Key::of`, `store.rs:677`): FNV hash of the lower-case path, file size, file modification time, offset, source size, intermediate size (zlib stage), destination size and decoding bits. If the game is updated (size or time changes), old entries simply never match.

### A hit
`Wanted::get` (`store.rs:823`) looks up the key, then `read` (`store.rs:857`):
- reads the whole record (header, path, payload) through a per-thread handle on `data.bin` into a reusable scratch buffer (`READER`, `store.rs:749`),
- checks magic, path length, key, path text and the **CRC-32 of the entire payload** (`store.rs:868-872`),
- on any mismatch evicts the entry from the index (only if it still points at the same place, `evict`, `store.rs:177`) and the request is decoded normally.
`execute` then copies the bytes into the destination (`dstorage.rs:1606-1623`).

With `LARP_DSTORAGE_CACHE_CHECK=1` in diagnostics builds, every hit is also decoded and compared (`check`, `store.rs:44`; `checked`, `store.rs:908`), logging `dstorage store: a stored result differs from its decode` for mismatches.

### A miss and the write
1. During the decode, `keep` (`store.rs:791`) copies the decoded output if the writer's queue has room: at most **256 MiB** of decoded bytes waiting (`QUEUE_BYTES`, `store.rs:62`). If not, the result is just not stored (counted as "writer's queue full").
2. After the destination is written, `put` (`store.rs:887`) appends it to the writer queue and wakes the writer if it was idle.
3. `write` (`store.rs:599`) takes batches of up to 32 entries or 16 MiB (`take_batch`, `store.rs:581`; a single larger entry goes alone).
4. `append_batch` (`store.rs:456`) skips duplicates, skips entries that would pass the cap (and logs `dstorage store: full (LARP_DSTORAGE_CACHE_GB); nothing more is stored` once), writes each data record (merged with its header into one write if the payload is 64 KiB or less), then **one** `index.bin` write for the whole batch, then publishes to the in-memory shards. Data is always written before its index record, for crash safety.
5. Any write error stops all storing for the run (`dstorage store: a write failed; nothing more is stored in this run`).

There is no eviction and no compaction: once `data.bin` reaches the cap, nothing new is stored until the identity changes or the files are deleted.

## File by file
- `store.rs`: the whole store: file format, identity, loading with crash recovery, sharded index, hit path with CRC verification, writer queue and batching, file identity (`FileId`) used by `dstorage.rs`, diagnostics report line, and tests (`store.rs:969-1481`) for startup failure, queue limits, cap parsing, round-trip reload, scratch reuse, transient reader failures, corrupted records, decoder-identity changes, over-cap batches, legacy format 1, shard locking and multi-chunk index loads.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `Store` | `store.rs:127` | Paths, cap, state, sharded index, writer queue, counters |
| `open` | `store.rs:240` | Starts the store thread |
| `identity` | `store.rs:268` | Decoder/format fingerprint; a change empties the store |
| `load` | `store.rs:316` | Reads and repairs the index |
| `append_batch`, `take_batch`, `write` | `store.rs:456-624` | The writer |
| `FileId::of`, `basename` | `store.rs:628-650` | File identity (path, size, mtime) |
| `Key::of`, `Key::shard` | `store.rs:669-691` | Request key and shard |
| `wanted` | `store.rs:703` | Is this request storable |
| `Wanted::get`, `read`, `keep`, `put`, `checked` | `store.rs:821-930` | Hit, verify, copy-out, enqueue, check |
| `Kept` | `store.rs:775` | Decoded copy holding writer-queue room |
| `report` | `store.rs:934` | Diagnostics line |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `LARP_DSTORAGE_CACHE_GB` | 256 | Cap on `data.bin` size in GB; `0` stores nothing new (existing entries are still served) | `store.rs:241` (set by the launcher option, `environment.rs:466`) |
| `LARP_DSTORAGE_CACHE_CHECK` | off | `1` in diagnostics builds: decode every hit and compare | `store.rs:47` |
| `QUEUE_BYTES` | 256 MiB | Decoded bytes waiting for the writer | `store.rs:62` |
| `WRITE_MERGE_MAX` | 64 KiB | Merge header and payload into one write | `store.rs:65` |
| `WRITE_BATCH_MAX`, `WRITE_BATCH_BYTES` | 32 entries, 16 MiB | Writer batch | `store.rs:67-68` |
| `INDEX_SHARDS` | 16 | Index lock shards | `store.rs:124` |
| `FORMAT` | 1 | File layout version | `store.rs:52` |

## Log messages
- `dstorage store: new (another decoder, format or none before) emptied_mb=N` (info): the store was reset. After an Overproof update that changed the BCPack decoder, the first drive will be slower.
- `dstorage store: read entries=... mb=... cap_gb=... bad_records=...` (info): loaded fine.
- `dstorage store: cannot be opened; nothing is stored or served` (warn): for example another Overproof is running, or the cache folder is not writable.
- `dstorage store: full (LARP_DSTORAGE_CACHE_GB); nothing more is stored` (debug).
- `dstorage store: a write failed; nothing more is stored in this run` (warn): disk full or I/O error.
- `dstorage store: a stored result differs from its decode` (warn, check mode only).
- Diagnostics builds: `dstorage store (on|full|being read|...): BCPack requests served N (MB), not found, bad entries, ... stored N (MB), already stored, not stored: writer's queue full N, over the cap N; in the store N entries, X GB; checked, different`.

## Performance
- **Disk space:** up to 256 GB by default. On a 1 TB SATA SSD that is a lot; the launcher option lowers it.
- **Disk bandwidth on SATA:** a hit reads the *decoded* size, which is larger than the compressed source the miss would have read (BCPack plus zlib typically compresses texture blocks around 1.5-3x **(unsure: depends on content)**). At ~550 MB/s, reading the decoded bytes can cost more disk time than reading the source; it saves CPU decode time. Hits also come from a different file (`data.bin`) than the archive, so they compete with archive reads for the same SATA queue. On the owner's GPU-limited PC the CPU has headroom, so the store may help less there than on a CPU-limited PC with an NVMe drive. This should be A/B tested with the diagnostics report's "from the store" read time vs "decoded" time. **(unsure)**
- **Write traffic:** each first-time decode is written once; the first long drive after a reset writes many GB, which competes with archive reads on a SATA drive.
- **CPU per hit:** CRC-32 over the whole payload plus a memcpy.
- **RAM:** the index (about 72 bytes per entry plus hash-map overhead) and up to 256 MiB of queued copies.
- **Threads:** one writer thread, normal priority, not placed.

## Risks, bugs and oddities
- **`LARP_DSTORAGE_CACHE_GB=0` does not turn hits off:** the cap only limits new writes (`append_batch`, `store.rs:498`; `keep` checks `full`, `store.rs:795`); an existing store is still loaded and served. To fully disable you must delete the `dstorage` cache folder as well. Confidence: high.
- **No eviction ever:** a full store keeps whatever was decoded first (often the opening areas) and never learns new areas. Confidence: high.
- **First run after a decoder change silently empties up to hundreds of GB** (`store.rs:337`); not a bug, but a surprise. Confidence: high.
- `wanted` returns a `Wanted` while the store is still `LOADING` (`store.rs:707-709`), so decodes during loading pay for a copy that `put` may later store; fine, but those requests cannot hit. Confidence: high.
- Index load uses `(index_len - HEADER)` (`store.rs:355`); the identity check guarantees the file is at least 48 bytes, so no underflow. Confidence: high.
- Hits read through a per-thread handle opened with `FILE_SHARE_READ | FILE_SHARE_WRITE` (`store.rs:740`) while the writer appends; reads only go to published (fully written) records. Confidence: high.

## How it could be improved
1. **A/B test the store on SATA** **[pop-in] [low-end]**: compare a drive with the store warm against one with the `dstorage` folder deleted and `LARP_DSTORAGE_CACHE_GB=0`; on a GPU-limited PC with a SATA SSD, decoding may be faster than reading decoded bytes. Impact medium, effort small.
2. **A real off switch** **[maintainability]**: make cap `0` skip `open` entirely (`store.rs:240`). Impact low, effort small.
3. **Store compressed with a fast codec (LZ4) or only for expensive formats** **[pop-in]**: cut hit read size so SATA drives benefit too; or store only BC7/BC6H where BCPack decode is slowest. Impact medium, effort medium.
4. **LRU-ish replacement** **[pop-in]**: when full, start a new generation file and drop the oldest, so newly visited areas get cached. Impact medium, effort large.
5. **Lower default cap on small or SATA drives** **[low-end]**: e.g. cap at 10% of free space. Impact low, effort small.
6. **Low-priority writer** **[stutter]**: run the writer at `THREAD_PRIORITY_BELOW_NORMAL` with background I/O priority so first-run writes do not delay archive reads. Impact low-medium, effort small.

## Related
- [[larp-hle - dstorage (DirectStorage scheduler and workers)]]
- [[larp-hle - dstorage decoded zlib cache (inflate_cache, scratch, stats)]]
- [[larp-hle - world streaming and pop-in (overview)]]
- [[larp-formats - bcpack]] (other agent)
