---
crate: larp-gpu
files:
  - crates/larp-gpu/src/host.rs lines 1449-2672 (of 19951)
lines: 1224
tags: [audit, audit/larp-gpu, topic/device-setup, topic/diagnostics, topic/threads, topic/gpu-crash]
aliases: [device creation, adapter selection, pick GPU, D3D12CreateDevice, enhanced barriers, Shader Model 6.6, card clock, GPU idle time, card busy percent, presents sent ahead, fail, device removed, crash report, LARP_D3D12_DEBUG, LARP_D3D12_GBV, LARP_D3D12_DRED, LARP_HITCH_MS, VKD3D_CONFIG, EcoQoS, power throttling, E-cores, frame threads, require_gameplay_device, MADE, ALIVE, LISTS]
---
# Host GPU: device start-up, the card clock and fatal failures

**In one paragraph:** This part of `host.rs` picks which graphics card to use and creates the D3D12 device and its queues, checks the card has the features Overproof needs (Shader Model 6.6 and "enhanced barriers"), and sets vendor-specific switches (NVIDIA DLSS/Streamline, AMD workarounds). It also contains the **card clock**: a pair of helper threads per queue that measure how long the GPU sat idle with nothing from us queued, which is how the log can tell whether a slow frame was the GPU's fault or the CPU's. Finally it holds `fail()`, the single place that ends the run with a crash report when the GPU is lost, and some small hooks the game-side runtime (`larp-hle`) plugs into (thread placement, reports).

## At a glance
| | |
|---|---|
| Job | Choose adapter, create device/queues/fences, feature checks; GPU-idle measurement; per-frame counters; fatal error path; thread-placement hooks |
| Runs on | Device creation: once, on first use (`host()`), at start-up. Card clock: 2 background threads per host queue (4 total), sleeping on fences. `fail`: whichever thread finds the error |
| Hot path? | No for start-up. Card clock threads wake once per queue signal (several times a frame) but do little. `note_hitch_us` is called per frame |
| Depends on | [[larp-gpu - streamline]], [[larp-gpu - nvprofile]], [[larp-gpu - aftermath]], [[larp-gpu - pipeline]], [[larp-gpu - allocators]], [[larp-shader - emit]], [[larp-gpu - stall]], [[larp-gpu - queues]] |
| Used by | Everything that calls `host()`; [[larp-gpu - host (presenting, frame meter and hitches)]] prints the card clock line; `larp-hle` sets the hooks |

## How it works

### Per-frame counters read by the frame line
- `SUBMISSION_US` (`host.rs:1452`): time preparing submissions on the CPU and waiting for the GPU.
- `COPY_BACK` (`host.rs:1458`): time and bytes spent comparing and copying GPU-written ranges back into game memory.
- `PREPARING` (`host.rs:1739`): game memory copies during preparation (microseconds, bytes).
- `MADE` (`host.rs:1748`): host buffers ever created, by kind (upload, shared with CPU, card-only), count and bytes.
- `ALIVE` (`host.rs:1758`): what is alive now: host lists, scratch chunks and bytes, spare chunks, chunks reused, other upload buffers. The comment records one run making 42,607 upload buffers (77.9 GB) in five minutes, which is why "alive" was added.
- `LISTS` (`host.rs:1771`): lists created, preludes created, private memory growth while making lists (diagnostics), lists never reset. One run: each host list cost about 0.68 MB of private memory, 431 MB for the 632 the game makes at start.
- `private_bytes` (diagnostics only) and `private_resident` (`host.rs:1775-1827`): process private bytes and the private working set (falls back to private bytes on older Windows or Wine).

### The card clock (GPU idle measurement)
`CARD_CLOCK_US[6]` (`host.rs:1475`) per frame: (0) time the card had **nothing of ours queued** on either queue, (1) of that, time while the submitting thread was busy (so the card idled because of us), (2) time the submitting thread stood waiting for the card, (3) time both queues had work and neither waited on the other (true overlap), (4,5) time the graphics / compute queue stood at a wait for the other queue.

How it is measured:
- `CardClock` (`host.rs:1507-1518`) has its own fence per queue. After every send to a queue the host signals that fence (`Host::card_sent`, elsewhere).
- `card_clock_watch` (`host.rs:1609-1642`), one thread per queue: waits on a condition variable for a new signal, then waits on the fence with a Windows event; when the card reaches the newest signal with nothing newer sent, it records "idle since now". If the other queue is idle too, it records `none` with the current `worked()` amount.
- `card_clock_held` (`host.rs:1557-1599`), a second thread per queue: for each cross-queue wait, it waits until the queue has run everything before the wait, then if the other queue has not reached the value yet, notes "held since now" until it has.
- `clock_both` (`host.rs:1544-1551`) starts/ends the "both busy" stretch.
- `working(on)` / `worked()` / `stood(since)` (`host.rs:1484-1504`): bookkeeping of how long the submit thread works (preparing, copying back) versus waits.
- `card_clock_line(frames, ms)` (`host.rs:1722-1735`) prints the per-frame numbers and returns a "card busy %" = `100 * (1 - idle/frame time)`.

Why it matters for the owner: if "nothing of ours queued" is small, the GPU is the limit (expected on an RTX 2070 at 15-25 fps); if it is large and mostly "while the submitting thread was working", CPU-side preparation is starving the GPU.

### Presents sent ahead (`PresentsAhead`)
`present_ahead` (`host.rs:1672-1680`) records each `Present` call: how many earlier presents the card had not finished yet ("in the air"), and how long `Present` took. `presents_landed` (`host.rs:1683-1694`) records how long after `Present` returned its submission finished. `presents_ahead_line` (`host.rs:1697-1718`) logs averages and maxima. This answers "how many frames is the game running ahead of the screen?", which is input latency.

### Hooks the runtime plugs in
- `on_failure` (`host.rs:1832-1837`): what to do on a fatal GPU failure (the runtime's crash report). Without it, `abort`.
- `on_report`, `on_every_report` (`host.rs:1842-1856`): extra lines printed with the diagnostics report.
- `on_frame_thread` / `frame_thread()` (`host.rs:1861-1866`, `host.rs:1963-1967`): each of the layer's frame threads (relay, its helper and lander, memory watcher, shadow refresh workers, texture thread, frame pacer) calls this first so `larp-hle` can pin it to the same cores as the game's threads.
- `on_background_thread` / `background_thread(bool)` (`host.rs:1875-1901`): binds background workers to non-frame cores (E-cores on Intel hybrid CPUs). The owner's Ryzen 5 5600G has no E-cores **(unsure what the binder does with no E-cores; it lives in larp-hle)**.
- `set_frame_threads` / `effective_frame_threads` (`host.rs:1880-1893`): the number of logical CPUs given to game threads; code elsewhere uses "12 threads or fewer" guards with it, so a 6-core/12-thread CPU like the 5600G gets the "6-core protections". Falls back to `available_parallelism`, then 8.
- `disable_thread_power_throttling` (`host.rs:1904-1924`): opts the calling thread out of Windows 11 "EcoQoS" slow-down.
- Hitch slots (`host.rs:1927-1956`): ten per-frame microsecond buckets (`HITCH_PRESENT`, `HITCH_DLSSFG`, `HITCH_PREP`, `HITCH_PRE_PREP`, `HITCH_GPU_WAIT`, `HITCH_THIN_WAIT`, `HITCH_REFLEX`, `HITCH_FRAME_WAIT`, `HITCH_HEAPFEED`, `HITCH_PSO_WAIT`). `note_hitch_us` adds only when `LARP_HITCH_MS` is not 0 (default 65 ms). They are printed by the frame meter (see [[larp-gpu - host (presenting, frame meter and hitches)]]). Adapted from the "tequila" project.

### Fatal failure (`fail`)
`fail(what)` (`host.rs:1972-2011`): builds the message, asks the device for its removal reason (if removed, prints `removal_context` once), appends the first debug-layer message or a hint how to get one, logs it as an error, waits for NVIDIA Aftermath's crash dump (feature `aftermath`), waits 6 seconds if `VKD3D_CONFIG` asks vkd3d-proton (Linux/Proton) for a fault report (`vkd3d_reports_faults`, `host.rs:2017-2023`), then calls the runtime's crash report or aborts. The comment says carrying on would draw nothing at seconds per frame, so ending is deliberate.

### Getting the device (`host`, `host_for`, `initialize_once`)
- `HOST: OnceLock<Result<Host, String>>` (`host.rs:2027`): the device is created once; the **first** failure is remembered, never retried (`initialize_once`, `host.rs:2123-2135`; test `optional_probe_cannot_hide_the_first_failure_or_retry_the_device`).
- `host()` (`host.rs:2066-2068`): for gameplay; `offline_host()` (`host.rs:2061-2063`): for offline shader preparation, which skips loading Streamline. `HostUse::needs_streamline` (`host.rs:2046-2048`): gameplay without XeSS frame generation.
- `require_gameplay_device()` (`host.rs:2072-2080`): called before the game starts; also prewarms 8 occlusion-query objects and the GPU detiler once.
- `DeviceFailure` (`host.rs:2082-2111`): error plus "missing enhanced barriers" flag. `remember` keeps an "invalid D3D12 SDK version" error (0x887E0003) over later errors because that one is actionable. `startup_message` gives the three user-facing texts.

### Picking the adapter (`select_device`, `prefer_discrete`, `checked_device`)
1. `hardware_adapter` rejects software adapters and Microsoft's WARP even if it lies about the flag (`host.rs:2193-2196`).
2. `select_device` (`host.rs:2203-2243`) enumerates adapters in Windows' "high performance" order (`IDXGIFactory6::EnumAdapterByGpuPreference`); older DXGI/Wine fall back to plain order sorted by dedicated memory.
3. Each candidate goes through `checked_device` (`host.rs:2270-2307`): for NVIDIA, once, before the first device: load the frame-generation unlocker and DLSS INT8 interposers (gameplay only), enable Aftermath (feature), apply the NVIDIA driver profile (`crate::nvprofile::apply`). Then `D3D12CreateDevice` at feature level 12.0, require Shader Model 6.6, require enhanced barriers, and detect integrated (UMA) GPUs.
4. `prefer_discrete` (`host.rs:2247-2256`) returns the first working discrete GPU, else the first integrated one. The owner's 5600G has an integrated Vega GPU, so this logic is what keeps the RTX 2070 chosen (test `hybrid_adapter_selection_prefers_discrete_and_preserves_dxgi_order`).
5. `enhanced_barriers` / `check_barrier_support` (`host.rs:2632-2671`): requires `D3D12_OPTIONS12.EnhancedBarriersSupported`, `ID3D12Device10`, and command lists castable to `ID3D12GraphicsCommandList7`. The RTX 2070 needs a recent driver for this.

### Creating the device (`create`, `host.rs:2429-2623`)
In order:
1. `crate::pipeline::prepare_host()` (vkd3d options) and `crate::pix::load()` (PIX capture hooks) before the device exists.
2. `LARP_D3D12_DEBUG`: enables the D3D12 debug layer; with `LARP_D3D12_GBV` also GPU-based validation without state tracking (`host.rs:2438-2462`). Both are very slow; diagnostic only.
3. `dred_hw_on()` (defined elsewhere, env `LARP_D3D12_DRED`): turns on DRED auto-breadcrumbs and page-fault reporting so a GPU crash says which command faulted (`host.rs:2466-2487`). Logs whether it took.
4. Select the device; tell the shader translator the vendor (`set_host_nvidia`, `set_host_amd`, RDNA2, RX 9000) before any shader cache key is made (`host.rs:2488-2502`).
5. Decide `shadow_od` via `shader_replace::needs_shadow_od` (vendor, Wine, name) (`host.rs:2505-2507`).
6. Log "host device: selected hardware adapter" with name, ids and VRAM.
7. NVIDIA: initialize Streamline (DLSS, Reflex, frame generation) unless XeSS frame generation is on; Aftermath (`host.rs:2516-2522`).
8. Read wave lane counts (32 on NVIDIA) and pass the maximum to the shader translator so Xbox wave64 compute programs are translated for 32-lane waves (`host.rs:2531-2538`).
9. Create: a DIRECT (graphics) queue, a compute queue of `queues::compute_type()`, their two fences, a COPY queue and its fence, the tiles fence, the wait event; read descriptor sizes (`host.rs:2542-2560`).
10. Log NVIDIA float forms (`LARP_HOST_FLOAT`) and AMD workarounds; warn if `LARP_KILLS_GO_ON` is set on a non-AMD card or has unreadable entries (`host.rs:2561-2593`).
11. Prime static samplers before anything else uses one (`host.rs:2596`), then build the `Host`.

Note: the comment at `host.rs:2523-2528` records that the driver's own "D3D Background Thread" shader recompiles slowed one scene from ~900 ms to ~1,100 ms per frame while running, and Overproof leaves them alone.

## File by file
- **`host.rs` lines 1449-2672**: counters for the frame and memory lines, the card clock threads, presents-ahead stats, private-memory queries, runtime hooks, hitch slots, `fail`, the `HOST` singleton and start-up, adapter choice, device creation, feature checks. Tests: `only_gameplay_without_xess_fg_loads_streamline` (`host.rs:2051`), `device_startup_tests` (`host.rs:2137-2190`: first failure kept, barrier diagnosis only from a real "unsupported" answer, SDK error preserved, successful probe reused), `hybrid_adapter_selection_prefers_discrete_and_preserves_dxgi_order` (`host.rs:2258`), `adapter_filter_rejects_software_and_accepts_both_hardware_vendors` (`host.rs:2415`), an ignored hardware test `indirect_budget_only_maps_counters_for_diagnostics` (`host.rs:2378-2413`, needs a real device; checks the indirect-execution budget buffer is zeroed per execution), and the test helper `amd_test_device` (`host.rs:2311-2376`, finds a local AMD GPU and prints its features).

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `CARD_CLOCK_US` | `host.rs:1475` | GPU idle/overlap counters |
| `CardClock`, `ClockState` | `host.rs:1507`, `host.rs:1521` | Fences and state of the card clock |
| `card_clock_watch` / `card_clock_held` | `host.rs:1609`, `host.rs:1557` | Clock threads per queue |
| `card_clock_line` | `host.rs:1722` | Logs it, returns busy % |
| `PresentsAhead`, `present_ahead`, `presents_landed` | `host.rs:1650-1694` | Frames-in-flight statistics |
| `MADE`, `ALIVE`, `LISTS` | `host.rs:1748-1771` | Memory-line counters |
| `private_resident` | `host.rs:1797` | Private working set |
| `on_failure`, `on_report`, `on_frame_thread`, `on_background_thread` | `host.rs:1835-1875` | Runtime hooks |
| `effective_frame_threads` | `host.rs:1886` | CPU threads for the game |
| `disable_thread_power_throttling` | `host.rs:1904` | No EcoQoS on this thread |
| `note_hitch_us` | `host.rs:1941` | Adds to a hitch bucket |
| `fail` | `host.rs:1972` | Fatal error and crash report |
| `host`, `offline_host`, `require_gameplay_device` | `host.rs:2066`, `host.rs:2061`, `host.rs:2072` | Get/create the device |
| `select_device`, `prefer_discrete`, `checked_device` | `host.rs:2203`, `host.rs:2247`, `host.rs:2270` | Adapter choice |
| `create` | `host.rs:2429` | Device and queue creation |
| `enhanced_barriers` | `host.rs:2632` | Required feature check |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `LARP_HITCH_MS` | 65 | Hitch threshold in ms; 0 disables hitch buckets | `host.rs:1950` |
| `LARP_D3D12_DEBUG` | off | D3D12 debug layer (very slow) | `host.rs:2438` |
| `LARP_D3D12_GBV` | off | GPU-based validation, with the debug layer | `host.rs:2449` |
| `LARP_D3D12_DRED` | see `dred_hw_on` (defined elsewhere) **(unsure of default)** | DRED breadcrumbs and page faults | `host.rs:2466` |
| `VKD3D_CONFIG` | unset | `fault`/`breadcrumbs*` make `fail` wait 6 s for vkd3d-proton's report | `host.rs:2018` |
| `LARP_HOST_FLOAT` | read in larp-shader | Logged here for NVIDIA | `host.rs:2561-2566` |
| `LARP_KILLS_GO_ON` | read in larp-shader | Warned about on non-AMD | `host.rs:2581-2593` |
| Feature level / shader model | 12.0 / 6.6 | Minimum host requirements | `host.rs:2291-2298` |

## Log messages
- `host device: selected hardware adapter` (info): name, vendor, device id, VRAM MiB.
- `host device: skipping unsupported adapter` (warn): an adapter failed the checks (often the integrated GPU, harmless).
- `host device: D3D12CreateDevice failed` / `shader model query failed` / `enhanced barriers query failed` (warn).
- `host device: no D3D12 device; command lists will not run` (error), and user-facing: `VODKA could not initialize Direct3D 12 (0x...)`, `VODKA requires Direct3D 12 enhanced barriers (0x887A0004).` (update the GPU driver), `The D3D12 SDK version configuration of the host exe is invalid. (0x887E0003)`.
- `host device: wave lanes` (info): min/max wave size (32/32 on NVIDIA).
- `host device: D3D12 device made` (info).
- `NVIDIA float forms enabled (LARP_HOST_FLOAT: ...)`, `host device: AMD card, its workarounds are on`, `LARP_KILLS_GO_ON: not applied ...`.
- `D3D12 debug layer: not available`, `D3D12 debug layer: GPU-based validation on`.
- `device-removed data (DRED) on ...` / `... this D3D12 gave no settings` / `... not available`.
- `device removal: ...` and `device removal: the process ends in 6 s, after vkd3d-proton's fault report` (error).
- The card clock line: `the card's clock per frame: nothing of ours queued X ms (the card about Y% busy by this count), ...` (debug). **Search this when you want to know whether a frame was GPU- or CPU-limited.**
- `presents sent ahead: N since the last line; earlier presents the card had not finished at each: ...` (debug).

## Performance
- Card clock: 4 extra threads, each mostly asleep on a fence event; one mutex shared by all four plus the senders. Wake-ups are per signal, so a few dozen per frame. Negligible on 12 threads, but it is a lock on the send path **(unsure how contended; the sender side is in another range)**.
- `fail` sleeps 6 s only on Proton with fault reporting on.
- Start-up feature checks create a throwaway closed command list (`enhanced_barriers`) per adapter. Trivial.
- `disable_thread_power_throttling` matters mostly on laptops; harmless on the owner's desktop.

## Risks, bugs and oddities
- The first device failure is cached forever (`host.rs:2127`); a transient failure (driver reset during start) needs a restart. Intentional. Low.
- `prefer_discrete` takes the first discrete GPU in Windows' high-performance order; on a system with two discrete GPUs it does not compare them. Low.
- `card_clock_line` "busy %" counts only time something of *ours* is queued; work the GPU does for other apps or the driver is not counted. Medium confidence it can overstate idleness when the desktop compositor is busy.
- `private_resident` hand-defines a Windows structure layout (`host.rs:1803-1813`); if wrong it returns garbage only in the log. Low.
- Hitch buckets are global atomics added from several threads; they are reset elsewhere. Fine.

## How it could be improved
1. **[low-end]** Surface the card clock's "busy %" in the on-screen overlay so the owner can see at a glance whether a setting change moved the GPU or the CPU bottleneck. Impact medium, effort small.
2. **[stutter]** Log once at start whether enhanced barriers, Shader Model and the NVIDIA driver version are new enough, and warn on known-bad driver versions for the RTX 20 series. Impact low, effort small.
3. **[stability]** Let a non-fatal device-creation failure be retried once after a short wait (driver resets after a GPU crash are common). Impact low, effort small.
4. **[low-end]** Use the wave-lane query to also record whether the card is Turing (RTX 20) so later code can pick cheaper paths for it (e.g. no frame generation by default, since the owner saw heavy smearing at their frame rate). Impact medium, effort small.
5. **[maintainability]** The card clock and presents-ahead stats could live in their own module; they are diagnostics inside the device file. Impact low, effort small.

## Related
- [[larp-gpu - host (core state, copy queue and object lifetimes)]]
- [[larp-gpu - host (presenting, frame meter and hitches)]]
- [[larp-gpu - streamline]], [[larp-gpu - queues]], [[larp-gpu - stall]]
