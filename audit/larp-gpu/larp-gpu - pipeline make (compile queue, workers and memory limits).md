---
crate: larp-gpu
files:
  - crates/larp-gpu/src/pipeline/make.rs (4996 lines)
  - crates/larp-gpu/src/pipeline/make/prebind.rs (224 lines)
lines: 5220
tags: [audit, audit/larp-gpu, topic/pipelines, topic/stutter, topic/threads, topic/memory]
aliases: [PSO compile queue, pipeline workers, compile workers, shader compile stutter, pipeline stall, Compiling pipelines banner, menu hold, startup hold, preload, warm blobs, watchdog feeder, LARP_PIPELINE_WORKERS, LARP_PRELOAD_THREADS, LARP_PRELOAD_CPU, LARP_IN_WORLD_PIPELINE_WORKERS, LARP_PRELOAD_NO_DEPTH, LARP_KEEP_GRAPHICS_PIPELINES, LARP_KEEP_MIN_FREE_MB, LARP_WAIT_PIPELINES, LARP_QUAD_VARIANT_WAIT, LARP_LAZY_PIPELINES, LARP_LAZY_DRAWN_REPLAY, LARP_CUT_PSO_PRELOAD, LARP_WARM_SIBLINGS, LARP_PIPELINE_BANNER, LARP_HIDE_PIPELINE_BANNER, LARP_PIPELINE_HOLD_PRIORITY, LARP_PIPELINE_RECOVERY, LARP_THROTTLE_NV_COMPILER, LARP_NV_COMPILER_PRIO, LARP_AMD_GLASS_PREPASS, LARP_PSO_PREBIND, LARP_D3D12_GBV, pipeline: stall on draw/dispatch]
---
# Pipeline compile queue, workers and memory limits (make.rs)

**In one paragraph:** Before a PC graphics card can draw anything it needs a *PSO* (pipeline state object: the bundle of shaders plus fixed settings, compiled by the graphics driver into GPU machine code). Compiling one takes from milliseconds to many seconds. The game creates about 84,000 to 95,000 pipelines and can draw with any of them without warning. `make.rs` is the scheduler that decides **which** PSOs get compiled, **when**, **by which thread**, **how many at once**, **at what CPU priority**, and **what to do when a draw needs one that is not ready** (wait, compile it on the spot, or drop the draw). It also shows the "Compiling pipelines" banner, holds the game at its menu during the first big compile burst, keeps the game's own watchdog from killing it during long compiles, and throttles compiling when Windows runs low on RAM or commit. This is the file that matters most for **shader compile stutter**.

## At a glance
| | |
|---|---|
| Job | Priority queue of host pipeline jobs; worker thread pool; draw-time wait policy; memory-aware throttling; startup hold and banner; watchdog feeding |
| Runs on | `larp-pipelines-N` worker threads (9 steady / 12 at startup on the owner's PC, see below); `larp-pipelines-progress` (every 250 ms); `larp-watchdog-feed` (every 500 ms); `larp-pipelines-listed` (once at start); title render/recording threads when they wait or compile in place |
| Hot path? | `ready()` runs on every draw/dispatch's pipeline lookup: one `OnceLock` load plus an atomic when made. Anything past that is the **stutter path** |
| Depends on | [[larp-gpu - pipeline (title pipelines and shader translations)]], [[larp-gpu - pipeline host (host PSO building and root signatures)]], [[larp-gpu - pipeline blobs (on-disk PSO cache)]], [[larp-gpu - pipeline created and manifest (creation lists and cache manifest)]], [[larp-gpu - drivercache (driver shader cache control)]], `crate::list::WorkerSlot`, `crate::cardmem`, `crate::overlay`, `crate::stall`, `crate::host` |
| Used by | `pipeline.rs` (`created`, `ready`, `peek`, `shared`, `waiting`, `making_now`, `startup_active`, `wait_until_all_made`, `feed_watchdog_at`...), the launcher (through `pipeline.rs` re-exports) |

## How it works

### 1. Life of one pipeline job (`Pending`)
`Pending` (`crates/larp-gpu/src/pipeline/make.rs:360`) is one title pipeline's host-PSO job: its shaders, graphics state, queue state (`NOT_QUEUED`, `QUEUED`, `REQUESTED`, `MAKING`, `make.rs:2485-2490`), the made PSO in a `OnceLock`, a cross-run `key` (32 hex digits of BLAKE3 over stage names, shader hashes and the full graphics state description, `key_of`, `make.rs:788`), the frame a draw first asked for it (`asked`, `u64::MAX` = never), and flags `warmed` (made once for its disk blob then released) and `slow` (a world wait for it expired).

On creation (`Pending::new`, `make.rs:397`) each job gets a **preload tier** (`make.rs:46-54`):
- compute: `TIER_NONE` (compute has its own lane and is always kept);
- uses a culling shader or a "bake" pixel shader (`draw::BAKE_PIXEL_SHADERS`): `TIER_DRAWN`;
- depth-tested world geometry (`GraphicsState::is_depth_tested_geometry`): `TIER_NONE`;
- no render targets (depth-only, shadow casters): `TIER_NO_DEPTH_SHADOW`;
- everything else not depth tested (lighting, post effects, UI, decals): `TIER_NO_DEPTH_OTHER`.
A pipeline drawn in an earlier session is raised to `TIER_DRAWN` (`mark_preload_drawn`, `make.rs:466`). `TIER_PREDICTED` is for optional guesses (section 9).

`shared()` (`make.rs:1640`) dedupes jobs by key in the global `SHARED` map, so the list replay and the title's own creation of the same pipeline share one job.

### 2. Who queues what at startup (`created`, `listed`)
The first title creation calls `created()` (`make.rs:1800`), which once per run either:
- **normal mode** (default): calls `listed()` (`make.rs:1902`), which sets `HOLD` (the startup hold) and spawns `larp-pipelines-listed`. That thread loads the cache manifest, reads the list of every pipeline the title created in earlier runs (`created::list()`), resolves their stored shader containers, and queues **all of them** (tens of thousands) before the game even asks. For pipelines whose quad-mask variant was drawn before, or which draw to a render-target set a variant was drawn with, the variant is queued too (`make.rs:2011-2020`). Logs "pipelines: those of the title's creations in earlier runs are queued".
- **lazy mode** (`LARP_LAZY_PIPELINES=1`, `make.rs:1659`): no full replay. Only compute pipelines and those drawn before (if `LARP_LAZY_DRAWN_REPLAY=1`) or predicted are queued (`preload_on_creation`, `make.rs:1792`; `select_lazy`, `make.rs:1857`). Logs "pipelines: selective startup for lazy compilation".

Every title creation then goes through `queue()` (`make.rs:1647`) unless the job was already warmed or one of its shaders is in `LARP_SKIP_PIPELINES`.

### 3. The queue and its priority order (`Queue`)
`QUEUE` (`make.rs:2769`) is **one global mutex** holding six lanes (`make.rs:2497-2523`). A worker takes (`pop_any`, `make.rs:2722`) in this order:
1. `requested`: a draw or dispatch is waiting for it right now;
2. `compute_queued`: compute pipelines ("the slowest to make start with every worker free");
3. `preload_drawn`: drawn in earlier sessions, bake, cull;
4. `preload_shadows`: depth-only shadow casters;
5. `preload_other`: other non-depth-tested graphics, and predictions;
6. `queued`: everything else (mostly depth-tested world geometry).

Within graphics lanes, `pop_from_graphics` (`make.rs:2747`) looks up to `GRAPHICS_SCAN = 256` entries ahead (`make.rs:2495`) for a job none of whose **brand-new** shaders another worker is already translating, to avoid two workers translating the same shader at once (credited with -14% cold CPU, `make.rs:2746`). The `compiling` list tracks first-use shader keys per worker (`Queue::begin`, `make.rs:2695`).

`start()` (`make.rs:2833`) pushes and wakes one worker of the right class. If no worker thread could be started at all, the caller compiles it inline (`claim_without_workers`, `make.rs:2820`).

### 4. How many workers (owner's PC worked out)
`worker_count()` (`make.rs:3211`) and helpers:
- `memory_cap` (`make.rs:3131`): installed RAM <=16 GiB: 4, <=24: 6, <=32: 8, <=64: 16, more: 24, unknown: 8. Rationale: each compile uses about 400 to 600 MB of driver working set.
- `default_workers_for` (`make.rs:3143`), the **steady** count: three quarters of logical processors, clamped 2..24, capped by RAM.
- `hold_workers_for` (`make.rs:3150`), the **startup burst** count: all logical processors, clamped 2..24, capped by RAM, never below steady.
- AMD GPUs are capped at 8 because the AMD compiler crashed with more jobs (`worker_limits`, `make.rs:3156`).
- `fit_to_free_ram` (`make.rs:3174`): at most one worker per 1.5 GiB (`PHYS_PER_WORKER = 3 << 29`, `make.rs:3168`) of **free** physical RAM at start, never under 2.
- Overrides: `LARP_PIPELINE_WORKERS` (or `LARP_PRELOAD_THREADS`, `LARP_PRELOAD_CPU`): `low` = logical/4, `medium` = logical/2, `high` = 3/4, `max` = all (up to 32), or a number 1..32 (`make.rs:3218-3225`). An override sets both counts and skips the free-RAM fit.

**Owner's PC** (Ryzen 5 5600G, 12 logical, 64 GB which Windows reports as about 63 GiB): memory cap 16; steady = 12*3/4 = **9**; startup burst = **12**; free RAM is plenty so no fit reduction. So 12 `larp-pipelines-N` threads compile during the menu hold, then threads 9 to 11 exit (`leaves`, `make.rs:2884`).

**In-world caps** (after startup, `make.rs:2859-2880`): `in_world_worker_cap` = (logical/6) clamped 1..3 = **2** workers may take any job; `in_world_requested_cap` = (logical/3) clamped 2..3 = **3**, so a third worker takes only jobs a draw is waiting for. The remaining 6 steady threads sit parked (`Work::Parked`, `make.rs:2773-2802`) until the next bulk phase. `LARP_IN_WORLD_PIPELINE_WORKERS` changes the in-world cap and the steady count.

### 5. Thread priorities
- During bulk phases (startup hold, or the title's "build render phases" wait): workers at `THREAD_PRIORITY_NORMAL`; in gameplay: `BELOW_NORMAL` and `host::background_thread(true)` (binds to efficiency cores on hybrid CPUs; nothing to bind on the owner's 5600G) (`sync_worker_priority`, `make.rs:3358-3373`). Workers also opt out of Windows 11 EcoQoS throttling (`make.rs:3609`).
- A worker that took a `requested` job in gameplay runs it at `NORMAL` (`PipelineOwnerGuard::prepare`, `make.rs:2932-2942`).
- **Priority donation**: while a title thread waits for a worker's job, it raises that worker to `ABOVE_NORMAL` (`boost_pipeline_owner` / `donate_priority`, `make.rs:2892-2911`); `LARP_PIPELINE_HOLD_PRIORITY=normal` donates only NORMAL. The guard restores the baseline on drop (`make.rs:2951-2967`). Well tested (`make.rs:3890-3968`).
- **NVIDIA driver compiler threads** (opt-in `LARP_THROTTLE_NV_COMPILER=1`, `make.rs:3379-3585`): finds threads named "D3D Background Thread*" or started inside `nvgpucomp64.dll` / groups of 3+ in `nvwgf2umx.dll`, and sets them NORMAL in bulk phases and `LARP_NV_COMPILER_PRIO` (default BELOW_NORMAL, clamped -15..0) in gameplay. Off by default because lowering them caused multi-second priority inversions (`make.rs:3375-3378`). Sweeps at most every 5 s.

### 6. What a worker does with a job (`Pending::make`)
`Pending::make` (`make.rs:510`):
1. Skips the one AMD "glass prepass" shader on unsafe AMD GPUs (section 11).
2. Decides `keep_preload` (`should_preload_keep`, `make.rs:472`): keep the PSO in RAM if its tier qualifies **and** memory headroom allows (section 8), or if `LARP_KEEP_GRAPHICS_PIPELINES` asks for extra retention.
3. A graphics job nobody asked for and not kept is a **warming** job: it is compiled only to leave a blob on disk. If the cache manifest says the blob is already there (`manifest::warm_decision`, `make.rs:554`) it is **skipped entirely** (no translation, no root signature). Otherwise `blobs::unless_on_disk` compiles it unless its blob exists (`make.rs:565`).
4. After making: compute pipelines, preload-kept, asked-for and failed results are **kept**; an un-asked warming PSO is **released** at once (`make.rs:604-637`) and marked `warmed`, so its first real draw re-creates it from the disk blob in milliseconds on the asking thread. The module header explains why: keeping all 95,000 alive cost 11.7 GB resident (`make.rs:16-24`).
5. Optional `LARP_PSO_PREBIND=1` experiment (`prebind.rs`): bind each kept PSO once on a private command list during startup.
6. `make_with` (`make.rs:676`) catches panics in translation: the job is marked failed (draws dropped) and the worker continues; logs "host pipeline: compilation panicked, marking this pipeline failed".

Counters: `KEPT_FOR_DRAWS`, `KEPT_PRELOADED`, `KEPT_COMPUTE`, `RELEASED` (`make.rs:907-910`).

### 7. A draw needs a pipeline that is not ready (`ready`, the stutter path)
`ready()` (`make.rs:958`): if made, return it (and on first ask record it as "drawn" for next run's preload list via `created::note_drawn`). If not, mark it asked, push it to the `requested` lane, then `wait_until_ready` (`make.rs:1010`) picks a policy:

| Case | What happens |
|---|---|
| Culling pipeline (`p.culls()`) | `wait_for`: wait with **no time limit** (a missed cull makes indirect draws read another frame's counts) |
| Job already marked `slow` | `wait`: share the 500 ms per-frame budget, never compile here |
| Title watchdog address known (`waits_for_all`, `make.rs:1065`) | Non-lasting **quad variants**: don't wait, draw falls back to the base pipeline (unless `LARP_QUAD_VARIANT_WAIT=1`). **Depth-tested world geometry** (`is_async_geometry`, `make.rs:760`): don't wait, the draw is **dropped** this frame (pop-in) unless `LARP_WAIT_PIPELINES=1`. Everything else (no-depth passes, shadows, compute, bake): `wait_for` |
| Watchdog address unknown | `wait` (500 ms shared budget, `WAIT_BUDGET`, `make.rs:940`), then for "lasting" work (compute, bake) `wait_lasting` up to 4 s per frame from an 8 s bank refilling at a quarter of real time (`make.rs:1430`, `1531`, `1540`) |

`wait_for` (`make.rs:1147`):
- If startup/render-phase preloading is active, or the adaptive driver cache is off, or its warm mapping is done, the title thread **claims the job and compiles it itself** (`claim` + `make_here`, `make.rs:1170-1173`). This avoids waiting behind thousands of queued jobs (`make.rs:1137-1146` explains why compute is also made here).
- Otherwise it waits for a worker (`wait_for_worker`, `make.rs:1254`) with priority donation, waking every 1 s, warning at 5, 10, 20, 40 s (`warning_due`, tested `make.rs:3793`). In world, the wait is capped at **4 s** (10 s for lasting work), after which the job is marked `slow` and draws using it are dropped until ready ("pipeline: world wait expired..."). During startup and for culls there is no cap (`worker_wait_limit`, `make.rs:1246`).
- Any wait over 50 ms logs **"pipeline: stall on draw/dispatch"** with ms, kind (`compute`, `bake`, `graphics_depth`, `graphics_no_depth`), render target count, whether made here, and whether it was drawn in a prior run (`make.rs:1180-1210`). All waits feed the hitch counter `HITCH_PSO_WAIT`.

"Episodes" (back-to-back waits less than 1 s apart) are summarised: "pipelines: title threads waited for pipelines being made" when one ends (if over 1 s), and every 30 s while one lasts (`end_episode`, `tell_episode`, `make.rs:1297-1352`).

### 8. Memory guards (RAM and Windows commit)
Two numbers are sampled with `GlobalMemoryStatusEx` (`avail_memory_headroom`, `make.rs:3245`): available commit (page file) and available physical RAM. The tighter one is used.

**Bulk compile throttle** (`BulkLimit`, `make.rs:3313-3336`), checked by each worker before taking a job during bulk phases (`pause_for_memory`, `make.rs:2591`): under 2 GiB (`COMMIT_LOW_BYTES`) only 2 workers may take jobs; under 1 GiB (`CRITICAL_BYTES`) only 1; recovery needs 3 GiB (`RESUME_BYTES`). Worker 0 always drains. Logs "host pipeline workers: low Windows memory headroom, throttling bulk compile" once per level; the banner shows "Low available RAM - up to N workers" / "Low Windows commit - ...". The offline warm tool uses the same thresholds (`effective_compile_slots`, `make.rs:3340`).

**Startup recovery** (opt-in `LARP_PIPELINE_RECOVERY=1`, `make.rs:3229-3231`, `StartupRecovery` `make.rs:3254-3302`): spawn up to the full burst count but start with the RAM-fitted count, adding one slot after 2 s of sustained headroom of (slots+1) x 1.5 GiB. Dropped back below 3 GiB.

**Preload admission** (`PreloadNoDepthMode`, `make.rs:59-74`, `LARP_PRELOAD_NO_DEPTH`): which tiers stay resident in RAM after compiling at startup:
| Mode | Keeps | Floor (free commit and RAM both) |
|---|---|---|
| `auto` (default on Windows) | drawn/bake/cull + depth-only shadow casters + predictions; comment estimates ~18k PSOs, ~15 s startup, ~600 MB RAM | drawn 2 GiB, others 4 GiB |
| `all` | + all other non-depth graphics (~73k PSOs, ~2 min) | 2 / 4 GiB |
| `force` | same as all | 1.5 GiB |
| `drawn` (default on Wine) | drawn/bake/cull only | 2 GiB |
| `off` | compute only | - |
Floors are checked every 32 admissions per group (`PreloadChecks`, `make.rs:228-288`); once paused, a group needs floor + 512 MB to resume. Logs "pipelines: graphics preload admission changed". Pipelines refused here are counted in `preload_ram_skipped`.

**Drawn-preload deferral under RAM pressure** (`preload_delay`, `make.rs:2630`): if the driver cache module has a pressure check pending and RAM (not commit) is under the floor, workers briefly wait (up to 2.5 s total, 100 ms steps) before taking more drawn preloads, giving the driver cache trimmer time to free memory. Logs "pipelines: briefly deferring drawn preloads under RAM pressure".

**Extra retention** (`LARP_KEEP_GRAPHICS_PIPELINES=base|all`, floor `LARP_KEEP_MIN_FREE_MB`, default 4096, minimum 2048; `make.rs:151-222`): keeps even un-asked warming PSOs if memory allows. `all` includes quad variants. Logs "pipelines: extra graphics retention changed".

### 9. Optional predictions
`LARP_CUT_PSO_PRELOAD=1` and `LARP_WARM_SIBLINGS=1` (only in `auto` mode, `make.rs:1735-1747`): preload a hard-coded list of shader pairs/meshes seen causing 625 to 1286 ms first-use stalls in the open world and shops (`cut_pair`, `make.rs:1683-1711`, up to `CUT_LIMIT = 64`), and up to 128 "sibling" pipelines related to drawn ones. Requires 4 GiB RAM/commit and the video card's streaming reserve to be free (`prediction_room`, `make.rs:1756`).

### 10. Ending startup, banner and watchdog
- `HOLD` ends when the queue has been empty for 3 s (`HOLD_EMPTY`, `make.rs:2080`) and the list reader is finished; then burst workers exit, `blobs::startup_drained`, DXIL is shed, and "pipelines: startup queue drained, switching to steady workers" is logged (`make.rs:2339-2355`). While `HOLD` is set, player input is held (see `pipeline.rs` `holding_input`).
- `wait_until_all_made` (`make.rs:2155`): called where the title waits for its "render phases" (the second batch of ~23,500 pipelines). It sets `AT_PHASES` (bulk priority again), polls every 50 ms until empty, sheds DXIL and logs "pipelines: the title's render phases are built...".
- `with_render_phase_preloads` (`make.rs:2115`): wraps that phase so memory recovery stays on and, with the adaptive driver cache, runs `drivercache::warm_at_startup()` once.
- Banner (`progress`, `make.rs:2321`): "Compiling pipelines  made / of" with a bar, updated every 250 ms. `LARP_PIPELINE_BANNER=off|0` hides it, `=startup` shows it only during holds and the render-phase wait, default shows it whenever a batch of 10+ is pending (`pipeline_banner_visible`, `make.rs:2300`). `LARP_HIDE_PIPELINE_BANNER=1` hides it.
- Stall report: no progress for 30 s logs "pipelines: no progress for 30 seconds" and up to 4 "pipelines: still pending" jobs (`StallWatch`, `make.rs:2230-2298`).
- Watchdog feeder (`feeder`, `make.rs:1367`): the title kills itself after 30 s without its heartbeat changing. A thread bumps the heartbeat every 500 ms while anything is queued, a title thread waits, the render-phase wait or cache warm runs, or always under GPU-based validation (`LARP_D3D12_DEBUG` + `LARP_D3D12_GBV`). Logs "title's watchdog: fed while pipelines are being made".
- "host pipelines: all made" (debug, `say_drained`, `make.rs:3677`): after each batch of 10+, a full scoreboard: made, loaded, made by title threads, kept, released, skipped, lasting waits, watchdog feeds, resident GB, worker waiting/making seconds, translation seconds.

### 11. AMD glass prepass
Shader `cad3ecfdcdcf2a7d` (breakable glass prepass) can hang/crash AMD's compiler on RDNA 2 and 4. On AMD it is skipped except on known-safe RDNA 3 device IDs (`glass_safe_device`, `make.rs:3075`); `LARP_AMD_GLASS_PREPASS=1` forces compile, `0` forces skip (`make.rs:3095-3126`). Not relevant on the owner's NVIDIA card.

### 12. PSO prebind experiment (`prebind.rs`)
With `LARP_PSO_PREBIND=1`, during startup each kept PSO not yet asked for is bound once (`SetPipelineState`) on a private, never-submitted direct command list (`exercise`, `prebind.rs:35`), to see if the driver does lazy work at first bind. Lists/allocators are pooled per concurrent worker; any failure disables it for the run. Logs "PSO prebind: slow SetPipelineState" (over 1 ms) and "PSO prebind: startup totals".

## File by file
**`crates/larp-gpu/src/pipeline/make.rs`**: everything above. Its test module (`make.rs:3712-4996`) covers: bounded world waits marking `slow`; unbounded cull and startup waits (with spurious wakeups); `CompileStarts` long-compile detection; the 5/10/20/40 s warning schedule; diagnostics drop evidence; AMD worker caps and glass policy; priority donation and restoration races; a panicking make waking waiters; banner visibility; the 30 s stall watcher; stalled-job sampling in a 100k map; warm-release vs draw claim races; replay/creation sharing one queue entry; wake targets; lazy selection, cut limits and predictions; quad key reuse; phase-wait listing; shared-shader tracking in `compiling`; free-RAM worker fitting; startup recovery planning, intervals, interruptions and fences; bulk limit staging; banner pressure text; worker-zero draining; CPU/RAM worker scaling; preload sampling groups, resampling, pauses and resumes; preload mode parsing and floors.

**`crates/larp-gpu/src/pipeline/make/prebind.rs`**: the opt-in prebind experiment (section 12) and one test that the totals counter distinguishes setup failures, cancelled binds and failed closes (`prebind.rs:212`).

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `Pending` | `make.rs:360` | One host pipeline job |
| `Pending::make` | `make.rs:510` | Compile/load/warm/keep-or-release decision |
| `key_of` | `make.rs:788` | Cross-run pipeline key |
| `ready` / `peek` | `make.rs:958`, `952` | Draw-time lookup, queue, wait |
| `wait_until_ready` | `make.rs:1010` | Chooses the wait policy |
| `wait_for` / `wait_for_worker` | `make.rs:1147`, `1254` | Blocking wait with in-place compile or donation |
| `wait` / `wait_lasting` | `make.rs:2442`, `1540` | Budgeted waits (500 ms/frame; 4 s/frame from 8 s bank) |
| `claim` / `make_here` | `make.rs:1460`, `1507` | Title thread compiles the job itself |
| `Queue` / `pop_any` / `pop_from_graphics` | `make.rs:2497`, `2722`, `2747` | Lanes and priority |
| `next` | `make.rs:2970` | Worker loop: retire, memory pause, preload delay, pop |
| `workers` / `worker_count` / `worker_plan` | `make.rs:3588`, `3211`, `3190` | Pool creation and sizing |
| `BulkLimit` / `StartupRecovery` | `make.rs:3313`, `3254` | Memory throttle and recovery |
| `PreloadChecks` / `preload_floor_for` | `make.rs:228`, `125` | Preload admission floors |
| `listed` / `created` | `make.rs:1902`, `1800` | Startup queueing |
| `wait_until_all_made` | `make.rs:2155` | Render-phase fence |
| `progress` / `progress_panel` | `make.rs:2321`, `2391` | Banner thread |
| `feeder` | `make.rs:1367` | Title watchdog feeder |
| `sync_worker_priority` / `sync_driver_compiler_priority` | `make.rs:3358`, `3379` | Thread priorities |
| `prebind::record` | `prebind.rs:130` | Prebind experiment |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `LARP_PIPELINE_WORKERS` (`LARP_PRELOAD_THREADS`, `LARP_PRELOAD_CPU`) | auto (9 steady / 12 burst on owner's PC) | Worker count: `low`, `medium`, `high`, `max` or 1..32 | `make.rs:3214` |
| `LARP_IN_WORLD_PIPELINE_WORKERS` | logical/6 clamped 1..3 (= 2) | Workers taking any job in gameplay; also steady count | `make.rs:2864`, `3227` |
| `LARP_PIPELINE_RECOVERY` | off | `1` = start low and add workers as RAM allows | `make.rs:3230` |
| `LARP_PRELOAD_NO_DEPTH` | `auto` (Windows), `drawn` (Wine) | Which tiers stay resident after startup (table above) | `make.rs:110` |
| `LARP_KEEP_GRAPHICS_PIPELINES` | off | `base`/`all`: keep un-asked warming PSOs | `make.rs:212` |
| `LARP_KEEP_MIN_FREE_MB` | 4096 (min 2048) | Floor for extra retention | `make.rs:217` |
| `LARP_WAIT_PIPELINES` | off | `1` = draws wait even for depth-tested geometry (no pop-in, more stutter) | `make.rs:1035` |
| `LARP_QUAD_VARIANT_WAIT` | off | `1` = wait for quad-mask variants instead of falling back | `make.rs:1044` |
| `LARP_LAZY_PIPELINES` | off | `1/on/true` = skip full replay of earlier runs' list | `make.rs:1662` |
| `LARP_LAZY_DRAWN_REPLAY` | off | `1` = in lazy mode, still replay previously drawn | `make.rs:1806` |
| `LARP_CUT_PSO_PRELOAD` | off | `1` = preload hard-coded stall pairs (auto mode only) | `make.rs:1739` |
| `LARP_WARM_SIBLINGS` | off | `1` = preload up to 128 related pipelines | `make.rs:1740` |
| `LARP_PIPELINE_BANNER` | default | `off`/`0` hide, `startup` only during holds | `make.rs:2322` |
| `LARP_HIDE_PIPELINE_BANNER` | off | `1/on/true/yes` hide banner | `make.rs:2221` |
| `LARP_PIPELINE_HOLD_PRIORITY` | above normal | `normal` = donate only NORMAL priority | `make.rs:2895` |
| `LARP_THROTTLE_NV_COMPILER` | off | `1/on` = adjust NVIDIA/D3D compiler thread priorities | `make.rs:3382` |
| `LARP_NV_COMPILER_PRIO` | -1 (below normal) | In-world priority for those threads, -15..0 | `make.rs:3557` |
| `LARP_AMD_GLASS_PREPASS` | per device | `1` compile / `0` skip the AMD glass shader | `make.rs:3125` |
| `LARP_PSO_PREBIND` | off | `1` = prebind experiment | `prebind.rs:20` |
| `LARP_D3D12_DEBUG` + `LARP_D3D12_GBV` | off | Both set: feed the watchdog all run | `make.rs:1097` |
| `WAIT_BUDGET` | 500 ms | Per-frame wait budget across all threads | `make.rs:940` |
| `LASTING_FRAME` / `LASTING_BANK` | 4 s / 8 s | Extra waits for once-only work | `make.rs:1531`, `1430` |
| World wait limit | 4 s (10 s lasting) | Then job marked slow | `make.rs:1251` |
| `HOLD_EMPTY` | 3 s | Empty-queue time to end startup | `make.rs:2080` |
| `GRAPHICS_SCAN` | 256 | Look-ahead to avoid duplicate shader translation | `make.rs:2495` |
| `PHYS_PER_WORKER` | 1.5 GiB | Free RAM per worker at start | `make.rs:3168` |
| `CRITICAL_BYTES` / `COMMIT_LOW_BYTES` / `RESUME_BYTES` | 1 / 2 / 3 GiB | Bulk throttle levels | `make.rs:3249-3251` |
| Preload floors | 4 GiB unseen, 2 GiB drawn, 1.5 GiB force, +512 MB to resume | Preload admission | `make.rs:120-123` |

## Log messages
- **"pipeline: stall on draw/dispatch"** (info): a draw waited 50 ms or more for a PSO; `kind`, `ms`, `made_here`, `prior_draw` tell you what. The single best stutter clue in `launcher.log`.
- "pipeline: a draw or dispatch is still waiting for it" (warn, at 5/10/20/40 s) with working set and private MB.
- "pipeline: world wait expired, dropping work until ready; hair or lighting may stay incorrect" (warn).
- "pipelines: title threads waited for pipelines being made" (debug) / "(every 30 s while it lasts)".
- "pipelines: those of the title's creations in earlier runs are queued" (info) with counts.
- "pipelines: startup queue drained, switching to steady workers" (info).
- "pipelines: the title's render phases are built, it was held until every queued pipeline was made" (info).
- "host pipelines: all made" (debug) scoreboard.
- "host pipeline workers: started" (info) with `workers`, `while_held`, `logical`, `ram_gib`, `avail_phys_mb`.
- "host pipeline workers: in-world concurrency cap" (info).
- "host pipeline workers: low Windows memory headroom, throttling bulk compile" (warn).
- "host pipeline workers: startup recovery enabled" / "recovered one startup slot" (info).
- "pipelines: graphics_no_depth startup preload mode" (info).
- "pipelines: graphics preload admission changed" / "extra graphics retention changed" (info).
- "pipelines: briefly deferring drawn preloads under RAM pressure" (info).
- "pipelines: no progress for 30 seconds" / "pipelines: still pending" (warn).
- "host pipeline: compilation panicked, marking this pipeline failed" (error).
- "title's watchdog: fed while pipelines are being made" (info).
- "pipelines: extended draw and dispatch waits where the title's watchdog is fed" (info).
- "skipping AMD glass prepass..." / "pipelines: AMD glass prepass policy" (info).
- "D3D12/NVIDIA driver shader compiler pool priority adjusted" (info).
- "pipeline: made after draws or dispatches with it were dropped while it was being made" / "pipeline: a draw or dispatch dropped while it is being made (the first with this pipeline)" (debug, diagnostics builds).
- "PSO prebind: ..." (prebind experiment).

## Performance
- **Global `QUEUE` mutex**: taken by every push, pop, claim, release decision and by the banner thread once per 250 ms when pressure is shown. With 12 workers and ~90k jobs this is many lock acquisitions per second at startup, but each hold is short (no driver calls inside, `make.rs:2589-2590`). `pop_from_graphics` scans up to 256 entries per pop while `compiling` is non-empty, and each entry checks every shader against `compiling` (O(256 x shaders x workers)). Fine at startup; in-world queues are small.
- **`SHARED` map** holds an `Arc<Pending>` for every pipeline ever created or listed (tens of thousands) for the whole run, each with its key `String` and shaders `Vec`. Probably tens of MB. **(unsure)** of exact size.
- **Worker threads**: up to 12 at startup with 8 MiB stack reserve each; after startup 9 remain, of which only 2 (3 for requested) work; 6 are parked forever unless another bulk phase starts.
- **In-world stutter sources on the owner's PC** (6 cores, GPU-limited):
  - A non-depth or compute pipeline not in the preload set: the **render thread itself compiles it** (`make_here`) if `drivercache::adaptive()` is off or its mapping is warm, else waits for a worker up to 4 s. Comments measure graphics compiles at 90% under 0.45 s (max 2.1 s) and compute 90% under 2.6 s (max 14 s) (`make.rs:1450-1453`). Any of these is a visible hitch.
  - Depth-tested world geometry never stalls by default; it is **dropped** until ready, which shows up as **pop-in while driving**, matching what the owner sees.
  - Only 2 background workers in world (plus 1 for requests): when driving into a new area with many new materials, the backlog drains slowly, extending pop-in.
- **Startup**: 12 workers at NORMAL priority with 64 GB RAM: the memory throttles will never trigger on the owner's PC. Preload `auto` keeps ~18k PSOs resident (~600 MB per the comment).
- **Logging**: "pipeline: stall on draw/dispatch" formats the shader list and key on each stall >= 50 ms; fine.

## Risks, bugs and oddities
1. **Title thread compiles in place during gameplay** (`make.rs:1170-1173`): a 0.5 to 2 s driver compile on a render/recording thread is a guaranteed hitch. It is deliberate (waiting behind the queue was worse), but on a 6-core CPU the in-world worker cap of 2 makes the queue more likely to be long. Confidence high.
2. **Parked steady workers** (`Work::Parked`): 6 of 9 steady threads never work in gameplay on the owner's PC. Harmless but wasteful; the in-world cap is quite conservative for a GPU-limited system where the CPU has spare time. Confidence high.
3. **`waits_for_all` depends on knowing the watchdog address** for "this build of the title" (`make.rs:1065-1075`). On an unknown game build the 500 ms budget path is used instead, which drops much more work. Confidence medium.
4. **Hard-coded shader hashes** in `cut_pair`/`cut_limit` (`make.rs:1683-1725`) and the AMD glass hash (`make.rs:3102`) are tied to one game build; a game patch silently disables them. Confidence high.
5. **`stalled_jobs` capacity check** uses `map.capacity()` (`make.rs:2258`), not `len()`; harmless heuristic. Confidence high.
6. **`sync_driver_compiler_priority` enumerates every thread in the process** with ToolHelp (`make.rs:3463-3481`); opt-in only, at most every 5 s, but is called from each worker loop iteration when not bulk (`make.rs:3624-3626`), returning early due to the 5 s throttle. Fine.
7. **`fit_to_free_ram` samples once** at pool start; if the game then loads heavily, only the bulk throttle (2 GiB) protects. Confidence medium.
8. **`total_ram_gib` rounds down**: a 32 GB PC reports about 31 GiB and gets cap 8 (intended per tests); a 16 GB PC reports ~15 and gets 4. OK.

## How it could be improved
1. **[stutter] [low-end]** Raise the in-world worker cap on GPU-limited machines: on a 6-core CPU at 15 to 25 fps the CPU is mostly idle waiting on the GPU. Try `LARP_IN_WORLD_PIPELINE_WORKERS=3` or `4` (workers run below normal priority so they yield to the render thread). Better: make the cap adaptive to measured CPU idle or frame time. Impact high (less pop-in after driving into new areas), effort small (env var) to medium (adaptive).
2. **[stutter]** Never compile a non-lasting graphics pipeline on a title thread in world; instead draw-drop like world geometry, or use a short (for example 16 ms) wait then drop. Only compute/bake/cull really need to block. Impact high, effort small. Risk: some passes missing for a frame or two.
3. **[stutter] [pop-in]** Preload more by default when RAM allows: the owner has 64 GB, so `LARP_PRELOAD_NO_DEPTH=all` (~73k PSOs, longer start) would remove many first-use stalls of no-depth passes. Auto-select `all` when free RAM > 24 GB. Impact medium-high, effort small.
4. **[pop-in]** Give the `requested` lane a dedicated worker in world that is never parked and runs at NORMAL priority (currently worker 2 only takes requested jobs but is below normal until a requested job sets it). Impact medium, effort small.
5. **[stutter]** Persist and prioritise "drawn" pipelines per world area (the drawn list already exists): queue those near the player's last position first. Impact medium, effort large.
6. **[maintainability]** Move hard-coded shader hash tables to a data file keyed by game build; log when none of them match. Impact low, effort small.
7. **[stability]** Re-sample free RAM periodically to resize the pool, not only at start (`fit_to_free_ram`). Impact low on the owner's PC, effort medium.
8. **[stutter]** Expose "pipeline: stall on draw/dispatch" counts per minute in the performance overlay so users see compile stutter separately from GPU-bound frames. Impact medium (diagnosis), effort small.

## Related
- [[larp-gpu - pipeline (title pipelines and shader translations)]]
- [[larp-gpu - pipeline host (host PSO building and root signatures)]]
- [[larp-gpu - pipeline blobs (on-disk PSO cache)]]
- [[larp-gpu - pipeline created and manifest (creation lists and cache manifest)]]
- [[larp-gpu - drivercache (driver shader cache control)]]
- [[larp-gpu - shader cache (translated shader disk cache)]]
