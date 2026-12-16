---
crate: larp-loader
files:
  - crates/larp-loader/src/stacks.rs (192 lines)
  - crates/larp-loader/src/tls_watch.rs (392 lines)
lines: 584
tags: [audit, audit/larp-loader, topic/diagnostics, topic/debugging]
aliases: [LARP_STACKS, stack dump, thread dump, where is every thread, hang debugging, TLS write watch, debug registers, DR0 DR7, data breakpoint, tls_watch_counts, diagnostics build]
---
# Diagnostics: scheduled stack dumps and the TLS write watch

**In one paragraph:** Two debugging aids. **Stack dumps** print every thread's name, start address, priority and call stack (as `module+offset`) to stderr, either on demand (`dump_stacks`, used by the GPU stall detector and pipeline waits) or on a schedule given by `LARP_STACKS` in diagnostics builds - the tool for "what is the game waiting on when it hangs". The **TLS write watch** (diagnostics builds only) uses the CPU's hardware debug registers to catch whoever writes a non-pointer value into three words of the game's per-thread block; it was written to hunt one specific memory-corruption bug and its own comment says to delete it once the culprit is found.

## At a glance
| | |
|---|---|
| Job | Show where every thread is; catch a specific corrupting write |
| Runs on | Stacks: a scheduler thread, or the caller's thread. Watch: each game thread arms itself; the handler runs on the writing thread |
| Hot path? | No. The watch fires only on writes to three words per thread (diagnostics builds only) |
| Depends on | [[larp-loader - crash reporter and AMD instruction fallbacks]] (`locate`, `unwind_into`, `Aligned16`), `title_tls_index` |
| Used by | `apps/larp/src/run.rs:277, 502` (dumps), `crates/larp-gpu/src/pipeline.rs:1323`, `crates/larp-gpu/src/stall.rs:293` (dumps on stalls); watch armed from `windows.rs:493-494`, `threads.rs:266-269`, installed by `crash.rs:157-158` |

## How it works

### Stack dumps (`stacks.rs`)
- `dump_stacks_on_schedule` (`stacks.rs:27-44`) reads `LARP_STACKS=<seconds>[,<seconds>…]`, sorts the times and starts a thread that calls `dump_stacks` at each one. It is only called from the diagnostics build (`apps/larp/src/run.rs:499-503`).
- `dump_stacks` (`stacks.rs:64-118`) snapshots all threads of the process, prints `larp: stacks of N threads`, then for each other thread: opens it, reads its stack bounds from the TEB (`stacks.rs:144-146`), suspends it **only** while its context is read and unwound into a pre-allocated buffer (`stacks.rs:153-161`; the frozen thread might hold the heap lock), resumes it, and prints `thread ID "name" start module+rva priority P (base B)` followed by up to 40 frames.

### TLS write watch (`tls_watch.rs`, `#[cfg(feature = "diagnostics")]`)
- Problem (`tls_watch.rs:1-6`): a game job frees a pointer read from one of three per-thread list words (+0x188, +0x198, +0x1A8 of the game's TLS block, `tls_watch.rs:50`) and finds a small non-pointer value there.
- `install` (`tls_watch.rs:128-140`) allocates a dynamic TLS slot for per-thread state and adds a vectored handler **first** in the list.
- `arm_this_thread` (`tls_watch.rs:205-257`) sets DR0-DR2 to the three words, "break on 8-byte write", via `SetThreadContext` on itself; reads them back; then writes each word with its own value to prove each fires exactly once. Thread state: never armed / testing / armed / not set / not firing (`tls_watch.rs:74-85`). On Wine this can fail when the process is already traced (`tls_watch.rs:29-33`).
- `on_exception` (`tls_watch.rs:259-318`) handles only single-step exceptions whose DR6 bits match our registers, counts hits per word (20-bit counters packed in the TLS slot value), and when the new value is non-zero and below 0x10000 logs (first 16 times) `TLS write watch: thread T wrote V to its title block +0x…; the writing instruction is the one before module+rva …; return addresses: …` (`log_small`, `tls_watch.rs:321-336`).
- `at_assertion` (`tls_watch.rs:356-392`) and `tls_watch_counts` (`tls_watch.rs:116-124`) feed the crash report at a game assertion.
- Test (`tls_watch.rs:343-353`): only small non-zero values in the three watched offsets count.

## File by file
- **stacks.rs** - `dump_stacks` and `dump_stacks_on_schedule`. No tests.
- **tls_watch.rs** - hardware write watch, its handler, counters and crash-report text; 1 test. Compiled only with the `diagnostics` feature (`lib.rs:41-42`).

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `dump_stacks` | `stacks.rs:64` | Print every thread's stack to stderr |
| `dump_stacks_on_schedule` | `stacks.rs:27` | `LARP_STACKS` scheduler |
| `frames_of` | `stacks.rs:121` | Suspend, read context, unwind, resume |
| `tls_watch::install` / `arm_this_thread` | `tls_watch.rs:128`, `:205` | Set up the watch |
| `on_exception` | `tls_watch.rs:259` | Count and log watched writes |
| `TlsWatchCounts` / `tls_watch_counts` | `tls_watch.rs:100`, `:116` | Process-wide counters |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `LARP_STACKS` | unset | Comma-separated seconds from start at which to dump all stacks (diagnostics build only) | `stacks.rs:28` |
| `diagnostics` feature | off | Compiles the watch and the scheduled dumps | `lib.rs:41`, `apps/larp/src/run.rs:500` |
| `LOGGED_SMALL` | 16 | Small-value writes logged | `tls_watch.rs:54` |

## Log messages
- `larp: stacks of N threads` then `  thread … start … priority …` and `    #N module+rva` (stderr).
- `TLS write watch: armed (the first thread)` / `… did not read back as set …` / `… test writes did not all fire` (debug).
- `TLS write watch: thread … wrote 0x… to its title block +0x…` (warn) - the culprit's location.

## Performance
None in release builds (the watch is not compiled; dumps only run when something calls them, for example the GPU stall detector). A dump suspends threads one at a time for microseconds each.

## Risks, bugs and oddities
- **Possible deadlock in `dump_stacks`:** while a thread is suspended, `unwind_into` calls `RtlLookupFunctionEntry`, which can take the process's function-table lock; if the suspended thread held it, the dumper waits forever. The comment acknowledges "besides the unwinder's own" lock (`stacks.rs:150-152`). Low-medium (diagnostic path, but also called on GPU stalls).
- The watch's own comment marks it as temporary (`tls_watch.rs:5-6`). Dead code risk. Low.
- Debug registers set by the watch can conflict with a real debugger's hardware breakpoints. Low.

## How it could be improved
1. **Allow `LARP_STACKS` (or a hotkey) in release builds**, since hangs are reported by ordinary players who do not run diagnostics builds. **[stability]** impact medium, effort small.
2. **Write dumps to the crash log as well as stderr** so they survive a closed launcher pipe. **[stability]** impact low, effort small.
3. **Remove the TLS write watch** once the bug it hunts is resolved. **[maintainability]** impact low, effort small.

## Related
- [[larp-loader - crash reporter and AMD instruction fallbacks]]
- [[larp-gpu - stall detection]]
