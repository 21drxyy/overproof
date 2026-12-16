---
crate: larp-core
files:
  - crates/larp-core/src/lib.rs (35 lines)
  - crates/larp-core/src/config.rs (175 lines)
  - crates/larp-core/src/policy.rs (204 lines)
  - crates/larp-core/src/switch.rs (194 lines)
  - crates/larp-core/src/pad.rs (182 lines)
  - crates/larp-core/Cargo.toml (21 lines)
lines: 811
tags: [audit, audit/larp-core, topic/config, topic/input, topic/settings]
aliases: [larp-core, Config, LARP_CACHE_DIR, LARP_DATA_DIR, LARP_GAME_DIR, cache folder, data folder, portable install, .larp-root, ensure_outside_repo, switch words, env var parsing, keyboard fallback keys, WASD bindings, PadControl, fallback_key, AZERTY]
---
# larp-core: folders, the "no game data in the repo" guard, on/off switches, and the keyboard pad

**In one paragraph:** `larp-core` is shared plumbing every other crate uses. `config.rs` decides where the cache (rebuildable data such as shaders and decoded textures), the data folder (saves and other files the title must keep) and the game dump live. `policy.rs` refuses to write any game-derived file inside a VODKA source checkout. `switch.rs` reads environment variables like `LARP_SOMETHING=1` the same way everywhere. `pad.rs` is the fixed table of which keyboard key stands in for each gamepad button. Logging is in its own note: [[larp-core - logging (launcher.log and the log queue)]].

## At a glance
| | |
|---|---|
| Job | Paths, source-tree guard, env switch parsing, keyboard-to-gamepad key table. |
| Runs on | Whatever thread asks; mostly at start-up. `switch::on` and `word` re-read the environment on every call. |
| Hot path? | No, unless a caller reads a switch per frame (callers are expected to cache, `switch.rs:14-15`). |
| Depends on | `anyhow`, `thiserror`, `tracing`, `tracing-subscriber` (`Cargo.toml:10-14`). |
| Used by | [[larp-pipeline - content-addressed cache]] (`ensure_outside_repo`), larp-hle input (`crates/larp-hle/src/modules/gameinput/mnk.rs`, 18 uses of pad/switch), [[larp-game - prompts]] (`pad`), larp-loader crash/threads, larp-gpu manifest, larp-hle kernel/lifecycle. |

## How it works

### Folders (`config.rs`)
- `Config::load` (`config.rs:26-31`): `cache_dir` from `LARP_CACHE_DIR`, `data_dir` from `LARP_DATA_DIR`, `game_dir` from `LARP_GAME_DIR`. Empty values count as unset (`config.rs:27`).
- Defaults (`default_dir`, `config.rs:54-64`): if a folder named `cache` or `data` already exists **beside the running exe** and is outside any source tree, use it ("portable install", `portable_dir`, `config.rs:79-82`). Otherwise `%LOCALAPPDATA%\larp\cache` and `%LOCALAPPDATA%\larp\data` (or `XDG_CACHE_HOME`, or `HOME/.cache`) (`default_dir_from`, `config.rs:66-75`). If none is set: error "cannot determine a user directory; set LARP_CACHE_DIR and LARP_DATA_DIR".
- `cache_subdir` / `data_subdir` (`config.rs:34-49`): join a subfolder, run the source-tree check, create it.

### The source-tree guard (`policy.rs`)
- `ensure_outside_repo(path)` (`policy.rs:39-61`) refuses a path if (1) it is under the source tree the binary was compiled from (only if that folder still exists on this PC and has the `.larp-root` marker, `policy.rs:42-50`), or (2) any parent folder contains a `.larp-root` file (`policy.rs:52-59`). The path need not exist.
- `resolve` (`policy.rs:65-120`) canonicalises the longest existing prefix and re-appends the rest, following `..` steps and symlinks correctly so `missing\..\repo\cache` cannot sneak in.
- Error text: "refusing to use {path} for game-derived data: it is inside the larp source tree ({root}). Keep game files, caches and outputs outside the repository" (`policy.rs:21-25`).

### Switches (`switch.rs`)
- `on(name)` (`switch.rs:16-31`): `1/on/true/yes` = on; `0/off/false/no/empty` = off; unset = off; anything else = **on with a warning**. Case and surrounding whitespace (including the trailing space `cmd`'s `set X=0 && ...` leaves) are ignored (`switch.rs:8`, `said`, `switch.rs:68-77`).
- `word(name, words)` / `word_in` (`switch.rs:37-56`): returns which listed word the variable holds; unknown values give `None` with a warning.
- Note: many crates do **not** use this helper and parse their own variables (e.g. `LARP_BCPACK_OLD_BC7` only accepts exactly `1`, `crates/larp-formats/src/bcpack.rs:21`), so switch syntax is not uniform across VODKA.

### Keyboard stand-in gamepad (`pad.rs`)
- `PadControl` (`pad.rs:26-66`): 24 controls (Menu, View, A/B/X/Y, D-pad, shoulders, stick clicks, triggers, and the 8 stick directions).
- `fallback_key` (`pad.rs:71-98`), fixed at compile time: Menu=Esc, View=Tab, A=Enter, B=Backspace, X=X, Y=Y, D-pad=arrow keys, LB=Q, RB=E, L3=F, R3=H, LT=Z, RT=C, left stick=WASD, right stick=IJKL.
- `LETTER_POSITIONS` / `letter_in_layout` (`pad.rs:104-139`): those letters are read by **physical position** (scan code), so on AZERTY the same physical keys work (shown as Z/Q/S/D etc.); the prompt drawer uses `letter_in_layout` to print the right letter.
- Test: all 24 controls have distinct keys (`pad.rs:174-181`).

### `lib.rs`
Re-exports `Config`, `PolicyError`, `ensure_outside_repo` (`lib.rs:14-15`) and defines a test-only temp-folder helper `Scratch` (`lib.rs:17-35`).

## File by file
- **`lib.rs`** (35): module list, re-exports, test `Scratch`.
- **`config.rs`** (175): `Config`, defaults, portable folders; tests for the base-folder order, empty values, portable folder present/missing/a file, and never using a folder inside the checkout.
- **`policy.rs`** (204): guard and path resolver; tests for the build tree, outside paths, copies with the marker, symlink aliases (Unix), and `..` steps.
- **`switch.rs`** (194): switch/word parsing; tests for every on/off word, unknown values, word matching, non-UTF text.
- **`pad.rs`** (182): controls, key table, layout mapping; AZERTY test.
- **`Cargo.toml`** (21): dependencies and the `diagnostics` feature that lets `LARP_LOG` show debug/trace (`Cargo.toml:16-18`).

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `Config::load` | `config.rs:26` | Reads the three folder variables. |
| `Config::cache_subdir` / `data_subdir` | `config.rs:34-41` | Checked, created subfolder. |
| `ensure_outside_repo` | `policy.rs:39` | Refuses paths inside a source tree. |
| `ROOT_MARKER` | `policy.rs:11` | `.larp-root`. |
| `switch::on` / `word` | `switch.rs:16`, `:37` | Env switch / word parsing. |
| `PadControl`, `fallback_key` | `pad.rs:30`, `:71` | Keyboard stand-in bindings. |
| `letter_in_layout` | `pad.rs:134` | Letter shown for a physical key on the user's layout. |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `LARP_CACHE_DIR` | `<exe>\cache` if it exists, else `%LOCALAPPDATA%\larp\cache` | Where rebuildable data goes (shader cache, decoded textures). | `config.rs:28` |
| `LARP_DATA_DIR` | `<exe>\data` if it exists, else `%LOCALAPPDATA%\larp\data` | Persistent title data (saves). | `config.rs:29` |
| `LARP_GAME_DIR` | none | The user's game dump. | `config.rs:30` |
| `LOCALAPPDATA`, `XDG_CACHE_HOME`, `HOME` | system | Fallback bases, in that order. | `config.rs:69-72` |
| Keyboard bindings | fixed table | Not configurable. | `pad.rs:71-98` |

## Log messages
- `<NAME>: "<value>" is not a switch word, read as on; use 1 or 0` (`switch.rs:27`): a typo in a switch turned it **on**.
- `<NAME>: "<value>" is none of <list>; ignored` (`switch.rs:53`).
- The policy refusal text above, and "cannot determine a user directory; set LARP_CACHE_DIR and LARP_DATA_DIR" (`config.rs:73`).

## Performance
Start-up only. `ensure_outside_repo` does a few `canonicalize` calls plus one file-existence check per parent folder (`policy.rs:52`); microseconds to a millisecond. `switch::on` reads the environment each call; fine unless called per frame.

## Risks, bugs and oddities
- **Unknown switch values turn features ON** (`switch.rs:26-29`). `LARP_X=disabled` enables X. Deliberate, but surprising. Medium.
- **Owner gotcha:** `Documents\overproof\.larp-root` exists, so any cache/data/log folder anywhere inside the checkout (including `target\release\cache`) is refused; a build run from there uses `%LOCALAPPDATA%\larp` instead. High confidence.
- Cache and data default to `%LOCALAPPDATA%` on the C: drive. On the owner's single SATA SSD that is fine; on PCs with a faster second drive, users must set `LARP_CACHE_DIR` themselves. Low.
- Keyboard keys cannot be rebound (`pad.rs:71`). Medium for keyboard players.

## How it could be improved
1. **Rebindable keyboard pad** from a settings file, with prompts following it. **[visual]** Impact medium, effort medium.
2. **Treat unknown switch values as off** (or refuse to start) to avoid accidental activation. **[stability]** Impact low, effort small.
3. **Make every crate use `switch::on`** for consistent syntax (`yes`, `true`, trailing spaces). **[maintainability]** Impact low, effort small.
4. **Show chosen cache/data folders in the launcher** so users know where shader caches live and can move them. **[low-end]** Impact low, effort small.

## Related
- [[larp-core - logging (launcher.log and the log queue)]]
- [[larp-pipeline - content-addressed cache]]
- [[larp-game - prompts]], [[larp-hle - gameinput mnk]]
