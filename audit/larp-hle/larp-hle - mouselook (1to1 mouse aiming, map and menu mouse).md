---
crate: larp-hle
files:
  - crates/larp-hle/src/mouselook.rs (2046 lines)
lines: 2046
tags: [audit, audit/larp-hle, topic/input, topic/mouse, topic/camera]
aliases: [mouse aiming, 1:1 mouse, native aim, NativeAim, AimSensitivity, InvertY, raw input, WM_INPUT, raw mouse thread, vodka-raw-mouse, LARP_MOUSE_RAW_THREAD, look_pull, LookInputBlock, map mouse, menu mouse, MenuMouse, hover to select, map drag, map zoom, weapon wheel mouse, minigame camera lock, cursor clip]
---
# Mouse look: 1:1 mouse aiming, map and menu mouse

**In one paragraph:** The console game only understands a controller's right stick for turning the camera, which feels mushy with a mouse. This file hooks the game's own camera-input function (`look_pull`) so that raw mouse movement is added straight to the camera's heading and pitch in radians: one mouse count always turns the same angle, like a PC shooter. It reads the mouse with Windows Raw Input on a dedicated high-priority thread, hides and confines the cursor while playing, and hands the mouse back to the right stick for the weapon wheel and locked-camera minigames. It also makes the game's map and menus usable with a mouse: the map cursor follows the pointer, dragging pans, the wheel zooms about the pointer, and hovering a menu item selects it. Everything is tied to one exact game build (hash `b99f876b...`, version 1.0.2.1).

## At a glance
| | |
|---|---|
| Job | 1:1 camera look from raw mouse counts; cursor capture; map/menu mouse |
| Runs on | Hook bodies on the game's camera thread (`look_pull`, once or twice per camera tick), map thread (map camera getter), UI thread (screens focus loop); raw input on the `vodka-raw-mouse` thread (one wake per mouse report, 1000+ Hz) or on the game window's message pump as fallback; `set_captured` from the input poll |
| Hot path? | Yes, but tiny: per camera update a few atomics, two small mutexes and float math; per raw mouse packet one `GetRawInputData` and an atomic add |
| Depends on | `larp_loader::callhook` (entry hooks, call redirects, return stubs), `crate::modules::gameinput` (aim settings, `menumouse`, `note_input`, F10 state), `larp_gpu::framewarp` (Reflex 2 Frame Warp gets the same counts), [[larp-hle - vehicle (seat detection, camera auto-center, cinematic camera)]] (`note_mouse_motion`) |
| Used by | `apps/larp/src/run.rs:295` (`install_for`), `gameinput::mnk` (capture, routing, `radial_wheel_active`, `camera_locked_for_minigame`, sensitivity setters), [[larp-hle - native actions (PC controls and minigame detection)]], [[larp-hle - vehicle (seat detection, camera auto-center, cinematic camera)]] (`map_active`) |

## How it works

### Installing (`install_for`, `install`)
`install_for` (`crates/larp-hle/src/mouselook.rs:195-207`) only proceeds if mouse-and-keyboard is on (`gameinput::aim_settings()`), its `NativeAim` is not 0, and the image hash equals `BUILD` (`:31`). `install` (`:215-248`) clamps the sensitivity to 0.00005..0.05 rad/count (default 0.0015, `:53`), makes a return stub (`callhook::after_stub(look_returned)`), and hooks the entry of `look_pull` at RVA 0xe4e3d0 after checking its 8-byte prologue (`:34-35`). On success it starts the raw-input thread and, if `menus` (MenuMouse) is on, installs the map and menu hooks.

### Per camera update (`look_entered`, `look_returned`)
1. On entry (`:250-259`) the hook saves the real return address and the `LookInputBlock` pointer (`rcx`) on a thread-local stack and replaces the return address with the stub, so the code runs again *after* the game filled the block.
2. On return (`:261-337`) it restores the real return address (if the stack is empty it aborts the process with `camera hook look_returned lost its return address`, see `abort_lost_return` in [[larp-hle - crate overview]]).
3. **Is look disabled for this block?** Count at +0x34c is 0, or both scales at +0x20/+0x24 or +0x30/+0x34 are 0 (the game zeroes these when it disables camera look, `:272-279`).
4. `TickLock::record` (`:364-387`) decides whether *every* camera block of the current engine tick is locked; only then is the mouse considered "locked by the game" (a secondary idle camera blending in must not lock the live one). Changes are published to Frame Warp (`set_look_locked`) and logged `mouse aiming: LookInputBlock camera-look lock state changed`.
5. If this block is locked, return (discarding queued counts if the whole tick is locked).
6. Zoom scales at +0x30 (heading) and +0x34 (pitch), accepted if 0.02..2.0 else 1.0 (aiming down sights lowers them, so sensitivity follows zoom).
7. `take_delta` (`:390-416`) gets the counts: zero and discard if not captured, right-stick override, stick routing, or the weapon wheel is open. A *second* camera block in the same engine tick (same engine millisecond within 50 ms, or within 1.5 ms) reuses the first block's counts instead of draining fresh ones (`share_latched`, `:342-360`), so two blending cameras turn together. Otherwise `RAW_DELTA.take` drains the accumulated counts, with staleness rules (`LookMotion::take`, `:126-135`): if the camera has not run for **250 ms or more** (`MINIGAME_LOCK_US`) the counts are dropped; if it has not run for over 100 ms (`STALE_US`) *and* the last mouse packet is also older than 100 ms they are dropped. A fresh drain tells Frame Warp the input was consumed.
8. Writes heading += -dx x sens x zoomX and pitch += -dy x sens x zoomY (inverted if InvertY), replacing NaN with the delta, and marks the block's input as fresh (+0x8c = 1.0, +0x90 = engine ms, +0x94 = 1) like a pad would (`:319-336`).

Mouse counts are kept as two i32s packed in one `AtomicU64` (`AtomicPair`, `:63-102`) so x and y are always added and drained together without diagonal tearing.

### Capturing the cursor (`set_captured`)
Called every input poll by gameinput (`:493-521`). When capturing, it clips the cursor to the client area inset by 1 pixel (`ClipCursor`); when releasing, it drops all queued counts and releases the clip. Whether to capture (focus, F10 closed, in world, not paused) is decided in gameinput using `menu_or_paused` below.

### Reading the mouse (Raw Input)
- **Dedicated thread** (`start_raw_input_thread`, `:551-702`): named `vodka-raw-mouse`, priority ABOVE_NORMAL, creates a message-only window (class `VodkaRawMouseInput`), registers the mouse with `RIDEV_INPUTSINK` (receives input even without focus), and runs `GetMessageW`. Mouse reports then arrive in real time instead of in a batch when the game pumps its messages once per frame, which caused periodic zero-delta frames and double-delta jumps at locked frame rates. A 1-second timer checks the process's raw-mouse registration still points at this window (`raw_mouse_still_ours`, `:756-773`); if another component (an overlay, a mod) re-registered the mouse, the thread exits and the game-window path takes over. Startup waits up to 500 ms for the thread to report.
- **Fallback** (`window_message`, `:778-793`): if the thread is off or gave up, raw input is registered on the game window when it is in front, and `WM_INPUT` messages from the game's pump are read.
- `raw_input` (`:807-847`): reads the `RAWINPUT`, ignores absolute (tablet) motion, tells the vehicle code there was mouse motion (auto-center hold), switches on-screen prompts to keyboard/mouse only for a packet of at least 4 counts (so bumping the desk does not flip prompts), and adds the counts either to `STICK_DELTA` (when routed to the right stick) or to `RAW_DELTA` plus Frame Warp's record. With Frame Warp active the add is serialized with the drain using the `LATCH` mutex.
- `LARP_MOUSE_RAW_THREAD=0/off/false/no` disables the dedicated thread (`:523-528`).

### When the mouse is not the camera's
- `set_right_stick_override` (holding the RightStickMouse key for carjacking/lockpicking/fishing) and `set_stick_routed` (weapon wheel, Alt, locked-camera minigames) send counts to `STICK_DELTA`, drained by mnk with `take_stick_delta` and turned into right-stick deflection (`:420-438`). Each switch clears queued motion so the camera does not jump.
- `camera_locked_for_minigame` (`:443-452`): true when captured and either every look block is locked or `look_pull` has not run for 250 ms.
- `radial_wheel_active` (`:906-928`): reads game globals (frontend active, user/menu/system pause flags, local player) and the HUD manager's sorted component table (binary search by joaat hash, `hud_comp_visible` `:855-886`) for the quick-select (weapon/radio wheel) component, excluding pause and shop menus.
- `menu_or_paused` (`:933-979`) returns why the mouse is not for the camera: `map`, `frontend`, `user_pause`, `menu_pause`, `sys_pause`, `no_local_player`, `pause_menu`, `shop_menu`, `extra_pause`, `modal`; `None` in the world (weapon wheel counts as world).

### Map mouse (`install_menus`, `map_*`)
Hooks (all prologue-checked, `:1728-1794`): map input handler update entry, bind, unbind, destructor; a call redirect around the map's "get camera" call (`MAP_GET_CAM_SITE`) with a return stub; and a redirect of the map's cursor re-centre call.
- `map_active` (`:1157-1173`): the handler has the right vtable, its behaviour is active and input bound, it updated within 250 ms, and its camera widget is visible with a viewport.
- After the map gets its camera (`map_cam_returned`, `:1346-1441`), while `ui_mode() == Map` and the map is not opening:
  - **cursor follow**: make sure the map cursor exists (calls the game's init/set-active), unlock it from blips (+0x48b = 2), set its normalized position to the mouse's;
  - **drag pan**: cancel the camera's pan lerp, cast both cursor points onto the map plane with the game's `screen_norm_to_world` and add the world difference (`drag_world_delta`, `:1305-1335`, `MAP_DRAG_SENS = 2.5` = 1:1), or fall back to pixels rotated by the map heading over its zoom (`drag_pixels_delta`, `:1338-1344`); then the game's own post-drag, idle reset and "panned" helpers;
  - **wheel zoom**: factor 1.24 per 120-unit notch (clamped to 12 notches) about the cursor via the game's `zoom_step_pivot`; in an interior map, wheel-down exits the interior unless the game locks it.
- `map_center_cursor_before` (`:1232-1250`) replaces the map's own re-centring position with the mouse position.

### Menu hover-to-select (`ui_screens_before`)
Hooked at the entry of the game's screens focus loop (`UI_SCREENS_LOOP`, `:1657-1722`), only in `UiMode::Menu` and only when the cursor moved (`mm::take_hover_if_moved`). For each focus controller or manager screen it converts the normalized cursor into the root widget's coordinates, walks its focus tree (`walk_focus`, depth 6) and list widgets (`hovered_list_item`, depth 5), and picks the **smallest** visible focusable widget or list item under the cursor. It then calls the game's own set-target / process-focus functions so the game selects that item. Two guards: rows only partly inside a scrolled list's clip (2 px slack) are ignored so the list does not auto-scroll back and forth under a still cursor (`rect_inside`, `:1506-1511`); in lists that use the selectable-row highlight child (vtable `ROW_HIGHLIGHT_VTABLE`), header/separator rows without it are skipped (`row_has_highlight`, `:1513-1533`).

`ui_mode()` (`:1064-1072`) is `None` if menu mouse is off or F10 is open, `Map` on the map, `Menu` on any pause/menu screen, else `None`.

## File by file
- **`mouselook.rs`**: all of the above. Tests (`:1814-2046`): slow camera ticks (100-130 ms frames from issue #824) still get recent motion; stale motion and long camera gaps do not jump; `mouse_owner` logic; live Raw Input registration follows the last window; the real raw thread hands over when another window takes the mouse (end-to-end, ~2 s); `rect_inside` slack; `AtomicPair` sign handling; latch sharing rules; `TickLock` with live/idle block orders, missing and paused engine clocks.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `install_for`, `install` | `crates/larp-hle/src/mouselook.rs:195`, `:215` | Gate and install the look hook |
| `look_entered`, `look_returned` | `:250`, `:261` | Entry/return hook bodies; inject counts |
| `take_delta`, `LookMotion`, `AtomicPair` | `:390`, `:107`, `:63` | Count accumulation, staleness, sharing |
| `TickLock` | `:364` | "Every block this tick is locked" detector |
| `set_captured` | `:493` | Cursor clip/release |
| `start_raw_input_thread`, `raw_input` | `:551`, `:807` | Raw Input reading |
| `radial_wheel_active`, `menu_or_paused`, `ui_mode` | `:906`, `:933`, `:1064` | Game-state queries |
| `map_cam_returned` | `:1346` | Map cursor/drag/zoom |
| `ui_screens_before`, `walk_focus`, `hovered_list_item` | `:1657`, `:1596`, `:1535` | Menu hover-select |
| `install_menus` | `:1728` | Map and menu hooks |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `bindings.ini` `NativeAim` | on | 0 = aim through the right stick instead | `install_for` |
| `bindings.ini` `AimSensitivity` | 0.0015 rad/count | Clamped 0.00005..0.05; live via F10 / `[` `]` (`set_sensitivity`) | install, live |
| `bindings.ini` `InvertY` | off | Live via `set_invert_y` | install, live |
| `bindings.ini` `MenuMouse` | (mnk's) | Installs map/menu hooks | install |
| `LARP_MOUSE_RAW_THREAD` | on | `0/off/false/no` disables the dedicated raw-input thread | `start_raw_input_thread` |
| `STALE_US` | 100 ms | Drop motion if both camera and mouse idle this long | constant |
| `MINIGAME_LOCK_US` | 250 ms | Camera gap that drops motion / means "locked camera" | constant |
| `RAW_OWNER_CHECK_MS` | 1000 ms | Ownership check period | constant |
| `MAP_UPDATE_STALE_US` | 250 ms | Map counts as open after last update | constant |
| `MAP_DRAG_SENS` | 2.5 | Map drag 1:1 | constant |
| Zoom factor | 1.24 per notch | Map wheel zoom | `map_cam_returned` |

## Log messages
- `mouse aiming: through the right stick (NativeAim = 0)` / `(no look hook for this build)`: not installed.
- `mouse aiming: 1:1 through the title's look (released on its menus, F10 and the weapon wheel)`: installed (with address, sensitivity, invert).
- `mouse aiming: not in, ...`: stub or prologue failure.
- `mouse aiming: dedicated raw-input thread active (decoupled from game window pump)` / `... unavailable; falling back ...` / `... timed out starting ...` / `... disabled (LARP_MOUSE_RAW_THREAD=0) ...`.
- `mouse aiming: another component took the raw mouse input ...` (with window class), `... was unregistered by another component ...`: an overlay or mod took Raw Input; game-window path used.
- `mouse aiming: raw mouse input registered on the game window` / `... not registered`.
- `mouse aiming: LookInputBlock camera-look lock state changed` (locked = true/false).
- `camera hook look_returned lost its return address` (error, then abort): crash case.
- `menu mouse: the map is open, its cursor follows the mouse`, `menu mouse: map cursor, drag and wheel zoom hooked`, `menu mouse: hover-to-select on the title's menus hooked`, and the various `menu mouse: no ...` warnings when code bytes differ.

## Performance
- Per camera update: a thread-local push/pop, two mutex locks (`TICK_LOCK`, `LATCH`), a handful of float ops. Microseconds; irrelevant to frame time.
- The raw thread wakes on every mouse report (1000 Hz mice = 1000 wakes/s, 8000 Hz = 8000). Each wake is a `GetRawInputData` copy and an atomic CAS. On a 6-core CPU this is well under 1% of a core, but at 8 kHz polling it becomes noticeable scheduler traffic (unsure of exact cost). ABOVE_NORMAL priority means it pre-empts game workers briefly.
- `menu_or_paused` / `radial_wheel_active` do a binary search of the HUD table each call; called a few times per poll. Cheap.
- Menu hover walks the focus trees only when the cursor moved.
- `set_captured` calls `GetClientRect`, `ClientToScreen` x2, `ClipCursor` every poll while captured: small syscalls, harmless.

## Risks, bugs and oddities
1. **Mouse movement during a hitch of 250 ms or more is thrown away** (`crates/larp-hle/src/mouselook.rs:129`). On a stutter-prone PC, a loading hitch makes the camera ignore the flick the player did during it. Deliberate (prevents a huge jump after cutscenes), confidence high.
2. **All addresses are for one game build**. Prologues are checked before hooking, but data offsets (block +0x34c, HUD table, map camera fields) are not. A different build is refused by the hash check, so risk is low.
3. `catch_unwind` around raw pointer writes (`:319`, `:1380`, `:1670`) does not catch access violations; a stale pointer would still crash. `ptr_ok` only checks range and alignment. Confidence medium as a theoretical risk.
4. The raw thread registers with `RIDEV_INPUTSINK`, so counts are received while unfocused; they are only kept when `CAPTURED` (`:537`), so no leak. OK.
5. If two things fight for Raw Input (some overlays re-register every second), the thread gives up once and never comes back (`:654-666`); the fallback path then depends on the game's message pump, reintroducing frame-batched input. Confidence medium.
6. `install_for` uses exact string equality for the hash while `native_actions` uses case-insensitive and `vehicle` a 16-char prefix. Inconsistent, low impact.

## How it could be improved
1. **[stutter]** After a long camera gap, keep the motion but clamp it (e.g. to a maximum angle) instead of dropping it, or scale `MINIGAME_LOCK_US` with recent frame time; cutscene protection can use the existing lock detection. Impact medium (feel during hitches), effort small.
2. **[low-end]** Coalesce raw input on the thread for very high polling rate mice (e.g. drain with `GetRawInputBuffer` in batches) to cut wakes at 4-8 kHz. Impact low-medium, effort small.
3. **[stability]** Verify a few data fields (e.g. block layout sanity values) at first use and disable the hook with a log line rather than writing into unexpected memory. Impact low, effort small.
4. **[maintainability]** Share the build hash check and the duplicated global RVAs (`UI_FRONTEND_ACTIVE`, pauses, `LOCAL_PLAYER`) with `vehicle.rs`, which repeats them. Impact low, effort small.
5. **[stability]** Re-try the dedicated raw thread when the competing registration goes away, instead of giving up for the session. Impact low, effort small.

## Related
- [[larp-hle - native actions (PC controls and minigame detection)]]
- [[larp-hle - vehicle (seat detection, camera auto-center, cinematic camera)]]
- [[larp-hle - F10 settings menu]] (Aim sensitivity / Invert Y rows)
- [[larp-hle - gameinput (input hub, polling and readings)]], [[larp-hle - gameinput mnk (mouse and keyboard bindings)]] (mnk, menumouse)
- [[larp-gpu - framewarp]]
