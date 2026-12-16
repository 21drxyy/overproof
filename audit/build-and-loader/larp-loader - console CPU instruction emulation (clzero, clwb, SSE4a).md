---
crate: larp-loader
files:
  - crates/larp-loader/src/console_insn.rs (1417 lines)
lines: 1417
tags: [audit, audit/larp-loader, topic/cpu, topic/exceptions, topic/startup]
aliases: [clzero, clzero loop, clzero thunk, rdpru, rdpid, monitorx, mwaitx, clwb, extrq, insertq, SSE4a, illegal instruction, Intel CPU support, LARP_PATCH_CLZERO, LARP_CLZERO_STATS, clzero thunk stats, console instructions]
---
# Console CPU instructions done in software (for CPUs that lack them)

**In one paragraph:** The game was compiled for the console's AMD Zen 2 processor and uses a handful of AMD-only or newer instructions (`clzero`, `rdpru`, `monitorx`, `mwaitx`, SSE4a `extrq`/`insertq`, `rdpid`, `clwb`). On a CPU without one of them (mainly Intel CPUs, and older chips for `rdpid`/`clwb`), the instruction raises an "illegal instruction" exception. This file catches that, does the instruction's work on the saved registers, and continues the game after it. Because the game zeroes memory with a `clzero` loop all through every frame (one exception per 64-byte line would be ruinous), it also rewrites those loops at load time into calls to fast native zeroing code when the CPU lacks `clzero`. **On the owner's Ryzen 5 5600G (Zen 3) all of these instructions exist in hardware, so none of this code runs.**

## At a glance
| | |
|---|---|
| Job | Emulate missing console CPU instructions; pre-patch `clzero` loops into native thunks on CPUs without CLZERO |
| Runs on | Load: the launching thread (patching). Runtime: any game thread that hits an illegal instruction, inside the exception handler |
| Hot path? | Yes on Intel CPUs (every frame zeroes memory with `clzero`); no on AMD Zen CPUs like the owner's |
| Depends on | `iced-x86` decoder, `crate::tls::near_block` |
| Used by | [[larp-loader - crash reporter and AMD instruction fallbacks]] (`handler` calls `emulate`), [[larp-loader - loading pipeline (prepare, map, bind, start)]] (`load` calls `patch_clzero_loops`) |

## How it works

### Recognising the instruction (`classify`, `console_insn.rs:157-233`)
The handler copies up to 64 bytes from the faulting address, but only up to the end of its 4 KiB page (`console_insn.rs:509-512`); if the decode is cut short and the next page is readable, it reads the full window (`console_insn.rs:514-519`; "is the next page readable" is asked once per address and thread and remembered 4,096 times, `Answers`, `console_insn.rs:436-473`, `next_page_readable` at `console_insn.rs:763-793`). It decodes with `iced-x86` into one of the `Op` kinds (`console_insn.rs:74-114`):
- `Clzero` (64-bit or 32-bit address), and `ZeroLoop`: the game's exact loop `clzero; add rax,40h; cmp rax,limit; jb back` (`zero_loop`, `console_insn.rs:251-294`).
- `Rdpru`, `Rdpid`, `Monitorx`, `Mwaitx`, `Clwb`, `Extrq`, `Insertq`.
- `Replaced`: a 2-byte short jump that another thread just wrote over a `clwb` (see below), so a thread that faulted on the old bytes simply resumes.

### Doing the work (`apply`, `console_insn.rs:553-648`)
- **clzero**: zeroes the 64-byte line holding RAX, but only after checking the memory is committed and writable (`writable_end`, `console_insn.rs:733-758`). If not writable it refuses, and the exception continues as a real crash (a real CPU would fault too). Writable regions are remembered per thread in 4 slots for 4,096 uses each (`Regions`, `console_insn.rs:397-434`, `REGION_USES` at `console_insn.rs:55`) because `VirtualQuery` "takes milliseconds in the title's large heaps" (`console_insn.rs:16-19`).
- **zero loop**: the whole loop is done in one exception, region by region, up to 1 GiB per exception (`ZERO_BUDGET`, `console_insn.rs:52`; `zero`, `console_insn.rs:659-691`; loop arithmetic with exact flags in `zero_loop_run`, `console_insn.rs:377-395`, and `cmp_flags`, `console_insn.rs:336-358`).
- **rdpru**: returns `QueryPerformanceCounter` for MPERF/APERF (ECX 0 or 1) and 0 otherwise (`console_insn.rs:576-588`). (These are AMD performance counters; QPC is a stand-in, so the game sees a fixed-rate counter.)
- **rdpid**: returns `GetCurrentProcessorNumber()` (`console_insn.rs:589-594`).
- **monitorx**: nothing. **mwaitx**: one `spin_loop` hint (`console_insn.rs:595-596`).
- **clwb**: on a PC nothing needs writing back. To avoid faulting again on every pass, the first two bytes are replaced with a short jump over the instruction, written with one atomic 8-byte store so other threads see either the old or new code (`jump_over`, `console_insn.rs:808-839`). Only one thread replaces at a time (`REPLACING`, `console_insn.rs:495`). If the 2 bytes straddle an 8-byte word, or the page cannot be made writable, the plain encoding is left for the crash module's loop fast path instead (`console_insn.rs:597-609`).
- **extrq/insertq**: bit-field extract/insert on the saved XMM registers (`console_insn.rs:610-643`, maths in `extrq`/`insertq`/`field_of`, `console_insn.rs:306-333`).
Logs the first occurrence of each kind (`console instruction: emulating NAME`) and, from 65,536 emulations, a summary at every power of two (`console_insn.rs:525-543`).

### Load-time patching of zeroing loops (`patch_clzero_loops`, `console_insn.rs:1131-1195`)
Called from `load` for every mapped image.
1. If the CPU has CLZERO (CPUID 0x80000008 EBX bit 0, `host_has_clzero`, `console_insn.rs:879-893`) it returns at once (`console_insn.rs:1135-1137`). **This is the owner's case.**
2. Optionally starts a stats thread (`LARP_CLZERO_STATS`, below).
3. If `LARP_PATCH_CLZERO` is `0`/`off`, stops (`console_insn.rs:898-905`).
4. Scans executable sections for `0F 01 FC` not preceded by `67` (address-size prefix), decodes the loop and records (offset, length, limit register) (`find_zero_loops`, `console_insn.rs:1077-1101`).
5. Emits 15 native thunks (one per limit register except RAX and RSP), 128 bytes apart, on a page near the image (`emit_zero_thunks`, `console_insn.rs:1047-1074`). Each thunk (`build_zero_loop_thunk`, `console_insn.rs:995-1044`): if RAX is 64-byte aligned, a loop of eight 8-byte `mov [rax+n], 0` stores, `add rax,40h; cmp rax,limit; jb`; otherwise falls back to the original `clzero` loop (which then traps and is emulated). With stats on, each path bumps a `lock inc` counter on a second page.
6. Overwrites each loop with `call thunk` plus multi-byte NOPs (`patch_zero_loop_sites`, `console_insn.rs:1104-1121`, `fill_nops`, `console_insn.rs:964-981`). Logs `clzero: patched zeroing loops into native thunks` with the count.

## File by file
- **console_insn.rs** - all of the above. Tests (`console_insn.rs:1197-1417`, Windows only): emulated `clzero` on a copy-on-write view zeroes only the private copy (`:1202`); every thunk variant decodes cleanly and its stats counters point at the right offsets (`:1247`); the site finder skips the 32-bit-address form and patches the right bytes (`:1293`); a native thunk zeroes exactly the aligned range and preserves other registers and flags (`:1321`); the unaligned fallback goes through `emulate` correctly on any CPU (`:1363`).

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `emulate` | `console_insn.rs:506` | Entry from the exception handler; -1 = handled, 0 = not ours |
| `classify` | `console_insn.rs:157` | Decode the faulting bytes into an `Op` |
| `apply` | `console_insn.rs:553` | Do the instruction's work on the CONTEXT |
| `zero` / `zero_loop_run` | `console_insn.rs:659`, `:377` | Finish a whole clzero loop in one exception |
| `writable_end` | `console_insn.rs:733` | Cached "may this be written" check |
| `jump_over` | `console_insn.rs:808` | Atomically replace a `clwb` with a short jump |
| `patch_clzero_loops` | `console_insn.rs:1131` | Load-time loop rewrite (only without CLZERO) |
| `build_zero_loop_thunk` | `console_insn.rs:995` | Native zeroing thunk generator |
| `clzero_thunk_stats` | `console_insn.rs:858` | (aligned hits, unaligned fallbacks) |
| `host_has_clzero` | `console_insn.rs:879` | CPUID check |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `LARP_PATCH_CLZERO` | on (only matters without CLZERO) | `0` or `off` disables the load-time loop rewrite | `console_insn.rs:898-905` |
| `LARP_CLZERO_STATS` | off | `1/on/true/yes` adds counters to the thunks and starts a `clzero-stats` thread logging every 10 s | `console_insn.rs:908-918`, `:926-961` |
| `diagnostics` feature | off | Also turns on thunk counters | `console_insn.rs:921-923` |
| `ZERO_BUDGET` | 1 GiB | Most bytes one exception zeroes | `console_insn.rs:52` |
| `REGION_USES` / `ANSWER_USES` | 4096 | Re-check Windows after this many cached answers | `console_insn.rs:55`, `:437` |
| `REPORT_FROM` | 65,536 | First emulation count that logs a summary | `console_insn.rs:62` |

## Log messages
- `console instruction: emulating clzero|clzero loop|rdpru|rdpid|monitorx|mwaitx|clwb|extrq|insertq|replaced clwb` (debug, once per kind) - your CPU lacks that instruction. **Should never appear on a Ryzen 5000.**
- `console instructions emulated=N memory_queries=… zeroed_mib=… thunk_aligned=… thunk_unaligned=…` (debug) - running totals at 65,536, 131,072, …
- `clzero: patched zeroing loops into native thunks patched=N stats=…` (info) - load-time rewrite on a CPU without CLZERO.
- `clzero thunk stats aligned_hits=… unaligned_fallbacks=… aligned_pct=… veh_emulated=… veh_queries=…` (info, every 10 s with `LARP_CLZERO_STATS`).

## Performance
- **Owner's PC: zero cost.** Zen 3 has every instruction listed, so no exception is raised and `patch_clzero_loops` returns at its first check.
- On Intel CPUs: each emulated instruction costs a full exception (about a microsecond of Windows dispatch, per `crash.rs:265`). The load-time patch removes almost all of that for zeroing loops; an unaligned start falls back to traps. The thunk uses plain stores, which pull lines into cache (unlike `clzero`), so it is somewhat heavier on memory bandwidth than the console's instruction.
- No allocation or blocking on the exception path except the first `VirtualQuery` per region (`console_insn.rs:20-21`).

## Risks, bugs and oddities
- **Runtime code modification for `clwb`** (`jump_over`, `console_insn.rs:808-839`) writes into game code while other threads run it. The single atomic store makes it safe on x86 as designed, but it changes the page protection briefly, which anti-tamper or a debugger could notice. Not relevant to the owner's CPU. Low.
- **The patched thunk is called with `call`**, pushing a return address below RSP where the original loop did not touch the stack. Windows x64 has no red zone, so this is valid, but the thunk has no unwind data, so a crash inside it shows a confusing stack. Low.
- **rdpru returns QPC** (`console_insn.rs:576-588`) instead of real APERF/MPERF ratios. If the game used it for CPU-frequency estimation it would get a constant ratio. Low (Intel-only path).
- `LARP_PATCH_CLZERO` is read through `is_none_or`: any value other than `0`/`off` (even `false` or `no`) leaves patching **on** (`console_insn.rs:899-904`), unlike `LARP_CLZERO_STATS`, which accepts `true/yes`. Inconsistent. Low.

## How it could be improved
1. **Log one info line at start saying which console instructions the host has natively** (CPUID once), so support threads can rule this whole area in or out from `launcher.log`. **[maintainability]** impact low, effort small.
2. **Use non-temporal stores (`movntdq`) or `rep stosb` in the aligned thunk** to behave more like `clzero` and not evict useful cache lines on Intel hosts. **[low-end]** impact low (Intel only), effort small.
3. **Make the boolean env parsing consistent** across `LARP_PATCH_CLZERO` and `LARP_CLZERO_STATS`. **[maintainability]** impact low, effort small.

## Related
- [[larp-loader - crash reporter and AMD instruction fallbacks]]
- [[larp-loader - loading pipeline (prepare, map, bind, start)]]
