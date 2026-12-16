---
crate: larp-hle
files:
  - crates/larp-hle/src/modules/gameinput/sdl.rs (693 lines)
  - crates/larp-hle/src/modules/gameinput/script.rs (344 lines)
lines: 1037
tags: [audit, audit/larp-hle, topic/input, topic/controller]
aliases: [SDL3, SDL3.dll, SDL gamepad, LARP_SDL_PATH, LARP_DS_SDL, input script, LARP_INPUT_SCRIPT, scripted input, automated input, benchmark input script, host pads]
---
# Host pad sources: SDL3 and the input script

**In one paragraph:** The hub needs "host pads", the controllers Windows knows about. `sdl.rs` reads them through **SDL3** when `SDL3.dll` is present: it sees Xbox pads like XInput does, plus generic and PlayStation pads, on a dedicated thread that checks every 1 ms. If SDL is missing or fails, the hub falls back to XInput. By default SDL is told to **leave Sony pads alone** so the native HID reader can do adaptive triggers and light bar. `script.rs` is a testing tool: `LARP_INPUT_SCRIPT` names a text file of timed button presses, sticks and triggers that are played on pad slot 0, so runs can be repeated without anybody playing.

## At a glance
| | |
|---|---|
| Job | Provide host pad state and rumble through SDL3; optionally overlay a scripted pad |
| Runs on | "gameinput: sdl" thread (1 ms tick); script steps run on the gameinput poll thread |
| Hot path? | The SDL thread wakes ~1000 times a second for the whole session |
| Depends on | `SDL3.dll` (loaded at run time), [[larp-hle - gameinput playstation (DualSense and DualShock 4 over HID)]] (`mode`), `larp_gpu::frame::current` (script frame timing) |
| Used by | [[larp-hle - gameinput (input hub, polling and readings)]] (`host()`, `script::wrap`, `crates/larp-hle/src/modules/gameinput.rs:2014-2024`) |

## How it works

### SDL3 source (`sdl.rs`)
1. `start` (`crates/larp-hle/src/modules/gameinput/sdl.rs:306-334`) spawns the SDL thread and waits up to **10 s** for it to report. Failure reasons are returned to the hub, which logs them and uses XInput.
2. `Api::load` (`:178-204`): `SDL3.dll` from `LARP_SDL_PATH`'s folder or beside the exe; binds 18 functions.
3. `sdl()` (`:337-372`): `SDL_SetMainReady`; hints: `SDL_TIMER_RESOLUTION=0` (do not force the 1 ms system timer, which would change the game's timing), no signal handlers, **background joystick events** (read pads even when another window has focus; the keyboard path decides focus). Unless the player asked for SDL Sony support, also sets `SDL_JOYSTICK_HIDAPI_PS4/PS5=0` and ignores Sony's product ids so the HID reader owns them (`PS_TO_HID_HINTS`, `:103-128`). `SDL_Init(GAMEPAD)` only (no video), events disabled (state is polled).
4. Each tick (`Thread::tick`, `:487-494`): pump this thread's window messages (SDL's hidden message windows), `SDL_UpdateGamepads`, open/close pads (`plug`, `:497-555`: lowest free slot, a pad SDL cannot open is skipped while listed), read buttons and axes and publish changed slots into a snapshot under a mutex (`read`, `:558-585`), send rumble (`:589-625`).
5. The hub's `Sdl::pad` only reads the snapshot (never calls SDL) and counts state changes as a stand-in for XInput's packet number (`:279-302`).
6. Mapping (`BUTTONS`, `:64-80`; `Raw::state`, `:411-431`): south=A, east=B, west=X, north=Y, back=View, start=Menu, stick clicks, shoulders, d-pad, **touchpad click=View**. Guide, paddles and misc buttons are not given to the game. Raw values, no dead zone; SDL's Y is flipped so up is positive.
7. Rumble: SDL rumbles for a duration, the game expects "until changed". A speed is sent for 2 s and re-sent every 1 s while unchanged, so it ends by itself if the thread dies (`RUMBLE_HOLD_MS`, `RUMBLE_RESEND`, `:52-53`). 0,0 stops.
8. `is_playstation_name` (`:242-250`) tags pads named DualSense/DualShock/PlayStation/PS4/PS5/Sony; the hub then never reads the same pad again over HID.

### Input script (`script.rs`)
- Format (`crates/larp-hle/src/modules/gameinput/script.rs:8-23`): one step per line, `#` comments. `<when> <what>`; when = `12.5s` (since the **process** started, from `GetProcessTimes`, `:266-304`) or `f300` (frames begun). What = `press <button> [ms]` (default 150 ms), `down <button>`, `up <button>`, `stick l|r <x> <y>` (-1..1; `0 0` gives it back to the real pad), `trigger l|r <v>` (0..1; 0 gives it back). Buttons: A B X Y MENU VIEW UP DOWN LEFT RIGHT LEFT_SHOULDER RIGHT_SHOULDER LEFT_STICK RIGHT_STICK, any case.
- **One bad line refuses the whole script** (`parse`, `:156-168`).
- `Scripted::advance` (`:186-225`): releases first (so a press is seen down at least one poll), then all due steps in file order. Slot 0 is always connected while a script runs; script state is laid over any real pad there (`over`, `:228-242`).
- Steps run on the 8 ms poll, so timing resolution is one poll. Frame-based steps follow `larp_gpu::frame::current()`, so at low fps a frame-timed step happens later in wall time.

## File by file
- **`crates/larp-hle/src/modules/gameinput/sdl.rs`** (693 lines): hints, Sony hand-off policy, dynamic API binding, snapshot sharing, SDL thread (plug, read, rumble, stop), message pump. Tests: explicit Native wins over `LARP_DS_SDL`, touchpad click and Back both map to View, unmapped buttons leak no bits.
- **`crates/larp-hle/src/modules/gameinput/script.rs`** (344 lines): script grammar, parser, `Scripted` source wrapper, process start time, `wrap`. No tests in the file.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `start`, `run`, `Thread::tick` | `crates/larp-hle/src/modules/gameinput/sdl.rs:306`, `:458`, `:487` | SDL thread lifecycle |
| `prefer_hid`, `ps_pads_to_hid` | `crates/larp-hle/src/modules/gameinput/sdl.rs:114`, `:123` | Who owns Sony pads |
| `Sdl` (Source) | `crates/larp-hle/src/modules/gameinput/sdl.rs:274` | Snapshot reader for the hub |
| `wrap`, `parse`, `Scripted` | `crates/larp-hle/src/modules/gameinput/script.rs:308`, `:156`, `:171` | Input script |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `LARP_SDL_PATH` | exe folder | Folder holding SDL3.dll | `crates/larp-hle/src/modules/gameinput/sdl.rs:179` |
| `LARP_DS_SDL` | off | `1` lets SDL read Sony pads in Auto/Both (loses adaptive triggers, light bar, PS5 rumble; Native ignores it) | `crates/larp-hle/src/modules/gameinput/sdl.rs:126` |
| `LARP_INPUT_SCRIPT` | unset | Path of an input script | `crates/larp-hle/src/modules/gameinput/script.rs:309` |
| `TICK` | 1 ms | SDL thread period | `crates/larp-hle/src/modules/gameinput/sdl.rs:45` |
| `START_WAIT` | 10 s | Max wait for SDL to start | `crates/larp-hle/src/modules/gameinput/sdl.rs:47` |
| `RUMBLE_HOLD_MS` / `RUMBLE_RESEND` | 2000 ms / 1 s | Rumble keep-alive | `crates/larp-hle/src/modules/gameinput/sdl.rs:52-53` |
| `PRESS` | 150 ms | Default script press | `crates/larp-hle/src/modules/gameinput/script.rs:50` |

## Log messages
- `host pads: from SDL x.y.z (path)` (info): SDL is in use.
- `host pads: PlayStation pads left to the HID reader (...)` (info).
- `host pads: connected: <name>` with slot and `is_playstation` / `host pads: disconnected: <name>` (info).
- `host pads: SDL did not open a pad, it is left out` (warn); `host pads: SDL refused a rumble, the pad stays still` (warn, once).
- Start failures returned to the hub: `SDL3.dll not loaded from ...`, `... has no <function>`, `SDL's gamepads did not start: ...`, `did not start within 10 s`.
- `input script: played on pad slot 0, which is connected from now on` (info); `input script: refused, none is played: <error>` with line (warn); `input script: not read, none is played` (warn); `input script: frame N, T s: <step>` (debug); `input script: no process start time; seconds count from now` (warn).

## Performance
- **The SDL thread ticks every 1 ms** (`crates/larp-hle/src/modules/gameinput/sdl.rs:480-483`), and each tick also calls `SDL_GetGamepads`, which allocates and frees a list (`:214-226`, `:498`). That is about 1000 wakeups a second on one core for the whole session, while the hub only reads the snapshot every 8 ms. **(unsure)** of the exact CPU cost (likely around 1-2% of one core); it does not touch the GPU.
- Script: trivial.

## Risks, bugs and oddities
1. 1 ms tick is 8x faster than the consumer needs (see Performance). Confidence: high.
2. SDL's trigger rumble (impulse triggers) is never used (`rumble_gamepad` only, `:172`). Confidence: high.
3. `start` blocks the first `GameInputCreate` up to 10 s if SDL hangs while starting (`:319`). Confidence: medium (rare).
4. Script errors give only the first bad line. Confidence: high (by design).

## How it could be improved
1. **Tick every 2-4 ms and call `SDL_GetGamepads` only every ~250 ms or on device events** [low-end]: fewer wakeups on the 6-core CPU with no change in latency (the hub polls every 8 ms). Impact: low-medium. Effort: small.
2. **Add `SDL_RumbleGamepadTriggers`** for Xbox impulse triggers [visual]. Impact: low. Effort: small.
3. **Script: `wait-read` step** that waits for the title to read a press (useful for benchmarks at low fps). Impact: low. Effort: small.

## Related
- [[larp-hle - gameinput (input hub, polling and readings)]]
- [[larp-hle - gameinput playstation (DualSense and DualShock 4 over HID)]]
- [[larp-hle - gameinput controls reference (every key, button and hotkey)]]
