---
crate: larp-launcher
files:
  - launcher/src-tauri/src/bindings.rs (1437 lines)
lines: 1437
tags: [audit, audit/larp-launcher, topic/launcher, topic/input, topic/keybinds]
aliases: [bindings.ini, keybinds, key bindings, mouse and keyboard, MnK, Keybinds tab, Controls tab, F10 controls, sensitivity, AimSensitivity, NativeAim, SprintMode, AutoPadLayout, single key actions, LARP_MNK_BINDINGS, reset bindings]
---
# Keyboard and mouse bindings editor (`bindings.ini`)

**In one paragraph:** The game was made for a controller. VODKA's runtime maps keyboard and mouse to controller buttons using a text file, `bindings.ini`. The in-game F10 menu can edit it while playing, and the launcher's Keybinds tab can edit it too. `bindings.rs` reads that file into a structure the UI can show, validates edits, writes them back while keeping lines it does not understand, and makes sure the launcher never overwrites a change the game made in the meantime (it remembers a fingerprint of the file it loaded and refuses to save if the file changed).

## At a glance
| | |
|---|---|
| Job | Load, validate, save and reset `bindings.ini`; decide which file is "the" bindings file |
| Runs on | Tauri main thread (`load_bindings`, `save_bindings`, `reset_bindings` are synchronous, `main.rs:308-349`) |
| Hot path? | No. The game reads the file itself at start and via F10 |
| Depends on | [[larp-launcher - config and settings.ini]] (`stage_write`, `persist_staged`) |
| Used by | [[larp-launcher - app shell, locks and command table]]; the runtime's parser in `crates/larp-hle` gameinput `mnk.rs` must agree with it ([[larp-hle - gameinput (mouse and keyboard)]]) |

## How it works

### 1. Which file?
`resolve_path` (`bindings.rs:219-227`):
1. If Settings → Folders has a bindings file and it is not confirmed missing, use it (`use_configured`, `bindings.rs:215-217`). A stale path from a moved install falls back (issue #311).
2. Else, if a game folder is set: `default_path` (`bindings.rs:199-211`) picks `<game>/bindings.ini`, **unless** that path is a folder, or it is missing while `<data>/bindings.ini` exists (a fallback created earlier when the game folder was read-only).
3. Else `<launcher base>/bindings.ini`.

`write_resolved` (`bindings.rs:231-262`): Save/Reset/Play write to the resolved file. Only when the **default** game-folder file does not exist and the write fails with an OS error does it retry in the data folder (e.g. game installed under a protected folder). It never redirects an explicit path. If the target the editor loaded differs from the resolved target now, it fails with `bindings-changed`.

### 2. Reading (`parse_with_extras`, `bindings.rs:462-664`)
- Strips a BOM; `#` starts a comment (`;` does **not**) (`bindings.rs:488-489`).
- `[Section]` lines and unknown `Key = Value` lines are kept aside as "extras" (`bindings.rs:493-496`, `582-586`).
- Known settings: `Enabled`, `Sensitivity`, `AimSensitivity`/`MouseSensitivity`, `NativeAim`, `InvertY`, `MenuMouse`, `Prompts`, `KeyboardDriving`, `VehicleAutoCenter`, `AutoPadLayout`, `NativeActions`, `WheelWeaponSwitch`, `SprintMode`, with snake_case aliases for several (`bindings.rs:503-581`). Flags accept `1/on/true/yes` and `0/off/false/no` (`bindings.rs:264-270`).
- Action lines (39 actions, `ACTION_KEYS`, `bindings.rs:13-53`; plus old names like `YawLeft`, `LandingGear`, `quick_throw`, `bindings.rs:399-410`) accept comma-separated keys. `none/unbound/off/empty` adds nothing (`bindings.rs:272-277`). For **single-key actions** (Headlights, QuickThrow, SwitchShoulder, Dive, VehicleAim, Horn, Handbrake, AircraftYawLeft/Right, AircraftGear, RightStickMouse; `bindings.rs:56-68`) the last line wins; for others every line's keys are added (`bindings.rs:587-607`).
- Key names are normalised (`normalize_key`, `bindings.rs:308-378`): single letters/digits, `0x01`–`0xFE` virtual-key codes, `F1`–`F12`, `Num0`–`Num9`, mouse buttons and wheel, modifiers (left/right variants), arrows, navigation keys; punctuation names (`Comma`, `Semicolon`, …) become virtual-key codes (`bindings.rs:381-396`).
- **Defaults when the file says little** (mirrors the game's own parser):
  - A file with no action lines and `Enabled` on gets the full default key map (and default sensitivity 0.135 and sprint mode if those lines are absent) (`bindings.rs:609-619`).
  - Otherwise missing `Sensitivity` means **0.045** (what the game uses), not the default file's 0.135 (`bindings.rs:466-467`).
  - Newer actions missing from an old file are back-filled with defaults (`BACKFILL_ACTIONS`, `bindings.rs:72-87`, `620-645`), except: Horn is left unbound if `N` is already used elsewhere; Focus drops `Mouse4` if another action uses it; pitch actions are not filled if either is present.
  - If `AutoPadLayout` is not written, it is inferred: on only if Focus is present and every action's effective keys equal the stock layout (hex codes are compared as names) (`bindings.rs:429-460`, `646-662`).

### 3. Validating an edit (`validate_and_normalize`, `bindings.rs:666-715`)
Stick `Sensitivity` must be in (0, 5]; `AimSensitivity` in 0.00005–0.05; sprint mode `click|hold|tap|holda`; prompts `auto|keys|xbox|playstation`; auto-center `auto|off|on`; every action name known; keys normalised and de-duplicated; a single-key action may not have more than one key ("… accepts only one key. Remove extra bindings before saving.").

### 4. Writing
- `format_ini` (`bindings.rs:717-801`) writes a commented header (live hotkeys: F5 on-foot mode, F6 cursor lock, F7 first person, F8 auto-center, `[`/`]` aim sensitivity), all settings, then actions in a fixed order. Single-key/vehicle actions and `Sprint` are written as `= none` when empty.
- `edit` (`bindings.rs:832-857`): re-reads the file; its SHA-256 must equal the digest the editor loaded, else **`bindings-changed`**. Saving keeps the on-disk `Enabled` switch (users of other input mods turn it off by hand) and re-appends extras (sections and unknown lines) at the end. Reset writes defaults but keeps `Enabled`, read leniently even from a broken file (`scan_enabled`, `bindings.rs:886-895`).
- `write_bindings` (`bindings.rs:863-882`): stage the new file, then either replace it while re-checking the digest before each retry (because F10 writes from another process outside the launcher's lock), or, for a file that did not exist, create it with "no clobber" so a file created meanwhile is never overwritten.

## Default bindings (`Bindings::default`, `bindings.rs:124-192`)
| Action | Keys | Action | Keys |
|---|---|---|---|
| MoveUp/Down/Left/Right | W / S / A / D | RT / LT | Mouse1 / Mouse2 |
| A | Shift, Enter | B | R, Backspace |
| X | Space, X | Y | F |
| LB / RB | Tab / Q, Mouse5 | LS / RS | Ctrl / C, Mouse3 |
| Menu / View | Esc / V | Dpad Up/Down/Left/Right | Up / Down / Left / E, Right |
| Headlights | H | QuickThrow | G |
| SwitchShoulder | X | Dive | Ctrl |
| VehicleAim | Mouse2 | Horn | N |
| Handbrake | Space | AircraftYawLeft/Right | Q / E |
| AircraftPitchForward/Back | Shift / Ctrl | AircraftGear | G |
| Focus | CapsLock, Mouse4 | RightStickMouse | Alt |
| LookUp/Down/Left/Right | I / K / J / L | Sprint | none (A=Shift sprints on the classic scheme) |

Other defaults: Enabled on, Sensitivity 0.135, NativeAim on, AimSensitivity 0.0015, InvertY off, MenuMouse on, Prompts auto, KeyboardDriving on, VehicleAutoCenter auto, NativeActions on, AutoPadLayout on, WheelWeaponSwitch on, SprintMode tap.

## File by file
- **`bindings.rs`** — everything above, plus 20 tests (`bindings.rs:897-1437`): default round trip; AutoPadLayout inference and explicit choice; `Enabled = 0` survives save and reset; settings-only files; aircraft defaults; Horn and Focus back-fill not stealing keys; single-key enforcement; key normalisation; preserving unknown sections; legacy aliases; reading what F10 writes; game defaults for missing lines; `none` rows; default-file and fallback-folder selection; refusing writes when the file changed or the target switched; never replacing a concurrently created file.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `Bindings` | `bindings.rs:104-122` | The editable structure sent to the UI |
| `Source` | `bindings.rs:89-95` | File path + SHA-256 of what was loaded (`None` = file missing) |
| `BindingsPayload` | `bindings.rs:97-102` | Source + parsed bindings or a parse error |
| `resolve_path`, `default_path`, `use_configured` | `bindings.rs:199-227` | Which file |
| `write_resolved` | `bindings.rs:231` | Write with the data-folder fallback |
| `parse`, `parse_with_extras` | `bindings.rs:425`, `462` | Read like the game |
| `normalize_key`, `punctuation_vk`, `stock_key_name` | `bindings.rs:308`, `381`, `431` | Key names |
| `validate_and_normalize`, `format_ini` | `bindings.rs:666`, `717` | Validate and serialise |
| `load`, `edit`, `create_defaults`, `write_bindings`, `scan_enabled` | `bindings.rs:815-895` | File I/O with change detection |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `paths.bindings` (launcher config) | empty | Explicit bindings file | `bindings.rs:219-222` |
| `LARP_MNK_BINDINGS` | unset | Seeds `paths.bindings` on first run (platform code) | `tests_contract.rs:163` |
| All `bindings.ini` keys above | see table | Game input behaviour | `bindings.rs:503-607` |

## Log messages
None in `launcher.log`. UI errors: "bindings.ini line N: expected Key = Value", "… invalid Sensitivity/AimSensitivity/Enabled/…", "Unsupported key binding: X", "Virtual key code must be between 0x01 and 0xFE", "… accepts only one key. Remove extra bindings before saving.", "Stick sensitivity must be between 0.005 and 5.0", "1:1 Aim sensitivity must be between 0.00005 and 0.05", and the special code **`bindings-changed`** (the frontend presumably turns it into "the file changed, reload" **(unsure)**).

## Performance
Negligible: one small file, one SHA-256. Runs on the main thread but in microseconds. No effect on frames.

## Risks, bugs and oddities
1. **`;` is not a comment in `bindings.ini`.** A line such as `A = Shift ; sprint` fails to parse ("Unsupported key binding") because only `#` is stripped (`bindings.rs:489`, `888`). `settings.ini` treats both as comments, so users may expect the same. Whether the game's parser accepts `;` is **(unsure)**. Confidence medium.
2. **Error text disagrees with the check:** the message says sensitivity must be ≥ 0.005, but the check only requires > 0 (`bindings.rs:667-670`). Low.
3. **Sections move to the end.** Known keys are written without their `[Section]` and all extras are appended at the end (`bindings.rs:864-865`, test at `1164-1165`). Harmless if the game ignores sections **(unsure)**; it makes the file look reorganised after a save. Low.
4. **Tiny race window**: the digest check and the rename are two steps (`bindings.rs:869-872`); an F10 save landing exactly between them could be lost. Very low.

## How it could be improved
1. **[stability]** Accept `;` comments (match `settings.ini`) or show a clearer error pointing at the comment. Impact low, effort small.
2. **[maintainability]** Share the key-name table with the runtime's `mnk.rs` from one source file (as `settings.rs` does with `#[path]`) so the launcher and game can never disagree. Impact medium, effort medium.
3. **[maintainability]** Keep known keys inside their original section when rewriting. Impact low, effort medium.
4. **[stability]** Fix the sensitivity lower bound to match its message (≥ 0.005). Impact low, effort small.

## Related
- [[larp-launcher - app shell, locks and command table]]
- [[larp-launcher - config and settings.ini]]
- [[larp-hle - gameinput (mouse and keyboard)]]
