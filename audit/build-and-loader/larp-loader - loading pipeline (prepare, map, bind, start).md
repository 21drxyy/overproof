---
crate: larp-loader
files:
  - crates/larp-loader/Cargo.toml (39 lines)
  - crates/larp-loader/src/lib.rs (71 lines)
  - crates/larp-loader/src/prepare.rs (263 lines)
  - crates/larp-loader/src/windows.rs (551 lines)
  - crates/larp-loader/src/resolve.rs (33 lines)
  - crates/larp-loader/src/thunks.rs (142 lines)
  - crates/larp-loader/src/tls.rs (191 lines)
  - crates/larp-loader/src/threads.rs (377 lines)
  - crates/larp-loader/src/hooks.rs (24 lines)
lines: 1691
tags: [audit, audit/larp-loader, topic/loader, topic/startup, topic/tls, topic/imports]
aliases: [game loader, exe loader, title loader, import binding, IAT, unimplemented import, TLS redirect, static TLS, DllMain, thread notices, process exit, watchdog heartbeat, larp-image dll, title-main thread, prepared image]
---
# How the game executable is loaded, bound and started

**In one paragraph:** The Xbox Series game executable is ordinary 64-bit x86 machine code for an AMD Zen 2 CPU, so a PC can run it directly; what is missing is the console's operating system. This part of `larp-loader` makes a lightly edited copy of the game's `.exe` that Windows will load like a DLL *without running anything*, maps it into VODKA's own process, fills in every function the game imports (with VODKA's own console-API replacements, real Windows functions, or the game's own DLLs), fixes up the way the game finds its thread-local data, and then starts the game's entry point on a thread with the stack size the game asked for. From then on it forwards every "a thread started / ended" notice to the game code, and handles orderly process exit.

## At a glance
| | |
|---|---|
| Job | Turn the title's exe into a loaded, bound, runnable module; start it; deliver thread notices; shut down cleanly |
| Runs on | The launching thread at start-up (prepare, load, bind); a new `title-main` thread for the entry point; every thread's start/end (TLS callback); once at process exit |
| Hot path? | No for loading (once per launch). The TLS callback `on_thread` runs on every thread start and end, which is rare after start-up |
| Depends on | `larp-pe` (PE parser, `ImageInfo`), `larp-core` (`ensure_outside_repo`, logging), [[larp-loader - console CPU instruction emulation (clzero, clwb, SSE4a)]], [[larp-loader - crash reporter and AMD instruction fallbacks]] |
| Used by | `apps/larp/src/run.rs` (the `vodka.exe run` command), `larp-hle` (kernel module calls `disable_thread_calls`, `log_crash`, `note_title_output`), `larp-gpu` (watchdog heartbeat) |

## How it works

### 0. Crate map (`lib.rs`)
`crates/larp-loader/src/lib.rs:1-22` is the best plain summary of the whole crate: prepare a patched copy, load it as a real module, map the title's own DLLs, bind every import through an `ImportResolver`, then run DLL init, TLS callbacks and the entry point. `lib.rs:24-43` lists the modules; `tls_watch` only exists with the `diagnostics` feature (`lib.rs:41-42`). `lib.rs:45-66` is the public API that `apps/larp` uses. `DLL_PROCESS_ATTACH = 1`, `DLL_PROCESS_DETACH = 0` (`lib.rs:68-71`).

### 1. Prepare a copy Windows maps but never runs (`prepare.rs`)
`prepare(original)` (`prepare.rs:44`) parses the original bytes (`ImageInfo::parse`, `prepare.rs:45`) and copies them (`prepare.rs:46`). Then it edits the copy:
- Sets the "this is a DLL" flag (`prepare.rs:52-57`) and zeroes the entry point (`prepare.rs:58`), so Windows calls nothing when it loads it.
- Zeroes the checksum and clears `FORCE_INTEGRITY` (`prepare.rs:59-65`): the copy is no longer signed.
- Points the import directory at its own empty terminator (`prepare.rs:70-81`). A comment explains why it is not simply zeroed: Windows 10 only gives the DLL its static TLS (thread-local storage, per-thread global variables) if an import table is present (`prepare.rs:67-69`). The bound-import directory is wiped (`prepare.rs:82-84`).
- Clears the TLS callback pointer (`prepare.rs:86-96`) so the game's per-thread setup code only runs when VODKA calls it, after imports are bound. Because Windows (and Wine, which always rebases) would "relocate" that zero into a bogus address, the matching base-relocation entry is turned into a no-op (`prepare.rs:97-108`, helper `dir64_relocations` at `prepare.rs:123-162`, which skips sums that would overflow 4 GiB, `prepare.rs:152-157`).
- Records a BLAKE3 hash of the original bytes (`prepare.rs:114`). `file_name()` names the copy `larp-image-<first 16 hex of hash>.dll` (`prepare.rs:29-31`), so each game build gets its own file.

Tests (`prepare.rs:181-263`) build a synthetic PE with separate TLS and relocation sections and check that only the callback-pointer relocation is neutralised (`prepare.rs:235-243`), that an overflowing relocation is skipped alone (`prepare.rs:246-254`) and that an overflowing TLS RVA never matches a low relocation (`prepare.rs:257-262`).

### 2. Write it to the cache folder and load it (`windows.rs::load`)
`load(prepared, dir)` (`windows.rs:55`):
1. Refuses a folder inside the source tree (`windows.rs:56`, `larp_core::ensure_outside_repo`, which looks for the `.larp-root` marker; see [[repo - GitHub automation and workspace config]]).
2. Writes the copy only if it changed (`windows.rs:59`, `write_if_changed` at `windows.rs:187-195`: reads the existing file fully and compares bytes; otherwise writes a `.tmp` and renames it).
3. `LoadLibraryExW` maps it (`windows.rs:64`). On failure the error mentions a missing relocation table (`windows.rs:66-75`).
4. If the image is an exe (not a DLL), redirects its static-TLS accesses (`windows.rs:83-86`, see step 4 below).
5. Patches `clzero` zeroing loops into native code when the CPU lacks CLZERO (`windows.rs:88`, see [[larp-loader - console CPU instruction emulation (clzero, clwb, SSE4a)]]).
6. Logs `image mapped` at debug level with base and preferred base (`windows.rs:89-94`) and registers the image for thread notices (`windows.rs:95`).

Because the copy is a real Windows module, debuggers, profilers, crash dumps and stack walks all see it (`lib.rs:12-13`), and Windows registers its unwind tables, which the crash reporter relies on.

### 3. The game's own DLLs (`load_title_dlls`, `load_title_dll`)
`load_title_dlls` (`windows.rs:103-113`) walks the main image's imports and delay-imports (`windows.rs:138`) and, for each DLL name the caller's `wanted` filter accepts and that exists in the game folder, prepares, loads and recursively maps it, dependencies first (`windows.rs:144-162`). Names are lower-cased and de-duplicated (`windows.rs:151-153`). `load_title_dll` (`windows.rs:119-129`) does the same for a DLL the game loads itself at runtime.

### 4. Binding imports (`resolve.rs`, `windows.rs::bind_imports`, `thunks.rs`)
- `ImportResolver` is a one-method trait: give an address for `dll!symbol` (`resolve.rs:31-33`). The answer is `Found{address, provenance}` or `Missing` (`resolve.rs:17-25`). Provenance is `Hle` (VODKA's console API), `Host` (real Windows function) or `Title` (a DLL the game ships) (`resolve.rs:7-15`).
- `WithTitleDlls` (`windows.rs:165-185`) tries the inner resolver first and then the exports of the game's DLLs.
- `bind_imports` (`windows.rs:229-281`) visits every normal and delay-load import (delay-load is bound eagerly so the game's own delay-load helper never asks Windows, `windows.rs:238-240`), counts hle/host/title (`windows.rs:247-251`), and collects the misses.
- Every missing import gets a 32-byte generated stub (`thunks.rs:3-13`): `mov rcx, site; mov rax, handler; jmp rax`, emitted into one `VirtualAlloc` block made read+execute and leaked for the process life (`thunks.rs:82-141`). The `ImportSite` record (dll, symbol, policy, call counter) is also leaked (`windows.rs:264-269`).
- What a stub does when called is the `UnimplementedPolicy` (`thunks.rs:27-35`): **Trap** (default) logs `unimplemented import: called`, writes `larp: unimplemented import DLL!SYMBOL called` to the crash log, breaks into a debugger if one is attached, then aborts the process (`thunks.rs:55-69`); **ReturnZero** logs `unimplemented import: called, returning 0` once per import and returns 0 (`thunks.rs:49-54`). The app picks the policy from its own option (`apps/larp/src/run.rs:108-111`).
- Slots are written one at a time with `VirtualProtect` to read-write and back, because import tables can sit in sections with different protections (`windows.rs:372-392`).
- Helpers for hooks placed before the game runs: `bound_import`/`hook_import` swap one import slot (`windows.rs:286-311`); `read_pointer`/`write_pointer` check that a slot is inside the image, 8-byte aligned and in a non-code section (`windows.rs:326-370`, errors in `SlotError`, `windows.rs:525-537`); `code_address` checks an RVA is in an executable section (`windows.rs:343-351`).

### 5. Static TLS fix-up for an exe loaded as a DLL (`tls.rs`)
An exe always gets TLS slot 0, so the game reads its thread-local block with `mov reg, gs:[0x58]` then `[reg]` (no index), `tls.rs:1-8`. Loaded as a DLL it gets some other slot. `redirect` (`tls.rs:44-87`):
1. Reads the slot Windows assigned and stores it (`tls.rs:48-53`; public via `title_tls_index()`, `tls.rs:34-37`, used by the replay system, crash reporter and several hooks).
2. If it is 0 nothing is needed (`tls.rs:54-56`).
3. Otherwise builds 16 tiny thunks (one per register) that do `mov r, gs:[0x58]; lea r, [r + index*8]; ret` without touching CPU flags (`tls.rs:121-152`), on a page within ±2 GiB of the image (`near`/`near_block`, `tls.rs:157-191`, which tries addresses 64 KiB apart for up to 1 GiB on each side).
4. Scans every executable section byte by byte for the 9-byte pattern `65 REX 8B ModRM 25 58 00 00 00` and rewrites each hit as `call thunk[reg]` plus a 4-byte NOP (`tls.rs:91-119`). The comment states that this is a byte match, not an instruction decode, verified against a full disassembly of one build: 53,246 hits, all real instruction starts (`tls.rs:98-100`).
5. Sets the image's `_tls_index` variable to 0 (`tls.rs:83-84`), because CRT code reads that and adds it to the array pointer itself.
Logs `static TLS: redirected` with `index` and `patched` (`tls.rs:85`).

`near_block` is shared: detours, the clzero thunks and the data mover all allocate their code/data pages through it.

### 6. Starting the game (`spawn_main`, `attach`, `notify`)
`spawn_main` (`windows.rs:477-510`) starts a thread named `title-main` with the stack size from the PE header (minimum 1 MiB, `windows.rs:485-487`). On it: runs the caller's `on_start` hook, arms the TLS write watch in diagnostics builds (`windows.rs:493-494`), attaches each title DLL in order (TLS callbacks then `DllMain(PROCESS_ATTACH)`, failing if DllMain returns FALSE, `windows.rs:423-430`), runs the exe's TLS callbacks (`windows.rs:500`), registers it for thread notices (`windows.rs:501`) and calls the original entry point (`windows.rs:502-507`). `notify` (`windows.rs:450-467`) is the shared "TLS callbacks then DllMain" routine. `detach` and `unload` (`windows.rs:438-442`, `windows.rs:517-521`) are the reverse.

### 7. Thread start/end notices (`threads.rs`)
The prepared copies have no entry point and no TLS callbacks, so Windows tells them nothing about threads (`threads.rs:1-6`). VODKA's own exe carries a TLS callback in section `.CRT$XLAV`, which sorts ahead of other callbacks (`threads.rs:237-242`). Windows calls it for every thread of the process, whoever created it.
- `on_thread` (`threads.rs:244-283`) ignores everything but thread attach/detach, and everything once the process is exiting. It takes a snapshot of attached images under a mutex (`threads.rs:252-256`), then calls each image's TLS callbacks and DllMain (unless the DLL called `DisableThreadLibraryCalls`) in load order on start and reverse order on end (`threads.rs:270-279`).
- A subtle fix: Rust's standard library sets up its own per-thread state after this callback and aborts if it was touched first. Title code called from here may call VODKA code that logs (and so asks for the thread id). So for threads started by Rust, VODKA's own static TLS block is saved before and restored after the notices (`threads.rs:260-264`, `threads.rs:280-282`, `OwnTls` at `threads.rs:285-328`, `started_by_rust` at `threads.rs:333-336`, `starts_in` at `threads.rs:340-377`).
- `disable_thread_calls` (`threads.rs:227-235`) implements `DisableThreadLibraryCalls`, failing (as Windows does) for images with static TLS.

### 8. Process exit (`threads.rs::detach_all`)
Registered once with the C runtime's `atexit` when the first image attaches (`threads.rs:55-61`), so it runs after the game's own exit functions. `detach_all` (`threads.rs:86-145`):
1. Collects attached images; DLLs in reverse init order, then the exe (`threads.rs:87-96`). Logs `process exit: ending other threads, detaching title images` (`threads.rs:97-100`).
2. Sets `EXITING` so no more thread notices run (`threads.rs:101`).
3. Starts a watchdog thread that kills the process after **5 seconds** (`DETACH_DEADLINE`, `threads.rs:79`, `threads.rs:110-116`). If even that thread cannot start within 5 s (loader lock held), the waiting loop kills the process itself (`threads.rs:122-129`).
4. Shuts down logging and terminates every other thread except the watchdog and the log writer, like `ExitProcess` does (`threads.rs:130-133`, `end_other_threads` at `threads.rs:165-219`). Threads whose start address is in `ntdll.dll` (system thread-pool workers) are skipped because `TerminateThread` refuses them (`threads.rs:211`).
5. Sends `DLL_PROCESS_DETACH` with a non-null "process is ending" argument (`threads.rs:134-144`).
`end_process` uses `TerminateProcess(…, 1)` and deliberately avoids the heap and locks (`threads.rs:149-158`).

### 9. Per-build address: the watchdog heartbeat (`hooks.rs`)
For the Series X 1.0.2.1 build only (hash prefix `b99f876b74d4a77f`, `hooks.rs:7`), `watchdog_heartbeat` returns `base + 0x71b6338` (`hooks.rs:18-24`). The comment explains the game's watchdog thread: it checks this value once a second and kills the process ("GPU Loc Sig", writing `0x4d8bd421` to address 0) if it has not changed for 30 checks, or if a GPU-work section stays open for 300 s (`hooks.rs:9-17`). VODKA writes to it while a draw waits for its pipeline so long shader compiles are not mistaken for a hang (`apps/larp/src/run.rs:54-58`, `crates/larp-gpu/src/pipeline.rs:1336`).

## File by file
- **Cargo.toml** - crate manifest: depends on `larp-core`, `larp-pe`, `larp-tracy`, `blake3`, `iced-x86` (instruction decoder), `windows-sys` with threading, memory, debug, toolhelp and performance features (`Cargo.toml:10-29`). One feature, `diagnostics` (`Cargo.toml:34-36`). Tests also need `Win32_Security` (`Cargo.toml:31-32`).
- **lib.rs** - crate docs and public re-exports (see section 0).
- **prepare.rs** - pure byte editing of the PE copy, plus 3 tests.
- **windows.rs** - `LoadedImage`: load, title DLLs, import binding, pointer-slot helpers, TLS callbacks, DllMain, `spawn_main`, unload. No tests.
- **resolve.rs** - the `ImportResolver` trait and its result types.
- **thunks.rs** - stubs for imports nobody implements and the Trap/ReturnZero policy. No tests.
- **tls.rs** - static TLS redirect, plus `near`/`near_block`, the shared "memory within 2 GiB of the image" allocator. No tests.
- **threads.rs** - thread notices, `DisableThreadLibraryCalls`, ordered process exit with a 5-second deadline. No tests.
- **hooks.rs** - one per-build address (watchdog heartbeat).

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `prepare` | `prepare.rs:44` | Makes the non-running DLL copy and hashes the original |
| `PreparedImage::file_name` | `prepare.rs:29` | `larp-image-<hash16>.dll` |
| `load` | `windows.rs:55` | Writes and maps the copy, TLS redirect, clzero patch |
| `load_title_dlls` / `load_title_dll` | `windows.rs:103`, `windows.rs:119` | Maps the DLLs the title ships |
| `LoadedImage::bind_imports` | `windows.rs:229` | Fills every IAT slot; stubs for misses; returns `BindReport` |
| `LoadedImage::hook_import` | `windows.rs:305` | Swap one import slot before the title runs |
| `LoadedImage::spawn_main` | `windows.rs:477` | Starts `title-main`: DLL attach, TLS callbacks, entry point |
| `ImportResolver`, `Resolution`, `Provenance` | `resolve.rs:7-33` | How addresses are supplied |
| `WithTitleDlls` | `windows.rs:165` | Resolver fallback to the title's DLL exports |
| `UnimplementedPolicy` | `thunks.rs:28` | Trap (abort) or ReturnZero |
| `tls::redirect` | `tls.rs:44` | Rewrites `mov r, gs:[0x58]` loads to slot-aware thunks |
| `title_tls_index` | `tls.rs:34` | The game's TLS slot, for other modules |
| `tls::near_block` | `tls.rs:163` | Allocate memory within rel32 reach of the image |
| `on_thread` | `threads.rs:244` | Our TLS callback: forwards thread attach/detach |
| `detach_all` | `threads.rs:86` | Ordered exit, 5 s deadline |
| `disable_thread_calls` | `threads.rs:227` | `DisableThreadLibraryCalls` for title images |
| `watchdog_heartbeat` | `hooks.rs:22` | Address of the game's watchdog counter (1.0.2.1 only) |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| none in these files | | The policy for unimplemented imports is chosen by the caller (`apps/larp/src/run.rs:108-111`) | |
| `DETACH_DEADLINE` (constant) | 5 s | How long exit waits for detach before `TerminateProcess` | `threads.rs:79` |
| `THUNK_SIZE` (constants) | 32 bytes | Size of import stubs and TLS thunks | `thunks.rs:73`, `tls.rs:25` |
| Minimum title stack | 1 MiB | Floor on the main thread's stack | `windows.rs:485-487` |
| `diagnostics` Cargo feature | off | Arms the TLS write watch on `title-main` and new threads | `windows.rs:493`, `threads.rs:266` |

## Log messages
- `image mapped` (debug) - the copy loaded; shows base and preferred base.
- `LoadLibraryExW(<path>) failed: ... (image has no relocations; its preferred base may be taken)` - start-up failure.
- `static TLS: redirected index=N patched=M` (debug) - TLS fix-up count.
- `unimplemented import: called` (error, then process abort) and in `crashes.log`: `larp: unimplemented import DLL!SYMBOL called` - the game called something VODKA does not implement.
- `unimplemented import: called, returning 0` (warn, once per import) - same, under ReturnZero.
- `DllMain returned FALSE` / `attaching <name>` - a title DLL refused to initialise.
- `process exit: ending other threads, detaching title images` - normal exit started.

## Performance
- Everything here except `on_thread` runs once per launch. Start-up costs: a full copy of the exe in memory (`prepare.rs:46`), a BLAKE3 hash of it (`prepare.rs:114`), and `write_if_changed` which **reads the whole previously written DLL back every launch** to compare (`windows.rs:188`). On the owner's SATA SSD (about 550 MB/s) a large exe costs a fraction of a second, usually served from the OS file cache.
- `tls::redirect` scans every executable byte with a 9-byte compare (`tls.rs:94-117`): a single linear pass, tens of milliseconds for a large image.
- `on_thread` takes a mutex, allocates a small `Vec` and clones `Arc`s for every thread start/end (`threads.rs:252-256`). Threads are created mostly at start-up, so it does not matter for frame pacing.
- TLS thunks add a `call`/`ret` to every thread-local access the game makes (thousands of sites). The cost per access is a few cycles; it only applies when Windows gave the image a non-zero TLS slot, which is the normal case for an exe loaded as DLL.
- Memory: leaked stub blocks and pages are tiny (KiB).

## Risks, bugs and oddities
- **TLS redirect is a byte pattern, not a decode** (`tls.rs:98-107`). It was verified for one build. Another game build could contain the same 9 bytes inside a longer instruction or data in a code section, and the patch would silently corrupt code. Not hash-gated. Confidence: medium (the comment itself says "decode .text if a title shows one").
- **Trap policy aborts on the first missing import** (`thunks.rs:68`). Correct for bring-up, but any update to the game that imports one more API ends the session with no fallback. Confidence: high (by design).
- **`write_if_changed` uses a fixed `.tmp` name** (`windows.rs:191`); two VODKA processes starting at once on the same cache folder could race. Low.
- **Exit kills threads with `TerminateThread`** (`threads.rs:212`), as Windows' own `ExitProcess` does. Detach code that needs a lock held by a killed thread hangs until the 5-second watchdog fires; the process then exits with code 1, which a launcher could misread as a crash. Confidence: medium.
- **Watchdog heartbeat only for build 1.0.2.1** (`hooks.rs:7`, `hooks.rs:23`). Any other build gets no heartbeat and long pipeline waits can trigger the game's own "GPU Loc Sig" kill. Confidence: high.
- `bind_imports` leaks one `ImportSite` per missing import (`windows.rs:264`); harmless (by design, title code may hold the address).

## How it could be improved
1. **Decode-verify the TLS patch sites** with `iced-x86` (already a dependency) or gate the byte scan by the build hash, so a new game build cannot be silently corrupted. **[stability]** impact medium, effort small.
2. **Skip the full read-back in `write_if_changed`**: store the BLAKE3 hash next to the file, or compare size first and only then hash. Saves a few hundred MB of reads per launch. **[low-end]** impact low, effort small.
3. **Per-build table for `hooks.rs`** keyed by hash, ready for the next game patch, and a log line when no heartbeat is known (today it is silent). **[stability] [maintainability]** impact medium, effort small.
4. **Default to ReturnZero plus a clear on-screen warning for a short allow-list of harmless imports**, instead of aborting, for users who update the game before VODKA/Overproof catches up. **[stability]** impact medium, effort medium.
5. **Log exit-watchdog timeouts to `crashes.log` with a pre-opened handle** (like the crash reporter's `SEH_LOG`), so a 5-second forced exit is distinguishable from a crash. **[stability]** impact low, effort small.

## Related
- [[larp-loader - code patching (detours, call hooks, data moves)]]
- [[larp-loader - render-state replay for added recording threads]]
- [[larp-loader - crash reporter and AMD instruction fallbacks]]
- [[larp-loader - console CPU instruction emulation (clzero, clwb, SSE4a)]]
- [[larp-loader - diagnostics (stack dumps, TLS write watch)]]
- [[larp-loader - title-specific fixes (parachute, R2 notch, PS5 rumble)]]
- [[larp - run (vodka.exe run command)]]
