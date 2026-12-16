---
crate: larp-hle
files:
  - crates/larp-hle/src/settings/menu.rs (1822 lines)
  - crates/larp-hle/src/settings/menu/fov.rs (312 lines)
lines: 2134
tags: [audit, audit/larp-hle, topic/settings, topic/overlay-menu, topic/input]
aliases: [F10, F10 menu, settings menu, in-game menu, overlay menu, Controls page, rebind keys, key bindings, FOV slider, first person FOV slider, Limiter row, Picture page, HDR & FX page, Untested page, close hold, swallow input, F7 first person]
---
# The F10 settings menu

**In one paragraph:** Pressing F10 in game opens a text panel drawn over the picture (by `larp_gpu::overlay`) with four tabs: **Picture**, **HDR & FX**, **Untested** and **Controls**. The first three show every option of `settings.ini` (see [[larp-hle - settings (settings.ini and how values reach the game)]] for the full list and what each does); Controls shows the mouse-and-keyboard options and key bindings stored in `bindings.ini`. It is driven with a controller (d-pad/left stick, A, B, shoulders) or the keyboard (arrows, Enter, Escape, Tab, page keys). While the menu is open the game gets no input, and after it closes the button that closed it is hidden from the game until released (so Escape or B does not also open the pause menu). The first-person FOV row is a slider that also works with the mouse.

## At a glance
| | |
|---|---|
| Job | Turn held-button bitmasks into menu navigation, edit options, save them, build the panel text |
| Runs on | The GameInput polling thread: `crate::modules::gameinput` calls `input_with_pad_ids` at every poll (`crates/larp-hle/src/modules/gameinput.rs:699`) |
| Hot path? | Called every input poll even when closed, but then does a mutex lock and a few comparisons. When open, rebuilds the panel only after an action, a slider drag or a Limiter text change |
| Depends on | [[larp-hle - settings (settings.ini and how values reach the game)]] (`State`, `save_choice`, `ours`, `QUEUED`), `larp_gpu::overlay` (panel drawing, `menu_slider_column`), `larp_gpu::overlay::advisor` (Limiter row), `gameinput::mnk` (Controls page, bindings.ini), [[larp-hle - vehicle (seat detection, camera auto-center, cinematic camera)]] (`AutoCenterMode`), `larp_gpu::dlss` (`native_available`) |
| Used by | `crates/larp-hle/src/modules/gameinput.rs:576,699`, `crates/larp-hle/src/modules/gameinput/mnk.rs:40` |

## How it works

### Input model
The caller passes `held`, a bitmask of menu actions currently held (`crates/larp-hle/src/settings/menu.rs:21-37`): `UP 1, DOWN 2, LEFT 4, RIGHT 8, CONFIRM 0x10, BACK 0x20, PREV_PAGE 0x40, NEXT_PAGE 0x80, TOGGLE 0x100 (F10), FIRST_PERSON 0x200 (F7)`. Back from each controller is a separate bit (`PAD_BACK << slot`, 5 slots, `BACK_PADS = 5`) plus `SCRIPT_BACK`, so the menu can tell which physical source closed it. Also passed: `anything` (any input at all) and `raw_vks` (held keyboard virtual-key codes, for rebinding) and the pad connection ids. Which physical keys produce which bit is decided in gameinput, not here.

`poll` (`:265-388`) computes rising edges (`pressed = held & !previous`), merging all Back sources into one `BACK` edge so swapping between Escape and B mid-press is still one action (`:268-272`). Order of handling:
1. **F10 (TOGGLE)** always wins, even during a rebind capture or while Enter is held (`:277-286`). Opening clears any old close-hold and draws the panel.
2. **Rebind capture** (Controls page): see below (`:289-339`).
3. **F7** flips the `first_person` option through the same `change()` as the menu, even with the menu closed (`:341-348`).
4. **Menu closed**: apply the close-hold (below) and return `false` (the game gets the input).
5. **Menu open**: direction repeat (first repeat after 350 ms, then every 90 ms, `REPEAT_AFTER`/`REPEAT_EVERY` `:47-48`), `act_on`, redraw. With no action it still polls the FOV slider's mouse and redraws if the advisor's Limiter text changed (`:382-386`). Returns `true`: **the game gets no input this poll**.

### Close-hold ("swallow")
`close_with` (`:394-408`) records which closing sources were held at close and a 2-second deadline (`SWALLOW_MAX`, `:50`). While closed (`:349-362`), only sources still held *continuously since closing* count (`hold.sources &= held`); while any input is held and the deadline has not passed, the poll still returns true. A controller whose connection id changed is dropped from the hold permanently (`poll_with_pad_ids`, `:251-263`). The set of still-held closing sources is returned to gameinput (`input_with_pad_ids`, `:242-249`) so it can hide just those buttons from the game. This prevents the Escape/B that closed F10 from also opening the game's pause menu, while drift or an unrelated held key can delay gameplay by at most 2 s. Many tests cover this (`:1295-1460`).

### Pages and rows
- `PAGE_NAMES = Picture, HDR & FX, Untested, Controls` (`:63-68`). Left/Right (when not editing) and the page keys move between tabs with wrap-around; each tab remembers its cursor and scroll (`cursor[]`, `top[]`).
- `picture_page(key)` (`:172-181`) splits the `[picture]` options: `hdr*`, `gamma`, `first_person*`, the five screen effects, `motion_blur*`, `scaling_mode`, `taa`, `sync_interval`, `rain_fix`, `panel_scale`, `perf_alerts` go to **HDR & FX**; everything else (including any future option) stays on **Picture**. `[untested]` options go to **Untested**. Launch-only (`resolution`) and ini-only options are hidden (`on_page`, `:184-197`).
- 14 rows are visible at once (`VISIBLE`), scrolling to keep the cursor visible (`:694-701`). Columns: label at 2, value at 34, "when" at 60, 76 columns wide (`:52-57`).
- Under the title bar every page shows **`Limiter:`** with the performance advisor's one-line summary of what limits the frame rate (`limiter_row`, `:807-810`), redrawn only when `advisor::generation()` changes (at most twice a second).
- Below the list: two rows of the option's description, two rows of when it takes effect (`file::when`), and a status line (the module's `ours_status`, "This run: X." if a restart-only change is pending, a note, or "No hooks for this build: the title's settings are not changed." for title fields when the manager was not hooked, `:1072-1117`), then key hints.
- The "when" column says `now`, `now, resets`, `next start` or `environment` (`when_text`, `:775-781`).

### Editing a setting (`act_on`, `change`)
- Confirm on a row: if an environment variable fixes it, a note `Fixed by VAR in the environment: not changed here.`; otherwise enter edit mode on the current value (`:671-689`). A saved `native` upscaler mode that this card/profile cannot use opens on `quality` instead (`hidden`, `:209-213`).
- In edit: Up/Left previous, Down/Right next, wrapping through `default` (index 0) and every choice, skipping hidden ones (`step_choice`, `:217-226`). Confirm calls `change`; Back cancels.
- `change(s, o, to)` (`:706-745`): no-op if unchanged; **save first** (`save_choice`); on failure show `Could not save settings.ini...` and apply nothing. Then by `opt.when(live)`:
  - layer option, `Now`/`Reset`: `running = to` and `ours()` immediately ("at once, by the layer");
  - title field, `Now`/`Reset`: `queued = Some(to)`, raise `QUEUED`; the game picks it up at its next frame ([[larp-hle - settings (settings.ini and how values reach the game)]] section 8);
  - `Start`: saved only, "at the next start (reason)".
  Logs `settings       menu: key old -> new, <when>; written to <path>`.

### Controls page (mouse and keyboard)
Rows (`control_rows`, `:93-111`), all saved to `bindings.ini` through `gameinput::mnk` setters, applied immediately unless noted:
| Row | Choices | Note |
|---|---|---|
| Aim sensitivity | 0.0004, 0.0006, 0.0008, 0.0010, 0.0012, 0.0015, 0.0018, 0.0022, 0.0026, 0.0030, 0.0040, 0.0050, 0.0060 rad/count (`:70-73`) | 1:1 mouse aim (see [[larp-hle - mouselook (1to1 mouse aiming, map and menu mouse)]]); `[` / `]` hotkeys adjust live |
| Stick sensitivity | 0.045, 0.075, 0.100, 0.135, 0.175, 0.220, 0.280, 0.350 (`:75`) | Mouse-to-right-stick speed (weapon wheel, Alt RightStickMouse) |
| Invert Y | off/on | |
| Sprint mode | `mnk::SprintMode::ALL` (tap, holda, click/hold per its help text) | |
| Keyboard driving | off/on | F5 toggles |
| Vehicle auto-center | off, auto (1.5s), on | "now" only if the auto-center hook is in, else "next start"; F8 cycles live |
| Native PC actions | off/on | See [[larp-hle - native actions (PC controls and minigame detection)]] |
| Wheel weapon switch | off/on | |
| Automatic controller layout | off/on | |
| Button prompts | `mnk::PromptMode::ALL` (auto, keys, xbox, playstation) | **next start** |
| One row per `mnk::CONTROLS` binding | press a key | Rebind |
| Reset controls to defaults | Enter | Rewrites bindings.ini defaults |
The current value of a sensitivity is shown as the nearest step (`nearest_idx`, `:113-119`). Confirm needs mouse-and-keyboard to be enabled, else `Mouse & Keyboard inactive (check Enabled=1 or bindings.ini syntax).` (`:597-600`). The status line shows the bindings.ini path, trimmed from the left to fit (`:959-977`).

**Rebinding** (`:289-339`, `Rebind::next_key` `:131-136`): Confirm on a binding row starts capture but first waits for Enter/A to be released; keys already down when capture starts are ignored until released; the first fresh key wins, preferring a non-modifier (Shift/Ctrl/Alt codes 0x10-0x12, 0xA0-0xA5 only if nothing else). A Mouse1..Mouse5 click captured by mnk also counts. Escape cancels (`Rebind cancelled.`), even if it arrives in the same poll that releases Enter; Delete clears the binding; F10 still closes the menu. Notes: `Bound X -> KEY (bindings.ini).`, `Cleared X (...)`, `Could not bind ...`.

### First-person FOV slider (`menu/fov.rs`)
- Drawn as a slider band from column 34 (`START = VALUE_AT`) to 57 (`END = WHEN_AT - 3`), the value at column 21 (e.g. `91 deg` / `Game default`), a `[Reset]` button at column 60 and "now" (`crates/larp-hle/src/settings/menu/fov.rs:15-49`). The leftmost stop is "game's own FOV".
- Keyboard/pad in edit mode (`adjust`, `:86-102`): Left/Right/Up step and **preview live** (the camera reads the `FIRST_PERSON_FOV` atomic, so the view changes without saving), Down jumps to default, Confirm saves via `change`, Back cancels and restores the saved value (`cancel`, `:76-84`). Closing the menu also cancels an unsaved preview (`close_with` -> `fov::cancel`).
- Mouse (`mouse`, `:132-156`): only while the slider row is visible on HDR & FX and mouse-and-keyboard is enabled. It polls `GetAsyncKeyState(VK_LBUTTON)` (held bit only), gets the cursor relative to this process's foreground window (`cursor`, `:104-128`), and asks `overlay::menu_slider_column(output size, point, dragging)` which column is under it. A press on the track starts a drag, moving previews, release saves; a click on `[Reset]` resets and saves (`drag`, `:158-187`). A press that was already down when the row appeared cannot start a drag (`Slider::new` sets `held = true`). Leaving the panel while dragging cancels.
- If the save fails, the preview is reverted to the written value (`menu.rs:716-718`).

## File by file
- **`settings/menu.rs`**: input edge detection, repeat, close-hold, the three settings pages, the Controls page and rebinding, `change`, panel building (`show`, `show_controls`, `title_bar`, `limiter_row`, `wrap`). Tests (`:1133-1822`): pages partition the picture options exactly; tabs fit; page keys wrap and keep scroll; slider exists only while visible; one AutoPadLayout switch; close-hold deadlines and per-connection Back tracking (many cases); Escape beats keys/clicks during rebind (runs in a child process with a temp bindings.ini); rebinding ignores pre-held keys; `reflection_quality` waits for restart in both directions (child process, checks block offset 0x4c4) while `mirror_quality` (Reset) and `particle_quality` (Now) queue live; Limiter row fits; upscaler-mode default label follows the console profile; Rain Fix live and reset; Neural Rendering round trip; screen-effect help fits two rows.
- **`settings/menu/fov.rs`**: the FOV row, keyboard adjust, mouse drag and reset. One test drives preview, cancel, save with a locked file (save fails and reverts), drag across all 51 steps, reset by `[Reset]`.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `input`, `input_with_keys`, `input_with_pad_ids` | `crates/larp-hle/src/settings/menu.rs:229`, `:236`, `:242` | Entry points from gameinput; return "take the input" and the close-hold sources |
| `poll` | `:265` | Edge detection and dispatch |
| `Menu` | `:145` | Open flag, page, cursors, edit index, slider, rebind, held mask, repeat, close-hold, note, Limiter generation |
| `CloseHold` | `:138` | Sources and 2 s deadline after closing |
| `act_on`, `act_on_controls` | `:632`, `:567` | Navigation and editing |
| `change` | `:706` | Save then apply/queue a new value |
| `show`, `show_controls` | `:991`, `:892` | Build the `overlay::Panel` |
| `Rebind` | `:122` | Key capture state |
| `fov::Slider`, `fov::mouse`, `fov::drag` | `crates/larp-hle/src/settings/menu/fov.rs:51`, `:132`, `:158` | Mouse slider |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `REPEAT_AFTER` / `REPEAT_EVERY` | 350 ms / 90 ms | Held-direction auto-repeat | constant |
| `SWALLOW_MAX` | 2 s | Longest the closing input is hidden from the game | constant |
| `VISIBLE` | 14 rows | Rows shown | constant |
| `COLUMNS` | 76 | Panel width | constant |
| Aim/stick sensitivity steps | see table | Controls choices | constant |
| `bindings.ini` | mnk's | Controls page storage | via `mnk` |
| Test-only: `LARP_TEST_REBIND_ESCAPE`, `LARP_TEST_REFLECTION_RESTART`, `LARP_TEST_F10_UPSCALER`, `LARP_MNK`, `LARP_MNK_BINDINGS`, `LARP_DATA_DIR` | | child-process isolation | tests |

## Log messages
- `settings       menu: <key> <old> -> <new>, <when>; written to <path>`: every saved F10 change.
- `settings: menu choice not saved` (warn, with path and error): save failed.
- On-panel notes (not in the log): `Fixed by VAR in the environment...`, `Could not save settings.ini...`, `Rebind cancelled.`, `Bound ...`, `Cleared ...`, `Reset controls to defaults (...)`, `Mouse & Keyboard inactive ...`, `Inactive: Mouse & Keyboard disabled (LARP_MNK=0, Enabled=0, or invalid bindings.ini).`

## Performance
- Every input poll locks the global settings `STATE` mutex (`:243`), open or closed. Uncontended normally; contention only with `applying`/HDR step on game threads.
- While open, each action rebuilds the whole panel (a few dozen `String`s) and the overlay draws it: negligible CPU; small GPU overlay cost only while visible.
- The FOV mouse poll calls `GetAsyncKeyState`, `GetForegroundWindow`, `GetCursorPos` and friends each poll while the slider is visible.
- Saving (`change` -> `save_choice`) runs on this thread with an fsync while holding the lock; see the settings note's Risk 2.

## Risks, bugs and oddities
1. **The save happens under the settings lock on the input thread** (`crates/larp-hle/src/settings/menu.rs:713`), so a slow disk write delays input handling and any game thread waiting on the lock. Confidence medium, only during changes.
2. `act_on` uses Left/Right to switch pages when not editing (`:667-670`). That is consistent but means a player pressing Right to "change" a value switches tabs instead; Confirm is required first. UX oddity, confidence high.
3. The Controls page labels Prompt style "next start", but all other controls apply immediately; the about text explains. Low.
4. Rebinding takes the *first* fresh key in `raw_vks` order, not the most recent, if two keys go down in the same poll (`:131-136`). Low.
5. The close-hold returns `true` (block game input) while *any* input is held before the 2 s deadline (`:352`), so holding W while closing the menu delays movement up to 2 s if the closing key is still down. Intended trade-off, tested. Low.

## How it could be improved
1. **[stutter]** Move `save_choice` out of the lock and off the poll thread (queue the write), applying the in-memory change first. Impact low-medium, effort small.
2. **[low-end]** Add a "Recommended for this PC" or "Low-end preset" row on Picture that applies a bundle of cheap settings and shows the expected VRAM/ms change from the advisor. Impact high for the target user, effort medium.
3. **[low-end]** Show each option's measured cost (ms, MB) in its description line once measured (Ray Reconstruction 11-17 ms on a 2070 is the obvious first). Impact medium, effort small.
4. **[maintainability]** Mark which Untested options were verified to change the picture, and move them to Picture. Impact low, effort small per option.
5. **[visual]** Let Left/Right on a non-edited row step the value directly (common in game menus), keeping page change on the shoulder/page keys. Impact low, effort small.

## Related
- [[larp-hle - settings (settings.ini and how values reach the game)]]
- [[larp-hle - mouselook (1to1 mouse aiming, map and menu mouse)]]
- [[larp-hle - gameinput (input hub, polling and readings)]], [[larp-hle - gameinput mnk (mouse and keyboard bindings)]] (input polling, mnk, bindings.ini)
- [[larp-gpu - overlay and advisor]]
