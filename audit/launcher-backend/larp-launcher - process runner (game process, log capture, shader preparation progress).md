---
crate: larp-launcher
files:
  - launcher/src-tauri/src/process/runner.rs (513 lines)
  - launcher/src-tauri/src/process/output.rs (74 lines)
  - launcher/src-tauri/src/process/preparation.rs (186 lines)
  - launcher/src-tauri/src/process/tests_preparation.rs (235 lines)
lines: 1008
tags: [audit, audit/larp-launcher, topic/launch, topic/logging, topic/shader-preparation, topic/launcher]
aliases: [Runner, Runner::start, Runner::run, execute, Stop button, Game stopped, Operation canceled, launcher.log, process-status event, process-log event, read_lines, Output, Preparation, prepare shaders progress, PROGRESS line, prepared shaders summary, Shader preparation incomplete, compatibility mode, translate fallback, auto minimize, warn_foreign_shaders, Starting Play, Game running, NVIDIA shader profile UAC]
---
# Process runner: starting the game, reading its log, and reporting the result

**In one paragraph:** This is the part of the launcher that actually starts `vodka.exe`, keeps exactly one operation running at a time, reads everything the game prints (its log), writes it to `launcher.log`, streams it to the launcher window, shows Prepare Shaders progress, handles the **Stop** button, and finally turns the exit into one status message (for example "Play finished", "Shader preparation incomplete", or a crash explanation from [[larp-launcher - crash diagnosis (exit codes, crash card, startup errors)]]).

## At a glance
| | |
|---|---|
| Job | Run one child process, capture its output, report progress and the outcome |
| Runs on | `Runner::start` on the calling Tauri command thread; then one worker thread per operation, plus two reader threads (stdout and stderr) per child |
| Hot path? | Not for the GPU. It runs during the whole game session: a 60 ms polling loop plus per-line work for every log line the game prints |
| Depends on | [[larp-launcher - launch (game command line and environment)]] (`planned`, `configure_for_vendor`), [[larp-launcher - crash diagnosis (exit codes, crash card, startup errors)]] (`Diagnostics`, `diagnose_exit`), [[larp-launcher - platform layer (Windows)]] (`RunningChild`, `ensure_nvprofile`, `run_nvprofile_elevated`), [[larp-launcher - PC setup checks and fixes (System tab)]] (`audit_shader_replace`, `repair_bundled_promoted_sidecars`), `instance.rs` (install lock), `diagnostics.rs` (`History`, `LogEvent`), `settings.rs` |
| Used by | the Play / Prepare Shaders / Profile / Stop IPC commands (in `lib.rs`, not part of this note) |

## How it works

### 1. One operation at a time
`Runner` (`launcher/src-tauri/src/process.rs:92-96`) holds `Arc<Mutex<Active>>` with the running `kind` and a `cancelled` flag.
- `reserve` refuses with "An operation is already running" if something is active (`runner.rs:80-88`) and returns an `Operation` guard.
- Dropping the guard clears the slot (`runner.rs:64-68`). `Operation::finish` emits the final status **before** the slot is released, so the UI never sees "idle" before the last event (`runner.rs:54-62`, tested at `runner.rs:491-513`).
- `stop` only sets `cancelled = true` (`runner.rs:99-105`); the worker loop notices it on its next 60 ms tick and kills the child.
- A Stop pressed during setup aborts at the next `check_cancelled` with the `Cancelled` error ("Operation canceled", `runner.rs:70-93`). A cancelled reservation does not leak into the next one (test `runner.rs:477-489`).

### 2. `Runner::start` (setup, on the caller's thread)
`runner.rs:107-248`, in order:
1. reserve the slot, `config.validate()`, `platform::ready` (Linux: no pending settings import),
2. `LaunchContext::new` (platform-specific, see platform notes),
3. `runtime_dir` = folder of `vodka.exe`; `launcher_path`; `instance::lock_runner` (an install lock so updates/fixes cannot touch files while the game runs),
4. `hardware::detect()` → vendor ID → `configure_for_vendor` (non-NVIDIA turns off MFG-Unlocker, DLSS INT8, DLSS preset for this launch),
5. `planned(..., translate = false)` builds the command (this is where default `bindings.ini`, the cache `shaders` folder and `RTX40MFG-UI.ini` may be written),
6. for **Play**: saves the pending settings-page changes to `<data>/7952987A/settings.ini` (`runner.rs:128-131`; Linux removes keys you pinned in launcher overrides first),
7. opens `<launcher base>/logs/launcher.log` for appending (`runner.rs:132-137`),
8. emits "Starting Play" (`process-status`) and spawns the worker thread.

### 3. The worker thread
`runner.rs:147-246`:
- writes a header line `Play • C:\...\vodka.exe` into the log,
- calls `run` (below),
- if Play and **auto minimize** is on (default on, `config.rs:141`), restores and focuses the launcher window afterwards,
- decides the final message (section 6), writes it to the log and emits the final `process-status`.

### 4. `run`: things done just before starting the child
`runner.rs:250-318`:
- **TrueKeys** switch (`LARP_MOUSE_RAW_THREAD=0`, see the launch note).
- **Play**: note if the saved key-bindings file is missing; `repair_bundled_promoted_sidecars` (restores up to 16 shader declaration files an older updater skipped, only for the paired build); `warn_foreign_shaders`; on NVIDIA, `ensure_nvprofile` runs `vodka.exe nvprofile` and, if it exits 2, asks for one UAC prompt to raise the driver's shader heap (see [[larp-launcher - platform layer (Windows)]]).
- **Prepare Shaders**: sidecar repair + foreign-shader warning.
- `execute` the command.
- **Profile** exit code 2 (needs admin): shows "Applying NVIDIA shader profile (UAC prompt)…", runs it elevated, then re-runs the non-elevated probe to report the final state (`runner.rs:296-305`).
- **Translate fallback** (`should_translate`, `runner.rs:320-337`): if Prepare Shaders failed and the output said the core does not know `prepare-shaders` / `--prepare-mode` (`plan.rs:31-38`), it re-runs with `translate` ("compatibility mode"). Balanced never falls back: error "Balanced requires a newer VODKA core. Update or choose Fast or Full." Cancelled runs never fall back (tested `tests_contract.rs:344-381`).

`warn_foreign_shaders` (`runner.rs:6-23`) audits the shader-replace folder and, if other packs' files are mixed in, writes "Warning: found N foreign file(s) in shader-replace (Victory / ReVictory shader pack detected) — foreign shader packs can cause missing pipelines or a black 3D world. Open System → Remove foreign shaders to clean it."

### 5. `execute`: running the child and reading its output
`runner.rs:339-474`:
1. Records the start time (seconds since 1970) and spawns through `RunningChild::spawn`, which goes through the install lock so lock handles are inherited by the child (Windows) or guarded by a monitor process (Linux).
2. PID is kept (Windows) to find this child's record in `crashes.log` later; on Linux it is 0 because the PID is the shell wrapper's (`runner.rs:351-356`).
3. Status: Play → "Game running" (Windows) or "Starting the Linux runner"; with auto-minimize the launcher window is minimized immediately (Windows) or when the first `larp_gpu::`/`larp_loader::` line arrives (Linux) (`runner.rs:360-376`, `406-417`). Profile → "Applying NVIDIA shader profile"; Prepare → "Preparing shaders".
4. Two threads run `read_lines` on stdout and stderr (`output.rs:3-35`): each line is read up to **16 KiB**; a longer line is cut, the rest of it is skipped, and ` [truncated]` is appended (so a runaway line cannot hang or flood the launcher; tested with a 1 MiB line in `tests_preparation.rs:222-235`). Lines go into a bounded channel of 256 (`runner.rs:377`), so a slow launcher applies back-pressure instead of using unbounded memory.
5. The loop (`runner.rs:387-465`) waits up to **60 ms** for a line, then drains up to 255 more, so lines are handled in batches. For each line:
   - lower-cases it once, feeds `Diagnostics::observe` (crash evidence, startup errors, archive failures; Prepare also feeds `Preparation`),
   - on Linux Prepare, also `Preparation::combined` because the wrapper may merge stdout and stderr,
   - remembers if it says the preparation sub-command is unsupported,
   - for Prepare, parses progress (`PROGRESS 4/12` or `programs 59 translated of 60`) into `done/total`, and shows `containers ...`/`programs ...` lines as the status text.
6. `Output::lines` (`output.rs:51-66`) writes each line as `[stdout] text` / `[stderr] text` / `[launcher] text` to `launcher.log`, records the batch into the shared diagnostics history (used by "copy diagnostics"), and emits one `process-log` event with the whole batch to the window.
7. Exit detection: `running.poll(cancelled)` each tick. On Windows, if Stop was pressed and the child is still alive, `child.kill()` (TerminateProcess) is called (`platform/windows/launch.rs:70-75`). On Linux the whole process group gets SIGTERM, then SIGKILL after 0.9 s.
8. After exit, it keeps reading until either both pipes close or 1 second passes with no new lines (`runner.rs:457-461`), so the last error lines (often the important ones) are captured even if a helper process keeps a pipe open.

### 6. The final message (decision order)
`runner.rs:161-241`:
| Condition | Message | Failed? |
|---|---|---|
| Stop pressed (and no other error) | "Game stopped" (Play) / "Operation canceled" | no (cancelled) |
| Linux Prepare with shader cache errors | `Preparation::outcome` text | yes |
| Success after translate fallback | "Shader translation finished in compatibility mode" | no |
| Linux Prepare success | `Preparation::outcome` text | per outcome |
| Success but preparation incomplete, or exit 1 with cache errors | "Shader preparation incomplete" | yes |
| Success | "Play finished" / "Prepare Shaders finished" / "NVIDIA Shader Profile finished" | no |
| Profile exit 3 | "NVIDIA shader profile needs no changes" | no |
| Profile exit 2 | "NVIDIA shader profile requires administrator rights" | yes |
| Any other exit | message from `diagnose_exit` (+ `startupError` + `crash` card); a recent archive-read failure replaces the message with its hint and keeps the original in the log | yes |
| Setup/spawn error | the full error chain | yes |

### 7. Shader preparation bookkeeping (`preparation.rs`)
- `progress` (`preparation.rs:3-19`) understands `PROGRESS done/total` and `programs N translated of T`; never returns a total of 0; clamps done to total.
- `Preparation::summary` (`preparation.rs:47-64`) parses the final stdout line `prepared P/T shaders (C cached, N newly translated, X pipelines, S skipped)` and only accepts it if `P + S == T`; the special form `prepared 0/0 shaders (no shader containers found)` is accepted.
- `observe` (`preparation.rs:66-98`) also reads stderr lines `Shader preparation: N shader cache errors.`, `... N mesh pipeline checks unsupported on this device.`, `... N pipeline checks failed...`. Counts with a leading `0`, `+`, `?` or extra text are ignored (`tests_preparation.rs:97-105`). Evidence must come from the right stream of the same child (`tests_preparation.rs:57-114`).
- `incomplete()` (`preparation.rs:100-104`) is true when there were cache errors, when no shader was prepared at all, or when zero pipelines were confirmed **and** some checks failed or mesh checks are unsupported.
- `outcome(mode)` (`preparation.rs:126-185`, used on Linux) gives, in priority: "N shader cache errors. Check free space and write access." → "N pipeline checks failed. See log." → "Invalid preparation summary. Check the log." → "No preparation summary received. Check the log." → "No shaders found. Check the game folder." → "No shaders translated. Check the log." → "X translated, Y skipped. Pipelines will compile during play." (Fast) / "... See log." → "Translation complete. Pipelines will compile during play." (Fast) → "Translation complete. N pipelines validated. M mesh pipeline checks unsupported on this device." → "No pipelines confirmed. Check the log." → "N shaders prepared. M pipelines validated."

## File by file
- **`process/runner.rs`** – `warn_foreign_shaders`, `RunReport`, the `Operation` guard, `Runner::{reserve, check_cancelled, busy, stop, start, run, should_translate, execute}`, and two unit tests on the reservation/finish ordering.
- **`process/output.rs`** – `read_lines` (bounded line reader) and `Output` (status message, log writer, history recorder, UI events).
- **`process/preparation.rs`** – progress parsing and the `Preparation` record with `incomplete` and `outcome`.
- **`process/tests_preparation.rs`** – prepare flags and "unsupported" detection, empty preparations, zero-pipeline rules, cache-error detection, both progress formats, merged-stream parsing and message priority, and the oversized-line reader under back-pressure.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `Runner::start` | `runner.rs:107` | validate, plan, save settings, open log, spawn worker |
| `Runner::run` | `runner.rs:250` | pre-launch fixes, execute, Profile elevation, translate fallback |
| `Runner::execute` | `runner.rs:339` | spawn, read output, poll, build `RunReport` |
| `Runner::stop` | `runner.rs:99` | sets the cancel flag |
| `RunReport` | `runner.rs:25` | exit status, PID, start time, diagnostics |
| `read_lines` | `output.rs:3` | 16 KiB-bounded line reader |
| `Output::lines` / `note` / `message` | `output.rs:51`, `68`, `46` | log + history + `process-log`; status text + `process-status` |
| `progress` | `preparation.rs:3` | progress-line parser |
| `Preparation` | `preparation.rs:26` | final summary + stderr counters |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `auto_minimize` (launch option) | on | minimize the launcher while playing, restore after | `runner.rs:154-160`, `294`, `366-371`, `414-416` |
| `prepare_mode` | `full` | chooses flags and the outcome wording | `runner.rs:182`, `306` |
| poll interval | 60 ms | how often the loop wakes | `runner.rs:389`, `463` |
| channel size | 256 lines | back-pressure on the readers | `runner.rs:377` |
| max line | 16 KiB | longer lines truncated | `output.rs:8` |
| exit drain | 1 s of silence | how long to wait for late lines | `runner.rs:458` |
| `LARP_WARP` | unset | re-read when planning fallbacks | `plan.rs:67` |

## Log messages
All go to `<launcher base>/logs/launcher.log`, prefixed `[launcher]`, `[stdout]` or `[stderr]`.
- `Play • <path to vodka.exe>` – start of a run.
- `Saved key bindings file <path> is missing. Using default bindings location.`
- `Warning: found N foreign file(s) in shader-replace ...` – other shader packs mixed in.
- `NVIDIA driver shader heap profile needs one-time administrator approval.` / `... applied.` / `Skipped NVIDIA driver shader heap profile (elevation canceled or failed); continuing launch.` (from `platform/windows/profile.rs`).
- `This runtime uses translate. Compatibility mode may leave the gameplay cache unchanged.` – old core, fallback used.
- `Reading process output: <error>` – a pipe read failed.
- Final lines: `Game stopped`, `Operation canceled`, `Play finished`, `Prepare Shaders finished`, `Shader preparation incomplete`, `Shader translation finished in compatibility mode`, `NVIDIA shader profile needs no changes`, `NVIDIA shader profile requires administrator rights`, or a crash message.

## Performance
- **During play the launcher is not idle.** Per batch it locks a mutex and calls `try_wait` every 60 ms (cheap). Per log line it allocates a lower-case copy, runs a dozen `starts_with/contains` checks (stderr only), does an **unbuffered** `writeln!` to `launcher.log` (one write system call per line, `output.rs:52-54`), records into the history under a mutex, and sends the batch as JSON to the webview (`output.rs:65`), which then has to render it.
- With `LARP_LOG=info` and a chatty game this costs a little CPU on the Ryzen 5 5600G while the game is GPU-limited, so it mostly does not cost frames; it can cost a few percent CPU in CPU-heavy scenes (driving) **(unsure, not measured)**. Auto-minimize helps the webview but events are still emitted.
- `launcher.log` is opened in append mode and never rotated (`runner.rs:134-137`), so it grows forever.
- Reader threads hold at most 256 queued lines × 16 KiB = 4 MiB worst case.

## Risks, bugs and oddities
1. **Stop can hide a crash.** If you press Stop after the game already crashed (or while it is crashing), `cancelled` is true and the result is `Ok(report)`, so the message becomes "Game stopped" and the crash card is skipped (`runner.rs:161-171`). Confidence medium.
2. **Windows Stop kills only `vodka.exe`** (`platform/windows/launch.rs:71-73`, TerminateProcess). Any helper process it started is not killed **(unsure whether there are any)**. Confidence low.
3. **Unbuffered log writes** per line (`output.rs:52-54`). Confidence high, impact low.
4. **No log rotation** for `launcher.log`. Confidence high.
5. **Reader threads can outlive the operation** when a pipe stays open after exit; the loop stops after 1 s but the threads keep blocking until the pipe closes (`runner.rs:379-380`, `457-461`). Harmless leak. Confidence medium.
6. `Runner::start` does real work (file writes, settings save, DXGI enumeration, Linux preflight scripts) before the worker thread exists; if the IPC command calling it is not on a blocking thread, the window may freeze briefly **(unsure: the caller is in `lib.rs`)**.
7. Prepare progress for Windows Full/Fast relies on the core's `PROGRESS` lines; Windows does not use `Preparation::outcome` (only Linux), so a Windows run with exit 0, nonzero pipelines and "pipeline checks failed" ends as "Prepare Shaders finished" unless `incomplete()` triggers. Confidence medium.

## How it could be improved
1. **Buffer the log and throttle UI events while minimized** **[low-end]** – wrap `launcher.log` in a `BufWriter` flushed per batch, and when the window is minimized keep only a ring buffer instead of emitting every batch. Impact low-medium on a 6-core CPU, effort small.
2. **Rotate `launcher.log`** (keep the last 2-3 sessions) **[maintainability]**. Impact low, effort small.
3. **Report the crash even after Stop** if the exit code is a crash code and Stop came after the exit **[stability]** (`runner.rs:161-164`). Impact medium for bug reports, effort small.
4. **Kill the whole Windows process tree on Stop** using a Job Object **[stability]**. Impact low, effort medium.
5. **Show pipeline counts on Windows too** – reuse `Preparation::outcome` for Windows so the owner sees "N pipelines validated / M skipped" after Prepare Shaders, which tells whether play will stutter on first sight of effects **[stutter]**. Impact medium, effort small.
6. **Session summary line** – on exit, write the session length and peak stats the game reports (if any) into `launcher.log` **[maintainability]**. Impact low, effort small.

## Related
- [[larp-launcher - launch (game command line and environment)]]
- [[larp-launcher - crash diagnosis (exit codes, crash card, startup errors)]]
- [[larp-launcher - platform layer (Windows)]]
- [[larp-launcher - platform layer (Linux)]]
- [[larp-launcher - PC setup checks and fixes (System tab)]]
