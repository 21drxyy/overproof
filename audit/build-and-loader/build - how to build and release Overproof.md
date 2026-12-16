---
crate: build
files: []
lines: 0
tags: [audit, audit/build, topic/build, topic/release, topic/rename]
aliases: [how to build, build instructions, compile Overproof, build tools, prerequisites, release build, rename VODKA, fork rename, upstream identity, skuza-oss, git.gtahub.st, update mirror, vodka.exe name, VODKA-Setup.exe, build ID]
---
# How to build and release Overproof (Windows)

**In one paragraph:** This note is the practical recipe: which tools a Windows PC needs, the exact commands to check, build and package, what comes out, and every place in the build/loader/scripts/CI files that still says VODKA, points at the upstream `skuza-oss` GitHub, or at the `git.gtahub.st` update mirror. Details of each script are in [[scripts - release packaging, installer, runtimes and checks]] and [[repo - GitHub automation and workspace config]]. This note has no source files of its own.

## At a glance
| | |
|---|---|
| Job | One-stop build and rename guide |
| Runs on | The owner's Windows 11 PC |
| Hot path? | n/a |
| Depends on | [[scripts - release packaging, installer, runtimes and checks]], [[repo - GitHub automation and workspace config]] |
| Used by | The owner |

## How it works

### 1. Tools the Windows PC needs
| Tool | Why | Source in code |
|---|---|---|
| **Git** | `build-release.ps1` reads the commit and refuses uncommitted changes. The `overproof` folder is **not a git repository yet**: run `git init`, `git add -A`, `git commit -m "Overproof base"` first | `scripts/build-release.ps1:165-175` |
| **Rust via rustup** | Toolchain **1.98.1** with target `x86_64-pc-windows-msvc`, rustfmt, clippy; rustup installs it on the first `cargo` command | `rust-toolchain.toml:1-5` |
| **Visual Studio 2022 Build Tools** ("Desktop development with C++": MSVC compiler/linker + Windows SDK) | The MSVC Rust target needs the MSVC linker; `mimalloc` and Tracy are C/C++ built with the host compiler | `Cargo.toml:49-51`, `.cargo/config.toml:5` |
| **Windows 10/11 SDK (includes `dxc.exe`)** | `apps/larp/build.rs` compiles the replacement shaders with DXC; found via `DXC` env, newest `C:\Program Files (x86)\Windows Kits\10\bin\<ver>\x64\dxc.exe`, then PATH (build-release also checks `C:\VulkanSDK\<ver>\Bin`) | `apps/larp/build.rs:83-102`, `scripts/build-release.ps1:64-88` |
| **Node.js 24** and **pnpm 11.21.0** (or `corepack enable`) | Builds and tests the launcher's web UI | `.github/workflows/check.yml:31-37`, `scripts/build-release.ps1:251-274` |
| **NSIS 3.x** (`makensis.exe`) | Only for `VODKA-Setup.exe`; skip with `-SkipInstaller` | `scripts/build-release.ps1:90-107` |
| **Python 3.10+** | Only for `-WithLinux`, `replay_stats.py`; `visual_compare.py` also needs `numpy` and `Pillow` | `scripts/build-release.ps1:218-221`, `scripts/visual_compare.py:22-23` |
| PowerShell 5.1 (built in) or 7 | All scripts | |

The owner's CPU (Ryzen 5 5600G) supports AVX2, which the release build requires (`-C target-cpu=x86-64-v3`, `scripts/build-release.ps1:279`).

### 2. Every build and check command
Run from `C:\Users\tyler\Documents\overproof` in PowerShell.
- Quick runtime tests: `.\scripts\check.ps1 -Scope Runtime`
- Launcher tests: `.\scripts\check.ps1 -Scope Launcher`
- Everything CI runs: `.\scripts\check.ps1` (Full), plus `.\scripts\tests\build-release.ps1` and `node --test scripts/tests/issue-logs.test.mjs`
- Runtime downloader tests: `.\scripts\tests\get-runtimes.ps1`
- Plain runtime build: `cargo build --release --locked -p larp --target x86_64-pc-windows-msvc` -> `target\x86_64-pc-windows-msvc\release\vodka.exe` (the binary name comes from `apps/larp/Cargo.toml:11`)
- Development build with debugging aids: `cargo build --profile diag -p larp --features diagnostics` (`Cargo.toml:80-84`)
- Profiling build: `cargo build --profile tracy -p larp --features tracy` (`Cargo.toml:86-90`)
- Replay tools build: `cargo build --locked --release -p larp --features replay` (`docs/gpu-replay.md:12`)
- Launcher alone: `cd launcher; pnpm install --frozen-lockfile; pnpm run build; cd src-tauri; cargo build --release --locked`
- **Full release:** `.\scripts\build-release.ps1` (optionally `-TargetDir D:\somewhere`, `-SkipInstaller`, `-AllowDirty` for test builds, `-SkipBuild` to repackage)
- Optional runtimes into a package: `.\dist\vodka-win64\scripts\get-runtimes.ps1` (or `.\scripts\get-runtimes.ps1 -Destination <folder> -Components D3D12,DLSS,Streamline,FSR,XeSS,SDL3`)
- Python tool tests: `python -B -m unittest discover -s scripts/tests -p "test_*.py"`
- `verify-release-gate.ps1` **does not work on this PC** without edits (requires drive `F:`; see the scripts note).

Before a release build, the launcher version must match in `launcher/src-tauri/Cargo.toml`, `launcher/src-tauri/Cargo.lock`, `launcher/src-tauri/tauri.conf.json`, `launcher/package.json` and the first `## x.y.z` heading of `CHANGELOG.md` (`scripts/build-release.ps1:177-194`).

### 3. What `build-release.ps1` produces (in `dist\`)
- `vodka-win64\` folder and **`vodka-win64.zip`** containing `vodka.exe`, `vodka-launcher.exe` (renamed from `larp-launcher.exe`), `LICENSE`, `README.md`, `CHANGELOG.md`, `linux\{run,setup,common}.sh`, `linux\README.md`, `scripts\get-runtimes.ps1`, `licenses\D3D12MA-LICENSE.txt`, `licenses\D3D12MA-NOTICES.txt`, `licenses\VI-Ultrawide-CREDITS.txt`, and `shader-replace\*` (compiled `.dxil` plus sidecars; `shader-replace\nvidia-od\191ecaed66eea3b1.compute.dxil` for NVIDIA Blackwell).
- **`VODKA-Setup.exe`** (per-user installer to `%LOCALAPPDATA%\VODKA`) unless `-SkipInstaller`.
- `vodka-linux-x86_64.tar.gz` only with `-WithLinux`.
- **`SHA256SUMS.txt`**.
- Both executables embed `VODKA-BUILD-ID:<commit12>-<UTC time>;`, checked before and after zipping.
- No DLSS/FSR/Streamline/D3D12 runtimes are included; players fetch them with Get Runtimes.

### 4. Every place upstream identity appears in these files (for the rename)
**Product name "VODKA"/"vodka":**
- `scripts/build-release.ps1:3,8-9,32,109-112` (`VODKA-BUILD-ID` marker), `:228` (`vodka.exe` path), `:284,292` (`VODKA_BUILD_ID`), `:364-367` (`vodka-win64`, `VODKA-Setup.exe`, `vodka-linux-x86_64.tar.gz`), `:374`, `:434-435`, `:449`, `:468`, `:484` (`vodka-setup.nsi`).
- `scripts/vodka-setup.nsi` (file name), `:1,5-6,25` (`APP_NAME "VODKA"`, which also sets the install folder, registry keys `Software\VODKA` and Uninstall key, shortcut names), `:45-46,81,91,93` (`vodka-launcher.exe`), `:103`.
- `scripts/check.ps1:9,55-70` (`VODKA_SHADER_REPLACE_DIR`, `dist\vodka-win64`).
- `scripts/get-runtimes.ps1:5` (`vodka.exe`), `:79` (latewarp URL below).
- `scripts/publish-mirror.ps1:3,8,27,35` (VODKA, `vodka-win64.zip`, `VODKA-Setup.exe`, `vodka-linux-x86_64.tar.gz`, `-Repo vodka`).
- `scripts/verify-release-gate.ps1:31` (`F:\DevTools\VODKA\virage\run-vodka-virage.ps1`), `:128` (process names `vodka`, `vodka-launcher`), `:360` (`VODKA_SHADER_REPLACE_DIR`), `:376` (`--bin vodka`).
- `scripts/tests/build-release.ps1:4,77-79,89,100-104,122,131,172` and `scripts/tests/get-runtimes.ps1:5` (fixtures expect the same names).
- `apps/larp/Cargo.toml:11` (`name = "vodka"`, the exe name) and `apps/larp/build.rs:44-51` (`VODKA_BUILD_ID`) (outside this note's files, but the scripts depend on them).
- `linux/` everywhere: `common.sh:5` (`VODKA:` prefix), `:37,52-58,148` (`vodka.exe`, `VODKA_EXPECTED_CORE`, `vodka` data folder), `run.sh:25,93,97`, `setup.sh:45`, `build.sh:40`, `build-native.sh:8-10` (`VODKA_BUILD_ID`, `VODKA_SOURCE_COMMIT`), `package.py:2,19,27,43-44,49,88,94` (`VODKA-BUILD-ID`, `VODKA-SOURCE`, `vodka/` archive root, `vodka-launcher`), `README.md` throughout, tests throughout.
- `.github/ISSUE_TEMPLATE/bug_report.yml:15,123`, `feature_request.yml:2`, `config.yml:5`, `.github/workflows/issue-logs-check.yml:60,64,68-71` (`vodka-needs-logs`, `vodka.log`, `~/.local/share/vodka/data`), `.github/workflows/linux.yml:74` (`VODKA_BUILD_ID`), `.github/workflows/check.yml` (none).
- `docs/*.md`: "VODKA", `vodka.exe`, `vodka-replay` (`docs/frame-warp.md:3,5,13`, `docs/gpu-replay.md:5,17,20,83`, `docs/cpu-replay.md:12`).

**GitHub `skuza-oss` / `skuza`:**
- `scripts/get-runtimes.ps1:79` - `https://github.com/skuza-oss/vodka-runtimes/releases/download/latewarp-310.7` (the Frame Warp DLL host; also in `launcher/src-tauri/src/runtimes.rs:165`).
- `scripts/publish-mirror.ps1:26` (`-Owner skuza`), `:63` (`gh release view … -R skuza-oss/vodka`).
- `scripts/vodka-setup.nsi:26` (`PUBLISHER "skuza-oss"`).
- `.github/FUNDING.yml:1` (`ko_fi: skuza`).
- `.github/ISSUE_TEMPLATE/config.yml:4-7` (Fluxer `https://fluxer.gg/KWtkSeP9`, `github.com/skuza-oss/vodka/blob/main/linux/README.md`).
- `.github/workflows/anti-malware-comments.yml:54` (`github.com/skuza-oss/vodka` treated as the home repo).
- `linux/README.md:5,32,86,87,116` (issue/PR links).
- Outside these files but important: `launcher/src-tauri/src/updater.rs:24,61-62,69` (update source `skuza-oss/vodka` and mirror), `launcher/src-tauri/tauri.conf.json:5` (`identifier "app.skuza.vodka"`, which also names the settings folder), `launcher/src-tauri/src/main.rs:502,505`, `launcher/src-tauri/src/diagnostics.rs:18`.

**Update mirror `git.gtahub.st`:**
- `scripts/publish-mirror.ps1:3,6,56-59,73` (`https://git.gtahub.st/skuza/vodka`, `GTAHUB_TOKEN`).
- `scripts/tests/issue-logs.test.mjs:38` (test URL).
- Launcher updater (outside these files): `launcher/src-tauri/src/updater.rs:43-69,267,310`.

**Other upstream references:** credits to LarpCity, XiRIseven, HadesX23, tomk134, chasmlol (keep, GPL attribution); `crates/larp-loader/src/callhook.rs:1` (ported from Darner); the release gate's forbidden-title check `scripts/verify-release-gate.ps1:287` ("GTA 6/VI", "grand theft").

**Do not rename blindly:** the internal crate prefix `larp-*`, `LARP_*` environment variables, the `.larp-root` marker and `larp-image-*.dll` names are internal and widely used; changing them is large and gains nothing for players. Changing the exe name (`vodka.exe`) also requires the launcher, Linux scripts, tests and the updater's asset names to change together, and breaks updating from existing VODKA installs.

## File by file
No files of its own; see the notes linked below.

## Key types and functions
n/a.

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `DXC` | auto | dxc.exe path | `apps/larp/build.rs:84`, `scripts/build-release.ps1:65` |
| `MAKENSIS` | auto | makensis path | `scripts/build-release.ps1:91` |
| `CARGO_TARGET_DIR` | `target` | Build folder | `scripts/build-release.ps1:36` |
| `VODKA_BUILD_ID` | `dev` | Build identity | `apps/larp/build.rs:50` |

## Log messages
See [[scripts - release packaging, installer, runtimes and checks]].

## Performance
A full release build is slow (fat LTO, one codegen unit). On a 6-core/12-thread Ryzen expect many minutes; set `-TargetDir` to an SSD folder outside the repo and keep it between builds so dependencies are reused.

## Risks, bugs and oddities
- Not a git repo yet -> `build-release.ps1` fails at its first step (high).
- `verify-release-gate.ps1` hard-codes `F:` and maintainer paths, and rejects "GTA 6" text (high).
- Renaming the exe or installer without updating `launcher/src-tauri/src/updater.rs` breaks self-update (high).

## How it could be improved
1. **Put fork identity in one file** (`branding.json`: app name, exe names, publisher, repo, mirror) read by build-release, NSIS (via `/D` defines), publish-mirror and the launcher. **[maintainability]** impact high, effort medium.
2. **Decide the update channel early**: point the updater at the Overproof repo and drop or replace the gtahub mirror, otherwise Overproof installs will "update" to upstream VODKA. **[stability]** impact high, effort small.
3. **Add `-Quick` to build-release** (thin LTO, `-SkipInstaller`) for local testing. **[maintainability]** impact medium, effort small.

## Related
- [[scripts - release packaging, installer, runtimes and checks]]
- [[repo - GitHub automation and workspace config]]
- [[linux - Proton and Wine launcher scripts and packaging]]
- [[launcher - updater]]
- [[00 Start here]]
