---
crate: larp-loader
files:
  - crates/larp-loader/src/crash.rs (1558 lines)
lines: 1558
tags: [audit, audit/larp-loader, topic/crash, topic/exceptions, topic/diagnostics]
aliases: [crash log, crashes.log, crash handler, vectored exception handler, VEH, unhandled exception filter, first-chance exception, title said, C++ exception thrown, access violation report, stack trace, monitorx, mwaitx, clwb loop, extrq, insertq, panic log]
---
# Crash reporter (and the fallback for AMD-only instructions)

**In one paragraph:** When game code crashes, this file names the exact place it happened (`module+offset`), the registers, up to 40 stack frames, what kind of memory was touched, the name and message of a thrown C++ exception, and the game's last 8 debug messages, and appends it to `crashes.log` in the data folder (`<data>/7952987A/crashes.log`). It also sits in the exception path before anything else and quietly "finishes" a few AMD-only CPU instructions the game uses when the PC's CPU lacks them, so the game can keep going. It is written very defensively: a crashing thread may hold the memory allocator's lock, so the report path uses fixed-size stack buffers and never allocates.

## At a glance
| | |
|---|---|
| Job | Report fatal exceptions and panics; emulate monitorx/mwaitx/clwb/SSE4a when the CPU lacks them; route exceptions to the parachute guard and console instruction emulator |
| Runs on | Whatever thread raised the exception, synchronously, before the game's own handlers |
| Hot path? | Only if the game raises exceptions often. On the owner's Ryzen 5600G the instruction fallbacks never fire (the CPU has these instructions natively) |
| Depends on | [[larp-loader - console CPU instruction emulation (clzero, clwb, SSE4a)]], [[larp-loader - title-specific fixes (parachute, R2 notch, PS5 rumble)]] (`parachute_guard::recover`), `larp-core` logging |
| Used by | `apps/larp/src/run.rs:264-272` (installs it, sets `crashes.log`), `apps/larp/src/main.rs:329,341` (`report_unhandled_crashes` for offline shader tools), `larp-hle` kernel module (`report_unhandled`, `note_title_output`, `locate`, `log_crash`), [[larp-loader - diagnostics (stack dumps, TLS write watch)]] |

## How it works

### Installation
- `report_crashes()` (`crash.rs:152-159`) adds a vectored exception handler at the back of the list (`AddVectoredExceptionHandler(0, …)`) and installs the unhandled-exception filter. In diagnostics builds it also installs the TLS write watch.
- `report_unhandled_crashes()` (`crash.rs:140-149`) installs only the final filter: used by tools that run the GPU code without loading the game, so nothing is emulated during offline shader compilation.
- `log_crashes_to(path)` (`crash.rs:42-58`) remembers the crash-log path, opens an append handle **now** (opening later can allocate; `crash.rs:37-38`), and installs a panic hook that flushes logging and appends `larp: panic on thread NAME: …` plus the game's last messages.
- `log_crash(text)` (`crash.rs:62-67`) is for failures that are not exceptions (for example an unimplemented import before `abort`).

### What the vectored handler does, in order (`handler`, `crash.rs:409-435`)
1. Access violation: ask the parachute guard whether it is the known 1.0.2.1 parachute-mission fault it can recover (`crash.rs:412-417`). Only active with `LARP_PARACHUTE_GUARD=1`.
2. Illegal instruction: ask `console_insn::emulate` (clzero, rdpru, rdpid, monitorx, mwaitx, clwb, extrq, insertq) (`crash.rs:419-425`).
3. Fallback `emulate_amd_only` (`crash.rs:174-225`):
   - `monitorx` (`0F 01 FA`) is skipped; `mwaitx` (`0F 01 FB`) becomes a `yield_now` (`crash.rs:195-196`, `crash.rs:222`). These are "wait for memory to change" hints, so a spin loop still works.
   - A whole `clwb` write-back loop (`clwb [base]; add base,0x40; cmp base,limit; jbe top`) is finished in one exception (`crash.rs:198-209`, recogniser `clwb_loop` at `crash.rs:288-324`, end calculation `clwb_loop_end` at `crash.rs:278-286` which refuses to do it if the add would wrap past 2^64). The comment notes one exception costs about a microsecond and the game writes back whole buffers this way while loading (`crash.rs:265-267`).
   - A single `clwb` is stepped over: a PC's memory is coherent, so the cache write-back has nothing to do (`crash.rs:210-214`, `clwb_len` at `crash.rs:230-253`).
   - SSE4a `extrq`/`insertq` are computed on the saved XMM registers (`crash.rs:215-219`, `sse4a` at `crash.rs:364-407`).
   - `clzero` is deliberately left alone here: the checked emulator may have refused it because the line is not writable (`crash.rs:171-172`, test `crash.rs:1061-1094`).
   - Every read stays inside the faulting instruction's 4 KiB page (`crash.rs:187-193`), because the next page may be unmapped.
4. If the exception is one of the six "fatal" kinds (access violation, illegal/privileged instruction, divide by zero, stack overflow, breakpoint, `crash.rs:162-169`), print a **first-chance** report to stderr only (`crash.rs:430-433`). It still returns "continue search", so the game's own handlers may still catch it.

### The unhandled-exception report (`report_unhandled`, `crash.rs:442-446`)
Called by the filter, and by the HLE kernel module ahead of the game's own filter. It first waits up to 150 ms for the async logger to drain without taking locks (`crash.rs:443`), then `report` (`crash.rs:764-791`):
- Writes a header `unix time N, process PID` to the file (`crash.rs:84-91`).
- Writes everything twice, **file first, then stderr** (`report_to_sinks`, `crash.rs:703-712`), so a blocked or closed stderr pipe can never stop the file copy (tests `crash.rs:1380-1417`). Stderr is written with raw `WriteFile` to bypass Rust's stdio lock (`SehStderr`, `crash.rs:660-699`).
- For a stack overflow, only one short line (`crash.rs:776-788`).
- Otherwise `report_details` (`crash.rs:794-892`):
  - `larp: unhandled exception 0xCODE at module+0xOFFSET` plus detail: for access violations `(read|write|execute ADDRESS: what is there)` using `memory_at` (`crash.rs:1013-1048`: nothing mapped / reserved never committed / guard page / protection, with the module name for image pages); for MSVC C++ throws `(C++ TYPE thrown)` with value or `std::exception` message (`thrown`, `throw_detail`, `crash.rs:586-658`); for illegal instructions the raw bytes (`instruction_bytes`, `crash.rs:535-547`).
  - Two register lines (`crash.rs:827-856`).
  - Up to 40 frames `#N module+rva` (`MAX_FRAMES`, `crash.rs:33`; `walk_frames`, `crash.rs:924-972`), using Windows' unwind tables (which exist for the game too, because it was loaded as a real module) and treating code without unwind data as a leaf (return address at `rsp`). The walk stops at the thread's stack bounds and checks every stack read with `ReadProcessMemory` (`crash.rs:933-950`).
  - For a breakpoint (the game's `int3` assertions) the contents of the game's thread-local block at +0x180..+0x1C8, read safely (`report_tls`, `crash.rs:721-760`), and in diagnostics builds the TLS write watch summary (`crash.rs:874-885`).
  - The last 8 debug messages the game printed (`note_title_output`, `crash.rs:99-108`), each line prefixed `  title said: ` so a continuation can never look like a new fault header (`crash.rs:119-135`). Skipped if another thread holds the lock (`try_lock`, `crash.rs:887`).
- All formatting goes through `Text<N>`, a fixed-size UTF-8 stack buffer that truncates on a character boundary (`crash.rs:476-532`). All reads of possibly stale pointers go through `diagnostic_read` (`ReadProcessMemory`, `crash.rs:450-469`).

### Public helpers
- `locate(address)` -> `"module.dll+0x1234"` or the bare address (`crash.rs:975-1006`). Used by stack dumps and the kernel module.
- `unwind_into` (`crash.rs:915-922`) unwinds any suspended thread into a pre-allocated buffer (no allocation while another thread may be frozen holding the heap lock).

## File by file
- **crash.rs** - everything above, plus two test modules: `clwb_loop_tests` (`crash.rs:1050-1228`: clzero left to the checked emulator, clwb loop overflow edge cases, instructions at the very end of a page with the next page reserved, SSE4a needing all immediate bytes, clwb length decoding) and `report_tests` (`crash.rs:1230-1558`: a child-process test with a counting global allocator proving `report_unhandled` makes **zero heap allocations** for AV, C++, illegal-instruction, stack-overflow and heap-corruption codes (`crash.rs:1256-1311`); TLS block formatting; leaf unwinding; title-output quoting; file-before-stderr ordering; closed pipe; C++ type and message extraction including Boost-style later bases, negative displacements, virtual bases, rethrows and damaged objects; reads at the last accessible byte).

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `report_crashes` | `crash.rs:152` | Install VEH + filter (+ TLS watch in diagnostics) |
| `report_unhandled_crashes` | `crash.rs:140` | Filter only, for offline tools |
| `log_crashes_to` | `crash.rs:42` | Set `crashes.log`, panic hook |
| `log_crash` | `crash.rs:62` | Append a non-exception failure |
| `note_title_output` | `crash.rs:99` | Keep the game's last 8 debug messages |
| `handler` | `crash.rs:409` | The vectored handler (dispatch order above) |
| `emulate_amd_only` | `crash.rs:174` | monitorx, mwaitx, clwb, clwb loop, SSE4a |
| `report_unhandled` | `crash.rs:442` | Final report to file and stderr |
| `report_details` | `crash.rs:794` | Builds the report lines |
| `thrown` / `throw_detail` | `crash.rs:586`, `crash.rs:599` | Name of a thrown MSVC C++ exception and its message |
| `memory_at` | `crash.rs:1013` | Describe the memory at a faulting address |
| `walk_frames` / `unwind_into` | `crash.rs:924`, `crash.rs:915` | Stack walk without allocation |
| `locate` | `crash.rs:975` | `module+rva` |
| `Text<N>` | `crash.rs:478` | Fixed-size formatting buffer |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `LARP_PARACHUTE_GUARD` | unset | `1` lets the handler recover the known parachute-mission fault | `apps/larp/src/run.rs:265` (not in this file) |
| `MAX_FRAMES` | 40 | Frames per report | `crash.rs:33` |
| `SAID_MESSAGES` | 8 | Game debug messages kept for reports | `crash.rs:96` |
| Log drain wait | 150 ms | How long the final report waits for the async logger | `crash.rs:443` |
| Test-only: `LARP_TEST_SEH_LOG`, `LARP_SYNC_LOG`, `LARP_LOG`, `LARP_LOG_FILE` | | Set by the allocation test for its child process | `crash.rs:1259-1268` |

## Log messages
These go to `crashes.log` (in the data folder; the issue template points users to `7952987A/crashes.log`) and/or stderr (which the launcher shows in its log):
- `larp: first-chance exception 0xc0000005 at module+0x…` - stderr only. Not necessarily a crash: the game or Windows may handle it.
- `larp: unhandled exception 0xCODE at module+0x… (read 0x…: nothing mapped there)` - the real crash. The part in brackets tells the likely cause: *nothing mapped* (wild pointer), *reserved, never committed* (allocation that failed to commit, often out of memory), *a guard page* (stack overrun), *read-only* / *read-execute* (write to code or constants).
- `(C++ .?AVruntime_error@std@@: message thrown)` / `(C++ .J = 0x8007000e thrown)` - an uncaught C++ exception. `.J` with `0x8007000e` is an HRESULT meaning E_OUTOFMEMORY.
- `  rax … rbx …`, `  r8 …` - registers. `  #0  module+0x…` - frames.
- `  the title's thread-local block at 0x…, +0x180 to +0x1c8: …` - only at game assertions.
- `  title said: …` - the game's own last debug output; often states the reason.
- `larp: panic on thread NAME: …` - a bug in VODKA's Rust code.
- `unix time N, process PID` - header of each entry.

## Performance
- Nothing here runs per frame unless the game raises exceptions. Each exception that reaches the handler costs on the order of a microsecond in Windows dispatch alone (`crash.rs:265-266`); the first-chance report adds unwinding and module lookups (tens of microseconds or more) and a synchronous `WriteFile` to stderr.
- On the owner's Ryzen 5 5600G (Zen 3), monitorx/mwaitx, clwb, SSE4a and clzero exist in hardware, so `emulate_amd_only` and the console-instruction emulator should never run. You can confirm: `launcher.log` should have no `console instruction: emulating` lines. (These instructions are listed in AMD's Zen 3 feature set; high confidence, but verify with the log.)
- The report path uses several large stack buffers (`Text<3200>`, `Text<2100>`, `Text<4096>`, `crash.rs:804-889`), a few KiB of stack. A stack overflow is handled with a one-line report to avoid exhausting it (`crash.rs:775-788`).

## Risks, bugs and oddities
- **Every first-chance access violation and breakpoint is printed** (`crash.rs:430-433`), even ones the game or Windows handles on purpose. If the game used exceptions as normal control flow in a hot loop this would add stalls and flood the log. No rate limit. Confidence: medium (depends on the game's behaviour; not observed here).
- **The handler is added last in the vectored list** (`AddVectoredExceptionHandler(0, …)`, `crash.rs:154`), while the TLS watch is added first (`tls_watch.rs:138`). Any other vectored handler added ahead (by a mod, overlay or driver) sees exceptions first and might swallow an illegal instruction before it is emulated (only relevant on CPUs lacking the instructions). Low.
- **`title_output()` uses `try_lock`** (`crash.rs:113`); if the faulting thread itself held `SAID` (for example it crashed inside `note_title_output`), the messages are silently skipped. By design. Low.
- **`emulate_amd_only` handles `0F 01 FA/FB` by prefix match only** (`crash.rs:194-196`) without checking for prefixes such as `66` or REX before them; an odd encoding would not match and fall through to a crash report. Low.
- `GetModuleFileNameW` buffer is 260 wide chars (`crash.rs:996`); very long install paths truncate the module name (it then shows the tail). Low.

## How it could be improved
1. **Rate-limit or de-duplicate first-chance reports** (for example the first 16 per address, then a counter), so a game that raises many handled exceptions cannot stutter from report formatting. **[stutter] [stability]** impact low-medium, effort small.
2. **Add a one-line "what to do" hint** after common patterns (`reserved, never committed` -> probably out of memory; `0x8007000e` -> out of memory), aimed at players reading `crashes.log`. With the owner's ~96% VRAM use this is likely the most common crash class. **[stability]** impact medium, effort small.
3. **Record GPU memory state in the crash header** (DXGI budget/usage are already queried elsewhere) when the crash is an out-of-memory type. Needs a lock-free snapshot kept by the GPU crate. **[stability] [low-end]** impact medium, effort medium.
4. **Write a minidump on unhandled exceptions** (`MiniDumpWriteDump` from a helper thread) for deeper post-mortems; today only text is kept. **[stability]** impact medium, effort medium.

## Related
- [[larp-loader - console CPU instruction emulation (clzero, clwb, SSE4a)]]
- [[larp-loader - title-specific fixes (parachute, R2 notch, PS5 rumble)]]
- [[larp-loader - diagnostics (stack dumps, TLS write watch)]]
- [[larp-loader - loading pipeline (prepare, map, bind, start)]]
- [[larp-hle - kernel]]
