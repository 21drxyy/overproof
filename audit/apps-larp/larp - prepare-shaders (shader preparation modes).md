---
crate: larp
files:
  - apps/larp/src/translate/prepare.rs (1473 lines)
  - apps/larp/src/translate/discovery.rs (360 lines)
lines: 1833
tags: [audit, audit/larp, topic/shader-preparation, topic/stutter, topic/shader-cache]
aliases: [Prepare Shaders, prepare-shaders, shader preparation, shader warm-up, Shader preparation Full, Shader preparation Balanced, Shader preparation Fast, --prepare-mode, --pipelines, --jobs, PROGRESS, COMPILE_LIMIT, compile stutter, shader cache warming, PrepareMode, LARP_WORKER_STACK_MB]
---
# Prepare Shaders (the offline shader warm-up before play)

**In one paragraph:** before the game starts, the launcher runs `vodka.exe prepare-shaders <game folder>`. This step reads every file of the game install, finds every console shader inside them (raw `DXBC` containers and compressed `SGD5` archive records), translates each distinct one into PC shader code (DXIL) and stores the result in the on-disk shader cache, so the game does not have to translate it in the middle of play. In **Full** and **Balanced** mode it also asks the graphics driver to build a test pipeline (a PSO, the bundle of shaders and settings the GPU needs before it can draw) for each shader, which catches driver failures early and (probably) warms the driver's own compile cache. This note explains the three modes, how many CPU threads they use, how much memory they may take, and what each printed line means. It is the single most important tool against "first time I see this effect, the game hitches" stutter.

## At a glance
| | |
|---|---|
| Job | Find all shaders in the game folder, translate each once into the disk shader cache, optionally test-compile a host pipeline per shader |
| Runs on | A separate `vodka.exe prepare-shaders` process the launcher starts before the game. One scanner thread (the caller), one `larp-prepare-limits` status thread, and a pool of worker threads |
| Hot path? | No. It runs before play. Its value is that it removes work from the hot path later |
| Depends on | [[larp - translate and shader-info (offline shader survey tools)]] (worker count, thread spawning, `Skipped` report, `check_pipeline`), [[larp-gpu - shader_cache]], [[larp-gpu - pipeline]], [[larp-game - sgd5]], [[larp-shader - container]] |
| Used by | `apps/larp/src/main.rs:333-344` (the `prepare-shaders` command), the launcher (`launcher/src-tauri/src/process/plan.rs:5-11`) |

## How it works

### 1. Choosing the mode (command line and launcher)
- Three modes exist (`apps/larp/src/translate/prepare.rs:17-25`):
  - **Fast**: translate shaders only. No driver pipeline is built.
  - **Balanced**: translate everything; build a test pipeline only for compute shaders and for graphics shaders that earlier play sessions actually drew and that are not already covered by a valid saved driver blob.
  - **Full**: translate everything and build a test pipeline for every shader that translated (or that has a hand-made replacement).
- `PrepareMode::wants_pipeline` is the whole policy (`prepare.rs:28-34`): Fast never; Balanced when the stage is compute (`HwStage::Cs`) or the shader was drawn before; Full always.
- On the command line the default is **Fast**. `--pipelines` means Full; `--prepare-mode fast|balanced|full` picks explicitly; the two flags cannot be combined (`apps/larp/src/main.rs:183-195`, `main.rs:342`; test `prepare.rs:926-943`).
- The launcher's default setting is **Full** (`launcher/src-tauri/src/config.rs:138`). It passes no flag for fast, `--prepare-mode balanced` for balanced and `--pipelines` for full (`launcher/src-tauri/src/process/plan.rs:5-11`). It never passes `--jobs`, so the worker counts below are the automatic ones.

### 2. Setup (`prepare_shaders`, `prepare.rs:433-461`)
1. Remembers how many disk-cache write failures already happened (`prepare.rs:434`), so only this run's failures count at the end.
2. Resolves the game folder (`crate::default_paths`) and loads the config (`LARP_GAME_DIR`, `LARP_DATA_DIR`, `LARP_CACHE_DIR`) (`prepare.rs:436-437`).
3. Reads the title's **screen effect** settings from the same `settings.ini` the game uses, without creating it (`settings_path`, `prepare.rs:406-417`; `prepare.rs:438`). The title id comes from `MicrosoftGame.config` in the game folder. This matters: the comment in `crates/larp-hle/src/settings.rs:472-474` says translation must see the same screen effects as gameplay "before the first cache lookup", i.e. those settings take part in what gets cached. **Changing screen-effect options in the F10 menu after preparing may make some shaders translate again during play (unsure how many).**
4. Points the translator at `<cache>/shaders` (and the pipeline cache at `<cache>/pipelines`, `crates/larp-hle/src/modules/d3d12x.rs:41-44`) and loads hand-made shader replacements (`prepare.rs:439-441`).
5. Opens the host device (`preparation_device`, `prepare.rs:419-431`):
   - Fast: no D3D12 device is made, but `prepare_host_for_cache` probes the real hardware so the cache key uses the same host limits as the game. If that probe fails, the run fails rather than warming the cache with wrong (WARP fallback) settings (comment `prepare.rs:425-428`; test `prepare.rs:607-620`).
   - Balanced/Full: one shared D3D12 device is made by `larp_gpu::shader_cache::pipeline_host`; if that fails the run fails.
6. Checks mesh shader support on that device (`prepare.rs:444-446`).
7. Prints `cache_dir`, then `host wave32=... view_heap_limit=... view_title_limit=...` (the host limits that are part of the cache key), then `containers   scanning for shaders` (`prepare.rs:452-460`).

### 3. Worker count (how many CPU threads)
- `logical` = number of logical processors (12 on a Ryzen 5 5600G) (`prepare.rs:462`).
- `threads = worker_threads(jobs, logical, pipelines, amd, |n| n).min(logical.max(24))` (`prepare.rs:466`). The rules live in `apps/larp/src/translate.rs:911-930`:
  - Fast (no pipelines): `--jobs` if given, else **every logical processor**. Capped at 24 by the `.min(logical.max(24))` above (on a 12-thread CPU that cap is 24, so `--jobs 64` becomes 24).
  - Balanced/Full: `--jobs` clamped to 1..24, else **three quarters of logical processors, clamped to 2..24**, and **at most 8 on an AMD graphics card** (AMD's compiler crashed with more, comment `translate.rs:923`).
- On the owner's PC (12 threads, NVIDIA):

| Mode | Worker threads | Plus | Pipeline checks |
|---|---|---|---|
| Fast | 12 | scanner thread + status thread | none |
| Balanced | 9 | scanner thread + status thread | compute shaders + previously drawn graphics shaders not covered by a valid driver blob |
| Full | 9 | scanner thread + status thread | every translated shader |

- Worker threads are made by `larp_gpu::pipeline::worker_builder` (`translate.rs:893-902`): each reserves an **8 MiB stack** (64 MiB under Wine), changeable with `LARP_WORKER_STACK_MB` (`crates/larp-gpu/src/pipeline.rs:1468-1476`). This is reserved address space, not RAM actually used.
- `LARP_PIPELINE_WORKERS` (the in-game compile worker setting) is **not** read here; only `--jobs` changes this pool.

### 4. Memory throttle (when the PC is short on memory)
- Before each worker takes a job it asks `larp_gpu::pipeline::compile_budget(threads)` (`prepare.rs:467`, `Queue::take` at `prepare.rs:146-177`). That samples Windows' free commit (page-file backed memory) and free physical RAM and uses the tighter one (`crates/larp-gpu/src/pipeline.rs:1405-1412`, `crates/larp-gpu/src/pipeline/make.rs:3245-3247`):
  - 2 GiB or more free: all workers may run.
  - 1 to 2 GiB free: at most **2** at once.
  - under 1 GiB free: **1** at once (`make.rs:3249-3252`, `make.rs:3319-3342`).
- Workers above the allowed number wait, re-checking every 250 ms (`LIMIT_INTERVAL`, `prepare.rs:62`, `prepare.rs:162-172`), so they pick up again when memory recovers even with no other event (test `prepare.rs:1097-1137`).
- Whenever the limit changes, the status thread prints `COMPILE_LIMIT commit N`, `COMPILE_LIMIT ram N` or `COMPILE_LIMIT none 0` (`prepare.rs:182-232`) for the launcher.
- With 64 GB of RAM this throttle should almost never trigger unless the page file is tiny or other programs eat memory.

### 5. Discovery: reading the game folder (`scan`, `prepare.rs:353-402`; `discovery.rs`)
- Walks every file under the given paths (`super::input_files`, `translate.rs:985-989`). **Files over 2 GiB are skipped entirely** (`MAX_FILE`, `apps/larp/src/shader.rs:13`; `discovery.rs:63-66`).
- Small files (1 MiB or less) are read whole. If the file starts like an SGD5 archive, its packed records are unpacked first; then the bytes are searched for the `DXBC` magic (`discovery.rs:68-77`, `visit_slice` at `discovery.rs:46-58`).
- Large files are scanned in **1 MiB windows** (`BLOCK`, `discovery.rs:17`) with a little overlap (6 bytes before, 31 after, `discovery.rs:29-30`) so a marker split across two windows is still found (`scan`, `discovery.rs:81-133`). For each `DXBC` it reads the declared size and part count and rejects impossible ones (more than 256 parts, `discovery.rs:20`, `discovery.rs:113-124`) so one corrupt header cannot force a huge read. SGD5 record headers are collected too. Nearby candidates (within 1 MiB) are merged into one read (`cover`, `discovery.rs:34-42`).
- Second pass: it seeks to each merged span and reads it again, **packed records first, then raw ones** (only if the file had the SGD5 signature somewhere, even at the end) (`discovery.rs:135-155`). This means shader-dense parts of a big archive are read twice (once while scanning, once for real). With 64 GB of RAM Windows' file cache usually serves the second read from memory.
- A file that shrinks while being read is handled; only complete records are used (`discovery.rs:98-103`, `discovery.rs:147-149`).
- Each found container is hashed with BLAKE3 on the scanner thread; only the first copy of each distinct container is sent to workers (`prepare.rs:381-393`). Only the scanner owns the "seen" set (module comment `prepare.rs:1-2`).
- An unreadable file is skipped. Running out of memory while scanning stops the run with `out of memory scanning shaders in <path>` (`check_read`, `prepare.rs:343-351`).
- While scanning, every 2 s it prints `containers   scanning for shaders (files scanned: F, unique shaders: U, processed: P)` (`SCAN_REPORT_INTERVAL`, `prepare.rs:63`, `ScanReporter` at `prepare.rs:319-339`). It also prints while blocked waiting for queue space (`on_wait`, `prepare.rs:388-389`).

### 6. The work queue (bounded memory)
- Each distinct container is copied into its own buffer and pushed onto a queue (`Queue::push_with`, `prepare.rs:105-144`).
- The queue holds at most **256 MiB** of container bytes, counting containers still being worked on (`MAX_BYTES`, `prepare.rs:61`; `State.bytes` comment `prepare.rs:78`). When the memory throttle has cut workers to 2 or fewer, the budget drops to **32 MiB** (`byte_budget`, `prepare.rs:66-73`).
- A single container bigger than the budget is still let in when the queue is empty, alone (`prepare.rs:121`; tests `prepare.rs:1059-1084`, `prepare.rs:1179-1258`).
- If the scanner is blocked on the budget it re-checks every 250 ms even without a wake-up (`prepare.rs:124-138`).
- `Close` (`prepare.rs:249-263`) closes the queue when the scanner or any worker ends or panics, so nobody waits forever. A panicking worker also clears the waiting list and marks the run aborted. The scanner then fails with `shader worker exited during discovery` (`prepare.rs:118-120`; test `prepare.rs:1404-1472`).

### 7. What a worker does with one shader (`prepare.rs:488-532`)
1. `d3d12x::warm_container(&bytes)` translates the container and stores it in the disk shader cache, or finds it already cached (`prepare.rs:494`). This happens in **every** mode; it is the part that removes translation stutter.
2. Only when a device exists (Balanced/Full):
   - Takes the first 16 hex digits of the container hash as its name; checks whether that name is in the "previously drawn" set (`prepare.rs:500-502`).
   - Skips shaders the AMD policy leaves out (only on AMD cards) and shaders whose stage the mode does not want (`prepare.rs:505-506`).
   - `shader_for_preparation` applies a hand-made replacement if one exists, or builds one for a shader that did not translate but has a replacement with its own interface (`prepare.rs:508`, `crates/larp-gpu/src/pipeline.rs:747-760`).
   - `check_resolved` (`prepare.rs:38-52`) then: not requested; or "unsupported mesh" if it is a mesh shader and the device definitely has no mesh shader support; or attempts `check_pipeline`.
   - `check_pipeline` (`translate.rs:201-213`) builds a real D3D12 pipeline with a **stub partner**: a vertex shader is paired with a stub pixel shader, a pixel shader with a stub vertex shader generated from its input signature, a mesh shader with a stub pixel shader, a compute shader alone. Up to 16 stub vertex shaders are cached per worker (`VertexStubs`, `translate.rs:173-199`).
3. Frees the container bytes, tells the queue (`finish`, `prepare.rs:524-525`), records the result (`Stats::record`, `prepare.rs:282-294`) and prints `PROGRESS done/total` every 64 shaders and at the very end (`prepare.rs:296-311`). The total is only known when the scan finishes, so PROGRESS lines appear only after that (`prepare.rs:544-546`).

**Important honesty about Full/Balanced:** the pipeline built here is a test pipeline with a stub partner shader and default state, not the exact pipeline the game will ask for. The code itself says "A failed stub pair does not identify a failing gameplay pipeline" (`prepare.rs:470-471`), and the offline compile guard keeps "only the container identity, never a driver blob or live pipeline key" (`crates/larp-gpu/src/pipeline/compiler_guard.rs:10-12`). So Full mode does **not** fill VODKA's own saved pipeline cache with the game's real pipelines. Its benefit for in-game smoothness depends on the graphics driver caching each shader's compiled code on its own (NVIDIA does keep a disk shader cache) **(unsure how much of the real in-game pipeline compile this saves)**. What it definitely does: finds shaders the driver rejects, so they show in the summary.

### 8. "Previously drawn" shaders (Balanced only)
- `larp_gpu::pipeline::drawn_shaders_to_prepare` (`prepare.rs:476-480`, implementation `crates/larp-gpu/src/pipeline.rs:1426-1454`) returns the shaders of pipelines that earlier sessions recorded as drawn, minus pipelines already covered by a valid saved driver blob. **On a first run there is no history, so Balanced only test-compiles compute shaders.**
- The time this takes is printed as `history_ms` and not counted in `scan_ms` (`prepare.rs:481`, `prepare.rs:547`).

### 9. The end (`prepare.rs:550-590`)
- No containers: prints `prepared     0/0 shaders (no shader containers found)` and succeeds (`prepare.rs:550-553`).
- Otherwise prints warnings for unsupported mesh checks and failed pipeline checks to stderr, then:
  - `timing       wall_ms=… scan_ms=… dedup_ms=… enqueue_ms=… shader_worker_ms=… pipeline_worker_ms=… workers=N mode=… history_ms=…`
  - `prepared     OK/TOTAL shaders (H cached, M newly translated, P pipelines, S skipped)`
  - up to 40 `skipped      N x <reason> (hash, hash, …)` lines (see `Skipped` in [[larp - translate and shader-info (offline shader survey tools)]]).
- Finally, if any disk-cache write failed during this run, it fails with "Shader preparation incomplete. Check free space and write access in the cache folder, then retry." (`check_cache_writes`, `prepare.rs:593-601`). It finishes all work and prints the summary first.

## File by file
- **`apps/larp/src/translate/prepare.rs`**: the `prepare-shaders` command. Mode enum and policy, the bounded queue with its three condition variables (`ready`, `space`, `limit_changed`), the status thread, stats and progress lines, the scanner driver, settings path resolution, device choice, the main function and the cache-write check. Tests (`prepare.rs:603-1473`) cover: Fast needs a hardware probe but no device; cache-write failures fail the run; PROGRESS batching and never going backwards; a producer error never prints a partial total; a slow last shader still gets progress ticks; a panicking worker wakes the status thread; COMPILE_LIMIT changes are reported with no completions; settings path resolution without creating folders; pipeline counts separate failures from skips; mesh support handling; mode policy; CLI flag parsing; unreadable files skipped but out-of-memory fatal; the scan stops at the first rejected job; each distinct container is sent once; packed shaders found in nested folders; empty scans; oversized jobs run alone; a stopped worker releases a blocked scanner; throttled workers notice recovered memory; workers drain the queue while limits change; blocked scans still report progress; scans stop reporting on abort.
- **`apps/larp/src/translate/discovery.rs`**: streaming discovery of shader containers inside large files: 1 MiB windows, marker validation, span merging and the packed-then-raw order. Tests (`discovery.rs:158-360`) check: packed before raw and early stop on both paths; markers split at window edges and a late SGD5 signature; nested containers emitted once per offset; corrupt lengths and truncated tails do not hide good records; short reads never request the whole file; an invalid part count does not force a whole-file reread; failed buffer growth is reported as out of memory; truncation during either pass keeps complete records.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `PrepareMode` | `prepare.rs:17-53` | Fast / Balanced / Full, and which shaders get a pipeline check |
| `PipelineCheck` | `prepare.rs:55-59` | Not requested, unsupported mesh, attempted (ok or failed) |
| `byte_budget` | `prepare.rs:66-73` | 256 MiB queue, 32 MiB when throttled to 2 or fewer workers |
| `Queue` / `State` | `prepare.rs:75-245` | Bounded work queue between scanner and workers; also gates active workers by memory |
| `Queue::report_status` | `prepare.rs:182-232` | Status thread: COMPILE_LIMIT lines and progress ticks during slow tails |
| `Close` | `prepare.rs:249-263` | Closes the queue on exit or panic so nothing deadlocks |
| `Stats` | `prepare.rs:265-312` | Counts done/skipped/pipelines/failed and prints PROGRESS |
| `ScanReporter` | `prepare.rs:319-339` | "files scanned / unique / processed" line, deduplicated |
| `check_read` | `prepare.rs:343-351` | Unreadable file = skip; out of memory = fail |
| `scan` / `scan_with_interval` | `prepare.rs:353-402` | Walks files, hashes containers, submits new ones |
| `settings_path` | `prepare.rs:406-417` | Finds the title's settings.ini without creating anything |
| `preparation_device` | `prepare.rs:419-431` | Hardware probe (Fast) or shared device (Balanced/Full) |
| `prepare_shaders` | `prepare.rs:433-591` | The command |
| `check_cache_writes` | `prepare.rs:593-601` | Fails the run on any cache write error |
| `visit` | `discovery.rs:61-79` | Entry: small file whole, large file streamed |
| `scan` (discovery) | `discovery.rs:81-156` | Two-pass windowed scan |
| `cover` | `discovery.rs:34-42` | Merges nearby candidate ranges into one read |
| `visit_slice` | `discovery.rs:46-58` | Emits packed records or raw containers from one buffer |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `--prepare-mode fast/balanced/full` | CLI: fast; launcher: full | Mode | `main.rs:189-190`, `main.rs:342` |
| `--pipelines` | off | Same as Full (legacy) | `main.rs:185-187` |
| `--jobs N` | automatic | Worker threads (Fast: any, capped 24; Balanced/Full: 1..24) | `main.rs:191-194`, `prepare.rs:466` |
| Launcher "Settings > Advanced > Shader preparation" | Full | Picks the mode | `launcher/src-tauri/src/config.rs:138`, `plan.rs:5-11` |
| `LARP_WORKER_STACK_MB` | 8 (64 on Wine) | Stack reserved per worker thread, 0 = Rust default | `crates/larp-gpu/src/pipeline.rs:1468-1476` |
| `LARP_GAME_DIR`, `LARP_DATA_DIR`, `LARP_CACHE_DIR` | config | Game folder, settings location, cache location | `prepare.rs:436-439` via `larp_core::Config` |
| `MAX_BYTES` | 256 MiB | Queue memory budget | `prepare.rs:61` |
| `LIMIT_INTERVAL` | 250 ms | Memory re-check and COMPILE_LIMIT rate | `prepare.rs:62` |
| `SCAN_REPORT_INTERVAL` | 2 s | Scan progress line rate | `prepare.rs:63` |
| `PROGRESS_INTERVAL` | 2 s | Progress tick during slow tails | `prepare.rs:64` |
| `BLOCK` | 1 MiB | Scan window and merge distance | `discovery.rs:17` |
| `MAX_DXBC_PARTS` | 256 | Rejects impossible DXBC headers | `discovery.rs:20` |
| `MAX_FILE` | 2 GiB | Larger files are skipped | `apps/larp/src/shader.rs:13` |
| Memory thresholds | 1 GiB / 2 GiB / 3 GiB | Throttle to 1 / 2 / all workers | `crates/larp-gpu/src/pipeline/make.rs:3249-3252` |

## Log messages
These go to standard output / error of the `prepare-shaders` process, which the launcher reads (`launcher/src-tauri/src/process/preparation.rs`).
- `cache_dir    <path>`: where translated shaders are stored.
- `host         wave32=… view_heap_limit=… view_title_limit=…`: host limits that are part of the cache key; if these change (new GPU or driver behaviour), old cache entries do not match.
- `containers   scanning for shaders` and `containers   scanning for shaders (files scanned: F, unique shaders: U, processed: P)`: discovery progress.
- `PROGRESS d/t`: shaders done out of total; only after the scan has finished.
- `COMPILE_LIMIT commit N` / `COMPILE_LIMIT ram N`: workers reduced to N because free commit or free RAM is low. `COMPILE_LIMIT none 0`: back to full speed.
- `timing       wall_ms=… scan_ms=… dedup_ms=… enqueue_ms=… shader_worker_ms=… pipeline_worker_ms=… workers=… mode=… history_ms=…`: where time went. `enqueue_ms` large = workers were the bottleneck; `scan_ms` large = disk reading was. `shader_worker_ms`/`pipeline_worker_ms` are summed over all workers.
- `prepared     X/Y shaders (H cached, M newly translated, P pipelines, S skipped)`.
- `skipped      N x <reason> (hash, …)` and `skipped      and N more reasons`: shaders that did not translate; digits in reasons are shown as `#`.
- `prepared     0/0 shaders (no shader containers found)`: wrong folder or encrypted/compressed files only.
- `Shader preparation: N mesh pipeline checks unsupported on this device.`
- `Shader preparation: N pipeline checks failed. These pipelines may need to compile during play.`
- `Shader preparation: N shader cache errors.` followed by the error "Shader preparation incomplete. Check free space and write access in the cache folder, then retry."
- `out of memory scanning shaders in <path>` (error).
- `shader worker exited during discovery` (error; a worker crashed).
- Diagnostics builds only: `shader preparation: selected device validation capability`, `shader preparation: pipeline check failed` (first 4).

## Performance
- **Disk:** every byte of every file up to 2 GiB in the game folder is read at least once on every run, plus a re-read of shader-dense spans. On a SATA SSD (about 550 MB/s) that is roughly 2 seconds per GB of install, so a 100+ GB install takes several minutes of pure reading even when every shader is already cached **(the install size is unsure)**. Nothing in these files remembers which files were already scanned.
- **CPU:** hashing (BLAKE3) happens on the single scanner thread (`dedup_ms`). Translation and driver compiles run on 9 to 12 workers. On a 6-core/12-thread CPU Full uses 9 workers + scanner + status thread, leaving some room for the driver's own threads.
- **Memory:** at most 256 MiB of queued container bytes, plus per-worker translation memory, plus the driver's compile memory in Balanced/Full (the reason for the commit throttle). Each worker keeps up to 16 stub vertex shaders of at most 16 KiB (`translate.rs:177`, `translate.rs:190`). The seen-set holds one 32-byte hash per distinct container.
- **Locks:** the queue mutex is taken per push/take/finish; `take` calls the memory sampler (a `GlobalMemoryStatusEx` call) while holding it (`prepare.rs:156`). Stats mutex per completion. Both are cheap relative to a translation.
- **Video memory:** only the Balanced/Full device; test pipelines are dropped right after creation (`.map(drop)`, `translate.rs:208-211`).

## Risks, bugs and oddities
- **Files over 2 GiB are silently skipped** (`discovery.rs:63-66`, `translate.rs:985-989`, `shader.rs:12-13`). The comment says the limit exists because files are "read whole into memory for now", but discovery now streams in 1 MiB windows, so the reason no longer applies. If any game archive is larger than 2 GiB, its shaders are never prepared and must translate during play. Nothing is printed about the skip in `prepare-shaders`. Confidence: high that it happens, **unsure** whether this title has such files.
- **Balanced on a first run only checks compute shaders** because the drawn-history is empty (`crates/larp-gpu/src/pipeline.rs:1427-1430`). Users who pick Balanced on day one get almost Fast. Confidence high.
- **Full/Balanced pipeline checks use stub partners** and are not saved as pipelines (`prepare.rs:470-471`, `compiler_guard.rs:10-12`). The real in-game pipelines are still created at runtime. Confidence high on behaviour; benefit size unsure.
- `worker_threads` comment says an explicit `--jobs` is clamped "1 to 24, as `LARP_PIPELINE_WORKERS` is", but the runtime clamps `LARP_PIPELINE_WORKERS` numbers to 1..32 (`crates/larp-gpu/src/pipeline/make.rs:3223`). Documentation mismatch only. Confidence high, impact low.
- `.min(logical.max(24))` at `prepare.rs:466` is a no-op for Balanced/Full (already capped at 24) and only caps Fast `--jobs`. Harmless.
- The second discovery pass re-reads spans already read in the first pass (`discovery.rs:135-155`). Extra I/O on cold cache. Confidence high, impact medium on slow disks.
- A crash in a worker aborts preparation for everything that was still queued (`Close` clears the queue, `prepare.rs:255-258`). Intended, but a single driver crash loses the run. Confidence high.

## How it could be improved
1. **[stutter] [low-end]** Remove or raise the 2 GiB `MAX_FILE` limit for streaming discovery, and print a line for every skipped large file. Impact high if the title has large archives, effort small.
2. **[low-end]** Keep a small index of (path, size, modified time) → container hashes from the last run, and skip re-reading unchanged files whose hashes are all already cached. Turns a multi-minute SATA SSD scan into seconds on later launches. Impact high (launch time), effort medium.
3. **[stutter]** Make Balanced fall back to Full behaviour when there is no draw history yet, or tell the user that the first run should be Full. Impact medium, effort small.
4. **[stutter]** Use the recorded real pipeline descriptions (the same history Balanced already reads, `created::list`) to build and save the **real** pipelines offline into VODKA's pipeline blob cache, instead of stub pairs. This would remove pipeline-compile hitches, not just translation hitches. Impact high, effort large.
5. **[stutter]** Order the queue so previously drawn and compute shaders come first; a cancelled or crashed run then still covers what matters most. Impact medium, effort medium.
6. **[low-end]** On a 6-core CPU with an NVIDIA card, test whether 9 workers actually beat 6 to 8 in Full mode (the driver may spawn its own compile threads). Expose the chosen count in the launcher. Impact low to medium, effort small.
7. **[maintainability]** Fix the `LARP_PIPELINE_WORKERS` clamp comment at `translate.rs:908-909`. Impact low, effort small.
8. **[low-end]** Avoid the second read in discovery by keeping candidate bytes from the first pass when the span fits in the current window. Impact medium on cold cache, effort medium.

## Related
- [[larp - translate and shader-info (offline shader survey tools)]]
- [[larp-gpu - shader_cache]]
- [[larp-gpu - pipeline]]
- [[larp-hle - settings]]
- [[launcher - process]]
