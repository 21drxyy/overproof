---
crate: larp-hle
files:
  - crates/larp-hle/src/modules/gameinput/touchpad.rs (913 lines)
  - crates/larp-hle/src/modules/gameinput/ps5_trigger.rs (396 lines)
lines: 1309
tags: [audit, audit/larp-hle, topic/input, topic/dualsense]
aliases: [touchpad, DualSense touchpad, swipe, touchpad swipe d-pad, split click, LARP_DS_TOUCHPAD, pinch zoom, adaptive trigger encoding, trigger effect, Feedback effect, Weapon effect, Vibration effect, Slope, MultiFeedback, trigger intensity, LARP_DS_TRIGGER_STRENGTH]
---
# DualSense touchpad gestures and adaptive-trigger effect encoding

**In one paragraph:** Two helpers for [[larp-hle - gameinput playstation (DualSense and DualShock 4 over HID)]]. `touchpad.rs` decodes finger positions from DualSense and DualShock 4 reports and turns quick swipes into d-pad presses (up/down/left/right), optionally makes a click on the right half of the pad act as Menu, and computes map pan and pinch zoom (not used in this fork). `ps5_trigger.rs` translates the PS5 build's trigger-effect objects (resistance, weapon "click", vibration, slopes) into the 11 bytes the DualSense understands, and scales them by the strength setting.

## At a glance
| | |
|---|---|
| Job | Touch decoding and gestures; trigger-effect decode/encode/scale |
| Runs on | The PlayStation pad reader thread (per report); the game's thread inside the effect hook (`decode`/`encode`) |
| Hot path? | Per HID report, tiny work |
| Depends on | nothing outside gameinput |
| Used by | [[larp-hle - gameinput playstation (DualSense and DualShock 4 over HID)]] |

## How it works

### Touchpad (`touchpad.rs`)
- **Modes** (`LARP_DS_TOUCHPAD`, `parse_mode`, `crates/larp-hle/src/modules/gameinput/touchpad.rs:76-100`): `0/off/false/no` = Off (the physical click still sends View); `map` = map gestures only; `split` = everything plus the right-half click as Menu; anything else (default, `on`, `1`, `auto`) = Full (map gestures + gameplay swipes).
- **Decoding** (`parse_report`, `crates/larp-hle/src/modules/gameinput/touchpad.rs:176-228`): DualSense USB bytes 33..41, Bluetooth 34..42, surface 1920x1080; DualShock 4 USB count at byte 33 (up to 3 packets of 9 bytes), Bluetooth count at byte 35 (up to 4), surface 1920x943. Each point: active bit, 7-bit finger id, 12-bit x and y (`decode_point`, `:153-161`). A DualShock 4 report with zero packets yields an explicit empty frame so state resets (`:190-197`).
- **Tracker** (`TouchpadTracker::update`, `crates/larp-hle/src/modules/gameinput/touchpad.rs:303-404`):
  - Settings menu open: cancel everything, suppress until all fingers lift.
  - Map opened or closed: cancel gestures, suppress until lift (so a finger held across the change does nothing).
  - Split mode: the half is **latched at the moment of the click** so sliding the finger while holding the click cannot flip View/Menu (`:343-355`).
  - A physical click cancels gestures.
  - All fingers lifted: re-arm.
  - Map open: one finger pans (after 1.2% travel dead zone), two fingers pinch-zoom (after 2.5% change, 1100 wheel units per full width, emitted in steps of at least 15) (`handle_map_pan`, `handle_map_pinch`, `:406-483`).
  - Gameplay (map closed, Full/Split): a single-finger swipe within **450 ms** travelling at least **28% of the width** (horizontal) or **32% of the height** (vertical), and 1.6x more along its axis than across, emits one d-pad pulse; then a 150 ms cooldown; one swipe per touch. Using two fingers disables swipes until all fingers lift (`handle_gameplay_swipe`, `:485-533`).
- **Pulse length** `PULSE_DURATION` = 80 ms (`crates/larp-hle/src/modules/gameinput/touchpad.rs:32`), chosen to register at 30 fps.

### Trigger effects (`ps5_trigger.rs`)
- `decode` (`crates/larp-hle/src/modules/gameinput/ps5_trigger.rs:236-266`): the game's effect kinds 2 Off, 3 Feedback, 4 Weapon, 5 Vibration, 7 MultiFeedback, 8 Slope, 9 MultiVibration, values from the object's +0x10.
- `encode` (`crates/larp-hle/src/modules/gameinput/ps5_trigger.rs:134-232`): DualSense modes 0x21 (zone resistance), 0x25 (weapon: start/end zone mask + strength), 0x26 (zone vibration with frequency at byte 9), 0x05 (off). Each of 10 zones has a 3-bit strength (1-8 stored as 0-7). An effect with no active zone or zero frequency/strength becomes 0x05 off.
- `Intensity` and `scale_encoded` (`crates/larp-hle/src/modules/gameinput/ps5_trigger.rs:11-94`): Strong unchanged; Medium = about 2/3 strength; Weak = about 1/3; every active zone stays at least 1 so effects never latch at 0; Off returns all zeros (the pad loop then sends a release).

### Low frame rates
Swipe pulses are wall-clock (80 ms). At 15-25 fps (40-66 ms frames) the game sees at least one frame of it; below about 12.5 fps a swipe could be missed. Gestures themselves are evaluated per HID report, independent of the frame rate.

## File by file
- **`crates/larp-hle/src/modules/gameinput/touchpad.rs`** (913 lines): mode parsing, report decoding for both pads and transports, the gesture tracker. Tests (`:536-913`): mode parsing, DualSense/DualShock 4 USB and Bluetooth decoding, zero-count reset before a split click, swipe thresholds/slow drags/cooldown, map pan and pinch, split-click latching, multi-touch and settings suppression.
- **`crates/larp-hle/src/modules/gameinput/ps5_trigger.rs`** (396 lines): intensity enum and parser, encoded-effect scaling, `Trigger` model, encoder and decoder. Tests: encodings checked against bytes tested on a pad, decoding of the game's kinds, intensity parsing and scaling.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `TouchpadMode`, `mode` | `crates/larp-hle/src/modules/gameinput/touchpad.rs:55`, `:96` | `LARP_DS_TOUCHPAD` |
| `parse_report` | `crates/larp-hle/src/modules/gameinput/touchpad.rs:176` | Report to touch frames |
| `TouchpadTracker::update` | `crates/larp-hle/src/modules/gameinput/touchpad.rs:303` | Gestures to `TouchOutput` |
| `Trigger`, `encode`, `decode` | `crates/larp-hle/src/modules/gameinput/ps5_trigger.rs:98`, `:134`, `:236` | PS5 effect model and bytes |
| `Intensity`, `scale_encoded` | `crates/larp-hle/src/modules/gameinput/ps5_trigger.rs:11`, `:66` | Strength scaling |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `LARP_DS_TOUCHPAD` | full | off / map / full / split | `crates/larp-hle/src/modules/gameinput/touchpad.rs:98` |
| `LARP_DS_TRIGGER_STRENGTH` | strong | parsed here, read in playstation.rs | `crates/larp-hle/src/modules/gameinput/ps5_trigger.rs:19`, `crates/larp-hle/src/modules/gameinput/playstation.rs:373` |
| Swipe thresholds | 0.28 x, 0.32 y, ratio 1.6, max 450 ms, cooldown 150 ms | Gameplay swipes | `crates/larp-hle/src/modules/gameinput/touchpad.rs:47-51` |
| Pan / pinch | 0.012, 0.025, 1100, step 15 | Map gestures | `crates/larp-hle/src/modules/gameinput/touchpad.rs:35-44` |
| `PULSE_DURATION` | 80 ms | Swipe d-pad press length | `crates/larp-hle/src/modules/gameinput/touchpad.rs:32` |

## Log messages
None.

## Performance
Negligible: a few comparisons per HID report, all on the pad reader thread; no allocation (`TouchPackets` is a fixed array, `crates/larp-hle/src/modules/gameinput/touchpad.rs:135-151`).

## Risks, bugs and oddities
1. Map pan/zoom outputs are computed but discarded by the caller (`crates/larp-hle/src/modules/gameinput/playstation.rs:1881-1884`). Confidence: high.
2. The settings-open input is always `false` from the caller, so the F10 suppression path in `update` never runs in this fork (`crates/larp-hle/src/modules/gameinput/playstation.rs:1875`). Confidence: high.
3. Swipe pulses are fixed-length, not "until the game read it". Confidence: high; impact only below ~12 fps.
4. `encode` for `Slope` computes a fractional slope and rounds; an `end_strength` of 0 past the end zone leaves zones disabled. Fine as tested. Confidence: low concern.

## How it could be improved
1. **Frame-aware swipe pulses** [low-end]: hold the d-pad pulse until the hub reports a read (as `taps` does). Impact: low-medium at very low fps. Effort: small-medium.
2. **Hook up map pan/zoom** through the mouse map path in [[larp-hle - gameinput menu mouse]] (`DragStep`, zoom wheel). Impact: low. Effort: medium.
3. **Pass the real F10 state** (`mnk::menu_open()`). Impact: low. Effort: small.

## Related
- [[larp-hle - gameinput playstation (DualSense and DualShock 4 over HID)]]
- [[larp-hle - gameinput controls reference (every key, button and hotkey)]]
