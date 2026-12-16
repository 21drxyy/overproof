---
crate: larp-gpu
files:
  - crates/larp-gpu/src/host.rs lines 17008-18916 (of 19951)
lines: 1909
tags: [audit, audit/larp-gpu, topic/window, topic/display-mode, topic/gpu-memory, topic/vram, topic/gpu-crash]
aliases: [video_memory, VRAM budget, video memory budget, card memory budget, log_video_memory, adapter_memory, shared_buffer, shared_scratch, card_mapped_buffer, GPU upload heap, ReBAR, Resizable BAR, uav_buffer, owned_title_buffer, uav_buffer_in_heap, uav_buffer_in_mapped_heap, LARP_HEAP_DIRECT, transition, order_uav_inputs, uav_barrier_for, scoped UAV barriers, DRED_OFF, op_text, in_flight, borderless fullscreen, windowed, Alt+Enter, ask_display_mode, display_mode_status, LARP_DISPLAY_MODE, LARP_BORDERLESS_EXACT, LARP_BORDERLESS_COMPOSED, LARP_BORDERLESS_STRETCH, letterbox, backdrop, fit_aspect, topmost, DPI, larp-window, TwinSync, TwinSyncTracker, LARP_TWIN_VERSIONING, LARP_SHADOW_PAD_ELIDE, opt_flag, PreludeWork, queue_prelude, queue_barriers, can_fold_here, plan_group_actions, GroupAction, shadow_sets_disjoint]
---
# Video memory, host buffer kinds, crash-report helpers, the window and borderless mode

**In one paragraph:** This part of `host.rs` collects several smaller features. (1) **Video memory**: asking Windows how much of the card's memory this process may use (its "budget") and how much it uses, which matters a lot on the owner's 8 GB card running at about 96%. (2) The different **kinds of GPU buffers** Overproof makes (system RAM the GPU can see, card memory the CPU can write through Resizable BAR, plain card memory, buffers placed in a heap). (3) Helpers that turn GPU crash breadcrumbs into readable text. (4) The **window**: Overproof's own window when the game has none, **borderless fullscreen** (the default), letterboxing with a black backdrop, Alt+Enter, keeping the game on top. (5) Small helpers for depth-twin sync tracking and for grouping maintenance work in a submission, with their tests.

## At a glance
| | |
|---|---|
| Job | VRAM budget queries and logs; buffer creation in various memory types; barrier helpers; DRED text helpers; window creation, message handling, borderless/windowed switching and fitting; twin sync tracking; prelude/group planning helpers |
| Runs on | Buffers: any thread that needs one. Window: `larp-window` thread (own window) or the game's window thread (messages forwarded by `larp-hle`). Video memory queries: frame meter and memory lines |
| Hot path? | Mostly no. `transition`, `order_uav_inputs`, `work_after_command` are called often but are tiny |
| Depends on | [[larp-gpu - hostmem]], [[larp-gpu - heaps]], [[larp-gpu - heapfeed]], [[larp-gpu - poolheap]], [[larp-gpu - barriers]], [[larp-hle - gameinput]] (window input), [[larp-hle - lifecycle]] |
| Used by | Most of larp-gpu for buffers; [[larp-gpu - host (presenting, frame meter and hitches)]]; the in-game settings menu (`ask_display_mode`, `display_mode_status`) |

## How it works

### Video memory (`video_memory`, `video_memory_groups`, `log_video_memory`, `adapter_memory`)
- `video_memory()` (`host.rs:17013-17048`): `QueryVideoMemoryInfo` for local (card) and non-local (shared system RAM) memory; returns budget and usage. If the **budget moves by 256 MB or more** since the last look, logs it with the frame number and the previous usage (the comment: in seven runs the budget fell from 11,242 MB to about 10,300 MB at the first world frame). When usage exceeds the budget, Windows starts moving memory to system RAM over PCIe, which is a big slowdown.
- `video_memory_groups()` / `log_video_memory(when)` (`host.rs:17071-17109`): budget, usage, available for reservation, reserved, for both groups. Logged around swap chain creation and resizes.
- `adapter_memory()` (`host.rs:17060-17065`): the card's physical memory (8 GB on an RTX 2070); unlike the budget it does not move with other apps or `--card-budget`.
- `is_amd()` (`host.rs:17053-17055`).

### Buffer kinds
| Function | Memory | Used for |
|---|---|---|
| `shared_buffer` (`host.rs:17140-17195`) | System RAM, CPU write-back cached, GPU-visible, UAV (custom heap L0) | Host copies of game memory that shaders write; read-back of compare results |
| `shared_scratch` (`host.rs:17119-17135`) | Same, from the layer's own heaps, not zeroed | Takers that write every byte first |
| `card_mapped_buffer` / `_as` (`host.rs:17201-17268`) | Card memory the CPU maps write-combined (`D3D12_HEAP_TYPE_GPU_UPLOAD`) | Scratch and constants, only if `D3D12_OPTIONS16.GPUUploadHeapSupported` (Resizable BAR + Windows 11 24H2 or newer) |
| `uav_buffer` (`host.rs:17274-17318`) | Card memory, UAV | Indirect arguments, constants slabs, hashes |
| `owned_title_buffer` (`host.rs:17324-17375`) | Card memory with enhanced-barrier initial layout, committed or placed | Game buffers owned by the GPU |
| `owned_title_buffer_reserved` (`host.rs:17379-17401`) | Reserved (tiled) | Alias pool (larpcity/larp#5693) |
| `uav_buffer_in_heap` (`host.rs:17411-17438`) | A buffer covering its own heap, so other buffers can alias it | Fed heap |
| `uav_buffer_in_mapped_heap` (`host.rs:17447-17486`) | Same but in a GPU upload heap, mapped write-only | `LARP_HEAP_DIRECT=1`: CPU writes the heap in place with no copy (LarpCity #5707) |
| `uav_buffer_from` (`host.rs:17492-17518`) | Placed in a heap at an offset | Aliases |

Each logs a warning on failure (usually out of memory) and counts in `MADE` and `crate::hostmem`.

The RTX 2070 supports Resizable BAR only with a compatible motherboard/BIOS and driver; whether the owner's system exposes GPU upload heaps decides whether scratch and constants go to card memory **(unsure for this PC; check the log line about GPU upload heaps)**.

### Crash-report text helpers
`last_notes` (`host.rs:17524-17533`), `fault_in` (`host.rs:17537-17546`), `in_flight` (`host.rs:17553-17583`: commands between the barriers around the one that stopped, since work between barriers overlaps; starts 4 before the stop), `DRED_OFF` (`host.rs:17588`: "no GPU diagnostics requested. Enable GPU crash details in Settings > Advanced to collect DRED data."), `op_text` (`host.rs:17592-17638`), `allocation_kind` (`host.rs:17642-17659`).

### Barrier helpers
- `transition` (`host.rs:17661-17679`): a legacy whole-resource transition barrier.
- `order_uav_inputs` / `scoped_inputs` / `uav_barrier_for` (`host.rs:17684-17733`): with scoped barriers on, issue one UAV barrier per distinct resource (up to 8) instead of a global "all UAVs" barrier that drains the whole GPU; falls back to the global one for more. Adapted from the "Whiskey" project.

### Window input hook
`WindowInput`, `on_window_input`, `window_input` (`host.rs:17738-17751`): `larp-hle`'s gameinput handles mouse/keyboard messages.

### Overproof's own window (`window`, `window_proc`, `make_window`, `pump`)
`host.rs:17754-17793`, `host.rs:18380-18427`: if the game made no window, a `larp-window` thread creates a "larp" window of the picture's size and runs a message loop. Its procedure ends the run on close, handles Alt+Enter and display-mode messages, then forwards input.

### Display mode and borderless fullscreen
- `WM_APP_BORDERLESS` (`host.rs:17797`), `DISPLAY_ASKED` (`host.rs:17801`).
- `startup_borderless(asked, env)` (`host.rs:17808-17817`): **borderless by default**; windowed only if settings asked or `LARP_DISPLAY_MODE` is `windowed`/`window`/`0`.
- `ask_display_mode(borderless)` (`host.rs:17823-17838`): from the settings menu; remembered before the window exists, else posted to the window thread. `display_mode_status()` (`host.rs:17841-17850`).
- `alt_enter(...)` (`host.rs:17860-17996`): runs first for every message of the shown window. Flags a DXGI-fullscreen check on activate/size; handles the display-mode and refit messages; while borderless, keeps the window topmost only when active, shows/hides the black backdrop on activate/minimize/restore, refits after display or DPI changes or a move to another monitor; Alt+Enter (not repeats) toggles borderless.
- `Windowed` (`host.rs:17999-18015`): the saved style, placement, topmost/letterbox state and monitor.
- `fit_aspect` (`host.rs:18029-18048`): fits the swap chain's aspect into the monitor; bars of at most 1% are dropped (stretch instead).
- Backdrop window (`backdrop`, `hide_backdrop`, `post_refit`, `backdrop_proc`, `ensure_backdrop`, `host.rs:18051-18125`): a black, non-activating popup behind a letterboxed game; clicking it activates the game.
- `Borderless::stays_short` (`host.rs:18130-18152`): with `LARP_BORDERLESS_COMPOSED`, the window is 1 pixel short of the monitor to keep Windows' compositor in "Composed Flip" (never under Wine; `LARP_BORDERLESS_EXACT` forces full cover).
- `PerMonitorDpiAwareness` (`host.rs:18157-18182`): temporarily per-monitor DPI aware so 125%/150% Windows scaling uses real pixels.
- `switch_borderless` (`host.rs:18186-18238`): toggles; removes frame and edge styles, fits, or restores the saved placement.
- `refit_borderless` / `fit_borderless` / `Fit` (`host.rs:18243-18378`): place the window (only made topmost if it is the foreground window, so starting the game in the background does not cover other apps), letterbox with backdrop, log the result. `LARP_BORDERLESS_STRETCH` or Wine: always cover the whole monitor.

### Submission helpers and twin sync (used by `submit` and `HostList`)
- `CardFill`, `PreludeWork` (`host.rs:18430-18436`).
- `can_fold_here`, `can_append_prelude`, `share_trailing_prelude` (`host.rs:18440-18457`): when a barrier-only list can be folded and when maintenance can be appended to an open game list.
- `work_after_command` (`host.rs:18460-18462`).
- `TwinSync` (`host.rs:18465-18545`): a proof that a (depth, twin) pair is equal over a box of mips x slices; `covers`, `extend` (grow by one adjacent strip only), `is_whole`. `TwinSyncTracker` (`host.rs:18571-18622`): up to 8 pairs per list.
- `opt_flag` (`host.rs:18548-18552`): default-on flags (`off/0/false` disables). `twin_versioning()` (`LARP_TWIN_VERSIONING`, `host.rs:18557-18560`): the comment says it avoids redundant 4K depth/twin copies. `shadow_pad_elide()` (`LARP_SHADOW_PAD_ELIDE`, `host.rs:18563-18566`).
- `plane_range` (`host.rs:18624-18649`), `queue_barriers` (drops repeated full waits) / `ends_in_full_wait` / `queue_prelude` (`host.rs:18651-18689`), `new_tail_list_if_needed` (`host.rs:18692-18694`), `GroupAction` / `plan_group_actions` (`host.rs:18698-18723`: skips redundant fence signals when skipped no-op lists collapse boundaries), `shadow_sets_disjoint` (`host.rs:18905-18915`).

## File by file
- **`host.rs` lines 17008-18916**: everything above, plus `mod group_plan_tests` (`host.rs:18725-18900`): barrier folding needs shared work in the same fence group; `held_lately` keeps two colliding copies; scoped UAV inputs deduplicate or fall back as a unit; fenced/repeated/timed lists cannot take following maintenance; a trailing prelude can take copy-backs only without an open title tail; twin copies cover only contained subresources of the same pair; only read-only commands keep a twin sync; the compare uses an existing tail; folded barriers run after their own fills; a folded global wait shares a repeated wait only when adjacent; prelude wait order is preserved; skipped no-op lists collapse duplicate write marks.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `video_memory`, `log_video_memory` | `host.rs:17013`, `host.rs:17091` | VRAM budget/usage |
| `shared_buffer`, `card_mapped_buffer_as`, `uav_buffer` | `host.rs:17140`, `host.rs:17223`, `host.rs:17274` | Buffer creation by memory kind |
| `uav_buffer_in_mapped_heap` | `host.rs:17447` | Directly CPU-written card heap |
| `transition`, `order_uav_inputs` | `host.rs:17661`, `host.rs:17701` | Barrier helpers |
| `in_flight`, `op_text`, `DRED_OFF` | `host.rs:17553`, `host.rs:17592`, `host.rs:17588` | Crash text |
| `window`, `window_proc` | `host.rs:17754`, `host.rs:17773` | Own window |
| `startup_borderless`, `ask_display_mode`, `alt_enter` | `host.rs:17808`, `host.rs:17823`, `host.rs:17860` | Display mode |
| `fit_aspect`, `fit_borderless`, `switch_borderless` | `host.rs:18029`, `host.rs:18273`, `host.rs:18186` | Borderless placement |
| `TwinSync`, `TwinSyncTracker` | `host.rs:18465`, `host.rs:18571` | Depth/twin equality proofs |
| `plan_group_actions` | `host.rs:18710` | Fence signal planning |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `LARP_DISPLAY_MODE` | borderless | `windowed`/`window`/`0`: start windowed | `host.rs:17812` (via `startup_borderless`) |
| `LARP_BORDERLESS_COMPOSED` | off | Window 1 px short of the monitor (Composed Flip) | `host.rs:18293` |
| `LARP_BORDERLESS_EXACT` | off | Always cover the whole monitor | `host.rs:18296` |
| `LARP_BORDERLESS_STRETCH` | off | Stretch instead of letterbox | `host.rs:18308` |
| `LARP_TWIN_VERSIONING` | on | Track up to 8 synced depth/twin pairs; avoid redundant copies | `host.rs:18559` |
| `LARP_SHADOW_PAD_ELIDE` | on | Empty padded SRVs use the shared zero buffer | `host.rs:18565` |
| `LARP_PLANE_RANGES`, `LARP_TWIN_STRIPS` | on (via `opt_flag`) | Partial stencil twin copies; strip extension | `opt_flag` at `host.rs:13332`, `host.rs:13362` |
| `LARP_HEAP_DIRECT` | (read in heapfeed) | Fed heap written in place in a GPU upload heap | `host.rs:17442` |
| Settings menu "GPU crash details" | off | Turns on DRED (mentioned in `DRED_OFF`) | `host.rs:17588` |
| Budget change log threshold | 256 MB | Log when VRAM budget moves | `host.rs:17035` |
| `TwinSyncTracker::CAP` | 8 | Pairs tracked per list | `host.rs:18576` |

Note: `opt_flag` makes `LARP_PLANE_RANGES` and `LARP_TWIN_STRIPS` **default on** (`host.rs:18548-18552`), even though their call sites read like opt-ins.

## Log messages
- `card memory: the system changed its budget from X MB to Y MB (frame N); ...` (debug). **Search this if VRAM is near full.**
- `video memory as the system counts it, <when>: the card's own: budget X MB, in use Y MB, ...` (debug).
- `host buffers: no shared buffer` / `no buffer in the card's memory that the CPU maps` / `no unordered-access buffer` / `no GPU-owned title buffer` / `no reserved GPU-owned title buffer` / `no heap in the card's memory ...` / `no unordered-access buffer placed in its heap` (warn): allocation failed, typically video memory exhausted.
- `display mode: borderless fullscreen active` (info, with position, size, letterboxed, topmost, foreground), `display mode: window restored to windowed`, `display mode: the window's place or its monitor is not known; staying windowed` (warn).

## Performance
- `shared_buffer` memory is system RAM read by the GPU over PCIe; fine for copies the CPU must read back, slow if shaders read it a lot.
- Card-mapped (GPU upload heap) buffers avoid PCIe reads by the GPU but CPU reads of them are very slow (write-combined); the frame meter warns "each megabyte costs some tens of milliseconds".
- Scoped UAV barriers avoid full GPU drains, which matters on a GPU-limited card.
- Borderless fullscreen with flip-model presentation lets Windows use Independent Flip (no compositor copy) when the window covers the monitor exactly; letterboxing or `LARP_BORDERLESS_COMPOSED` forces composition, adding a little latency and GPU work.

## Risks, bugs and oddities
- `opt_flag` default-on for `LARP_PLANE_RANGES`/`LARP_TWIN_STRIPS` contradicts the impression at the call sites (`static PARTIAL ... opt_flag("LARP_PLANE_RANGES")`). Medium confidence this is intended; worth confirming.
- `video_memory` only logs budget changes; nothing here reacts to being over budget. Medium impact on the owner's 96%-full card.
- Letterboxing makes the window topmost while active; a crash while topmost could leave a black backdrop on top **(unsure; backdrop is owned by the window thread and dies with the process)**.

## How it could be improved
1. **[low-end] [pop-in] [stutter]** Turn the budget query into a policy: when usage is over ~90% of `Budget`, shrink spare pools (scratch 64 MiB, constants 32 MiB, in-flight fetch 64 MiB), lower `LATE_MOST`, trim idle shadows sooner, and lower mip residency of distant textures. On an 8 GB card at 96%, avoiding Windows' demotion to system RAM is one of the biggest smoothness wins. Impact high, effort medium.
2. **[low-end]** Log once at start whether GPU upload heaps (Resizable BAR) are available and what that changes. Impact low (visibility), effort small.
3. **[visual]** Offer exact-fit borderless by default on 1080p monitors when the game renders at a different aspect only by rounding (already handled by the 1% rule). Fine as is.
4. **[maintainability]** Move window/borderless code (about 700 lines) into its own module; it has nothing to do with submissions. Impact low, effort small.

## Related
- [[larp-gpu - host (presenting, frame meter and hitches)]]
- [[larp-gpu - host (HostList recording methods)]]
- [[larp-gpu - hostmem]], [[larp-gpu - heaps]], [[larp-gpu - heapfeed]]
