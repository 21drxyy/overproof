---
crate: larp-launcher
files:
  - launcher/src-tauri/src/first_run.rs (166 lines)
  - launcher/src-tauri/src/quick_play.rs (377 lines)
  - launcher/src-tauri/src/window_state.rs (574 lines)
  - launcher/src-tauri/src/shortcut.rs (270 lines)
lines: 1387
tags: [audit, audit/larp-launcher, topic/launcher, topic/startup, topic/quick-play]
aliases: [first run, inspect_game_dir, game version, 1.0.2.1, MicrosoftGame.Config, quick play, --play, Play VODKA shortcut, desktop shortcut, VODKA.lnk, "VODKA (quick play).lnk", window position, launcher-window.json, remember window state, WebView2 folder, hidden window retry]
---
# First run, quick play, window memory and the desktop shortcut

**In one paragraph:** Four start-up helpers. `first_run.rs` decides whether this is a brand-new install and reads the game's version from the chosen folder so the setup screen can show it. `quick_play.rs` implements the **"Play VODKA" shortcut**: the launcher starts with the argument `--play`, starts the game immediately **without ever creating the launcher window** (saving memory and CPU while you play), and only opens the window if something goes wrong. `window_state.rs` creates the launcher window and remembers its size and position in `launcher-window.json`. `shortcut.rs` creates or removes that quick-play shortcut on the desktop, never touching a shortcut it did not make.

## At a glance
| | |
|---|---|
| Job | First-run detection and game version hint; window-less Play; window creation and geometry memory; desktop shortcut |
| Runs on | Start-up (`setup_launcher`), Tauri event callbacks, a small geometry-saving thread, command threads |
| Hot path? | No. Quick play is relevant to in-game performance only because it avoids running WebView2 |
| Depends on | [[larp-launcher - app shell, locks and command table]], [[larp-launcher - process runner]] (`process-status` events), [[larp-launcher - platform (Windows)]] (shortcut writing) |
| Used by | `setup_launcher` (`main.rs:655-662`), single-instance forwarding ([[larp-launcher - single instance and install locks]]) |

## How it works

### First run (`first_run.rs`)
- `no_config` (`first_run.rs:15-17`): first run only if `launcher-config.json` truly does not exist (a broken link or unreadable file is *not* first run). Called before any migration (`main.rs:107`).
- `resolve_game_path` (`first_run.rs:26-40`): on Windows validates the folder contains `game_scarlett_master.exe` and returns (folder, exe).
- `inspect_game_dir` → `inspect` (`first_run.rs:19-45`): returns a version string for display only:
  1. `image_version` (`first_run.rs:49-64`) reads the exe's PE header; if the link timestamp is `0x6AF783D4` and image size `0xB06D000` (the same pair `larp-ultrawide` knows) it returns **"1.0.2.1"**.
  2. Otherwise `manifest_version` (`first_run.rs:66-92`) reads the first 256 KB of `MicrosoftGame.Config` and returns the `<Identity Version="a.b.c.d">` if it is exactly four numbers.
  3. Otherwise nothing (never guesses).

### Quick play (`quick_play.rs`)
A small state machine, `Session` with phases `Starting → Hidden / Opening → Visible → Exiting` (`quick_play.rs:10-26`).
1. `start(app, play)` (`quick_play.rs:189-230`): without `--play`, set `Opening` and create the window. With `--play`: set `Hidden`, mark a run "in flight", **register a listener for `process-status` before starting**, then call `play_saved` which runs the normal Play admission with the saved config (`quick_play.rs:111-119`, `main.rs:364-393`).
2. Each `process-status` event goes to `observe` (`quick_play.rs:69-89`): while hidden it keeps the latest status (for the window to show later). When the run ends: success → `Exit` (launcher quits); failure → `Open` (show the launcher with the error). Window creation is pushed to a blocking thread because WebView2 must not be created inside an event handler (`quick_play.rs:212-216`).
3. If pre-flight itself fails, a synthetic failed status is built (`preflight_error`, `quick_play.rs:104-109`) and the window opens.
4. A second launch while the first is alive is **forwarded** (`forward`, `quick_play.rs:179-187`): a plain launch opens or focuses the window; `--play` while visible starts Play; `--play` while hidden/starting shows "VODKA is already running or starting. Wait for it to finish."; `--play` from a *different* installation shows "Another VODKA installation is already open. Close it before using this shortcut."
5. If showing the window fails while the game still runs, the owner stays hidden and a dialog says "VODKA could not open the launcher window. The game is still running." (`quick_play.rs:134-149`, `keep_hidden_after_error` `quick_play.rs:93-101`).
6. `take_status` (`quick_play.rs:40-48`) hands the stored status to the page exactly once on bootstrap.

### Window creation and memory (`window_state.rs`)
- `open` (`window_state.rs:240-312`): if the `main` window already exists (a failed show), just show it again. Otherwise read `rememberWindowState` without migrating (`Config::read_saved`), read `launcher-window.json`, fit it to the current monitors, set WebView2's data folder to `<base>/webview` (`window_state.rs:215-221`), build the window hidden, place it, maximise if needed, then show it.
- Windows quirk (#1301): WebView2 can fail to create a *hidden* window; if no window got registered, retry once visible (`build_windows_webview`, `window_state.rs:226-238`).
- `Placement::fit` (`window_state.rs:61-70`): rejects sizes below the window minimum (820×560 from `tauri.conf.json`) or above 65535; picks the monitor with the largest overlap; clamps into its work area (respecting DPI scale). Off-screen or corrupt values are discarded.
- Maximised windows keep their *normal* rectangle; moving a maximised window between monitors translates that rectangle by DPI once (`maximized_on`, `window_state.rs:103-120`).
- `event` (`window_state.rs:314-337`): on Moved/Resized/CloseRequested, capture the placement (ignoring minimised state, and ignoring a Move that arrives before its Resize, `window_state.rs:146-153`), store it in memory, and poke a background thread. That thread waits until **500 ms** pass with no new change, then writes the file (`window_state.rs:303-309`). On close it flushes immediately. Writes use `atomic_write` and are skipped while an update has frozen settings (`flush`, `window_state.rs:202-208`).
- `Memory::set_enabled` (`window_state.rs:190-199`) follows the `rememberWindowState` checkbox when the config is saved.

### Desktop shortcut (`shortcut.rs`)
- `create_desktop_shortcut` / `remove_desktop_shortcut` (`shortcut.rs:31-39`) take the operations lock and run `edit` (`shortcut.rs:59-99`).
- The file is `VODKA.lnk` (`platform/windows/shortcut.rs:34`). If `VODKA.lnk` is a normal launcher shortcut from the installer (or one already exists under the alternate name), it uses **`VODKA (quick play).lnk`** instead (`platform/windows/shortcut.rs:35`), never rewriting the installer's link (it may carry custom icon/hotkey data).
- `inspect` (`shortcut.rs:101-118`) recognises only links pointing at *this* launcher; anything else → "Another file or a customized shortcut already exists at … Rename it first."
- Create: write a temp link in the desktop folder, then rename without overwriting (`shortcut.rs:86-97`). Already correct → `Updated`. Remove: only if the file is still the same file handle that was inspected (`remove_checked`, `shortcut.rs:120-129`), so a replacement made meanwhile survives.

## File by file
- **`first_run.rs`** — first-run test, game path resolution, version hint; tests that only a missing config is first run, Linux nested game files, and that unknown versions are never guessed (`first_run.rs:94-166`).
- **`quick_play.rs`** — quick-play session, actions, dialogs, forwarding; tests for admission under locks, refusal during an update, double Play, failed open, late bootstrap and one-time status delivery (`quick_play.rs:232-377`).
- **`window_state.rs`** — window creation, WebView2 folder, geometry capture, debounced saving; tests for hidden-creation retry, DPI moves, blocked webview folder, monitor fitting, corrupt values, config isolation, and frozen/failed writes not losing changes (`window_state.rs:339-574`).
- **`shortcut.rs`** — shortcut create/remove logic; tests for round trip, preserving an installer shortcut byte-for-byte, replacement-during-removal safety, read-only replacements and hard links, and refusing unrelated files (`shortcut.rs:131-270`).

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `no_config`, `inspect_game_dir`, `resolve_game_path` | `first_run.rs:15-40` | First-run helpers / commands |
| `image_version`, `manifest_version` | `first_run.rs:49`, `66` | Version hint |
| `Session`, `Phase`, `Action` | `quick_play.rs:10-37` | Quick-play state machine |
| `start`, `forward`, `act` | `quick_play.rs:189`, `179`, `128` | Quick-play flow |
| `Placement`, `WorkArea`, `Cache`, `Memory` | `window_state.rs:17-200` | Geometry |
| `open`, `event` | `window_state.rs:240`, `314` | Create window; react to moves |
| `Outcome`, `Entry`, `edit`, `remove_checked` | `shortcut.rs:14-129` | Shortcut logic |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `--play` argument | absent | Quick play | `quick_play.rs:8`, `main.rs:660` |
| `rememberWindowState` | true | Save/restore window geometry | `window_state.rs:255` |
| `launcher-window.json` | — | Saved geometry beside the config | `window_state.rs:15` |
| `<base>/webview` | — | WebView2 user-data folder | `window_state.rs:217` |
| Debounce | 500 ms | Geometry write delay | `window_state.rs:306` |
| Manifest read limit | 256 KB | Version hint | `first_run.rs:72` |
| Shortcut names | `VODKA.lnk`, `VODKA (quick play).lnk` | Desktop entries | `platform/windows/shortcut.rs:34-35` |

## Log messages
Printed to stderr only (in a release Windows build there is no console, so these are likely invisible **(unsure)**): "Creating the hidden launcher window failed, retrying visible: …", "Saving launcher window state: …". Dialogs: "VODKA is already running or starting. Wait for it to finish.", "Another VODKA installation is already open. Close it before using this shortcut.", "VODKA could not open the launcher window. The game is still running.", "The desktop shortcut is customized. Rename it first.", "The desktop folder does not exist.".

## Performance
- **Quick play keeps WebView2 off while gaming.** A WebView2 window typically means several extra processes and a few hundred MB of RAM plus some CPU for animations **(typical figures, not measured here)**. On a 6-core CPU that is busy with the game, streaming and shader compilation, not having it is a small but free win.
- Geometry saving is debounced to one write per drag. Negligible.

## Risks, bugs and oddities
1. **Version hint knows only one exe build** (`first_run.rs:62`); any patched game shows the manifest version or nothing. Display only. Low.
2. **`save_config` needs `window_state::Memory`** (`main.rs:287`), which exists only after the window was created. Fine today because only the window can call it. Low.
3. **Quick play gives no visible feedback** until the game window appears (by design). If pre-flight is slow (e.g. shader preparation required), the user may click the shortcut again and get "already running". Low–medium.
4. **stderr messages are lost** in release builds (`windows_subsystem = "windows"`, `main.rs:1`). Low.

## How it could be improved
1. **[low-end]** Make quick play the recommended way to play on low-end PCs (prompt to create the shortcut after first successful Play). Impact low–medium, effort small.
2. **[stability]** Show a tiny native "Starting VODKA…" toast/tray icon in quick play so a second click is not needed. Impact low, effort medium.
3. **[maintainability]** Route the stderr messages here into `launcher.log` so window problems can be diagnosed. Impact low, effort small.

## Related
- [[larp-launcher - app shell, locks and command table]]
- [[larp-launcher - single instance and install locks]]
- [[larp-launcher - process runner]]
- [[larp-launcher - platform (Windows)]]
