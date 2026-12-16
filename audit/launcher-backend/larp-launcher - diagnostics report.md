---
crate: larp-launcher
files:
  - launcher/src-tauri/src/diagnostics.rs (310 lines)
  - launcher/src-tauri/src/diagnostics/redact.rs (241 lines)
  - launcher/src-tauri/src/diagnostics/tests.rs (301 lines)
lines: 852
tags: [audit, audit/larp-launcher, topic/launcher, topic/diagnostics, topic/privacy]
aliases: [build_diagnostics, copy diagnostics, bug report, report issue, ISSUE_URL, redaction, Redactor, privacy scrub, log categories, log level, History, last crash, config fit line, runtime verification]
---
# Diagnostics report (bug-report text with privacy scrubbing)

**In one paragraph:** When something breaks, the launcher can build a plain-text report to paste into a GitHub issue. It contains versions, the GPU, driver and VRAM, the main launch settings, the `settings.ini` overrides, whether runtime DLLs are verified, the last Play crash, and the last lines of the launcher, game and shader logs from this session. Before anything is included, a **redactor** replaces folder paths, user names, computer names, e-mail and IP addresses, and lines that look like secrets with placeholders such as `<GAME>` or `<PRIVATE>`. Nothing is sent automatically; the "Report issue" link opens a fixed GitHub form with no data in the URL.

## At a glance
| | |
|---|---|
| Job | Classify log lines, keep short per-source tails, build a redacted report |
| Runs on | Log-line classification on the runner's output thread; report building on a background thread |
| Hot path? | Classification runs for every line of game output (cheap); report only on demand |
| Depends on | [[larp-launcher - hardware, CPU check and VRAM advisor]], [[larp-launcher - config and settings.ini]], [[larp-launcher - runtimes]], [[larp-launcher - updater]] (`installed_build_id`) |
| Used by | [[larp-launcher - process runner]] (`process/output.rs:58-64` creates `LogEvent`s and records them; `process/crash.rs:275` records crashes), `build_diagnostics` command |

## How it works

### Classifying each output line (`LogEvent::new`, `diagnostics.rs:55-111`)
- Strip a leading timestamp ending in `Z`, read the first word (level) and second (module target).
- **Category**: `launcher` for launcher-written lines or profile runs; `shaders` for shader preparation or lines starting `PROGRESS/programs/containers/DXIL/replaced` or targets `larp_shader*`, `larp_gpu::shader*`, `larp_gpu::pipeline*`; else `game`.
- **Level**: `error` for failed runs, `ERROR/FATAL`, panics, "LLVM ERROR:", "larp: unhandled exception", "larp: host GPU failure:", "larp: windows commit limit reached", "larp: unimplemented import"; `warn` for `WARN`, "larp: first-chance exception", launcher "Skipped …"/"… is missing."; otherwise `info`.
- The event keeps `source` and `text` for older UIs and adds `category` and `level` (UI filters).

### Bounded history (`History`, `diagnostics.rs:115-163`)
Three ring buffers (launcher/game/shaders) of **100 lines** each; lines over **4096 bytes** become "[oversized line omitted]". The last crash is remembered.

### The report (`report`, `diagnostics.rs:195-310`)
1. Header: launcher version and build ID; runtime version only if `vodka.exe`'s build stamp equals the launcher's and is not `dev` (`runtime_version`, `diagnostics.rs:186-193`); OS, GPU, VRAM MiB, driver, logical cores.
2. If the config validates: a **"Config fit"** line when the VRAM advisor says tight/over, listing active features; then a JSON line of selected launch settings (console, resolution, rt, DLSS preset/INT8, MFG unlocker, async compute, native mods, prepare mode, lazy pipelines, DRED, vsync, tearing, ultrawide, mip bias, budgets, kept mips, sub-render workers) including the full config-fit object (`diagnostics.rs:229-284`). Free-form paths are never serialised.
3. "Saved game overrides": the parsed `settings.ini` choices (only known values can appear).
4. "Runtime verification": one line per runtime component.
5. "Last Play failure (current session)".
6. Per source, the last N lines (default **40**, max 100) up to **12 KB** each (`diagnostics.rs:145-162`), then the whole report truncated to **48 KB**.

### Redaction (`redact.rs`)
- Whole line → `<PRIVATE>` if it looks like a secret or private env var: `user=`, `password`, `token`, `api_key`, `authorization`, `cookie`, `hostname`, `WINEPREFIX`, `XDG_*`, `bearer`, … (`redact.rs:19-21`).
- Known roots replaced longest-first, case-insensitive, slash-agnostic, including `\\?\` and UNC forms: cache `<CACHE>`, data `<DATA>`, game `<GAME>`, shader pack `<SHADERS>`, mods `<MODS>`, launcher base `<LAUNCHER>`, runtime folder `<RUNTIME>`, home `<HOME>` (`redact.rs:44-79`, `81-124`).
- Any other absolute path → `<PATH>`; `Users/<name>`-style fragments → `<HOME>`; e-mail and IPv4 → `<ADDRESS>`; values of `USERNAME`, `USER`, `COMPUTERNAME`, `HOSTNAME`, `USERDOMAIN` and the home folder name → `<PRIVATE>`; control characters removed (`redact.rs:126-153`).

## File by file
- **`diagnostics.rs`** — issue URL, line classifier, history, the command and report builder.
- **`diagnostics/redact.rs`** — the redactor and its tests (Unicode names, UNC, verbatim paths, secrets; crash addresses like `amdxc64.dll+0x1234` and module names stay intact) (`redact.rs:156-241`).
- **`diagnostics/tests.rs`** — config-fit stamp quiet with headroom and present when tight/over (e.g. "7.04 GB usable on 8 GB ampere"); classifier outputs; issue URL is GitHub with exactly four fixed fields; report uses validated settings and the verified build stamp without running the exe; malformed inputs leak nothing; per-source tails are bounded and ordered.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `ISSUE_URL` | `diagnostics.rs:17` | Prefilled bug form on `github.com/skuza-oss/vodka` |
| `Category`, `Level`, `LogEvent` | `diagnostics.rs:30-111` | Line classification |
| `History` | `diagnostics.rs:116` | Per-source tails + last crash |
| `build_diagnostics` | `diagnostics.rs:166` | Command |
| `report` | `diagnostics.rs:195` | Report text |
| `Redactor` | `redact.rs:38` | Privacy scrub |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `lines_per_source` (command arg) | 40 | Lines per source in the report | `diagnostics.rs:178` |
| `MAX_LINES` / `MAX_LINE_BYTES` | 100 / 4096 | History limits | `diagnostics.rs:24-25` |
| `SOURCE_BYTES` / `REPORT_BYTES` | 12 KB / 48 KB | Report limits | `diagnostics.rs:26-27` |
| `USERNAME`, `USER`, `COMPUTERNAME`, `HOSTNAME`, `USERDOMAIN`, `HOME`, `USERPROFILE` | — | Values scrubbed from the report | `redact.rs:56-72` |
| `VODKA_BUILD_ID` (build) | `dev` | Shown as launcher build | `diagnostics.rs:206` |

## Log messages
Report section titles a user may search for: "VODKA diagnostics", "Config fit:", "Current launch settings:", "Saved game overrides:", "Runtime verification:", "Last Play failure (current session):", "Launcher (current session)", "Game (current session)", "Shaders (current session)". Error: "Could not build diagnostics."

## Performance
`LogEvent::new` is a few string splits per line; `History::record` keeps at most 300 short strings. Negligible even with chatty logs. Regexes are compiled once (`LazyLock`).

## Risks, bugs and oddities
1. **Over-redaction can hide useful lines**: any line containing e.g. `host:` or `user=` is replaced entirely (`redact.rs:20`), and anything shaped like `x@y` becomes `<ADDRESS>` (`redact.rs:22-23`). Low.
2. **No frame-time or VRAM-use data** in the report, which is what matters most for a GPU-limited PC. Medium (for usefulness).
3. **Hard-coded upstream issue tracker** (`diagnostics.rs:17-22`); Overproof users would file bugs on VODKA. High for the fork.

## How it could be improved
1. **[maintainability]** Point `ISSUE_URL` at Overproof's tracker (and update the test at `diagnostics/tests.rs:159`). Impact high for the fork, effort small.
2. **[low-end] [stutter]** Add a "Performance" section: average/1% low fps, peak VRAM, DLSS/RR cost, shader compile hitches from the session's perf overlay logs. Impact medium, effort medium.
3. **[low-end]** Always print the config-fit line (even "fits") with estimate and budget, so low-end reports show headroom. Impact low, effort small.

## Related
- [[larp-launcher - hardware, CPU check and VRAM advisor]]
- [[larp-launcher - process runner]]
- [[larp-launcher - app shell, locks and command table]]
- [[larp-launcher - updater]]
