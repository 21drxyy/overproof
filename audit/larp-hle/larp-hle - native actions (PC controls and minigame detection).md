---
crate: larp-hle
files:
  - crates/larp-hle/src/native_actions.rs (2382 lines)
lines: 2382
tags: [audit, audit/larp-hle, topic/input, topic/keyboard-mouse, topic/control-system]
aliases: [NativeActions, native PC actions, wheel weapon switch, WheelWeaponSwitch, scroll wheel weapon, headlights H, quick throw G, switch shoulder X, dive Ctrl, vehicle aim, RMB car aim, minigame detection, lockpick, hotwire, slim jim, fishing, drill minigame, trigger minigame, radio wheel, right stick context, pad layout, automatic controller layout, AutoPadLayout, joaat, control system]
---
# Native actions: PC-only controls and instant minigame detection

**In one paragraph:** Overproof's mouse-and-keyboard support mostly pretends to be a controller. Some PC actions cannot be expressed that way (scroll wheel to change weapon, H for headlights without ducking, aiming from a car with the right mouse button), and the controller emulation also needs to know immediately when the game hands the right stick to a minigame (lockpicking, hotwiring, fishing, safe cracking) so the mouse can drive the stick instead of the camera. This file hooks the game's per-frame input update and reads the game's own control system (its table of named controls such as `INPUT_JUMP` and the mappings from physical sources to them). It detects the active minigame or trigger context on the same frame, reads which controller button each action is currently mapped to (so keyboard keys follow the in-game Controls preset), and, when "Native PC actions" is on, subscribes the game's keyboard/mouse device and adds new sources to a few chosen mappings so real PC keys trigger them. Only for game build 1.0.2.1.

## At a glance
| | |
|---|---|
| Job | Per-frame: minigame/trigger/radio context, pad layout readout, PC action mapping patches, feeding PC key states into the game's KBM device |
| Runs on | The game's input-update thread, once per game frame (hooked entry of `0x142232ff0`) |
| Hot path? | Yes: every frame it takes the game's control-system lock and scans the source map; every 30 frames (or on a seat change) it collects candidate mappings and patches |
| Depends on | `larp_loader::callhook`, `gameinput::mnk` (settings, key states, mouse buttons, menu state), [[larp-hle - vehicle (seat detection, camera auto-center, cinematic camera)]] (`seat`, `in_world`, `keyboard_driving`, cinematic camera), [[larp-hle - mouselook (1to1 mouse aiming, map and menu mouse)]] (`menu_or_paused`, `radial_wheel_active`), `larp_gpu::pipeline::holding_input` |
| Used by | `apps/larp/src/run.rs:297` (`install_for`), `gameinput::mnk` (`right_stick_context`, `trigger_context`, `pad_layout`, `shoulder_bound`, `note_wheel`, `clear_wheel`), `larp_game::prompts` (key cap layout in tests) |

## How it works

### Install (`install_for`, `crates/larp-hle/src/native_actions.rs:654-701`)
Runs only if mnk returns native-action settings and the hash equals `BUILD`. It compares the prologue bytes of ten game functions (input update, subscribe, lock, unlock, allocator, source-map find-or-insert, list append, mapping constructor, mapping set-active, KBM set-source); any mismatch logs `native actions: prologue mismatch; not installed`. Then it hooks the input update's entry. Note: the hook is installed even when NativeActions is off, because minigame detection and the pad layout are always useful.

### Each frame (`input_update`, `:707-817`)
1. Works out where the player is: `in_world` (not paused per `menu_or_paused`), seat (`None` on foot, Driver, BoatDriver, AircraftPilot, Passenger), `layout_seat` (on foot, or a driver seat with keyboard driving on), and whether vehicle aim is allowed (NativeActions + keyboard driving + driver/boat/passenger seat).
2. If NativeActions is on, `subscribe_keyboard` (`:821-843`): when one of the 8 subscription slots holds a pad (1..0x1f) and a free slot exists, the KBM device is considered subscribed; otherwise it calls the game's `SUBSCRIBE(0)` to subscribe the keyboard device. If the game resets the subscription, slot states are cleared and it re-subscribes.
3. Takes the **game's control-system lock** (`LOCK_FN` on `SYSTEM_LOCK`), and under it:
   - `update_control_indices` (`:886-923`): when the control array pointer/count or the layout seat changes, rebuild caches: index of `INPUT_JUMP`, which controls belong to the layout tables or patch targets, which are known minigame right-stick controls (`MINIGAME_RIGHT_STICK_HASHES`, 58 entries including two unnamed van slim-jim hashes, `:198-259`) and which are normal camera-look controls (`CAMERA_LOOK_RIGHT_STICK_HASHES`, 16, `:267-284`).
   - `scan_minigame_active` (`:1067-1185`): walks every group of the game's source map (up to 4096 groups x 16 records), looking at records keyed by the right stick (0x3012/0x3013), triggers (0x3009/0x300c) and left stick (0x3010/0x3011). For each active mapping (`+0x41 == 1`) whose control is enabled (control flags byte +0x158 bit 2, cleared by the game's `DISABLE_CONTROL_ACTION`):
     - a known minigame control on the right stick -> **Minigame**;
     - otherwise if no camera-look control is active but some other right-stick control is -> the radio station list (`RADIO_STICK_HASH`) gives **Radio**, else **Inferred** (an unknown single-stick minigame);
     - triggers: `INPUT_SCRIPT_LT` on LT and `INPUT_SCRIPT_RT` on RT both active = a scripted trigger pair (workouts); plus one of three drill controls (`DEFAULT_DRILL_SIGNATURE`, found by a contributor) = **Drill**.
   - `MinigameScan::triggers` (`:1038-1053`) turns that into `TriggerContext` Idle/Digital/Drill: only on foot; kept unchanged while F10 or a pause overlay is up; Drill stays confirmed while the pair continues uninterrupted.
   - Context changes are logged and published in atomics (`STICK_CONTEXT`, `TRIGGER_CONTEXT`) read by mnk on its poll thread. `StickContext::resolve` treats Radio as Minigame on foot, but as Radio in a vehicle so the mouse does not keep cycling stations (`:568-577`).
   - Every 30 frames (`SCAN_CADENCE`), or when forced/caches changed, logs each new right-stick control hash seen (up to 64, `log_new_right_stick_controls`, `:1190-1251`) and, if needed, collects candidate mappings (`collect_target_mappings`, `:1299-1365`: from the target controls' own lists and from pad-source records 0x3000..0x3013).
   - **Pad layout** (`read_layout`, `LayoutMasks::resolve`, `:973-1027`): for the current seat, reads which single pad button (0x3000..0x300f, no chord) each key action (`FOOT`, `DRIVING`, `CAR`, `BOAT` tables, `:145-173`) is mapped to right now, preferring the original button; vehicle-specific mappings beat common ones. It recognises the "Standard" on-foot preset (sprint on L3, crouch on B, jump on A) and routes reload to X. The result is a 16-entry permutation packed as 4-bit XOR nibbles in a `u64` tagged with the seat (`PadLayout`, `:606-639`); if it is not a clean permutation, it falls back to identity. mnk uses it so a key labelled "Jump" presses whatever button the game currently uses for jump, and prompts show the right key. Logged as `keyboard controls: active pad sources`.
   - If NativeActions is on and subscribed: `bind_actions` and `sync_created_mappings` (below).
   - Releases the lock.
4. If subscribed, `feed_slots` (below). In an aircraft pilot seat mnk may reserve the wheel for flight (`pilot_native_actions`).

Everything runs inside `catch_unwind`.

### Patching mappings (`bind_actions`, `:1399-1657`)
Nine logical slots (`:287-296`): wheel next/prev on foot, wheel next/prev in the weapon wheel, headlights, quick throw, switch shoulder, dive, vehicle aim. Each slot gets two private source ids: a button source `0x1020 + slot` and a combo source `0x2200 + slot`.
- First call: registers all 18 source records in the game's source map.
- For each candidate mapping whose control is a patch target (`PATCH_TARGETS`, `:299-309`, plus `INPUT_VEH_BOAT_AIM`):
  - **Plain mappings** (vtable `CLASS_PLAIN`): allocate, with the game's own allocator, a copy of the mapping's source set with one extra entry (our button source, the pad entry's mode) and a matching per-entry state array, then swap the pointers in with release fences (state array first, so the count never exceeds it). The old set is not freed (it may be shared).
  - **Steps/threshold mappings**: allocate a same-size copy where each single pad source gets our combo source as its second source.
  - If the mapping is already active, `mirror_active_listing` also lists it under our source record so the game notices it this frame.
  - Each mapping address is remembered with the set pointer we installed (`patched` HashMap) so it is patched once and re-patched only if the game gives it a new set.
- **Created mappings**: `INPUT_NEXT_WEAPON` / `INPUT_PREV_WEAPON` have no console mapping at all; if the control exists and has zero mappings, a new mapping is constructed with the game's constructor in `INPUT_JUMP`'s context (`CREATED_TARGETS`, `:316-319`).
- `sync_created_mappings` (`:1661-1752`) keeps those created mappings active exactly when `INPUT_JUMP` is active (i.e. on foot gameplay), and listed under their source record.

### Feeding key states (`feed_slots`, `:1784-1852`)
Effective only in world, NativeActions on, **our window in front**, F10 closed, and the shader pipeline not holding input. Computes the desired state per slot:
- Scroll wheel: `WM_MOUSEWHEEL` deltas recorded by `note_wheel` become queued notches; each notch is a 100 ms press followed by a 60 ms gap (`WheelPulse`, `:381-464`), max 8 queued, a direction reversal clears the backlog. Wheel down = next weapon (or next item when the weapon wheel is open), up = previous. Not while the cursor is unlocked.
- Headlights, quick throw, switch shoulder, dive: the bound key held (`vk_down`, `:1771-1782`, uses `GetAsyncKeyState`; generic Shift/Ctrl/Alt match either side; F10/Escape ignored while they are closing the menu).
- Vehicle aim: the bound key/mouse button, only seated, not in the weapon wheel, not in the cinematic camera, not in a right-stick minigame, and not forced on-foot mode.
Only changes are sent, through the game's `KBM_SET_SOURCE` on the KBM device, with flags 7 (press) / 0xb (release) for buttons and 3 for combo sources.

### Other exports
`note_wheel`, `clear_wheel` (`:480-494`), `right_stick_context`, `trigger_context`, `pad_layout(seat)`, `shoulder_bound()` (whether SwitchShoulder was wired, so mnk does not also emulate it), `joaat` (Rockstar's Jenkins one-at-a-time hash, lower-cased, `const fn`, `:322-339`).

## File by file
- **`native_actions.rs`**: constants (RVAs, prologues, globals, vtables, control hashes), layout tables, wheel pulse, runtime state, install, the per-frame hook, subscription, control caches, source-map scanning, mapping patching and creation, key feeding. Tests (`:1854-2382`): active single-button source reading and preference; Standard preset routing reload to X and key-cap labels; unusable reload records; other assignments and contexts keep Classic; every combination stays a valid permutation; vehicle layouts never leak to foot; joaat values for all controls and minigame hashes; reserved scroll direction; wheel pulse 100 ms/60 ms timing; context reader on synthetic memory (inactive, known minigame, camera look, unknown single-stick, script-disabled camera, radio priorities); drill trigger pair without stick caches; trigger pair needs both enabled sources; workouts stay Digital until a drill marker; drill confirmation across pauses; radio only suppresses the stick in vehicles.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `install_for` | `crates/larp-hle/src/native_actions.rs:654` | Prologue checks and hook |
| `input_update` | `:707` | Per-frame hook body |
| `subscribe_keyboard` | `:821` | Subscribe the KBM device |
| `update_control_indices` | `:886` | Cache control indices |
| `scan_minigame_active_in_map` | `:1088` | Stick/trigger context from the source map |
| `read_layout`, `LayoutMasks`, `PadLayout` | `:1016`, `:973`, `:606` | Current controller layout readout |
| `collect_target_mappings`, `bind_actions` | `:1299`, `:1399` | Find and patch mappings |
| `sync_created_mappings` | `:1661` | Keep created weapon-cycle mappings active |
| `feed_slots`, `WheelPulse` | `:1784`, `:393` | Send key states to the game |
| `StickContext`, `TriggerContext` | `:558`, `:587` | Published contexts |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `bindings.ini` NativeActions | (mnk) | Enables patching and key feeding; F10 Controls row, live | every frame via `mnk::native_action_settings` |
| `bindings.ini` WheelWeaponSwitch | (mnk) | Scroll wheel weapon cycling | every frame / `note_wheel` |
| Bound keys: Headlights (H), QuickThrow (G), SwitchShoulder (X), Dive (Ctrl), VehicleAim (Mouse2) | per help text | Keys fed into slots | every frame |
| `SCAN_CADENCE` | 30 frames | Mapping rescan period | constant |
| `WHEEL_HOLD_MS` / `WHEEL_GAP_MS` / `WHEEL_QUEUE_MAX` | 100 ms / 60 ms / 8 | Scroll pulse shape | constant |
| No environment variables | | | |

## Log messages
- `native actions: off (no hooks for this build)`, `native actions: prologue mismatch; not installed` (with function name and RVA), `native actions: failed to hook input update; off`.
- `native actions: hooked input update (instant minigame context + surgical PC actions)`.
- `native actions: KBM device subscribed to control system` / `KBM subscription reset by game; re-subscribing`.
- `native actions: right-stick minigame context switched` (context, control hash): useful when the mouse suddenly drives the right stick.
- `native actions: trigger minigame context switched` (Idle/Digital/Drill).
- `keyboard controls: active pad sources` (seat, which buttons sprint/jump/crouch/reload map to).
- `native actions: bound action` (action, source, kind plain/steps/threshold), `created PC-only mapping anchored to INPUT_JUMP`.
- Debug: `observed active right-stick control` (hash, for identifying new minigames), `mapping scan updated`.

## Performance
- **Every frame** the hook takes the game's own control-system lock and scans the entire source map (groups x 16 records x mapping lists) plus a `vehicle::seat()` ECS walk and a `menu_or_paused` check. Likely tens of microseconds (unsure, not measured), but it is spent *holding a lock the game's other threads may need*, on a 6-core CPU where the game is already busy.
- Every 30 frames (1.2-2 s at the owner's 15-25 fps) it also allocates a candidate `Vec` and walks mapping lists; patching allocates small blocks from the game's heap once per mapping.
- `feed_slots` calls `GetForegroundWindow` and up to ~6 `GetAsyncKeyState` per frame. Negligible.
- Memory: replaced source sets are never freed (a few hundred bytes per patched mapping per re-patch); `patched` HashMap grows with mapping addresses. Small.

## Risks, bugs and oddities
1. **Writes into the game's live control structures** (`:1484-1505`, `:1546-1559`) under its lock. Correct for 1.0.2.1 by the tests' layout assumptions, but any mismatch would corrupt input state or crash; `catch_unwind` does not stop access violations. Confidence medium as a latent risk; build hash and prologue checks reduce it.
2. **Per-frame full scan under the game's lock** (`:737-805`, `:1111-1172`). Possible small contention; confidence low-medium.
3. `SCAN_CADENCE` comment assumes ~60 Hz (`:118`); at 20 fps new context mappings are patched up to 1.5 s late (seat changes force a rescan, so the common case is fine). Low.
4. Old source sets are leaked deliberately (`:1480-1483` comment). Low.
5. `subscribe_keyboard` treats "a pad slot plus a free slot" as subscribed (`:826-831`) without confirming the KBM device itself is in a slot. Behaviour proven in play per comments; confidence low that it is wrong.

## How it could be improved
1. **[stutter]** Cache the record addresses of the right-stick, trigger and left-stick keys found in the source map and only rescan the whole map on the 30-frame cadence or when the map's group count/pointer changes; keep per-frame work to those few records. Less time under the game's lock. Impact low-medium, effort medium.
2. **[stutter]** Call `vehicle::seat()` once per frame and pass the result to everything that needs it (mnk also calls it). Impact low, effort small.
3. **[stability]** Free or reuse our own previously installed sets when re-patching a mapping we patched before (we know they are ours from `patched`). Impact low, effort small.
4. **[maintainability]** Move the hash tables (`MINIGAME_RIGHT_STICK_HASHES`, layout tables) into `larp_game` next to the other per-build data, so new minigames are added in one place. Impact low, effort small.
5. **[low-end]** Make `SCAN_CADENCE` time-based (e.g. 500 ms) instead of frame-based so slow machines are not slower to react. Impact low, effort small.

## Related
- [[larp-hle - mouselook (1to1 mouse aiming, map and menu mouse)]]
- [[larp-hle - vehicle (seat detection, camera auto-center, cinematic camera)]]
- [[larp-hle - gameinput (input hub, polling and readings)]], [[larp-hle - gameinput mnk (mouse and keyboard bindings)]] (mnk, the controller emulation that consumes these contexts)
- [[larp-hle - F10 settings menu]] (Native PC actions, Wheel weapon switch, Automatic controller layout rows)
