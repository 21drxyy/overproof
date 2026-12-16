---
crate: larp-hle
files:
  - crates/larp-hle/src/modules/kernel.rs (771 lines)
  - crates/larp-hle/src/modules/lifecycle.rs (408 lines)
  - crates/larp-hle/src/modules/waits.rs (52 lines)
  - crates/larp-hle/src/modules/mod.rs (62 lines)
lines: 1293
tags: [audit, audit/larp-hle, topic/kernel, topic/lifecycle, topic/shutdown, topic/window]
aliases: [GetModuleHandle, LoadLibrary, GetProcAddress, OutputDebugString, title log, exit, abort, crash filter, game language, LARP_GAME_LANGUAGE, suspend routines, window close, Alt+F4, Alt key freeze, window fit, relaunch, LARP_RELAUNCHED_FROM, Sleep hook, frame waits, HLE module list]
---
# Kernel overrides, title life cycle, the Sleep hook and the module list

**In one paragraph:** These four small files handle "Windows functions that mean something different on a console". `kernel.rs` makes module lookups return the game instead of Overproof, routes game debug output into the log, logs exits and crashes, saves the pipeline cache on exit, and can override the game language. `lifecycle.rs` makes closing the window behave like the console quitting a game (suspend routines get one second, then the process ends), fits oversized windows to the screen and blocks the Alt-key menu that would freeze the game. `waits.rs` hooks `Sleep` so the GPU side knows where the game waits. `mod.rs` lists every module.

## At a glance
| | |
|---|---|
| Job | Module/DLL lookups, debug output, exit/crash logging, language override, suspend-on-close, window procedure, `Sleep` tracking, module registry |
| Runs on | Game threads; the window thread; two short-lived shutdown threads |
| Hot path? | `Sleep` (every game sleep); the window procedure (every message) |
| Depends on | `runtime`, `registry`, `larp_loader`, `larp_gpu` (`closes_game_window`, `alt_enter`, `window_input`, `framewaits`, `pipeline`), `xgamesave`, `gameinput`, `apu::workers` |
| Used by | The game; `d3d12x` (`window_gone`) |

## How it works

### `kernel.rs`
- `GetModuleHandleW/A(NULL)` returns the game's image, not Overproof's exe (`kernel.rs:17-30`). Named lookups find game images and Overproof's console pseudo-modules first (`find_module`, `kernel.rs:369`).
- `GetModuleFileNameW/A` return the game's original file path (`kernel.rs:51-98`).
- `LoadLibrary*` (`kernel.rs:105-145`): console DLLs Overproof implements return a pseudo handle; game DLLs are mapped by Overproof's loader (waiting if another thread is mid-load); DLLs allowed by `HostPolicy` load on Windows; **any other host DLL is refused** with log `host DLL: outside the host policy, refused` (once per name, `kernel.rs:413`).
- `GetProcAddress` (`kernel.rs:149`): pseudo-modules by name only (ordinals refused with a warning); for real host DLLs, returns Overproof's override if there is one (`host_override`, `kernel.rs:185`) so the game cannot bypass the network guard or path rewriting.
- `FreeLibrary` never unloads game images or pseudo-modules (`kernel.rs:203`).
- `OutputDebugStringA/W` (`kernel.rs:231-242`): every line goes to the log with target `title` and to the crash record.
- `exit` (`kernel.rs:246`): logs `title: exits` with the code and callers, drains saves, shuts down controllers (releases DualSense triggers), **saves the pipeline cache**, then exits. `TerminateProcess` on itself (`kernel.rs:350`) logs, drains saves and flushes logs (it does not save the pipeline cache).
- `abort`, `terminate`, `_invalid_parameter_noinfo_noreturn` log an error with callers and abort. `report_host_aborts` (`kernel.rs:299`) catches aborts from host DLLs and writes a stack to the crash log.
- `SetUnhandledExceptionFilter` (`kernel.rs:331`): Overproof's crash reporter runs first, then the game's filter.
- `save_pipelines_on_console_close` (`kernel.rs:255`): Ctrl+C / closing the console window flushes saves and the pipeline cache.
- `set_title_args`, `__p___argc`, `__p___argv` (`kernel.rs:436-473`): the game sees its own command line (it checks `argv[1]` for `-skipToIIS`).
- `_register_thread_local_exe_atexit_callback` is swallowed (`kernel.rs:483`) so the host C runtime does not terminate on a second registration.
- **Game language** (`GetUserDefaultLocaleName`, `kernel.rs:541`): with `LARP_GAME_LANGUAGE` set to a tag like `es-MX` (underscores allowed; `auto`, `default`, `system` or empty mean off), the game is told that locale.

### `lifecycle.rs`
- Suspend routines registered by the game are kept (`RegisterAppStateChangeNotification`, `lifecycle.rs:36`).
- `CreateWindowExW/A` (`lifecycle.rs:62-111`): a top-level window bigger than the work area (the game asks 3840x2160) is shrunk proportionally and centred (`fit`, `fit_into`, `lifecycle.rs:118-149`); then Overproof's window procedure is put in front (`hook`, `lifecycle.rs:152`).
- `window_proc` (`lifecycle.rs:165`):
  - a close (X button, Alt+F4, End task) starts `end_title("window closed")` instead of letting the game destroy its window under the swap chain;
  - `WM_SYSCOMMAND/SC_KEYMENU` (Alt or F10) is swallowed: otherwise Windows enters a modal menu loop on the game's thread, the game freezes and aborts about 30 s later;
  - Alt+Enter toggles borderless fullscreen (`larp_gpu::alt_enter`);
  - mouse/keyboard go to `larp_gpu::window_input`;
  - everything else goes to the game's procedure.
- `end_title` (`lifecycle.rs:226`): once only. One thread runs every suspend routine (bound like a game thread), another waits **1 second** (`SUSPEND_DEADLINE`, `lifecycle.rs:32`); whichever finishes first drains saves, runs the follow-up, then `end` (`lifecycle.rs:320`): stop controller effects, **save the pipeline cache**, flush logs, `TerminateProcess`.
- `relaunch` / `wait_for_previous` (`lifecycle.rs:270-318`): a new Overproof process receives an inherited handle of the old one in `LARP_RELAUNCHED_FROM` and waits up to 30 s for it to exit.

### `waits.rs`
`Sleep` is a naked function that grabs the caller's return address and calls `sleep_from` (`waits.rs:12-40`). The address, relative to the game image, is passed to `larp_gpu::framewaits::title_sleep`, which tells apart "render thread waiting at end of frame" from "a pool ran out" sleeps. When `apu::workers::timing_enabled()`, a timed variant is installed instead (`waits.rs:44-46`).

### `mod.rs`
Declares all 29 modules and `all()` (`mod.rs:42`), the list registered as import handlers: kernel, xgameruntime, gameinput, d3d12x, audio, dsp, xg, apu, media, dstorage, files, lifecycle, net, placement, waits, xmem, xsystem. Order matters where several modules serve the same DLL name (for example `kernel32.dll`). **(unsure which wins on a duplicate export; decided in `registry`)**

## File by file
- `kernel.rs`: module/library functions, debug output, exit/abort/crash logging, argv, locale override; tests for log line splitting and locale parsing.
- `lifecycle.rs`: suspend routines, window creation and procedure, close-as-suspend, relaunch; one test (in a child process) that a lost window suspends exactly once and respects the 1-second deadline.
- `waits.rs`: the `Sleep` hook; no tests.
- `mod.rs`: module declarations and registration list; no tests.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `find_module`, `refuse` | `kernel.rs:369`, `413` | DLL resolution policy |
| `GetProcAddress`, `host_override` | `kernel.rs:149`, `185` | Keeps overrides in force |
| `exit`, `TerminateProcess`, `abort` | `kernel.rs:246-358` | Exit logging and cache saves |
| `report_host_aborts`, `SetUnhandledExceptionFilter` | `kernel.rs:299`, `331` | Crash reporting |
| `GetUserDefaultLocaleName`, `parse_game_language` | `kernel.rs:490-553` | Language override |
| `fit`, `hook`, `window_proc` | `lifecycle.rs:118-208` | Window handling |
| `end_title`, `end`, `window_gone` | `lifecycle.rs:214-328` | Suspend then end |
| `relaunch`, `wait_for_previous` | `lifecycle.rs:270-318` | Relaunch handshake |
| `Sleep`, `sleep_from` | `waits.rs:13-40` | Frame-wait tracking |
| `all` | `mod.rs:42` | Registered modules |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `LARP_GAME_LANGUAGE` | unset | Locale tag for the game's text language | `kernel.rs:515` |
| `LARP_RELAUNCHED_FROM` | internal | Handle of the process being replaced | `lifecycle.rs:266` |
| `SUSPEND_DEADLINE` | 1 s | Time suspend routines get on close | `lifecycle.rs:32` |
| relaunch wait | 30 s | Wait for the previous process | `lifecycle.rs:315` |

## Log messages
- `title: exits code=... from=...` (info), `title: aborts`, `title: calls terminate`, `title: passed an invalid parameter` (error), `title: terminates the process` (info).
- Crash log: `host abort (the process exits with code 3) on thread ...`.
- `host DLL: outside the host policy, refused` (warn).
- `GetProcAddress: by ordinal, not supported`, `GetProcAddress: not implemented` (warn): a missing API.
- `title DLL: mapping failed` (error).
- Lines with target `title`: the game's own debug output.
- `game language: overriding system locale (LARP_GAME_LANGUAGE)` (info), `LARP_GAME_LANGUAGE: invalid locale tag, ignoring` (warn).
- `title window: fitted to the screen` (debug).
- `title: suspending (window closed)`, `title: ending (suspended)` or `title: ending (did not finish suspending in time)` (info).
- `relaunch: started` (info), `relaunch: failed, the title just ends` (warn).

## Performance
- `Sleep` adds a return-address read and a call into `framewaits` per sleep; negligible.
- The window procedure checks a few GPU-side handlers per message; negligible.
- Saving the pipeline cache on every clean exit path matters for the next launch's shader stutter; a hard crash or `TerminateProcess` by the game skips it.

## Risks, bugs and oddities
- `TerminateProcess` by the game itself does not save the pipeline cache (`kernel.rs:350-358`), unlike `exit` and window close. Compiled pipelines from that session can be lost. Confidence: high.
- The 1-second suspend deadline may cut a slow save on a SATA drive; saves are drained afterwards anyway (`lifecycle.rs:240-243`). Confidence: medium.
- `copy_truncated` returns the buffer size on truncation as Windows does (`kernel.rs:95`). Fine. Confidence: high.

## How it could be improved
1. **Save the pipeline cache in the self-`TerminateProcess` path** **[stutter]**: add `larp_gpu::pipeline::save_pipeline_cache()` at `kernel.rs:353-356`. Impact medium (fewer recompiles next launch), effort small.
2. **Periodic background pipeline-cache saves** **[stutter]**: so a crash does not lose a session's compiles. Impact medium, effort medium (in `larp-gpu`).
3. **Make the suspend deadline configurable** **[stability]**. Impact low, effort small.

## Related
- [[larp-hle - placement (CPU cores, thread affinity and priorities)]]
- [[larp-hle - files and storage (virtual drives and title paths)]]
- [[larp-hle - d3d12x and display]]
- [[larp-gpu - framewaits]], [[larp-gpu - pipeline]] (other agents)
