---
crate: larp-hle
files: []
lines: 0
tags: [audit, audit/larp-hle, topic/streaming, topic/pop-in, topic/overview]
aliases: [pop-in, objects popping in, world loading, streaming overview, SATA SSD streaming, why things pop in]
---
# World streaming and pop-in: the path through larp-hle (overview)

**In one paragraph:** This hub note ties the storage-related notes together for the owner's question: "why do objects pop in while driving from a SATA SSD?" It has no code files of its own; each step links to the note that documents it in detail.

## The path of one streamed asset
1. The game's streaming pager maps physical pages for the asset (`XMemMapPhysicalPagesScatter`): [[larp-hle - xmem (console memory and physical pages)]].
2. It enqueues read requests and calls Submit: [[larp-hle - dstorage (DirectStorage scheduler and workers)]].
3. A worker (2 primary + 2 burst on the owner's PC) picks the request by priority class.
4. Plain zlib: served from the 16 GB RAM cache or read and inflated: [[larp-hle - dstorage decoded zlib cache (inflate_cache, scratch, stats)]].
5. BCPack textures: served from the on-disk store or read, inflated and decoded: [[larp-hle - dstorage BCPack store (decoded-result disk cache)]].
6. Bytes are written to game memory or a GPU mip buffer; the GPU side is told.
7. The batch's status entry turns complete only when every earlier read is done; the game polls it with `Sleep(1)`.

## The owner's PC with default settings
| Setting | Value |
|---|---|
| Storage workers | 2 primary (normal priority) + 2 burst (below normal idle, normal working) |
| Burst wake threshold | 4 waiting reads, or a High/Realtime read with both primaries busy |
| Staging budget | 96 MiB |
| zlib inflater | libdeflate |
| Decoded zlib RAM cache | 16 GB (16 shards of 1 GB), only released on error 1450 |
| BCPack disk store | up to 256 GB in the cache folder |
| Thread placement | nothing bound; game pinning dropped; game priorities capped at +1 |
| Reads in flight on the SSD | at most 4 (one per busy worker, synchronous) |

## Likely pop-in causes in this layer (ranked, all need measuring)
1. **Low I/O depth on SATA**: synchronous reads, one per worker, at most 4 in flight. (`dstorage.rs:1891`)
2. **Only 2 primary workers** on 12-thread CPUs, a cap tuned for CPU-bound cases, while the owner is GPU-bound. (`dstorage.rs:575`)
3. **In-order completion**: one slow read holds back its whole batch. (`dstorage.rs:1113`)
4. **The memory report**: the game is told it uses the whole process's memory (plus the 16 GB cache), far over its budget. If it throttles streaming on that, it would cause pop-in. (`xmem.rs:1651`, unsure)
5. **BCPack store hits on SATA** read larger, decoded bytes from a second file. (`store.rs:857`, unsure)

## How to measure (no code changes)
- Check `launcher.log` for `dstorage: workers`, `dstorage: decoded zlib working set`, `thread placement:` and `title memory: the title asked how much it uses`.
- `LARP_INFLATE_STATS=1` for zlib cache hit counts.
- A diagnostics build prints `dstorage waits: in the queue ...` and `workers busy on average` every 5 s.
- A/B drives: `LARP_DSTORAGE_WORKERS=4` and `=6`; `LARP_INFLATE_CACHE_MB=4096`; store disabled (delete the `dstorage` cache folder and set `LARP_DSTORAGE_CACHE_GB=0`); `LARP_CORES=primary`.

## Related
- [[larp-hle - placement (CPU cores, thread affinity and priorities)]]
- [[larp-hle - files and storage (virtual drives and title paths)]]
- [[larp-gpu - pager]], [[larp-gpu - mips]] (other agents)
