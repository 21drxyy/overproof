---
crate: larp-launcher
files:
  - launcher/src-tauri/src/main.rs (787 lines)
  - launcher/src-tauri/src/tests_contract.rs (388 lines)
  - launcher/src-tauri/build.rs (62 lines)
  - launcher/src-tauri/Cargo.toml (30 lines)
  - launcher/src-tauri/tauri.conf.json (29 lines)
  - launcher/src-tauri/capabilities/main.json (15 lines)
lines: 1311
tags: [audit, audit/larp-launcher, topic/launcher, topic/ipc, topic/startup]
aliases: [launcher backend, Tauri commands, IPC commands, invoke handler, bootstrap, launcher startup, operations lock, settings lock, freeze for update, COMMUNITY_LINKS, open_link, VODKA_BUILD_ID, VODKA_SOURCE_COMMIT, portable mode, vodka-portable.txt, tauri.conf.json, capabilities, SHIPPED_SHADERS]
---
# Launcher backend: app shell, locks and the full command table

**In one paragraph:** The launcher is a Tauri 2 app: a web page (the "frontend", TypeScript under `launcher/src`) drawn by Microsoft WebView2, plus a Rust program (the "backend", `launcher/src-tauri`) that does everything the web page is not allowed to do: read and write files, start `vodka.exe`, download updates. The web page talks to Rust through **commands** (functions marked `#[tauri::command]`); it calls them by name and gets JSON back. `main.rs` is the hub: it defines the shared state, the three locks that stop two risky things from happening at once (for example, installing an update while the game is starting), the list of every command the page may call, and the start-up sequence. This note is the map; each feature has its own note.

## At a glance
| | |
|---|---|
| Job | Start the launcher, own shared state and locks, register all 46 commands, handle the window close button |
| Runs on | Tauri main thread for start-up and synchronous commands; Tauri's blocking thread pool for `async` commands that call `spawn_blocking` |
| Hot path? | No. Nothing here runs while a frame is drawn. It only matters for launcher responsiveness and for what gets passed to the game |
| Depends on | [[larp-launcher - config and settings.ini]], [[larp-launcher - process runner]], [[larp-launcher - platform (Windows)]], [[larp-launcher - single instance and install locks]], [[larp-launcher - updater]] |
| Used by | The frontend ([[launcher-frontend - overview]]) |

## How it works

### 1. Program start (`main`)
1. On Linux only, a special "lease monitor" mode and a desktop check run first (`launcher/src-tauri/src/main.rs:665-674`). Not relevant on Windows.
2. The build identity string `VODKA-BUILD-ID:<id>;` is kept alive in the binary so release scripts can find it (`main.rs:646-647`, `main.rs:680`). On Linux a `VODKA-SOURCE:` string is kept too (`main.rs:676-679`).
3. Tauri is built with the dialog plugin (`main.rs:682`), a `setup` hook (`main.rs:683-688`), a window-event hook (`main.rs:689-696`) and the command list (`main.rs:697-744`). If Tauri itself fails the process panics with "LARP Launcher failed to start" (`main.rs:746`).

### 2. Setup (`setup_launcher`, `main.rs:655-662`)
1. **Pick the base folder** (where `launcher-config.json`, `launcher-window.json`, `logs/` and `webview/` live) via `platform::base_dir` (`main.rs:656`). On Windows (code in `platform/windows/paths.rs:117-131`) the order is:
   - **Portable mode**: the launcher's own folder if it contains `launcher-config.json` or an empty marker file `vodka-portable.txt` (`main.rs:768-770`).
   - **Legacy developer folder** `F:/UserData/larp-launcher`, only if it already holds a `launcher-config.json`, or in debug builds if its parent exists (`main.rs:751-754`).
   - Otherwise Tauri's app-config folder, which is `%APPDATA%\app.skuza.vodka` because of the `identifier` in `tauri.conf.json:5`.
2. Create the shared `Launcher` state (`main.rs:657`).
3. Become the single running launcher (or forward to the one already running) — `instance::enter` (`main.rs:658`), see [[larp-launcher - single instance and install locks]].
4. On Windows, delete a leftover `<launcher>.exe.old` from a previous self-update (`main.rs:659`), see [[larp-launcher - updater]].
5. If the first argument is `--play`, start **quick play** (game starts with no window); otherwise open the launcher window (`main.rs:660-661`), see [[larp-launcher - first run, quick play, window and shortcut]].
6. Any setup error is shown through `startup_failure` → `platform::startup_error` (a native error box) and printed to stderr (`main.rs:649-653`, `main.rs:684-686`).

### 3. Shared state (`Launcher`, `main.rs:38-59`)
| Field | Meaning |
|---|---|
| `base` | The base folder chosen above |
| `operations: Mutex<()>` | "Only one big job at a time": Play, shader preparation, runtime install, PC fixes, mod toggles, save import, shortcut edits, update |
| `pc_checks: Mutex<()>` | Held while the automatic PC checks run (they may call the NVIDIA driver, which can be slow) |
| `settings_io: Mutex<bool>` | Serialises all writes to settings files. The `bool` inside is the **frozen** flag: once an update has started, it is `true` and every write is refused |
| `session` | Quick-play state machine ([[larp-launcher - first run, quick play, window and shortcut]]) |
| `runner` | The process runner that starts and watches `vodka.exe` ([[larp-launcher - process runner]]) |

### 4. The lock rules
- `settings_write` (`main.rs:140-146`): take `settings_io`; if frozen, fail with **"An update is in progress"**.
- `begin_operation` (`main.rs:151-158`): **try** (never wait) to take `operations`; if taken, fail with the caller's "busy" message; then also pass `settings_write`. Always taken in this order (operations, then settings) to avoid deadlocks. Comment credits pLexiiCoGrapher's skuza-oss/vodka#1394 (`main.rs:148`).
- `freeze_for_update` (`main.rs:160-178`): take both; refuse if the game/runner is busy ("Stop VODKA before installing an update"); refuse if a PC check is running ("Checking your PC…"); set frozen = `true`; release the locks; run the update. If the update fails, unfreeze (`main.rs:174-176`). If it succeeds, the flag stays frozen forever because the new launcher process now owns the settings.
- `guarded_start` (`main.rs:376-393`): Play/prepare must hold both guards for the whole pre-flight, and refuses if the runner is already busy ("An operation is already running"). When called from quick play with no config, it loads (and possibly migrates) the saved config **under** the guards.
- `runtime_operation` (`main.rs:410-426`): installs runtimes (DLSS etc.) holding `operations` only, then also locks the installation folder (`instance::lock_install`).
- `guarded_pc_checks` (`main.rs:518-522`): holds `pc_checks`, checks the update is not frozen, runs checks. Deliberately does **not** take `operations`, so an automatic start-up check never blocks Play.
- `change_mod` (`main.rs:574-581`): mod changes hold both guards and refuse while the runner is busy ("Stop the current operation before changing mods.").

### 5. Bootstrap (first thing the page calls)
`bootstrap` (`main.rs:83-89`) runs `load_when_available` on a background thread (`main.rs:95-125`):
1. Take the settings lock. If an update is in progress, wait on `operations` (so a page reload during a failed update resumes after the rollback) (`main.rs:98-105`).
2. `first_run` = no `launcher-config.json` exists (checked **before** any migration) (`main.rs:106-107`).
3. Load the config; if it cannot be read, fall back to defaults and pass the error as a `notice` (`main.rs:108-111`). A broken config is never "first run" (`main.rs:114`).
4. Return platform capabilities, app version, system language, the config and its path, default launch options, the list of single-key bindings, the settings definitions for the UI, the notice, and any quick-play status waiting to be shown (`main.rs:112-124`).

### 6. Window close
When the user clicks close, the close is cancelled if the runner is busy or the updater is in its file-replacing phase (`main.rs:689-694`). Window geometry is then saved (`main.rs:695`).

### 7. Fixed outbound links (`open_link`)
The page can only open these named URLs (`main.rs:500-508`, `main.rs:556-566`): `sdk-license` (Microsoft SDK licence), `releases` (`github.com/skuza-oss/vodka/releases`), `report-issue` (the bug form, see [[larp-launcher - diagnostics report]]), `fluxer` (community chat), `kofi` (`ko-fi.com/skuza`), `larpcity-releases`, `nvidia-driver`. Anything else fails with "Unknown link".

## Every command the frontend can call
Guard column: **op** = needs the `operations` lock (fails at once if busy), **set** = needs `settings_io` not frozen, **rb** = refused while the runner is busy, **bg** = runs on a background thread, **main** = runs synchronously on Tauri's main thread (see Risks).

| Command | Defined at | Guard | What it does |
|---|---|---|---|
| `bootstrap` | `main.rs:83` | set (waits), bg | Loads config, platform facts, settings definitions, first-run flag, any pending quick-play status |
| `check_setup` | `platform/mod.rs:88` | op+set, rb, bg | Dry-run of the Play pre-flight checks; returns a message ([[larp-launcher - platform (Windows)]]) |
| `install_compiler_ipc` | `platform/mod.rs:109` | op, rb, bg | Installs the shader compiler (needs `consent`), then optionally re-runs the setup check |
| `import_launcher_settings` | `platform/mod.rs:130` | op+set, rb | Accepts or declines importing settings from an older launcher; returns the new config |
| `hardware_info` | `main.rs:127` | bg | GPU name, family, vendor, VRAM, CPU threads, OS, driver ([[larp-launcher - hardware, CPU check and VRAM advisor]]) |
| `check_path` | `main.rs:132` | main | Validates one folder/file picker value (`gameDir`, `larpExe`, `dataDir`, `cacheDir`, `modsDir`, `shaderReplace`, `bindings`, `mfgUnlocker`) |
| `inspect_game_dir` | `first_run.rs:19` | bg | Reads the game's version (1.0.2.1 or the manifest version) for display |
| `resolve_game_path` | `first_run.rs:26` | main | Turns a picked game folder into (folder, `game_scarlett_master.exe` path) |
| `save_config` | `main.rs:284` | set, main | Validates and atomically writes `launcher-config.json`; turns window-position memory on/off |
| `create_desktop_shortcut` | `shortcut.rs:31` | op, bg | Creates the "Play VODKA" quick-play shortcut on the desktop |
| `remove_desktop_shortcut` | `shortcut.rs:36` | op, bg | Removes that shortcut, only if it is still ours |
| `load_settings` | `main.rs:296` | waits for set lock, main | Reads `<data>/7952987A/settings.ini` into key → choice pairs |
| `save_settings` | `main.rs:302` | set, main | Applies changes to `settings.ini`, preserving comments and unknown keys |
| `load_bindings` | `main.rs:308` | waits for set lock, main | Reads `bindings.ini` (keyboard/mouse) with a content hash |
| `save_bindings` | `main.rs:320` | set, main | Writes edited bindings only if the file still has the hash the editor loaded |
| `reset_bindings` | `main.rs:336` | set, main | Writes default bindings, keeping the `Enabled` switch |
| `start_process` | `main.rs:351` | op+set, rb, bg | Starts Play, shader preparation or profile (`kind`) with the given config and pending settings changes |
| `stop_process` | `main.rs:395` | main | Stops the running game/preparation |
| `build_diagnostics` | `diagnostics.rs:165` | bg | Builds the redacted text report for bug reports |
| `runtime_status` | `main.rs:400` | bg | Lists runtime components (DLSS, Streamline, FSR, etc.) and whether they are installed |
| `open_runtime_folder` | `runtimes.rs:668` | main | Opens a runtime component's folder in Explorer |
| `install_runtimes` | `main.rs:428` | op, rb, install lock, bg | Downloads/installs runtime components (`id` = one, or all) |
| `import_runtime` | `main.rs:446` | op, rb, install lock, bg | Installs a runtime component from files the user picked |
| `check_update` | `main.rs:465` | bg (Windows only) | Asks GitHub (then the mirror) for the newest release |
| `previous_releases` | `main.rs:473` | bg (Windows only) | Lists older releases eligible for rollback |
| `install_update` | `main.rs:481` | freeze, bg (Windows only) | Downloads, verifies and installs a release (or a rollback tag) and restarts |
| `open_logs` | `main.rs:616` | set only if it must create the folder, main | Opens `<base>/logs` |
| `open_cache` | `main.rs:626` | main | Opens the shader/pipeline cache folder if it exists |
| `list_mods` | `main.rs:568` | none, main | Scans mod folders and VISE ([[larp-launcher - mods manager]]) |
| `check_mods_dir` | `main.rs:583` | main | Validates a picked extra mods folder |
| `toggle_mod` | `main.rs:588` | op+set, rb, main | Enables/disables a `.dll`/`.asi` mod by renaming it |
| `open_mods_folder` | `main.rs:603` | set while creating, main | Creates (if needed) and opens a mods/VISE folder |
| `toggle_vise` | `main.rs:593` | op+set, rb, main | Turns the VISE loader on/off by renaming its `xinput1_4.dll` proxy |
| `toggle_vise_item` | `main.rs:598` | op+set, rb, main | Enables/disables one VISE plugin (`.asi`) or script (`.luau`) |
| `open_link` | `main.rs:556` | main | Opens one of the fixed community URLs |
| `pc_checks` | `main.rs:524` | pc_checks + not frozen, bg | Runs the PC Setup checks for a console/texture choice ([[larp-launcher - PC setup checks]]) |
| `pc_fix` | `main.rs:537` | op, bg | Applies one PC Setup fix by `id` (NVIDIA profile, GPU preference, shaders, …) |
| `find_saves` | `main.rs:551` | main | Finds candidate save folders to import from |
| `import_saves` | `save_import/commands.rs:94` | op+set, rb, file transaction, bg | Old picker: replaces all saves from a folder |
| `current_saves` | `save_import/commands.rs:35` | bg | Counts current story slots, newest date and label |
| `list_save_backups` | `save_import/commands.rs:40` | bg | Lists save backups |
| `backup_saves` | `save_import/commands.rs:45` | op+set, rb, file transaction, bg | Makes a manual save backup |
| `restore_saves` | `save_import/commands.rs:56` | op+set, rb, file transaction, bg | Restores a backup (and backs up the current saves first) |
| `preview_save_import` | `save_import/commands.rs:68` | bg | Read-only preview of what an import would change |
| `import_save_slots` | `save_import/commands.rs:76` | op+set, rb, file transaction, bg | Imports a previewed set of slots, keeping other current slots |
| `open_saves_folder` | `save_import/commands.rs:106` | bg | Opens the saves folder or one backup |

Events the backend pushes to the page: `process-status` (from the runner; also consumed by quick play, `quick_play.rs:204`) and `update-progress` (`updater.rs:319-329`).

## File by file
- **`main.rs`** — shared state, lock helpers, bootstrap, most commands, community links, start-up, close handling, portable/legacy folder rules, and unit tests for the lock interplay (update vs PC probe vs runtime install vs mod change, `main.rs:180-282`), `open_cache` safety (`main.rs:635-642`), legacy folder (`main.rs:756-766`) and portable marker (`main.rs:772-786`).
- **`tests_contract.rs`** — "contract" tests: the exact JSON the page receives for an empty config on Windows (`tests_contract.rs:68-102`); first-run path discovery in isolated child processes so environment variables cannot leak between tests (`tests_contract.rs:26-66`, `106-197`); config migrations (`201-243`); unknown JSON keys dropped on rewrite (`245-271`); a malformed config boots with a notice and is not rewritten (`273-282`); every path-picker key's accept/reject rules (`284-370`); the `update-progress` payload shape (`372-388`). `start_fixture` retries a Linux "text file busy" spawn for up to 2 s (`11-24`).
- **`build.rs`** — sets `VODKA_BUILD_ID` (default `dev`) and `VODKA_SOURCE_COMMIT` (default `dev`) for the compiler (`build.rs:54-59`), and generates `shipped_shaders.rs` listing every replacement shader (`.hlsl` → `.dxil`, plus `.views/.interface/.cbvs/.srvs/.tsrvs/.tuavs` sidecars) found in `shaders/replace`, as `SHIPPED_SHADERS` and `RELEASE_SHADERS` (minus retired ones) (`build.rs:5-48`). The updater uses these to know which old shader files it may remove.
- **`Cargo.toml`** — package `larp-launcher` version **0.7.6**, Rust 2024 edition, its own `[workspace]` (not part of the main game workspace). Notable dependencies: `reqwest` blocking with `rustls` (no OpenSSL), `zip` deflate only, `tauri-plugin-single-instance`, `windows` 0.61 for Win32 calls (`Cargo.toml:1-30`).
- **`tauri.conf.json`** — product name **VODKA**, version 0.7.6, identifier **`app.skuza.vodka`**; dev server `http://127.0.0.1:1420`; the main window is created by code (`"create": false`), frameless, 1040×700, minimum 820×560, background `#0c0b0a`; content-security policy allows only local content and IPC; no installer bundle (`tauri.conf.json:1-29`).
- **`capabilities/main.json`** — what the page may do beyond commands: Tauri defaults, minimise/maximise/close/drag the window, read maximised state, set zoom, and open a file dialog (`capabilities/main.json:1-15`). No shell or filesystem plugin access, which is good.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `Launcher` | `main.rs:38` | Shared state and locks |
| `Reply<T>` / `reply` | `main.rs:61-65` | Turns Rust errors into the string the page shows (full cause chain) |
| `Bootstrap` | `main.rs:67-81` | First payload to the page |
| `load_when_available` | `main.rs:95` | Bootstrap body; survives a page reload during an update |
| `settings_write` | `main.rs:140` | Settings write gate with the frozen flag |
| `begin_operation` | `main.rs:151` | Exclusive operation gate |
| `freeze_for_update` | `main.rs:160` | Puts the launcher into update mode |
| `guarded_start` / `launch_process` | `main.rs:364-393` | Admission for Play / prepare |
| `runtime_operation` | `main.rs:410` | Admission for runtime installs |
| `guarded_pc_checks` | `main.rs:518` | Admission for automatic PC checks |
| `change_mod` | `main.rs:574` | Admission for mod changes |
| `COMMUNITY_LINKS` | `main.rs:500` | Allow-listed URLs |
| `BUILD_ID` | `main.rs:647` | Build stamp kept in the exe |
| `setup_launcher` | `main.rs:655` | Start-up sequence |
| `use_legacy_directory`, `portable_directory` | `main.rs:752`, `main.rs:768` | Base folder rules |
| `isolated`, `start_fixture` | `tests_contract.rs:28`, `:11` | Test helpers |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `vodka-portable.txt` (file beside the exe) | absent | Forces portable mode: all launcher files beside the exe | `main.rs:769` |
| `F:/UserData/larp-launcher` (folder) | — | Developer legacy base folder, used only if it already has a config (or in debug builds) | `platform/windows/paths.rs:122`, `main.rs:753` |
| `--play` (first argument) | absent | Quick play: start the game without a launcher window | `main.rs:660` |
| `--after-update=<ticket>` | absent | Internal: restart after self-update | `instance.rs:15` |
| `VODKA_BUILD_ID` (build time) | `dev` | Release identity in both exes; diagnostics and rollback compare it | `build.rs:54-56` |
| `VODKA_SOURCE_COMMIT` (build time) | `dev` | Linux source stamp | `build.rs:57-59` |
| `LARP_GAME_DIR`, `LARP_DATA_DIR`, `LARP_CACHE_DIR`, `LARP_MNK_BINDINGS`, `LARP_SHADER_REPLACE` | unset | Seed first-run paths (tested here, read in platform code) | `tests_contract.rs:159-165` |
| `VODKA_LAUNCHER_CONTRACT_FIXTURE` | unset | Test only: marks the isolated child test process | `tests_contract.rs:29` |
| Window size | 1040×700, min 820×560 | Launcher window | `tauri.conf.json:18-21` |

## Log messages
The launcher backend in these files does not write to `launcher.log` itself (that file is written by the runner, `process/runner.rs:137`). Messages the user may see in the UI or an error box:
- **"An update is in progress"** — a settings write was attempted after an update started.
- **"Another installation or update is already in progress"** — Play/update refused because another big job holds the lock.
- **"Stop VODKA before installing an update"** / **"Checking your PC…"** — update refused because the game is running or a PC check is running.
- **"An operation is already running"** — Play pressed while the runner is busy.
- **"Stop the current LARP operation before installing runtimes"**, **"Stop the current operation before changing mods."**
- **"The cache folder does not exist yet. Prepare shaders first."** — `open_cache`.
- **"Unknown link"** — `open_link` with a name not in the list.
- **"LARP Launcher failed to start"** — Tauri itself failed (panic message).

## Performance
- None of this code runs during gameplay frames. Its only effect on the game is what it passes at launch.
- **Synchronous commands run on Tauri's main thread.** In Tauri 2 a command without `async` runs on the main (window) thread **(unsure for this exact Tauri version, but this is Tauri 2's documented default)**. Commands like `list_mods` (which can read and SHA-256 hash a 16 MB DLL, see [[larp-launcher - mods manager]]), `toggle_mod`, `save_settings`, `save_bindings` and `save_config` do disk I/O there, so the launcher window can freeze briefly on a slow disk. On the owner's SATA SSD this should be milliseconds, not seconds.
- `operations` uses `try_lock`, so the UI never waits behind a long job; it gets an error instead.
- The WebView2 window itself costs memory and some CPU while open; quick play avoids creating it at all ([[larp-launcher - first run, quick play, window and shortcut]]).

## Risks, bugs and oddities
1. **Close button silently does nothing while the game runs.** `api.prevent_close()` is called with no message when the runner is busy (`main.rs:690-693`). The frontend may show something **(unsure)**. Confidence medium.
2. **`begin_close` latches.** `updater::begin_close()` sets a "closing" flag that is never cleared (`updater.rs:663-670`). If something later cancels the close, any future update attempt fails with "VODKA is closing". Low impact. Confidence medium.
3. **Developer-specific legacy path** `F:/UserData/larp-launcher` is baked in (`platform/windows/paths.rs:122`). Harmless unless a player happens to have that folder with a config. Confidence high.
4. **Mutex poisoning.** All `lock().unwrap()` calls (`main.rs:102`, `123`, `175`, `298`, `315`, `519`) will panic forever after any panic while holding the lock. Low likelihood. Confidence medium.
5. **`load_settings` and `load_bindings` take `settings_io` directly** (`main.rs:298`, `main.rs:315`) rather than `settings_write`; that is intentional (reads stay allowed while frozen) but means a read can wait behind a slow write on the main thread. Low.
6. **App identity is upstream's.** `identifier: app.skuza.vodka` decides the default settings folder and the single-instance lock folder; a fork that keeps it will share settings and the "already running" lock with an installed upstream VODKA. See the updater note's identity list. Confidence high.

## How it could be improved
1. **[stability] [maintainability]** Change `tauri.conf.json:3-5` (`productName`, `identifier`) and `Cargo.toml:2-3` to Overproof's own identity, with a one-time import from `%APPDATA%\app.skuza.vodka`, so Overproof and VODKA can coexist. Impact high for the fork, effort small–medium.
2. **[low-end]** Make file-touching commands `async` + `spawn_blocking` (`list_mods`, `toggle_mod`, `toggle_vise*`, `save_config`, `save_settings`, `save_bindings`, `reset_bindings`, `load_*`, `find_saves`, `check_mods_dir`) so the launcher UI never hitches. Impact low–medium, effort small.
3. **[stability]** Return a reason when close is prevented (emit an event like "Stop the game first") instead of silently ignoring the click (`main.rs:690-693`). Impact low, effort small.
4. **[low-end]** Default to quick play after first setup (e.g. a "Start game directly next time" option) so WebView2 never runs during play on a 6-core CPU. Impact low–medium, effort small.
5. **[maintainability]** Remove or gate the `F:/UserData/larp-launcher` legacy path behind debug builds only. Impact low, effort small.
6. **[maintainability]** Replace `lock().unwrap()` with `lock().unwrap_or_else(|e| e.into_inner())` for the plain data mutexes so one panic cannot brick later commands. Impact low, effort small.

## Related
- [[larp-launcher - config and settings.ini]]
- [[larp-launcher - keybindings (bindings.ini)]]
- [[larp-launcher - hardware, CPU check and VRAM advisor]]
- [[larp-launcher - first run, quick play, window and shortcut]]
- [[larp-launcher - single instance and install locks]]
- [[larp-launcher - diagnostics report]]
- [[larp-launcher - mods manager]]
- [[larp-launcher - save import, backup and restore]]
- [[larp-launcher - updater]]
- [[larp-launcher - process runner]] · [[larp-launcher - platform (Windows)]] · [[larp-launcher - PC setup checks]] · [[launcher-frontend - overview]]
