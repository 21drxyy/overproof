---
crate: larp-launcher
files:
  - launcher/src-tauri/src/instance.rs (520 lines)
  - launcher/src-tauri/src/instance/forward.rs (164 lines)
  - launcher/src-tauri/src/instance/lease.rs (110 lines)
  - launcher/src-tauri/src/instance/lease/tests.rs (137 lines)
lines: 931
tags: [audit, audit/larp-launcher, topic/launcher, topic/locking, topic/single-instance]
aliases: [single instance, already running, owner.lock, registration.lock, running.lock, .vodka-install.lock, forward-play.json, restart ticket, --after-update, installation lock, lock_install, lock_runner, lock_setup, probe, Installation, user session lock]
---
# Single launcher instance and installation locks

**In one paragraph:** Several things must never overlap: two launchers for the same Windows user, a game still running while an update replaces `vodka.exe`, or a PC fix rewriting the shader pack while the game reads it. This code uses **file locks** (the operating system marks a file as "held" by a process and frees it automatically if that process dies) to guarantee it. It elects one "owner" launcher per user, forwards a second launch (including the quick-play `--play` request) to that owner, protects the restart after a self-update with a short-lived "ticket", and locks the installation folder while the game runs, an update installs, or a risky fix runs.

## At a glance
| | |
|---|---|
| Job | One launcher per user; forward later launches; exclusive access to an installation |
| Runs on | Start-up (`instance::enter`), Play/update/fix threads |
| Hot path? | No |
| Depends on | `tauri-plugin-single-instance`, [[larp-launcher - platform (Windows)]] (`platform::lease`) |
| Used by | `setup_launcher` (`main.rs:658`), runtime installs (`main.rs:423`), [[larp-launcher - updater]] (`updater.rs:737`, `instance::restart`), [[larp-launcher - process runner]] (`lock_runner`), [[larp-launcher - PC setup checks]] (`lock_setup`, `probe`) |

## How it works

### Where the files are
Per-user coordination folder: `%LOCALAPPDATA%\app.skuza.vodka\instance` (`instance.rs:193`; the name comes from the Tauri identifier). It contains `registration.lock`, `owner.lock`, `running.lock`, `restart` and `forward-play.json`. Per-installation: `.vodka-install.lock` in the runtime folder and in the launcher folder (`lease.rs:18`). Lock files are never deleted (another process may have them open, `lease.rs:54`).

### Electing the owner (`register`, `instance.rs:127-188`)
1. If a fresh `restart` ticket exists (younger than **30 s**) and this is not the restarted launcher, refuse: "VODKA is restarting after an update. Try again in a moment." (`instance.rs:135-137`, `113-125`).
2. Take `registration.lock`, waiting up to 30 s in 25 ms steps (`wait_for`, `instance.rs:97-111`) — serialises simultaneous starts.
3. Check the ticket matches (a restart must present the same ticket; stale/future tickets are ignored) (`instance.rs:140-152`).
4. Try `owner.lock`: success = owner. A restarting launcher *waits* for it (the old process still holds it until it exits) (`instance.rs:153-168`).
5. An owner also briefly takes `running.lock`, proving no orphaned game from a crashed launcher is still running (`instance.rs:171-173`); if one is, it fails with the "already in use" message.
6. Register the single-instance plugin. A non-owner forwards its arguments to the owner and exits inside the plugin; if forwarding fails it returns and gets "VODKA is already running. Open its existing window to continue." (`instance.rs:176-180`).
7. A restart removes the ticket (`instance.rs:181-183`).

### Forwarding `--play` safely (`forward.rs`)
The plugin only forwards arguments and working directory. To know that a forwarded `--play` came from the **same installation**, the sender writes `forward-play.json` with its canonical exe path and launcher folder and holds a shared lock on it while forwarding (`Identity::publish`, `forward.rs:36-42`). The owner accepts only if the file is still locked by a live sender and both paths are the same files as its own (`accepts`, `forward.rs:44-62`). It never rebuilds an exe path from `argv[0]`.

### Restart after update (`reserve`/`restart`, `instance.rs:223-250`)
Under `registration.lock`, write a ticket `<pid>-<nanoseconds>` to `restart`, then spawn the new launcher with `--after-update=<ticket>`. If the spawn fails, delete the ticket.

### Installation locks (`lease.rs`)
- `acquire` (`lease.rs:30-52`): open the lock file read-write (fall back to read-only for read-only installs; network shares may need write access), then `try_lock`; busy → **"This VODKA installation is already in use. Close the other game or wait for the update to finish."**
- `lock_install_pair` / `lock_roots` (`lease.rs:71-85`): lock the runtime folder and, if different, the launcher folder.
- `Installation::for_runner` adds the per-user `running.lock` (`lease.rs:88-91`); `lock_runner` (`instance.rs:52-54`) is what Play uses.
- `Installation::spawn` (`lease.rs:93-102`) starts the child through the platform adapter; on Linux a monitor process can keep the locks alive if the launcher crashes. On Windows no monitor is returned (**(unsure)** — inferred from the comment "Only the Linux monitor needs a channel", `lease.rs:66-67`), so the locks are released when the launcher drops them; `reaped` (`lease.rs:104-109`) re-enables release after the child exits.
- `lock_setup` (`instance.rs:64-86`): the fixes `nvprofile`, `gpupref`, `shaders` lock the selected runtime folder and, for `shaders`, the folder holding an external `shader-replace` pack.
- `probe` (`instance.rs:59-62`): the automatic NVIDIA driver check runs only if the install lock is free; otherwise it is skipped (never queued).

## File by file
- **`instance.rs`** — `Held` lock wrapper that unlocks explicitly on drop (`instance.rs:19-41`), election, tickets, `enter`, `restart`, `lock_setup`, `probe`; tests: probe skipping a busy install, fixes refusing during replacement, orphaned session blocking election, Linux fork safety, shared installs across users, read-only shared lock file across processes, stale/future tickets, 6 simultaneous starts electing one owner, separate processes, restart priority (`instance.rs:252-520`).
- **`instance/forward.rs`** — sender identity payload; tests that only a live payload for the same exe and root is accepted, and (Linux) that a `PATH` lookup resolves the correct binary.
- **`instance/lease.rs`** — install/session lock acquisition and the `Installation` guard.
- **`instance/lease/tests.rs`** — read-only lock fallback; a child that survives a killed supervisor still blocks Play, update and a new owner until it exits.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `Held` | `instance.rs:24` | Lock file that unlocks on drop |
| `Owner` | `instance.rs:43` | The elected owner's lock and folder |
| `register`, `enter` | `instance.rs:127`, `190` | Election |
| `reserve`, `restart` | `instance.rs:223`, `242` | Restart ticket |
| `lock_runner`, `lock_setup`, `probe` | `instance.rs:52-86` | Users of install locks |
| `Identity` | `forward.rs:16` | Forwarded `--play` sender |
| `lock_install`, `lock_install_pair`, `Installation` | `lease.rs:55-110` | Installation exclusivity |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `TIMEOUT` | 30 s | Max wait for registration/owner lock; ticket lifetime | `instance.rs:17` |
| Poll interval | 25 ms | Lock retry | `instance.rs:103` |
| `--after-update=` | — | Restart ticket argument | `instance.rs:15` |
| `VODKA_TEST_*` | unset | Test-only child-process roles | `instance.rs:374`, `461`; `lease/tests.rs:49-50` |

## Log messages
None to `launcher.log`. User-visible: "VODKA is restarting after an update. Try again in a moment.", "VODKA did not finish starting or restarting. Try again.", "VODKA is already running. Open its existing window to continue.", "This VODKA installation is already in use…", "Cannot open the installation lock at …", "Cannot lock the VODKA installation. Network shares may require write access to the lock file.", "Relaunching <path>".

## Performance
No runtime cost; at most a 30 s wait at start-up in rare races.

## Risks, bugs and oddities
1. **Identity-based folder.** Because the instance folder is derived from `app.skuza.vodka`, an Overproof build that keeps this identifier will refuse to run alongside upstream VODKA ("already running") and will forward to it. Confidence high.
2. **An orphaned game blocks the launcher.** If the game outlives a crashed launcher, the next launcher refuses to start until the game exits (correct, but the message only says "already in use"). Low.
3. **Clock jumps.** Tickets use file modification time; a clock change can expire a ticket early, handled by the "delayed" path (`instance.rs:141-149`). Low.

## How it could be improved
1. **[stability] [maintainability]** Give Overproof its own identifier so its locks and settings are separate from VODKA's. Impact high for the fork, effort small.
2. **[stability]** When election fails because of `running.lock`, say "A previous game session is still running (vodka.exe). Close it in Task Manager." Impact low, effort small.

## Related
- [[larp-launcher - app shell, locks and command table]]
- [[larp-launcher - first run, quick play, window and shortcut]]
- [[larp-launcher - updater]]
- [[larp-launcher - process runner]]
- [[larp-launcher - platform (Windows)]]
