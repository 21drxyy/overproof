---
crate: larp-launcher
files:
  - launcher/src-tauri/src/pcsetup.rs (1115 lines)
  - launcher/src-tauri/src/pcsetup/shaders.rs (349 lines)
  - launcher/src-tauri/src/pcsetup/sources.rs (322 lines)
  - launcher/src-tauri/src/pcsetup/tests_contract.rs (133 lines)
  - launcher/src-tauri/src/platform/windows/checks.rs (622 lines)
  - launcher/src-tauri/src/platform/windows/pagefile.rs (154 lines)
  - launcher/src-tauri/src/platform/windows/profile.rs (68 lines)
lines: 2763
tags: [audit, audit/larp-launcher, topic/pc-setup, topic/launcher, topic/shader-pack, topic/saves]
aliases: [System tab, PC checks, PC recommendations, Setup tab, run_checks, apply fix, Check, Facts, recommended preset, Settings for your VRAM, Series S recommendation, Texture Detail 2 levels down, pagefile check, System Managed pagefile, os error 1455, NVIDIA shader cache profile, nvprofile, shader heap 512 MB, HAGS, Hardware-accelerated GPU scheduling, HwSchMode, GPU preference, UserGpuPreferences, GpuPreference=2, High performance GPU, NVIDIA driver version 572.16, controller remappers, DS4Windows, reWASD, RivaTuner, MSI Afterburner, overlays, Memory and disk, game files check, appdata0.rpf, ttdb_graphics.ttpf, shader-replace audit, foreign shaders, Victory, ReVictory, LarpCity, .shader-pack-version, Remove foreign shaders, SHADER_PACK_SHA256, promoted sidecars, cbvs srvs tsrvs tuavs, save import, find_saves, SaveSource, elevated PowerShell, UAC]
---
# PC setup checks and fixes (the System tab)

**In one paragraph:** The System tab runs a list of checks on your PC for the things that most often cause VODKA crashes or slowdowns: the Windows pagefile, the NVIDIA driver's shader-heap profile, which GPU Windows gives the game, hardware-accelerated GPU scheduling, the NVIDIA driver version, the game files, the shader-replace folder, controller remapping apps, overlays, RAM and free disk space, and a recommended graphics preset for your amount of video memory (VRAM). Each check is OK / Warn / Bad / Info with a sentence of detail, and many come with a **Fix** button that the backend can apply (some need one Windows administrator prompt and a restart). This note also covers the shader-pack integrity check and repair, and finding old saves to import.

## At a glance
| | |
|---|---|
| Job | Read PC facts, produce `Check` rows, apply a fix by id |
| Runs on | On demand when the System tab asks (`run_checks`) or a Fix is clicked (`apply`); parts also run on every Play (`repair_bundled_promoted_sidecars`, `audit_shader_replace`, `ensure_nvprofile`) |
| Hot path? | No |
| Depends on | DXGI (graphics adapter list), the Windows registry, `reg.exe`, `tasklist.exe`, `powershell.exe`, `vodka.exe nvprofile`, `config.rs`, `cpu.rs`, `instance.rs` (setup lock), `updater.rs` (`installed_build_id`), `save_import.rs`, `build.rs` (generates `RELEASE_SHADERS`/`SHIPPED_SHADERS`) |
| Used by | the System tab IPC commands (`lib.rs`), [[larp-launcher - process runner (game process, log capture, shader preparation progress)]], [[larp-launcher - platform layer (Windows)]] (`hardware.rs` uses `nvidia_version`) |

## How it works

### 1. PC facts (`platform/windows/checks.rs:84-148`)
`facts()` creates a DXGI factory and lists adapters **in high-performance order** (`EnumAdapterByGpuPreference`), drops software adapters and virtual display adapters with no VRAM (Parsec, Remote Desktop) unless they are NVIDIA/AMD/Intel, and keeps:
- `adapters` – number of real GPUs. **On the owner's Ryzen 5 5600G the integrated Radeon graphics counts as a second adapter if it is enabled in the BIOS**, which turns on the GPU-preference check.
- `gpu`, `vendor`, `vram_gb` (dedicated VRAM of the first, i.e. fastest, adapter; an RTX 2070 reports about 8 GB),
- `nvidia_driver` – the marketing version (for example 572.16) computed from the user-mode driver version `32.0.15.7216` by `nvidia_version` (`checks.rs:150-157`),
- `ram_gb` from `GlobalMemoryStatusEx`.

### 2. The checks, in display order (`run_checks`, `checks.rs:501-523`)
| id | Title | OK when | Warn/Bad when | Fix button (admin?, restart?) | Where |
|---|---|---|---|---|---|
| `gpu` | Graphics card | NVIDIA | AMD = Info "(Experimental)"; Intel/other = Warn; unreadable = Info | none | `checks.rs:169-185` |
| `driver` | NVIDIA driver | ≥ 572.16 | older: Warn "update for DLSS 4 / Frame Generation and fewer driver resets" | "Get the latest driver" (no, no) – a link, not applied by the backend | `checks.rs:187-202` |
| `preset` | Settings for your VRAM | console and texture match the recommendation | otherwise Warn | "Apply recommended" (applied by the frontend) | `pcsetup.rs:416-444` |
| `pagefile` | Windows pagefile | System managed with ≥ 20 GB free on its drive, or custom ≥ needed size | managed but < 20 GB free = Warn; custom too small or off = Bad | "Set to System Managed" (yes, yes) | `pagefile.rs:102-154` |
| `cpu` | CPU | – | core built for instructions the CPU lacks = Bad | none | `pcsetup.rs:525-527` |
| `nvprofile` | NVIDIA shader cache profile | `vodka.exe nvprofile` exits 0 (heap raised) | exit 2: Warn "driver's shader heap is at its default 512 MB: 8 GB cards can hit 0x887A0005 device resets" | "Apply NVIDIA profile" (yes, no) | `checks.rs:204-227` |
| `gpupref` | GPU used by vodka.exe | only shown with ≥ 2 GPUs; `GpuPreference=2` set | otherwise Warn "may run the game on the integrated one (very slow, or 0xC0000409 crashes)" | "Use High performance GPU" (no, no) | `checks.rs:321-344` |
| `hags` | Hardware-accelerated GPU scheduling | NVIDIA only; `HwSchMode = 2` | `1` = Warn "DLSS Frame Generation cannot run without it"; unknown = Info | "Turn on" (yes, yes) | `checks.rs:346-391` |
| `gamefiles` | Game files | the exe starts with `MZ` and `appdata0.rpf` and `data/ttdb/graphics/ttdb_graphics.ttpf` exist | Bad with the missing list | none | `pcsetup.rs:446-514` |
| `shaders` | Shader replacements | clean and complete | see section 4 | "Remove foreign shaders" (no, no) | `pcsetup.rs:292-331`, `pcsetup/shaders.rs:92-170` |
| `remappers` | Controller remappers | none running | DS4Windows, DSX, reWASD, x360ce, JoyToKey, AntiMicroX running = Warn | none | `checks.rs:393-440` |
| `overlays` | Overlays | (row hidden) | RivaTuner Statistics Server or MSI Afterburner running = Warn "can crash Frame Generation or cost frames" | none | `checks.rs:404-452` |
| `memory` | Memory and disk | ≥ 15 GB RAM and ≥ 20 GB free on the shader-cache drive | otherwise Warn | none | `checks.rs:472-498` |

The NVIDIA-profile check is skipped when the CPU check fails, and both CPU-related rows need a valid core path (`setup_runner`, `pcsetup.rs:516-522`).

### 3. Recommended preset by VRAM (`pcsetup.rs:384-397`)
- under 7 GB → Series S + Texture Detail "2 levels down" (fixes black/blurry textures on 6 GB cards),
- 7 to under 11 GB → Series S, default textures,
- 11 GB and up, or unknown → no recommendation.
The owner's 8 GB RTX 2070 gets "Series S". It is only suggested; the frontend applies it on request (comment `pcsetup.rs:7-8`).

### 4. Pagefile logic (`platform/windows/pagefile.rs`)
- Reads `HKLM\SYSTEM\CurrentControlSet\Control\Session Manager\Memory Management\PagingFiles` with `reg query` and parses it (`checks.rs:21-39`).
- Any entry without sizes, with `0 0`, or `?:\pagefile.sys` → **System managed**. Otherwise **Custom** with the sum of the largest maximum per distinct path (saturating). Empty → **None** (`pagefile.rs:16-45`).
- Wanted custom size = max(36 GB − RAM, 16 GB) (`pagefile.rs:109-111`). With 64 GB RAM any custom pagefile ≥ 16 GB is OK.
- For managed pagefiles, checks free space on each drive it lives on (`ExistingPageFiles` when `?:`, else the system drive, issue #236) and warns under 20 GB free.
- **Fix**: one elevated PowerShell sets `PagingFiles` to `<SystemDrive>\pagefile.sys 0 0` (System managed on the system drive). The system drive letter is sanitized so a bad `SystemDrive` cannot inject commands (`checks.rs:545-550`, tested `checks.rs:609-621`). Message: "Pagefile set to System Managed. Restart Windows to apply it."

### 5. The other fixes (`apply`, `checks.rs:552-588`)
All fixes first take the setup install lock (`instance::lock_setup`) so a running game or update cannot collide.
- `hags`: elevated PowerShell sets `HKLM\...\GraphicsDrivers\HwSchMode = 2` (DWORD). Restart needed.
- `nvprofile`: `run_nvprofile_elevated` runs `vodka.exe nvprofile` through `Start-Process -Verb RunAs` (one UAC prompt); exit 0 or 3 = success (`profile.rs:18-37`).
- `gpupref`: writes `HKCU\Software\Microsoft\DirectX\UserGpuPreferences\<full path of vodka.exe>` with `GpuPreference=2;` while keeping any other `key=value;` fields already there (for example `AutoHDREnable=1`) (`checks.rs:285-319`). No admin needed.
- `shaders`: `clean_shaders` deletes the foreign files (section 6).
- Anything else: "Nothing to apply for <id>".
`elevated_powershell` (`checks.rs:56-83`) wraps the script in an outer hidden PowerShell that starts an elevated one and returns its exit code; a declined UAC prompt returns 1223, giving "The change was not made (administrator approval canceled or failed)." Quoting doubles `'` and the four Unicode single quotes PowerShell also treats as quotes (`profile.rs:4-16`).

### 6. NVIDIA shader-heap profile before each Play (`profile.rs:48-68`)
On NVIDIA, every Play first runs `vodka.exe nvprofile` hidden. Exit 2 = the driver profile for `vodka.exe` needs creating/updating with admin rights → one UAC prompt, then the launch continues whether or not you accept. The driver's default shader heap is 512 MB; raising it reduces `0x887A0005` device resets on 8 GB cards (`checks.rs:222-224`). This is directly relevant to the owner's RTX 2070.

### 7. Shader-replace folder: audit, cleanup and repair
`shader-replace` holds VODKA's replacement shaders (DXIL files, compiled GPU programs that replace some of the game's own, plus small declaration "sidecar" files `.views`, `.interface`, `.cbvs`, `.srvs`, `.tsrvs`, `.tuavs`).
- `resolve_shader_replace_dir` (`pcsetup/shaders.rs:15-24`): the custom folder if set (and it exists), else `<runtime>\shader-replace`, else the source tree `shaders/replace` (developer builds).
- File-name grammar (`shaders.rs:26-46`): `<16 hex>.<compute|pixel|vertex|mesh>.<ext>`.
- `audit_shader_replace` (`shaders.rs:50-90`): a folder containing `.hlsl` is a source tree (accepted). Otherwise each file is VODKA's (in `SHIPPED_SHADERS`, generated at build time), **foreign** (matches the shader grammar but is not VODKA's, or is `.shader-pack-version`, the marker of the Victory/ReVictory packs), or ignored (anything else, e.g. `readme.txt`, `.bak`). Also lists `RELEASE_SHADERS` that are missing.
- `check_shader_replace` (`shaders.rs:92-170`): Victory marker or foreign `.dxil` → **Bad** "cause missing pipelines / a black 3D world" with the Remove button; other foreign sidecars → Warn; no VODKA files → Bad; bundled pack with missing files → Warn listing them; else OK "Clean (N VODKA shader files, ...)".
- Integrity of the **bundled** pack (`pcsetup.rs:292-331`): the whole folder is hashed (`shader_fingerprint`: SHA-256 over sorted name + NUL + each file's SHA-256, files 1 byte to 16 MiB) and compared with the pinned `SHADER_PACK_SHA256` (`pcsetup.rs:35`). Mismatch → Bad "One or more files differ from the bundled shader pack. Restore the entire shader-replace folder from the matching release." with **no** cleanup button (damaged shipped files must be restored, never deleted). A retired shader still present → Warn. A `.vodka-build` folder inside skips this (developer build).
- **Sidecar migration** (`pcsetup.rs:90-288`): the v0.7.1 updater copied new DXIL but skipped 16 declaration files of four compute shaders (`PROMOTED_SIDECARS`, embedded into the launcher with `include_bytes!`). Before Play/Prepare and in the check, the launcher restores them, but only if (a) the selected `vodka.exe` has the same build ID as the launcher (`SelectedRuntime::Paired`), (b) the folder contains nothing but this release's files (no links or junctions), and (c) with the missing files filled in, the fingerprint equals `SHADER_PACK_SHA256`. Files are written via a temp file and `persist_noclobber` (never overwrite). If it refuses, the check explains why ("the selected vodka.exe is VODKA v0.6.0 ..." or "the shader-replace folder does not match this release's shader pack").

### 8. Save import sources (`pcsetup/sources.rs`)
`find_saves(current, extra)` looks for other installs' `data` folders with story saves (`SARC*` slots) to import: on Windows `%LOCALAPPDATA%\larp\data` and every `%LOCALAPPDATA%` folder whose name contains `larp`, `americas` or `gta`, two levels deep, plus `data` (`platform/windows/paths.rs:90-115`); plus a folder you pick (accepted at the data root, the title folder `7952987A`, or its `saves`). It skips the current data folder (case-insensitive and through junctions), de-duplicates by file identity (the picked folder wins), counts slots and the newest save time, and sorts newest first (`sources.rs:43-82`). The actual copy (with a `saves-backup-*` backup) is in `save_import.rs`.

## File by file
- **`pcsetup.rs`** – module docs, shader fingerprinting, `PROMOTED_SIDECARS` migration (`SelectedRuntime`, `SidecarRepair`), bundled-pack integrity check, `Status`/`Check` types, `recommended_preset`, `Facts`, `check_preset`, game-file checks, `setup_runner`, `cpu_check`; Windows tests (setup runner, pagefile parsing, registry parsing, GPU preference, HAGS, Radeon, NVIDIA versions, pagefile off) and shared tests (migration cases, fingerprint rules, link safety, presets, game files).
- **`pcsetup/shaders.rs`** – `ShaderPackAudit`, `resolve_shader_replace_dir`, `shader_extension`, `release_shader_name`, `audit_shader_replace`, `check_shader_replace`, `clean_shaders`, and tests for sidecars, missing-file listing, partial packs and foreign-pack cleanup.
- **`pcsetup/sources.rs`** – `SaveSource`, `find_saves`, `chosen_data_dirs`, `collect_sources`, and tests for picker resolution, de-duplication, casing, junctions, newest-save dating and backups.
- **`pcsetup/tests_contract.rs`** (Windows) – golden ids/status/fix metadata for every check, no fix offered when unknown/satisfied, and only the five fix ids accepted (`pagefile`, `hags`, `nvprofile`, `gpupref`, `shaders`).
- **`platform/windows/checks.rs`** – `run`, `reg_value`, `parse_reg_value`, `processes`, `elevated_powershell`, `facts`, `nvidia_version`, `MIN_NVIDIA_DRIVER`, all Windows check functions, `gpu_pref_value`/`set_gpu_pref_high`, `hw_sch_mode`, `free_gb`, `run_checks`, `SetupFix`, `setup_fix`, `apply`, tests for `free_gb` and script sanitizing.
- **`platform/windows/pagefile.rs`** – `Pagefile`, `fixed_pagefile`, `parse_pagefile`, `extract_drive`, `managed_pagefile_drives`, `check_pagefile`, `pagefile_check`.
- **`platform/windows/profile.rs`** – `ps_single_quote`, `run_nvprofile_elevated`, `nvprofile_probe`, `ensure_nvprofile`.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `Check` / `Status` | `pcsetup.rs:333-382` | one row; `fix()` only attaches a button when not OK |
| `run_checks` | `checks.rs:501` | builds the whole list |
| `apply` | `checks.rs:553` | runs a fix by id under the setup lock |
| `facts` | `checks.rs:85` | DXGI + RAM facts |
| `recommended_preset` | `pcsetup.rs:387` | Series S / texture advice by VRAM |
| `pagefile_check` | `pagefile.rs:106` | pagefile verdict |
| `ensure_nvprofile` | `profile.rs:51` | pre-Play NVIDIA profile probe + UAC |
| `check_shader_replace` | `pcsetup.rs:292` | integrity + audit row |
| `repair_bundled_promoted_sidecars` | `pcsetup.rs:283` | restore the 16 skipped declarations |
| `audit_shader_replace` / `clean_shaders` | `shaders.rs:50` / `172` | foreign-pack detection and removal |
| `find_saves` | `sources.rs:17` | import candidates |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `MIN_NVIDIA_DRIVER` | 572.16 | driver warning threshold | `checks.rs:160` |
| pagefile commit target | 36 GB total, minimum 16 GB custom | pagefile verdict | `pagefile.rs:110-111` |
| free space threshold | 20 GB | pagefile drive and shader-cache drive | `pagefile.rs:122`, `checks.rs:488` |
| RAM threshold | 15 GB | memory warning | `checks.rs:477` |
| VRAM preset thresholds | 7 GB, 11 GB | preset recommendation | `pcsetup.rs:390-394` |
| `SHADER_PACK_SHA256` | `0fa6e8f7...fbd5` (v0.7.2/0.7.3 pack) | bundled-pack integrity | `pcsetup.rs:35` |
| `VODKA_BUILD_ID` (compile time) | | pairs launcher and core | `pcsetup.rs:147` |
| `SystemDrive` | `C:` | pagefile fix target and check | `checks.rs:557`, `pagefile.rs:112` |
| `LOCALAPPDATA` | | save import search | `platform/windows/paths.rs:93` |
| `HwSchMode`, `PagingFiles`, `ExistingPageFiles`, `UserGpuPreferences` | registry | read / written by checks and fixes | as above |
| fingerprint member size | 1 byte to 16 MiB | fails otherwise | `pcsetup.rs:58` |

## Log messages
These appear as check details and fix results in the System tab (and some in `launcher.log` via the runner):
- `Pagefile set to System Managed. Restart Windows to apply it.`
- `Hardware-accelerated GPU scheduling turned on. Restart Windows to apply it.`
- `NVIDIA shader cache profile applied.` / `The NVIDIA profile was not applied (administrator approval canceled or failed).`
- `vodka.exe now runs on the High performance GPU.` / `Windows refused the GPU preference.`
- `The change was not made (administrator approval canceled or failed).`
- `Removed N foreign file(s) from shader-replace. Run Prepare Shaders once if needed.` / `shader-replace is already clean.`
- `Incomplete bundled shader pack (N missing). ...`, `One or more files differ from the bundled shader pack. ...`, `Retired shader file X found. ...`, `Orphaned sidecar X.`
- `Applying NVIDIA driver shader profile (UAC prompt)…` and the three profile notes (see the runner note).

## Performance
- `run_checks` spawns `reg.exe` (1-2 times), `tasklist.exe`, and `vodka.exe nvprofile`, creates a DXGI factory, and hashes the whole bundled shader pack (a few MB). Expect well under a second **(unsure, not measured)**; it runs only when the tab asks.
- On each Play (NVIDIA) the `nvprofile` probe is one extra short process launch before the game starts, plus a second `hardware::detect()` DXGI enumeration. Small start-up delay, no in-game cost.

## Risks, bugs and oddities
1. **The fork must re-pin `SHADER_PACK_SHA256`.** If Overproof ships changed shaders in the bundled `shader-replace`, every user will see "One or more files differ from the bundled shader pack" (Bad) unless the constant is regenerated with the ignored `bundled_shader_fingerprint` test (`pcsetup.rs:31-35`, `1075-1080`). Confidence high, impact high for the fork.
2. **8 GB cards get default textures.** The preset rule puts 8 GB in the "Series S, default textures" bucket (`pcsetup.rs:392-393`), but on the owner's PC VRAM sits at ~96%, which causes texture pop-in and risks device resets. Confidence medium.
3. **Integrated GPU on the 5600G.** If the iGPU is enabled, the gpupref check matters; DXGI's high-performance order already picks the RTX 2070 for facts, but Windows's own choice for `vodka.exe` is what the game uses. The check handles this. Confidence high (informational).
4. **Pagefile fix always targets the system drive** (`checks.rs:545-550`) even if your managed pagefile was on another drive (the check itself understands other drives). Confidence high, impact low.
5. **`tasklist` names only**: a renamed remapper or overlay is not detected; NVIDIA's own overlay, Discord, Steam overlay are not in the list. Confidence high, impact low.
6. **Driver check is NVIDIA-only**; AMD drivers are never checked. Confidence high.
7. `check_memory` warns below 15 GB RAM but the text says 16 GB is needed (`checks.rs:477-479`), a small inconsistency to allow for 16 GB machines reporting 15.x GB. Intended. Low.

## How it could be improved
1. **Tighter 8 GB preset** **[low-end] [pop-in] [stability]** – for 7-9 GB cards recommend Series S + Texture Detail "1 level down" (or a card budget, see the launch note) and say why (VRAM nearly full). Impact high, effort small.
2. **A "low-end GPU" check row** **[low-end] [visual]** – on RTX 20-series, suggest DLSS Ray Reconstruction off (it cost 11-17 ms per frame on the owner's PC) and frame generation off below ~40 fps base. Reads `settings.ini`, offers "Apply". Impact high, effort medium.
3. **Add common overlays** (NVIDIA overlay/ShadowPlay `nvcontainer` capture, Discord, Steam overlay, Xbox Game Bar capture) to `OVERLAYS` **[stutter] [stability]**. Impact low-medium, effort small.
4. **Check free space on the game drive and drive type** (SATA SSD vs HDD) for streaming pop-in **[pop-in]**. Impact low, effort small.
5. **Cache `nvprofile` result** per driver version so Play does not run the probe every time **[maintainability]**. Impact low, effort small.
6. **Make the pack digest a build output** instead of a hand-edited constant **[maintainability]**, essential for a fork that changes shaders. Impact high, effort medium.
7. **Pagefile fix keeps the user's drive** (use the drive from `managed_pagefile_drives`) **[stability]**. Impact low, effort small.

## Related
- [[larp-launcher - launch (game command line and environment)]]
- [[larp-launcher - process runner (game process, log capture, shader preparation progress)]]
- [[larp-launcher - crash diagnosis (exit codes, crash card, startup errors)]]
- [[larp-launcher - platform layer (Windows)]]
- [[larp-launcher - platform layer (Linux)]] (Linux `run_checks`/`apply`)
