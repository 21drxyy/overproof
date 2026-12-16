---
crate: larp-launcher
files:
  - launcher/src-tauri/src/platform/linux/mod.rs (88 lines)
  - launcher/src-tauri/src/platform/linux/checks.rs (111 lines)
  - launcher/src-tauri/src/platform/linux/desktop.rs (57 lines)
  - launcher/src-tauri/src/platform/linux/hardware.rs (224 lines)
  - launcher/src-tauri/src/platform/linux/instance.rs (10 lines)
  - launcher/src-tauri/src/platform/linux/launch.rs (142 lines)
  - launcher/src-tauri/src/platform/linux/lease.rs (124 lines)
  - launcher/src-tauri/src/platform/linux/legacy_config.rs (199 lines)
  - launcher/src-tauri/src/platform/linux/paths.rs (393 lines)
  - launcher/src-tauri/src/platform/linux/runner.rs (297 lines)
  - launcher/src-tauri/src/platform/linux/shortcut.rs (179 lines)
lines: 1824
tags: [audit, audit/larp-launcher, topic/platform, topic/linux, topic/launcher]
aliases: [Linux launcher, Proton, Wine, umu-run, PROTONPATH, WINEPREFIX, VODKA_RUNNER, run.sh, setup.sh, common.sh, --print-env, --print-layout, --check, --install-compiler, Windows SDK compiler download, Install, Environment capture, LARP_LINUX_DATA, LARP_LINUX_CACHE, LARP_GAME_EXE, VODKA_EXPECTED_CORE, VODKA_DEV_ROOT, Linux pins, graphics overrides, frame_generation off pin, process group SIGTERM SIGKILL, runner lease monitor, --monitor-runner-lease, legacy launcher.json import, AppImage, xdg-open, VODKA.desktop, nvidia-smi, /sys/class/drm]
---
# Platform layer (Linux): running VODKA through Proton or Wine

**In one paragraph:** On Linux the launcher never starts `vodka.exe` directly. It runs the bundled shell scripts (`linux/run.sh`, `setup.sh`, `common.sh`) with `/bin/bash`, a cleaned copy of your environment, and a set of variables that pick Proton (through `umu-run`) or Wine, the Wine prefix (a folder that acts as a fake Windows C: drive), and the game. The scripts translate paths to `Z:\...` and start the Windows core. This layer also kills the whole process group on Stop, keeps a separate monitor process holding the install lock, reads GPU facts from `/sys`, imports settings from the older Linux launcher, and writes a `.desktop` shortcut. The owner plays on Windows, so this is reference material.

## At a glance
| | |
|---|---|
| Job | Linux implementation of the platform boundary |
| Runs on | IPC threads and the runner worker |
| Hot path? | `RunningChild::poll` scans `/proc` every 60 ms while playing (cheap but not free) |
| Depends on | `rustix`, `linux/*.sh` scripts, `realpath`, `xdg-open`, `nvidia-smi` |
| Used by | same callers as [[larp-launcher - platform layer (Windows)]] |

## How it works

### 1. Environment capture and path rules (`paths.rs`)
`Environment::capture` copies your environment but drops `BASH_ENV`, `ENV`, `SHELLOPTS`, `BASHOPTS`, `CDPATH`, `GLOBIGNORE` and `BASH_FUNC_*` (things that could run code inside the scripts) and keeps only absolute `PATH` entries plus `/usr/bin:/bin` (`paths.rs:14-35`). Paths must be absolute without `:`, `\` or newlines (`expand`, `paths.rs:60-72`); `resolved` canonicalizes through `/usr/bin/realpath -m` to match the scripts (`paths.rs:73-85`). Data defaults to `$XDG_DATA_HOME/vodka/data` (or `LARP_LINUX_DATA`/`LARP_DATA_DIR`), cache to `$XDG_CACHE_HOME/vodka` (or `LARP_LINUX_CACHE`/`LARP_CACHE_DIR`), config base to `$XDG_CONFIG_HOME/vodka` unless portable (`paths.rs:139-167`). Automatic paths are remembered in `linux.automatic` and not written to disk unless you change them (`for_storage`, `paths.rs:182-199`).

### 2. The installation (`Install`, `paths.rs:214-299`)
The scripts must be real files (not links) in `<launcher folder>/linux` (or `VODKA_DEV_ROOT` in debug builds); `vodka.exe` must be beside the launcher. `setup.sh --print-layout` returns the core and shader paths, which must stay inside the installation. Scripts run with `env_clear()` + the captured environment, stdin closed, and `VODKA_EXPECTED_CORE` set.

### 3. Launch context (`runner.rs`)
`LaunchContext::resolve` (`runner.rs:154-192`): validates the core, removes inherited `LARP_OWNED`, finds the game exe (`LARP_GAME_EXE`/`LARP_GAME_DIR` fallback), computes separate Proton and Wine prefixes (must differ), sets `PROTONPATH` or `WINE`, `LARP_FSR_PATH` from the FSR folder option, `VODKA_RUNNER`, `WINEPREFIX`, the **pinned graphics overrides** (`frame_rate`, `display_mode`, `upscaler`, `upscaler_mode`, `frame_generation`; default pin `frame_generation = off`) as `LARP_FRAME_RATE`, `LARP_DISPLAY_MODE`, `LARP_UPSCALER`, `LARP_UPSCALER_SCALE` (as a number, e.g. Quality = 0.6666666666666666), `LARP_FRAME_GENERATION` (`runner.rs:63-96`), plus `LARP_LINUX_DATA`, `LARP_LINUX_CACHE`, `LARP_SHADER_REPLACE`. Pinned keys are not saved into `settings.ini` (`settings_changes`, `runner.rs:287-290`). Unlike Windows, **other inherited `LARP_*` are not wiped**, and `inherited()` honours user values such as `LARP_DLSS_PATH`. Prepare Shaders removes `LARP_MODS_DIR`, `LARP_MNK_BINDINGS`, `LARP_NO_MODS`, `LARP_RAIN_FIX` (`runner.rs:193-206`). Args: `run.sh <core args...>`; Play adds `<game exe> --`; Prepare adds `--prepare-shaders|--translate <game> --`. `preflight` runs `setup.sh --check` (optional) and `run.sh --print-env` with the same environment and fails the launch with "Linux setup failed (...)" (`runner.rs:207-247`). `install_compiler` (needs consent to the Microsoft Windows SDK licence) runs `setup.sh --install-compiler` under the install lock (`runner.rs:249-258`).

### 4. Process control (`launch.rs`, `lease.rs`)
The runner gets its own process group; spawn verifies it (`launch.rs:20-39`). Stop sends SIGTERM to the group, SIGKILL after 0.9 s, and errors "Runner group did not stop after SIGKILL" after 8 s (`launch.rs:48-69`). Exit is reported only when no group member is alive (`live_group` scans `/proc/*/stat`, ignoring zombies) (`launch.rs:72-116`). A **monitor process** (the launcher re-run with `--monitor-runner-lease`) holds the lock files; the runner writes its PID to the monitor before `exec`; if the launcher crashes, the monitor keeps the lock until the group is gone (`lease.rs`).

### 5. Checks, hardware, desktop, legacy settings
- `run_checks` (`checks.rs:52-101`): GPU (Info, "Guest selection unverified"), VRAM preset, memory (RAM, swap, free cache space; Warn under 15 GB RAM or 20 GB free), game exe, shader pack, and a full `dry_check` ("Files and runner found. Vulkan and gameplay are unverified."). Only the `shaders` fix exists (`checks.rs:102-111`).
- `hardware` (`hardware.rs`): reads `/etc/os-release`, every `/sys/class/drm/cardN/device/uevent`, driver module version, AMD `mem_info_vram_total`; for NVIDIA calls `nvidia-smi` with a 750 ms deadline and matches cards by PCI address; cached for the session.
- `desktop.rs`: refuses to start without a display (`DISPLAY`, `WAYLAND_DISPLAY`, ...), opens links with `/usr/bin/xdg-open`, error dialogs via Tauri.
- `instance.rs`: uses the AppImage path when running as an AppImage.
- `legacy_config.rs`: imports `~/.config/vodka/launcher.json` (old Linux launcher) or `app.skuza.vodka/launcher-config.json`, validating every value; the source is never modified; import happens once and must be accepted or declined before launching ("Review the previous Linux launcher settings first").
- `shortcut.rs`: writes `VODKA.desktop` with careful two-layer escaping, refuses paths with `%`, `=`, newlines or tabs, and removes it by moving it into a private temp folder with no-overwrite renames and re-verifying before unlinking.

## File by file
- **`linux/mod.rs`** – module list, `command`, NVIDIA profile stubs, `host_facts` (Linux capabilities: manual updates, `vodka-linux-x86_64.tar.gz`, actions incl. `checkSetup`, `installCompiler`, pickers for Proton/Wine/prefixes/FSR, repair messages), `dry_check`.
- **`linux/checks.rs`** – memory check, `run_checks`, `apply`.
- **`linux/desktop.rs`** – display check, `xdg-open`, error dialog.
- **`linux/hardware.rs`** – DRM/sysfs + `nvidia-smi` facts, cache, two tests (also compiled on Windows).
- **`linux/instance.rs`** – AppImage-aware launcher path.
- **`linux/launch.rs`** – `RunningChild` with process-group signalling, `live_group`, a stop-escalation test.
- **`linux/lease.rs`** – lock monitor process and spawn wiring.
- **`linux/legacy_config.rs`** – old settings parser, `candidate`, `prior`, `accept`, `ready`, a schema test.
- **`linux/paths.rs`** – `Environment`, `base_dir`, `save_candidates`, `for_storage`, `initial`, `Install`, locale, tests, `shader_dir`, `check_path`, `migrate_core`.
- **`linux/runner.rs`** – `Runner` (Proton/Wine), `Options`, `PIN_KEYS`, `overrides`, prefixes, `LaunchContext`, `prepare`, `preflight`, `install_compiler`, `validate_runtime`.
- **`linux/shortcut.rs`** – `.desktop` entry creation/inspection/removal and escaping tests.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `Environment` | `paths.rs:12` | sanitized env map + path helpers |
| `Install` | `paths.rs:215` | trusted script/core/shader layout |
| `LaunchContext::resolve` | `runner.rs:154` | builds the Linux launch environment |
| `Options::overrides` | `runner.rs:71` | pins → `LARP_*` |
| `RunningChild::poll` | `launch.rs:48` | group SIGTERM/SIGKILL, quiescence |
| `lease::spawn` / `monitor` | `lease.rs:66` / `31` | crash-safe lock holder |
| `prior` / `accept` | `legacy_config.rs:120` / `152` | old settings import |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `VODKA_RUNNER` | `proton` | default runner and which prefix inherits `WINEPREFIX` | `runner.rs:102`, `paths.rs:204` |
| `WINEPREFIX` | `$XDG_DATA_HOME/vodka/<runner>` | prefix | `runner.rs:97-112` |
| `PROTONPATH` / `WINE` | from options | runner tool | `runner.rs:168-177` |
| `LARP_GAME_EXE`, `LARP_GAME_DIR` | | game fallback | `runner.rs:131-134`, `paths.rs:112-115` |
| `LARP_LINUX_DATA`, `LARP_DATA_DIR`, `LARP_LINUX_CACHE`, `LARP_CACHE_DIR` | XDG paths | state folders | `paths.rs:139-155` |
| `LARP_SHADER_REPLACE` | | custom pack | `paths.rs:270`, `347` |
| `VODKA_DEV_ROOT` | (debug only) | dev install root | `paths.rs:223-225` |
| `VODKA_EXPECTED_CORE` | set by launcher | script sanity | `paths.rs:285-288` |
| `HOME`, `XDG_*`, `PATH`, `LC_ALL/LC_MESSAGES/LANG` | | paths and language | `paths.rs` |
| pins | `frame_generation=off` | forced settings | `runner.rs:58` |
| stop timings | TERM, KILL after 0.9 s, give up 8 s | Stop | `launch.rs:54-60` |
| `nvidia-smi` deadline | 750 ms | GPU facts | `hardware.rs:163` |

## Log messages
`Linux setup failed (<status>): <stderr>`, `Could not verify a private runner process group`, `Runner group did not stop after SIGKILL`, `Signalling the Linux runner group`, `Missing or linked launcher script: ...`, `Extract the complete Linux package beside the launcher`, `The runtime is outside this installation`, `The selected core differs from this installation. Select ...`, `Choose separate Wine and Proton prefixes`, `Review the previous Linux launcher settings first`, `Repair <file> before importing settings`, `VODKA needs a graphical desktop session...`, `Install xdg-utils to open links and folders`.

## Performance
`live_group` reads every `/proc/<pid>/stat` each 60 ms poll while the game runs (a few hundred small reads); minor CPU. Everything else is one-off.

## Risks, bugs and oddities
1. Inherited `LARP_*` are **not** wiped on Linux (only `LARP_OWNED`), so behaviour differs from Windows; a stale variable in the user's shell profile can silently override launcher options. Medium.
2. `/proc` scanning every 60 ms during play (`launch.rs:64`, `75`). Low.
3. A restricted `/proc` (hidepid) makes `poll` error rather than wait (`launch.rs:91-100`). Low.

## How it could be improved
1. **Wipe managed `LARP_*` on Linux too** (as Windows does) **[stability]**. Impact medium, effort small.
2. **Use `pidfd`/`waitid` on the group less often** (e.g. 250 ms) while playing **[low-end]**. Impact low, effort small.

## Related
- [[larp-launcher - platform layer (Windows)]]
- [[larp-launcher - launch (game command line and environment)]]
- [[larp-launcher - process runner (game process, log capture, shader preparation progress)]]
- [[larp-launcher - PC setup checks and fixes (System tab)]]
