---
crate: larp-core
files:
  - crates/larp-core/src/logging.rs (784 lines)
lines: 784
tags: [audit, audit/larp-core, topic/logging, topic/diagnostics]
aliases: [logging, launcher.log, log file, LARP_LOG, RUST_LOG, LARP_LOG_FILE, LARP_SYNC_LOG, larp-log thread, dropped events, tracing setup, diagnostics feature]
---
# Logging: how every message reaches stderr and launcher.log

**In one paragraph:** Every VODKA binary sets up logging through this one module. Messages from anywhere in the code (`tracing::info!`, `warn!`, `error!` ...) are filtered by level, formatted, and handed to a background thread named `larp-log` that writes them to the console (stderr) and, if `LARP_LOG_FILE` names a file, to that file as plain text (this is how `launcher.log` gets written, **(unsure)** that the launcher sets `LARP_LOG_FILE` to it, but the variable is listed in the settings manifest at `crates/larp-gpu/src/pipeline/manifest.rs:133`). The game thread only puts the message in a queue, so a slow disk or a blocked console window cannot freeze the game. If the queue overflows, ordinary messages are dropped and counted; error messages are never dropped. The top of the file is also the project's style guide for log messages.

## At a glance
| | |
|---|---|
| Job | One `tracing` subscriber for all binaries; asynchronous, bounded log writing to stderr and an optional file; flush/shutdown helpers for crashes and exit. |
| Runs on | Producers: every thread that logs. Consumer: one `larp-log` thread (`logging.rs:189-193`). |
| Hot path? | Partly: every enabled log line costs formatting plus a queue send on the calling thread. Error lines can block the caller up to 250 ms. |
| Depends on | `tracing`, `tracing-subscriber`, `anyhow`; [[larp-core - config, policy, switches and keyboard pad]] for `ensure_outside_repo` and `switch::on`. |
| Used by | All binaries via `init()`. `flush`/`wait_drained_lockfree` from the crash handler (`crates/larp-loader/src/crash.rs:49`, `:63`, `:443`); `shutdown` from exit paths (`crates/larp-hle/src/modules/kernel.rs:355`, `lifecycle.rs:325`, `crates/larp-loader/src/threads.rs:130-150`); `worker_thread_id` so the exit watchdog spares the log thread (`threads.rs:132`). |

## How it works

### Levels and style (`logging.rs:1-44`)
- `error`: a failure with consequences the layer cannot cover. `warn`: something fell back in a way that may show, once per kind. `info`: what a release build shows (build, title, device, settings, milestones, periodic frame line). `debug`: what a diagnostics build shows. `trace`: per-object/per-call detail.
- Message form: subject and colon first (`copy queue: ...`), every number with label and unit, no history or commentary, `expected 0` on counters that should be zero, continuation lines indented two spaces, lines under about 200 characters.

### Setup (`init`, `logging.rs:77-91`)
1. Filter from `LARP_LOG`, else `RUST_LOG`, else the default (`DEFAULT`, `logging.rs:71-75`): `info`, or `info,larp=debug` in a `diagnostics` build. An invalid filter string silently falls back to the default (`logging.rs:81-82`).
2. A hard cap (`CAP`, `logging.rs:63-67`): a normal release build can **never** log below `info`, whatever the filter says. Only a build with the `diagnostics` feature (`crates/larp-core/Cargo.toml:16-18`) can show debug/trace.
3. Opens `LARP_LOG_FILE` if set and non-empty (`AsyncMakeWriter::new`, `logging.rs:272-281`). The path must be absolute and outside any VODKA source tree (`open_log`, `logging.rs:93-97`); the file is truncated (the previous run's log is replaced). On failure it prints `logging: cannot open ...` and continues with stderr only.
4. Starts the queue and the `larp-log` thread unless `LARP_SYNC_LOG` is on (`logging.rs:282-292`). If the thread cannot start, prints `logging: cannot start worker ...` and logs synchronously.
5. Installs the subscriber with targets shown (`with_writer`, `logging.rs:475-484`) and remembers the queue globally (`ACTIVE_TX`, `logging.rs:104`).

### Writing a line (`LineWriter`, `AsyncMakeWriter::submit`, `logging.rs:302-376`)
- The formatter writes one event into a fresh `Vec` (capacity 256, `logging.rs:343`); when the writer is dropped, the line is submitted (`logging.rs:371-376`).
- Normal lines: reserve a count (`Queue::reserve`, `logging.rs:203-211`), then `try_send` into a channel of **1024** slots (`QUEUE_CAP`, `logging.rs:99`). If full, the line is dropped and counted (`enqueue_line`, `logging.rs:213-218`). The caller never waits.
- **Error lines** (`urgent`, `logging.rs:348-352`): sent as a reclaimable `Error` message, then the caller **waits for a flush acknowledgement up to 250 ms** (`ERROR_TIMEOUT`, `logging.rs:102`; `logging.rs:323-334`). If the queue is full or the wait times out, the caller takes the line back and writes it to the file directly, so errors are never lost and never duplicated.
- With `LARP_SYNC_LOG` set (or no queue), every line goes straight to file and stderr on the calling thread (`direct`, `logging.rs:302-305`).

### The `larp-log` thread (`drain`, `logging.rs:404-468`)
Blocks for the first message, then takes up to 64 more without waiting (`BATCH_SIZE`, `logging.rs:100`). Writes each line to the file (with ANSI colour codes stripped by `plain_text`, `logging.rs:380-402`) and to stderr. An error message is written and **flushed to the file before** the possibly-blocking stderr write (`logging.rs:430-435`). After each batch it writes `[logging: dropped N events while output was slow]` if anything was dropped (`logging.rs:448-455`), flushes both outputs, updates the written count, and acknowledges any flush request.

### Flush, crash and shutdown
- `flush()` (`logging.rs:108-114`): queues a flush marker and waits up to 500 ms (`FLUSH_TIMEOUT`, `logging.rs:101`). Used by the crash path; never from an SEH handler.
- `wait_drained_lockfree(ms)` (`logging.rs:126-130`): for native crash handlers: no allocation, no locks, no channel sends; just spins (yielding) until the written count reaches the submitted count, at most 150 ms.
- `shutdown()` (`logging.rs:118-122`, `Queue::shutdown`, `logging.rs:235-241`): atomically sets a `DIRECT_MODE` bit that closes the queue (`logging.rs:155`), waits once for drain; if it drained, the exiting thread may write directly to stderr afterwards (`DIRECT_STDERR`, `logging.rs:157-161`); other threads only write to the file (`logging.rs:311-316`), because they might be killed while holding the stderr lock.
- `worker_thread_id()` (`logging.rs:134-144`, Windows only): the OS id of the log thread so the exit watchdog does not kill it mid-write.

## File by file
**`crates/larp-core/src/logging.rs`** (784 lines). 1-44: docs and message style guide. 46-91: constants and `init`. 93-144: log file open, queue constants, public flush/shutdown/drain/thread-id. 146-263: the `Queue` (reserve, enqueue, wait, shutdown, flush). 265-376: the `MakeWriter` and per-line writer. 378-402: ANSI stripper. 404-468: the drain thread. 470-484: subscriber assembly. 486-784: tests: file mirrors filtered plain text and replaces the previous run; fallback when the file is missing or inside the repo; overflow drops exactly 50 of 1074 lines in under 100 ms and reports the count; errors are never dropped even with a full, stalled queue; a timed-out error is written exactly once; shutdown rejects new reservations; a stalled shutdown is bounded; ANSI stripping keeps UTF-8; and a child-process test of `init`, `flush`, `wait_drained_lockfree`, `shutdown` in both sync and async modes.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `init` | `logging.rs:77` | Installs the global subscriber. |
| `flush` | `logging.rs:108` | Waits up to 500 ms for queued lines. |
| `shutdown` | `logging.rs:118` | Closes the queue, waits once, switches to direct writes. |
| `wait_drained_lockfree` | `logging.rs:126` | Crash-safe wait (max 150 ms). |
| `worker_thread_id` | `logging.rs:135` | The `larp-log` thread's OS id. |
| `Queue` | `logging.rs:163` | Bounded channel + counters + worker. |
| `AsyncMakeWriter::submit` | `logging.rs:307` | Normal vs urgent line routing. |
| `drain` | `logging.rs:404` | The `larp-log` thread body. |
| `plain_text` | `logging.rs:380` | Strips ANSI colour codes for the file. |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `LARP_LOG` | unset | Filter, e.g. `larp_gpu=debug,info`. Release builds are capped at `info` anyway. | `logging.rs:78` (once, at `init`) |
| `RUST_LOG` | unset | Used if `LARP_LOG` is unset. | `logging.rs:79` |
| `LARP_LOG_FILE` | unset | Absolute path of a plain-text copy of the log, replaced each run. Refused inside a VODKA source tree. | `logging.rs:83` |
| `LARP_SYNC_LOG` | off | On = write every line on the calling thread (debugging; can stall the game on a slow disk/console). Switch words per [[larp-core - config, policy, switches and keyboard pad]]. | `logging.rs:282` |
| `diagnostics` (Cargo feature) | off | Allows debug/trace output, default `info,larp=debug`. | `logging.rs:63-75` |
| `QUEUE_CAP` | 1024 lines | Queue size before dropping. | `logging.rs:99` |
| `BATCH_SIZE` | 64 | Lines written per batch. | `logging.rs:100` |
| `FLUSH_TIMEOUT` | 500 ms | Max wait in `flush`/`shutdown`. | `logging.rs:101` |
| `ERROR_TIMEOUT` | 250 ms | Max wait of the thread that logs an error. | `logging.rs:102` |

## Log messages
| Message | Meaning |
|---|---|
| `logging: cannot open "<path>": <error>, continuing with stderr` | `LARP_LOG_FILE` is relative, unwritable, or inside a VODKA source tree (`logging.rs:278`). No log file this run. |
| `logging: cannot start worker: <error>, continuing synchronously` | The `larp-log` thread failed to start (`logging.rs:288`). |
| `[logging: dropped N events while output was slow]` | More than 1024 lines were waiting; N non-error lines were lost (`logging.rs:450`). Usually means a log level that is too chatty, or a blocked console. |
| `refusing to use ... it is inside the larp source tree` (inside the "cannot open" line) | From the policy check; see the config note. |

## Performance
- Cost on the logging thread: formatting plus one heap allocation per line (`logging.rs:343`), one atomic update and a non-blocking channel send. A few microseconds per line. In a release build anything below `info` is filtered by the level cap before formatting, so trace/debug calls are almost free.
- **Error lines are synchronous-ish:** the thread that logs an error waits until `larp-log` has written and flushed it (up to 250 ms). If an error is logged from the render or submission thread, that frame hitches by the time of a file flush plus a stderr write (typically under 1 ms, but up to 250 ms if the console is blocked).
- `larp-log` flushes the file after every batch (`logging.rs:456-458`). With heavy logging that is many small writes on the SATA SSD; harmless at `info` volume.
- Memory: up to 1024 queued lines.

## Risks, bugs and oddities
- **A burst of errors on a hot thread can stutter the game** (each waits for a flush ack, `logging.rs:323-326`). Confidence medium (depends on whether hot paths ever log at error level).
- **Owner gotcha: the repo contains a `.larp-root` marker** (checked: `C:\Users\tyler\Documents\overproof\.larp-root` exists). If `LARP_LOG_FILE` points anywhere inside `Documents\overproof` (for example next to an exe in `target\release`), the log file is refused and only stderr is written (`logging.rs:95`). Confidence high.
- An invalid `LARP_LOG` value is silently ignored (`logging.rs:81`); no warning tells the user their filter did nothing. Low.
- `LARP_SYNC_LOG` makes every line a blocking disk + console write. Only for debugging. Low.

## How it could be improved
1. **Do not block the caller on error lines except during crash/shutdown**: enqueue errors with priority and let `flush()` guarantee delivery when needed. **[stutter]** Impact low-medium, effort small.
2. **Warn when `LARP_LOG` does not parse** (print once to stderr). **[maintainability]** Impact low, effort small.
3. **Rate-limit repeated identical lines** at the subscriber (the guide asks for once-per-kind, but nothing enforces it). **[stutter]** Impact low, effort medium.
4. **Reuse line buffers** (a small pool instead of a new `Vec` per event). **[low-end]** Impact very low, effort small.
5. **Write the log next to the exe even in a dev checkout** by allowing an explicit opt-in to bypass the source-tree check for logs only. **[maintainability]** Impact low, effort small.

## Related
- [[larp-core - config, policy, switches and keyboard pad]]
- [[larp-loader - crash]], [[larp-loader - threads]]
- [[larp-tracy - Tracy profiler hooks]] (the other diagnostics tool)
