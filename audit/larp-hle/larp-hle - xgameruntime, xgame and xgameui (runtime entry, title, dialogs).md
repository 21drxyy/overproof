---
crate: larp-hle
files:
  - crates/larp-hle/src/modules/xgameruntime.rs (280 lines)
  - crates/larp-hle/src/modules/xgame.rs (189 lines)
  - crates/larp-hle/src/modules/xgameui.rs (245 lines)
lines: 714
tags: [audit, audit/larp-hle, topic/runtime]
aliases: [xgameruntime.dll, QueryApiImpl, InitializeApiImpl, XErrorReport, runtime areas, API area not implemented, method not implemented, XGameGetXboxTitleId, XLaunchNewGame, relaunch, feature available, game events, invites, XGameUi, text entry dialog, keyboard dialog, profile card]
---
# Game runtime entry point, title services and system dialogs

**In one paragraph:** Console games talk to the "game runtime" (`xgameruntime.dll`) for things like users, saves, the store and task queues. Instead of calling functions directly, each call asks `QueryApiImpl` for a small object representing one **area** (identified by two GUIDs, a provider id and an interface id), calls one method on it, and releases it. `xgameruntime.rs` is that front door: it lists every area Overproof implements and logs the ones it does not. `xgame.rs` serves the title id, "is this feature available", game invites and telemetry events (dropped offline), and relaunching the game. `xgameui.rs` serves system dialogs: the profile card (closes at once) and the on-screen keyboard, which here is a small Windows dialog box.

## At a glance
| | |
|---|---|
| Job | Route runtime calls to area objects; title id, features, invites, events, relaunch; text entry and profile card dialogs |
| Runs on | Title threads; the text entry dialog runs on its own thread (`xasync: asynchronous work`) |
| Hot path? | `QueryApiImpl` is called for every runtime call (cheap linear search); the rest is rare |
| Depends on | [[larp-hle - xasync (task queues and async calls)]], [[larp-hle - runtime]], [[larp-hle - lifecycle]] (relaunch) |
| Used by | Every runtime area module: they use `Guid`, `Object`, `Methods`, `put`, `put_string`, `text`, `token`, `missing` from here |

## How it works

### The front door (`xgameruntime.rs`)
- A stub inside the game loads `xgameruntime.dll` (answered with a pseudo handle by [[larp-hle - kernel]]), finds `*ApiImpl` functions and initialises (`xgameruntime.rs:3-17`). `XGameRuntimeInitialize`, `InitializeApiImpl`, `...Ex`, `...Ex2` and the uninitialisers only log at debug and return success (`xgameruntime.rs:175-210`).
- **`QueryApiImpl`** (`xgameruntime.rs:214-253`) searches `AREAS` (`xgameruntime.rs:100-113`: task queues, user, system, game, storage, networking, package, display, game save, store, game UI, speech) for the exact (provider, interface) pair and returns the static object. Unknown pairs return `HRESULT_FROM_WIN32(ERROR_NOT_SUPPORTED)` and are logged once each. In diagnostics builds each new call site is logged.
- Objects are static: `AddRef`/`Release` return 1 (`xgameruntime.rs:115-118`). A slot nobody implemented is `missing::<SLOT>`, which logs the area and slot offset **every call** and returns `E_NOTIMPL` (`xgameruntime.rs:120-131`).
- Helpers: `put` (write through an out pointer), `put_string` (copy a NUL-terminated string with "buffer too small" handling), `text` (read a C string), `token` (unique registration tokens for callbacks that never fire offline) (`xgameruntime.rs:133-173`).
- `XErrorReport` logs the game's own error reports as warnings (`xgameruntime.rs:255-263`).

### Title services (`xgame.rs`)
- **Title id** (slot 0x18) from the title's manifest (`xgame.rs:61-63`).
- **`XLaunchNewGame`** (slot 0x20, `xgame.rs:71-91`): the game asks to restart itself. Overproof builds a new `larp run` command line with the same options, the new executable path and the game's arguments after `--` (`relaunch_args`, `xgame.rs:95-112`), ends the title through [[larp-hle - lifecycle]] and relaunches; the calling thread parks forever.
- **Feature checks** (`xgame.rs:114-127`): areas 0-16 and 18-20 report available; threads (17) and game streaming (21) do not.
- **Invites**: registering returns a token; no invite ever arrives (`xgame.rs:129-141`).
- **Events** (telemetry): accepted and dropped, the event name logged at trace (`xgame.rs:143-159`).

### System dialogs (`xgameui.rs`)
- **Profile card** (slots 0x38/0x40): completes at once with success (`xgameui.rs:38-50`).
- **Text entry** (slots 0x88-0x98, `xgameui.rs:54-111`): starts `pending_with`, which runs `dialog::ask` on a new thread. The dialog (`xgameui.rs:113-222`) is built from an in-memory Win32 dialog template: the description text, an edit box with the default text (character limit set with `EM_LIMITTEXT`), OK and Cancel, always on top, centered, no owner window. OK returns the typed text (cut to `max_length` characters, plus a NUL); Cancel or Esc completes with `E_ABORT`, which the game treats as "cancelled".
- Every other dialog (message box, invites, achievements, player picker, error dialog) is `missing` (`xgameui.rs:224-245`).

## File by file
- **`xgameruntime.rs`** (280 lines): shared runtime types and helpers, `AREAS`, `QueryApiImpl`, initialisation exports, `XErrorReport`, module registration for `xgameruntime.dll`. No tests.
- **`xgame.rs`** (189 lines): title, features, invites and events objects; relaunch. No tests.
- **`xgameui.rs`** (245 lines): profile card, text entry and the Win32 dialog. No tests here (its async behaviour is tested in `xasync/tests/text_entry.rs`, see [[larp-hle - xasync (task queues and async calls)]]).

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `Guid`, `Object`, `Methods`, `Interface` | `xgameruntime.rs:38-98` | Runtime object model |
| `AREAS`, `QueryApiImpl` | `xgameruntime.rs:100-113`, `214-253` | Area lookup |
| `missing` | `xgameruntime.rs:120-131` | Logs unimplemented slots |
| `put`, `put_string`, `text`, `token` | `xgameruntime.rs:133-173` | Helpers used everywhere |
| `launch_new_game`, `relaunch_args` | `xgame.rs:71-112` | Restart the game |
| `AVAILABLE`, `is_feature_available` | `xgame.rs:121-127` | Feature list |
| `text_entry_async`, `dialog::ask`, `dialog::procedure` | `xgameui.rs:54-222` | On-screen keyboard replacement |

## Settings and environment variables
None.

## Log messages
| Message | Level | Meaning |
|---|---|---|
| `runtime: API area not implemented` | warn, once per pair | The game asked for an area/interface Overproof does not serve; that feature fails |
| `runtime: method not implemented` | warn, every call | The game called an unimplemented slot (area and slot offset shown) |
| `runtime: QueryApiImpl from a new call site` | debug | Diagnostics builds only |
| `XErrorReport: the title reports an error` | warn | The game reported its own error (HRESULT and message) |
| `XGameRuntimeInitialize: called`, `InitializeApiImpl...: called` | debug | Start-up |
| `XLaunchNewGame: relaunching` | info | Game asked to restart |
| `game event: dropped` | trace | Telemetry event ignored |
| `profile card: nothing to show` | debug | |
| `text entry: asked` / `done` / `cancelled` | debug | Keyboard dialog lifecycle (typed text is not logged, only its length) |

## Performance
- `QueryApiImpl` does a linear search over about 30 pairs per runtime call; negligible.
- `missing` logs every call: a game calling an unimplemented slot every frame would flood `launcher.log` and cost some CPU. Watch for repeated `method not implemented` lines.
- The text entry dialog runs on its own thread; the game keeps running.

## Risks, bugs and oddities
1. **`missing` is not rate-limited** (`xgameruntime.rs:122-131`) and returns an HRESULT even for slots whose real return type is `bool` or a value (comment at `xgameruntime.rs:120-121`). Medium for log spam, low for correctness.
2. **Text entry dialog has no owner window** (`xgameui.rs:180`) and is topmost; in exclusive fullscreen it may not appear in front or may minimise the game **(unsure)**. Low.
3. **`max_length` is applied in characters** (`xgameui.rs:105-111`); if the API means bytes, multi-byte text could exceed the game's buffer expectation **(unsure)**. Low.
4. **Relaunch parks the calling thread forever** (`xgame.rs:88-90`) while lifecycle ends the process. By design. Low.

## How it could be improved
1. **[stability] [maintainability]** Rate-limit `missing` to once per (area, slot), like `QueryApiImpl` does. Impact low, effort small.
2. **[visual]** Give the text entry dialog the game window as owner so it shows above a fullscreen game. Impact low, effort small.
3. **[maintainability]** Replace the linear `AREAS` search with a small hash map (only if call counts are high). Impact very low, effort small.

## Related
- [[larp-hle - xasync (task queues and async calls)]]
- [[larp-hle - xgamesave (game saves)]]
- [[larp-hle - xpackage, xstore, xsystem and xuser (offline console identity)]]
- [[larp-hle - net and xnetworking (offline network sandbox)]]
- [[larp-hle - media and speech]]
- [[larp-hle - lifecycle]]
