---
crate: larp-gpu
files:
  - crates/larp-gpu/src/framewarp.rs (2467 lines)
  - crates/larp-gpu/src/framewarp/camera_tests.rs (655 lines)
lines: 3122
tags: [audit, audit/larp-gpu, topic/latency, topic/frame-warp, topic/nvidia]
aliases: [Frame Warp, Reflex 2, Reflex 2 Frame Warp, latewarp, nvngx_latewarp.dll, NGX feature 15, frame_warp, frame_warp_reach, LARP_FRAME_WARP_MAX_DEG, LARP_FRAME_WARP_WITH_FG, LARP_FRAME_WARP_FG_FIELD, LARP_FRAME_WARP_EDGE_PAD, LARP_FRAME_WARP_ORBIT, LARP_FRAME_WARP_PITCH, LARP_FRAME_WARP_INPUT_DELAY_MS, LARP_FRAME_WARP_TRACE, LARP_LATEWARP_PATH, mouse calibration, stick prediction, warp reach]
---
# Reflex 2 Frame Warp (experimental late camera warp)

**In one paragraph:** Frame Warp takes the finished 3D picture just before it is shown and rotates it a little toward where your mouse or stick has turned the camera since the game read your input. The picture then answers your aim sooner, which lowers felt latency, especially at low frame rates. It uses NVIDIA's `nvngx_latewarp.dll` (NGX feature 15, "Reflex 2"). The layer has to guess how far the camera *would* have turned, so most of this file is a predictor: it learns how many radians one mouse count turns the camera, follows the game's own stick-turn speed, and limits the warp to a small angle ("reach", 1.9 degrees by default) so edges do not smear. The HUD is never warped. It is off by default.

## At a glance
| | |
|---|---|
| Job | Predict the camera turn since input was read, and warp the HUD-less picture by it with NGX Latewarp |
| Runs on | Raw-input thread (mouse counts), game input thread (stick polls), recording thread (`snapshot_consumed`), present thread (`record_warp`) |
| Hot path? | Yes when on: a mutex (`POSE`) per mouse event and per stick poll; one NGX evaluate per present |
| Depends on | [[larp-gpu - dlssfg (frame generation and pacing)]] (`View`, inputs), [[larp-gpu - dlss]] (NGX loader, `Map`, lock), [[larp-gpu - framewarp field and margin]], [[larp-gpu - barriers]] |
| Used by | `host.rs` direct path (`crates/larp-gpu/src/host.rs:16466-16482`), `dlssfg::streamline_frame` under DLSS-G (`crates/larp-gpu/src/dlssfg.rs:2097-2146`), `larp-hle` mouselook/gameinput/firstperson (input feeds), settings |

## How it works

### Switches
- `frame_warp` setting on/off (`set_mode`, `crates/larp-gpu/src/framewarp.rs:303-319`); `Mode::parse` accepts many aliases (`crates/larp-gpu/src/framewarp.rs:56-63`). Off = zero work (`active`, `crates/larp-gpu/src/framewarp.rs:330-332`).
- `frame_warp_reach` / `LARP_FRAME_WARP_MAX_DEG`: max warp in degrees, 0.5..15, default 1.9; env wins (`resolve_reach`, `crates/larp-gpu/src/framewarp.rs:134-139`). Under 2.0 degrees NGX uses its clean single-pass gather kernel (`crates/larp-gpu/src/framewarp.rs:116-117`, `:1575-1577`).
- Env tunables read once (`camera_tuning`, `crates/larp-gpu/src/framewarp.rs:268-300`): `LARP_FRAME_WARP_TRACE`, `_WITH_FG`, `_MAX_DEG`, `_INPUT_DELAY_MS` (0..50), `_ORBIT` and `_PITCH` (0..1, default 0), plus `_FG_FIELD` (`crates/larp-gpu/src/framewarp.rs:379-382`) and `_EDGE_PAD` (`crates/larp-gpu/src/framewarp.rs:387-401`).

### Input tracking
- Mouse: every raw `WM_INPUT` count is accumulated with a timestamp into a 512-entry history (`record_mouse_counts`, `crates/larp-gpu/src/framewarp.rs:513-520`; `push_mouse`, `:800-806`). When the game reads input, `mark_input_consumed` stores the consumed total and the game's look scale (`crates/larp-gpu/src/framewarp.rs:522-528`).
- Stick: each poll integrates the previous stick position over time after a 0.12 radial deadzone and a gentle curve (`stick_curve`, `crates/larp-gpu/src/framewarp.rs:576-588`; `integrate_stick`, `:816-835`). Gaps over 50 ms, a look lock or a generation change start a new "epoch" so an old direction is never carried across a pause.
- Locks: cutscene/minigame look block and the F10 menu stop tracking and bump `GENERATION` (`crates/larp-gpu/src/framewarp.rs:540-554`). First person and vehicle flags change the prediction profile.
- At the upscaler dispatch `dlssfg` snapshots the consumed totals beside the camera (`snapshot_consumed`, `crates/larp-gpu/src/framewarp.rs:496-508`; `crates/larp-gpu/src/dlssfg.rs:779`).

### Prediction (`PoseTracker::predict`, `crates/larp-gpu/src/framewarp.rs:932-1126`)
1. Compare this frame's camera to the previous one (`observed_camera_delta`, `crates/larp-gpu/src/framewarp.rs:1290-1301`). **Reset** (predict nothing, forget everything) on: reset flag, incompatible input generation, frame gap 0 or over **120 ms**, a turn over 0.61 rad, a jump over 6 units, an fov change over 0.12, or a roll (`crates/larp-gpu/src/framewarp.rs:939-945`).
2. Learn mouse scale with a median-window calibrator with a trust gate (ported from chasmlol) (`AxisCalibrator`, `crates/larp-gpu/src/framewarp.rs:592-722`): 15-sample window, needs 8; trust +1 on a good match, -3 on a miss; weight eases in (35%/frame) and out (50%/frame). The game's reported look scale seeds it (`observe_mouse`, `crates/larp-gpu/src/framewarp.rs:648-658`).
3. Follow the game camera's own turn rate, smoothed more for slow pans; snap on reversals; suppress the old direction when the stick reverses while the camera still coasts (`crates/larp-gpu/src/framewarp.rs:958-1023`).
4. Optionally learn an orbit radius (third person camera pivots around the character) (`Orbit`, `crates/larp-gpu/src/framewarp.rs:1181-1213`). Used only if `LARP_FRAME_WARP_ORBIT` > 0; default pure rotation.
5. Use a newer validated camera if the render thread already has one (`crates/larp-gpu/src/framewarp.rs:1028-1037`).
6. Turn still to come = mouse counts not yet consumed times the learned scale (big moves) blended with the mouse's rate over a normalised time (slow pans) (`mouse_rate`, `crates/larp-gpu/src/framewarp.rs:860-898`; blend `:1075-1086`), or for the stick the camera rate scaled by how the stick is held now vs its mean (`stick_rate`, `crates/larp-gpu/src/framewarp.rs:905-923`). Leads slower than 1 deg/s are faded out (`slow_fade`, `crates/larp-gpu/src/framewarp.rs:1163-1166`).
7. **Limit** (`crates/larp-gpu/src/framewarp.rs:1098-1115`): `limit = reach x profile x budget x zoom`. Profile 1.0 first person, 0.68 third person on foot, 0.36 vehicle. Budget eases toward `0.0167 / frame seconds` clamped 0.45..1, so **at 15 to 20 fps the budget is 0.45**: in third person on foot the warp is at most about 1.9 x 0.68 x 0.45 = 0.58 degrees. Zoom shrinks it when the fov narrows. Soft-knee radial clamp (`soft_clamp`, `crates/larp-gpu/src/framewarp.rs:1273-1287`), then the correction moves toward the goal with a short time constant (6/13/22 ms).
8. "Calibrating mouse" is reported while the mouse moved but its scale is not trusted (`crates/larp-gpu/src/framewarp.rs:1118-1123`).

### Warping (`record_warp`, `crates/larp-gpu/src/framewarp.rs:1956-2118`)
1. Under DLSS-G it needs `LARP_FRAME_WARP_WITH_FG` (default on) (`crates/larp-gpu/src/framewarp.rs:1969-1973`). Under FSR/XeSS FG it is blocked (`crates/larp-gpu/src/dlssfg.rs:1617-1620`, `crates/larp-gpu/src/framewarp.rs:231-233`).
2. Predict; skip if under 0.02 degrees (`crates/larp-gpu/src/framewarp.rs:2007-2009`).
3. Build the target camera rotated by yaw (around world Z) and pitch, pitch kept within 1.48 rad, any orbit shift capped at 5 cm (`orbit_view`, `crates/larp-gpu/src/framewarp.rs:1309-1357`).
4. Output texture at window size (`ensure_output`, `crates/larp-gpu/src/framewarp.rs:1827-1872`); GPU timestamp every 8th frame (`GpuTimer`, `crates/larp-gpu/src/framewarp.rs:1678-1780`, `:2033`).
5. If the edge pad is on (default 96 px) the mirrored-margin path runs and owns this frame; else the plain NGX evaluate (`evaluate_with_fallback`, `crates/larp-gpu/src/framewarp.rs:1923-1948`, `:2051-2077`). See [[larp-gpu - framewarp field and margin]].
6. NGX evaluate (`NgxLatewarpState::evaluate`, `crates/larp-gpu/src/framewarp.rs:1517-1658`): creates feature 15 at the output size, passes four camera matrices (target and rendered world-to-view and view-to-clip) with `MatrixBuffer` null to select the gather kernel, HUD-less colour, depth, output, sub-rectangles, depth inverted. Any failure latches `NGX_FAILED` for the session.
7. The caller copies the warped output into the back buffer, then the HUD and panel are drawn unwarped on top (`crates/larp-gpu/src/host.rs:16462-16482`). Under DLSS-G the warped picture also becomes DLSS-G's HUD-less input and, with the field on, a distortion field tells DLSS-G how the picture moved.

### Finding the DLL (`latewarp_dll`, `crates/larp-gpu/src/framewarp.rs:1379-1412`)
`LARP_LATEWARP_PATH`, `LARP_DLSS_PATH`, `LARP_STREAMLINE_DIR`, the exe folder, `dlss\`, `streamline\`, then a 4-level search under `C:\ProgramData\NVIDIA\NGX\models\latewarp`.

### Status (F9/F10)
`WarpState` (`crates/larp-gpu/src/framewarp.rs:155-172`): Ready, Active, MissingDll, NgxFailed, BlockedByFg, FieldRefused, Stretched, CalibratingMouse. Status texts at `crates/larp-gpu/src/framewarp.rs:427-445`.

## File by file
**`crates/larp-gpu/src/framewarp.rs`** (2467 lines): modes and tunables (1-457), input tracking and calibrator (459-722), the predictor (724-1229), camera geometry (1231-1368), DLL discovery and NGX backend (1370-1672), GPU timer and engine (1674-1900), `record_warp` (1950-2118), unit tests (2120-2467): path selection and edge pad parsing, env switch parsing, reach precedence, slow fade curve, calibrator easing, status texts never claim calibration when blocked and fit 74 columns, notes ignored while off, mode parser, calibrator learning and trust cut, rotation matches observed delta, radial clamp, orbit pivot and 5 cm bound, steep pitch, delayed mouse input never rewinds, missed present clears prediction, newer view consumed once.

**`crates/larp-gpu/src/framewarp/camera_tests.rs`** (655 lines): predictor tests with a simulated game: default off and backend blockers; margin pass never initialises the main NGX path; missing DLL and sticky failures; orbit/pitch tuning parsing; pitch scaling; vertical stick with pitch off; newer view and mouse priority; orbit scales translation only; two vs three polls per frame give the same rate; reversal suppression across frames; first poll seeding and backward timestamps; 50 ms poll-gap rule; look lock reseed; steady pans lead by the camera rate; eased ramps without dropouts; release/reverse stops the lead; 60 fps full reversal never warps the old way; mouse delay cutoff; stale reports predict nothing; missed present restarts the rate; slow mouse pan vs flick; calibrating only after the mouse moved.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `set_mode`, `set_reach` | `crates/larp-gpu/src/framewarp.rs:303`, `:143` | Settings |
| `record_mouse_counts`, `record_stick` | `crates/larp-gpu/src/framewarp.rs:513`, `:564` | Input feeds |
| `AxisCalibrator` | `crates/larp-gpu/src/framewarp.rs:599` | Learns mouse radians per count |
| `PoseTracker::predict` | `crates/larp-gpu/src/framewarp.rs:932` | The prediction |
| `orbit_view` | `crates/larp-gpu/src/framewarp.rs:1309` | Target camera |
| `NgxLatewarpState` | `crates/larp-gpu/src/framewarp.rs:1442` | NGX feature 15 |
| `record_warp` | `crates/larp-gpu/src/framewarp.rs:1956` | Per-present warp |
| `generation_path` | `crates/larp-gpu/src/framewarp.rs:369` | Path under DLSS-G |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `frame_warp` | off | On/off | `crates/larp-gpu/src/framewarp.rs:303` |
| `frame_warp_reach` / `LARP_FRAME_WARP_MAX_DEG` | 1.9 | Max degrees (0.5..15) | `crates/larp-gpu/src/framewarp.rs:134`, `:273` |
| `LARP_FRAME_WARP_WITH_FG` | on | Warp under DLSS-G | `crates/larp-gpu/src/framewarp.rs:271` |
| `LARP_FRAME_WARP_FG_FIELD` | on | Distortion field for DLSS-G | `crates/larp-gpu/src/framewarp.rs:381` |
| `LARP_FRAME_WARP_EDGE_PAD` | 96 px | Mirrored margin (0 off, max 256, multiple of 8) | `crates/larp-gpu/src/framewarp.rs:400` |
| `LARP_FRAME_WARP_ORBIT` | 0 | Orbit translation share | `crates/larp-gpu/src/framewarp.rs:285` |
| `LARP_FRAME_WARP_PITCH` | 0 | Stick pitch prediction share | `crates/larp-gpu/src/framewarp.rs:286` |
| `LARP_FRAME_WARP_INPUT_DELAY_MS` | 0 | Ignore input newer than this (0..50) | `crates/larp-gpu/src/framewarp.rs:279` |
| `LARP_FRAME_WARP_TRACE=1` | off | Per-frame trace log | `crates/larp-gpu/src/framewarp.rs:270` |
| `LARP_LATEWARP_PATH` | unset | DLL folder | `crates/larp-gpu/src/framewarp.rs:1384` |
| Constants | deadzone 0.12, stick fresh 50 ms, reset gap 120 ms, budget 0.45..1, profiles 1/0.68/0.36 | Prediction | `crates/larp-gpu/src/framewarp.rs:577`, `:467`, `:939`, `:1100-1102` |

## Log messages
- `frame warp: effective tuning (LARP_FRAME_WARP_* overrides applied)` (`crates/larp-gpu/src/framewarp.rs:288-297`).
- `frame warp: mode changed`, `frame warp: reach changed`.
- `frame warp: NVIDIA Reflex 2 NGX backend initialized ...`, `NGX feature 15 created`, `AllocateParameters failed`, `CreateFeature(15) failed`, `EvaluateFeature failed` (`crates/larp-gpu/src/framewarp.rs:1483-1653`).
- `frame warp (Reflex 2): telemetry` every 5 s with GPU us, input age, degrees (`crates/larp-gpu/src/framewarp.rs:2107-2114`).
- `frame warp: camera trace (radians)` when tracing (`crates/larp-gpu/src/framewarp.rs:2001-2004`).

## Performance
- NGX evaluate at full window size each warped frame; GPU time shown on F9 (`LAST_GPU_US`). With the 96 px margin the warp runs on a larger picture (2112x1272 at 1080p) plus a mirror pass and a crop copy.
- Output texture is not counted in the layer's video memory pools (no `hostmem::committed` at `crates/larp-gpu/src/framewarp.rs:1854-1867`).
- `POSE` mutex taken on every raw mouse event (up to 1000+/s at high polling rates) and every stick poll.

## Risks, bugs and oddities
1. **Very small reach at low fps**: the budget falls to 0.45 below ~37 fps (`crates/larp-gpu/src/framewarp.rs:1100`), exactly where the owner would benefit most. Deliberate (to avoid edge smear) but worth knowing. Confidence high.
2. **Hard-coded `C:\ProgramData` path** (`crates/larp-gpu/src/framewarp.rs:1405`) instead of `%ProgramData%`. Low.
3. **NGX failure is sticky for the session** (`crates/larp-gpu/src/framewarp.rs:1562`, `:1654`); one transient failure disables the feature until restart. Medium.
4. **Unaccounted VRAM** for the output and timer resources. Low.

## How it could be improved
1. **Make the low-fps budget a setting** so users at 20 fps can trade a little edge smear for more responsiveness **[low-end]**. Impact medium, effort small.
2. **Retry NGX once after a resize** instead of latching failure forever **[stability]**. Impact low, effort small.
3. **Account the output texture** in `hostmem::Pool::FrameGen` **[maintainability]**. Impact low, effort small.
4. **Lower lock traffic**: accumulate mouse counts in atomics and only take `POSE` at snapshot **[stutter]**. Impact low, effort medium.

## Related
- [[larp-gpu - framewarp field and margin]]
- [[larp-gpu - dlssfg (frame generation and pacing)]]
- [[larp-gpu - streamline and reflex (DLSS-G plumbing and latency)]]
- [[larp-gpu - host (submission and presents)]]
