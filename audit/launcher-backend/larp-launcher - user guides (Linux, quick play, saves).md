---
crate: larp-launcher
files:
  - launcher/src-tauri/LINUX.md (14 lines)
  - launcher/src-tauri/QUICK-PLAY.md (13 lines)
  - launcher/src-tauri/SAVES.md (46 lines)
lines: 73
tags: [audit, audit/launcher-backend, topic/docs, topic/linux, topic/saves, topic/install-locks]
aliases: [LINUX.md, QUICK-PLAY.md, SAVES.md, launcher guides, quick play guide, desktop shortcut --play, .vodka-install.lock, save backups guide, saves-backup-v1, Linux regression checklist, read-only installation, NFS locks]
---
# Launcher guides: Linux checklist, quick play and install locks, save backups

**In one paragraph:** Three short Markdown guides sit next to the launcher's Rust backend. They are not code; they state the rules the backend is meant to follow. `LINUX.md` is a checklist for developers testing the Linux build (which runs the Windows game runtime through Proton or Wine). `QUICK-PLAY.md` explains the desktop shortcut (`--play`) and the lock files that stop two launchers, or two users, from changing the same installation at once. `SAVES.md` explains where saves and their automatic backups live, how many backups are kept, and how import and restore swap folders safely. They are useful as a plain-language summary of behaviour that the code notes linked below describe line by line.

## At a glance
| | |
|---|---|
| Job | Documentation for developers and advanced users |
| Runs on | Not code; nothing runs |
| Hot path? | No |
| Depends on | Describes [[larp-launcher - platform layer (Linux)]], [[larp-launcher - first run, quick play, window and shortcut]], [[larp-launcher - single instance and install locks]], [[larp-launcher - save import, backup and restore]] |
| Used by | Developers; `LINUX.md` points to [[linux - Proton and Wine launcher scripts and packaging]] |

## How it works

### `LINUX.md`: the Linux regression checklist
- One launcher (Tauri) ships for Windows and Linux. On Linux the native `vodka-launcher` starts the Windows runtime through **Proton** or **Wine** (programs that run Windows software on Linux); setup details are in `linux/README.md` (`LINUX.md:3`).
- Names the integration base (commit `919fd69`) and a reviewed upstream pull request (`LINUX.md:5`).
- The checklist (`LINUX.md:7-14`) says what must keep working after any change:
  - **Settings import:** import only on acceptance; keep unknown or malformed original JSON; fresh defaults are **Series S console, Full mode, frame generation off**; keep exact fractional scale strings (`LINUX.md:9`).
  - **Paths:** separate game, save, cache, FSR, Proton and Wine tool paths and separate Wine **prefixes** (a prefix is a fake Windows folder tree); blank means automatic; reject paths that alias or overlap; accept the game file, its folder, or a parent containing `game/` (`LINUX.md:10`).
  - **Checks:** "Check setup" runs `setup --check` then `run --print-env` with the same environment as Play, writes nothing; installing the shader compiler needs separate SDK consent; downloads are checked against two digests and never overwrite (`LINUX.md:11`).
  - **Running:** literal arguments, same shell for `umu` (a Proton launcher) and Wine; keep manual overrides, DLL overrides, working folder, both output streams and the exit code (`LINUX.md:12`).
  - **Shader preparation reports** must tell apart missing, invalid, zero, all skipped and partial results, failures, cache errors, unsupported mesh shaders and deferred Fast pipelines; legacy translation is never a silent stand-in for Balanced (`LINUX.md:13`).
  - **Operations:** one operation owns the install until cancelled; private logs stay separate from redacted reports; check log copying, close confirmation, prompts, path pickers and manual update guidance (`LINUX.md:14`).

### `QUICK-PLAY.md`: the desktop shortcut and installation locks
- The desktop shortcut runs **this installation's** launcher with `--play`, using the saved settings and the same pre-launch checks and runner as the Play button (`QUICK-PLAY.md:3`).
- If a launcher is already open, the request is passed to it. The sender includes its real executable path and installation folder, and the running launcher only accepts Play from a live sender with a matching identity. A different installation that is open must be closed first (`QUICK-PLAY.md:3`).
- **Locks:** Play, shader preparation and NVIDIA driver profile changes hold an exclusive lock on the runtime folder (and the launcher folder if separate). Installing runtimes locks the runtime folder. Updates hold both locks until restart or rollback. A second user can open the launcher but must wait (`QUICK-PLAY.md:5`).
- Each folder has a permanent `.vodka-install.lock` file. On Windows the lock handles are passed to the game process so they live as long as it does. On Linux they are passed to a separate **monitor** process; the runner's process group is registered with it through a pipe, and if the launcher crashes the monitor keeps the locks until that group is empty. A detached Wine server cannot hold the locks. A runner that moves the game into another process group is not yet verified on hardware (`QUICK-PLAY.md:7`). **Do not delete lock files** while another session uses them (`QUICK-PLAY.md:7`).
- Automatic NVIDIA profile checks skip a busy installation; explicit profile changes and shader cleanup report "in use". A shader folder override pointing at another installation protects that installation during cleanup (`QUICK-PLAY.md:9`).
- **Read-only installs:** create an empty readable `.vodka-install.lock` in each folder before making it read-only; the launcher tries read-write then read-only locking (`QUICK-PLAY.md:11`).
- **Linux NFS (network drives):** exclusive locks may need write access; give every user read-write on the lock file and use a mount with cross-machine locking. If locking fails, the launcher refuses the operation (`QUICK-PLAY.md:13`).

### `SAVES.md`: save backups and safe swaps
- Live saves are in `<data>/7952987A/saves` (`7952987A` is the title's ID folder). Storage, settings and the shader cache next to it are left alone. Changing the data folder changes which backups are shown (`SAVES.md:3-5`).
- **Backups:** new ones are `<data>/7952987A/saves-backup-v1-<Unix nanoseconds>/` containing `saves/` (the whole previous tree) and `backup.json` (folder ID, reason, number of readable story slots). Older `saves-backup-<nanoseconds>/` folders hold the tree directly; both can be restored (`SAVES.md:9-13`).
- **Retention:** after a successful backup, keep the 10 newest managed backups **and** everything under 24 hours old, so there can be more than 10. Old-format folders and folders with a missing or bad record are never cleaned. Just viewing the list never cleans (`SAVES.md:15-18`).
- Manual backups and updates copy into a temporary folder on the same drive first. Updates take a snapshot after the package is verified and before files are installed; a backup error stops the update. No live saves means no backup needed (`SAVES.md:20-23`).
- **Import and restore:** the replacement is staged and validated first, then the live folder is moved into a backup and the staged folder renamed into place. If that fails the backup is moved back; if that also fails the error names where the copy is. Each rename is atomic, but a **power loss between renames can leave no live save folder**; the fix is to open Saves and restore the latest backup before playing (`SAVES.md:25-31`).
- **For UI code:** use the typed functions in `launcher/src/api/saves.ts`; dates are Unix seconds; treat labels, paths and reasons as plain text; pass the preview unchanged to `importSaves`, which re-compares inventories before swapping. A slot is identified by profile, title and container name. Import keeps other live story slots and takes non-story data from the source; restore replaces everything. Keep the returned backup ID for undo (null means there was nothing to back up). The old `import_saves` command still replaces the whole tree; the Saves page and first-run import use `import_save_slots` (`SAVES.md:35-46`).

## File by file
- **`launcher/src-tauri/LINUX.md`** (14 lines): points to the Linux setup guide and lists the Linux regression checklist (settings import, paths and prefixes, setup checks, running, shader preparation reporting, operation ownership and logs).
- **`launcher/src-tauri/QUICK-PLAY.md`** (13 lines): the `--play` desktop shortcut, single-instance hand-off, installation and session locks on Windows and Linux, read-only and NFS installs.
- **`launcher/src-tauri/SAVES.md`** (46 lines): save and backup folder layout, retention rule, update snapshots, staged import/restore with rollback, and how the UI should call the save API.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `--play` | `QUICK-PLAY.md:3` | Shortcut flag: start Play with saved settings |
| `.vodka-install.lock` | `QUICK-PLAY.md:7` | Per-folder lock file coordinating launchers and users |
| `saves-backup-v1-<ns>/backup.json` | `SAVES.md:9-11` | Managed backup layout and its record |
| `importSaves` / `import_save_slots` | `SAVES.md:37`, `:45-46` | Slot-aware import used by the Saves page and first run |
| `import_saves` | `SAVES.md:44` | Older whole-tree import kept for existing callers |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `WINEPREFIX` (inherited) | from the environment | Must be scoped to the original runner only | `LINUX.md:10` |
| Backup retention | 10 newest + all under 24 h | Which managed backups survive cleanup | `SAVES.md:15-16` |
| Fresh Linux defaults | Series S, Full, frame generation off | Settings when nothing is imported | `LINUX.md:9` |

No other settings; the guides describe behaviour that lives in the code notes.

## Log messages
None (documentation only).

## Performance
None directly. Two points matter for the owner: the 10-plus-24-hours backup rule means each update can add a full copy of the save tree on disk (small for saves, but it is on the same SATA SSD), and the install locks mean shader preparation and Play cannot overlap, so a long shader preparation blocks launching.

## Risks, bugs and oddities
1. **Power loss mid-swap can leave no live save folder** (`SAVES.md:29-31`); the guide's fix is manual. Confidence high (stated by the guide).
2. **Branding:** the lock file is still `.vodka-install.lock` and the binary `vodka-launcher` (`QUICK-PLAY.md:7`, `LINUX.md:3`); Overproof renaming them would break coordination with older installs unless both names are honoured. Confidence high.
3. `LINUX.md` links upstream VODKA (`LINUX.md:5`) and is a developer checklist, not a user guide. Confidence high.
4. Linux runners that move the game into another process group are unverified (`QUICK-PLAY.md:7`), so locks could be released while the game still runs. Confidence medium.
5. The guides were not cross-checked line by line against code here; see the linked code notes for what is actually implemented **(unsure where they differ)**.

## How it could be improved
1. **Detect a missing live save folder at launch** when backups exist and offer a one-click restore, instead of relying on the user to read `SAVES.md`. **[stability]** Impact medium, effort small.
2. **Let users tune backup retention** (count and age) in settings, since every update snapshot costs SSD space. **[low-end]** Impact low, effort small.
3. **Rewrite the guides for Overproof** (names, links, the Windows-only owner) and move `LINUX.md`'s checklist into a test plan. **[maintainability]** Impact low, effort small.

## Related
- [[larp-launcher - first run, quick play, window and shortcut]]
- [[larp-launcher - single instance and install locks]]
- [[larp-launcher - save import, backup and restore]]
- [[larp-launcher - platform layer (Linux)]]
- [[larp-launcher - platform layer (Windows)]]
- [[larp-launcher - updater]]
- [[larp-launcher - launch (game command line and environment)]]
- [[larp-launcher - process runner (game process, log capture, shader preparation progress)]]
- [[larp-launcher - config and settings.ini]]
- [[larp-launcher - PC setup checks and fixes (System tab)]]
- [[linux - Proton and Wine launcher scripts and packaging]]
