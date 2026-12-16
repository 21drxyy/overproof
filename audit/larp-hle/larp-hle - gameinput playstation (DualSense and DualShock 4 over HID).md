---
crate: larp-hle
files:
  - crates/larp-hle/src/modules/gameinput/playstation.rs (2864 lines)
lines: 2864
tags: [audit, audit/larp-hle, topic/input, topic/controller, topic/dualsense]
aliases: [DualSense, DualSense Edge, DualShock 4, DS4, PS5 controller, PS4 controller, HID, native PlayStation input, adaptive triggers, light bar, lightbar, PS5 rumble curve, R2 vehicle notch, LARP_DUALSENSE, LARP_DS_TRIGGERS, LARP_DS_TRIGGER_STRENGTH, LARP_DS_TRIGGER_RUMBLE, LARP_DS_LIGHTBAR, LARP_PAD_EFFECTS_LOG, Bluetooth controller, wireless adapter, Sony]
---
# PlayStation controllers read directly (DualSense and DualShock 4)

**In one paragraph:** Windows only offers Xbox-style controllers through XInput, so a DualSense or DualShock 4 is invisible to the game unless Steam Input or DS4Windows translates it. This file talks to Sony's pads **directly over HID** (the raw USB/Bluetooth report protocol): a scan thread looks for them every 2 seconds, one reader thread per pad turns each report into the same pad state an Xbox controller gives, and the same thread writes rumble, **adaptive-trigger effects** and **light-bar colour** back to the pad. It also hooks the game's own PS5-build effect code, so trigger resistance and police-light colours the game was built to send on PS5 reach your DualSense, and installs the PS5 rumble curve and R2 "notch" for vehicles. On exit it releases the triggers so they do not stay stiff.

## At a glance
| | |
|---|---|
| Job | Find, open and read Sony pads over HID; send rumble, trigger effects and light bar; hook the title's PS5 effect objects |
| Runs on | One scan thread (every 2 s); one "PlayStation pad reader" thread per open pad (wakes on every report); the title's thread inside `apply_hook` |
| Hot path? | Reader thread runs at the pad's report rate (hundreds per second **(unsure)** of exact rate); light work per report |
| Depends on | [[larp-hle - gameinput DualSense touchpad and trigger effects]] (touchpad gestures, effect encoding), [[larp-hle - gameinput feedback and haptics (rumble mute, DualSense haptics)]], [[larp-loader - vehicle_notch]], [[larp-loader - ps5_rumble]], [[larp-hle - mouselook]] (`map_active`) |
| Used by | [[larp-hle - gameinput (input hub, polling and readings)]] (`pads_into`, `rumble`, `set_levels`, `mode`), [[larp-hle - gameinput host pad sources (SDL3 and input script)]] (`mode` decides whether SDL leaves Sony pads alone), `apps/larp/src/run.rs:200` (`connected()` for start-up prompt icons) |

## How it works

### 1. Which pads
`Sony::of` (`crates/larp-hle/src/modules/gameinput/playstation.rs:41-49`): vendor 0x054C with product 0x05C4 or 0x09CC (DualShock 4 both revisions), 0x0BA0 (DualShock 4 USB wireless adapter), 0x0CE6 (DualSense), 0x0DF2 (DualSense Edge). DualShock 3, Sony headphones and other Sony devices are ignored (tests at `:2092-2110`, `:2498-2506`).

### 2. Modes (`LARP_DUALSENSE`, `parse_dualsense_mode`, `crates/larp-hle/src/modules/gameinput/playstation.rs:1082-1113`)
| Value | Mode | Meaning |
|---|---|---|
| unset / anything else | **Auto** | Read HID beside host pads; defer to a remapper's translation of the same press (see the hub note, "Auto routing") |
| `0`, `off`, `false`, `no` | Off | Never read Sony pads over HID |
| `1` | Both | HID pad overlaid on host pads |
| `native` | Native | While a HID pad reports, ignore host pads (hides the virtual Xbox twin) |
In every mode, if SDL3 already opened a PlayStation pad, HID is not read (no double input) (`crates/larp-hle/src/modules/gameinput.rs:896`).

### 3. Finding pads (`scan`, `crates/larp-hle/src/modules/gameinput/playstation.rs:1574-1695`)
- Started the first time the hub asks for pads (`pads_into`, `crates/larp-hle/src/modules/gameinput/playstation.rs:1294-1306`): loops `scan()` then `sleep(2 s)` until exit.
- `hid_paths` enumerates **every HID device on the system** through SetupAPI (`crates/larp-hle/src/modules/gameinput/playstation.rs:2003-2069`). Paths without "054c" are skipped cheaply.
- `open` (`crates/larp-hle/src/modules/gameinput/playstation.rs:1964-1999`): opens read/write overlapped, checks vendor/product, reads report sizes (`Reports::for_device`).
- Bluetooth if the path holds the HID-over-Bluetooth service id or input reports are longer than 64 bytes (`crates/larp-hle/src/modules/gameinput/playstation.rs:1614`).
- Asks the **calibration feature report**, which switches a Bluetooth pad from short reports to full ones; a pad that does not answer (switched off but still paired, or the adapter with no pad) is closed (`crates/larp-hle/src/modules/gameinput/playstation.rs:1624-1629`).
- Reads the pad's **Bluetooth address** (pairing feature report, or for a DualShock 4 on Bluetooth the serial string) so the **same pad on USB and Bluetooth at once is opened only once**; the duplicate path is remembered in `TWINS` and not retried while the twin stays open (`crates/larp-hle/src/modules/gameinput/playstation.rs:1630-1668`).
- On success: log "PlayStation pad connected", mark `CONNECTED_NOW`, activate the PS5 hooks, start USB haptics if enabled, spawn a reader thread (`crates/larp-hle/src/modules/gameinput/playstation.rs:1669-1686`).

### 4. Reading a pad (`read`, `crates/larp-hle/src/modules/gameinput/playstation.rs:1710-1933`)
1. On open, release any trigger effect left from a previous run (`release_adaptive_triggers`, `crates/larp-hle/src/modules/gameinput/playstation.rs:1751`), and treat the last-sent triggers as "unknown" so the first report releases both (`:1743-1746`).
2. Loop: if the wanted motors, triggers or light bar changed, **write one output report** (wait at most 100 ms, `write`, `crates/larp-hle/src/modules/gameinput/playstation.rs:1540-1571`). This is done between reads on this thread, never on the game's thread.
3. Start an overlapped read and wait up to **500 ms** (`QUIET_MS`). If nothing arrives, mark the pad as not pressing anything and ask the calibration report again; no answer = pad gone ("not answering") (`crates/larp-hle/src/modules/gameinput/playstation.rs:1816-1855`). This catches Bluetooth pads Windows still lists after they switch off.
4. Parse the report (`parse`, `crates/larp-hle/src/modules/gameinput/playstation.rs:863-885`), run the touchpad tracker, store the state, and pick up the latest rumble request (`crates/larp-hle/src/modules/gameinput/playstation.rs:1856-1902`).
5. On exit or disconnect: send a release report (motors off, both triggers `0x05` off, light bar back to default if it was changed), close handles, remove the pad (`crates/larp-hle/src/modules/gameinput/playstation.rs:1904-1932`).

### 5. Report layouts and button map
- Offsets per pad/transport (`report_offsets`, `crates/larp-hle/src/modules/gameinput/playstation.rs:818-827`): DualSense USB 0x01, DualSense Bluetooth full 0x31 (one byte further in), DualSense Bluetooth short 0x01, DualShock 4 0x01 (USB and Bluetooth short), DualShock 4 Bluetooth full 0x11.
- Sticks: 0..255 centred at 127.5, Y flipped so up is positive; triggers 0..255 to 0..1 (`crates/larp-hle/src/modules/gameinput/playstation.rs:872-884`). No dead zone (the game applies its own).
- Buttons (`BUTTONS`, `crates/larp-hle/src/modules/gameinput/playstation.rs:803-815`): Square = X, Cross = A, Circle = B, Triangle = Y, L1 = LB, R1 = RB, **Create/Share = View**, **Options = Menu**, L3/R3 = stick clicks, **touchpad click = View**. D-pad from the hat value, including diagonals (`hat`, `:785-797`). **PS button and mute button are not mapped**.
- Touchpad: see [[larp-hle - gameinput DualSense touchpad and trigger effects]]. In `LARP_DS_TOUCHPAD=split` a click on the right half becomes Menu instead of View (`apply_split_click`, `crates/larp-hle/src/modules/gameinput/playstation.rs:848-853`). Swipes add an 80 ms d-pad pulse merged in `fill_states_at` (`:1274-1285`). Map pan/zoom from the touchpad is computed but **thrown away** in this fork (`crates/larp-hle/src/modules/gameinput/playstation.rs:1881-1884`).

### 6. Output report (rumble, triggers, light bar)
`rumble_report_with_lightbar` (`crates/larp-hle/src/modules/gameinput/playstation.rs:955-1046`):
- DualSense USB report 0x02; Bluetooth 0x31 with a CRC-32 at bytes 74..78 and padded to the device's output length (547 bytes). DualShock 4 USB 0x05, Bluetooth 0x11.
- Motors: the high byte of each 16-bit speed (heavy left, light right).
- DualSense: right trigger effect at common+10, left at common+21, enabled by flags 0x04/0x08; light bar RGB at common+44..46 when set.
- DualShock 4: light bar RGB at common+5..7.

### 7. Adaptive triggers, light bar, PS5 rumble curve, R2 notch
- `LARP_DS_TRIGGERS` (`parse_trigger_setting`, `crates/larp-hle/src/modules/gameinput/playstation.rs:121-154`): unset = **Auto** (on only while a PlayStation pad is connected), `0` off, `1` force on, `2` fixed strong test effect on both triggers, `3` the game's own PS5 presets (brake curve left, rifle right).
- `install_hook` (`crates/larp-hle/src/modules/gameinput/playstation.rs:590-658`): if the vtable slot at RVA 0x65f1cf0 still points to the pad-apply function at RVA 0xc16250 (**build 1.0.2.1 only**), it is redirected to `apply_hook`. It also installs `larp_loader::vehicle_notch` (R2 notch) and `larp_loader::ps5_rumble` (rumble curve), active only while a PlayStation pad is connected (`sync_active_hooks`, `:223-227`), so Xbox pads keep stock rumble.
- `apply_hook` (`crates/larp-hle/src/modules/gameinput/playstation.rs:664-687`): calls the original, then `capture` reads the effect objects the game built (`crates/larp-hle/src/modules/gameinput/playstation.rs:703-781`). Each object's vtable and type getter must lie inside the game image; at most 64 objects. Target 2 = L2, 3 = R2, 4 = light bar (type 1 sets RGB, type 2 resets to default dark blue `[0,0,0x40]`). Effects are decoded and re-encoded by `ps5_trigger`. Each new kind/target pair is logged once.
- What is sent per trigger (`triggers`, `crates/larp-hle/src/modules/gameinput/playstation.rs:401-436`): the game's own effect if it has one on that trigger, else a vibration made from the trigger rumble level `SetRumble` carries (`vibration`, `:490-511`: strength 0..7, frequency 28..80 Hz; `LARP_DS_TRIGGER_RUMBLE=wall` makes it rigid resistance instead). Then scaled by `LARP_DS_TRIGGER_STRENGTH` (strong/medium/weak/off). Nothing is sent while the in-game vibration slider is 0, while exiting, or while disabled.
- A trigger that goes from an effect to "nothing" gets an explicit `0x05` release so it does not stay stiff (`resolve_trigger_transition`, `crates/larp-hle/src/modules/gameinput/playstation.rs:441-455`). A zero-force effect is never sent as an "all zones" effect, which the DualSense would latch stiff (#875, `:500-504`).
- Light bar priority (`lightbar`, `crates/larp-hle/src/modules/gameinput/playstation.rs:563-578`): F10 live choice (not wired in this fork) > `LARP_DS_LIGHTBAR` > the game's live colour. `LARP_DS_LIGHTBAR` accepts `#RRGGBB`, `RRGGBB`, `off`, `blue`, `red`, `amber`/`orange`, `magenta`/`pink`, `white` (`:255-283`).

### 8. Shutdown (`stop_rumble`, `crates/larp-hle/src/modules/gameinput/playstation.rs:1323-1358`)
Sets `RELEASING`, deactivates hooks, clears effects, cancels each reader's pending read so it writes its release report at once, and waits **up to 250 ms** for all readers to finish. Safe to call repeatedly and before anything was started (tests at `:2718-2816`).

### 9. Low frame rates
The reader thread is independent of the frame rate; each report updates the pad's latest state, which the 8 ms hub poll copies. Swipe pulses last 80 ms of wall-clock time; at 12 fps or less (83 ms+ frames) a swipe could be missed by the game. Physical button presses are not tap-retained (see the hub note).

## File by file
- **`crates/larp-hle/src/modules/gameinput/playstation.rs`** (2864 lines): pad ids, trigger/haptics env parsing, title presets (brake curve, rifle, light bar colours), effect state (`HOOKED` from the game, `LEVELS` from SetRumble), intensity scaling, light bar resolution, the vtable hook and effect capture, report parsing, Bluetooth address helpers, CRC-32, output report builders, mode parsing, `present`/`connected`, `in_path`, a test-only `slots` helper, and the Windows `host` module (scan, open, read loop, write, release, `hid_paths`). Tests (from `:2072`): device path recognition, Auto routing with a remapper, slot retention (test helper only), pairing/serial address parsing, USB/Bluetooth/short report parsing for both pads, CRC, report byte positions, trigger encodings and releases, presets, light bar parsing and live override, intensity scaling, idempotent shutdown, plus two `#[ignore]` hardware tests that need a real pad.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `Sony`, `Sony::of` | `crates/larp-hle/src/modules/gameinput/playstation.rs:34`, `:41` | Pad kind from vendor/product |
| `Mode`, `mode` | `crates/larp-hle/src/modules/gameinput/playstation.rs:1075`, `:1108` | `LARP_DUALSENSE` |
| `present`, `connected` | `crates/larp-hle/src/modules/gameinput/playstation.rs:1141`, `:1136` | Is a Sony pad attached (paths only) |
| `parse` | `crates/larp-hle/src/modules/gameinput/playstation.rs:863` | Report bytes to `PadState` |
| `rumble_report_with_lightbar`, `release_report` | `crates/larp-hle/src/modules/gameinput/playstation.rs:955`, `:1051` | Output report bytes |
| `triggers`, `per_trigger`, `resolve_trigger_transition` | `crates/larp-hle/src/modules/gameinput/playstation.rs:401`, `:430`, `:441` | What trigger effects to send |
| `set_levels`, `vibration` | `crates/larp-hle/src/modules/gameinput/playstation.rs:458`, `:490` | SetRumble trigger levels to effects |
| `install_hook`, `apply_hook`, `capture` | `crates/larp-hle/src/modules/gameinput/playstation.rs:590`, `:664`, `:703` | PS5 effect capture from the game |
| `lightbar`, `configured_lightbar` | `crates/larp-hle/src/modules/gameinput/playstation.rs:563`, `:247` | Light bar colour |
| `host::scan`, `host::read`, `host::write` | `crates/larp-hle/src/modules/gameinput/playstation.rs:1574`, `:1710`, `:1540` | Threads and HID I/O |
| `host::stop_rumble` | `crates/larp-hle/src/modules/gameinput/playstation.rs:1323` | Exit cleanup |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `LARP_DUALSENSE` | auto | off / auto / `1` both / native | `crates/larp-hle/src/modules/gameinput/playstation.rs:1110` |
| `LARP_DS_TRIGGERS` | auto | 0 off, 1 on, 2 test, 3 demo | `crates/larp-hle/src/modules/gameinput/playstation.rs:151` |
| `LARP_DS_TRIGGER_STRENGTH` | strong | strong / medium / weak / off scaling of effects | `crates/larp-hle/src/modules/gameinput/playstation.rs:373-377` |
| `LARP_DS_TRIGGER_RUMBLE` | vibration | `wall` = rigid resistance instead of vibration for trigger rumble | `crates/larp-hle/src/modules/gameinput/playstation.rs:482` |
| `LARP_DS_LIGHTBAR` | game's colour | Fixed light bar colour | `crates/larp-hle/src/modules/gameinput/playstation.rs:249` |
| `LARP_PAD_EFFECTS_LOG` | off | Passed to the R2 notch hook for logging | `crates/larp-hle/src/modules/gameinput/playstation.rs:651` |
| `LARP_PAD_SECONDS` | 20 | Hardware test duration only | `crates/larp-hle/src/modules/gameinput/playstation.rs:2838` |
| `SCAN` | 2 s | New pad search interval | `crates/larp-hle/src/modules/gameinput/playstation.rs:1226` |
| `QUIET_MS` | 500 ms | Silence before asking if the pad is still there | `crates/larp-hle/src/modules/gameinput/playstation.rs:1232` |
| `WRITE_MS` | 100 ms | Max wait for an output report | `crates/larp-hle/src/modules/gameinput/playstation.rs:1236` |
| Exit wait | 250 ms | Time allowed for release reports | `crates/larp-hle/src/modules/gameinput/playstation.rs:1328` |
| `APPLY_RVA`, `APPLY_SLOT_RVA`, `IMAGE_MAX` | 0xc16250, 0x65f1cf0, 0xb06c200 | Game build 1.0.2.1 addresses | `crates/larp-hle/src/modules/gameinput/playstation.rs:516-521` |

## Log messages
- `PlayStation pad connected` (path, pad, bluetooth) / `PlayStation pad disconnected` with `why` = exiting, read failed, read nothing, not answering, no event (info).
- `PlayStation pad listed but not answering` (debug): paired but asleep, or adapter without a pad.
- `PlayStation pad already open over the other transport` (info): USB and Bluetooth at once; only one is used.
- `PlayStation pad active: DualSense adaptive triggers, light bar, R2 notch, and PS5 rumble curve enabled` (info).
- `a PlayStation pad rumble report did not go out` (info, once per pad).
- `could not start a PlayStation pad reader` (warn).
- `adaptive triggers: forwarding the title's DualSense effects` / `hooks ready in standby ...` / `disabled (LARP_DS_TRIGGERS=0 or LARP_DUALSENSE=0)` / `the pad apply slot is not this build's` / `could not make the pad apply slot writable`.
- `adaptive triggers: first effect of this kind for this target (0/1 motors, 2 L2, 3 R2, 4 light bar)` (info).
- `DualSense adaptive-trigger release report did not go out` (debug).

## Performance
- Scan thread: every 2 s it enumerates all HID devices through SetupAPI for the whole session, even with no PlayStation pad attached (in Auto mode, once the hub has asked). Background only; typically milliseconds per scan **(unsure)**.
- Reader: one thread per pad, blocked in the kernel between reports. Per report it locks the global pad list twice and the effect/light bar mutexes (`triggers()`, `lightbar()` lock up to four small mutexes, `crates/larp-hle/src/modules/gameinput/playstation.rs:1759-1762`). Output reports are only written when something changed.
- `capture` runs on the game's thread inside the pad-apply call, only when effects are enabled; up to 64 objects with a virtual call each.
- No GPU or video memory use.

## Risks, bugs and oddities
1. **Hook is tied to game build 1.0.2.1** (`crates/larp-hle/src/modules/gameinput/playstation.rs:516-518`). On another build the slot check fails safely and effects simply do not appear. Confidence: high.
2. **Touchpad map pan/zoom is not ported** (`crates/larp-hle/src/modules/gameinput/playstation.rs:1881-1884`): on the map the touchpad does nothing. Confidence: high.
3. The touchpad tracker is always told the settings menu is closed (`false`, `crates/larp-hle/src/modules/gameinput/playstation.rs:1875`) even though the F10 menu exists, so a swipe while F10 is open becomes a d-pad press that can move the menu cursor. Confidence: medium.
4. **Live F10 setters are dead code** in this fork (`set_live_trigger_intensity`, `set_live_lightbar`, `touchpad_map_enabled`, marked `#[allow(dead_code)]`, `crates/larp-hle/src/modules/gameinput/playstation.rs:392`, `:538`, `:1117`): trigger strength and light bar can only be set with environment variables before launch. Confidence: high.
5. Stale doc references to a `generic` HID module that does not exist (`crates/larp-hle/src/modules/gameinput/playstation.rs:20`, `:2002`). Confidence: high.
6. `capture` trusts that object pointers in the list are valid heap memory; only vtables are range-checked (`crates/larp-hle/src/modules/gameinput/playstation.rs:723-745`). A bad pointer from the game would crash. Confidence: low (the game passes its own list).

## How it could be improved
1. **Device-arrival notifications instead of a 2 s SetupAPI scan** [low-end] [stutter]: `CM_Register_Notification` for the HID interface class; no periodic enumeration. Impact: low. Effort: medium.
2. **Wire the live setters into F10** [maintainability]: trigger strength, light bar, haptics mode without restarting. Impact: low (comfort). Effort: small-medium.
3. **Pass the real F10 state to the touchpad tracker** [stability]: use `mnk::menu_open()`. Impact: low. Effort: small.
4. **Port touchpad map pan and pinch zoom** using the existing outputs. Impact: low. Effort: medium.
5. **Map the PS button** to something useful (for example F10 or the performance panel). Impact: low. Effort: small.

## Related
- [[larp-hle - gameinput DualSense touchpad and trigger effects]]
- [[larp-hle - gameinput feedback and haptics (rumble mute, DualSense haptics)]]
- [[larp-hle - gameinput (input hub, polling and readings)]]
- [[larp-hle - gameinput host pad sources (SDL3 and input script)]]
- [[larp-hle - gameinput controls reference (every key, button and hotkey)]]
- [[larp-loader - vehicle_notch]]
- [[larp-loader - ps5_rumble]]
