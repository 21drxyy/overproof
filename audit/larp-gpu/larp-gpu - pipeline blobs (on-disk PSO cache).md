---
crate: larp-gpu
files:
  - crates/larp-gpu/src/pipeline/blobs.rs (1632 lines)
  - crates/larp-gpu/src/pipeline/cache_hardware.rs (53 lines)
lines: 1685
tags: [audit, audit/larp-gpu, topic/pipelines, topic/disk-cache, topic/stutter]
aliases: [pipeline cache, PSO cache, blob cache, GetCachedBlob, CachedPSO, blobs folder, blobs-pix, VICBLOB1, pipeline blob writers, larp-pipeline-blobs, ByteGate, disk index, passed over, VKD3D_CONFIG, pipeline_library_app_cache, cache reuse line, LARP_TEST_COMPUTE_CONTAINER]
---
# On-disk PSO blob cache (blobs.rs)

**In one paragraph:** After the graphics driver compiles a PSO (pipeline state object: shaders plus settings, compiled to GPU code), D3D12 can hand back a "cached blob" of the result. Next time, giving that blob back lets the driver skip almost all the compile work, turning seconds into milliseconds. `blobs.rs` stores one such blob per pipeline as its own file under the cache folder, reads it back when the same pipeline is needed again, writes new ones from a small pool of background writer threads, and keeps memory bounded while doing so. It replaced the D3D12 "pipeline library" (one giant file that had to be rewritten whole: 5.35 GB, 79 s per save, and lost entirely if the game crashed before saving; `blobs.rs:10-14`). This cache is why the second launch is much smoother than the first.

## At a glance
| | |
|---|---|
| Job | Name, read, validate, create-from, write and count per-pipeline driver blobs; give the "cache reuse" log lines |
| Runs on | Pipeline workers and title threads (read + create), `larp-pipeline-blobs-N` writer threads (3 on the owner's PC), the host's once-per-second sweep (`save_soon`), end of run (`end`) |
| Hot path? | Not per frame. Per PSO creation: one file read (`std::fs::read`) plus a hash check, then the driver call |
| Depends on | [[larp-gpu - pipeline host (host PSO building and root signatures)]] (calls `pipeline` and `name`), `compiler_guard`, [[larp-gpu - pipeline created and manifest (creation lists and cache manifest)]] (saved by the writer), [[larp-gpu - pipeline make (compile queue, workers and memory limits)]] (priority, bulk phase), [[larp-gpu - drivercache (driver shader cache control)]] (`uncached_pipeline_created`), [[larp-gpu - shader cache (translated shader disk cache)]] (counts in the reuse line) |
| Used by | `host.rs` PSO creation, `make.rs` (`unless_on_disk`, `on_disk`, `PASSED_OVER`, `MADE`, `LOADED`, `startup_drained`, `report_cache_reuse`, `stall_note`), `pipeline.rs` (`use_pipeline_cache`, `save_pipeline_cache`, `prepare_host`, `removal_note`), `manifest.rs` |

## How it works

### 1. Where the files are
- The launcher calls `use_pipeline_cache(dir)` (`crates/larp-gpu/src/pipeline/blobs.rs:65`).
- Entries go in `dir/blobs/` normally, `dir/blobs-pix/` when a PIX GPU capture is running, or `dir/blobs-<16 hex>/` under Wine/vkd3d-proton, one folder per vkd3d build + shader interface key + driver cache UUID (`entries`, `blobs.rs:78`; `vkd3d_host`, `blobs.rs:113`). On the owner's native Windows PC it is just `blobs/`.
- Each entry is `blobs/<first 2 hex digits>/<other 30 hex digits>` (`path_of`, `blobs.rs:324`), 256 sub-folders.
- File layout: an 8-byte tag `VICBLOB1`, the blob length (u64), the first 16 bytes of the blob's BLAKE3, then the driver's blob (`header`, `blobs.rs:331-340`). Anything short, mistagged or with a wrong hash counts as **damaged** and is treated as missing (`validated_payload`, `blobs.rs:342`).

### 2. A pipeline's name
`name(kind, root, code, state)` (`blobs.rs:313`): BLAKE3 over kind ("compute", "graphics", "graphics rectangles", "graphics rectangles zero-gs", "mesh triangles"), the serialized root signature (plus NVIDIA sampler places), each stage's DXIL bytes, and the graphics state text, each length-prefixed. First 32 hex digits. So any change in translation output, root signature or state gives a new name and the old blob is simply never read again (old files are **never deleted** by this code).

### 3. Making a PSO with the cache (`pipeline`)
`pipeline(name, kind, create)` (`blobs.rs:725`):
1. **Warm-only pass-over**: if this thread is in a warm-only pass (`unless_on_disk`, `blobs.rs:489`, used by make for pipelines compiled only to leave a blob) and the entry is already queued or on disk, return `E_ABORT` immediately without compiling; `passed_over()` tells the caller it is not a failure (`pass_over_if_on_disk`, `blobs.rs:505`). Compute is never passed over. The name is also recorded for the manifest (`LAST_NAME`).
2. `read(name)` (`blobs.rs:541`): first the in-memory writer queue (`QUEUED`), else the file. Read time is counted.
3. **Found**: call the driver with `CachedPSO` set (`Attempt { cached: Some }`). Success: counted as **loaded** (`LOADED`). Refusal (other driver version, other adapter, damaged): code counted in `REFUSED`, first one logged at debug, entry marked for replacement.
4. **Absent / damaged / refused**: compile without a blob (`MADE` += 1, `drivercache::uncached_pipeline_created()`), then `GetCachedBlob` and `queue` it for writing.
5. Each driver call is listed in `CALLS` (thread, load/make, name, start time) so a device-removed report or a 30 s stall report can say what was running (`call`, `blobs.rs:243`; `removal_note`, `stall_note`).
6. Every driver call goes through `compiler_guard::create` (`Attempt::create`, `blobs.rs:710`).

### 4. Fast "is it on disk?" (`DiskIndex`)
`on_disk(name)` (`blobs.rs:519`) is used thousands of times at startup to decide whether to skip warm-only compiles. Instead of a `metadata` call per name, the first call builds `DiskIndex` (`blobs.rs:372`): 256 `RwLock<HashSet<[u8;16]>>` buckets filled by scanning all 256 sub-folders with up to 8 threads using only directory metadata (size > header). Loads still validate the full hash. Entries are removed from the index when a load is refused or damaged, and added when written.

### 5. Writing (`queue`, writers, `ByteGate`)
- `queue` (`blobs.rs:995`) first reserves room in `QUEUED_BYTES` (`ByteGate`, `blobs.rs:847`): at most an eighth of free commit, between 16 MiB and 256 MiB (`queue_cap`, `blobs.rs:925`). Pipeline workers wait up to 5 s for room (`ROOM_PATIENCE`); title threads never wait, and if full their blob is simply not kept ("pipeline blobs: the writers' queue had no room for a blob...", first time only). This was added because 24 compiling workers outran 2 to 4 writers and pushed commit charge up (issue #129).
- The blob sits in `QUEUED` (a `Mutex<HashMap>`) so another pipeline with the same name gets it from memory immediately.
- `send` (`blobs.rs:1057`) starts the writer pool on first use: `(logical/4)` clamped 2..4 threads named `larp-pipeline-blobs-N` (**3 on the owner's 12-thread CPU**), each with its own channel; entries are sharded by name hash so jobs for one name stay in order.
- Writers follow the compile workers' priority (NORMAL in bulk phases, BELOW_NORMAL in play, `blobs.rs:1071`, `1076`).
- `write` (`blobs.rs:1106`): skip if a whole entry exists (unless replacing), else write header + blob to `<name>.<pid>.<seq>.tmp` with a reused thread-local buffer, then rename. A file under an entry's name is therefore always complete. Created folders are remembered (`CREATED_DIRS`) to avoid repeated `create_dir_all`.
- `save_soon` (`blobs.rs:1172`), called by the host's once-per-second sweep: at most every 20 s, if new entries were written or the creation list/manifest has pending data, a writer saves the creation list and manifest **before** its next entry (`run_writer`, `blobs.rs:939`; `request_save`). Tested to save once, ahead of a 1000-entry backlog (`blobs.rs:1571`).
- `end` (`blobs.rs:1260`) at exit waits **up to 2 s** for the queue to drain, then logs the counts. Anything still queued is lost and recompiled next run.

### 6. Wine / vkd3d-proton specifics
`prepare_host` (`blobs.rs:197`) appends `pipeline_library_app_cache` to `VKD3D_CONFIG` before the device is made, so vkd3d-proton puts SPIR-V and the driver's pipeline cache into each blob instead of its own `vkd3d-proton.cache` (measured: loads went from 1.7-2.6 s to 1-23 ms). Not relevant on native Windows.

### 7. Reporting
- `report_cache_reuse(checkpoint)` (`blobs.rs:1213`): info line **"pipelines: {checkpoint} cache reuse"** at "startup" and at "render phases", with shader cache hits/misses/store failures and blob loaded/made/no entry/damaged/refused/written/pending/write failed/no blob/not kept. **This is the line to check whether the PSO cache is working.**
- `say` (`blobs.rs:1274`): debug "pipeline blobs since the start: ..." with all counters and timings (reads, writes, GetCachedBlob, create with/without blob per kind, MB).
- `valid_payload(name)` (`blobs.rs:561`): full hash check used by offline preparation.

## File by file
- **`crates/larp-gpu/src/pipeline/blobs.rs`**: everything above. Tests (`blobs.rs:1328-1632`): reuse summary is cumulative and non-destructive; the stall snapshot never waits on the call registry and shows at most 4; only graphics/mesh record manifest names; the disk scan uses metadata and loads validate payload, including repair and directory recreation; `end` flushes every shard and `valid_payload` catches damage; producers wait for room and resume; an oversize blob goes alone and waits are bounded; only workers wait for room; the queue cap shrinks with commit headroom; the list save jumps ahead of a backlog once; writers drain producers under the cap and stop at shutdown.
- **`crates/larp-gpu/src/pipeline/cache_hardware.rs`**: a single `#[ignore]`d hardware test (needs a D3D12 adapter, `LARP_TEST_COMPUTE_CONTAINER` and `LARP_SHADER_REPLACE`). It forces the shader cache folder to become a file so writes fail, then checks that offline preparation and live use still produce identical DXIL, that failed stores are counted, and that DXIL is only shed once the disk cache really holds it again. It is declared only under `#[cfg(test)]` (`pipeline.rs:19-20`) and exercises [[larp-gpu - shader cache (translated shader disk cache)]].

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `use_pipeline_cache` / `dir` / `entries` | `blobs.rs:65`, `70`, `78` | Cache folder selection |
| `vkd3d_host` / `prepare_host` | `blobs.rs:113`, `197` | Wine-specific folder and `VKD3D_CONFIG` |
| `name` / `path_of` | `blobs.rs:313`, `324` | Entry naming |
| `header` / `validated_payload` / `valid_payload` | `blobs.rs:334`, `342`, `561` | File format and checks |
| `DiskIndex` / `on_disk` | `blobs.rs:372`, `519` | Fast presence check |
| `unless_on_disk` / `passed_over` | `blobs.rs:489`, `499` | Warm-only skipping |
| `pipeline` / `Attempt` | `blobs.rs:725`, `703` | Load-or-compile with the blob |
| `queue` / `ByteGate` / `queue_cap` | `blobs.rs:995`, `847`, `925` | Bounded write queue |
| `send` / `run_writer` / `write` | `blobs.rs:1057`, `939`, `1106` | Writer pool and atomic writes |
| `save_soon` / `save_created` / `end` | `blobs.rs:1172`, `154`, `1260` | Periodic and final saves |
| `report_cache_reuse` / `say` | `blobs.rs:1213`, `1274` | Logging |
| `MADE` / `LOADED` / `PASSED_OVER` | `blobs.rs:217-218`, `694` | Global counters |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `VKD3D_CONFIG` | (user's) | Under Wine, `pipeline_library_app_cache` is appended | `blobs.rs:201-209` |
| `LARP_TEST_COMPUTE_CONTAINER` / `LARP_SHADER_REPLACE` | unset | Only for the ignored hardware test | `cache_hardware.rs:11` |
| `QUEUE_CAP` / `QUEUE_FLOOR` | 256 MiB / 16 MiB | Writer queue byte limits (an eighth of commit headroom in between) | `blobs.rs:894-895` |
| `ROOM_PATIENCE` | 5 s | Worker wait for writer room | `blobs.rs:902` |
| Writer threads | logical/4 clamped 2..4 (3 here) | Blob writers | `blobs.rs:959-961` |
| Save interval | 20 s | Creation list / manifest save | `blobs.rs:1176` |
| End flush | 2 s | Max wait for writes at exit | `blobs.rs:1264` |
| `TAG` | `VICBLOB1` | File format tag | `blobs.rs:331` |

## Log messages
- **"pipelines: startup cache reuse"** / **"pipelines: render phases cache reuse"** (info): the scoreboard. Many `made_without` / `no_entry` on a second launch means the cache is not being reused.
- "pipeline blobs: the host refused a cached blob (another driver, adapter or vkd3d-proton build, or a damaged blob)..." (debug, first only): expected once after a GPU driver update; every pipeline recompiles that run.
- "pipeline blobs: the writers' queue had no room for a blob, it is not kept..." (warn, first only).
- "pipeline blobs: the host gave none for a pipeline, it is compiled again by the next run" (warn, first only).
- "pipeline blobs: an entry was not written" (warn, first only) with path.
- "pipeline blobs since the start: ..." (debug) at list saves, the end and diagnostics.
- "pipeline creations: listed for the next start" / "the list for the next start is not saved" and "pipeline warm manifest: saved for the next start" / "not saved".
- "pipeline blobs: writer thread did not start" (warn).
- Wine only: "pipeline blobs: this host's entries (...)", "vkd3d-proton: keeps compiled pipelines in their cached blobs, not in a cache of its own".

## Performance
- **Disk read per load**: each PSO load reads its whole blob with `std::fs::read` on the calling thread. The module notes ~11.7 GB of blobs for ~95k pipelines (about 120 KB average, `make.rs:21-23`). At startup in `auto` preload mode about 18k PSOs are loaded, roughly 2 GB, which on the owner's ~550 MB/s SATA SSD is at least ~4 s of pure reading (spread over 12 workers, so it overlaps compile/driver time). A first draw of a released "warmed" pipeline in-world also reads its blob on the **title thread** (via `make_here`), adding SSD latency to that hitch.
- **Disk index scan**: first `on_disk` call lists 256 folders with ~90k files using up to 8 threads; a one-off cost of some hundreds of ms on SATA **(unsure; not measured in code)**.
- **Write path** bounded to 256 MiB in flight; 3 writers at below-normal priority in play. Each write is create tmp + write + rename (NTFS metadata heavy).
- **Locks**: `QUEUED` mutex (lookup per read), `CALLS` mutex (push/remove per driver call), `REFUSED` mutex (on refusal). All short.
- **Disk growth**: entries are never deleted; old translations' blobs accumulate forever (the replaced library had grown to 5.35 GB). See improvements.

## Risks, bugs and oddities
1. **No eviction** of stale entries: after translator updates or driver updates, unreachable blobs stay forever. On a 550 MB/s SATA SSD with limited space, the folder can grow to many GB. Confidence high.
2. **2-second end flush** (`blobs.rs:1264`): with a big queue (up to 256 MiB) at exit, blobs are lost and recompiled next run. Confidence high, impact low-medium.
3. **Title threads never wait for queue room** (`blobs.rs:918-920`): correct for latency, but means some in-world compiled blobs are dropped when the queue is full, causing the same stall next run. Logged once. Confidence high.
4. **`DiskIndex` only built once** per run; if another process (offline warm tool) writes blobs meanwhile they are not seen until restart (only matters for concurrent tools). Confidence medium.
5. **A refused blob is reported once at debug level** (`blobs.rs:764-771`): after an NVIDIA driver update every pipeline recompiles (minutes at startup) and the user only sees it via the reuse line. Confidence high.
6. **`read` holds the `QUEUED` lock only briefly**, then reads the file without lock: fine.

## How it could be improved
1. **[low-end] [stutter]** Add a cache cleanup: record last-used run per entry (or a generation file) and delete entries unused for N runs, or delete everything older than the current translator/driver identity. Keeps the cache small on SATA SSDs and speeds the index scan. Impact medium, effort medium.
2. **[stutter]** When the driver refuses blobs because of a new driver version (`D3D12_ERROR_DRIVER_VERSION_MISMATCH`), show an on-screen note "Rebuilding shader cache after driver update" and log at info. Impact medium (user understanding), effort small.
3. **[stutter] [low-end]** Read blobs with unbuffered/overlapped I/O or prefetch the blobs of "drawn" pipelines in one sequential pass ordered by file location at startup, so SATA SSD reads are batched instead of 18k random reads. Impact medium, effort medium.
4. **[stutter]** Let title threads wait a few ms for writer room (or give them a small reserved share), so blobs compiled during gameplay are not dropped. Impact low-medium, effort small.
5. **[stability]** Extend the end flush to e.g. 10 s when the queue is large, or flush in proportion to bytes queued. Impact low, effort small.
6. **[low-end]** Compress blobs (LZ4) on write: NVIDIA blobs compress well; halves disk reads on SATA. Impact medium, effort medium. **(unsure)** of compression ratio.

## Related
- [[larp-gpu - pipeline host (host PSO building and root signatures)]]
- [[larp-gpu - pipeline make (compile queue, workers and memory limits)]]
- [[larp-gpu - pipeline created and manifest (creation lists and cache manifest)]]
- [[larp-gpu - drivercache (driver shader cache control)]]
- [[larp-gpu - shader cache (translated shader disk cache)]]
