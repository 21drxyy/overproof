---
crate: larp-launcher
files:
  - launcher/src-tauri/src/updater.rs (1458 lines)
  - launcher/src-tauri/src/updater/history.rs (355 lines)
  - launcher/src-tauri/src/updater/install.rs (906 lines)
lines: 2719
tags: [audit, audit/larp-launcher, topic/launcher, topic/updater, topic/fork-identity]
aliases: [updater, self-update, check_update, install_update, previous_releases, rollback, downgrade, vodka-win64.zip, SHA256SUMS.txt, GitHub releases, mirror, git.gtahub.st, skuza-oss/vodka, update-progress, .old launcher, VODKA-BUILD-ID, build stamp, release allowlist, shader-replace update, vodka-previous-shaders, install journal, CloseGate]
---
# Updater (check, download, verify, install, restart, rollback)

**In one paragraph:** The updater keeps VODKA current. It asks GitHub (and if that fails, a mirror on `git.gtahub.st`) for the latest **stable** release, downloads `vodka-win64.zip`, checks its SHA-256 against the release's `SHA256SUMS.txt`, unpacks only an allow-list of files (the core `vodka.exe`, the launcher, licences, a script and the replacement shader pack), backs up saves, replaces files through a **journal** that can undo every step, restarts the launcher, and cleans up shader files from older versions. It can also roll back to an older release (v0.4.15 or newer). **Right now everything points at upstream VODKA (`skuza-oss/vodka`), so an Overproof build would update itself into upstream VODKA.** The list at the end shows every place that must change.

## At a glance
| | |
|---|---|
| Job | Release lookup, verified download, safe file replacement, restart, rollback |
| Runs on | Background thread from `check_update`, `previous_releases`, `install_update` (Windows only; Linux returns "Use the manual Linux release archive", `platform/mod.rs:26-32`) |
| Hot path? | No |
| Depends on | `reqwest` (rustls), `zip`, `sha2`; [[larp-launcher - single instance and install locks]]; [[larp-launcher - save import, backup and restore]]; [[larp-launcher - PC setup checks]] (shader names) |
| Used by | [[larp-launcher - app shell, locks and command table]] (`freeze_for_update`), [[larp-launcher - diagnostics report]] (`installed_build_id`) |

## How it works

### 1. Finding a release (`history.rs`)
- `check()` → `history::release(GitHub, None)` → `GET https://api.github.com/repos/skuza-oss/vodka/releases/latest`; on any error, the same against `https://git.gtahub.st/api/v1/repos/skuza/vodka/releases/latest` (`updater.rs:306-317`, `history.rs:37-58`, `118-127`). 20 s timeout, 8 MB response cap.
- `info` (`history.rs:60-116`) accepts only non-draft, non-prerelease tags of the exact form `vX.Y.Z`; the release page must be exactly `<page>/tag/<tag>`; exactly one `vodka-win64.zip` and one `SHA256SUMS.txt`, each at exactly `<page>/download/<tag>/<name>`; zip 1 B–256 MB, sums ≤ 64 KB. `update_available` = tag newer than `CARGO_PKG_VERSION` (SemVer compare with proper pre-release ordering, `updater.rs:126-230`).
- Rollback list (`previous_releases`, `history.rs:138-164`): up to 100 releases, only stable tags from **v0.4.15** (first "paired" build) up to but not including the current version.

### 2. Download and verify (`download_verified_zip`, `updater.rs:331-450`)
Only `https://` to `api.github.com`, `github.com`, `objects/release-assets.githubusercontent.com`, `uploads.github.com`, `git.gtahub.st` (`updater.rs:255-269`). Fetch the sums file, find the hash for `vodka-win64.zip`, stream the zip (64 KB buffer) into a temp file in the install folder while hashing, emit `update-progress` at most every 100 ms, enforce 256 MB and the published size, compare hashes. 15 s connect timeout, 300 s total. If GitHub's download fails after GitHub answered the check, the same version is fetched and verified from the mirror (`updater.rs:774-793`).

### 3. Unpack (`install::unpack`, `install.rs:11-105`)
- Only these entries are extracted (`allowed_release_entry`, `updater.rs:485-532`): `vodka.exe`, `larp.exe`, `vodka-launcher.exe`, `LICENSE`, `README.md`, `CHANGELOG.md`; `linux/{setup,run,common}.sh`, `linux/README.md`; `scripts/get-runtimes.ps1`; three licence files; `shader-replace/<lower-case shader name>.<dxil|views|interface|cbvs|srvs|tsrvs|tuavs|uavs|samplers|roots|bindings|meta|manifest|json|toml|txt|cfg>` and one `nvidia-od` file. Data, cache, saves, config, mods and game files are never touched.
- Duplicate names, >128 MB members or empty executables fail. A release must contain the core and, if it has `vodka.exe`, the launcher. The core is placed first so a locked `vodka.exe` (game still running) fails before anything else changes.
- Every shader sidecar must have a matching non-empty `.dxil` (`shader_inventory`, `updater.rs:537-559`).
- Rollbacks additionally check that `vodka.exe` and the launcher carry the **same build stamp** `VODKA-BUILD-ID:<12 hex>-<14 digits>;` and that the launcher's Windows version resource equals the tag (`history::verify_pair`, `history.rs:200-223`).

### 4. Install (`install_and_restart`, `updater.rs:749-818`)
1. `freeze_for_update` already holds the launcher's locks (`main.rs:160-178`).
2. Work out the install folder from the selected `vodka.exe` (`UpdateTarget::root`, `updater.rs:699-721`); rollbacks read the saved config raw and refuse if the path changed or the config has a BOM older launchers cannot read (`install::rollback_root`, `install.rs:412-451`).
3. Download/verify/unpack, then take the file-transaction gate so the window cannot close (`CloseGate`, `updater.rs:658-688`).
4. Back up saves ("Before update to vX") (`updater.rs:803-804`).
5. `UpdateTarget::apply` (`updater.rs:723-746`): recheck the folder, lock the runtime and launcher folders, then `install::apply` (`install.rs:453-504`):
   - stage **every** file first (temp file, write, `fsync`);
   - replace core and other files; old copies go to a `.vodka-restore-*` folder;
   - retire old release shaders that are not in the new pack (`retire_shaders`, `install.rs:375-406`, using `SHIPPED_SHADERS`/`RETIRED` lists from `build.rs`);
   - replace the canonical `vodka-launcher.exe` and the running launcher (which is renamed to `<exe>.old`, as Windows allows renaming a running exe);
   - launch: move any other stale shader-pack files into `vodka-previous-shaders-*` (`restart_with_clean_pack`, `updater.rs:579-647`) and spawn the new launcher with a restart ticket (`instance::restart`).
6. Any failure → `Journal::restore` undoes in reverse, only removing bytes this update wrote (`Change::undo`, `install.rs:145-204`), and reports where backups were kept.
7. Success → `app.exit(0)`. The new launcher deletes `<exe>.old` at start-up only if it really is an old launcher (build stamp plus the text `launcher-config.json`) (`cleanup_old_launcher`, `updater.rs:282-297`, `history.rs:195-198`).

## File by file
- **`updater.rs`** — sources, constants, SemVer, checksum parsing, host allow-list, HTTP client, `.old` cleanup, `check`, progress events, verified download, release-entry allow-list, shader inventory and stale-pack quarantine, close gate, `UpdateTarget`, `install_and_restart`; 25 tests (cleanup safety, close gate, allow-list incl. Windows name tricks like `vodka.exe.` or `::$DATA`, target validation, shared-install locking, renamed/portable launchers, SemVer ordering, sums parsing, incomplete/corrupt archives, legacy `larp.exe`, shader inventory and sidecar promotion/retirement, user data preserved, host allow-list, an ignored live mirror test).
- **`updater/history.rs`** — release metadata fetch/validation, rollback eligibility, build-stamp and version-resource checks; tests incl. an ignored live test of both hosts.
- **`updater/install.rs`** — package unpacking, journal with staged replacement and verified undo, launcher retention on failed restore, rollback root; tests incl. Windows sharing violations, recreated files during rollback, and an ignored test using a real release ZIP (`VODKA_TEST_RELEASE_ZIP`, `VODKA_TEST_RELEASE_TAG`).

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `REPO`, `Source` | `updater.rs:24`, `45-72` | Where releases come from |
| `UpdateInfo`, `UpdateProgress` | `updater.rs:80-103` | Data to the UI / progress event |
| `is_newer`, `parse_semver` | `updater.rs:198-230` | Version comparison |
| `allowed_update_url`, `allowed_release_entry` | `updater.rs:255`, `485` | Allow-lists |
| `download_verified_zip` | `updater.rs:331` | Download + SHA-256 |
| `install_and_restart` | `updater.rs:749` | Whole flow |
| `CloseGate`, `begin_file_transaction`, `begin_close` | `updater.rs:658-688` | No closing mid-install |
| `release`, `rollback`, `previous_releases`, `build_stamp`, `verify_pair` | `history.rs` | Release logic |
| `Package`, `unpack`, `Journal`, `apply`, `rollback_root` | `install.rs` | File replacement |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `CURRENT_VERSION` | Cargo version (0.7.6) | Compared with releases | `updater.rs:75` |
| `MAX_RELEASE_ZIP` / `MAX_RELEASE_MEMBER` | 256 MB / 128 MB | Size limits | `updater.rs:77-78` |
| Timeouts | connect 15 s, metadata 20 s, download 300 s | HTTP | `updater.rs:273`, `history.rs:38`, `updater.rs:767` |
| `FIRST_PAIRED_BUILD` | 0.4.15 | Oldest rollback target | `history.rs:6` |
| Progress interval | 100 ms | `update-progress` rate | `updater.rs:419` |
| `VODKA_TEST_RELEASE_ZIP`, `VODKA_TEST_RELEASE_TAG` | unset | Ignored manual test | `install.rs:874-875` |

## Log messages
No `launcher.log` lines; progress messages via `update-progress`: "Fetching checksums for vX…", "Downloading VODKA vX…", "Verifying SHA-256 checksum…", "Installing VODKA vX…", "Installed vX - restarting VODKA...". Errors: "Could not check for updates. GitHub: … git.gtahub.st: …", "VODKA vX is already up to date", "Refusing download from an unknown host", "Release is missing SHA256SUMS.txt — cannot verify update integrity", "SHA-256 mismatch for vodka-win64.zip…", "Update archive exceeds size limit", "Downloaded release archive is missing the core executable", "Launcher and runner builds do not match", "A launcher backup already exists at … Close all VODKA windows…", "Could not restore all files: … Backups retained in …", "Unsupported shader file … Extract the complete release manually.", "Another update is in progress", "VODKA is closing".

## Performance
Only during an update: one ~100–250 MB download, the whole archive unpacked into memory (fine with 64 GB RAM), a few hundred MB written to the SSD. No game impact. Note an update replaces `shader-replace`, which can invalidate shader/pipeline caches and cause a one-time recompile or preparation on the next launch **(unsure how much of the cache is keyed to shader bytes)**.

## Risks, bugs and oddities
1. **Overproof would update into upstream VODKA.** All sources point at `skuza-oss/vodka` and its mirror; an Overproof build with a lower or equal version number would offer upstream releases and replace Overproof's files. Confidence high, impact high.
2. **Integrity is only as strong as the host.** The checksum file comes from the same release as the zip; there is no signature with an embedded public key. Someone who controls the release account could ship a matching zip and sums. Confidence high, impact medium.
3. **GitHub rate limit** (60 unauthenticated API calls/hour per IP) falls back to the mirror, which is fine upstream but irrelevant for a fork without a mirror. Low.
4. **Version coupling:** `verify_pair` checks the launcher's version resource equals the tag (`history.rs:206-221`), so Cargo `version`, `tauri.conf.json` `version` and release tags must always match. Medium for maintainers.

## Every place the upstream repo, mirror or app identity is hard-coded
| What | Where |
|---|---|
| Repo slug `skuza-oss/vodka` | `launcher/src-tauri/src/updater.rs:24` |
| GitHub API URL `https://api.github.com/repos/skuza-oss/vodka/releases` | `updater.rs:61` |
| Mirror API `https://git.gtahub.st/api/v1/repos/skuza/vodka/releases` | `updater.rs:62` |
| Mirror release page `https://git.gtahub.st/skuza/vodka/releases`; GitHub page built from `REPO` | `updater.rs:66-71` |
| Source display names "GitHub", "git.gtahub.st" | `updater.rs:52-57`, error text `updater.rs:310` |
| Asset names `vodka-win64.zip`, `SHA256SUMS.txt` | `updater.rs:73-74`, messages `updater.rs:340`, `349`, `385`; `platform/mod.rs:65` |
| Allowed download hosts incl. `git.gtahub.st` | `updater.rs:255-269` |
| User-Agent `VODKA-Launcher/<version>` | `updater.rs:275` |
| Release file names `vodka.exe`, `larp.exe`, `vodka-launcher.exe` | `updater.rs:504-507`, `708-710`; `install.rs:49-51`, `59`, `84`, `420`, `475` |
| Temp folder prefixes `vodka-previous-shaders-`, `.vodka-restore-`, `.vodka-undo-` | `updater.rs:618`; `install.rs:168`, `253`, `461` |
| Rollback floor `0.4.15` (upstream history) | `updater/history.rs:6` |
| Build stamp format `VODKA-BUILD-ID:` | `history.rs:173`; `main.rs:647`; `build.rs:54-56` |
| Old-launcher recognition by text `launcher-config.json` | `history.rs:196` |
| Version source `CARGO_PKG_VERSION` = `0.7.6` | `updater.rs:75`; `launcher/src-tauri/Cargo.toml:3`; `tauri.conf.json:4` |
| Product name `VODKA` and identifier `app.skuza.vodka` (decides `%APPDATA%`/`%LOCALAPPDATA%` folders, instance locks) | `tauri.conf.json:3-5`; used by `main.rs:656`, `instance.rs:193`; Linux `platform/linux/paths.rs:173`, `platform/linux/legacy_config.rs:112` |
| Package name `larp-launcher` | `Cargo.toml:2` |
| "Releases" and Ko-fi community links | `main.rs:502`, `main.rs:505` (plus Fluxer `main.rs:504`, LarpCity `main.rs:506`) |
| Bug report form `github.com/skuza-oss/vodka/issues/new…` | `diagnostics.rs:17-22`; test `diagnostics/tests.rs:159` |
| Runtime downloads from `skuza-oss/vodka-runtimes` (Frame Warp DLL) | `runtimes.rs:165` |
| Developer legacy folder `F:/UserData/larp-launcher` | `platform/windows/paths.rs:122` |
| Desktop shortcut names `VODKA.lnk`, `VODKA (quick play).lnk`, "Play VODKA" | `platform/windows/shortcut.rs:34-36` |
| Test fixtures with upstream URLs | `updater.rs:1435-1444`, `history.rs:327` |
| UI strings naming the mirror and "by skuza" | `launcher/src/locales/*.ts` |

## How it could be improved
1. **[stability] [maintainability]** Repoint to Overproof: own repo slug, drop or replace the mirror (remove `git.gtahub.st` from `Source` and the host allow-list), new identifier, and restart the rollback floor at Overproof's first paired release. Until then, consider disabling auto-update (`platform/mod.rs:25`) in Overproof builds. Impact high, effort small–medium.
2. **[stability]** Add a signature: sign `SHA256SUMS.txt` (e.g. minisign/ed25519) and embed the public key in the launcher. Impact medium, effort medium.
3. **[stutter]** After an update that changes `shader-replace`, tell the player that the first launch may compile shaders and offer to run shader preparation right away, so the stutter does not happen mid-drive. Impact medium, effort small.
4. **[maintainability]** Derive every product string (exe names, prefixes, User-Agent, stamp) from one constants module so a rename touches one file. Impact medium, effort medium.

## Related
- [[larp-launcher - app shell, locks and command table]]
- [[larp-launcher - single instance and install locks]]
- [[larp-launcher - save import, backup and restore]]
- [[larp-launcher - PC setup checks]]
- [[larp-launcher - diagnostics report]]
