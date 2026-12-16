---
crate: larp-gpu
files:
  - crates/larp-gpu/src/frame.rs (423 lines)
  - crates/larp-gpu/src/frame/mip_limits.rs (218 lines)
lines: 641
tags: [audit, audit/larp-gpu, topic/frame-pacing, topic/fps-cap, topic/streaming, topic/pop-in]
aliases: [frame pacing, frame cap, fps cap, frame_rate setting, F10 fps cap, SetFrameIntervalX, WaitFrameEventX, frame events, frame origin, flip event, frame token, sleep then spin, SPIN_MARGIN, 40 fps, Series S 40 fps, LARP_REPLAY_UNPACED, mip limits, streaming allowance, mip streaming budget, texture streaming per frame, pop-in]
---
# Frame pacing (frame events and the FPS cap) and mip streaming limits

**In one paragraph:** On the Xbox the game does not run "as fast as possible": it asks the console for a frame interval (for example 16,667 microseconds for 60 FPS) and then waits for "frame events" (frame origin, vblank, flip) that the console raises once per interval. VODKA replaces those with a software clock in `frame.rs`: each event happens once per tick, waits sleep until the next tick and then spin the last 1.5 ms for accuracy, and the frame "token" (frame number) is handed out at each frame origin. This is also where VODKA's own FPS cap (`frame_rate` setting, live F10 change) is applied. `frame/mip_limits.rs` is a small helper for texture streaming: when frames are slower than the target interval, it lets the game's streaming thread admit proportionally more mip (texture detail level) work per frame, so detail keeps arriving at the same rate per second; it is turned off under video or system memory pressure.

## At a glance
| | |
|---|---|
| Job | Emulate the console frame clock and events; apply the FPS cap; publish a streaming-allowance multiplier |
| Runs on | The game's thread that waits for frame events (named "title: waits for frame events"); once per frame origin. `mip_limits::scale` is read by the game's streaming thread through an HLE detour |
| Hot path? | Once or twice per frame; the wait itself is the pacing |
| Depends on | `crate::host` (`tick`, hitch meter), `crate::cardmem` (video memory pressure), `crate::heaps` (low RAM), `crate::reflex`, [[larp-gpu - stall reports (stall, ticks, loopreport)]] (`stall::start`), [[larp-gpu - fences and waits (fence, framewaits, submitahead, submitzones)]] (`framewaits`), `crate::submitzones` |
| Used by | Device methods `SetFrameIntervalX`, `ScheduleFrameEventX`, `WaitFrameEventX`, statistics; the launcher/HLE for FPS cap settings (`configure_fps`, `apply_live_fps`, `restore_title_fps`) and the mip-limit detour (`enable`, `scale`) |

## How it works

### 1. The clock
`CLOCK` holds the current tick clock (start time, interval, first tick number), the configured FPS cap, a temporary "live" override and the mip sample (`crates/larp-gpu/src/frame.rs:65-88`). Ticks are absolute (start plus whole intervals) so lateness never accumulates (`crates/larp-gpu/src/frame.rs:237-240`). Before the game sets an interval the clock defaults to 60 Hz (`SIXTIETH`, `crates/larp-gpu/src/frame.rs:28`, `:221-225`).

### 2. Setting the interval
- The game calls `set_interval(length_us)` (`crates/larp-gpu/src/frame.rs:149-164`), which restarts the clock from now with `effective_interval_us` (`crates/larp-gpu/src/frame.rs:128-139`):
  - For 4 frames after a live cap change, the live interval wins, absorbing the game re-sending its old value while it commits settings (bug #219).
  - If the user configured 40 FPS and the game asks for 16,667 us (Series S profiles ask 60 Hz at boot and on display commits), it uses 25,000 us (bug #1023/#1073).
  - 0 means 60 Hz.
- `configure_fps` stores the boot setting; `apply_live_fps` (F10) and `restore_title_fps` apply a cap at once, restarting the clock (`crates/larp-gpu/src/frame.rs:90-126`).
- Event offsets and scheduling are ignored (`schedule` returns S_OK; a documented shortcut, `crates/larp-gpu/src/frame.rs:9-10`, `:192-201`). `statistics` returns zero entries (`crates/larp-gpu/src/frame.rs:321-334`).

### 3. Waiting for an event (`wait`)
`wait(kind, timeout_ms, flags, token)` (`crates/larp-gpu/src/frame.rs:241-319`):
1. Finds the next tick after now and after the last tick a wait for this event kind ended on (each event once per tick, `next_tick`, `crates/larp-gpu/src/frame.rs:219-235`).
2. A timeout shorter than one interval is a "poll"; otherwise a blocking wait. Timed by `framewaits`.
3. **If a frame took longer than a tick**, a blocking wait ends at once on the tick that passed, instead of sleeping to the next one; this saved 17 ms per frame in a slow run (`crates/larp-gpu/src/frame.rs:261-271`). This matters on the owner's PC: at 15 to 25 FPS with a 60 FPS interval, frame waits should mostly return immediately.
4. Sleeps, then **spins the last 1.5 ms** (`sleep_then_spin`, `SPIN_MARGIN`, `crates/larp-gpu/src/frame.rs:29-63`) to hit the deadline despite Windows sleep overshoot. Time waited goes to the hitch meter slot `HITCH_FRAME_WAIT` (`crates/larp-gpu/src/frame.rs:276`).
5. On a frame origin that succeeded (or timed out with `TOKEN_ON_TIMEOUT`): increments the frame counter, writes the token, marks a Tracy frame, and runs per-frame work: `host::tick()`, `cardmem::pressure_tick(frame)`, `mip_limits::frame()`, `stall::start()` (starts the stall watcher once), `reflex::submit_begin()` (Reflex marker) (`crates/larp-gpu/src/frame.rs:291-306`).

With the `replay` feature and `LARP_REPLAY_UNPACED=1`, blocking waits are skipped to measure CPU headroom (`crates/larp-gpu/src/frame.rs:171-190`).

### 4. Mip limits (`mip_limits.rs`)
The game's streaming thread admits new texture-detail (mip) work against a per-frame allowance. If frames are slow, a per-frame allowance means fewer textures stream in per second, i.e. more pop-in. This module (adapted from contribution #1296) publishes one number, a multiplier in quarters (4 = 1x) (`crates/larp-gpu/src/frame/mip_limits.rs:1-11`):
- `enable()` is called once if the HLE layer placed the opt-in eligibility detour; otherwise everything stays off (`crates/larp-gpu/src/frame/mip_limits.rs:13-16`). **(unsure which setting enables the detour; it is outside this crate's files.)**
- Each frame origin, `frame()` compares the time since the previous origin with the clock's target interval (`sample`, `crates/larp-gpu/src/frame/mip_limits.rs:32-70`). After **two slow frames in a row** it publishes quarters = elapsed / target rounded to the nearest quarter, capped at 16 (4x). It returns to 1x on any video memory pressure (`cardmem::pressure_level() > 0`) or low system RAM, a cap change, an interval of 250 ms or more (a pause), or a frame within the target.
- `scale()` returns the multiplier only when above 1x and not under pressure; `Scale::count` transforms the game's own counter so the game's unsigned comparison works as if its limit were multiplied, leaving limits of 65,536 or more (loading uses 2^20) unchanged (`crates/larp-gpu/src/frame/mip_limits.rs:72-94`).

## File by file
- **`crates/larp-gpu/src/frame.rs`** (423 lines): the clock, FPS cap application, the device methods (`set_interval`, `schedule`, `wait`, `statistics`), sleep-then-spin. Tests: the unpaced probe leaves polls alone (replay feature), sleep/spin split caps the spin at 1.5 ms, the live cap absorbs stale game requests, the 40 FPS correction applies only to 16,667 us requests, live 40 FPS survives display commits until changed (`crates/larp-gpu/src/frame.rs:336-423`).
- **`crates/larp-gpu/src/frame/mip_limits.rs`** (218 lines): the streaming allowance multiplier. Tests: steady frames and jitter stay 1x, two slow frames then track the rate until recovery or a pause, memory pressure disables scaling, an identical rewrite of the game's limit is a new base, pressure and cap changes break the slow streak, transformed counts match scaled limits at every boundary (`crates/larp-gpu/src/frame/mip_limits.rs:96-218`).

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `FrameClock`, `Clock`, `CLOCK` | `crates/larp-gpu/src/frame.rs:75`, `:65`, `:82` | Clock state |
| `configure_fps`, `apply_live_fps`, `restore_title_fps` | `crates/larp-gpu/src/frame.rs:91`, `:96`, `:102` | FPS cap entry points |
| `effective_interval_us` | `crates/larp-gpu/src/frame.rs:128` | Live override and 40 FPS correction |
| `set_interval` | `crates/larp-gpu/src/frame.rs:149` | Game sets frame interval |
| `wait` | `crates/larp-gpu/src/frame.rs:241` | Frame event wait; per-frame hooks |
| `current` | `crates/larp-gpu/src/frame.rs:204` | Frames begun |
| `sleep_then_spin` | `crates/larp-gpu/src/frame.rs:49` | Precise wait |
| `mip_limits::enable`, `frame`, `sample`, `scale`, `Scale::count` | `crates/larp-gpu/src/frame/mip_limits.rs:14`, `:32`, `:48`, `:76`, `:87` | Streaming allowance |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `frame_rate` setting / F10 live cap | game's own | FPS cap applied through `configure_fps` / `apply_live_fps` (the settings key is read outside this crate) | `crates/larp-gpu/src/frame.rs:91-104` |
| `LARP_REPLAY_UNPACED` | off | `1` (replay builds): skip blocking frame waits | `crates/larp-gpu/src/frame.rs:184` |
| `SPIN_MARGIN` | 1.5 ms | Spin at the end of each frame wait | `crates/larp-gpu/src/frame.rs:32` |
| Live override window | 4 frames | Absorbs stale interval requests | `crates/larp-gpu/src/frame.rs:117` |
| Mip quarters | 4 (1x) to 16 (4x) | Streaming allowance multiplier | `crates/larp-gpu/src/frame/mip_limits.rs:8`, `:64` |
| Mip pause cut-off | 250 ms | Longer gaps reset to 1x | `crates/larp-gpu/src/frame/mip_limits.rs:57` |

## Log messages
- `frame interval: asked by the title` (info, with `interval` and `asked_us`).
- `frame interval: applied live frame_rate setting` (info, with `fps`).
- `CPU diagnostic: bypassing blocking frame-event waits, title simulation unchanged` (warn, replay builds).
- `frame wait: returned` (trace, diagnostics builds).

## Performance
- **Spinning:** up to 1.5 ms of busy CPU per blocking frame wait on the game's waiting thread (`crates/larp-gpu/src/frame.rs:60-62`). At a 60 FPS cap that is up to 9% of one core; on a 6-core CPU it competes with render workers and `larp-list` translators. On the owner's GPU-limited PC (15 to 25 FPS under a 60 Hz interval) the wait usually returns at once, so the spin rarely happens; it matters when a cap is actually reached (menus, or a 30 FPS cap).
- Per-frame work in `wait` is small (`host::tick` and `cardmem::pressure_tick` are outside this note).
- `mip_limits` takes the `CLOCK` mutex once per frame.

## Risks, bugs and oddities
1. **Mip scaling is disabled under video memory pressure** (`crates/larp-gpu/src/frame/mip_limits.rs:24-30`, `:57`, `:78`). With video memory about 96% full on an 8 GB RTX 2070, pressure is likely active, so at 15 to 25 FPS the per-second streaming rate drops to a fraction of what the game expects at 60 FPS: a likely contributor to **pop-in while driving**. This is a deliberate trade-off (more streaming would overflow memory). Confidence: medium (depends on what `cardmem::pressure_level` reports on that PC).
2. **The streaming allowance is tied to the target interval, not to 60 FPS:** with a 30 FPS cap and 25 FPS actual, scaling is small. Confidence: high.
3. Event offsets ignored (documented shortcut, `crates/larp-gpu/src/frame.rs:9-10`). Low.
4. Spinning instead of a high-resolution waitable timer (`CREATE_WAITABLE_TIMER_HIGH_RESOLUTION`) wastes CPU. Confidence: high, impact low to medium.

## How it could be improved
1. **Use a high-resolution waitable timer** for the final part of the frame wait and shrink the spin to about 0.2 ms. **[low-end] [stutter]** Impact low to medium (CPU freed for the game on 6 cores at capped frame rates), effort small.
2. **Graduated mip scaling under pressure:** instead of 1x whenever memory pressure is above 0, allow e.g. 2x at mild pressure and 1x only at high pressure, or prioritise near-camera mips. **[pop-in] [low-end]** Impact medium, effort medium.
3. **Log the mip multiplier and pressure level in the frame line** so pop-in can be correlated with them. **[pop-in] [maintainability]** Impact low, effort small.
4. **Pace to presentation (flip) rather than a free-running clock** when the GPU is the limit, to reduce input latency and uneven frames. **[stutter]** Impact unknown, effort large.

## Related
- [[larp-gpu - fences and waits (fence, framewaits, submitahead, submitzones)]]
- [[larp-gpu - stall reports (stall, ticks, loopreport)]]
- [[larp-gpu - queue and queues (command queues, submission routing)]]
- [[larp-gpu - host (submission, flights and the relay)]]
