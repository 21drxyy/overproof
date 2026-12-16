---
crate: larp-hle
files: []
lines: 0
tags: [audit, audit/larp-hle, topic/input, topic/reference]
aliases: [controls, key bindings list, keyboard controls, controller mapping, hotkeys, F5, F6, F7, F8, F9, F10, F11, default bindings, DualSense button map, input modes]
---
# Controls reference: every key, button, hotkey and input mode

**In one paragraph:** A lookup page that gathers, from all the gameinput notes, what every key and button does in Overproof. It holds no code of its own (its source files are covered by the notes linked in each section). Defaults come from `DEFAULT_BINDINGS_INI` (`crates/larp-hle/src/modules/gameinput/mnk.rs:471-527`); you can change them in `bindings.ini` or F10 > Controls.

## Layer hotkeys (never or conditionally passed to the game)
| Key | What it does | Where |
|---|---|---|
| F5 | Force On-Foot Mode on/off (keyboard rules as if on foot in any vehicle) | `crates/larp-hle/src/modules/gameinput/mnk.rs:2921-2924` |
| F6 | Cursor unlock on/off (free mouse). Diagnostics builds: also captures a frame | `crates/larp-hle/src/modules/gameinput/mnk.rs:2925-2934`, `crates/larp-hle/src/modules/gameinput.rs:504` |
| F7 | First-person toggle (handled by the settings/menu code); never passed to the game | `crates/larp-hle/src/modules/gameinput.rs:537`, `:683` |
| F8 | Cycle vehicle camera auto-center auto/off/on (saved). Diagnostics with pass recorder on: start/stop recording | `crates/larp-hle/src/modules/gameinput/mnk.rs:2935-2938`, `crates/larp-hle/src/modules/gameinput.rs:504-516` |
| F9 | Show/hide performance panel | `crates/larp-hle/src/modules/gameinput.rs:384-393` |
| F10 | Settings menu open/close | `crates/larp-hle/src/modules/gameinput.rs:536` |
| View + Menu on one pad | Same as F10 | `crates/larp-hle/src/modules/gameinput.rs:527-529` |
| F11 | Dismiss performance alert / toggle limiter bar (`perf_alerts = always`) | `crates/larp-hle/src/modules/gameinput.rs:395-428` |
| `[` / `]` | Native aim sensitivity ÷1.15 / ×1.15 (saved) | `crates/larp-hle/src/modules/gameinput/mnk.rs:2939-2945` |
| U / O | Hold for half LT / half RT (workouts, drills, or with Alt held) | `crates/larp-hle/src/modules/gameinput/mnk.rs:1182` |
| 7 / 8, 9 / 0 | Lower/raise the held LT, RT pressure | `crates/larp-hle/src/modules/gameinput/mnk.rs:1183-1186` |

## F10 menu navigation
Arrows / d-pad / left stick: move. Enter / A: confirm. Esc / B: back. Tab, PageDown, RB: next page. PageUp, LB: previous page (`crates/larp-hle/src/modules/gameinput.rs:535-556`). While open, the game gets no input.

## Default keyboard and mouse (bindings.ini), on foot
| Action (pad) | Default keys |
|---|---|
| Move (left stick) | W / A / S / D |
| Shoot (RT) / Aim (LT) | Mouse1 / Mouse2 |
| A (sprint, confirm) | Shift, Enter |
| B (reload, cancel) | R, Backspace |
| X (jump, melee) | Space, X |
| Y (enter/exit vehicle) | F |
| LB (weapon wheel) | Tab |
| RB (cover) | Q, Mouse5 |
| LS click (crouch) | Ctrl |
| RS click (look behind) | C, Mouse3 |
| Focus (LS+RS) | CapsLock, Mouse4 |
| Menu (pause) | Esc |
| View (map) | V |
| D-pad up / down / left / right | Up / Down / Left / Right (right also E) |
| Right stick fallback | I / J / K / L |
| Sprint key (optional) | none (SprintMode = tap) |
| Native PC actions | Headlights H, Quick Throw G, Switch Shoulder X (while aiming), Dive Ctrl (swimming), Vehicle Aim Mouse2 |
| Mouse to 360° stick | hold Alt (RightStickMouse) |
| Mouse wheel | weapon switch (native, `WheelWeaponSwitch = 1`) |

## Driving (KeyboardDriving = 1)
| Seat | Rules |
|---|---|
| Car / bike driver | W gas (RT), S brake (LT), Shift / Ctrl lean, Space handbrake (A), N horn (LS click), Mouse1 fire (RB), Mouse2 drive-by aim (native), F exit. Hold Down (Quick Nav): Space = X (cameras). Cinematic camera: Space = X (auto drive) |
| Boat driver | As car, but Space stays X (boat jump) |
| Aircraft pilot | W / S throttle (RT / LT), Shift / Ctrl pitch, Q / E yaw (X / B), G landing gear (LS click), Space fire (RB) when Q took RB, A/D roll (left stick X) |
| Passenger, F5, KeyboardDriving = 0 | On-foot rules |
Source: [[larp-hle - gameinput mnk (mouse and keyboard bindings)]], `crates/larp-hle/src/modules/gameinput/mnk.rs:2166-2390`.

## Mouse on menus and map
Left click A, right click B, wheel d-pad up/down, side buttons LB/RB. Map: drag pans, wheel zooms (or RT/LT without the zoom hook), click = waypoint (A), middle click X. Source: [[larp-hle - gameinput menu mouse]].

## Keyboard fallback (only when bindings.ini is off and no pad used yet)
Esc Menu, Tab View, Enter A, Backspace B, X, Y, arrows d-pad, Q LB, E RB, F LS click, H RS click, WASD left stick, IJKL right stick, Z LT, C RT (`crates/larp-hle/src/modules/gameinput.rs:97-112`).

## Controllers
| Physical | Game button |
|---|---|
| Xbox pads (XInput or SDL3) | 1:1 (Start = Menu, Back = View); Guide and paddles not used |
| DualSense / DualShock 4 | Cross A, Circle B, Square X, Triangle Y, L1/R1 LB/RB, Create/Share View, Options Menu, touchpad click View (right half = Menu with `LARP_DS_TOUCHPAD=split`), L3/R3 stick clicks; PS and mute not mapped |
| DualSense touchpad swipe | d-pad up/down/left/right (80 ms pulse) |
All controllers present are merged into the one pad the game sees. Source: [[larp-hle - gameinput (input hub, polling and readings)]], [[larp-hle - gameinput playstation (DualSense and DualShock 4 over HID)]], [[larp-hle - gameinput DualSense touchpad and trigger effects]].

## Input modes (environment variables)
| Variable | Values | Note |
|---|---|---|
| `LARP_MNK` | 0 | Turn mouse and keyboard off |
| `LARP_MNK_BINDINGS` | path | Choose bindings.ini |
| `LARP_DUALSENSE` | off, auto (default), 1 (both), native | How Sony pads mix with Xbox/virtual pads |
| `LARP_DS_SDL` | 1 | Let SDL read Sony pads (loses triggers/light bar) |
| `LARP_DS_TRIGGERS` | 0, 1, 2 test, 3 demo | Adaptive triggers etc. |
| `LARP_DS_TRIGGER_STRENGTH` | strong, medium, weak, off | |
| `LARP_DS_TRIGGER_RUMBLE` | wall | |
| `LARP_DS_LIGHTBAR` | colour | |
| `LARP_DS_TOUCHPAD` | off, map, full, split | |
| `LARP_DS_HAPTICS` | 0, 1 | USB haptics |
| `LARP_HAPTICS_GAIN_DB` | -24..24 | |
| `LARP_SDL_PATH` | folder | |
| `LARP_INPUT_SCRIPT` | path | Scripted presses |
| `LARP_HIDE_PAD_CURSOR` | 1 | |

## Related
- [[larp-hle - gameinput (input hub, polling and readings)]]
- [[larp-hle - gameinput mnk (mouse and keyboard bindings)]]
- [[larp-hle - gameinput playstation (DualSense and DualShock 4 over HID)]]
- [[larp-hle - gameinput input timing (taps and latency stats)]]
