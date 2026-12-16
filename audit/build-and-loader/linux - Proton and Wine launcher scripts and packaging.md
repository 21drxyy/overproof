---
crate: linux
files:
  - linux/README.md (116 lines)
  - linux/common.sh (211 lines)
  - linux/run.sh (154 lines)
  - linux/setup.sh (55 lines)
  - linux/build.sh (40 lines)
  - linux/build-native.sh (20 lines)
  - linux/package.py (156 lines)
  - linux/.gitattributes (2 lines)
  - linux/.gitignore (1 line)
  - linux/tests/launcher.sh (331 lines)
  - linux/tests/native_smoke.py (161 lines)
  - linux/tests/test_package.py (198 lines)
lines: 1445
tags: [audit, audit/linux, topic/linux, topic/proton, topic/packaging]
aliases: [Linux, Proton, GE-Proton, Wine, umu-launcher, umu-run, vkd3d-proton, DXVK, run.sh, setup.sh, common.sh, d3dcompiler_47, install compiler, PROTONPATH, VODKA_RUNNER, WINEPREFIX, LARP_LINUX_DATA, LARP_LINUX_CACHE, LARP_GAME_EXE, vodka-linux-x86_64.tar.gz, cargo-xwin, Steam Deck]
---
# Linux support: Proton/Wine wrapper scripts and the Linux package

**In one paragraph:** VODKA is a Windows program, but it runs on Linux through Proton or Wine with vkd3d-proton translating Direct3D 12 to Vulkan. The `linux/` folder holds bash scripts that find a suitable Proton, check the files, install Microsoft's shader compiler DLL (verified by SHA-256), convert Linux paths to Windows `Z:\…` paths and launch `vodka.exe` through `umu-run` or `wine`; a Python packager that turns the Windows zip plus a native Linux Tauri launcher into `vodka-linux-x86_64.tar.gz`; a cross-compile script; and offline tests. Not relevant to the owner's Windows PC except for packaging and naming.

## At a glance
| | |
|---|---|
| Job | Run the Windows build on Linux; package and test it |
| Runs on | Linux shell; CI (`.github/workflows/linux.yml`) |
| Hot path? | No |
| Depends on | bash, coreutils, curl, cabextract, umu-launcher + GE-Proton/Proton Experimental, or Wine with vkd3d-proton and DXVK |
| Used by | Linux players and the native launcher (`setup.sh --print-layout`, `run.sh`); `scripts/build-release.ps1 -WithLinux` |

## How it works
- **common.sh** (shared library): `linux_path` resolves paths and rejects colons, backslashes and newlines (`common.sh:7-15`); `wine_path` -> `Z:\…` (`:17-19`); `state_path` refuses saves/prefix/cache inside a source checkout (looks for `.larp-root`, `:21-32`); `layout` finds `vodka.exe` (package or `target/x86_64-pc-windows-msvc/release`), shaders and any `d3dcompiler_47.dll`, with the pinned hash `3e56c1a0…ee914` (`:34-66`); `find_proton` prefers the newest GE-Proton ≥ 11-16, then Proton Experimental, then any GE (with a warning) across four Steam locations (`:77-119`); `is_x64_pe`/`check_wine_dll` reject Wine's built-in or 32-bit `d3d12`, `d3d12core`, `dxgi` for plain Wine (`:123-141`); `runner_paths` sets data (`~/.local/share/vodka/data`), cache (`~/.cache/vodka`) and prefix (`~/.local/share/vodka/<runner>`), all separate (`:143-179`); `preflight` also requires x86_64, AVX2 and non-empty `.dxil` files (`:181-198`); `expose_paths` adds non-home paths to `PRESSURE_VESSEL_FILESYSTEMS_RW` for the Steam runtime container (`:201-211`).
- **run.sh**: modes play (default, adds `--execute`), `--dry-run`, `--config`, `--prepare full|balanced|fast`, `--prepare-shaders`, `--translate`, `--print-env` (`run.sh:11-39`); accepts a game exe, its folder, or a parent with `game/` (`game_scarlett_master.exe`, `:51-56`); forbids forwarding `--execute` (`:70-73`); exports `LARP_DATA_DIR`, `LARP_CACHE_DIR`, `LARP_SHADER_REPLACE` as Windows paths; under Proton logs to `~/.cache/vodka/last-run.log` because some Proton builds lose stderr (`:85-98`); finds FSR DLLs (`:101-108`); converts path variables (`LARP_FSR_PATH`, `LARP_DLSS_PATH`, `LARP_DLSS_INT8_DIR`, `LARP_STREAMLINE_DIR`, `LARP_XESS_PATH`, `LARP_SDL_PATH`, `LARP_MODS_DIR`, `LARP_MNK_BINDINGS`, `LARP_MFG_UNLOCKER`, `LARP_LOG_FILE`, `:111-129`); sets `VKD3D_CONFIG=pipeline_library_app_cache` (`:130`), DLL overrides (`d3dcompiler_47=n`, plus `d3d12,d3d12core,dxgi=n` for Wine, `:131-138`); then `exec umu-run Z:\…\vodka.exe …` from the data folder (`:141-154`).
- **setup.sh**: `--check` (preflight and a summary), `--install-compiler` (downloads a Windows SDK cabinet from Microsoft, verifies the cab hash `d951f1ee…0486` and the DLL hash, publishes with a hard link), private `--print-layout` for the native launcher (`setup.sh:11-55`).
- **build.sh**: cross-compiles `vodka.exe` with `cargo xwin build --locked --release --target x86_64-pc-windows-msvc -p larp`, `RUSTFLAGS=-C target-cpu=x86-64-v3` by default; `--check-deps` checks rustup, cargo-xwin, clang-cl, llvm-lib, lld-link, DXC and the Rust target (`build.sh:1-40`).
- **build-native.sh**: builds the native Linux Tauri launcher from a clean commit with `VODKA_BUILD_ID`/`VODKA_SOURCE_COMMIT`, prints `BuildId`, `LinuxLauncher`, `LinuxLauncherSha256` (`build-native.sh:1-20`).
- **package.py**: allow-listed files only (`REQUIRED`, `package.py:18-24`, shader name regex `:25`), rejects links/reparse points and empty files (`:30-40`), checks the ELF header, embedded `VODKA-BUILD-ID` and `VODKA-SOURCE:<commit>:<version>`, and SHA-256 of the native launcher (`:43-65`); writes a deterministic tar.gz (uid/gid/mtime 0, LF line endings and mode 755 for `.sh`, 755 for `vodka-launcher`, 644 otherwise) via a temp file, re-verifies, then renames (`:85-140`).
- **.gitattributes** forces LF for `.sh`/`.py`; **.gitignore** ignores `__pycache__/`.
- **README.md**: user guide for desktop and terminal setup, Wine, optional libraries, troubleshooting, building from source, credits.

### Tests
- **tests/launcher.sh** (331 lines): network-free tests with stub `curl`, `cabextract`, `umu-run`, `wine`, `rustup`, `cargo`: compiler install refusals and hash gates, Proton discovery order, argument validation, path conversion including spaces, `%`, `$`, Japanese characters and `/run/media`, log-file handling, FSR discovery, checkout detection, Wine DLL checks with synthetic PE headers, and `build.sh` dependency checks.
- **tests/test_package.py**: archive contents and modes, determinism, rejection of bad launchers, links and missing shaders, previous archive preserved on failure.
- **tests/native_smoke.py**: packages a fixture, extracts it, runs the real native launcher under Xvfb/D-Bus with a fake `umu-run`, checks the headless error, quick play and window close.

## File by file
Covered above.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `find_proton` | `common.sh:77` | Proton selection |
| `runner_paths` / `preflight` | `common.sh:143`, `:181` | Paths and checks |
| `expose_paths` | `common.sh:201` | Steam runtime mounts |
| `package` / `native_digest` | `package.py:107`, `:52` | Build and verify the Linux archive |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `VODKA_RUNNER` | `proton` | `proton` or `wine` | `common.sh:151` |
| `PROTONPATH` | auto | Proton directory | `common.sh:80` |
| `WINEPREFIX` | `~/.local/share/vodka/<runner>` | Prefix | `common.sh:152` |
| `WINE` | `wine` | Wine executable | `common.sh:169` |
| `GAMEID` | `umu-default` | umu game id | `common.sh:163` |
| `LARP_LINUX_DATA` / `LARP_DATA_DIR` | `~/.local/share/vodka/data` | Saves | `common.sh:149` |
| `LARP_LINUX_CACHE` / `LARP_CACHE_DIR` | `~/.cache/vodka` | Cache | `common.sh:150` |
| `LARP_SHADER_REPLACE` | package `shader-replace` | Replacement shaders | `common.sh:47` |
| `VODKA_EXPECTED_CORE` | unset | Launcher's chosen `vodka.exe` must match | `common.sh:54` |
| `LARP_GAME_EXE` | unset | Default game path | `run.sh:45` |
| `LARP_LOG_FILE` | `<cache>/last-run.log` under Proton | Runtime log file | `run.sh:88` |
| `LARP_FSR_PATH` and other path vars | see above | Converted to Windows paths | `run.sh:101-129` |
| `VKD3D_CONFIG` | `pipeline_library_app_cache` | vkd3d pipeline cache | `run.sh:130` |
| `PRESSURE_VESSEL_FILESYSTEMS_RW`, `STEAM_COMPAT_INSTALL_PATH`, `WINEDLLOVERRIDES` | appended | Container mounts, DLL overrides | `run.sh:132-138` |
| `CARGO_TARGET_DIR`, `RUSTUP_TOOLCHAIN`, `DXC`, `RUSTFLAGS` | | Build scripts | `build.sh`, `common.sh:41` |
| `VODKA_BUILD_ID` | `<commit12>-<UTC time>` | Native launcher identity | `build-native.sh:8` |

## Log messages
Script messages prefixed `VODKA:` (for example `VODKA: Using GE-Proton… Prefer GE-Proton 11-16 or later`, `Missing Microsoft shader compiler. Run bash linux/setup.sh --install-compiler.`, `Missing native d3d12.dll…`), `VODKA log: <path>`, `Skipping non-regular VODKA log`.

## Performance
n/a. `VKD3D_CONFIG=pipeline_library_app_cache` lets vkd3d-proton keep its own pipeline cache, which reduces shader stutter on Linux after the first run.

## Risks, bugs and oddities
- Folder and file names (`vodka`, `VODKA:`, `vodka-launcher`, `VODKA.desktop`, `~/.config/vodka`) are hard-coded across scripts and tests; renaming must be done consistently or tests fail. Medium for the fork.
- The Microsoft SDK cabinet URL is pinned (`setup.sh:43`); if Microsoft removes it, compiler install breaks. Low.

## How it could be improved
1. **Centralise the product name** in `common.sh` (one variable) for the rename. **[maintainability]** impact medium, effort small.
2. If the fork drops Linux support, remove `linux/` and the `-WithLinux` path to simplify releases. **[maintainability]** impact medium, effort small.

## Related
- [[scripts - release packaging, installer, runtimes and checks]]
- [[build - how to build and release Overproof]]
- [[launcher - linux platform]]
