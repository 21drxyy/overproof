---
crate: scripts
files:
  - scripts/build-release.ps1 (557 lines)
  - scripts/check.ps1 (108 lines)
  - scripts/get-runtimes.ps1 (299 lines)
  - scripts/publish-mirror.ps1 (99 lines)
  - scripts/vodka-setup.nsi (115 lines)
  - scripts/verify-release-gate.ps1 (427 lines)
  - scripts/tests/build-release.ps1 (259 lines)
  - scripts/tests/get-runtimes.ps1 (96 lines)
lines: 1960
tags: [audit, audit/scripts, topic/build, topic/release, topic/installer, topic/runtimes]
aliases: [build-release.ps1, check.ps1, get-runtimes.ps1, Get Runtimes, publish-mirror.ps1, vodka-setup.nsi, VODKA-Setup.exe, NSIS installer, verify-release-gate.ps1, release gate, vodka-win64.zip, SHA256SUMS.txt, build ID, VODKA-BUILD-ID, DLSS download, Streamline, FSR, XeSS, SDL3, Agility SDK, MFG unlocker, DLSS INT8, latewarp, git.gtahub.st mirror]
---
# Release packaging, installer, runtime downloader and local checks

**In one paragraph:** These PowerShell/NSIS scripts turn the source code into what players download: `vodka.exe` (the runtime) and `vodka-launcher.exe` (the Tauri launcher), zipped as `vodka-win64.zip` with the compiled replacement shaders, plus a per-user installer `VODKA-Setup.exe` and a `SHA256SUMS.txt`. `check.ps1` runs the tests a developer should run before committing; `verify-release-gate.ps1` is the maintainer's heavier pre-release gate (tests plus optional benchmark runs); `get-runtimes.ps1` downloads and verifies optional third-party DLLs (DLSS, Streamline, FSR, XeSS, Agility SDK, SDL3…); `publish-mirror.ps1` copies a GitHub release to the backup update server. Exact commands and tools are in [[build - how to build and release Overproof]].

## At a glance
| | |
|---|---|
| Job | Build, verify, package, install, publish; fetch optional runtimes |
| Runs on | Developer's Windows PC (PowerShell 5.1 or 7); CI (`.github/workflows/check.yml`) |
| Hot path? | No |
| Depends on | git, cargo (Rust 1.98.1), MSVC toolchain, DXC, Node 24 + pnpm 11.21.0, NSIS, Python 3.10+ (Linux packaging only) |
| Used by | Maintainer releases; launcher's **System -> Get Runtimes** (`get-runtimes.ps1` ships in the zip); CI |

## How it works

### build-release.ps1
1. Parameters: `-TargetDir` (default `CARGO_TARGET_DIR` or `target`), `-SkipBuild`, `-SkipInstaller`, `-WithLinux`, `-LinuxLauncher`, `-LinuxLauncherSha256`, `-BuildId`, `-AllowDirty`, `-Help` (`build-release.ps1:34-45`).
2. Reads the commit with `git rev-parse HEAD` and refuses uncommitted or untracked changes (only seven draft icons `launcher/src-tauri/icons/icon-1..7.png` are exempt) unless `-AllowDirty` (`build-release.ps1:165-175`). **Needs a git repository with at least one commit.**
3. Version check: the launcher version must be identical in `launcher/src-tauri/Cargo.toml`, `Cargo.lock`, `tauri.conf.json`, `launcher/package.json`, and match the first `## x.y.z` heading of `CHANGELOG.md` (prereleases `-beta.N`/`-rc.N` may use the base heading) (`build-release.ps1:177-194`).
4. Finds `makensis` early (unless `-SkipInstaller`) so a missing NSIS fails before the long build (`build-release.ps1:196-198`; search: `MAKENSIS` env, PATH, `Program Files (x86)\NSIS`, `Program Files\NSIS`, `build-release.ps1:90-107`).
5. Build ID: `<first 12 of commit>-<UTC yyyyMMddHHmmss>` (`build-release.ps1:244-246`).
6. Finds DXC (`DXC` env, newest `Windows Kits\10\bin\<ver>\x64\dxc.exe`, `C:\VulkanSDK\<ver>\Bin\dxc.exe`, PATH; `build-release.ps1:64-88`) and checks it starts. Checks pnpm or corepack (`build-release.ps1:253-270`).
7. Builds the launcher web UI (`pnpm install --frozen-lockfile`, `pnpm run build`), then `vodka.exe` with **`RUSTFLAGS=-C target-cpu=x86-64-v3`** (AVX2 required), fat LTO, 1 codegen unit and `VODKA_BUILD_ID` (`cargo build --release --locked -p larp --target x86_64-pc-windows-msvc`), then the launcher (`cargo build --release --locked` in `launcher/src-tauri`, target dir `<TargetDir>\launcher`) (`build-release.ps1:272-294`).
8. Asserts both executables contain exactly one `VODKA-BUILD-ID:<id>;` string matching this run (`build-release.ps1:109-123`, `:296-297`). This exists because v0.4.14 once shipped a stale exe (`build-release.ps1:8-9`).
9. Shaders: reads the `RETIRED` list from `crates/larp-gpu/src/retired_shaders.rs` (fails closed if its format changes), selects every source in `shaders/replace` not retired, and requires a fresh compiled output in `target\shader-replace` (newer than its source and than the newest `.hlsli`/`.h` include) or a byte-identical sidecar (`build-release.ps1:299-341`). Special case: `191ecaed66eea3b1.compute.dxil` also ships an unoptimised NVIDIA Blackwell variant in `shader-replace\nvidia-od\`, which must differ from the optimised one (`build-release.ps1:343-362`).
10. Refuses to rebuild over a `dist\vodka-win64` folder holding anything not from a release (user runtimes or saves) (`build-release.ps1:395-427`).
11. Stages into a GUID-named `.part` folder, writes the zip from an explicit allow-list, re-opens it to verify every entry and the build ID inside the zipped exes (`build-release.ps1:429-476`).
12. Installer: generates the uninstall list from the zip allow-list and runs `makensis` with `VERSION`, `PAYLOAD`, `ICON`, `OUTFILE`, `UNINSTALL_FILES`; requires a ≥1 MB result (`build-release.ps1:482-508`).
13. Optional Linux archive through `linux/package.py` (`build-release.ps1:510-520`).
14. Writes `SHA256SUMS.txt`, atomically swaps folders (restoring the old one on failure) and moves outputs into `dist` (`build-release.ps1:521-553`).

**Output in `dist\`:** `vodka-win64\` (folder), `vodka-win64.zip`, `VODKA-Setup.exe` (unless `-SkipInstaller`), `vodka-linux-x86_64.tar.gz` (only with `-WithLinux`), `SHA256SUMS.txt`. Zip contents: `vodka.exe`, `vodka-launcher.exe`, `LICENSE`, `README.md`, `CHANGELOG.md`, `linux/{run,setup,common}.sh`, `linux/README.md`, `scripts/get-runtimes.ps1`, `licenses/D3D12MA-LICENSE.txt`, `licenses/D3D12MA-NOTICES.txt`, `licenses/VI-Ultrawide-CREDITS.txt`, `shader-replace/*` (`build-release.ps1:374-393`).

### check.ps1
`-Scope Runtime|Launcher|Full` (default Full) (`check.ps1:18-22`). Runtime: `cargo test --locked --lib` for 11 crates, `cargo test --locked -p larp`, then the `v072_cache_compat` test (skipping `shipped_replacements` if `target\shader-replace` is absent, and running it strictly against `dist\vodka-win64\shader-replace` if staged) (`check.ps1:43-72`). Launcher: `pnpm install --frozen-lockfile`, `pnpm run test`, `pnpm run build` (fails if `dist\index.html` was not regenerated), then `cargo test --locked` in `launcher\src-tauri` (`check.ps1:74-104`). Every step is judged by exit code (`check.ps1:26-37`).

### get-runtimes.ps1
Downloads pinned files from their publishers and verifies a **SHA-256** for every file and archive, plus an **Authenticode signature** from the named company for DLLs where a signer is set (`Get-VerificationError`, `get-runtimes.ps1:165-187`). Components (`get-runtimes.ps1:43-163`): `D3D12` (Agility SDK 1.620.2 from NuGet, folder `D3D12`), `DLSS` 310.9.16 (`dlss`), `DLSSRR` (Ray Reconstruction, `dlss`), `DLSSLATEWARP` (Reflex 2 Frame Warp 310.7, **hosted on `github.com/skuza-oss/vodka-runtimes`**, still NVIDIA-signature checked), `DLSSINT8` (community `dlssg_for_sm86` 0.4.3-bugfix2, folder `dlss-int8`, hash only, no signer), `Streamline` 2.14.16, `MFG` (community MFG-Unlocker 1.7.3, hash only), `FSR` (FidelityFX SDK 2.4.0), `XeSS` 3.0.2, `SDL3` 3.4.20 (into the root). Default set: D3D12, DLSS, Streamline, MFG, FSR, XeSS, SDL3 (`get-runtimes.ps1:24`). Uses `curl.exe` with HTTPS-only redirects if present, else `Invoke-WebRequest` (`get-runtimes.ps1:189-198`). Files already verified are skipped; downloads stage in `%TEMP%\larp-runtimes-<guid>` and are moved in atomically (`get-runtimes.ps1:229-295`). Supports `-WhatIf`.

### vodka-setup.nsi
Per-user installer (no admin): installs to `%LOCALAPPDATA%\VODKA`, remembers the folder in `HKCU\Software\VODKA`, adds Add/Remove Programs entries under `HKCU\…\Uninstall\VODKA` with publisher `skuza-oss`, Start Menu and Desktop shortcuts to `vodka-launcher.exe` (`vodka-setup.nsi:25-94`). Upgrades overwrite only payload files, never user-downloaded runtimes (`vodka-setup.nsi:63-65`). The uninstaller deletes only the files listed by build-release and then removes folders only if empty (`vodka-setup.nsi:96-115`).

### publish-mirror.ps1
`-Tag` required, `-Dist`, `-TokenFile` or `GTAHUB_TOKEN`, `-Owner skuza`, `-Repo vodka`, `-CheckAssets` (offline listing). Verifies each asset against `SHA256SUMS.txt`, reads the GitHub release with `gh release view -R skuza-oss/vodka`, pushes `HEAD:main` and tags to `https://git.gtahub.st/skuza/vodka.git` (token as an HTTP header), creates the Forgejo release if missing and re-uploads assets with `curl` (`publish-mirror.ps1:22-99`). The launcher's updater uses this mirror when GitHub is down.

### verify-release-gate.ps1
Maintainer gate. `-Mode Fast|Full`, `-ExePath`, `-BenchScript`, `-CacheSeed`, `-Base v0.7.5`, `-AllowShaderRebuild`, `-DryRun`, `-Virage*` (`verify-release-gate.ps1:21-35`).
- **Every path must be on drive `F:`** (`Get-WorkPath`, `verify-release-gate.ps1:41-45`), and the repo itself too (`:302`). Defaults point at `F:\DevTools\VODKA\virage\run-vodka-virage.ps1` (`:31`) and refuse `F:\UserData\XSEmu\runners\larp\cache` (`:333`). Requires `CARGO_HOME`/`RUSTUP_HOME` set on F: (`:352-358`).
- `Assert-Repository` (`:261-299`): diff since the base tag must pass `git diff --check`; shader/cache inputs must be unchanged unless `-AllowShaderRebuild`; and **no added line may contain "GTA 6", "GTA VI" or "grand theft"** (regex at `:287`).
- Runs targeted test suites (`rain::`, `v072_cache_compat` expecting exactly 5 passes, GPU/HLE filters, launcher `pcsetup::`/`diagnose::`/`crash::`) and fails if a filter matched zero tests (`:55-65`, `:376-401`).
- Full mode can run an external `Run-Bench.ps1` twice (rain fix off/on) with fresh cache copies, sampling `nvidia-smi` GPU utilisation, requiring rain-on FPS ≥97% and GPU utilisation ≥95% of rain-off (`:175-202`), and scans logs for `DeviceRemoved`, DXGI/D3D12 errors, cache refusals and non-zero `order_violations` (`Assert-RuntimeLog`, `:67-106`). Optional "Virage" runs (an external benchmarking tool) compare mean FPS per pass (≥97%) against a baseline (`:204-259`).

### Tests
- **tests/build-release.ps1** - builds a fake checkout in `%TEMP%` (fake exes carrying a build ID, fake shaders, fake ELF launcher), shadows `git` to return a fixed commit, then checks: missing NSIS diagnosed first; a locked old installer aborts without replacing the zip or folder; `Invoke-Build` sets and restores env vars; retired shaders are excluded; the Blackwell variant rules; SHA256SUMS contents; Linux packaging success/failure cases; mirror asset listing; version and RETIRED-format failures; untracked files detected; `-AllowDirty`. Run in CI.
- **tests/get-runtimes.ps1** - runs the real script with `-WhatIf` only (no downloads): component parsing (case, duplicates, comma lists, empties, unknown names), default and custom destinations (with brackets in the path), and the hash/signature checker with mocked `Get-AuthenticodeSignature` (including a misleading CN prefix).

## File by file
See the sections above; each file has its own subsection.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `Find-Dxc` | `build-release.ps1:64` | Locate dxc.exe |
| `Find-Makensis` | `build-release.ps1:90` | Locate NSIS |
| `Get-BuildIds` / `Assert-BuildId` | `build-release.ps1:110`, `:117` | Build-identity check |
| `Get-LauncherVersion` | `build-release.ps1:126` | Read launcher version |
| `Invoke-Build` | `build-release.ps1:136` | Run a step with temporary env vars |
| `Get-ShaderOutput` | `build-release.ps1:328` | Fresh-output check for each shader |
| `Invoke-Check` | `check.ps1:26` | Exit-code-checked command |
| `Get-VerificationError` | `get-runtimes.ps1:165` | SHA-256 + Authenticode check |
| `Save-UpstreamFile` | `get-runtimes.ps1:189` | HTTPS download |
| `Assert-Repository` | `verify-release-gate.ps1:261` | Base diff, shader guard, forbidden-title scan |
| `Assert-RuntimeLog` | `verify-release-gate.ps1:67` | Log failure scan |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `CARGO_TARGET_DIR` | `target` | Build output folder | `build-release.ps1:36`, `verify-release-gate.ps1:23` |
| `DXC` | auto | Path to dxc.exe | `build-release.ps1:65` (also `apps/larp/build.rs:84`) |
| `MAKENSIS` | auto | Path to makensis.exe | `build-release.ps1:91` |
| `VODKA_BUILD_ID` | `dev` if unset | Embedded build ID | set at `build-release.ps1:284,292` |
| `RUSTFLAGS` | `-C target-cpu=x86-64-v3` (release) | CPU baseline | `build-release.ps1:279` |
| `CARGO_PROFILE_RELEASE_LTO` / `…_CODEGEN_UNITS` | `fat` / `1` | Release optimisation | `build-release.ps1:282-283` |
| `COREPACK_ENABLE_AUTO_PIN` | forced `0` | Stops corepack editing package.json | `build-release.ps1:273`, `check.ps1:87` |
| `VODKA_SHADER_REPLACE_DIR` | unset | Check a staged shader package | `check.ps1:55-70`, `verify-release-gate.ps1:360` |
| `GTAHUB_TOKEN` | unset | Mirror API token | `publish-mirror.ps1:56` |
| `CARGO_HOME`, `RUSTUP_HOME` | must be set (gate) | Toolchain location | `verify-release-gate.ps1:352` |
| `LARP_RAIN_FIX`, `LARP_CACHE_DIR` | set per bench run | Rain fix A/B and cache copy | `verify-release-gate.ps1:176` |
| `LARP_SEND_AS_PREPARED` | expected 1 | Needed for the `order_violations` summary | comment at `verify-release-gate.ps1:97` |

## Log messages
Script output, for example: `Versions disagree: …`, `… has build ID …, expected …. Refusing to package a stale or foreign build.`, `Shader output '…' is incomplete or stale. Rebuild before packaging.`, `The checkout has uncommitted changes`, `DXC could not be found…`, `NSIS makensis.exe could not be found…`, `Wrote dist\vodka-win64.zip, … v<version>, build <id> (<n> shader files).`, `<Label> is already verified in '<folder>'.`, `Expected a path on F: …` (gate).

## Performance
Not runtime code. The release build is slow by design (fat LTO, one codegen unit). Relevant for the owner: **`-C target-cpu=x86-64-v3`** means the published exe needs AVX2, which the Ryzen 5 5600G has.

## Risks, bugs and oddities
- **`verify-release-gate.ps1` cannot run on the owner's PC as written:** it demands every path be on `F:` (`:43`, `:302`) and has hard-coded maintainer paths (`:31`, `:333`). Confidence: high.
- **The gate rejects any added line mentioning "GTA 6/VI" or "grand theft"** (`:287-296`), which collides with a fork whose purpose is GTA 6. Confidence: high.
- **build-release needs git** and a clean commit (`:165-175`); the owner's `overproof` folder is currently not a git repository (per this session's environment), so it fails immediately. Confidence: high.
- `publish-mirror.ps1` passes the token on the `git` and `curl` command lines (`:73`, `:95`), visible to other local processes. Low.
- `vodka-setup.nsi` has no `!ifndef UNINSTALL_FILES` guard like the other defines (`:12-23` vs `:104`); building it by hand without that define gives a confusing include error. Low.
- `get-runtimes.ps1` `MFG` and `DLSSINT8` come from community repositories with no signer check (hash-pinned only). The hashes protect against tampering after pinning, not against a bad upstream at pin time. Low.

## How it could be improved
1. **Make the gate portable:** replace the `F:` check with "outside the repo" and make maintainer paths parameters with no defaults. **[maintainability]** impact high for a fork, effort small.
2. **Rename for the fork in one place:** move app name, publisher, repo and mirror into a single config file read by build-release, the NSIS script and publish-mirror (see [[build - how to build and release Overproof]] for the full list). **[maintainability]** impact high, effort medium.
3. **Offer a personal "znver3" build profile** (`-C target-cpu=znver3`) for the owner's own machine; tiny CPU gain, the game is GPU-limited. **[low-end]** impact low, effort small.
4. **Add a "fast local package" mode** (thin LTO, no installer) to speed up the owner's own iterate-test loop. **[maintainability]** impact medium, effort small.

## Related
- [[build - how to build and release Overproof]]
- [[linux - Proton and Wine launcher scripts and packaging]]
- [[scripts - GPU replay and visual comparison tools]]
- [[repo - GitHub automation and workspace config]]
- [[launcher - updater]]
