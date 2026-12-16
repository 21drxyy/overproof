---
crate: larp-tracy
files:
  - crates/larp-tracy/src/lib.rs (516 lines)
  - crates/larp-tracy/Cargo.toml (35 lines)
lines: 551
tags: [audit, audit/larp-tracy, topic/profiling, topic/diagnostics, topic/stutter]
aliases: [Tracy, profiler, zone!, zone_fine!, frame_mark, plot!, CardRow, GPU zones, LARP_TRACY_FINE, LARP_TRACY_WAIT, TRACY_PORT, tracy profile build]
---
# larp-tracy: hooks for the Tracy profiler (finding stutters)

**In one paragraph:** **Tracy** is a free real-time profiler that draws a timeline of what every thread (and the GPU) was doing, frame by frame. It is the best tool for finding *why* a specific frame stuttered. VODKA's code is sprinkled with `zone!("...")` markers from this crate. In a normal build every marker compiles to nothing (zero cost). In a build with the `tracy` feature, the game becomes a Tracy client listening on 127.0.0.1 and records markers only while the Tracy viewer is connected.

## At a glance
| | |
|---|---|
| Job | Zones, frame marks, plots, messages, thread names and GPU-timed rows for Tracy. |
| Runs on | Every thread that is instrumented. |
| Hot path? | Only in a `tracy` build with a profiler connected; otherwise compiled out. |
| Depends on | Optional `tracy-client =0.19.0`, `tracy-client-sys =0.30.1` (Tracy 0.14.1 protocol), `windows-sys` (`Cargo.toml:21-28`). |
| Used by | Many crates (larp-gpu, larp-hle, larp-pipeline `cache.rs:59`, ...). |

## How it works
- **Feature off** (default): `ON = false` (`lib.rs:33`); `connected()` is always false; every macro becomes `Zone::off()` or `if false { ... }`, so arguments are type-checked but never evaluated (`lib.rs:268-282`, `:296-304`, `:347-355`, `:370-378`).
- **Feature on**: Tracy client features `enable`, `ondemand` (gather nothing until a viewer connects), `only-localhost`, `broadcast`; no sampling, call stacks, context switches or crash handler (they need ETW or would clash with the loader's exception handling) (`Cargo.toml:16-20`). Port 8086 or `TRACY_PORT` (`lib.rs:4-5`).
- `zone!(name)` / `zone!(name, "fmt", ...)` (`lib.rs:256-267`): a timed span until dropped, only if connected; text kept up to 255 bytes, formatted on the stack (`Text`, `lib.rs:196-230`).
- `zone_fine!` (`lib.rs:286-295`): for code that runs thousands of times a frame; only with `LARP_TRACY_FINE=1` (read once, `fine`, `lib.rs:73-93`).
- `Zone::at`, `Zone::named` (run-time name, `lib.rs:120-149`), `frame_mark()` (`lib.rs:307-313`), `frame_mark_named!`, `plot!`, `message!`.
- `thread_name` / `title_thread_name` (`lib.rs:390-421`): names threads; the title variant only if the thread has no Windows description yet (`described`, `lib.rs:424-438`).
- `wait_for_profiler()` (`lib.rs:52-69`): with `LARP_TRACY_WAIT=<seconds>`, waits for a viewer so start-up is captured.
- `CardRow` (`lib.rs:449-516`): a GPU timeline row (one per GPU queue) fed with GPU timestamps; `sync` corrects clock drift.

## File by file
- **`src/lib.rs`** (516): everything above, every item in a feature-on and feature-off form. No tests.
- **`Cargo.toml`** (35): pinned Tracy crates and the `tracy` feature. The workspace has a `tracy` profile: `cargo build --profile tracy -p larp --features tracy` (workspace `Cargo.toml:86-89`).

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `zone!`, `zone_fine!` | `lib.rs:258`, `:288` | CPU zones. |
| `Zone` | `lib.rs:104` | Span handle with `text`/`value`. |
| `frame_mark` | `lib.rs:308` | End of frame (present). |
| `plot!`, `message!` | `lib.rs:338`, `:361` | Values and timeline notes. |
| `CardRow` | `lib.rs:449` | GPU queue timeline. |
| `wait_for_profiler` | `lib.rs:52` | Waits for a viewer. |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `tracy` (Cargo feature) | off | Makes the build a Tracy client. | `Cargo.toml:30-32` |
| `LARP_TRACY_FINE` | off | `1` = also record per-call fine zones (heavy). Read once. | `lib.rs:82` |
| `LARP_TRACY_WAIT` | unset | Seconds to wait for a viewer at start. | `lib.rs:55` |
| `TRACY_PORT` | 8086 | Listening port (read by the Tracy client library). | `lib.rs:4-5` |

## Log messages
On stderr (tracy builds only): `tracy: waiting up to N s for a profiler on 127.0.0.1 (LARP_TRACY_WAIT)` and `tracy: profiler connected after X s` / `tracy: no profiler after X s` (`lib.rs:59-67`).

## Performance
Zero in normal builds. In tracy builds: a relaxed atomic check per zone when no viewer is connected; tens of nanoseconds per zone when connected; `LARP_TRACY_FINE=1` can add measurable overhead. `title_thread_name` calls `GetThreadDescription` once per thread.

## Risks, bugs and oddities
- `described()` and `windows-sys` are Windows-only but the `tracy` feature does not restrict the target. Low.
- `CardRow` zone ids are a 16-bit counter that wraps (`lib.rs:453`, `:487-489`); fine as long as fewer than 65,536 GPU zones are outstanding. Low.
- No tests. Low.

## How it could be improved
1. **Ship an Overproof "profiling build"** and a short guide so the owner can capture a Tracy trace of a stutter while driving; this turns guesses about pop-in and hitches into facts. **[stutter]** Impact high (diagnosis), effort small.
2. Add plots for VRAM usage and streaming queue depth if not already present, to see the 96%-full VRAM pressure over time. **[pop-in]** Impact medium, effort small.

## Related
- [[larp-core - logging (launcher.log and the log queue)]]
- [[larp-pipeline - content-addressed cache]]
