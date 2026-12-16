---
crate: larp-launcher
files:
  - launcher/src-tauri/src/platform/mod.rs (137 lines)
  - launcher/src-tauri/src/platform/windows/mod.rs (34 lines)
  - launcher/src-tauri/src/platform/windows/launch.rs (92 lines)
  - launcher/src-tauri/src/platform/windows/lease.rs (52 lines)
  - launcher/src-tauri/src/platform/windows/instance.rs (4 lines)
  - launcher/src-tauri/src/platform/windows/desktop.rs (57 lines)
  - launcher/src-tauri/src/platform/windows/hardware.rs (102 lines)
  - launcher/src-tauri/src/platform/windows/paths.rs (144 lines)
  - launcher/src-tauri/src/platform/windows/shortcut.rs (210 lines)
lines: 832
tags: [audit, audit/larp-launcher, topic/platform, topic/windows, topic/launcher]
aliases: [platform layer, WRAPPED, UPDATES, Capabilities, capabilities, check_setup, install_compiler_ipc, import_launcher_settings, LaunchContext Windows, CREATE_NO_WINDOW, command, RunningChild, kill on Stop, lease, install lock, deny-share lock, inheritable handles, launcher_path, explorer open, WebView2 missing, Evergreen WebView2 Runtime, hardware detect, DXGI adapter, driver version, Windows 11 build, first-run paths, initial config, portable install, base_dir, F:/UserData/larp-launcher, shader_dir, desktop shortcut, VODKA.lnk, quick play shortcut, VODKA (quick play).lnk, system_language]
---
# Platform layer (Windows): the Windows-specific pieces of the launcher

**In one paragraph:** The launcher is shared between Windows and Linux. Everything that differs by operating system lives behind `platform/`, which picks the Windows or Linux implementation at compile time. On Windows this layer creates the `vodka.exe` child process without a console window, wipes stale managed `LARP_*` variables, starts/stops it, keeps the "installation in use" lock alive while the game runs, finds the default folders on first run, reads GPU/OS facts, opens folders in Explorer, shows a message box when WebView2 is missing, and creates or removes the desktop shortcut.

## At a glance
| | |
|---|---|
| Job | OS boundary: process creation, locks, paths, hardware facts, shell integration |
| Runs on | Whatever thread calls it (IPC threads, runner worker) |
| Hot path? | No (`RunningChild::poll` every 60 ms during play is two cheap system calls) |
| Depends on | `windows` crate (Win32), `tauri`, `config.rs`, `instance.rs`, `shortcut.rs`, `quick_play.rs` |
| Used by | [[larp-launcher - launch (game command line and environment)]], [[larp-launcher - process runner (game process, log capture, shader preparation progress)]], [[larp-launcher - PC setup checks and fixes (System tab)]], [[larp-launcher - runtimes (DLSS, FSR, XeSS, Streamline downloads)]] |

## How it works

### 1. The shared boundary (`platform/mod.rs`)
- Compiles `windows` or `linux`; any other OS is a compile error (`mod.rs:1-11`). On Windows test builds it also compiles the Linux shortcut code to test its quoting (`mod.rs:13-16`).
- `WRAPPED = cfg!(linux)` (the Linux shell script owns the guest), `UPDATES = cfg!(windows)` (auto-update only on Windows), `authorize_update`, `runtime_allowed` (Agility only on Windows) (`mod.rs:23-35`).
- `Capabilities` (`mod.rs:37-86`) tells the UI what this build can do: Windows = automatic updates, archive `vodka-win64.zip`, NVIDIA profile, Agility, shortcut, required checks `cpu, gamefiles, shaders`, actions `play, shaders, profile, update`, folder pickers, key hint Ctrl+K, and the current core/shader/data/cache/log paths.
- IPC commands `check_setup`, `install_compiler_ipc`, `import_launcher_settings` (`mod.rs:88-137`) run Linux setup; on Windows the underlying functions bail ("Linux setup is unavailable", `windows/mod.rs:23-31`).

### 2. Starting and stopping the game (`windows/launch.rs`)
- `command(path)` sets `CREATE_NO_WINDOW` (0x08000000) so no console flashes (`launch.rs:2-10`).
- `LaunchContext::child` creates `vodka.exe`, sets the working folder to the runtime folder, and removes every managed `LARP_*` found in the launcher's environment (`launch.rs:23-32`). `inherited` always returns `None` (`launch.rs:33-35`), so user path overrides are not honoured on Windows.
- `play` adds `run <game>\game_scarlett_master.exe --execute`; `prepare` adds `prepare-shaders <game>` or `translate <game>` (`launch.rs:36-52`).
- `RunningChild::spawn` goes through `Installation::spawn` (install lock); `poll` kills the child if Stop was pressed and it is still alive, then `try_wait` (`launch.rs:57-76`).
- `warp()` reads `LARP_WARP`, `mouse_override()` reads `LARP_MOUSE_RAW_THREAD` (`launch.rs:86-91`).

### 3. Keeping the install lock while the game runs (`windows/lease.rs`)
Lock files are opened with **share mode 0** (nobody else can open them) rather than byte-range locks, because a deny-share open stays exclusive until the last handle closes (`lease.rs:15-23`). At spawn, each lock handle is duplicated as **inheritable** so the game process holds the lock too; the duplicates in the launcher are closed right after `spawn` (`lease.rs:25-52`). Effect: an update or a System fix cannot replace files under a running game, even if the launcher itself is closed or crashes.

### 4. Hardware facts (`windows/hardware.rs`)
`detect()` (`hardware.rs:5-85`) picks the first real (non-software, has VRAM or is NVIDIA/AMD/Intel) adapter in high-performance order, and returns GPU name, vendor ID, dedicated VRAM, a driver version (NVIDIA style `572.16`, otherwise `UMD a.b.c.d`), architecture (from the name), logical core count (12 on the 5600G), and OS ("Windows 11 · 10.0.26300" when build ≥ 22000). Called at every Play (vendor check) and by the NVIDIA profile probe.

### 5. First-run paths and portable installs (`windows/paths.rs`)
- `initial(base)` (`paths.rs:22-82`) builds the first config: game folder from `LARP_GAME_DIR`, else the current folder / launcher folder / its parent if it contains `game_scarlett_master.exe`; core = first of `vodka.exe`, `bin\vodka.exe`, `larp.exe`, `bin\larp.exe` beside the launcher, current folder or game folder; bindings from `LARP_MNK_BINDINGS` or an existing `<game>\bindings.ini`; data from `LARP_DATA_DIR`, else an existing `<game>\data` or `<launcher>\data`, else `<base>\data`; cache from `LARP_CACHE_DIR`, else an existing `<launcher>\cache` (portable, issue #709), else `<base>\cache`; shader-replace from `LARP_SHADER_REPLACE`.
- `base_dir` (`paths.rs:117-133`): the launcher folder if it is marked portable; else the legacy developer folder `F:/UserData/larp-launcher` if `use_legacy_directory` allows it; else the normal app-data folder.
- `shader_dir(root)`: `<root>\shader-replace`, else the source tree (`paths.rs:135-140`).
- `system_language()` uses the Windows **display** language (not regional format) (`paths.rs:6-20`).
- `save_candidates()` is documented in [[larp-launcher - PC setup checks and fixes (System tab)]].

### 6. Shell integration
- `open` runs `%WINDIR%\explorer.exe <target>` (`desktop.rs:4-14`).
- `startup_error` shows a Win32 message box; if WebView2 cannot be detected it adds instructions to install the Evergreen WebView2 Runtime with the Microsoft link, then exits (`desktop.rs:16-57`).
- `launcher_path` = the launcher's own exe (`instance.rs`).
- Desktop shortcut (`shortcut.rs`): `VODKA.lnk` (and an alternate name `VODKA (quick play).lnk`). `write` creates a Shell Link to the launcher with its icon and working folder, and for Quick Play the quick-play argument and description "Play VODKA" (`shortcut.rs:151-168`). `inspect` reads at most 1 MiB of an existing `.lnk` through an in-memory stream (never resolving or executing the target) and recognises it only if target, args, description, icon, folder, no hotkey, normal window and no "run as admin" all match (`shortcut.rs:59-114`). `remove` opens the file with a handle that blocks changes, re-verifies the same file, and deletes through that handle, so a user-modified shortcut is never deleted ("The desktop shortcut changed. The file was kept.") (`shortcut.rs:116-149`).

## File by file
- **`platform/mod.rs`** – the OS switch, `WRAPPED`/`UPDATES`, `authorize_update`, `runtime_allowed`, `Capabilities`/`capabilities`, and the three Linux-setup IPC commands.
- **`platform/windows/mod.rs`** – module list and Windows stubs for Linux-only functions (`ready`, `accept`, `dry_check`, `install_compiler`, `host_facts`).
- **`platform/windows/launch.rs`** – `command`, `LaunchContext`, `prepare`, `validate_runtime` (no-op), `RunningChild`.
- **`platform/windows/lease.rs`** – deny-share lock options, sharing-violation detection, inheritable lock handles at spawn.
- **`platform/windows/instance.rs`** – `launcher_path`.
- **`platform/windows/desktop.rs`** – Explorer open, WebView2 error box, and its test.
- **`platform/windows/hardware.rs`** – `detect`, `driver_version`, test; also includes the Linux hardware file in tests.
- **`platform/windows/paths.rs`** – `system_language`, `initial`, `existing_subdir`, `save_candidates`, `base_dir`, `shader_dir`, aliases for path validation and core migration.
- **`platform/windows/shortcut.rs`** – Shell Link read/write/remove and a test that the link has the right icon and folder.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `Capabilities` | `platform/mod.rs:39` | what the UI may offer |
| `LaunchContext::child` | `windows/launch.rs:23` | child + managed env wipe |
| `RunningChild::poll` | `windows/launch.rs:70` | Stop = kill, then check exit |
| `lease::spawn` | `windows/lease.rs:44` | child inherits the install lock |
| `detect` | `windows/hardware.rs:5` | GPU / VRAM / driver / OS / cores |
| `initial` / `base_dir` | `windows/paths.rs:22` / `117` | first-run folders, portable mode |
| `inspect` / `write` / `remove` | `windows/shortcut.rs:59` / `151` / `116` | desktop shortcut |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `LARP_GAME_DIR`, `LARP_MNK_BINDINGS`, `LARP_DATA_DIR`, `LARP_CACHE_DIR`, `LARP_SHADER_REPLACE` | unset | first-run defaults only (then wiped before launch) | `paths.rs:31-77` |
| `LARP_WARP` | unset | software adapter flag | `launch.rs:87` |
| `LARP_MOUSE_RAW_THREAD` | unset | disables TrueKeys auto-switch | `launch.rs:90` |
| `WINDIR` | | Explorer path | `desktop.rs:5` |
| `F:/UserData/larp-launcher` | | legacy dev base folder | `paths.rs:122` |
| `CREATE_NO_WINDOW` | 0x08000000 | no console window | `launch.rs:7` |

## Log messages
- `Starting vodka.exe` – spawn failed (context on the error).
- `VODKA could not open the launcher window.` + WebView2 instructions (message box).
- `Opening the target with Explorer`, `The Windows folder could not be located`.
- `The desktop shortcut changed. The file was kept.`, `Opening the desktop shortcut for removal`, `Removing the desktop shortcut`, `Reading the desktop shortcut`.

## Performance
Nothing here runs per frame. `detect()` creates a DXGI factory (tens of ms **(unsure)**) at each Play and again in the NVIDIA profile probe; caching it per session (as Linux does) would save a little start-up time.

## Risks, bugs and oddities
1. **Stop only terminates `vodka.exe`** (`launch.rs:71-73`), no job object. Low.
2. **Every inheritable handle is inherited** at spawn, not just the lock duplicates (`lease.rs:44-52`, Rust's `Command` with redirected stdio enables inheritance). Other inheritable handles the launcher might own at that moment also leak into the game **(unsure if any exist)**. Low.
3. **`detect()` is uncached** on Windows (`hardware.rs:5`), unlike Linux's `OnceLock`. Low.
4. **Hard-coded developer path** `F:/UserData/larp-launcher` (`paths.rs:122`); harmless if `use_legacy_directory` refuses it in release builds **(unsure, function not read)**. Low.
5. Shortcut description "Play VODKA" and names `VODKA.lnk` are VODKA-branded; the Overproof fork should rename them (and the alternate name) carefully, since `inspect` matches exact strings and would no longer recognise old shortcuts. Medium for the fork.

## How it could be improved
1. **Kill the game's whole process tree with a Job Object** **[stability]**. Impact low, effort medium.
2. **Cache `hardware::detect()` per session** **[maintainability]**. Impact low, effort small.
3. **Set the game process priority / CPU affinity hints optionally** (e.g. "above normal" for `vodka.exe`, launcher "below normal") **[low-end] [stutter]** – on a 6-core CPU this keeps launcher, browser and Discord work from preempting the game's render threads. Impact low-medium, effort small.
4. **Rebrand shortcut names with a migration** that still recognises old `VODKA.lnk` files **[maintainability]**. Impact low, effort small.

## Related
- [[larp-launcher - platform layer (Linux)]]
- [[larp-launcher - launch (game command line and environment)]]
- [[larp-launcher - process runner (game process, log capture, shader preparation progress)]]
- [[larp-launcher - PC setup checks and fixes (System tab)]]
