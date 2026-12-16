---
crate: larp-hle
files:
  - crates/larp-hle/src/modules/gameinput.rs (2895 lines)
lines: 2895
tags: [audit, audit/larp-hle, topic/input, topic/controller, topic/latency]
aliases: [gameinput, gameinput.dll, GameInputCreate, input hub, controller input, gamepad emulation, XInput, poll thread, input poll, rumble thread, keyboard fallback, LastInput, auto-switching prompts, View+Menu chord, F9 performance panel, F11 alert key, LARP_INPUT_SCRIPT, LARP_DUALSENSE, AutoHid, HidPresses, remapper detection]
---
# GameInput: the input hub (one pad and one keyboard for the game)

**In one paragraph:** The Xbox game asks Microsoft's `gameinput.dll` for controllers and the keyboard. Overproof replaces that DLL with this file. It always shows the game exactly **two devices that never disconnect**: one gamepad and one keyboard. Behind that single gamepad, a background thread wakes every 8 ms, reads up to four real controllers (through SDL3 or XInput), any PlayStation pad read straight over USB/Bluetooth, the keyboard, and the mouse-and-keyboard bindings, merges them into one pad state, and stores a new "reading" whenever something changed. The game then asks for the newest reading once per frame. This file also routes rumble back to the right physical controller, owns the hotkeys F9 (performance panel) and F11 (performance alert), feeds the F10 settings menu, and hands the right stick to the frame-warp feature.

## At a glance
| | |
|---|---|
| Job | Emulate `gameinput.dll` (ordinal 1, `GameInputCreate`) with one merged gamepad and one keyboard; route rumble; drive menu/hotkeys |
| Runs on | "gameinput: poll" thread every 8 ms; "gameinput: rumble" thread every 8 ms; "gameinput: empty slots" thread every 1 s (XInput only); the title's own threads when it calls reading functions |
| Hot path? | Yes, mildly: the title calls `current_reading` every frame; the poll thread runs 125 times a second for the whole session |
| Depends on | [[larp-hle - gameinput host pad sources (SDL3 and input script)]], [[larp-hle - gameinput playstation (DualSense and DualShock 4 over HID)]], [[larp-hle - gameinput mnk (mouse and keyboard bindings)]], [[larp-hle - gameinput input timing (taps and latency stats)]], [[larp-hle - gameinput feedback and haptics (rumble mute, DualSense haptics)]], [[larp-hle - gameinput menu mouse]], [[larp-hle - settings]] (F10 menu), [[larp-gpu - pipeline]] (input hold while shaders compile), [[larp-gpu - framewarp]], [[larp-gpu - overlay]] |
| Used by | The title (through the export table, `crates/larp-hle/src/modules/mod.rs:46`), `apps/larp/src/run.rs:200-252` (prompt icons at start, DualSense hook install), shutdown paths in `kernel.rs`, `lifecycle.rs`, `d3d12x.rs` |

## How it works

### 1. Start-up: the title asks for the input object
- `GameInputCreate` is the DLL's only export, by ordinal `#1` (`crates/larp-hle/src/modules/gameinput.rs:2030`, registered at `crates/larp-hle/src/modules/gameinput.rs:2625-2635`). It installs the mouse-and-keyboard window-message handler (`crates/larp-hle/src/modules/gameinput.rs:2032`) and writes out a pointer to one static object.
- The first touch of `HUB` builds everything (`crates/larp-hle/src/modules/gameinput.rs:2024`): pick the host source (`host()`, `crates/larp-hle/src/modules/gameinput.rs:2014-2022`): **SDL3 if `SDL3.dll` loads and starts, otherwise XInput** (with the warning "host pads: from XInput, which sees no DualShock 4 or DualSense"). Then `script::wrap` optionally layers an input script on top (`LARP_INPUT_SCRIPT`).
- `Hub::start` (`crates/larp-hle/src/modules/gameinput.rs:1783-1808`) registers the stats report and the present callback, does one poll immediately (so the first frame sees connected pads), then spawns two threads:
  - **poll thread** ("gameinput: poll"): `sleep(8 ms)` then `poll()` forever (`crates/larp-hle/src/modules/gameinput.rs:1790-1797`). It calls `placement::title_thread()` first (CPU placement shared with title threads; see [[larp-hle - placement]]).
  - **rumble thread** ("gameinput: rumble"): `sleep(8 ms)` then `rumble()` forever (`crates/larp-hle/src/modules/gameinput.rs:1798-1806`).

### 2. The two devices the game sees
- `PAD = 0`, `KEYBOARD = 1`, `DEVICES = 2` (`crates/larp-hle/src/modules/gameinput.rs:87-89`). Device ids are `"larp"` + index (`crates/larp-hle/src/modules/gameinput.rs:1576-1580`).
- The pad advertises 2 rumble motors, or 4 (adds trigger motors) when the DualSense hooks are enabled (`crates/larp-hle/src/modules/gameinput.rs:1588-1592`).
- A device is "connected" from the first poll on and never goes away, so the game never sees a pad disconnect even when you unplug, swap slots or the pad sleeps (header comment `crates/larp-hle/src/modules/gameinput.rs:1-15`).

### 3. One poll, step by step (`Hub::poll`, `crates/larp-hle/src/modules/gameinput.rs:1838-1896`)
1. Lock the source and read **4 host slots** (`source.pad(slot)`), whether each slot is a PlayStation pad, the script overlay on slot 0, and the **keyboard** (`crates/larp-hle/src/modules/gameinput.rs:1841-1855`). Time waited and keyboard-query time go to stats.
2. **PlayStation HID sampling** (`auto.sample_into`, `crates/larp-hle/src/modules/gameinput.rs:887-904`): reads native DualSense/DualShock 4 reports unless `LARP_DUALSENSE=0` or SDL already owns a PlayStation pad (so the same pad is never read twice).
3. Decide **rumble targets** for this poll (`crates/larp-hle/src/modules/gameinput.rs:1857-1867`, `motor_targets` at `crates/larp-hle/src/modules/gameinput.rs:995-1020`).
4. Work out which device was used (`host_activity`, `select_host_pads`, `crates/larp-hle/src/modules/gameinput.rs:957-986`); remember it for **auto-switching button prompts** (`note_input`, `LAST_INPUT`, `crates/larp-hle/src/modules/gameinput.rs:150-234`). Any real pad press also hands the map cursor back to the pad (`menumouse::on_pad_activity`) and, the first time, disables the fixed keyboard fallback (`HOST_PAD_USED`, `crates/larp-hle/src/modules/gameinput.rs:1877-1880`).
5. **Merge the pads** (`joined_input`, `crates/larp-hle/src/modules/gameinput.rs:948-955`, `merged`, `crates/larp-hle/src/modules/gameinput.rs:350-365`): every button held on any pad; each trigger = the furthest pressed; each stick = whichever is pushed furthest (by squared length). So a second controller lying on the desk does no harm.
6. Build the menu "back" info and the **View+Menu chord** (both on the same physical pad = F10; `crates/larp-hle/src/modules/gameinput.rs:527-529`, `crates/larp-hle/src/modules/gameinput.rs:1891`).
7. Run **layer hotkeys and the F10 menu** (`hotkeys_and_menu`, `crates/larp-hle/src/modules/gameinput.rs:407-415`): F9, then the settings menu, then F11 (see section 6).
8. `State::poll` (`crates/larp-hle/src/modules/gameinput.rs:1936-1961`): if the GPU layer is **holding input while it compiles pipelines** (`larp_gpu::pipeline::holding_input()`), the game gets a pad at rest and no keys (`crates/larp-hle/src/modules/gameinput.rs:1942-1943`). Otherwise add the keyboard/mouse "typed" pad: from `bindings.ini` (`mnk::sample`) if that is on; else the fixed fallback table, but only until a real pad has been used (`crates/larp-hle/src/modules/gameinput.rs:1948-1953`). The typed pad passes through **tap retention** (`taps.poll`, `crates/larp-hle/src/modules/gameinput.rs:1957`), then is laid on top of the real pad (`with_keys`, `crates/larp-hle/src/modules/gameinput.rs:369-380`: buttons OR'ed; a key-driven stick or trigger replaces the pad's value while held).
9. `State::update` (`crates/larp-hle/src/modules/gameinput.rs:1965-2009`) creates a **new reading only if the value changed** (sequence number +1, timestamp in microseconds since start), keeps the last **32 readings** per device (`HISTORY`, `crates/larp-hle/src/modules/gameinput.rs:92`), and queues "connected" callbacks.
10. Callbacks are delivered outside the lock (`deliver`, `crates/larp-hle/src/modules/gameinput.rs:1901-1926`).

### 4. What the game calls (the COM-style tables)
- Input object table `INPUT`, 22 slots (`crates/larp-hle/src/modules/gameinput.rs:2426-2449`): `GetCurrentTimestamp`, `GetCurrentReading`, `GetNextReading`, `GetPreviousReading`, `GetTemporalReading`, callbacks, find-device functions. Dispatcher and aggregate devices return `E_NOTIMPL` (`crates/larp-hle/src/modules/gameinput.rs:2387-2394`). Reading callbacks are accepted but **never called** (`crates/larp-hle/src/modules/gameinput.rs:2268-2281`), because the title polls.
- `current_reading` (`crates/larp-hle/src/modules/gameinput.rs:2082-2125`): returns the newest reading of the asked kind. After a successful pad read it tells the tap tracker what the game saw (`state.taps.read(pad)`, `crates/larp-hle/src/modules/gameinput.rs:2121-2123`) so retained key taps are consumed exactly once.
- `relative` (next/previous, `crates/larp-hle/src/modules/gameinput.rs:2167-2220`) only walks the reference reading's own device (documented shortcut). A reference older than the 32 kept readings gives `REFERENCE_TOO_OLD`.
- Device table `DEVICE`, 21 slots (`crates/larp-hle/src/modules/gameinput.rs:2505-2527`): only info, status and **SetRumble** (slot 0x50) work. Battery, force feedback, haptics, power-off, raw access: `E_NOTIMPL` with a warning.
- Reading table `READING`, 25 slots (`crates/larp-hle/src/modules/gameinput.rs:2597-2623`): reference counting, kind, sequence, timestamp, device, key count/state, gamepad state. Mouse, touch, motion, wheel, arcade/flight stick report nothing.
- Device-change callbacks (`register_device`, `crates/larp-hle/src/modules/gameinput.rs:2287-2336`): with blocking enumeration the callback runs on the caller's thread before returning; with async enumeration on the next poll. `unregister_callback` waits for a running callback with a timeout (`crates/larp-hle/src/modules/gameinput.rs:2359-2384`).

### 5. Rumble (SetRumble to the motors)
- The game calls `set_rumble` with four levels: low motor, high motor, left trigger, right trigger (`crates/larp-hle/src/modules/gameinput.rs:2467-2495`). If the in-game "Vibration & Haptics Strength" is 0, nothing happens (`Feedback::enabled`). Trigger levels go to the DualSense trigger code (`playstation::set_levels`). Motor levels are packed into one 64-bit atomic mailbox and the call **returns at once**: the real (possibly slow) hardware call is done by the rumble thread.
- The rumble thread (`Hub::rumble`, `crates/larp-hle/src/modules/gameinput.rs:1811-1831`) takes the newest request, and if the request or the target list changed, first **stops motors on any target that is no longer active**, then sends the request to the current targets (`motor_updates`, `crates/larp-hle/src/modules/gameinput.rs:1025-1041`).
- Targets (`motor_targets`, `crates/larp-hle/src/modules/gameinput.rs:995-1020`): in **Auto** mode exactly one target (the host slot last pressed, else the first HID PlayStation pad, else the first connected host slot), so you never get double rumble from a pad seen twice (physical + virtual). In Native mode only HID pads (falls back to all host slots if none report). In Both/Off: all 4 host slots plus all HID pads.

### 6. Hotkeys handled here
| Key | Effect | Where |
|---|---|---|
| F9 | Show/hide the performance panel; the game never sees F9 | `crates/larp-hle/src/modules/gameinput.rs:384-393` |
| F10 | Open/close the settings menu (via `settings::input_with_pad_ids`) | `crates/larp-hle/src/modules/gameinput.rs:535-547` |
| View + Menu (both on one pad) | Same as F10; the menu owns the press until both are released | `crates/larp-hle/src/modules/gameinput.rs:527-529`, `crates/larp-hle/src/modules/gameinput.rs:701-703` |
| F11 | Dismiss the performance advisor's alert for the session, or (with `perf_alerts = always`) hide/show the limiter bar. The game keeps F11 if no alert was shown. While F10 is open, F11 goes to the menu's key rebinding instead | `crates/larp-hle/src/modules/gameinput.rs:395-428` |
| F7 | First-person toggle action for the menu code; always removed from the keys the game sees | `crates/larp-hle/src/modules/gameinput.rs:537`, `crates/larp-hle/src/modules/gameinput.rs:683` |
| F6 / F8 (diagnostics builds only) | F6 captures next frame; F8 toggles the pass recorder while it is on | `crates/larp-hle/src/modules/gameinput.rs:502-522` |
| In the F10 menu | Arrows / d-pad / left stick (past 0.5) move; Enter / A confirm; Esc / B back; Tab and PgDn / RB next page; PgUp / LB previous page | `crates/larp-hle/src/modules/gameinput.rs:532-572` |

While the F10 menu is open the game receives **a pad at rest and no keys** (`crates/larp-hle/src/modules/gameinput.rs:709-711`). When closing it, the closing key (F10/Esc/B) is filtered out until released so the game does not also get it (`filter_menu_input`, `crates/larp-hle/src/modules/gameinput.rs:682-687`). The menu-open flag is published as `mnk::MENU_OPEN`. Every poll also sets `framewarp::set_menu_locked(menu or hold)` and, outside the menu, feeds the right stick to frame warp (`record_stick`) and whether you are in a vehicle (`crates/larp-hle/src/modules/gameinput.rs:707-719`).

### 7. Keyboard fallback (only when bindings.ini is off)
If mouse-and-keyboard bindings are off (`LARP_MNK=0`, `Enabled = 0`, or a broken file), a fixed table drives the pad (`FALLBACK_BUTTONS`, `crates/larp-hle/src/modules/gameinput.rs:97-112`; `fallback`, `crates/larp-hle/src/modules/gameinput.rs:324-344`): Esc=Menu, Tab=View, Enter=A, Backspace=B, X=X, Y=Y, arrows=d-pad, Q=LB, E=RB, F=left stick click, H=right stick click, W/A/S/D left stick, I/J/K/L right stick, Z=LT, C=RT. It turns off for the rest of the session the first time a real pad presses anything.

### 8. PlayStation pad beside a virtual Xbox pad: "Auto" routing
Remappers such as Steam Input or DS4Windows show a DualSense *also* as a virtual Xbox pad, sometimes with buttons remapped (A sent as B, a button sent as a trigger). In `LARP_DUALSENSE` Auto mode (the default) both the HID report and the host slots are read, and `AutoHid` decides who owns each press:
- `HostOverlap` (`crates/larp-hle/src/modules/gameinput.rs:748-776`) detects a new host button or trigger edge (trigger change > 0.25) and keeps it "recent" for two polls.
- `HidPresses` (`crates/larp-hle/src/modules/gameinput.rs:782-860`) **holds every new HID button or trigger press for two polls (~16 ms)** to see whether a host translation of it appears. If one does, the HID press is dropped (the remapper's version wins). Sticks are never delayed. Trigger peaks are replayed so a fast trigger tap is not lost.
- `route` (`crates/larp-hle/src/modules/gameinput.rs:906-945`) also chooses the rumble owner (the host slot last pressed, or the HID pad after independent HID activity).
- With no host pad connected the filter flushes immediately (no delay) (`crates/larp-hle/src/modules/gameinput.rs:828-836`).
- `Native` mode hides all host pads while a HID pad reports (`select_host_pads`, `crates/larp-hle/src/modules/gameinput.rs:978-981`). `Both` overlays the first HID pad on the host pads with `with_keys` (`crates/larp-hle/src/modules/gameinput.rs:953`).

### 9. XInput host source (`mod host`, `crates/larp-hle/src/modules/gameinput.rs:2638-2840`)
- Used only when SDL3 is not available. Slots that had no pad are re-asked on a separate thread every second because XInput can take **up to 67 ms** on an empty slot (`crates/larp-hle/src/modules/gameinput.rs:2659-2681`, `crates/larp-hle/src/modules/gameinput.rs:2731-2741`). The poll thread only asks connected slots.
- Raw values, **no dead zone** (the game applies its own): sticks / 32767, triggers / 255 (`crates/larp-hle/src/modules/gameinput.rs:2700-2715`).
- Keyboard: when one of the process's windows is in front, every virtual key 0x08..0xFE except generic Shift/Ctrl/Alt is queried with `GetAsyncKeyState` (`crates/larp-hle/src/modules/gameinput.rs:2787-2797`): **247 calls per poll**. Scan codes come from `MapVirtualKeyW`, with the 0xE0 extended prefix for arrows, navigation keys, numpad divide, Windows keys, right Ctrl/Alt (`extended_scan_code`, `crates/larp-hle/src/modules/gameinput.rs:2844-2854`). No characters are filled in (code point 0).
- Rumble: `XInputSetState` on connected slots only (`crates/larp-hle/src/modules/gameinput.rs:2767-2783`).

### 10. How input timing interacts with low frame rates
- The poll runs on its own thread every 8 ms regardless of frame rate. At the owner's 15-25 fps (40-66 ms per frame) there are 5-8 polls per frame, but the game reads only the **current** reading once per frame (stats documentation, `crates/larp-hle/src/modules/gameinput/stats.rs:9-14`).
- **Keyboard and mouse presses are protected**: `taps` keeps an unread press for up to 1 s and shows it to the next read, then shows a release (see [[larp-hle - gameinput input timing (taps and latency stats)]]). This is how a quick key tap "waits out a hitch".
- **Controller presses are not protected by taps**: physical/HID pad buttons go into the reading directly (`with_keys(pad, &typed)`, `crates/larp-hle/src/modules/gameinput.rs:1958`). A controller button pressed and released entirely between two frame reads can be missed (for example a 30 ms tap at 20 fps). **(unsure)** how often this happens in practice: human button taps are usually 60-120 ms.
- With a DualSense plus a connected Xbox/virtual pad in Auto mode, every new DualSense button/trigger press is delayed by ~16 ms (two polls) by `HidPresses`. That is small next to a 50 ms frame.
- The rumble mailbox keeps only the newest request, so a burst of rumble changes within 8 ms collapses into one (`crates/larp-hle/src/modules/gameinput.rs:1812`).

## File by file
- **`crates/larp-hle/src/modules/gameinput.rs`** (2895 lines): the whole `gameinput.dll` emulation: constants and button bits, `PadState`/`KeyState` layouts (checked to be 28 and 12 bytes, `crates/larp-hle/src/modules/gameinput.rs:300`), last-input tracking, `Packets` edge logging, keyboard fallback, pad merging, F9/F11/diagnostics hotkeys, F10 menu routing, Auto HID routing (`HostOverlap`, `HidPresses`, `AutoHid`), rumble targets, the `Hub` with its poll and rumble threads, all COM tables, the XInput source (`mod host`) and the extended scan code helper. Tests in the file cover: F11 vs other hotkeys and vs the F10 menu (run in a child process), View+Menu chord edges equal to F10 edges, menu back sources, filtering of closing inputs, ~20 Auto-HID scenarios (remapped taps, slow trigger squeezes, unplugging between taps, rumble ownership, explicit modes), Native mode selection, only successful current reads consuming a tap, key state order, and extended scan codes.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `GameInputCreate` | `crates/larp-hle/src/modules/gameinput.rs:2030` | The DLL export; returns the static input object |
| `PadState` | `crates/larp-hle/src/modules/gameinput.rs:117` | One gamepad state: 14 button bits, triggers 0..1, sticks -1..1 (up positive) |
| `merged` | `crates/larp-hle/src/modules/gameinput.rs:350` | Joins several pads into one |
| `with_keys` | `crates/larp-hle/src/modules/gameinput.rs:369` | Lays the keyboard/mouse pad on top of the real pad |
| `fallback` / `FALLBACK_BUTTONS` | `crates/larp-hle/src/modules/gameinput.rs:324` / `:97` | Fixed keyboard-to-pad table when bindings.ini is off |
| `hotkeys_and_menu`, `menu_input`, `menu_held` | `crates/larp-hle/src/modules/gameinput.rs:407`, `:690`, `:532` | F9, F10 menu routing, F11 |
| `HostOverlap`, `HidPresses`, `AutoHid` | `crates/larp-hle/src/modules/gameinput.rs:748`, `:782`, `:863` | Remapper-aware routing of PlayStation HID input |
| `motor_targets`, `motor_updates` | `crates/larp-hle/src/modules/gameinput.rs:995`, `:1025` | Which controller rumbles; stop old targets first |
| `Hub::start`, `Hub::poll`, `Hub::rumble` | `crates/larp-hle/src/modules/gameinput.rs:1783`, `:1838`, `:1811` | Threads and the per-poll pipeline |
| `State::poll`, `State::update` | `crates/larp-hle/src/modules/gameinput.rs:1936`, `:1965` | Pipeline-hold gate, typed pad, readings history |
| `current_reading`, `relative`, `temporal_reading` | `crates/larp-hle/src/modules/gameinput.rs:2082`, `:2167`, `:2240` | What the title calls each frame |
| `set_rumble` | `crates/larp-hle/src/modules/gameinput.rs:2467` | Title rumble request into the mailbox |
| `host::Host`, `host::keys` | `crates/larp-hle/src/modules/gameinput.rs:2723`, `:2787` | XInput pads and keyboard polling |
| `last_input`, `xinput_connected` | `crates/larp-hle/src/modules/gameinput.rs:232`, `:174` | For auto-switching prompt icons (`apps/larp/src/run.rs:200-211`) |
| `install_dualsense_triggers`, `shutdown`, `stop_playstation_rumble` | `crates/larp-hle/src/modules/gameinput.rs:196`, `:219`, `:206` | Installs DualSense hooks; stops rumble/triggers/haptics on exit |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `LARP_INPUT_SCRIPT` | unset | Plays a script of pad presses on slot 0 | `crates/larp-hle/src/modules/gameinput/script.rs:309` (wrapped at `crates/larp-hle/src/modules/gameinput.rs:2024`) |
| `LARP_DUALSENSE` | auto | Off / Auto / Both (`1`) / Native: how HID PlayStation pads mix with host pads | `crates/larp-hle/src/modules/gameinput/playstation.rs:1110`, used at `crates/larp-hle/src/modules/gameinput.rs:1840` |
| `[picture] perf_alerts` (settings.ini) | (see [[larp-gpu - overlay]]) | With `always`, F11 hides/shows the limiter bar | used by advisor; tested `crates/larp-hle/src/modules/gameinput.rs:471` |
| `POLL` | 8 ms | Poll and rumble thread period | `crates/larp-hle/src/modules/gameinput.rs:93` |
| `HISTORY` | 32 readings | Readings kept per device for next/previous lookups | `crates/larp-hle/src/modules/gameinput.rs:92` |
| `EMPTY_SLOT_RECHECK` | 1 s | How often empty XInput slots are re-asked | `crates/larp-hle/src/modules/gameinput.rs:2662` |
| `TRIGGER_DOWN` | 128/255 | Trigger counts as "down" in edge log lines | `crates/larp-hle/src/modules/gameinput.rs:2666` |
| Activity threshold | 0.25 | Stick/trigger past this counts as "pressed" (prompts, overlap) | `crates/larp-hle/src/modules/gameinput.rs:133`, `:762` |
| Menu stick threshold | 0.5 | Left stick acts as d-pad in F10 | `crates/larp-hle/src/modules/gameinput.rs:563` |
| Test-only | `LARP_TEST_ALERT_KEY_MENU`, `LARP_MNK`, `LARP_MNK_BINDINGS` | Child-process test isolation | `crates/larp-hle/src/modules/gameinput.rs:449-457` |

## Log messages
- `GameInputCreate: called` (debug): the title created the input object.
- `host pads: from XInput, which sees no DualShock 4 or DualSense: <why>` (warn): SDL3.dll missing or failed; pads come from XInput.
- `input edge: host slot N buttons 0x.. -> 0x.., triggers down ... packet number up N` (debug): every button press/release seen on a host slot, with the log's timestamp, for latency checks (`crates/larp-hle/src/modules/gameinput.rs:272-279`).
- `input: a pad is in use, keyboard fallback disabled` (debug): first real pad press.
- `native PlayStation input` with `active=true/false` (info): Native mode switched between HID and host pads.
- `input device: connection changed` (debug): the virtual pad/keyboard came up.
- `input: device callback registered` (debug).
- `input: QueryInterface not implemented`, `input: reading callbacks are never called`, `input: dispatcher not implemented`, `input: aggregate device not implemented`, `input device: method not implemented slot=0x..` (warn): the title called something not emulated; normally harmless.

## Performance
- Poll thread: 125 wakeups/s. Each poll locks the source mutex, reads 4 slots, does ~247 `GetAsyncKeyState` calls when focused (about 31,000 calls per second), allocates a new `Vec<KeyState>` each poll, and locks the state mutex. A new heap `Reading` is allocated only when the state changed (`crates/larp-hle/src/modules/gameinput.rs:1976-1994`). Likely well under 1% of one core, but it never sleeps longer. **(unsure)** of exact cost on the 5600G.
- Rumble thread: 125 wakeups/s, almost always returns early (`crates/larp-hle/src/modules/gameinput.rs:1819-1821`).
- The title's `current_reading` takes the state mutex and two stats mutex locks per call. Contention with the poll thread is tiny.
- No GPU or video memory use. Nothing here is affected by the GPU being the bottleneck, except that low frame rates mean the title samples input less often (see section 10).

## Risks, bugs and oddities
1. **Controller taps are not retained across slow frames**, only keyboard/mouse taps are (`crates/larp-hle/src/modules/gameinput.rs:1957-1958`). A very short controller press between two frame reads can be lost at 15-25 fps. Confidence: medium (depends on how short real presses are).
2. **Both mode only uses the first HID PlayStation pad for input** (`reports.first()`, `crates/larp-hle/src/modules/gameinput.rs:1871`), but sends rumble to all HID pads (`crates/larp-hle/src/modules/gameinput.rs:1019`). A second DualSense in Both mode does nothing. The test-only `playstation::slots` helper (`crates/larp-hle/src/modules/gameinput/playstation.rs:1160`) shows a slot-assignment design that is not used in real code. Confidence: medium.
3. In **diagnostics builds**, F6 both captures a frame (`crates/larp-hle/src/modules/gameinput.rs:504`) and toggles the mouse cursor unlock in `mnk` (window-message path, `crates/larp-hle/src/modules/gameinput/mnk.rs:2925`). Confidence: high, but diagnostics builds only.
4. `GetNextReading`/`GetPreviousReading` without a device only walk the reference reading's device (documented shortcut, `crates/larp-hle/src/modules/gameinput.rs:2187-2189`). Fine for this title; another title could break. Confidence: high.
5. Trigger motors from `SetRumble` are only used for DualSense trigger vibration; SDL's trigger rumble (Xbox One/Series impulse triggers) is never asked (`crates/larp-hle/src/modules/gameinput.rs:2464-2466`). Xbox impulse-trigger rumble is lost. Confidence: high.
6. Keyboard reads report no characters (code point 0, `crates/larp-hle/src/modules/gameinput.rs:2823-2825`). If the title ever needs typed text (naming a save, a search box) it would get nothing. **(unsure)** whether the title needs it.

## How it could be improved
1. **Retain controller taps like keyboard taps** [low-end] [stutter]: run the merged physical pad's digital buttons through a `Taps` tracker (the same 1 s keep, release-before-repress logic) so a short press between two 50 ms frames is never lost. Impact: medium-high at 15-25 fps. Effort: medium (must not double-count with the existing KB/M tracker; analog sticks stay live).
2. **Cheaper keyboard polling** [low-end]: replace 247 `GetAsyncKeyState` calls per poll with `GetKeyboardState` on the window thread or keyboard state tracked from `WM_KEYDOWN/UP`/Raw Input. Impact: low. Effort: medium.
3. **Skip the poll when nothing can change** [low-end]: lengthen the sleep (e.g. 16 ms) while the window is unfocused or while the pipeline hold is active. Impact: low. Effort: small.
4. **Forward Xbox impulse-trigger rumble** through SDL (`SDL_RumbleGamepadTriggers`) [visual]: the title already sends the levels. Impact: low (feel only). Effort: small.
5. **Use every HID pad in Both mode** [stability]: port the `slots` assignment from the test helper into the real poll. Impact: low. Effort: small.
6. **Gate stats collection** behind a debug flag [low-end]: removes two mutex locks per title read call. Impact: low. Effort: small.

## Related
- [[larp-hle - gameinput controls reference (every key, button and hotkey)]]
- [[larp-hle - gameinput mnk (mouse and keyboard bindings)]]
- [[larp-hle - gameinput playstation (DualSense and DualShock 4 over HID)]]
- [[larp-hle - gameinput host pad sources (SDL3 and input script)]]
- [[larp-hle - gameinput input timing (taps and latency stats)]]
- [[larp-hle - gameinput feedback and haptics (rumble mute, DualSense haptics)]]
- [[larp-hle - gameinput menu mouse]]
- [[larp-hle - settings]]
- [[larp-hle - mouselook]]
- [[larp-gpu - framewarp]]
- [[larp-gpu - pipeline]]
