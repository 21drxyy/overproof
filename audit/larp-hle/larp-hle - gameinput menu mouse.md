---
crate: larp-hle
files:
  - crates/larp-hle/src/modules/gameinput/menumouse.rs (522 lines)
lines: 522
tags: [audit, audit/larp-hle, topic/input, topic/keyboard-mouse, topic/menus]
aliases: [menu mouse, mouse on menus, map mouse, map drag, map zoom wheel, waypoint click, cursor on map, UiMode, MenuMouse]
---
# Mouse on the game's menus and map

**In one paragraph:** When the game shows a menu or the map, the mouse should behave like a mouse, not a camera. This file (ported from Darner) shows the system cursor, tells the menu code where it points (so the item under it gets selected), and turns clicks and the wheel into controller presses: **left click = A, right click = B, wheel = d-pad up/down, side buttons = LB/RB**. On the map, dragging with the left or middle button pans the map 1:1, the wheel zooms around the cursor, a left click without dragging is A (set waypoint), right click B, middle click X.

## At a glance
| | |
|---|---|
| Job | Mouse messages to menu/map actions and a small pad state |
| Runs on | Game window thread (`window_message`); gameinput poll (`pad`); the game's menu/map threads read the cursor, drag and zoom through [[larp-hle - mouselook]] |
| Hot path? | No |
| Depends on | `crate::mouselook` (UI mode, `map_zoom_hooked`), `larp_gpu::pipeline::holding_input` |
| Used by | [[larp-hle - gameinput mnk (mouse and keyboard bindings)]] (`window_message`, `pad`, `cancel`), [[larp-hle - gameinput (input hub, polling and readings)]] (`on_pad_activity`), [[larp-hle - mouselook]] |

## How it works
1. **Mode** (`UiMode`, `crates/larp-hle/src/modules/gameinput/menumouse.rs:26-32`): None (world, F10, or hooks missing), Menu, Map. Any mode change resets state so a button held across it is never a click (`Ui::sync`, `:253-261`).
2. **Window messages** (`window_message`, `crates/larp-hle/src/modules/gameinput/menumouse.rs:290-399`):
   - Mouse move: stores the cursor normalised 0..1 to the client area and bumps a hover counter so menus select the item under it (`take_hover_if_moved`, `:76-79`). On the map, the mouse only takes the map cursor after at least 2 px of real movement (so a resting Windows cursor does not steal it from a gamepad user) (`note_move_xy`, `:228-244`).
   - Left down: menus send an A pulse immediately; on the map, the click is decided on **button-up** (no drag past 4 px = A pulse = waypoint) (`:340-354`).
   - Drag (left or middle held, past 4 px): accumulated pixel deltas and normalised positions for the map to pan (`Held::moved`, `:145-162`; `DragStep`, `take_drag`).
   - Middle click on map = X pulse. Right click = B (pulse plus held). Side buttons = LB / RB.
   - Wheel: on the map with the zoom hook, the raw delta goes to `take_zoom_wheel` (zoom around cursor); otherwise notches are queued (max ±16) (`:384-395`).
   - While the GPU layer holds input for shader compiling, button-downs and the wheel are ignored (so they cannot fire after the hold), but releases still count (`ignored_while_held`, `:280-285`).
3. **Pad each poll** (`pad`, `crates/larp-hle/src/modules/gameinput/menumouse.rs:404-453`): click pulses last **80 ms**; left button held = A on menus; right = B; side buttons = shoulders; each wheel notch = a **70 ms** press then a **40 ms** gap: d-pad up/down on menus, or RT (in) / LT (out) on the map when the zoom hook is absent. Physically released buttons are let go even if the window missed the button-up (`poll_buttons`, `:198-215`), except map clicks, which follow message order (#218).
4. **Controller takes over**: any real pad press clears the map cursor and pending wheel so the pad navigates the map again (`on_pad_activity`, `:112-122`). Losing focus or opening F10 cancels any gesture (`cancel`, `:106-108`).

### Low frame rates
Menu clicks are 80 ms pulses and wheel notches 70 ms on / 40 ms off, in wall time, and they are **not** tap-retained (menus are outside on-foot gameplay). At 15 fps (66 ms frames) a 40 ms gap can fall between two reads, so two fast notches may read as one long press and scroll one item instead of two; below ~12 fps an 80 ms click could in rare cases be missed. **(unsure)** how often this is noticed in practice. Cursor position and map drag are read directly, so they are unaffected.

## File by file
- **`crates/larp-hle/src/modules/gameinput/menumouse.rs`** (522 lines): UI mode, cursor/hover/zoom/drag shared state, held-button and drag logic, window message handling, the per-poll pad. Tests: a poll seeing the release before the button-up still keeps the map click; queued drags and lost releases do not set waypoints; a menu hold ends when the up is lost; presses and wheel wait out the pipeline hold but releases do not; a stationary mouse does not steal the map cursor and a pad press takes it back.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `UiMode` | `crates/larp-hle/src/modules/gameinput/menumouse.rs:26` | None / Menu / Map |
| `window_message` | `crates/larp-hle/src/modules/gameinput/menumouse.rs:290` | Mouse messages |
| `pad` | `crates/larp-hle/src/modules/gameinput/menumouse.rs:404` | Pulses to a pad state |
| `cursor_norm`, `take_hover_if_moved`, `take_drag`, `take_zoom_wheel`, `map_cursor_active` | `:71`, `:76`, `:96`, `:91`, `:82` | Read by mouselook's menu/map hooks |
| `on_pad_activity`, `cancel` | `:112`, `:106` | Hand back to the pad; drop gestures |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| bindings.ini `MenuMouse` | 1 | Turns this behaviour on (read by mouselook) | `crates/larp-hle/src/modules/gameinput/mnk.rs:1019` |
| `PULSE` | 80 ms | Click pulse | `crates/larp-hle/src/modules/gameinput/menumouse.rs:43` |
| `WHEEL_PULSE` / `WHEEL_GAP` | 70 / 40 ms | Wheel notch timing | `crates/larp-hle/src/modules/gameinput/menumouse.rs:45-46` |
| `DRAG_THRESHOLD_SQ` | 16 (4 px) | Drag start | `crates/larp-hle/src/modules/gameinput/menumouse.rs:35` |
| `MAP_CURSOR_ACTIVATE_SQ` | 4 (2 px) | Mouse takes the map cursor | `crates/larp-hle/src/modules/gameinput/menumouse.rs:41` |

## Log messages
None.

## Performance
Negligible: one mutex per window message and per poll. No GPU use.

## Risks, bugs and oddities
1. Fixed-length pulses not retained across slow frames (see above). Confidence: medium.
2. Wheel queue is ±16 notches, so a fast spin on a long list is truncated (`:393`). Confidence: high, low impact.

## How it could be improved
1. **Route menu pulses through tap retention** (hold until read, then release for one read) [low-end]. Impact: low-medium at 15-25 fps. Effort: small-medium.
2. **Reuse this drag/zoom path for the DualSense touchpad** on the map [maintainability]. Impact: low. Effort: medium.

## Related
- [[larp-hle - mouselook]]
- [[larp-hle - gameinput mnk (mouse and keyboard bindings)]]
- [[larp-hle - gameinput controls reference (every key, button and hotkey)]]
