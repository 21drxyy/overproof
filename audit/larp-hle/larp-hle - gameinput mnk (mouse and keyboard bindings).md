---
crate: larp-hle
files:
  - crates/larp-hle/src/modules/gameinput/mnk.rs (5219 lines)
lines: 5219
tags: [audit, audit/larp-hle, topic/input, topic/keyboard-mouse, topic/bindings]
aliases: [mnk, mouse and keyboard, keyboard and mouse, KB/M, bindings.ini, key bindings, rebinding, F10 Controls, LARP_MNK, LARP_MNK_BINDINGS, LARP_DATA_DIR, LARP_HIDE_PAD_CURSOR, keyboard driving, aircraft controls, sprint mode, light triggers, half trigger, trigger trim, RightStickMouse, Alt right stick, positional stick, weapon wheel mouse, AutoPadLayout, Focus key, SwitchShoulder, F5 on-foot mode, F6 cursor unlock, F8 auto-center, AimSensitivity brackets, prompt icons, Prompts]
---
# Mouse and keyboard as a controller (bindings.ini)

**In one paragraph:** The Xbox game only understands a gamepad. This file turns your keyboard and mouse into one: every 8 ms it reads which keys and mouse buttons are held and builds a virtual gamepad state from the rules in `bindings.ini` (W = left stick up, Mouse1 = right trigger, Space = X, and so on). It is context-aware: on foot, driving a car, a boat, flying, on the weapon wheel, in a minigame, on a menu, each has its own rules so the right physical keys reach the right game buttons. It also reloads `bindings.ini` live when you save it, lets the F10 menu rebind keys, owns the F5, F6, F8 and `[` / `]` hotkeys, handles mouse clicks that must not be lost during hitches, and hides the cursor while you play.

## At a glance
| | |
|---|---|
| Job | Turn keys and mouse into a virtual pad; own `bindings.ini` (load, auto-create, live reload, edits from F10) |
| Runs on | The gameinput poll thread (`sample`, every 8 ms); the game window's thread (`window_message`); a "bindings-watch" thread (every 300 ms) |
| Hot path? | Yes, light: `sample` runs every poll for the whole session |
| Depends on | [[larp-hle - mouselook]] (native 1:1 aim, UI mode, wheel/minigame detection), [[larp-hle - vehicle]] (seat, cinematic camera, auto-center), [[larp-hle - native_actions]] (pad layout detection, native PC actions), [[larp-hle - gameinput input timing (taps and latency stats)]], [[larp-hle - gameinput menu mouse]], `larp_game::prompts` (key-cap prompt icons) |
| Used by | [[larp-hle - gameinput (input hub, polling and readings)]] (`mnk::sample`), [[larp-hle - settings]] (F10 Controls page), `apps/larp/src/run.rs:187-195` (prompt mode and key caps) |

## How it works

### 1. Is it on, and where is bindings.ini?
- `store()` (`crates/larp-hle/src/modules/gameinput/mnk.rs:1282-1350`) runs once. `LARP_MNK=0` turns everything off. Otherwise the file is found by `resolve_bindings_path` (`crates/larp-hle/src/modules/gameinput/mnk.rs:1217-1261`), in this order:
  1. `LARP_MNK_BINDINGS` (an explicit path),
  2. the package root if the exe is in a `bin` folder,
  3. beside the exe,
  4. `%LARP_DATA_DIR%\larp\bindings.ini` or `%LOCALAPPDATA%\larp\bindings.ini`.
- **If none exists it is created** from the built-in defaults (`DEFAULT_BINDINGS_INI`, `crates/larp-hle/src/modules/gameinput/mnk.rs:471-527`), so mouse and keyboard work out of the box (`crates/larp-hle/src/modules/gameinput/mnk.rs:1303-1322`). This also means the fixed keyboard fallback in the hub is normally never used.
- `Enabled = 0` in the file turns it off (`crates/larp-hle/src/modules/gameinput/mnk.rs:1324-1327`). A parse error turns it off with a warning.
- A file with settings but no action lines gets the default keys for this session (`crates/larp-hle/src/modules/gameinput/mnk.rs:909-916`).

### 2. File format (`decode_bindings`, `crates/larp-hle/src/modules/gameinput/mnk.rs:960-1206`)
- One `Name = value` per line; `#` starts a comment; `[Section]` lines are ignored; a leading byte-order mark is tolerated. Unknown names are warned and skipped.
- Multiple keys per action separated by commas: `A = Shift, Enter`. `none`, `unbound`, `off` or empty unbinds.
- Key names (`key`, `crates/larp-hle/src/modules/gameinput/mnk.rs:710-786`): single letters/digits, `Mouse1`-`Mouse5` (also `LMB`, `RMB`, `MMB`, `XButton1/2`), `WheelUp`, `WheelDown`, `Shift`/`LShift`/`RShift`, `Ctrl`/`LCtrl`/`RCtrl`, `Alt`/`LAlt`/`RAlt`, `CapsLock`, `Esc`, `Space`, `Tab`, `Enter`, `Backspace`, arrows, `PageUp/Down`, `Home`, `End`, `Insert`, `Delete`, `Num0`-`Num9`, `F1`-`F12`, punctuation names (`Semicolon`, `Equals`, `Comma`, `Minus`, `Period`, `Slash`, `Grave`, `LBracket`, `Backslash`, `RBracket`, `Quote`), or a hex code `0x41`.
- Generic `Shift`/`Ctrl`/`Alt` match either side; side-specific names match one side only (`key_sides`, `crates/larp-hle/src/modules/gameinput/mnk.rs:2638-2645`).
- Single-key actions (Headlights, QuickThrow, SwitchShoulder, Dive, VehicleAim, Horn, Handbrake, AircraftYaw*, AircraftGear, RightStickMouse) use only the first key if several are given, with a warning (`crates/larp-hle/src/modules/gameinput/mnk.rs:1056-1063`).
- Derived values computed at load: which pad buttons are bound (`bound_pad`), aircraft key conflicts (`FlightControls::resolve`), whether Horn may take N (never steals N from another action unless Horn is explicit, `crates/larp-hle/src/modules/gameinput/mnk.rs:1173-1177`), the light-trigger and trim keys (only if free, `crates/larp-hle/src/modules/gameinput/mnk.rs:1179-1186`), and which literal keys show on driving prompts.

### 3. Live reload and edits
- A "bindings-watch" thread re-reads the file **every 300 ms** (`crates/larp-hle/src/modules/gameinput/mnk.rs:1422-1455`). A change must be seen **twice in a row** before it is applied (debounce against half-written saves, `BindingWatch::observe`, `crates/larp-hle/src/modules/gameinput/mnk.rs:1401-1417`). An invalid file keeps the previous bindings ("keeping previous keyboard and mouse bindings"). `Enabled = 0` cannot be applied live (needs a restart).
- F10 Controls edits go through `save_edit` (`crates/larp-hle/src/modules/gameinput/mnk.rs:1459-1478`): read the file from disk (merging any external edit), change one line (`upsert_ini_key`, keeps comments and replaces aliases, `crates/larp-hle/src/modules/gameinput/mnk.rs:842-879`), validate, write atomically (write `bindings.ini.new`, then rename, `crates/larp-hle/src/modules/gameinput/mnk.rs:881-890`), and only then publish.
- Publishing (`LiveStore::publish`, `crates/larp-hle/src/modules/gameinput/mnk.rs:1378-1389`) pushes sensitivity, invert-Y, keyboard driving and auto-center into their owners and bumps a revision number. The poll keeps a **thread-local copy** of the bindings and only re-locks when the revision changes (`load_bindings`, `crates/larp-hle/src/modules/gameinput/mnk.rs:1354-1373`).
- Rebind capture: while F10 Controls is waiting for a key, a mouse click is captured as Mouse1..Mouse5 and swallowed so it does not fire in the game (`crates/larp-hle/src/modules/gameinput/mnk.rs:168-175`, `crates/larp-hle/src/modules/gameinput/mnk.rs:2884-2886`).

### 4. One sample (every 8 ms; `sample`, `crates/larp-hle/src/modules/gameinput/mnk.rs:2423-2633`)
1. If F10 is open, or the foreground window is not ours: release capture, reset mouse/wheel/clicks, return a pad at rest (`crates/larp-hle/src/modules/gameinput/mnk.rs:2431-2443`).
2. Read the 5 mouse buttons with `GetAsyncKeyState` and merge with clicks latched from window messages (section 7).
3. Ask `mouselook` for the UI mode (none, menu, map). On menus and the map the mouse belongs to [[larp-hle - gameinput menu mouse]]; mouse buttons and the wheel are not bindings there (`crates/larp-hle/src/modules/gameinput/mnk.rs:2480-2485`).
4. Choose how the mouse moves the right stick (section 5).
5. Work out the **seat**: on foot, driver, boat driver, aircraft pilot, passenger (`crate::vehicle::seat()`), and override it to "on foot" when `KeyboardDriving = 0`, F5 is on, `RightStickMouse` is held, or a minigame owns the stick (`control_seat`, `crates/larp-hle/src/modules/gameinput/mnk.rs:2408-2414`).
6. Sprint helper, trigger mode, pad-layout routing and prompt key caps.
7. `eval_pad` builds the final pad (section 6). `finish` applies light-trigger pressure and decides if taps should be retained (`crates/larp-hle/src/modules/gameinput/mnk.rs:1934-1945`).

### 5. Mouse to right stick
Most of the time on foot the mouse does **not** go through the stick at all: [[larp-hle - mouselook]] turns the camera 1:1 ("NativeAim"). This file picks other modes (`positional_mode`, `crates/larp-hle/src/modules/gameinput/mnk.rs:2392-2402`):
- **Native** (default in the world): stick stays at rest; the camera hook moves the view (`crates/larp-hle/src/modules/gameinput/mnk.rs:2524-2530`).
- **Positional 360-degree stick** (`update_positional_stick`, `crates/larp-hle/src/modules/gameinput/mnk.rs:2100-2111`): mouse counts move a point inside the unit circle and it **stays where you leave it**. Used on the weapon wheel (mode 1), while holding `RightStickMouse` (default Alt, mode 2, for hotwiring, lockpicking, fishing), and in locked-camera minigames (mode 3). Not on the radio wheel unless Alt is held.
- **Velocity stick** (fallback when the native hook is not installed): the cursor is pulled back to the window centre each poll (`recenter`, `crates/larp-hle/src/modules/gameinput/mnk.rs:2025-2058`, uses `SetCursorPos`) and the displacement becomes stick velocity, smoothed with a 20 ms filter, boosted past the dead zone (minimum 0.24), and dropped to zero after 40 ms without motion (`update_look`, `crates/larp-hle/src/modules/gameinput/mnk.rs:2070-2096`). The comment notes velocity is filtered before limiting because clamping first "loses motion at low frame rates".
- **F6 unlocked or a menu**: the cursor is free and nothing is sent.
- Keyboard look keys (default I/J/K/L) override the mouse stick while held (`crates/larp-hle/src/modules/gameinput/mnk.rs:2386-2388`).

### 6. Context rules in `eval_pad` (`crates/larp-hle/src/modules/gameinput/mnk.rs:2166-2390`)
**On foot**
- Buttons from the bindings; WASD to the left stick, **normalised so diagonals are length 1** (`crates/larp-hle/src/modules/gameinput/mnk.rs:2378`).
- **AutoPadLayout**: the game's controller preset (Standard, Classic, custom) can move actions between pad buttons. With `AutoPadLayout = 1` the keys follow the action, not the button: e.g. Space keeps meaning "jump" even if the preset moved jump to another button (`route_bits`, `crates/larp-hle/src/modules/gameinput/mnk.rs:2137-2148`; `on_foot_layout`, `crates/larp-hle/src/modules/gameinput/mnk.rs:1523-1531`). If the layout would leave A, B, X or left-stick-click unreachable it is ignored. A layout change while a routed key is held is **deferred until you let go** (`HeldLayout::select`, `crates/larp-hle/src/modules/gameinput/mnk.rs:1958-1996`). Old files whose keys equal the stock map get auto layout; custom ones stay literal unless `AutoPadLayout` is set (`crates/larp-hle/src/modules/gameinput/mnk.rs:898-905`).
- **Focus** (default CapsLock, Mouse4) presses left and right stick clicks together (`crates/larp-hle/src/modules/gameinput/mnk.rs:2375-2377`).
- **SwitchShoulder** (default X): while aiming on foot with NativeActions on, the X key does not press pad X, so only the native shoulder swap fires (`crates/larp-hle/src/modules/gameinput/mnk.rs:2212-2224`).
- **Sprint** key (optional, default none) only works while a movement key is held (`Sprint::sample`, `crates/larp-hle/src/modules/gameinput/mnk.rs:2707-2713`). `SprintMode`: `tap` (A 70 ms on / 90 ms off, repeating), `holda` (A held), `click` (left stick click once, 60 ms after you start moving, 120 ms long), `hold` (left stick held) (`crates/larp-hle/src/modules/gameinput/mnk.rs:2654-2739`). In tap mode a shared A key releases between taps so it cannot fill every gap (`crates/larp-hle/src/modules/gameinput/mnk.rs:2228-2235`).

**Driving a car (land driver, KeyboardDriving = 1)**
- W = gas (RT), S = brake/reverse (LT), Shift = lean forward, Ctrl = lean back (left stick Y), Space = handbrake (pad A), N = horn (left stick click), **Mouse1 = fire (RB)** instead of RT, Mouse2 does not brake (VehicleAim is native) (`crates/larp-hle/src/modules/gameinput/mnk.rs:2317-2369`). F and Q/Mouse5 (Y, RB) route through the layout.
- Holding **D-pad Down** (Quick Navigation / camera overlay) releases Space and yaw keys so the overlay's own buttons work (`crates/larp-hle/src/modules/gameinput/mnk.rs:2191-2199`).
- **Cinematic camera**: Space goes back to X (auto drive), mouse buttons stay triggers, W/S also move the left stick Y unless leaning (`crates/larp-hle/src/modules/gameinput/mnk.rs:2321-2327`, `crates/larp-hle/src/modules/gameinput/mnk.rs:2364-2368`).
- On the radial wheel in a car, literal buttons win (no lean, no fire).

**Boat driver**: as a car, but **Space stays X** (boat-to-boat jump) (`crates/larp-hle/src/modules/gameinput/mnk.rs:2204`, test at `:4777`).

**Aircraft pilot**
- Q = yaw left (pad X), E = yaw right (pad B), W/S = throttle (RT/LT), Shift/Ctrl = pitch (left stick Y), G = landing gear (left stick click), and if Q took RB then **Space fires (RB)** (`crates/larp-hle/src/modules/gameinput/mnk.rs:2205-2315`). `FlightControls::resolve` (`crates/larp-hle/src/modules/gameinput/mnk.rs:618-685`) refuses pitch or gear keys that collide with other bindings or with F5-F10 and `[`/`]`; if either pitch direction is unusable, both fall back to the normal stick. Only the claimed side of a modifier is consumed (right Shift still works as A if only left Shift pitches).

**Passenger, F5 on-foot mode, KeyboardDriving = 0, minigames**: on-foot rules apply.

**Menus**: UI mode bypasses all routing; the mouse's menu pad (clicks, wheel) is added (`crates/larp-hle/src/modules/gameinput/mnk.rs:2371-2374`).

### 7. Mouse clicks that must survive hitches
- Window messages (`WM_LBUTTONDOWN`, etc.) are latched into atomic bits with a timestamp (`MouseButtons::note`, `crates/larp-hle/src/modules/gameinput/mnk.rs:97-105`). Two independent readers consume each click once: the 8 ms pad poll and the game's native vehicle-aim update (`PAD_PRESS`, `AIM_PRESS`, `crates/larp-hle/src/modules/gameinput/mnk.rs:77-78`).
- An unread click is kept for **500 ms** (`TAP_KEEP_US`, `crates/larp-hle/src/modules/gameinput/mnk.rs:81`; `take`, `:107-119`): a click that happened entirely between two polls still counts, but a stale click is not replayed into the next scene.
- If the button-up happened outside the window (never delivered), the poll's physical sample releases it (`poll_pad`, `crates/larp-hle/src/modules/gameinput/mnk.rs:124-127`).
- **The click that brings the window to the front presses nothing** (`focus_click`, `crates/larp-hle/src/modules/gameinput/mnk.rs:2768-2806`). Buttons held while F10 or the pipeline hold was active are swallowed until released (`SWALLOWED`, `crates/larp-hle/src/modules/gameinput/mnk.rs:2749`). Losing focus forgets all buttons.

### 8. Light triggers (half press) and trims
- Hold **U** = half left trigger, **O** = half right trigger. Top-row **7/8** lower/raise LT, **9/0** lower/raise RT, a full sweep takes 0.8 s; each hold restarts at 0.5 (`AnalogTriggers::step`, `crates/larp-hle/src/modules/gameinput/mnk.rs:1897-1932`). Only keys not bound elsewhere are used (`crates/larp-hle/src/modules/gameinput/mnk.rs:1179-1186`).
- They work in: **Digital** workouts (on foot, game says digital trigger context), **Scripted** drills (mouse buttons ramp the trigger up at 0.8/s and down at 0.6/s), and **Manual** mode while holding `RightStickMouse` (Alt) in any seat (`TriggerMode::select`, `crates/larp-hle/src/modules/gameinput/mnk.rs:1850-1862`). Ctrl (unless it is the stick modifier), Tab and Enter cancel the holds (`crates/larp-hle/src/modules/gameinput/mnk.rs:1869-1882`).
- The time step is capped at 0.1 s so a long hitch cannot jump the ramp (`crates/larp-hle/src/modules/gameinput/mnk.rs:1916`).
- A trigger still held when a drill ends is blocked until released so it does not fire in the world (`held_over`, `crates/larp-hle/src/modules/gameinput/mnk.rs:1904-1915`, `:2616-2618`).

### 9. Hotkeys in this file (`window_message`, `crates/larp-hle/src/modules/gameinput/mnk.rs:2916-2949`)
| Key | Effect |
|---|---|
| F5 | Toggle **Force On-Foot Mode**: driving/flying overrides off, on-foot keys in any seat (not saved) |
| F6 | Toggle **cursor unlock**: frees the mouse cursor at any time (not saved) |
| F8 | Cycle vehicle camera **auto-center** (auto / off / on), saved to bindings.ini; only if the auto-center hook is active |
| `[` / `]` | Aim sensitivity divided / multiplied by 1.15, saved to bindings.ini; only while the native look has the mouse |
Key repeats are ignored and none work while F10 is open.

### 10. Cursor
- Hidden over the client area while the look holds the mouse (`hides_cursor`, `crates/larp-hle/src/modules/gameinput/mnk.rs:1830-1835`); an arrow on menus.
- `LARP_HIDE_PAD_CURSOR=1`: also hide a resting cursor when you start using a controller; shown again on keyboard use, F10, or F6 (`update_pad_cursor`, `crates/larp-hle/src/modules/gameinput/mnk.rs:2815-2853`).

### 11. Prompt icons
`Prompts = auto | keys | xbox | playstation` (`PromptMode`, `crates/larp-hle/src/modules/gameinput/mnk.rs:336-369`). `bound_keys` gives the key caps to draw per pad control; right-stick directions are omitted so look prompts keep the mouse/stick picture (`crates/larp-hle/src/modules/gameinput/mnk.rs:1515-1521`, `:1610-1660`). Driving and flying swap in their own key caps (`driving_caps`, `foot_caps`, `b.flight.caps`, `crates/larp-hle/src/modules/gameinput/mnk.rs:2602-2615`). With mouse and keyboard off, the saved `Prompts` value is still read for controller players (`crates/larp-hle/src/modules/gameinput/mnk.rs:1491-1506`). Changing prompts needs a restart (file comment, `:473`).

### 12. Low frame rates
- Digital key/mouse presses on foot are retained by `taps` for up to 1 s (`retain_taps` is true only on foot, not F6-unlocked, and with no light-trigger mode active, `crates/larp-hle/src/modules/gameinput/mnk.rs:1944`, `:2632`). **In vehicles, aircraft and menus taps are not retained**, so a very short key tap there can fall between two frames at 15-25 fps.
- Mouse wheel notches become 70 ms presses with 40 ms gaps (`crates/larp-hle/src/modules/gameinput/mnk.rs:217-274`). On foot, taps turn them into separate reads. In a vehicle, at 15 fps (66 ms frames), the 40 ms gap can be shorter than a frame, so two notches may read as one long press. **(unsure)** whether the game's wheel-driven actions in vehicles notice.
- Mouse-look smoothing uses real elapsed time and caps it at 1 ms minimum, so slow frames do not change sensitivity (the poll is 8 ms regardless of frame rate).

## File by file
- **`crates/larp-hle/src/modules/gameinput/mnk.rs`** (5219 lines): bindings model and parser, default file, path resolution and auto-create, live store, watcher, F10 setters/getters (`format_binding`, `set_binding`, `reset_defaults`, sensitivity, invert-Y, sprint mode, keyboard driving, auto-center, native actions, wheel weapon switch, auto pad layout, prompts), `CONTROLS` metadata for the F10 Controls page (`crates/larp-hle/src/modules/gameinput/mnk.rs:426-466`), mouse button latching, wheel queue, mouse look and positional stick, analog light triggers, layout routing, `eval_pad`, sprint, focus-click and cursor handling, and the window message handler. Lines 2970-5219 are tests: parser edge cases and legacy files, the watcher (child process), `[`/`]` round trips at sensitivity limits (child process), workout/drill/manual trigger pressure, click latching and missed button-ups, refocus between polls, every driving/boat/aircraft/cinematic/quick-nav rule, prompt-to-key agreement across layouts (NPC dialogue), rebind capture, focus click, cursor hiding and key-name round trips.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `Bindings` | `crates/larp-hle/src/modules/gameinput/mnk.rs:568` | Everything parsed from bindings.ini |
| `decode_bindings`, `parse_bindings` | `crates/larp-hle/src/modules/gameinput/mnk.rs:960`, `:896` | Parse and validate a file |
| `store`, `load_bindings` | `crates/larp-hle/src/modules/gameinput/mnk.rs:1282`, `:1354` | One-time load / cached snapshot |
| `watch_bindings`, `save_edit`, `upsert_ini_key` | `crates/larp-hle/src/modules/gameinput/mnk.rs:1422`, `:1459`, `:842` | Live reload and F10 edits |
| `sample` | `crates/larp-hle/src/modules/gameinput/mnk.rs:2423` | The 8 ms entry point from the hub |
| `eval_pad` | `crates/larp-hle/src/modules/gameinput/mnk.rs:2166` | Seat-aware key-to-pad rules |
| `Mouse`, `recenter`, `update_look`, `update_positional_stick` | `crates/larp-hle/src/modules/gameinput/mnk.rs:2000`, `:2025`, `:2070`, `:2100` | Mouse to right stick |
| `MouseButtons` (`LATCHED`) | `crates/larp-hle/src/modules/gameinput/mnk.rs:84` | Click latching for two readers |
| `Wheel` | `crates/larp-hle/src/modules/gameinput/mnk.rs:230` | Wheel notches to timed presses |
| `AnalogTriggers`, `TriggerMode` | `crates/larp-hle/src/modules/gameinput/mnk.rs:1888`, `:1838` | Half triggers, trims, drills |
| `FlightControls` | `crates/larp-hle/src/modules/gameinput/mnk.rs:609` | Aircraft key conflict resolution |
| `HeldLayout`, `route_bits`, `PAD_SOURCES` | `crates/larp-hle/src/modules/gameinput/mnk.rs:1951`, `:2137`, `:2123` | Follow the game's controller preset |
| `Sprint`, `SprintMode` | `crates/larp-hle/src/modules/gameinput/mnk.rs:2700`, `:2662` | Optional sprint key |
| `focus_click` | `crates/larp-hle/src/modules/gameinput/mnk.rs:2768` | Activating click presses nothing |
| `window_message` | `crates/larp-hle/src/modules/gameinput/mnk.rs:2859` | Window thread: hotkeys, clicks, wheel, cursor |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `LARP_MNK` | on | `0`/off disables mouse and keyboard entirely | `crates/larp-hle/src/modules/gameinput/mnk.rs:1286` |
| `LARP_MNK_BINDINGS` | unset | Path of bindings.ini | `crates/larp-hle/src/modules/gameinput/mnk.rs:1270` |
| `LARP_DATA_DIR`, `LOCALAPPDATA` | - | Last-resort folder for bindings.ini (`\larp\bindings.ini`) | `crates/larp-hle/src/modules/gameinput/mnk.rs:1264-1266` |
| `LARP_HIDE_PAD_CURSOR` | off | Hide resting cursor while using a controller | `crates/larp-hle/src/modules/gameinput/mnk.rs:2817` |
| bindings.ini `Enabled` | 1 | 0 = off (restart needed) | `:1000` |
| `Sensitivity` | 0.135 in the default file, **0.045 if the line is missing** | Mouse-to-stick sensitivity (fallback look, positional stick); F10 clamps 0.02-0.50 | `:1004`, `:968`, `:1692` |
| `AimSensitivity` (alias `MouseSensitivity`) | 0.0015 rad/count | Native look sensitivity; clamp 0.00005-0.05; `[`/`]` step 1.15x | `:1009`, `:469`, `:1673` |
| `NativeAim` | 1 | 1:1 native camera look (restart) | `:1015` |
| `InvertY` | 0 | Invert look | `:1027` |
| `MenuMouse` | 1 | Mouse on menus/map (restart) | `:1019` |
| `Prompts` | auto | auto / keys / xbox / playstation (restart) | `:1031` |
| `AutoPadLayout` | 1 (stock keys) | Keys follow the game's controller preset | `:1035` |
| `KeyboardDriving` | 1 | Car/boat/aircraft keyboard rules | `:1040` |
| `VehicleAutoCenter` | auto | auto / off / on (F8 cycles) | `:1044` |
| `NativeActions` | 1 | Native PC actions (headlights, quick throw, shoulder swap, dive, vehicle aim) | `:1048` |
| `WheelWeaponSwitch` | 1 | Mouse wheel switches weapons natively | `:1052` |
| `SprintMode` | tap | tap / holda / click / hold | `:1023` |
| Action keys | see the controls reference | | `:1064-1150` |
| `PAD_PRESS`/`AIM_PRESS` shifts, `TAP_KEEP_US` | 500 ms | Unread click lifetime | `:77-81` |
| Wheel pulse / gap / queue | 70 ms / 40 ms / 16 notches | Wheel as presses | `:217-225` |
| Sprint timings | 60, 120, 70, 90 ms | Sprint modes | `:2654-2658` |
| Watcher period | 300 ms | bindings.ini polling | `:1433` |
| Look filter / idle | 20 ms / 40 ms | Fallback look smoothing | `:2075-2081` |
| Test-only | `VODKA_TEST_BINDINGS_CHILD`, `LARP_TEST_BRACKET_STEPS` | Child-process tests | `:3064`, `:1420` |

## Log messages
- `mouse and keyboard: off (LARP_MNK=0)`, `mouse and keyboard: off (Enabled = 0 in bindings.ini)` (info).
- `mouse and keyboard: on, as bindings.ini binds them` with file, button count, sensitivity, sprint mode (info).
- `mouse and keyboard: created default bindings.ini` (info); `could not create bindings.ini (...); using built-in defaults in memory` (warn).
- `mouse and keyboard: off, bindings.ini does not read: ...` / `failed to parse: line N: ...` (warn): fix the line named.
- `bindings.ini has no actions, using default keys for this session` (warn).
- `bindings.ini: ignoring unknown key` (warn); `bindings.ini: using the first key for a single-key action` (warn).
- `reloaded keyboard and mouse bindings` (info); `keeping previous keyboard and mouse bindings` (warn) after a bad external save.
- `could not watch keyboard and mouse bindings` (warn).
- `mouse and keyboard: force on-foot mode toggled (F5)`, `cursor lock toggled (F6)`, `AimSensitivity adjusted` / `could not save AimSensitivity` (info/warn).

## Performance
- Per poll: one `GetForegroundWindow` + process check, 5 `GetAsyncKeyState`, three small mutexes (`mouse()`, `wheel()`, `lock_sprint()`), possibly `SetCursorPos` (fallback look only), and a scan of the bindings lists. Cheap.
- The watcher reads bindings.ini from disk about 3 times a second for the whole session (`crates/larp-hle/src/modules/gameinput/mnk.rs:1433-1435`). Cheap on an SSD, but constant.
- **Disk writes on the window thread**: `[` / `]` and F8 save bindings.ini synchronously inside `window_message` (`crates/larp-hle/src/modules/gameinput/mnk.rs:2935-2944`). On a SATA SSD that is usually a few ms, but if the window thread also drives presentation **(unsure)**, it could add a small one-off hitch per keypress.
- No GPU or video memory use.

## Risks, bugs and oddities
1. **Inconsistent Sensitivity default**: a bindings.ini without a `Sensitivity` line gets 0.045 (`crates/larp-hle/src/modules/gameinput/mnk.rs:968`), but the default file and the F10 getter use 0.135 (`:475`, `:1688`). Mouse-to-stick turning is 3x slower than expected for hand-written files. Confidence: high.
2. Synchronous file writes on the window thread for `[`/`]`/F8 (see Performance). Confidence: medium that it is noticeable.
3. Key taps are not retained in vehicles, aircraft or menus (section 12). Confidence: high (by design), impact low-medium at low fps.
4. F5 and F6 states are not saved; after a restart they are off. Confidence: high (intended).
5. Very large function `eval_pad` with many interacting rules; the long test list shows this has been bug-prone (seat, layout, quick-nav, cinematic interactions). Confidence: high (maintainability).

## How it could be improved
1. **Retain taps in vehicles and menus too** [low-end] [stutter]: allow `retain_taps` for digital buttons outside on-foot gameplay (excluding analog throttle/brake). Impact: medium at 15-25 fps. Effort: small-medium.
2. **Make wheel pulses frame-aware** [low-end]: hold each wheel press until the title has read it (use the existing `Taps::read` signal) instead of fixed 70/40 ms. Impact: medium for weapon switching at low fps. Effort: medium.
3. **Move bindings.ini writes off the window thread** [stutter]: queue the edit to the watcher thread. Impact: low. Effort: small.
4. **Event-driven watcher** [low-end]: `ReadDirectoryChangesW` instead of reading the file every 300 ms. Impact: low. Effort: small.
5. **Fix the 0.045 vs 0.135 default** [maintainability]: one constant for both. Impact: low. Effort: small.
6. **Split `eval_pad` by seat** [maintainability]: on-foot, driving, flying functions sharing a small context. Impact: none at runtime. Effort: medium.

## Related
- [[larp-hle - gameinput controls reference (every key, button and hotkey)]]
- [[larp-hle - gameinput (input hub, polling and readings)]]
- [[larp-hle - gameinput menu mouse]]
- [[larp-hle - gameinput input timing (taps and latency stats)]]
- [[larp-hle - mouselook]]
- [[larp-hle - vehicle]]
- [[larp-hle - native_actions]]
- [[larp-hle - settings]]
