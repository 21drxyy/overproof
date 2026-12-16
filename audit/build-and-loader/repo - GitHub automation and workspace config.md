---
crate: repo
files:
  - Cargo.toml (90 lines)
  - .cargo/config.toml (5 lines)
  - rust-toolchain.toml (5 lines)
  - rustfmt.toml (2 lines)
  - .gitignore (41 lines)
  - .larp-root (5 lines)
  - .github/FUNDING.yml (1 line)
  - .github/pull_request_template.md (9 lines)
  - .github/ISSUE_TEMPLATE/bug_report.yml (126 lines)
  - .github/ISSUE_TEMPLATE/config.yml (8 lines)
  - .github/ISSUE_TEMPLATE/feature_request.yml (18 lines)
  - .github/assets/jason-reflection-hair-only.png (binary image, 772 KB)
  - .github/workflows/check.yml (39 lines)
  - .github/workflows/linux.yml (92 lines)
  - .github/workflows/issue-logs-check.yml (73 lines)
  - .github/workflows/anti-malware-comments.yml (127 lines)
  - scripts/tests/issue-logs.test.mjs (47 lines)
lines: 688
tags: [audit, audit/repo, topic/build, topic/ci, topic/config]
aliases: [Cargo workspace, Cargo.toml, release profile, fat LTO, diag profile, tracy profile, rust-toolchain, Rust 1.98.1, rustfmt, .gitignore, .larp-root, GitHub Actions, CI, Windows checks, Linux checks, issue logs bot, needs-logs, anti-malware bot, bug report template, ko-fi, Fluxer, TRACY_NO_CALLSTACK]
---
# Workspace configuration and GitHub automation

**In one paragraph:** The root files that tell Cargo how to build the whole project (which crates, which Rust version, how hard to optimise), which files git ignores, the `.larp-root` marker that stops tools from writing game-derived data inside the source tree, and the GitHub side: CI workflows that test Windows and Linux on pull requests, a bot that asks bug reporters for logs, a bot that deletes malware-lure comments, and the issue/PR templates. Most of this carries upstream identity (`skuza-oss/vodka`, Ko-fi `skuza`, Fluxer invite) that the fork needs to change.

## At a glance
| | |
|---|---|
| Job | Build configuration; CI; issue hygiene |
| Runs on | Cargo on every build; GitHub Actions on PRs and issue events |
| Hot path? | Build settings affect the speed of the shipped exe (LTO, CPU target) |
| Depends on | - |
| Used by | Everything |

## How it works

### Cargo.toml (workspace)
- Members `crates/*` and `apps/*`, resolver 3, edition 2024, minimum Rust 1.88, license GPL-3.0-or-later, `publish = false` (`Cargo.toml:1-10`).
- Shared dependency versions (`Cargo.toml:12-51`): internal `larp-*` crates; `fast-bcpack =0.2.0` (pinned exactly; "verify cache parity before updating"), `object`, `windows`/`windows-sys`, `blake3`, `iced-x86` (decoder for the loader), `zlib-rs`, `opus-pure`, `mimalloc` (the `larp` binary's allocator, built from C with the host compiler).
- Lints: `unsafe_op_in_unsafe_fn` and `unused_must_use` are errors; clippy `all` warns with several allowances (`Cargo.toml:53-67`).
- Profiles (`Cargo.toml:69-90`): dependencies at `opt-level = 2` even in debug builds (game data parsing is hot); **release = fat LTO, 1 codegen unit, line-table debug info**; `diag` and `tracy` profiles inherit release and live in their own folders (`cargo build --profile diag -p larp --features diagnostics`, `cargo build --profile tracy -p larp --features tracy`).

### .cargo/config.toml
Sets `TRACY_CLIENT_SYS_CXXFLAGS=-DTRACY_NO_CALLSTACK` so the Tracy profiler client does not load every module's symbols through DbgHelp (`.cargo/config.toml:1-5`).

### rust-toolchain.toml
Pins Rust **1.98.1**, target `x86_64-pc-windows-msvc`, components rustfmt and clippy, minimal profile (`rust-toolchain.toml:1-5`). rustup installs it automatically on first `cargo` use.

### rustfmt.toml
`max_width = 100`, `use_field_init_shorthand = true`.

### .gitignore
Ignores build outputs (`/target/`, `/dist/`, launcher targets), `/Run-Bench.ps1`, `node_modules/`, all `*.log *.part *.zip *.dll *.exe *.pdb *.dmp *.mdmp`, game formats `*.rpf *.xvd *.xs`, downloaded runtimes (`/D3D12/ /dlss/ /fsr/ /streamline/`), local data folders, and private replay captures `*.vkr *.vkt` (`.gitignore:1-41`).

### .larp-root
A marker file. Tools refuse to write caches, converted assets, prepared images or logs below any folder containing it (`.larp-root:1-5`; enforced e.g. by `larp_core::ensure_outside_repo` from `crates/larp-loader/src/windows.rs:56` and `linux/common.sh:28`).

### Workflows
- **check.yml** "Windows checks": on pull requests (ignoring Markdown, issue templates, assets) and manual dispatch; `windows-2025` runner, 45-minute limit; runs `scripts\tests\build-release.ps1`, Node 24 `node --test scripts/tests/issue-logs.test.mjs`, installs `pnpm@11.21.0`, then `scripts\check.ps1` (Full) (`check.yml:1-39`).
- **linux.yml** "Linux checks": on PRs touching Linux-relevant paths; job `launcher` (Ubuntu 24.04: `bash -n` and `shellcheck`, `linux/tests/launcher.sh`, Python archive tests, `cargo test --lib` for five portable crates); job `native-launcher` (Ubuntu 22.04: apt GTK/WebKit deps, pnpm test/build, `cargo check/test` in `launcher/src-tauri`, `linux/build-native.sh`, then `native_smoke.py` under `dbus-run-session xvfb-run`) (`linux.yml:1-92`).
- **issue-logs-check.yml**: on issue open/edit and comments; for issues labelled `bug` or `needs-logs`, looks in the body and the reporter's own comments for a real log link (GitHub attachment, gist, pastebin, paste.ee, or a `.log/.zip/.7z/.txt/.gz` file, but not release downloads or raw repo files); adds `needs-logs` with a one-time comment (marker `<!-- vodka-needs-logs -->`) explaining where `launcher.log` and `7952987A/crashes.log` are, or removes the label once logs appear (`issue-logs-check.yml:1-73`).
- **anti-malware-comments.yml**: on issues/comments from non-members, normalises Cyrillic look-alike letters and zero-width characters, then matches rules for PowerShell `iex`+download, encoded/hidden PowerShell, "open PowerShell and paste this" lures, LOLBin downloads (mshta, certutil, bitsadmin, regsvr32), mixed-script words with external links, and fake "PC port download" spam; deletes the comment or closes, blanks and locks the issue (`anti-malware-comments.yml:1-127`). "External" means any link not to `github.com/skuza-oss/vodka` (`:54`).

### Templates and misc
- **bug_report.yml**: required fields (VODKA version, GPU/VRAM, driver, CPU/RAM, OS, console profile Series S/X, resolution/upscaler/frame gen, when, what, steps, logs) and a "latest version" checkbox.
- **feature_request.yml**: idea and links; **config.yml**: disables blank issues; links to the VODKA Fluxer server (`https://fluxer.gg/KWtkSeP9`) and the Linux README on `skuza-oss/vodka`.
- **pull_request_template.md**: "What changed" / "How to verify", asking for before/after evidence and cache impact for rendering changes.
- **FUNDING.yml**: `ko_fi: skuza`.
- **assets/jason-reflection-hair-only.png**: a binary image (772 KB); not referenced by any text file in the repo (searched). Not read as text.
- **scripts/tests/issue-logs.test.mjs**: extracts the inline script from `issue-logs-check.yml` and runs it in a Node VM with fake GitHub APIs: attachments, compressed logs, gists and pastebins count; uploads in progress, screenshots, release links (including `git.gtahub.st` release zips) and raw files do not; only the reporter's own replies clear `needs-logs`.

## File by file
Covered above.

## Key types and functions
n/a (configuration).

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `TRACY_CLIENT_SYS_CXXFLAGS` | `-DTRACY_NO_CALLSTACK` | Tracy without call stacks | `.cargo/config.toml:5` |
| `[profile.release]` | fat LTO, codegen-units 1, line-tables debug | Shipped exe optimisation | `Cargo.toml:74-78` |
| `[profile.dev.package."*"]` | opt-level 2 | Fast dependencies in debug | `Cargo.toml:69-72` |
| Rust channel | 1.98.1 | Toolchain | `rust-toolchain.toml:2` |

## Log messages
n/a.

## Performance
- Fat LTO plus one codegen unit gives the fastest runtime code at the cost of very long release builds; this matters for CPU-side frame time, not the GPU limit the owner faces.
- No PGO (profile-guided optimisation) and no machine-specific CPU target beyond `x86-64-v3` (set in `scripts/build-release.ps1:279`, not here).

## Risks, bugs and oddities
- **Upstream identity everywhere:** `skuza-oss/vodka` in `anti-malware-comments.yml:54`, `ISSUE_TEMPLATE/config.yml:7`, Ko-fi in `FUNDING.yml:1`, Fluxer server in `config.yml:4-5`, "VODKA" in templates and the `vodka-needs-logs` marker. A fork that keeps `anti-malware-comments.yml` unchanged treats links to its own repo as external (stricter spam matching). Medium.
- **CI runs `scripts/check.ps1` Full on every PR** (whole workspace tests + launcher): slow but thorough. Low.
- The unreferenced 772 KB PNG adds weight to every clone. Low.

## How it could be improved
1. **Rename identity in these files** (see [[build - how to build and release Overproof]]). **[maintainability]** impact high, effort small.
2. **Try PGO (cargo-pgo) on the `larp` binary** for a few percent CPU time on the main thread; measure with the replay tools. **[low-end]** impact low-medium (the owner is GPU-limited), effort medium.
3. **Add a `[profile.fast-release]`** (thin LTO, 16 codegen units) for quick local test builds. **[maintainability]** impact medium, effort small.

## Related
- [[build - how to build and release Overproof]]
- [[scripts - release packaging, installer, runtimes and checks]]
- [[linux - Proton and Wine launcher scripts and packaging]]
