---
crate: larp (apps/larp)
files:
  - apps/larp/src/inspect.rs (153 lines)
  - apps/larp/src/census.rs (124 lines)
lines: 277
tags: [audit, audit/apps-larp, topic/tools, topic/imports]
aliases: [vodka inspect, vodka census, vodka lib-exports, PE summary, import coverage, missing imports]
---
# `inspect`, `lib-exports` and `census`: developer tools

**In one paragraph:** Three command-line tools for looking inside program files. `vodka inspect <file>` prints a summary of one Windows/Xbox executable (hash, sections, imports, exports). `vodka lib-exports <lib>` lists what an import library describes. `vodka census [paths]` scans every executable under a folder (default: the game folder) and counts, per DLL, how many imported functions Overproof implements itself, passes to Windows, or is missing. None of this runs while playing.

## At a glance
| | |
|---|---|
| Job | Offline inspection of PE files and import coverage |
| Runs on | Main thread, on demand from the command line |
| Hot path? | No |
| Depends on | [[larp-pe - parser]], [[larp-hle - runtime]] (`HleResolver::classify`) |
| Used by | `main.rs:300-310` |

## How it works
- **`inspect::run`** (`inspect.rs:8-99`): reads the file, parses it, prints file path, BLAKE3 hash (the same hash that selects a build's hooks), PDB path, exe/dll, subsystem, image base and size, entry, stack sizes, DLL flags by name (`dll_flags`, `inspect.rs:133-153`), relocations/exception table/load config, TLS callbacks, sections, imports per DLL (and each function with `--imports`), delay-load imports, exports (each with `--exports`, showing forwards and RVAs).
- **`inspect::lib_exports`** (`inspect.rs:101-127`): parses an import `.lib`, groups exports by DLL, prints counts (and each name with `--list`).
- **`census::run`** (`census.rs:21-114`): walks every file under the paths, keeps files starting with `MZ` (`looks_like_pe`, `census.rs:118-124`), parses imports and delay imports, classifies each `dll!function` as HLE (Overproof's own), host (Windows pass-through; not counted with `--strict`) or missing (`census.rs:54-76`). Each function counts once per DLL across all images. Prints a table and a TOTAL row; with `--missing`, every missing function sorted by how many images use it.

## File by file
- **`apps/larp/src/inspect.rs`** — `run`, `lib_exports`, `yes`, `dll_flags`. No tests.
- **`apps/larp/src/census.rs`** — `DllStats`, `run`, `looks_like_pe`. No tests. `Provenance::Title` is `unreachable!` because census maps no game DLLs (`census.rs:71`).

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `inspect::run` | `inspect.rs:8` | PE summary |
| `inspect::lib_exports` | `inspect.rs:101` | Import library listing |
| `census::run` | `census.rs:21` | Import coverage across a folder |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `LARP_GAME_DIR` | config | Default path for `census` | `census.rs:22` via `main.rs:390-397` |
| `--imports`, `--exports`, `--list`, `--strict`, `--missing` | off | As described | `main.rs:122-150` |

## Log messages
Printed to standard output only: `N images scanned, M unreadable`, `skipped <path>: <error>`, the table, `missing (by number of images using it)`.

## Performance
Reads each whole file into memory (`census.rs:43`) — fine for a tool. Not used in play.

## Risks, bugs and oddities
1. `census` reads every `MZ` file fully, including very large ones; slow on a big folder but harmless. Confidence high.
2. `unreachable!` would panic if the resolver ever classified something as `Title` without title DLLs (`census.rs:71`). Confidence low.

## How it could be improved
1. **[maintainability]** Add `--json` output to `census` so coverage can be tracked between versions. Impact low, effort small.
2. **[stability]** Use `inspect` in a launcher "check my game files" button: print the build hash and whether it is the supported 1.0.2.1. Impact medium for support, effort small.

## Related
- [[apps-larp - how vodka.exe starts and runs the game]]
- [[larp-pe - parser]], [[larp-hle - runtime]]
