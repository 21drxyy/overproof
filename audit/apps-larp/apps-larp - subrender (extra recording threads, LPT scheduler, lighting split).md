---
crate: larp (apps/larp)
files:
  - apps/larp/src/subrender.rs (4812 lines)
lines: 4812
tags: [audit, audit/apps-larp, topic/cpu-threads, topic/render-recording, topic/scheduling, topic/frame-submission]
aliases: [subrender, recording threads, render workers, extra render threads, LARP_SUBRENDER_WORKERS, LPT scheduler, longest processing time, LARP_SUBRENDER_LPT, LARP_LPT_HOIST_DEP, LARP_LPT_DYNAMIC_POP, LARP_SUBRENDER_FAST_POP, LARP_SUBRENDER_A2_FIRST, lighting split, LARP_LIGHTING_SPLIT, LARP_LIGHTING_SPLIT_3WAY, LARP_LIGHTING_SPLIT_4WAY, LARP_LIGHTING_3WAY_SYNC, LARP_LIGHTING_BOOST, LARP_LIGHTING_PROF, phase 11 split, LARP_P11_SPLIT, RT phase 78 boost, LARP_RT_PHASE_BOOST, LARP_SUBRENDER_BOOST_PRIORITY, async compute off, render phases, frame_run_render_phases]
---
# Extra recording threads, the LPT phase scheduler and the lighting split

**In one paragraph:** The game draws each frame in "render phases" (lighting, shadows, water, ray-tracing set-up and so on). The parallel phases are recorded into GPU command lists by worker threads the game calls *subrender* or *recording* threads. The game was compiled for exactly **5** of them. This file (1) gives the game **more** recording threads (6 to 8) by moving the game's per-thread arrays to bigger memory and patching every instruction that uses them; (2) replaces the order the workers take phases in with a **"longest job first" (LPT) scheduler** that measures how long each phase takes; (3) **splits the two heaviest phases** (lighting, phase 1, into up to 4 parts, and phase 11 into 2) so several workers can record them at once; and (4) raises the **thread priority** of the critical-path phases. Everything is checked byte for byte against the retail 1.0.2.1 executable and is skipped on any other build.

> **Correction to the brief:** the code's default is **not** 8 threads. 8 is the *maximum*. The default is half the logical processors the game may use, clamped to 6..8 (`subrender.rs:4606-4611`). On the owner's Ryzen 5 5600G (6 cores, 12 threads, all alike so nothing is bound) that is **12 / 2 = 6 recording threads: the game's 5 plus 1 added** (the test at `subrender.rs:292-293` checks exactly this case). You get 8 only with `LARP_SUBRENDER_WORKERS=8`.

## At a glance
| | |
|---|---|
| Job | More recording threads than the game was built with; smarter order for parallel render phases; split heavy phases; priority boost |
| Runs on | Install: main thread, once, first of all hooks (`run.rs:281`). Per frame: the game's render thread (`run_phases`, `lpt_lock_and_wake`, `lpt_defer_wake`) and every recording thread (`lpt_worker_lock_and_pick`, `lpt_exec_task`, split stubs) |
| Hot path? | **Yes.** Every parallel render phase of every frame passes through `lpt_exec_task`; every worker pop through `lpt_worker_lock_and_pick`; every queued batch through `lpt_lock_and_wake` |
| Depends on | [[larp-game - subrender]] (the table of arrays/sites), [[larp-loader - move_data and replay]] (array moving, setter replay, detours, `call_site`, `call_stub`, `call_after`), [[larp-hle - placement]] (`effective_frame_threads`) |
| Used by | `run.rs:281` ([[apps-larp - how vodka.exe starts and runs the game]]) |

## How it works

### 1. How many threads (`subrender.rs:4598-4645`)
- `recording_threads` (`subrender.rs:4652`) looks up this build's table (`larp_game::hooks(...).subrender`). No table → `the title keeps its 5` (`subrender.rs:4653-4656`).
- The maximum is `min(5 + min(table.added.len(), MAX_ADDED), 8)` (`subrender.rs:4658`). The table lists 5 spare index bytes (`[21,22,23,24,25]` in `crates/larp-game/src/subrender.rs:330`), so the max is 8. The hard cap of 8 is because a context's slot is one bit in a byte mask (`subrender.rs:4657`, `subrender.rs:4807`).
- `asked` (`subrender.rs:4642-4645`) reads `larp_hle::modules::placement::effective_frame_threads()` (the number of logical CPUs game threads are bound to, or all of them) and `LARP_SUBRENDER_WORKERS`.
- `resolve_workers` (`subrender.rs:4614-4637`): unset → `default_workers`; `<= 5` → none added (below 5 also warns and clamps to 5); above max → clamped to max with a warning; not a number → the default with a warning.
- `default_workers(most, logical)` = `clamp(logical / 2, 6, most)` (`subrender.rs:4606-4611`). The comment explains the goal: do not oversubscribe 6 physical cores with 8 recording threads plus 6 deferred-list translators, and cut setter-replay work from 3 added threads to 1 (`subrender.rs:4600-4605`).
- If the answer is "5" (none added) the LPT scheduler is still installed for the game's own 5 (`subrender.rs:4658-4661`).

### 2. Adding threads to a game compiled for five (`subrender.rs:1-51`, `4652-4812`)
The module comment (`subrender.rs:11-43`) explains the problem: the game keeps per-thread data in static arrays of 5 (indexed by a thread's index byte in its TLS block) or 6 (render thread first), addressed from about four thousand instructions, plus setters that update "all six" with code written out six times. The fix, in the order applied:

1. **Move every array** to memory near the image with room behind it, and re-aim every instruction that addresses it (`larp_loader::move_data`, `subrender.rs:4669-4683`). The room per array is computed by `room()` / `elements()` (`subrender.rs:86-99`): arrays by slot get `highest + 2` elements, by worker `highest + 1`, by thread/rank 16. If this fails: `recording threads: the title's arrays not moved` and the game keeps 5. Arrays marked `Fill::Ones` get their added elements set to `0xFF` bytes (`subrender.rs:4687-4692`).
2. **Each added thread gets an index byte the game never used** (21, 22, ...), so its elements land in the new room and the game's own indexed code serves it unchanged (`subrender.rs:24-26`, `element()` at `subrender.rs:77-83`).
3. **Setters replayed** (`place`, step 3, `subrender.rs:4734-4743`): every function that sets "all six" is detoured to a thunk that runs it again for each added element (`larp_loader::replay_install`), starting at the first `frame_run_render_phases` call (`run_phases`, `subrender.rs:1363-1388`, which also copies the build's last element into added elements of `Fill::Copy` arrays, fixes self-pointers, and creates the added threads' wait semaphores with the game's own semaphore maker).
4. **Arrays inside objects** (`subrender.rs:4745-4769`): the particle manager is allocated bigger and its three arrays moved behind its end (`particle_arrays`, `particles`, `subrender.rs:4520-4548`); the async queue is allocated bigger with an event per extra slot (`async_queue`, `subrender.rs:4550-4573`); calls that build elements one by one are followed by the same call (or a copy of the last element) for each added element (`built`, `subrender.rs:4439-4466`, via `larp_loader::call_after`); other objects get bigger sizes (`s.grown`); the slot viewports are allocated and copied for added threads after the game makes or refreshes them (`slot_viewports`, `subrender.rs:4475-4518`); an array reset to -1 is reset for added elements too (`reset`, `subrender.rs:4423-4434`).
5. **What the game counts or encodes per thread** (`subrender.rs:4771-4810`):
   - the waiter's tag in a task budget word (must fit in 4 bits): `tag_stub` turns an added index byte back into the thread's number (`subrender.rs:4590-4596`);
   - the index byte store: `index_store_stub` gives thread numbers 5+ the added index bytes (`subrender.rs:4578-4586`);
   - rank bounds patched to cover added ranks (`subrender.rs:4779-4781`);
   - **texture state records** have two pointers for each of 5 queue slots; slots 5-7 live in a side table keyed by the record's address (`track_cell`, `subrender.rs:184-198`), reached through six small assembly routines that replace six instructions (`subrender.rs:1125-1353`, installed at `subrender.rs:4782-4797`). When the game clears a freshly allocated record, the side cells are cleared too (`track_made`, `subrender.rs:201-207`, `subrender.rs:4805-4806`);
   - **shadow map views**: added threads get a copy of the first thread's 32-byte view, re-copied on every use (`shadow_view`, `subrender.rs:209-246`, asm at `subrender.rs:1213-1247`);
   - the contexts' slot mask becomes `(1 << threads) - 1` (`subrender.rs:4807`);
   - `frame_run_render_phases` detoured (`subrender.rs:4808`);
   - **async compute switched off** (`subrender.rs:4809`): each recording thread would need a second context for it and the game has only 12 track slots for all contexts (`subrender.rs:45-48`);
   - **the thread count itself, last** (`subrender.rs:4810`). Any earlier failure leaves the count at 5 (`subrender.rs:50-51`, `subrender.rs:4705-4706`).
6. Success logs `recording threads: N (index bytes [..] for the added ones), M setters reach each; async compute off` and installs the scheduler with N threads (`subrender.rs:4694-4700`).

**Side tables used per frame by added threads:** `TRACK` and `SHADOW_VIEWS` are 64 shards, each an `RwLock<HashMap>` with a cheap custom hash (`subrender.rs:116-159`), fronted by thread-local direct-mapped caches of 4096 (track) and 64 (view) entries (`subrender.rs:169-174`). Entries are leaked boxes and never freed (`subrender.rs:193`, `subrender.rs:237`).

### 3. The LPT scheduler (retail 1.0.2.1 only) (`subrender.rs:1421-2613`, installed at `subrender.rs:4146-4339`)
"LPT" = longest processing time first: start the longest jobs first so the last worker does not finish long after the others.

- **Gate**: exact BLAKE3 of retail 1.0.2.1 and `run_phases` at `0x43C38A0` (`subrender.rs:1427-1465`). Every group of patches checks all its bytes first and goes in whole or not at all (`install_sites`, `subrender.rs:4395-4416`; it restores already-placed sites if a later one fails).
- **Hook points** (5-byte `call rel32` sites, `subrender.rs:1541-1544`):
  - `SITE_EXEC` → `lpt_exec_task` wraps the call that runs one phase on a worker (`subrender.rs:3987-4140`). It classifies the phase, sets split roles, boosts priority, times the phase and updates its average.
  - `SITE_WAKE` → `lpt_defer_wake` holds back up to 16 worker wake-ups (`SetEvent`) until the whole batch is queued (`subrender.rs:2268-2285`).
  - `SITE_LOCK` → `lpt_lock_and_wake`: with the queue mutex held and before any worker pops, re-orders the batch in the game's 128-entry ring at `base+0x9C3BA30` (indices at `+0x9C3BE48/4C/50`), then releases the held wake-ups (`subrender.rs:2292-2434`).
  - `SITE_POP_LOCK` → `lpt_worker_lock_and_pick`: each time a worker takes a job, it may rotate a heavy phase that has just become ready to the head (`subrender.rs:2486-2613`).
- **Weights**: a per-phase moving average (EMA, 7/8 old + 1/8 new, samples clamped to 50 ms, `ema_blend`, `subrender.rs:2099-2106`) in a 512-slot lock-free table (`LPT_EMA_US`, `subrender.rs:1825`). Slot = hash of (phase id, function) mod 499, slots 500-505 for split parts (`lpt_ema_slot`, `subrender.rs:2124-2146`). Until measured, built-in seed weights from open-world profiling are used (`lpt_phase_weight`, `subrender.rs:2151-2178`: lighting phase 1 ≈ 23 ms, phase 11 ≈ 10 ms, phase 76 ≈ 9.5 ms, phase 78 (RT) ≈ 7.9 ms...). Time a split part spent waiting on its partner is subtracted so a waiting part does not look heavy (`subrender.rs:4063-4072`).
- **Wave reorder** (`lpt_schedule_wave`, `subrender.rs:2013-2076`): in `Dynamic`/`All` mode, ready phases weighing ≥ 1.2 ms (`LPT_HEAVY_US`) are moved to the front, heaviest first, ties in original order; at most `limit` of them; the rest keep exact FIFO order. Phases still waiting on a dependency semaphore get weight 0 and are never hoisted (`subrender.rs:2345-2401`). `TopN(n)` hoists the n heaviest; `Off` changes nothing.
- **Two FIFO workers always**: hoists are capped so at least 2 workers drain the plain queue in order (`hoist_room = workers - 2 - active`, `subrender.rs:1927-1929`). On 6 workers, 4 hoists; on 8 with `cap6`, 6. The tests check this for every mode and 5..8 workers (`subrender.rs:601-637`). This prevents a dependency cycle where every worker waits on a phase nobody is running.
- **Credits**: hoisted phases hold a credit until finished (`ACTIVE_DYN_HOISTED`, released in `lpt_exec_task` at `subrender.rs:4136-4138`), unpopped initial hoists carry over to the next wave (`begin_wave_credits`, `subrender.rs:1935-1952`).
- **Dynamic pop** (`LARP_LPT_DYNAMIC_POP`, default on): at a worker's pop, if the head is not ready, or something ≥ 3 ms heavier than the head is ready further back (`DYN_HEAVY_US`, `subrender.rs:2528`), rotate it to the head, keeping the rest in order (`subrender.rs:2553-2610`). Never crosses a null wave sentinel (`subrender.rs:2561-2564`).
- **Fast pop cache** (`LARP_SUBRENDER_FAST_POP=1`, default off): remembers the heaviest weight in the scanned segment so later pops in the same segment can skip the scan (`segment_prefix_bound`, `subrender.rs:1996-2004`, `subrender.rs:2540-2586`).

### 4. Splitting the lighting phase (phase 1) into 2, 3 or 4 parts (`subrender.rs:2717-3842`)
The lighting phase's function (`0x15B4AA0`, body `0x15B4AB0`) is the heaviest phase (~23 ms seed). Split points are chosen where no render target is open and no branch crosses (`subrender.rs:2721-2731`):
- **Part A1**: depth copy + `UnlockRT`, then jump to the epilogue (4-way only).
- **Part A2**: binds per-thread deferred-lighting globals, signals `PAST_46` at marker 0x47 and `PAST_47` at 0x48, `PART_A_DONE` at 0x49.
- **Part B**: markers 0x49..0x4b; waits for `PAST_46` before the call at `0x15B6207` that touches a shared history buffer; signals `PART_B_DONE`.
- **Part C**: `LockRT(1)` + markers 0x4e..0x53; waits for the sync point set by `LARP_LIGHTING_3WAY_SYNC` (default `past46`, because Part A/A2 writes globals that Part C's code reads, `subrender.rs:2693-2698`).

How it is done:
- At each `run_phases` (render thread, `subrender.rs:1391-1405`), `inject_lighting_split` (`subrender.rs:3155-3251`) finds the exact phase-1 instance in the game's ring and inserts 1-3 **static fake phase objects** (`PART_A2_PHASE`, `PART_B_PHASE`, `PART_C_PHASE`, `subrender.rs:2785-2787`) right after it, so the game allocates adjacent command lists in submission order and its own `rage_tex_track` barriers still work. Only if the previous frame's parts have all finished (`claim_split_set` on `LIGHT_IN_FLIGHT`, `subrender.rs:2817-2819`); otherwise the frame runs unsplit and a rate-limited warning is logged (`note_undrained`).
- Each fake phase calls the lighting body directly (`lighting_part_*_entry`, `subrender.rs:3085-3116`); a thread-local *role* tells the six assembly stubs (`subrender.rs:3652-3842`) placed over calls inside the body where to jump: `on_light_at_3f` binds the per-thread G-buffers and constant buffers the skipped code would have bound, then jumps to that part's start (`subrender.rs:3428-3482`); `on_light_at_49`, `on_light_at_5120`, `on_light_at_63b4` end a part at the epilogue and signal; `light_at_47/48/49b/4e` signal or wait (`subrender.rs:3583-3628`). The stubs are entered by `jmp`, not `call`, and every internal call is matched by a `ret`, so CET shadow stacks stay balanced (`subrender.rs:3639-3651`).
- Synchronisation: a mutex + condition variable with an epoch per frame, plus fast atomic flags checked first (`LIGHT_SYNC`, `light_signal_*`, `light_wait_*`, `subrender.rs:2943-3074`). Every part signals on any exit path as a safety net (`subrender.rs:4075-4088`).
- The fake phases must never enter the game's free list: `free_phase` is detoured to `safe_free_phase`, which only clears the TLS field for them (`subrender.rs:3133-3149`).
- Tiers install in order 2 → 3 → 4-way; a later tier failing leaves the earlier one working (`subrender.rs:4251-4312`).
- **Producer ordering** (`LightingOrder`, `subrender.rs:1853-1925`): the producer (Part A, or A2 in 4-way) is always placed/picked before its consumers (C, and B with `LARP_SUBRENDER_A2_FIRST=1`), so a worker never sits waiting on a producer queued behind it.

### 5. Phase 11 split (`subrender.rs:3253-3363`, `3508-3560`)
Phase 11 (scene/water/SSR, ~10 ms seed) is split at marker 0x6d into Part A (0x58..0x6c) and Part B (0x6d..0x6f). Part B binds the per-worker viewport and globals (`on_p11_at_58`); Part A closes the render-target flag (`clear_p11_rt_active_flag`, mirroring the game's `EndRenderTargets`) and jumps to the epilogue (`on_p11_at_6d`). If phase 11 had a dependency semaphore, Part B waits for Part A to pass it (`p11_wait_ready`).

### 6. Priority boost (`subrender.rs:3844-3924`, applied in `lpt_exec_task` at `subrender.rs:4010-4018`)
Lighting parts A/A2/B and unsplit lighting (not Part C), and the ray-tracing phase 78 (`pid == 0x4E` at `0x93CD10`), run at `THREAD_PRIORITY_ABOVE_NORMAL` by default, restored afterwards. Never lowers a priority. `LARP_SUBRENDER_BOOST_PRIORITY` = `off/0`, `above` (default), `highest`, `critical` (`subrender.rs:3850-3858`).

## File by file
- **`apps/larp/src/subrender.rs`** — everything above. Tests (`subrender.rs:248-1112`) cover: side-table cells survive record reuse; shadow views re-copy each use; the default worker count (6 on 6C/12T, 7 on 14 threads, 8 on 16+); `LARP_SUBRENDER_WORKERS` parsing; the 4096-slot cache; LPT mode/hoist-dep parsing; wave ordering (heaviest first, FIFO ties, unready never hoisted); EMA maths and seed weights; byte-check failures close cleanly; every retail call site's target; credit accounting (two FIFO workers always); segment bound; producer ordering; the TLS-relocated load check; dependency hoist off; priority parsing and restore; split set reuse only after drain; exact source instance tracking for both splits; the jumped stubs preserve stack and registers (with assembly test harnesses); 3-way sync parsing; the A2 predicate; the P11 RT-flag clear.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `recording_threads` | `subrender.rs:4652-4703` | Entry point from `run.rs:281` |
| `default_workers`, `resolve_workers`, `asked` | `subrender.rs:4606-4645` | Thread count |
| `place` | `subrender.rs:4707-4812` | Steps 3-5, the count last |
| `Live`, `element`, `elements`, `room` | `subrender.rs:64-113` | Where added elements live |
| `track_cell`, `track_made`, `shadow_view` | `subrender.rs:184-246` | Side tables for slots 5-7 |
| `run_phases` | `subrender.rs:1363-1419` | Per frame: first-call set-up, inject splits, flush wakes |
| `install_lpt_scheduler` | `subrender.rs:4146-4339` | Places all scheduler/split/boost hooks |
| `lpt_lock_and_wake`, `lpt_defer_wake` | `subrender.rs:2268-2434` | Batch reorder and deferred wake |
| `lpt_worker_lock_and_pick` | `subrender.rs:2486-2613` | Ready-aware dynamic pop |
| `lpt_exec_task` | `subrender.rs:3987-4140` | Per-phase wrapper: roles, boost, timing |
| `lpt_schedule_wave` | `subrender.rs:2013-2076` | The LPT ordering itself |
| `inject_lighting_split`, `inject_p11_split` | `subrender.rs:3155-3363` | Insert fake phases into the ring |
| `on_light_at_*`, `on_p11_at_*`, `light_at_*` | `subrender.rs:3428-3628` | Split redirects and waits |
| `install_sites`, `place_site`, `restore_site` | `subrender.rs:4341-4416` | All-or-nothing call-site patching |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `LARP_SUBRENDER_WORKERS` | logical/2 clamped 6..8 (**6 on the owner's PC**) | Recording threads, 5..8. `5` = game unchanged, **async compute stays on** | `subrender.rs:4614-4645` |
| `LARP_SUBRENDER_LPT` | `dynamic` | `off/0/false/no`, `dynamic/dyn/auto`, `all/full`, `top4` (also `1/on/true`), `top6`, a number n = top n (max 32) | `subrender.rs:1754-1776` |
| `LARP_LPT_HOIST_DEP` | `cap6` | Hoisting of phases with a dependency semaphore: `off`, `cap5`, `cap6`, `cap7`, `ready` | `subrender.rs:1785-1801` |
| `LARP_LPT_DYNAMIC_POP` | on | Ready-aware pop and hashed EMA slots; `0/false/off/no` disables | `subrender.rs:2084-2094` |
| `LARP_SUBRENDER_FAST_POP` | off | `1` = cache segment bound to skip rescans | `subrender.rs:1840-1844` |
| `LARP_SUBRENDER_A2_FIRST` | off | `1` = in 4-way, A2 also ordered before B | `subrender.rs:1846-1849` |
| `LARP_LIGHTING_SPLIT` | on | Lighting split at all | `subrender.rs:2625-2633` |
| `LARP_LIGHTING_SPLIT_3WAY` | on | Allow 3-way | `subrender.rs:2635-2644` |
| `LARP_LIGHTING_SPLIT_4WAY` | on | Allow 4-way | `subrender.rs:2646-2655` |
| `LARP_LIGHTING_3WAY_SYNC` | `past46` | When Part C may start: `none/0/off`, `past46/46`, `past47/47`, `full/all` | `subrender.rs:2687-2705` |
| `LARP_LIGHTING_BOOST` | on | Priority boost for lighting parts | `subrender.rs:2615-2623` |
| `LARP_RT_PHASE_BOOST` | on | Priority boost for RT phase 78 | `subrender.rs:2657-2667` |
| `LARP_SUBRENDER_BOOST_PRIORITY` | `above` (+1) | `off`, `above`, `highest` (+2), `critical` (+15) | `subrender.rs:3850-3867` |
| `LARP_P11_SPLIT` | on | Phase 11 split | `subrender.rs:2669-2677` |
| `LARP_LIGHTING_PROF` | off | `1` = log split timings every 120 frames | `subrender.rs:2707-2715` |
| Constants | — | `BUILT=5`, max 8, `LPT_HEAVY_US=1200`, `DYN_HEAVY_US=3000`, `LPT_EMA_CLAMP_US=50000`, 16 deferred wakes, ring 128, 2 FIFO workers kept | `subrender.rs:62`, `1823-1824`, `2528`, `1812` |

## Log messages
| Message | Meaning |
|---|---|
| `recording threads: N (index bytes [...] for the added ones), M setters reach each; async compute off` | Threads added. Note "async compute off" |
| `recording threads: ...; the title keeps its 5` / `hook: none for this build (recording threads)` | Not added (reason given) |
| `recording threads: LARP_SUBRENDER_WORKERS=x is below 5 / exceeds max / is not a number` | Bad value, clamped |
| `subrender LPT: mode=... wave_lpt=... dyn_pop=... workers=N lighting_boost=... rt_p78_boost=...` | Scheduler summary |
| `subrender LPT/splits: skipping (build is not byte-verified retail 1.0.2.1)` | Other build |
| `subrender LPT: exec hook not placed, disabling LPT/boosts/splits` / `wave hooks not placed, falling back to FIFO` | Partial install |
| `lighting split: installed (3-way=.. 4-way=.. sync=..)` / `falling back to 2-way/3-way/unsplit` | Split tier result |
| `phase=11 split: installed` / `not placed` | P11 result |
| `lighting split: previous split set not drained ... frame left unsplit (skips=N)` | A frame ran unsplit because last frame's parts were still running (logged at 1, 64, 128, ...) |
| `subrender LPT dep_sem stats (wave N): ...` | Dependency statistics at waves 1, 5, 200, 2000 |
| `LIGHTING_SPLIT_PROF (120fr): partA1=..ms ...` / `P11_SPLIT_PROF` | With `LARP_LIGHTING_PROF=1` |
| `perf: dynamic ready-aware subrender pop ... on=..`, `perf: critical-path priority boost for RT phase=78 ... on=..`, `perf: critical-path subrender priority boost ...` | Settings echoed once |
| `subrender: SetThreadPriority(..) failed` | Boost could not be applied |

## Performance — what extra recording threads cost on a 6-core PC
**Recording** = turning the game's draw calls into GPU command lists; it is CPU work. More recording threads only help if recording is what holds the frame back.

What the default (6) and the maximum (8) cost on a Ryzen 5 5600G:
1. **Async compute is turned off for the game** whenever even one thread is added (`subrender.rs:4809`, comment `subrender.rs:45-48`). The game then stops sending work to its asynchronous compute queue. The host side has true async compute on by default (`LARP_ASYNC_COMPUTE`, `crates/larp-gpu/src/queues.rs:84-98`, whose comment claims +14.2% 1% lows). On a **GPU-limited** RTX 2070 at 15-25 fps, losing GPU overlap can cost more than the CPU parallelism gains. How much the game actually puts on that queue is **(unsure)** — this needs an A/B test with `LARP_SUBRENDER_WORKERS=5`.
2. **More busy threads than cores.** 6 physical cores / 12 SMT threads must hold: the render thread, 6-8 recording threads, the layer's deferred-list translators (the code comment says 6, `subrender.rs:4603`), the submit thread, audio, streaming and pipeline compile workers. 8 recording threads + 6 translators already exceed 12 hardware threads; SMT siblings share a core's execution units, so two recording threads on one core each run slower.
3. **Setter replay**: every "set all six" call the game makes is run again for each added element (`subrender.rs:4734-4743`). 1 added thread = 1 extra run per setter call; 3 added = 3.
4. **Side-table lookups** for added threads' texture state slots (`track_cell`) and shadow views (`shadow_view` copies 32 bytes per use). Thread-local caches make the common case a few loads; a miss takes a shared read lock.
5. **Memory**: per-thread arrays and objects grow slightly; side-table entries are leaked and never freed (small: 48 bytes per texture record touched by an added thread). Each added thread also has its own command context and allocators on the layer side **(unsure of size)**.
6. **Scheduler overhead** is small: a ≤128-entry scan per batch and per pop under the game's queue mutex, two atomic increments per phase, one `Instant::now()` pair per phase, and two `SetThreadPriority` system calls for each boosted phase (several per frame).
7. **Priority boost**: on a 6-core CPU an `ABOVE_NORMAL` lighting part can delay normal-priority threads (submit, translators) that the GPU is waiting on. Default `above` was chosen to stay below audio (`subrender.rs:3844-3849`).

**Bottom line for the owner:** at 15-25 fps you are GPU-limited, so extra recording threads mostly add CPU overhead and (more importantly) remove the game's async compute. The default of 6 is already the "small" setting. The LPT scheduler and splits help the CPU side of the frame finish sooner, which matters for frame-time spikes (stutter) more than average fps.

## Risks, bugs and oddities
1. **Async compute is silently lost** with any added thread (`subrender.rs:4809`). The log says "async compute off" but nothing tells users this may cost GPU time. Confidence high that it is turned off; medium that it costs fps on a GPU-limited PC.
2. **The scheduler is skipped when adding threads fails.** On the paths "TLS index unknown" (`subrender.rs:4663-4666`), "arrays not moved" (`subrender.rs:4679-4682`) and "`place` failed" (`subrender.rs:4701`), `install_lpt_scheduler` is never called, although it works fine with 5 threads (it is called for 5 at `subrender.rs:4659`). Likely an oversight. Confidence medium.
3. **Leaked side-table entries grow without bound** if the game keeps allocating texture records at new addresses (`Box::leak` at `subrender.rs:193`, `Box::into_raw` at `subrender.rs:237`). Probably bounded by the game's record pools in practice. Confidence low-medium.
4. **`lpt_defer_wake` assumes one thread.** `LPT_PENDING_LEN` is read then written without a compare-and-swap (`subrender.rs:2275-2278`). Safe only because the render thread is the sole caller (comment at `subrender.rs:2252-2253`). Confidence medium that it is safe today.
5. **Hard-coded retail addresses** (ring at `0x9C3BA30`, `SetEvent` wrapper at `0x5930`, lock at `0x4E9B640`, `exec` at `0x43C4370`, many lighting offsets) live in this file, not in the game table, guarded only by the hash check. Any game update disables the scheduler and splits until updated. Confidence high.
6. **Split deadlock risk** depends on producer-before-consumer ordering and the 2 FIFO workers rule; the code has safety nets (`subrender.rs:4076-4081`) and tests, but a pathological queue with only 5 workers and many dependent phases is the case to watch. Confidence low.
7. **EMA slot collisions**: 499 hashed slots for (phase id, function) pairs (`subrender.rs:2140-2141`); two phases sharing a slot get a blended weight. Minor. Confidence medium.
8. `track_cell` clamps the cell index with `.min(5)` (`subrender.rs:185`), which would alias slots beyond 7 — impossible with the 8-thread cap. Fine.

## How it could be improved
1. **[low-end] [stutter]** Make the default **5 on GPU-limited PCs** (or expose a launcher toggle "Keep async compute"), and measure: `LARP_SUBRENDER_WORKERS=5` vs default 6 on the owner's PC, open-world drive, compare average fps and 1% lows. Impact potentially high, effort small.
2. **[low-end]** Find a way to keep async compute with added threads (the limit is 12 track slots for contexts, `subrender.rs:45-48`): e.g. give only the first 5 recording threads a compute context. Impact medium-high, effort large.
3. **[stutter]** Install the LPT scheduler on every failure path after the hash check (risk 2). Impact medium, effort small.
4. **[low-end]** Lower `LARP_SUBRENDER_BOOST_PRIORITY` to `off` automatically when `effective_frame_threads() <= 12` and measure; on 6 cores, boosting can starve the submit/translate threads. Impact low-medium, effort small.
5. **[maintainability]** Move the retail addresses into `larp-game`'s table with the rest, so a new build only needs a table update. Impact medium, effort medium.
6. **[stability]** Free or cap side-table entries (risk 3). Impact low, effort small.
7. **[stutter]** Expose `LARP_LIGHTING_PROF` timings in the overlay so users can see whether splits help on their CPU. Impact low, effort small.

## Related
- [[apps-larp - how vodka.exe starts and runs the game]]
- [[apps-larp - hooks (game code patches placed before start)]] (`render_phases` priority hook, `global_tables`)
- [[larp-game - subrender]], [[larp-loader - move_data and replay]], [[larp-hle - placement]], [[larp-gpu - queues]], [[larp-gpu - host]]
