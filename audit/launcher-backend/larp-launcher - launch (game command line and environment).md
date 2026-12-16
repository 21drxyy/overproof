---
crate: larp-launcher
files:
  - launcher/src-tauri/src/process.rs (113 lines)
  - launcher/src-tauri/src/process/environment.rs (487 lines)
  - launcher/src-tauri/src/process/plan.rs (81 lines)
  - launcher/src-tauri/src/process/runtimes.rs (108 lines)
  - launcher/src-tauri/src/process/tests_contract.rs (608 lines)
  - launcher/src-tauri/src/process/tests_launch.rs (751 lines)
  - launcher/src-tauri/src/process/tests_linux.rs (324 lines)
lines: 2472
tags: [audit, audit/larp-launcher, topic/launch, topic/environment-variables, topic/launcher]
aliases: [launch command, Play button, how the game is started, vodka.exe run arguments, environment variables the launcher sets, LARP_ env vars, managed env keys, MANAGED_LARP_ENV_KEYS, is_managed_larp_env, prepare_command, build, planned, configure_for_vendor, prepare-shaders arguments, translate fallback, --console, --stream-budget, --card-budget, -skipToIIS, LARP_LOG, LARP_GAME_DIR, LARP_CACHE_DIR, LARP_DATA_DIR, LARP_SHADER_REPLACE, LARP_DLSS_PATH, LARP_FSR_PATH, LARP_XESS_PATH, LARP_STREAMLINE_DIR, LARP_MFG_UNLOCKER, LARP_XESS_FG, LARP_RESOLUTION, LARP_DLSS_INT8, LARP_DLSS_INT8_DIR, LARP_RT, LARP_ULTRAWIDE, LARP_NO_MODS, LARP_MODS_DIR, LARP_MIP_BIAS, LARP_D3D12_DRED, LARP_DUALSENSE, LARP_DS_SDL, LARP_DLSS_PRESET, LARP_OWNED, LARP_SUBRENDER_WORKERS, LARP_LAZY_PIPELINES, LARP_PERF_OVERLAY, LARP_HIDE_PIPELINE_BANNER, LARP_GAME_LANGUAGE, LARP_NO_TEARING, LARP_VSYNC, LARP_ASYNC_COMPUTE, LARP_WEATHER_FIX, LARP_RAIN_FIX, LARP_DS_TRIGGERS, LARP_DS_HAPTICS, LARP_DS_TRIGGER_STRENGTH, LARP_DS_LIGHTBAR, LARP_KEPT_MIPS_MB, LARP_DSTORAGE_CACHE_GB, LARP_MNK_BINDINGS, LARP_OVERLAY_THEME, LARP_MOUSE_RAW_THREAD, TrueKeys, RTX40MFG-UI.ini, FirstLaunchMenuShown, NO_COLOR]
---
# Launch: how the launcher builds the game's command line and environment

**In one paragraph:** When you press **Play**, **Prepare Shaders** or **NVIDIA Shader Profile**, the launcher does not start the game executable directly. It starts the VODKA core (`vodka.exe`, the "runner") with a sub-command (`run`, `prepare-shaders`, `translate` or `nvprofile`), and it passes almost every option you picked in the launcher as an **environment variable** (a named text value a parent process hands to a child process, like `LARP_VSYNC=1`). This note is the single place that lists every one of those variables, which launcher option produces it, and which `LARP_*` variables from your own Windows environment are wiped or allowed through. It also covers how the runtime folders (DLSS, FSR, XeSS, Streamline, MFG-Unlocker) are found, and the special cases (non-NVIDIA cards, TrueKeys, the MFG-Unlocker first-run menu).

## At a glance
| | |
|---|---|
| Job | Turn the launcher's `Config` (folders + launch options) into one `std::process::Command` for `vodka.exe` |
| Runs on | The Tauri command thread that handles Play / Prepare Shaders / Profile, once per launch (`Runner::start`, see [[larp-launcher - process runner (game process, log capture, shader preparation progress)]]) |
| Hot path? | No. Runs once per button press: a handful of file-existence checks, one read of `settings.ini`, maybe writing `bindings.ini` and `RTX40MFG-UI.ini` |
| Depends on | `config.rs` (`Config`, `LaunchOptions`, `validate_path`, `writable_dir`, `data_dir`), `settings.rs` (`SETTINGS`, `load`), [[larp-launcher - platform layer (Windows)]] (`LaunchContext`), [[larp-launcher - platform layer (Linux)]], [[larp-launcher - PC setup checks and fixes (System tab)]] (`resolve_shader_replace_dir`), `bindings.rs`, `mods.rs`, `cpu.rs` |
| Used by | [[larp-launcher - process runner (game process, log capture, shader preparation progress)]], Linux `dry_check` |

## How it works

### 1. The three actions (`Kind`)
`process.rs:48-64` defines `Kind::Play` ("Play"), `Kind::Shaders` ("Prepare Shaders") and `Kind::Profile` ("NVIDIA Shader Profile"). The label is what you see in status messages and in `launcher.log`.

### 2. Per-launch hardware adjustment: `configure_for_vendor`
`plan.rs:42-58`. The launcher asks Windows which GPU it has (vendor ID; `0x10de` = NVIDIA). If the card is **not** NVIDIA it turns off, **for this launch only** (the saved settings are untouched, because a portable folder may move between PCs):
- the built-in MFG-Unlocker (`use_mfg_unlocker = false`),
- DLSS INT8 (`dlss_int8 = "off"`),
- the DLSS preset (`dlss_preset = "default"`).
`Kind::Profile` on a non-NVIDIA card fails with "NVIDIA profile requires an NVIDIA GPU." (`plan.rs:48-51`). On the owner's RTX 2070 nothing is changed.

### 3. Planning the command: `planned`
`plan.rs:60-81`. It calls `build` (below) and then `append_action_args`. On Windows (`WRAPPED = false`) that is one call with `write = true`. On Linux (`WRAPPED = true`) it first builds a "dry" command with `write = false`, runs the shell script's preflight (`run.sh --print-env`) and only then builds the real one (for Prepare Shaders the dry one is used) (`plan.rs:73-80`).

`append_action_args` (`plan.rs:13-29`):
- Play: nothing extra (already added by `build`).
- Prepare Shaders: `prepare-shaders <game folder>` (or `translate <game folder>` as an old-runtime fallback), then the mode flags from `prepare_args` (`plan.rs:5-11`): **Full** → `--pipelines`, **Fast** → nothing, **Balanced** → `--prepare-mode balanced`.
- Profile: `nvprofile`.

### 4. Building the command: `build`
`environment.rs:149-487`. Steps in order:
1. **Safety checks.** The selected core must not be the game's own executable (`config::validate_runner_target`, `environment.rs:158`; error "Check the VODKA core in Settings → Folders.", tested in `tests_launch.rs:73-96`). `cpu::incompatibility` refuses a core built for CPU features you do not have (`environment.rs:159-161`; the Ryzen 5 5600G has AVX2, so this passes).
2. **Base child.** `ctx.child(...)` (Windows: `platform/windows/launch.rs:23-32`) creates `vodka.exe` with `CREATE_NO_WINDOW`, working folder = the folder holding `vodka.exe`, and **removes every inherited variable whose upper-case name is a managed key** (see section 6). stdin is closed, stdout/stderr are piped so the launcher can read the log (`environment.rs:163-166`).
3. `LARP_LOG=info` and `NO_COLOR=1` for every action (`environment.rs:167`). Profile stops here (`environment.rs:168-170`).
4. Folder checks: game folder (Windows only), cache folder and shader-replace path must be valid absolute paths (`environment.rs:172-175`). The `shaders` subfolder of the cache must be a writable folder; with `write = true` it is created (`environment.rs:179-184`). A file called `shaders` there is an error that names the path (`tests_launch.rs:98-136`).
5. `LARP_GAME_DIR`, `LARP_CACHE_DIR` (`environment.rs:185-187`), and `LARP_SHADER_REPLACE` from `resolve_shader_replace_dir` (`environment.rs:188-200`). A missing shader-replace folder is a hard error: "Missing 'shader-replace' folder next to vodka.exe (...). Extract the full vodka-win64.zip archive ..." (`environment.rs:195-198`).
6. **Prepare Shaders branch** (`environment.rs:202-213`): forwards `LARP_DATA_DIR` only if the data folder is absolute (it never creates it). On Windows, **Full** and **Fast** stop here, and so does any mode when `LARP_WARP=1` (software adapter). **Balanced** continues so its environment matches Play's (Balanced looks up Play's "warm manifest", a list of pipelines Play actually used, keyed by a hash of these values; comment at `environment.rs:267-269`).
7. **Play branch** (`environment.rs:214-265`): validates a saved key-bindings file only if it exists (a moved game folder leaves a stale path, issue #311); a missing one falls back. `LARP_DATA_DIR` is the checked, writable data folder (`config::data_dir` also makes `<data>/7952987A` writable). `LARP_MNK_BINDINGS` is the saved file, or the default `bindings.ini` resolved by `bindings::write_resolved` (game folder first, then data folder), created with defaults if it does not exist (`environment.rs:240-260`). `LARP_OVERLAY_THEME` is `preset;key=value;...` from the launcher theme (`environment.rs:51-58`, `264`).
8. **Runtime folders** (`environment.rs:270-306`): see section 5.
9. **Frame generation helper** (`environment.rs:307-343`): reads `<data>/7952987A/settings.ini`. If `frame_generator=xess` and `frame_generation` is `2x/3x/4x`, Play gets `LARP_XESS_FG=2/3/4`. Otherwise the MFG-Unlocker path (section 5) is set as `LARP_MFG_UNLOCKER`, and on a real Play launch `RTX40MFG-UI.ini` is edited (section 7).
10. Option variables (`environment.rs:344-467`) and, for Play only, the command-line arguments (`environment.rs:469-486`): `run <game>\game_scarlett_master.exe --execute` (from `platform/windows/launch.rs:36-40`), `--console series-s|series-x`, optional `--stream-budget N`, `--card-budget N`, then `--`, then `-skipToIIS` (skip intro) if enabled.

The default Play command on Windows is therefore (`tests_contract.rs:104-127`):
`vodka.exe run "<game>\game_scarlett_master.exe" --execute --console series-s -- -skipToIIS`

### 5. Where runtime DLLs are looked for (`process/runtimes.rs`)
- `runtime_dir(exe)` = the folder containing `vodka.exe` (`process/runtimes.rs:3-9`). Everything "beside the runner" is relative to it.
- `resolve_runtime_dir(root, game, sub, marker)` returns the first of `<root>\<sub>` and `<game>\bin\<sub>` that contains the marker file (`process/runtimes.rs:11-20`). The launcher's own folder wins (`tests_contract.rs:186-188`).

| Variable | Folder | Marker file | Fallback when not found |
|---|---|---|---|
| `LARP_DLSS_PATH` | `dlss` | `nvngx_dlss.dll` | `<root>\dlss` (`environment.rs:270-271`) |
| `LARP_FSR_PATH` | `fsr` | `amd_fidelityfx_loader_dx12.dll` | `<root>\fsr` |
| `LARP_XESS_PATH` | `xess` | `libxess.dll`, else `libxess_fg.dll` | `<root>\xess` |
| `LARP_STREAMLINE_DIR` | `streamline` | `sl.interposer.dll` | not set at all |
| `LARP_DLSS_INT8_DIR` | `dlss-int8` | `dlssg_sm86.dll` | `<root>\dlss-int8` |
| `LARP_MFG_UNLOCKER` | custom file, else `<root>\mfg\MFGUnlocker.dll`, else `<game>\bin\mfg\MFGUnlocker.dll` | | not set |

MFG-Unlocker rules (`process/runtimes.rs:22-41`): only when the option is on **and** Streamline was found. A custom path that is invalid is an error for Play (launch fails), but is ignored for shader preparation (`environment.rs:339-341`, `tests_launch.rs:254-283`).

### 6. Which of your own `LARP_*` variables are wiped and which pass through
- `MANAGED_LARP_ENV_KEYS` (`environment.rs:64-102`) plus every settings-page key that has an environment name (`SETTINGS` entries with `env`, `environment.rs:108-114`) are **managed**: on Windows any of these found in the launcher's own environment is removed from the child before anything is set (`platform/windows/launch.rs:26-30`). Matching is case-insensitive (`tests_contract.rs:482`, `larp_hdr`). This stops a value from an old session or a stray system variable silently overriding the launcher.
- **Every other `LARP_*` passes through untouched**: these are treated as your diagnostic or tuning overrides (comment `environment.rs:104-106`). The tests name `LARP_PIPELINE_WORKERS`, `LARP_RT_FAST_TRACE`, `LARP_NO_MODS`, `LARP_WARP`, `LARP_D3D12_DRED`, `LARP_DUALSENSE`, `LARP_DS_SDL`, `LARP_MOUSE_RAW_THREAD`, `LARP_SL_BUFFERS`, `LARP_SLFG_NO_CAMERA`, `LARP_SHADER_OPT`, `LARP_SDL_PATH` and any future name (`tests_contract.rs:483-495`, `tests_launch.rs:662-682`).
- On Windows `ctx.inherited(...)` always returns nothing (`platform/windows/launch.rs:33-35`), so the "user override" branches for `LARP_DLSS_PATH`, `LARP_FSR_PATH`, `LARP_XESS_PATH`, `LARP_STREAMLINE_DIR`, `LARP_MNK_BINDINGS` and `LARP_FRAME_GENERATION` (`environment.rs:230`, `287-304`, `315`) only work on Linux. On Windows those values are wiped and recomputed.
- The test `every_action_removes_stale_managed_values_and_inherits_user_overrides` (`tests_contract.rs:470-539`) seeds every managed key with `stale` and checks they are all removed for every action, while unmanaged overrides are not touched. `every_key_prepare_command_sets_is_managed` (`tests_launch.rs:499-602`) scans the source text of `build` for `"LARP_..."` literals to make sure every key it sets is managed (except the three optional pass-through overrides `LARP_D3D12_DRED`, `LARP_DUALSENSE`, `LARP_DS_SDL`).

### 7. Side files the launch writes
- **Default `bindings.ini`**: created on the first Play if no bindings file exists (game folder if writable, otherwise the data folder) (`environment.rs:240-260`, `tests_launch.rs:326-378`).
- **`<cache>\shaders`** folder (`environment.rs:180-184`).
- **`RTX40MFG-UI.ini`** beside `vodka.exe`: on each real Play launch that passes the unlocker, `[Overlay] FirstLaunchMenuShown=1` is written so the MFG-Unlocker does not pop its own menu over the game (`process/runtimes.rs:43-108`, called at `environment.rs:335-337`). A file that is not valid UTF-8 is left alone (`process/runtimes.rs:93-102`, `tests_launch.rs:684-735`). Writes use CRLF line ends.
- Play also saves pending settings changes to `<data>/7952987A/settings.ini` before launching (`process/runner.rs:128-131`, documented in the runner note).

### 8. TrueKeys compatibility
`environment.rs:5-49`, applied in `process/runner.rs:260-269`. If the game folder has `truekeys.ini` **and** both `amd_fidelityfx_loader_xbox_original.dll` and `amd_fidelityfx_loader_xbox.dll` exist, are non-empty and differ (byte-for-byte compare in 8 KiB chunks when the sizes match), Play gets `LARP_MOUSE_RAW_THREAD=0` (game-window mouse input via `WM_INPUT`, issue #250). Skipped if you set `LARP_MOUSE_RAW_THREAD` yourself, and never for Prepare Shaders or Profile (`tests_launch.rs:3-71`).

## Settings and environment variables

### Master table: every variable the launcher sets for the child
"Play / Bal / FF / Prof" = set for Play, Balanced preparation, Full or Fast preparation, NVIDIA Profile. "Managed" = wiped from your own environment first (Windows). All lines are in `launcher/src-tauri/src/process/environment.rs` unless noted.

| Variable | Value | Launcher option that sets it (config field, default) | Play / Bal / FF / Prof | Managed? | Line |
|---|---|---|---|---|---|
| `LARP_LOG` | `info` (fixed) | none | all four | yes | 167 |
| `NO_COLOR` | `1` (fixed) | none | all four | not a LARP key | 167 |
| `LARP_GAME_DIR` | game folder | Settings → Folders, game folder (`paths.game_dir`) | P B F | yes | 186 |
| `LARP_CACHE_DIR` | cache folder | Folders, cache (`paths.cache_dir`) | P B F | yes | 187 |
| `LARP_SHADER_REPLACE` | resolved shader-replace folder | Folders, Shader Replacements (`paths.shader_replace`, empty = bundled) | P B F | yes | 200 |
| `LARP_DATA_DIR` | data folder | Folders, data (`paths.data_dir`) | P; B/F only if absolute | yes | 205, 227 |
| `LARP_MNK_BINDINGS` | bindings file | Keybinds tab (`paths.bindings`, empty = default `bindings.ini`) | P | yes | 262 |
| `LARP_OVERLAY_THEME` | `preset;key=value;...` | launcher theme (`theme`, default preset `ember`) | P | yes | 264 |
| `LARP_DLSS_PATH` | dlss folder | runtime install (Components) | P B | yes | 286-289 |
| `LARP_FSR_PATH` | fsr folder | runtime install | P B | yes | 291-294 |
| `LARP_XESS_PATH` | xess folder | runtime install | P B | yes | 296-299 |
| `LARP_STREAMLINE_DIR` | streamline folder, only if `sl.interposer.dll` found | runtime install | P B | yes | 300-306 |
| `LARP_XESS_FG` | `2`/`3`/`4` | in-game/settings page: Frame generator = XeSS and Frame generation = 2x/3x/4x (read from `settings.ini`) | P | yes | 312-330 |
| `LARP_MFG_UNLOCKER` | path to `MFGUnlocker.dll` | Upscaling → Built-in MFG-Unlocker (`use_mfg_unlocker`, default **on**; custom file `mfg_unlocker`) and Streamline installed; not when XeSS FG is chosen; forced off on non-NVIDIA | P B | yes | 332-343 |
| `LARP_RESOLUTION` | e.g. `2560x1440` | resolution (`launch.resolution`, default `default` = unset) | P B | yes (settings key) | 344-347 |
| `LARP_DLSS_INT8` | e.g. `m-int8` | DLSS INT8 (`dlss_int8`, default `off` = unset; forced off on non-NVIDIA) | P B | yes | 348-354 |
| `LARP_DLSS_INT8_DIR` | dlss-int8 folder | same | P B | yes | 353 |
| `LARP_RT` | `hardware` (always) | none (the saved `launch.rt` is **not** read, see Risks) | P B | yes | 356 |
| `LARP_ULTRAWIDE` | `0`/`1` | ultrawide (`ultrawide`, default off) | P B | yes | 357 |
| `LARP_NO_MODS` | `1` | Mods → disable native mods (`disable_native_mods`, default off) | P B | **no** (passes through) | 361-362 |
| `LARP_MODS_DIR` | extra mods folder | Mods folder (`paths.mods_dir` via `mods::extra_dir`) | P B | yes | 363-364 |
| `LARP_MIP_BIAS` | number, e.g. `-0.5` | mip bias (`mip_bias`, default unset) | P B | yes | 367-369 |
| `LARP_D3D12_DRED` | `1` | Advanced → GPU crash details (`gpu_crash_diagnostics`, default off) | P B | **no** | 373-375 |
| `LARP_DUALSENSE` | `native` or `auto` | PlayStation input (`ds_input`: Native / SDL; Auto sets nothing) | P B | **no** | 379-389 |
| `LARP_DS_SDL` | `0` (Native) or `1` (SDL) | same | P B | **no** | 379-389 |
| `LARP_DLSS_PRESET` | e.g. `K` | DLSS preset (`dlss_preset`, default `default` = unset; forced default on non-NVIDIA) | P | yes | 394-396 |
| `LARP_OWNED` | `9PN4LLBR8RCH`, `9PLVSSH8849X` (comma list) | Ultimate Edition / Vice City pack owned (`ultimate_edition`, `vice_city_pack`) | P | yes | 397-406 |
| `LARP_SUBRENDER_WORKERS` | number | sub-render workers (`subrender_workers`, default `0` = removed) | P | yes | 408-412 |
| `LARP_LAZY_PIPELINES` | `0`/`1` (always set) | lazy pipelines (`lazy_pipelines`, default off) | P | yes | 414-417 |
| `LARP_PERF_OVERLAY` | `0`/`1` (always set) | performance overlay (`perf_overlay`, default off) | P | yes | 418-421 |
| `LARP_HIDE_PIPELINE_BANNER` | `1` | hide pipeline banner (`hide_pipeline_banner`) | P | yes | 422-424 |
| `LARP_GAME_LANGUAGE` | e.g. `pt-BR` | game language (`game_language`, default `auto` = unset) | P | yes | 425-427 |
| `LARP_NO_TEARING` | `1` | allow tearing off (`allow_tearing`, default **on** = unset) | P | yes | 428-430 |
| `LARP_VSYNC` | `1` | VSync (`vsync`, default off) | P | yes | 431-433 |
| `LARP_ASYNC_COMPUTE` | `0` | async compute off (`async_compute`, default on = unset) | P | yes | 434-436 |
| `LARP_WEATHER_FIX` | `1` | weather fix (`weather_fix`) | P | yes | 437-439 |
| `LARP_RAIN_FIX` | `1` Play only; removed otherwise | rain fix (`rain_fix`) | P | yes | 440-444 |
| `LARP_DS_TRIGGERS` | `0` | DualSense adaptive triggers off (`ds_triggers`, default on = unset) | P | yes | 447-449 |
| `LARP_DS_HAPTICS` | `0` | DualSense haptics off (`ds_haptics`, default on = unset) | P | yes | 450-452 |
| `LARP_DS_TRIGGER_STRENGTH` | `strong/medium/weak/off` | trigger strength (`ds_trigger_strength`, default `strong` → **always set**) | P | yes | 453-458 |
| `LARP_DS_LIGHTBAR` | colour name | light bar (`ds_lightbar`, default `dynamic` = unset) | P | yes | 459-461 |
| `LARP_KEPT_MIPS_MB` | MB | kept mips (`kept_mips_mb`, default unset) | P | yes | 462-464 |
| `LARP_DSTORAGE_CACHE_GB` | GB | DirectStorage cache size (`dstorage_cache_gb`, default unset) | P | yes | 465-467 |
| `LARP_MOUSE_RAW_THREAD` | `0` | automatic, TrueKeys detected (section 8) | P | **no** | `environment.rs:47`, `runner.rs:260` |

Command-line arguments (Play): `--console` from `launch.console` (default `series-s`), `--stream-budget` from `stream_budget`, `--card-budget` from `card_budget` (both default unset), `-skipToIIS` from `skip_intro` (default on) (`environment.rs:473-485`). The engine decides what the budgets mean **(unsure of units; the test uses 3072 and 6144, which look like MB)**.

### Managed settings-page keys (also wiped, set only through `settings.ini`)
These come from the shared settings schema (`SETTINGS` with `env`). On Windows the launcher never sets them itself (except `LARP_RESOLUTION`); it wipes inherited copies so that `<data>/7952987A/settings.ini` decides. Snapshot from `tests_contract.rs:459-468`: `LARP_RESOLUTION`, `LARP_DISPLAY_MODE`, `LARP_HDR`, `LARP_HDR_PAPER_WHITE`, `LARP_FRAME_RATE`, `LARP_UPSCALER`, `LARP_UPSCALER_SCALE`, `LARP_SHARPENING`, `LARP_SHARPENER`, `LARP_RR`, `LARP_FRAME_GENERATION`, `LARP_FRAME_GENERATOR`, `LARP_REFLEX`, `LARP_FRAME_WARP_MAX_DEG`, `LARP_TEXTURE_DETAIL`, `LARP_DEPTH_OF_FIELD`, `LARP_FIRST_PERSON`, `LARP_VIGNETTE`, `LARP_AIM_VIGNETTE`, `LARP_DARK_EDGES`, `LARP_HEAT_HAZE`, `LARP_DRAW_SCALE`, `LARP_CROWD_DENSITY`, `LARP_TRAFFIC_DENSITY`, `LARP_PANEL_SCALE`. (The live list is in `settings.rs`, not read for this note.)

### Variables the launcher itself reads
| Name | Default | Effect | Read at |
|---|---|---|---|
| `LARP_WARP` | unset | `1` = software (WARP) adapter: Prepare Shaders skips the shared Play environment | `platform/windows/launch.rs:86-88`, `plan.rs:67`, `environment.rs:209-210` |
| `LARP_MOUSE_RAW_THREAD` | unset | any value disables the TrueKeys auto-switch | `platform/windows/launch.rs:89-91` |
| `LARP_FRAME_GENERATION` | unset | Linux only: overrides `settings.ini` when deciding `LARP_XESS_FG` | `environment.rs:315` |

## File by file
- **`process.rs`** – the module root: declares `Kind`, the `Status` event sent to the UI, `Line` (one log line with its source `stdout`/`stderr`/`launcher`), the `Runner` handle (shared busy flag + diagnostics history), and wires the sub-modules and test modules (`process.rs:1-113`).
- **`process/environment.rs`** – everything in this note: `different_loaders`/`apply_truekeys_compat`, `overlay_theme_env`, `MANAGED_LARP_ENV_KEYS`/`is_managed_larp_env`, `NATIVE_MODS_OVERRIDE`, Linux `dry_check`, and `build`.
- **`process/plan.rs`** – prepare-mode flags, action arguments, detection of "this runtime does not know prepare-shaders/--prepare-mode", `configure_for_vendor`, `planned`.
- **`process/runtimes.rs`** – `runtime_dir`, `resolve_runtime_dir`, `resolve_mfg_unlocker`, and the `RTX40MFG-UI.ini` first-launch-menu edit.
- **`process/tests_contract.rs`** (Windows tests) – golden argv/env snapshots for default Play, fully configured Play and Balanced, every prepare mode and the `translate` fallback, relative-folder rules, translate-fallback rules, shader-pack resolution, Profile guards, the managed-key wipe, and the JSON shape of `Status` and log lines.
- **`process/tests_launch.rs`** (Windows tests) – TrueKeys detection, "game exe is never the runner", shader cache subfolder check, Balanced vs Play environment parity without side effects, bindings fallback (#311) and Keybinds-tab parity, DLSS INT8 env, MFG ini editing and unreadable-ini safety, MFG resolution, the managed-key source scan, PlayStation override routing, and PowerShell quoting.
- **`process/tests_linux.rs`** (Linux tests) – builds a fake Linux package with fake `umu-run`/`wine`/`proton` scripts and checks argv, environment, path mapping (`Z:\...`), the translate fallback, settings migration from the old Linux launcher, unsupported Windows-only actions, signal exits, and setup locking.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `Kind` | `process.rs:48` | Play / Shaders / Profile |
| `Status` | `process.rs:66` | UI event payload (`process-status`) |
| `build` | `environment.rs:149` | builds the child command and environment |
| `planned` | `plan.rs:60` | build + action args (+ Linux preflight) |
| `prepare_args` | `plan.rs:5` | Full/Fast/Balanced flags |
| `unsupported_preparation` | `plan.rs:31` | spots "unknown subcommand/argument" from older cores |
| `configure_for_vendor` | `plan.rs:42` | non-NVIDIA launch-time overrides |
| `MANAGED_LARP_ENV_KEYS`, `is_managed_larp_env` | `environment.rs:64`, `108` | which inherited `LARP_*` are wiped |
| `apply_truekeys_compat` | `environment.rs:35` | `LARP_MOUSE_RAW_THREAD=0` for TrueKeys |
| `resolve_runtime_dir` | `process/runtimes.rs:11` | finds DLSS/FSR/XeSS/Streamline/INT8 folders |
| `resolve_mfg_unlocker` | `process/runtimes.rs:22` | finds `MFGUnlocker.dll` |
| `mfg_menu_marked_seen`, `mark_mfg_menu_seen` | `process/runtimes.rs:49`, `90` | silence the unlocker's first-run menu |

## Log messages
- `TrueKeys files detected. Selected game-window mouse input for this launch (LARP_MOUSE_RAW_THREAD=0).` – TrueKeys auto-switch fired (`process/runner.rs:266-268`).
- `Missing 'shader-replace' folder next to vodka.exe (...)` – launch refused, folder missing (`environment.rs:195-198`).
- `Creating the shader cache directory: ...` – the cache `shaders` folder could not be created.
- `Key bindings file (Settings -> Keybinds)` / `Checking the key bindings file (Settings -> Keybinds)` – saved bindings path is not a valid file.
- `NVIDIA profile requires an NVIDIA GPU.` – Profile on another vendor.
- `Balanced requires a newer VODKA core. Update or choose Fast or Full.` – Balanced on an old core (`runner.rs:331-334`).
- stderr (not the launcher log): `could not read/write ...RTX40MFG-UI.ini: ...` (`process/runtimes.rs:99`, `106`).

## Performance
- One-time cost per press: a few dozen `is_file()` probes, one `settings.ini` read, an 8 KiB-chunk file compare only if TrueKeys files exist. Negligible.
- What actually matters for frame rate is **what is passed**, not the cost of passing it. For a GPU-limited RTX 2070 8 GB the knobs here that can move frames or VRAM are: `--console series-s` (default and recommended for 8 GB), `LARP_RESOLUTION`, `--card-budget`/`--stream-budget`, `LARP_KEPT_MIPS_MB`, `LARP_MIP_BIAS`, `LARP_DSTORAGE_CACHE_GB`, `LARP_ASYNC_COMPUTE`, and the settings-page keys (`LARP_RR`, `LARP_FRAME_GENERATION`, `LARP_UPSCALER_SCALE`, `LARP_TEXTURE_DETAIL`, `LARP_DRAW_SCALE`) which reach the game through `settings.ini`.
- `LARP_LOG=info` is hard-coded and managed (you cannot override it). Every info line the game writes travels through a pipe into the launcher, is written to `launcher.log` and forwarded to the launcher window (see the runner note). On a 6-core CPU that is a small but real background cost during play.

## Risks, bugs and oddities
1. **`launch.rt` is ignored.** Config validation allows `rt = "hardware" | "off"` (`launcher/src-tauri/src/config.rs:332`), but `build` always sends `LARP_RT=hardware` (`environment.rs:356`). A saved "off" silently does nothing. Confidence high (the game may require ray tracing anyway: exit 78 is "requires DXR", see [[larp-launcher - crash diagnosis (exit codes, crash card, startup errors)]]).
2. **MFG-Unlocker is passed even when frame generation is off.** `use_mfg_unlocker` defaults to `true` (`config.rs:157`) and `LARP_MFG_UNLOCKER` is set whenever Streamline is installed, regardless of the frame-generation setting (`environment.rs:331-343`). Whether the core loads the DLL when FG is off is **(unsure)**; if it does, it adds a hooking DLL and a crash suspect for nothing on an RTX 2070. Confidence medium.
3. **`LARP_DS_TRIGGER_STRENGTH` is always set** because the default `strong` is in the accepted list (`environment.rs:453-458`, `tests_contract.rs:65`). Harmless, but it means the "unset = automatic" idea used for triggers/haptics does not apply here. Confidence high.
4. **The managed-key source scan has blind spots.** `prepare_command_literal_keys` only finds `"LARP_..."` string literals inside `build` (`tests_launch.rs:474-497`); keys set through constants (`NATIVE_MODS_OVERRIDE`, `RAW_MOUSE_THREAD`) or added in `runner.rs`/platform code are not checked. Today both are intentionally unmanaged, so no bug, but a future constant would slip through. Confidence high.
5. **User path overrides silently ignored on Windows.** Code reads `ctx.inherited("LARP_DLSS_PATH")` etc., which is always `None` on Windows (`platform/windows/launch.rs:33-35`), and those keys are managed, so a user-set `LARP_DLSS_PATH` is wiped. Intended per the managed design, but the code reads as if it were honoured. Confidence high.
6. **Settings changes are saved before the game starts** (`process/runner.rs:128-131`); if the launch then fails, the new settings stay. Probably intended. Confidence medium.
7. Linux Prepare Shaders on `WRAPPED` builds also receives Play-only values such as `LARP_DLSS_PRESET`, `LARP_SUBRENDER_WORKERS`, `LARP_PERF_OVERLAY` (the early return at `environment.rs:390` is Windows-only), while `LARP_MODS_DIR`, `LARP_MNK_BINDINGS`, `LARP_NO_MODS`, `LARP_RAIN_FIX` are removed by `platform/linux/runner.rs:195-204`. Harmless but inconsistent. Confidence medium.

## How it could be improved
1. **"8 GB card" launch profile** **[low-end] [pop-in] [stutter]** – when DXGI reports ≤ 8 GB VRAM (see [[larp-launcher - PC setup checks and fixes (System tab)]]), offer measured defaults for `--card-budget`, `LARP_KEPT_MIPS_MB` and `LARP_DSTORAGE_CACHE_GB` instead of leaving them unset, so the engine stops running at 96% VRAM. Impact high, effort medium (needs measuring on the owner's PC to pick values).
2. **Only pass `LARP_MFG_UNLOCKER` when frame generation is actually on** (read `frame_generation` from `settings.ini` as `environment.rs:312-326` already does for XeSS) **[stability] [low-end]**. At 15-25 fps frame generation smears anyway. Impact medium, effort small.
3. **Honour or remove `launch.rt`** **[maintainability] [low-end]** – either pass `LARP_RT=off` when chosen (if the engine supports it, it would be the single largest GPU saving on an RTX 2070) or drop "off" from validation. Impact high if supported, effort small. (Engine support **unsure**.)
4. **Optional quieter logging for Play** (`LARP_LOG=warn`) **[low-end]** – fewer lines through pipes, disk and the webview while playing. Impact low-medium, effort small.
5. **Auto-suggest `LARP_SUBRENDER_WORKERS` for the CPU** **[low-end]** – the Ryzen 5 5600G has 12 threads; the engine default is unknown here **(unsure)**. Low impact on a GPU-limited PC, effort small.
6. **Make the managed-key test resolve constants** **[maintainability]** – scan for `NATIVE_MODS_OVERRIDE`/`RAW_MOUSE_THREAD` or keep a single declared table of every key with its "managed" flag. Impact low, effort small.
7. **Write the env snapshot into `launcher.log` at each launch** (names and values of every `LARP_*` passed) **[maintainability]** – makes "what did this launch actually use" answerable from the log. Impact medium for support, effort small.

## Related
- [[larp-launcher - process runner (game process, log capture, shader preparation progress)]]
- [[larp-launcher - crash diagnosis (exit codes, crash card, startup errors)]]
- [[larp-launcher - runtimes (DLSS, FSR, XeSS, Streamline downloads)]]
- [[larp-launcher - PC setup checks and fixes (System tab)]]
- [[larp-launcher - platform layer (Windows)]]
- [[larp-launcher - platform layer (Linux)]]
