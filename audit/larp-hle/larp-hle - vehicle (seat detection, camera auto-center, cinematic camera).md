---
crate: larp-hle
files:
  - crates/larp-hle/src/vehicle.rs (948 lines)
lines: 948
tags: [audit, audit/larp-hle, topic/input, topic/vehicles, topic/camera]
aliases: [VehicleAutoCenter, auto-center, vehicle camera, F8, keyboard driving, KeyboardDriving, seat detection, driver seat, boat, aircraft, passenger, wheelchair, cinematic camera, camCinematicDirector, camFollowAutoCenter, ECS]
---
# Vehicle: seat detection, camera auto-center and cinematic camera

**In one paragraph:** Keyboard driving needs to know where the player sits: on foot, driving a car, a boat, an aircraft, or as a passenger, because W/S, Space and Q/E mean different things in each. This file reads that from the game's entity-component memory each time it is asked. It also fixes a console habit that feels wrong with a mouse: the game swings the vehicle camera back behind the car almost immediately after you look around. In **auto** mode the camera stays where the mouse put it for 1.5 seconds after the last mouse movement (like GTA V on PC); **off** never re-centres, **on** is the stock console behaviour; F8 cycles the mode. Finally it tells whether the cinematic camera is active, so Space and the mouse buttons can go back to their pad meanings. Build 1.0.2.1 only.

## At a glance
| | |
|---|---|
| Job | Seat classification, auto-center hold, cinematic camera detection, keyboard-driving flag |
| Runs on | `seat()` / `in_world()` / cinematic queries: whoever calls (mnk poll thread, native actions input thread, auto-center hook). Auto-center hook: the game's camera thread, once per follow-camera update in a vehicle |
| Hot path? | Moderately: `seat()` is called several times per frame and walks ECS tables each time |
| Depends on | `larp_loader::callhook`, `gameinput::mnk::vehicle_settings`, [[larp-hle - mouselook (1to1 mouse aiming, map and menu mouse)]] (`map_active`; it calls `note_mouse_motion`) |
| Used by | `apps/larp/src/run.rs:296` (`install_for`), `gameinput::mnk`, [[larp-hle - native actions (PC controls and minigame detection)]], [[larp-hle - F10 settings menu]] (Keyboard driving and Vehicle auto-center rows) |

## How it works

### Install (`install_for`, `crates/larp-hle/src/vehicle.rs:231-253`)
Needs mnk's vehicle settings (mouse-and-keyboard on) and an image hash starting with `b99f876b74d4a77f`. Stores the base (so keyboard driving can be toggled live), the configured auto-center mode, keyboard driving if enabled, and installs the auto-center hook: a redirect of the call at `0x1407c5ee1` to `camFollowAutoCenter::Update` (`0x140b69900`) with a return stub (`install_auto_center`, `:257-288`).

### Auto-center hold
- `ac_entered` (`:290-303`): before the game's update, `auto_center_state` (`:319-337`) decides to bypass when the mode says so (`should_bypass_auto_center_at`, `:158-166`: Off always, On never, Auto if the last mouse motion is under 1.5 s old), the call's flag byte is 0, the pointer is sane and the player is seated. It reads the current heading and pitch through the pointers at +0xd8/+0xe0 and remembers them (thread-local stack) with the real return address.
- `ac_returned` (`:305-315`): after the update ran, `hold_auto_center` (`:358-374`) writes the saved heading and pitch back to the output (+0xe8 pointer and +0xf0), puts its four damped springs at rest at those values (`reset_spring`, `:343-351`) and zeroes +0x178, without touching internal pointers at +0x138..+0x178 (tested). Net effect: the game's update runs but its re-centring is undone.
- Mouse motion timestamps come from `note_mouse_motion` (`:145-151`), called by the raw mouse reader.
- `cycle_auto_center` (F8, `:179-202`) goes auto -> off -> on -> auto and logs `vehicle controls: camera auto-center cycled (F8)`. `set_auto_center_mode` is the F10 setter.

### Seat detection (`seat`, `:397-440`)
If not in play (`in_play`, `:376-388`: map closed, no frontend, no user/menu/system pause, a local player exists) -> `None`. Otherwise:
1. Local player ped at global `LOCAL_PLAYER`; its ECS handle at +0x9c.
2. `vehicle_ped_is_in` (`:608-634`): the ped's vehicle component (0x47; flag 0x20 and vehicle at +0x898) or an alternative component (0x46; bit at +0xdb2, vehicle at +0xda0). ECS lookups go through a per-entity component map and pools (`ecs_slot_with_size`, `:510-542`), all pointer- and bounds-checked.
3. `is_driver_of` (`:656-672`): the vehicle's seat component (via the global component registry), its driver seat index, the ped reference in that seat resolved through the ped pool (`ped_from_pool_ref`, `:574-606`), compared to the player.
4. Driver: wheelchairs (tag `wheelchair` in the vehicle's tag bitset, `veh_has_tag` `:682-728`) count as **Passenger** so on-foot aim/shoot stays; otherwise `classify_driver_seat` (`:674-680`) by vehicle type at model info +0x1dc: plane/heli/blimp -> AircraftPilot, boats (9..11) -> BoatDriver, everything else (car, quad, bike, bicycle, train) -> Driver. Not the driver -> Passenger.
Changes are logged at debug (`vehicle controls: seat changed`) and wheelchair entry at info.

### Cinematic camera
`is_cinematic_camera_active` (`:479-492`): true if either cinematic director (globals `0x098c1470`, `0x098c1478`) is dominant or rendering (render state < 3 and not paused), or if the dominant director is anything other than the gameplay director (`non_gameplay`). `is_true_cinematic_camera_active` (`:496-508`) excludes the last case (scripted minigame directors). mnk uses these to give Space back to Auto Drive and LMB/RMB to RT/LT for the cinematic "SPEED 1/2/3" prompts.

### Keyboard driving flag
`keyboard_driving()` / `set_keyboard_driving()` (`:218-227`); setting only works once installed.

## File by file
- **`vehicle.rs`**: RVAs and offsets, `AutoCenterMode` (parse accepts off/0/false/no/never, auto/delay/pc, on/1/true/yes/stock), `Seat`, the auto-center hook, `in_world`, `seat`, cinematic detection, ECS helpers, wheelchair tag lookup. Tests: seat classification by vehicle type; auto mode timing and F8 cycling; spring reset leaves internal pointers alone; cinematic detection against a fake memory arena; wheelchair tag bitset with bounds (manager limit, element size).

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `AutoCenterMode` | `crates/larp-hle/src/vehicle.rs:84` | off / auto / on |
| `Seat` | `:123` | None, Driver, BoatDriver, AircraftPilot, Passenger |
| `install_for`, `install_auto_center` | `:231`, `:257` | Install |
| `ac_entered`, `ac_returned`, `hold_auto_center` | `:290`, `:305`, `:358` | Auto-center bypass |
| `seat`, `in_world` | `:397`, `:391` | Where the player is |
| `is_cinematic_camera_active`, `is_true_cinematic_camera_active` | `:479`, `:496` | Camera director checks |
| `veh_has_tag` | `:682` | Vehicle tag bitset lookup |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `bindings.ini` VehicleAutoCenter | auto | off/auto/on; F8 and F10 change it live | install, live |
| `bindings.ini` KeyboardDriving | (mnk) | Enables per-seat keyboard driving; F5 toggles on-foot mode (mnk) | install, live |
| `AUTO_CENTER_IDLE_DELAY_US` | 1.5 s | Hold after last mouse motion in auto | constant |
| No environment variables | | | |

## Log messages
- `vehicle controls: not for this build, keyboard driving and auto-center stay off` (warn).
- `vehicle controls: keyboard driving on (W/S gas/brake, Space handbrake / boat jump, Q/E aircraft yaw, F5 on-foot toggle)`.
- `vehicle controls: camera auto-center hook installed (F8 cycles auto/off/on)` / `auto-center not hooked ...` / `auto-center call not hooked, stock auto-center stays`.
- `vehicle controls: camera auto-center cycled (F8)`.
- `vehicle controls: wheelchair detected, keeping on-foot LT/RT aim and shoot`.
- Debug: `seat changed`, `cinematic camera changed`.
- `camera hook ac_returned lost its return address` (then abort).

## Performance
- `seat()` does roughly 15-25 pointer reads, and while driving a linear search of the tag table (up to 8192 hashes) for the wheelchair tag, **every call**. It is called from several places per frame (native actions, mnk, the auto-center hook). Still microseconds, but repeated.
- The auto-center hook runs once per follow-camera update; small.

## Risks, bugs and oddities
1. Hard-coded ECS offsets for one build; guarded by the hash prefix and pointer checks (`ptr_ok`), but a mismatched read could still fault. Low.
2. The build check uses a 16-hex-char prefix (`:24`, `:235`) while other files compare the full hash. Low.
3. `seat()` recomputes everything each call, including the wheelchair tag search. Low cost, easy to cache.
4. `is_cinematic_camera_active` counts any non-gameplay dominant director as cinematic (`:470-472`), which is intended for minigame cameras but could misfire in other scripted cameras. Low.

## How it could be improved
1. **[stutter]** Cache `seat()` per frame (store frame counter + result in atomics) and cache the wheelchair tag's bit index once (it is a fixed hash). Impact low, effort small.
2. **[maintainability]** Share the pause/frontend globals and the build check with `mouselook.rs`. Impact low, effort small.
3. **[visual]** Make the 1.5 s auto-center delay configurable in bindings.ini/F10 (players differ). Impact low, effort small.

## Related
- [[larp-hle - mouselook (1to1 mouse aiming, map and menu mouse)]]
- [[larp-hle - native actions (PC controls and minigame detection)]]
- [[larp-hle - gameinput (input hub, polling and readings)]], [[larp-hle - gameinput mnk (mouse and keyboard bindings)]] (mnk keyboard driving)
- [[larp-hle - F10 settings menu]]
