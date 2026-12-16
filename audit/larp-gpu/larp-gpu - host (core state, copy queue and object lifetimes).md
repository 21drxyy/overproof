---
crate: larp-gpu
files:
  - crates/larp-gpu/src/host.rs lines 1-1448 (of 19951)
  - crates/larp-gpu/src/host/copy_stream.rs (174 lines)
  - crates/larp-gpu/src/host/sweepfree.rs (130 lines)
lines: 1752
tags: [audit, audit/larp-gpu, topic/gpu-memory, topic/copy-queue, topic/object-lifetime, topic/diagnostics]
aliases: [Host struct, host GPU state, copy queue, CopyUp, CopyBatch, copy_spans, retire, bury, RETIRED, sweep, idle sweep, target view cache, RTV cache, DSV cache, TARGET_VIEW_EPOCH, LARP_NOTE_BUFFERS, LARP_HOST_RAM_FLOOR_MB, LARP_SWEEP, LARP_BURY_LAG, noted host objects, device removal context, trail, ram_idle_ms]
---
# Host GPU: core state, the copy queue and when objects may be freed

**In one paragraph:** `host.rs` is the heart of how Overproof talks to your real graphics card. The game was written for an Xbox, so every list of drawing commands it makes is rebuilt as a Direct3D 12 ("D3D12", Windows' low-level graphics interface) command list and sent to the PC's card. This first part of the file holds the `Host` object itself (the card, its queues and fences), a small per-thread cache of "render target views" (little descriptors that say "draw into this texture"), the **copy queue** that uploads changed game memory to the card in the background, and the rules for **when an object can safely be freed**: the game lets go of textures while the card may still be using them, and freeing too early makes the card read freed memory, which hangs or crashes the driver ("device removed"). It also keeps a short trail of recent actions that is printed when the card crashes.

## At a glance
| | |
|---|---|
| Job | Holds the D3D12 device, its two main queues plus a copy queue, their fences; batches upload copies; delays freeing objects until the GPU is done with them; small RAM and timing helpers; crash-context trail |
| Runs on | `Host` is a process-wide singleton (`HOST`, see [[larp-gpu - host (device start-up, card clock and failure)]]). Copy batching runs on the submitting thread under the submission lock. `retire` is called from any thread (title threads releasing objects). `bury` runs when a submission finishes. `sweep` runs at most once a second before a submission |
| Hot path? | Yes. Target-view lookups happen on every `OMSetRenderTargets` call; `note_used`/`moment` run on every bind; copy batching runs every submission |
| Depends on | [[larp-gpu - allocators]], [[larp-gpu - residency]], [[larp-gpu - shadow]], [[larp-gpu - heapfeed]], [[larp-gpu - descriptor]], [[larp-gpu - renderopt]], [[larp-gpu - submitzones]], [[larp-gpu - pipeline]] |
| Used by | Everything else in [[larp-gpu - host (HostList recording methods)]], [[larp-gpu - host (submission, flights and the relay)]], resource and descriptor code |

## How it works

### Resource-state masks (`pc_state`, `texture_state`)
The Xbox uses extra bits in a resource "state" (what the GPU is doing with a resource: reading, rendering to it, copying...) for compression hints. PC D3D12 rejects them. `pc_state` keeps only the low 25 bits (`host.rs:32-34`). `texture_state` additionally removes buffer-only states (vertex/constant buffer, index buffer, stream-out, indirect arguments) that the console allows on textures but the PC does not (`host.rs:39-42`).

### Per-thread render-target and depth view cache (`TargetViews`, `ViewSlotCache`)
Before the card can draw into a texture it needs an RTV (render target view) or DSV (depth-stencil view), a small descriptor written into a CPU-side descriptor heap. Writing them every draw costs CPU time, so each recording thread keeps its own cache (`TARGET_VIEWS`, thread-local, `host.rs:213-215`):
- 64 RTV slots and 32 DSV slots (`host.rs:51-52`), much more than the 8 render targets one draw can bind (`TARGET_SLOTS`, `host.rs:46`).
- The cache key is the texture pointer plus a 6-number summary of the view description (`rtv_desc_key`, `dsv_desc_key`, `host.rs:75-139`). Unknown view kinds return `None` and use uncached scratch slots at the end of the heap.
- Eviction is a "CLOCK" style scan: a slot is only reused if it has not been used in the last `PIN` lookups (16 for RTVs, 4 for DSVs, `host.rs:56-57`, `host.rs:175-195`). This guarantees a handle just handed out for the current `OMSetRenderTargets` is not overwritten while the same call is still filling other slots.
- `clear()` forgets all keys but keeps the age counters (`host.rs:168-171`), for the same reason.
- A global counter `TARGET_VIEW_EPOCH` (`host.rs:63`) is bumped by `invalidate_target_views` (`host.rs:66-68`) when a texture, raw render target or swap-chain buffer is freed. Each thread compares its stored `epoch` and clears its cache when it changes, so a recycled memory address can never match an old view. The cache stores no COM references, so it never keeps video memory alive (`host.rs:141-146`).

### The `Host` struct (`host.rs:217-274`)
The single object that represents your card:
- `device`: the D3D12 device.
- `queues[2]` and `fences[2]`: the **graphics queue** (the game's graphics work plus the layer's own) and the **compute queue** (the game's async compute). A fence is a counter the GPU bumps when it reaches a point in the queue; the CPU can wait on it.
- `submitted` (mutex) and `signalled` (atomics): the last fence value sent per queue; `signalled` lets other threads read it without the submission lock.
- `waited`, `ordered`: bookkeeping for cross-queue waits (one queue waiting for the other).
- `sends_made`, `sends_at`: whether the layer itself sent work on the graphics queue in the submission being prepared, and the fence value behind it.
- `copy_queue`, `copy_fence`, `copy_sent`, `copy_waited`: a separate D3D12 **copy queue** that uploads bytes into video memory in parallel with drawing.
- `tiles_fence`, `tiles_sent`, `tiles_waited`: a fence signalled after changes to "tile mappings" (which pages of a sparse buffer are backed by memory), so copies do not write into a page before it is mapped.
- `event`: a Windows event used to wait on the graphics fence.
- `rtv_size`, `dsv_size`: descriptor sizes. `messages`: the D3D12 debug layer's message queue when `LARP_D3D12_DEBUG` is set. `presenter`: the window and swap chain (see [[larp-gpu - host (presenting, frame meter and hitches)]]). `adapter`: used to ask Windows for the video memory budget. `shadow_od`: use a slower, safe shadow shader on some Blackwell (RTX 50) drivers.
- `Host` is marked `Send + Sync` by hand because D3D12 objects are free-threaded (`host.rs:276-280`).

### Submission counters (`STARTED`, `FINISHED`)
Every host submission gets a number. `STARTED` is the last number started, `FINISHED` the last number whose GPU work is known complete (`host.rs:290-298`, `host.rs:948-956`). Almost every "can I free/reuse this?" decision compares against these two numbers.

### Small lists and copy lists pools
The layer's own short command lists (uploads for texture events, readback copies, re-recorded waits) are kept with the submission number they went in (`SMALL_LISTS`, `SMALL_COMPUTE_LISTS`, `host.rs:311-318`) and copy-queue lists in `COPY_LISTS` (`host.rs:324-325`). Once that submission has finished, the allocator "lease" is returned and the list reused (`keep_small`, `keep_small_for`, `keep_copy`, `host.rs:329-349`). `completed_leases` pulls finished leases out while the pool is locked and does the expensive allocator reset after unlocking (`host.rs:941-946`).

### The copy queue: batching uploads (`CopyUp`, `CopyBatch`, `copy_spans`, `copy_stream.rs`)
When game memory changes (vertex buffers, the "fed" descriptor heap, buffer objects, "pieces" of geometry), the new bytes are written into upload memory and then copied into video memory by the copy queue. Each copy is a `CopyUp` (`host.rs:419-426`) with a `CopyClass` used only for statistics: `Heap`, `Object`, `Taken`, `Pieces` (`host.rs:402-411`).

Per preparation phase there is one `CopyBatch` (`host.rs:446-485`):
1. `record` (`host.rs:488-503`) asks `copy_stream::prepare` for a plan. Only if the plan is not empty does it open a copy list (lazily, once per phase), so empty phases cost nothing.
2. `copy_stream::prepare` (`copy_stream.rs:60-69`) checks for the easy case: uploads already grouped by destination with increasing, non-overlapping offsets (`linear`, `copy_stream.rs:20-31`), or, for 16 or more uploads, up to 8 destinations interleaved but each ordered (`interleaved`, `copy_stream.rs:35-58`). That gives `Plan::Direct` with no extra work.
3. Otherwise it runs `copy_spans` (`host.rs:546-587`), which works out, for every destination byte, which upload wrote it **last**, so overlapping uploads become a set of non-overlapping copies with the newest bytes winning. It sorts by destination and offset and sweeps with a max-heap keyed on upload index.
4. `Plan::emit` (`copy_stream.rs:80-123`) merges adjacent copies that come from the same source buffer, are contiguous in both source and destination and are the same class, so fewer `CopyBufferRegion` calls are recorded.
5. `flush` (`host.rs:505-532`): if any copy needed to wait for tile-mapping changes, the copy queue is told to wait for the tiles fence (`copies_behind_tiles`); then the list is closed and executed on the copy queue through `crate::residency::execute`, the list is kept until its submission finishes, counters are added, and `COPIES_UNSIGNALLED` is set so a fence signal follows (`host.rs:352`).

`new_tiles_after_copies` (`host.rs:356-362`) decides whether new tile mappings wait behind copies: on by default only on AMD, overridable with a setting value "0"/"1" (the caller supplies the env value; the name is read elsewhere **(unsure which variable name; not read in this range)**). Adapted from the vodka-rdna and larp-amd forks.

`copy_line` (`host.rs:676-703`) prints a per-frame summary of the copy queue to the log (see Log messages).

### Freeing objects safely: `retire`, `bury`, the idle sweep
- `retire(object)` (`host.rs:1239-1263`): if any submission is still running (`STARTED > FINISHED`), the object is pushed onto `RETIRED` tagged with the current `STARTED` number (`host.rs:288`). It re-checks under the lock because the last flight could finish in between (`host.rs:1244-1250`). If nothing is running it is dropped at once; if `renderopt::release_held()` is on and it is a raw `ID3D12Resource`, it goes to a background "reaper" instead of being released on this thread (`host.rs:1253-1256`).
- When a submission finishes, `bury(finished)` (`host.rs:1266-1280`) splits off everything tagged at or below `finished` under the lock and drops it outside the lock.
- `drop_retired` / `retire_raw` (`host.rs:1285-1317`): before a freed resource's memory address can be reused, if it could have been a render target or depth target, `TARGET_VIEW_EPOCH` is bumped so every thread's view cache is invalidated (`invalidate_retired_target`, `host.rs:1225-1230`). Then the batch is optionally handed to the reaper.
- `RETIREMENTS[2]` counts "dropped at once" vs "kept for a running submission" (`host.rs:1321`).
- **Idle sweep** (`sweep`, `host.rs:916-937`): runs before a submission. It always advances the coarse clock and sweeps staged descriptor views; then at most once per second (compare-and-swap on `LAST`) it: schedules saving pipeline lists, starts the driver-cache helper, lets go of idle shadow copies ("loose windows" of game memory kept in system RAM), trims idle spare card memory, and trims upload buffers of shadows and the heap feeder.
- **`sweepfree.rs`** wraps that sweep (`sweepfree::sweep`, `sweepfree.rs:73-85`): while the sweep runs, a thread-local `SWEEP_RETIRED` captures everything retired by it (`capture`, `sweepfree.rs:41-51`), and keeps it alive until `started + LARP_BURY_LAG` submissions have finished (default 64, `sweepfree.rs:17-25`). Burying happens in `sweepfree::bury` (`sweepfree.rs:88-103`), called first in `bury`. `Host::retire_idle_shadows` keeps a whole vector of shadows as one captured object (`sweepfree.rs:57-68`). `LARP_SWEEP=0/off` reports `enabled() == false` (`sweepfree.rs:11-15`); the switch is read by the caller **(unsure where the check is applied; not in these lines)**.

### Coarse clock and "last used" notes
- `now_ms` / `now_us`: milliseconds / microseconds since first call (`host.rs:712-715`, `host.rs:1336-1339`).
- `COARSE_MS` and `tick()` (`host.rs:722-728`): a cheap clock that is moved at every submission, every frame and every 100 ms by the stall watcher. A profile had shown reading the real clock was 4% of recording-thread time, hence this.
- `moment()` packs the current frame number (high 32 bits) and tenths of a second (low 32 bits) (`host.rs:735-741`). `note_used` stores it only when it changes, so threads sharing an object do not keep dirtying the same cache line (`host.rs:755-760`). `long_ago(moment, ms, frames)` is true only if **both** enough time and enough frames have passed (`host.rs:766-770`), so at very low frame rates objects used every frame are not mistaken for idle.
- `fresh_id()` hands out never-repeating non-zero ids (`host.rs:747-750`).

### System RAM helpers
- `available_physical_ram` and `available_commit_headroom` call `GlobalMemoryStatusEx` (`host.rs:773-797`).
- `LARP_HOST_RAM_FLOOR_MB` (`host_ram_floor_mb`, `host.rs:802-804`): opt-in floor in MiB (0 = off, capped at 2^26). When free RAM falls below it, `SHADOW_RAM_LOW` is set and `shadow_ram_ok()` returns false (`host.rs:806-838`), which blocks optional system-RAM mirrors of card memory. Sampled at device creation and by the idle sweep about once a second; a failed query clears the flag.
- `ram_idle_ms` (`host.rs:880-895`): how long idle system-RAM shadow copies are kept: 10 s normally, 5 s with under 4 GiB free, 2 s under 2 GiB. On the owner's 64 GB PC this is almost always 10 s.
- `references(object)` (`host.rs:901-912`): reads a COM object's reference count by calling AddRef then Release on its vtable.

### Noting big objects for crash reports (`LARP_NOTE_BUFFERS=1`)
With `LARP_NOTE_BUFFERS=1`, every host buffer or texture of 1 MiB or more is logged when created (`note_buffer`, `note_texture`, `host.rs:960-1003`) and again when the driver actually destroys it. This works by attaching a tiny hand-written COM object, `Gone` (`host.rs:1010-1108`), as "private data" on the resource; the driver releases private data when it destroys the resource, and `Gone::release` logs the line. Used to match a GPU page-fault address to a named object.

Diagnostics builds only (`feature = "diagnostics"`): `watch_shown`, `LET_GO`, `let_go_at_null`, `shown_after_let_go` (`host.rs:1110-1221`) track textures freed when a held descriptor slot is nulled, limited to 8 heap walks a frame and 4,000 lines total, to hunt a known crash where a freed texture was still read.

### Crash context: trail and submitting phase
- `TRAIL` (`host.rs:1331-1355`): the last 96 notable actions (sweeps, pipeline creation, trims) with time and thread. `trail(closure)` adds one.
- `SUBMITTING` (`host.rs:1360-1366`): what the submitting thread is doing (0 between, 1 preparing, 2 waiting for the card, 3 copying back), with list count and since when. `submitting_now()` formats it for the stall watcher (`host.rs:1370-1382`).
- `removal_context()` (`host.rs:1387-1422`) and `log_removal_context()` (`host.rs:1429-1447`) print all of that once when the device is removed, plus the flights still queued (uses `try_lock` so a crash path never deadlocks on `LINE`).

## File by file
- **`host.rs` lines 1-1448**: everything above: module header and imports, state masks, target-view cache, `Host` struct, submission counters, small/copy list pools, copy batching and `copy_spans` with tests `tile_copy_tests` (`host.rs:364-383`), `copy_span_tests` (`host.rs:589-670`: one copy list per non-empty phase, counts per class, overlapping uploads resolve to "last write wins") and `host_ram_tests` (`host.rs:840-875`: floor parsing, no RAM query when disabled, the flag recovers), `retire`/`bury`, the sweep, coarse clock, RAM helpers, `Gone` notes and the crash trail.
- **`host/copy_stream.rs`** (174 lines): the fast path planner for copy-queue uploads (`Upload`, `Plan::Direct`/`Spans`, `linear`, `interleaved`, `emit` merging). Tests check that adjacent copies merge only when they match and that interleaved but overlapping uploads fall back to span planning.
- **`host/sweepfree.rs`** (130 lines): delays freeing of objects let go by the idle sweep by an extra `LARP_BURY_LAG` submissions; tests check that a captured batch keeps every object alive until burial and that outside a sweep each object retires normally.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `Host` | `host.rs:217` | The card: device, queues, fences, copy queue, presenter |
| `pc_state` / `texture_state` | `host.rs:32`, `host.rs:39` | Strip Xbox-only state bits |
| `ViewSlotCache`, `TargetViews` | `host.rs:147`, `host.rs:203` | Per-thread RTV/DSV descriptor cache with pin window |
| `invalidate_target_views` | `host.rs:66` | Bumps the global view epoch |
| `submissions`, `started`, `finished` | `host.rs:296`, `host.rs:954`, `host.rs:949` | Submission counters |
| `keep_small`, `keep_copy` | `host.rs:329`, `host.rs:346` | Park a sent list until its submission finishes |
| `CopyUp`, `CopyClass` | `host.rs:419`, `host.rs:402` | One upload copy and its statistics class |
| `CopyBatch::record` / `flush` | `host.rs:488`, `host.rs:505` | Build and send one copy-queue list per phase |
| `copy_spans` | `host.rs:546` | Resolve overlapping uploads, last write wins |
| `copy_stream::prepare` | `copy_stream.rs:60` | Skip span planning when uploads are already disjoint |
| `copy_line` | `host.rs:676` | Per-frame copy queue log line |
| `retire` / `bury` / `drop_retired` | `host.rs:1239`, `host.rs:1266`, `host.rs:1285` | Deferred freeing behind running submissions |
| `sweep` | `host.rs:916` | Once-a-second idle cleanup |
| `sweepfree::sweep` / `bury` | `sweepfree.rs:73`, `sweepfree.rs:88` | Extra delay for objects the sweep frees |
| `tick`, `moment`, `note_used`, `long_ago` | `host.rs:726-770` | Cheap clock and idle tests |
| `shadow_ram_ok`, `ram_idle_ms` | `host.rs:836`, `host.rs:880` | RAM-pressure gates for system-RAM copies |
| `references` | `host.rs:901` | COM reference count |
| `Gone` | `host.rs:1011` | Logs when the driver destroys a noted object |
| `trail`, `removal_context`, `log_removal_context` | `host.rs:1348`, `host.rs:1387`, `host.rs:1429` | Crash context |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `LARP_NOTE_BUFFERS` | off | `1` logs each host buffer/texture of 1 MiB or more when made and destroyed | `host.rs:962` |
| `LARP_HOST_RAM_FLOOR_MB` | 0 (off) | Below this many MiB of free RAM, optional system-RAM mirrors are refused | `host.rs:813` |
| `LARP_SWEEP` | on | `0`/`off` makes `sweepfree::enabled()` false | `sweepfree.rs:14` |
| `LARP_BURY_LAG` | 64 | Extra submissions to wait before freeing what the idle sweep let go | `sweepfree.rs:20` |
| `RTV_CACHE_SLOTS` / `DSV_CACHE_SLOTS` | 64 / 32 | Per-thread view cache size | `host.rs:51-52` |
| `RTV_PIN_WINDOW` / `DSV_PIN_WINDOW` | 16 / 4 | Lookups a fresh slot is protected for | `host.rs:56-57` |
| `TRAIL_MOST` | 96 | Crash trail length | `host.rs:1333` |
| Sweep interval | 1000 ms | Idle sweep cadence | `host.rs:923` |
| `ram_idle_ms` tiers | 10 s / 5 s / 2 s | Idle time before system-RAM shadows go, by free RAM (4 GiB / 2 GiB) | `host.rs:881-894` |

## Log messages
- `the copy queue per frame: copies sent (MB) of the fed graphics heap ...` (debug): average copies and megabytes per frame per class, lists, fence signals, and how many host submissions had to wait for the copy queue. High "had not reached" numbers mean the graphics queue stalled waiting for uploads.
- `shadow card copies: RAM floor crossed` (debug): free RAM crossed `LARP_HOST_RAM_FLOOR_MB`.
- `noted host objects: a buffer made` / `a texture made, size=...` / `one gone, ...` (debug): `LARP_NOTE_BUFFERS=1` lines.
- `noted host objects: one takes no private data; its end is not said` (warn): the driver refused private data.
- `freed view slots: a held slot's null lets go of a host texture...` (trace) and `freed view slots: slot N is made (...) of a host texture a held slot's null let go of` (debug): diagnostics builds only.
- `device removal: the submitting thread was ...; the last N things done, newest last:` (error): crash context, printed once.
- `device removal: the line of flights sent ahead was held by another thread; its flights are not said` (error).

## Performance
- The RTV/DSV cache avoids writing descriptors on most draws; lookups are a hash map hit. The pin window scan is at most 64 steps on a miss.
- `copy_stream` avoids a sort and heap for the common case; `copy_spans` is O(n log n) when it is needed. Merging adjacent copies reduces `CopyBufferRegion` calls.
- The copy queue runs in parallel with drawing, which helps a GPU-limited card hide upload time, but each copy-queue flush is a separate `ExecuteCommandLists` call plus a fence signal.
- Retired objects are freed outside locks; the reaper option moves `Release` (which can take milliseconds in the driver for big textures) off the submitting thread.
- `COARSE_MS` and `note_used` were added specifically because clock reads cost 4% of recording-thread samples.
- The once-a-second sweep does several trims in one go on the submitting thread; if any of those is slow it shows as a once-a-second hitch **(unsure how long it takes in practice; not measured here)**.
- On the owner's 8 GB card at ~96% video memory, holding objects for `LARP_BURY_LAG`=64 extra submissions keeps freed memory reserved longer; at 15-25 fps with several submissions a frame this is probably under a second, but it adds to peak usage.

## Risks, bugs and oddities
- `retire` drops a non-resource object at once on the calling thread when nothing runs (`host.rs:1257-1262`); for a large texture wrapper that release happens on whatever title thread called it. Low impact, medium confidence.
- `new_tiles_after_copies` takes the setting as a parameter; with an unknown value it silently falls back to the vendor default (`host.rs:357-361`). Low.
- `references()` calls AddRef/Release through the raw vtable (`host.rs:907-911`); correct for COM but racy as a measurement (another thread can change the count in between). It is used for diagnostics and "held by owner alone" checks; a wrong answer only delays freeing. Low.
- `ram_idle_ms` thresholds are fixed; on a 64 GB machine the 2/4 GiB tiers never trigger, so idle shadows always live 10 s. Not a bug.
- `copy_line` divides by `frames`; the caller must not pass 0 (not checked here) **(unsure)**.
- The `Gone` COM object's `query` only answers `IUnknown`; fine for private data.

## How it could be improved
1. **[low-end] [stutter]** Make `LARP_BURY_LAG` adaptive to video memory pressure: when the budget is over ~90% (the owner sits at 96%), shrink the lag so swept memory returns sooner. Impact medium, effort small.
2. **[stutter]** Spread the once-a-second sweep (`host.rs:930-936`) across several submissions (one trim per submission) so all trims never land in the same frame. Impact low-medium, effort small.
3. **[low-end]** Merge copy-queue flushes of several phases into one `ExecuteCommandLists` when they are small, to cut per-submission overhead; the counters in `copy_line` already show lists per frame to judge it. Impact low, effort medium.
4. **[stability]** Turn `release_held()` reaping on by default for large textures so multi-millisecond driver `Release` calls leave the title's threads. Impact medium, effort small (if the reaper is proven stable).
5. **[maintainability]** The `SUBMITTING` phase names are duplicated in `submitting_now` and `removal_context` (`host.rs:1371-1376`, `host.rs:1400-1405`); share one function. Impact low, effort small.
6. **[low-end]** Make `ram_idle_ms` aware of total RAM: on a 64 GB PC, keeping idle shadows longer avoids re-creating them while driving, on 16 GB PCs shorter. Impact low, effort small.

## Related
- [[larp-gpu - host (device start-up, card clock and failure)]]
- [[larp-gpu - host (HostList recording methods)]]
- [[larp-gpu - host (submission, flights and the relay)]]
- [[larp-gpu - host (presenting, frame meter and hitches)]]
- [[larp-gpu - shadow]], [[larp-gpu - heapfeed]], [[larp-gpu - renderopt]]
