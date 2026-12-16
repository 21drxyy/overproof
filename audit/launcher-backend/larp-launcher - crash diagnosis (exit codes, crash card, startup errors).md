---
crate: larp-launcher
files:
  - launcher/src-tauri/src/process/crash.rs (463 lines)
  - launcher/src-tauri/src/process/diagnose.rs (454 lines)
  - launcher/src-tauri/src/process/evidence.rs (324 lines)
  - launcher/src-tauri/src/process/tests_evidence.rs (863 lines)
lines: 2104
tags: [audit, audit/larp-launcher, topic/crash-diagnosis, topic/launcher, topic/stability]
aliases: [crash card, crash explanation, why did the game crash, exit code meaning, 0xC0000005, 0xC0000409, 0x887A0005, 0x887A0006, 0x887A0007, 0x80000003, 0xE06D7363, 0xC000001D, exit 78, exit 101, os error 1455, pagefile crash, device removed, DXGI_ERROR_DEVICE_HUNG, DXGI_ERROR_DEVICE_RESET, 30-Second Hang Watchdog, Game Assertion, crashes.log, unix time process, StartupError, Agility SDK error, enhanced barriers, game build not recognized, packs.rpf, archive read zeros, classify, diagnose_run, diagnose_exit, Diagnostics, RULES, likely cause, next steps, unimplemented import, HCInitialize, LLVM out of memory, commit limit]
---
# Crash diagnosis: turning an exit code and the game's last words into advice

**In one paragraph:** When the game (or Prepare Shaders) ends badly, Windows only gives the launcher a number, the **exit code** (for example `0xC0000005`, an "access violation": the program touched memory it was not allowed to). That number alone rarely explains anything. This part of the launcher watches the game's error output while it runs, and after a crash it also reads the game's own crash file (`crashes.log`), then picks the most specific explanation it can prove: a GPU driver reset, the pagefile running out, a missing game file, a shader compile that took over 30 seconds, a crash inside the NVIDIA driver or frame generation, and so on. It produces two things: a **message** line (shown as the status and written to `launcher.log`) and a structured **crash card** (id, likely cause, next steps, confidence) for the Play screen. A third output, `startupError`, lets the UI offer a one-click recovery for a few start-up failures.

## At a glance
| | |
|---|---|
| Job | Collect crash evidence from this child's stderr and crash record; classify it |
| Runs on | `Diagnostics::observe` on the runner worker thread for every log line; `diagnose_exit`/`classify` once after a failed exit |
| Hot path? | Per log line during play (string checks on stderr lines only), otherwise no |
| Depends on | [[larp-launcher - process runner (game process, log capture, shader preparation progress)]] (feeds lines, `RunReport`) |
| Used by | the runner's final status; `diagnostics.rs` `History` (keeps the last crash card for "copy diagnostics") |

## How it works

### 1. Evidence collected while the game runs (`evidence.rs`)
`Diagnostics::observe` (`evidence.rs:117-253`) is called for every line. Only **stderr** counts as crash evidence; a late stdout line can never replace it (`evidence.rs:121-125`, tested many times in `tests_evidence.rs`). It keeps:
- `panic` – the latest Rust panic text (`panicked at ...`), because VODKA's own bugs end with exit 101 or `0xC0000409` and must not be blamed on VRAM (`evidence.rs:126-128`).
- `fault` – the latest **fault header** plus up to 8 following `title said:` lines (what the game itself printed). Headers recognised: `larp: unhandled exception ...`, `larp: host GPU failure: ...`, `larp: windows commit limit reached`, `LLVM ERROR: out of memory`, and on Play `larp: unimplemented import <dll>!<function> called` (`evidence.rs:129-182`). Each new header replaces the previous one.
- `terminal` – a start-up error recognised from the **last** meaningful line (later errors win; an anyhow "Stack backtrace:" after a recognised error is skipped over) (`evidence.rs:184-252`):
  - `Agility` – "The D3D12 SDK version configuration of the host exe is invalid." (with or without `(0x887E0003)`), or the GPU host log line "no D3D12 device ... (0x887E0003)",
  - `D3d12(code)` – "Error: VODKA could not initialize Direct3D 12 (0xXXXXXXXX)." (exactly 8 hex digits),
  - `EnhancedBarriers` – "Error: VODKA requires Direct3D 12 enhanced barriers (0x887A0004)." (the driver/OS lacks a D3D12 feature VODKA needs),
  - `GameBuild` – "Error: no table of the pieces' functions for this build (pieces): streamed buffers cannot be bound" (VODKA does not recognise this game build; Play only).
- `sdk` – a three-step chain for issue #908: host says "no D3D12 device (0x887E0003)" → `unhandled exception 0xe06d7363 ... (C++ .J = 0x887e0003 thrown)` → `title said: D3D12 XDXR Error:`. Only that exact order from the same child marks an Agility SDK problem behind a C++ exception (`evidence.rs:138-141`, `178-180`, `229-235`, `316-320`).
- `image_error` – "error: malformed image:" or "error: LoadLibraryExW(...larp-image-...dll) failed:" (VODKA could not read the game executable, or Windows could not load the cached converted game image) (`crash.rs:36-50`).
- **Archive failures** (`evidence.rs:55-98`, `255-301`): two terminal DirectStorage zlib failures of `packs.rpf`, or two "archive record was all zeros on both reads" failures of an `.rpf/.ttpf`, followed within 2 s and 64 stderr lines by the game breakpoint at `larp-image-<16 hex>.dll+0x4da6315`. A later "retried archive read ... recovered=true" for the same file/offset cancels them. The resulting hint is used only for a Play exit of `0x80000003` within 15 s and not when memory errors are present.

### 2. After exit: finding this child's crash record (`diagnose.rs`)
- `crash_tail` (`diagnose.rs:23-44`): uses the stderr `fault` lines if any; otherwise (Windows only, PID known) reads the **last 64 KiB** of `<data>\7952987A\crashes.log` (then `<runtime folder>\7952987A\crashes.log`).
- `latest_crash_record` (`diagnose.rs:5-21`): records start with a line `unix time T, process PID`; it walks backwards and returns the newest record whose PID matches **and** whose time is not before this launch's start. An older run with the same PID, or another process, never counts (`tests_evidence.rs:523-536`, `crash.rs:404-422`).

### 3. The message (`diagnose_run`, `diagnose.rs:187-332`)
In priority order:
1. No exit code → "Play ended unexpectedly".
2. Play, `0xC0000409` and the crash header is a trapped import → "VODKA could not resolve the import <dll!fn> (0xC0000409)." 
3. Play, `0x887A0005` (DXGI_ERROR_DEVICE_REMOVED: the GPU stopped answering and Windows reset it) with a host GPU failure header naming the real reason → "GPU failure (0x887A0005). DXGI_ERROR_DEVICE_HUNG (0x887A0006)." or "...DEVICE_RESET (0x887A0007)." (`removal_reason`, `diagnose.rs:166-185`).
4. Any `0x887A0005..7` → "GPU failure (0x...). Check the driver and see launcher.log for details."
5. Commit failure (`os error 1455`, "paging file is too small", "windows commit limit reached") → the pagefile message telling you to set the pagefile to System Managed with 20+ GB free.
6. "LLVM ERROR: out of memory" → the shader compiler ran out of memory.
7. Exit 101 or `0xC0000409` with no unhandled exception: GPU failure text → "stopped after a reported GPU failure"; else a panic → "stopped on an internal VODKA error (...)" with the first 160 characters (`diagnose_panic`).
8. By code:
   - `0xC000001D` illegal instruction (CPU lacks an instruction) → asks for the CPU model.
   - `0xC0000005` during Prepare: AMD compiler (`amdxc64.dll`) → update Radeon driver; otherwise "click Prepare Shaders again, finished shaders are kept".
   - `0xC0000005` during Play: game offsets `+0x2215c35` / `+0x23cf683` → **"30-Second Hang Watchdog"** (a frame or shader/pipeline compile stalled over 30 s; click Play again, compiled shaders are saved); `amdxc64.dll` → AMD compiler; `nvwgf2umx.dll` (NVIDIA D3D12 driver), `sl.interposer.dll` (Streamline) or `mfgunlocker` → "Try turning off Built-in MFG-Unlocker or Frame Generation, and update your NVIDIA driver"; inside the game image → pagefile + verify `.rpf` files; else generic access violation advice.
   - `0xC0000409` (fail-fast: a program deliberately killed itself after detecting a problem) → if an unhandled exception of another code preceded it, diagnose **that** one; else "This code alone does not identify the cause."
   - `0x80000003` (breakpoint/assertion) at known game offsets: `+0x3e42541` missing `data\ttdb\graphics\ttdb_graphics.ttpf`; `+0x2237178`/`+0x2237320` missing or corrupt `appdata0.rpf`; `+0x2219650` "If you use Native/DLAA on Series S, try Quality or Performance"; `+0x1ce6e13`/`+0x29defb1` corrupted `.rpf`; `+0x2215c35`/`+0x23cf683` hang watchdog; else generic.
   - `0xE06D7363` (an unhandled C++ exception) → `diagnose_cpp_exception` (`diagnose.rs:337-377`): shows what the game said or what was thrown, then a hint: GPU reset codes → "update your graphics driver, use Series S on 8 GB cards, and close browsers and overlays"; out of memory → pagefile; `sl.`/`mfgunlocker`/`nvngx` → DLSS/Frame Generation; SDK throw → Agility SDK; otherwise generic driver/FG advice.
   - `78` → "Unsupported GPU (exit 78): ... requires DirectX 12 Hardware Ray Tracing (DXR) (RTX 20-series / RX 6000-series or newer)."
   - other → "Play ended with exit code N (0x...)".

Linux: a signal ends with "Linux runner terminated by signal N"; an exit without any evidence ends with "Linux runner exited (...). Check the launcher log." (`diagnose.rs:54-77`). `guest_code` reads the guest's real exception code from the record on Linux (`diagnose.rs:408-421`).

### 4. The crash card (`crash.rs`)
`classify` (`crash.rs:109-175`) builds an `Evidence` value and takes the **first** matching row of `RULES` (`crash.rs:85-107`). It keeps the exit status and the primary exception separately: for `0xC0000409` after an access violation, `exitCode = 0xC0000409`, `exceptionCode = 0xC0000005` and the rules follow the exception (issue #2624, `crash.rs:285-336`). The faulting module name must be plain (letters, digits, `._-`).

| id | Matches | Likely cause | Confidence |
|---|---|---|---|
| `http-init` | trapped import `libHttpClient.GDK.dll!HCInitialize` | game could not start its HTTP client | likely |
| `import` | any trapped import | a function the game needs was unavailable | likely |
| `gpu` | code `0x887A0005..7` or `host gpu failure:` header | graphics device stopped responding | likely |
| `commit-limit` | `windows commit limit reached` | virtual memory ran out | likely |
| `llvm-memory` | `llvm error: out of memory` | compiler ran out of memory | likely |
| `agility` | startup `Agility` | invalid D3D12 SDK configuration | likely |
| `d3d12` | startup `D3d12(..)` or `EnhancedBarriers` | D3D12 could not start with required features | likely |
| `game-build` | startup `GameBuild` | VODKA does not recognise this build | likely |
| `malformed-image` | exit 1, no tail, malformed image | could not read the executable image | likely |
| `load-image` | exit 1, no tail, LoadLibrary of cached image failed | Windows could not load the cached game image | likely |
| `panic` | 101/`0xC0000409` with a panic | internal VODKA error | likely |
| `archive` | archive hint present | repeated archive read failure | likely |
| `watchdog` | access violation/breakpoint at `larp-image-*.dll+0x2215c35/0x23cf683` | timed out waiting for a frame or shader compile | likely |
| `amd-compiler` | access violation in `amdxc64.dll` | AMD shader compiler | likely |
| `frame-gen` | access violation in `nvwgf2umx.dll`, `sl.interposer.dll`, `mfgunlocker.dll` | driver or frame generation component | likely |
| `access` | `0xC0000005` | invalid memory, cause unknown | unknown |
| `instruction` | `0xC000001D` | invalid instruction | unknown |
| `breakpoint` | `0x80000003` | breakpoint / failed internal check | unknown |
| `cpp` | `0xE06D7363` | unhandled C++ exception | unknown |
| `dxr` | exit 78 | no hardware ray tracing | likely |
| `unknown` | anything | exit code alone does not explain | unknown |

Every card ends with "If it happens again, copy diagnostics and include them in a bug report." The AMD card on a Radeon (vendor `0x1002`) starts with "Check for an AMD Radeon driver update." (`crash.rs:160-164`). Standard steps include "Try one session with the Series S profile." and "Try playing with Frame Generation and Built-in MFG-Unlocker off." (`crash.rs:73-80`).

### 5. Start-up recovery (`startupError`)
`Diagnostics::startup_error` (`evidence.rs:303-323`) returns a value only for Play/Prepare, only without a panic, and only for exit 1 with no crash tail (the terminal line from stderr) or for `0xE06D7363` with the complete #908 chain. Serialized as `"agility"`, `"enhancedBarriers"`, `"gameBuild"` or `{"d3d12": code}` (`tests_contract.rs:567-584`). The UI uses it to offer recovery, while the original message stays in the log (`tests_evidence.rs:196-229`).

## File by file
- **`process/crash.rs`** – the crash card: `Confidence`, `Crash`, `ImageError`, the `RULES` table, `classify`, and tests for driver-advice gating, code-only rules, history serialization, the #2624 fail-fast case (stderr and crash file), watchdog under fail-fast, handled/first-chance exceptions naming nothing, earlier children never supplying the fault, and terminal-evidence rules.
- **`process/diagnose.rs`** – `latest_crash_record`, `crash_tail`, `diagnose_exit`, `diagnose_panic`, `last_unhandled`, `fault_site`, `primary_exception`, `commit_failure`, `loader_failure_header`, `removal_reason`, `diagnose_run`, `diagnose_cpp_exception`, `sdk_throw`, `cpp_specific_hint`, `guest_code`, and a unit test for `primary_exception`.
- **`process/evidence.rs`** – `StartupError`, `d3d12_startup_error`, `SdkFailure`, `archive_breakpoint`, `trapped_import`, `ArchiveFailure`, and `Diagnostics` (`observe`, `observe_storage`, `archive_hint`, `startup_error`).
- **`process/tests_evidence.rs`** – archive zero-read and `packs.rpf` hints, recency/stream scoping, start-up recovery wire format and gating, D3D12 and barriers errors, backtrace following, offline-adapter case, the #908 SDK chain, crash-file suppression of start-up recovery, breakpoint hints needing the exact site, crash-record scoping, illegal-instruction sites, GPU removal reasons from stderr and from a fresh crash record, GPU codes beating caught panics, fail-fast evidence rules, import traps, C++ exception text, AMD compiler in Prepare, Prepare crash advice, and panics not reported as VRAM problems.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `Diagnostics::observe` | `evidence.rs:117` | per-line evidence collector |
| `Diagnostics::archive_hint` | `evidence.rs:290` | packs/zero-read hint for Play `0x80000003` |
| `Diagnostics::startup_error` | `evidence.rs:303` | recovery key for the UI |
| `diagnose_exit` | `diagnose.rs:46` | message + startup error + card |
| `diagnose_run` | `diagnose.rs:187` | the message text |
| `latest_crash_record` | `diagnose.rs:5` | this child's record in `crashes.log` |
| `primary_exception` | `diagnose.rs:141` | real fault behind a fail-fast |
| `removal_reason` | `diagnose.rs:166` | HUNG vs RESET from the host header |
| `classify` / `RULES` | `crash.rs:109` / `85` | crash card |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| crash file | `<data>\7952987A\crashes.log`, then `<runtime>\7952987A\crashes.log` | source of the crash record | `diagnose.rs:31-35` |
| crash tail size | last 64 KiB | how much of `crashes.log` is read | `diagnose.rs:36` |
| fault lines kept | header + 8 `title said:` lines | evidence size | `evidence.rs:175` |
| archive pair window | 2 s and 64 stderr lines | packs/zeros correlation | `evidence.rs:147-148` |
| archive hint freshness | 15 s | hint used only if recent | `evidence.rs:294` |
| known game offsets | `0x2215c35`, `0x23cf683`, `0x3e42541`, `0x2237178`, `0x2237320`, `0x2219650`, `0x1ce6e13`, `0x29defb1`, `0x4da6315` | build-specific advice | `diagnose.rs:283-321`, `evidence.rs:37`, `crash.rs:153` |
| `LARP_D3D12_DEBUG`, `VKD3D_CONFIG`, `VKD3D_DEBUG` | | only quoted inside a GPU failure message the core prints (`tests_evidence.rs:557-561`); not read here | |

## Log messages
Messages written as the final status line (searchable in `launcher.log`):
- `GPU failure (0x887A0005). DXGI_ERROR_DEVICE_HUNG (0x887A0006).` – the GPU took too long on some work and Windows reset it (TDR). On an 8 GB card near full VRAM this is a classic symptom.
- `GPU failure (0x887A0005). DXGI_ERROR_DEVICE_RESET (0x887A0007).`
- `GPU failure (0x887A000X). Check the driver and see launcher.log for details.`
- `Windows ran out of virtual memory / pagefile (os error 1455): ...`
- `... stopped because LLVM ran out of memory (0x...). Close heavy apps and check the Windows pagefile.`
- `... stopped on an internal VODKA error (0x...): panicked at ...`
- `... stopped after a reported GPU failure (exit 0x...).`
- `30-Second Hang Watchdog (0xC0000005): ...` / `30-Second Hang Watchdog (0x80000003): First-time shader/pipeline compile took over 30s. ...`
- `Crash (0xC0000005 in NVIDIA / Frame Gen driver): Try turning off Built-in MFG-Unlocker or Frame Generation, and update your NVIDIA driver.`
- `Crash (0xC0000005 inside game code): ...`, `Crash (0xC0000005 access violation): ...`, `Crash (0xC0000005 in AMD shader compiler): ...`
- `Shader preparation crashed (0xC0000005). Click Prepare Shaders again ...`
- `Game Assertion (0x80000003): Missing data\ttdb\graphics\ttdb_graphics.ttpf ...`, `... Missing or corrupted appdata0.rpf ...`, `Game assertion at +0x2219650 (0x80000003). If you use Native/DLAA on Series S, try Quality or Performance.`, `... Corrupted or truncated .rpf archive ...`, `Game Assertion / Breakpoint (0x80000003): Check data\7952987A\crashes.log ...`
- `... stopped unexpectedly (0xC0000409). This code alone does not identify the cause. ...`
- `... stopped on an error the game or a graphics component did not handle (0xE06D7363) ...`
- `VODKA could not resolve the import <dll!fn> (0xC0000409). ...`
- `Unsupported GPU (exit 78): ...`
- `The game could not read packs.rpf. Verify your game files and try again.` / `The game read only zeros from a compressed archive entry twice. ...`
- `... ended with exit code N (0x...)`
- Linux: `Linux runner terminated by signal N`, `Linux runner exited (...). Check the launcher log.`

## Performance
- Per stderr line: a few `starts_with`/`contains` on an already lower-cased copy, one `split_once` for the timestamp, and occasional small `String` allocations when a fault header appears. Stdout lines return early. This is negligible next to the game.
- After exit: at most one 64 KiB file read.

## Risks, bugs and oddities
1. **Advice tied to one game build.** Known offsets (`diagnose.rs:283-321`, `crash.rs:153`, `evidence.rs:37`) are offsets in the converted game image of one build; a game update silently turns them into generic advice. Confidence high.
2. **Two classifiers that can drift.** `diagnose_run` (message) and `RULES` (card) encode similar knowledge separately (for example the watchdog offsets appear in both, `crash.rs:149-154` and `diagnose.rs:283`). Tests keep them consistent today. Confidence high, impact maintainability.
3. **No VRAM-specific diagnosis.** On an 8 GB card at ~96% VRAM, out-of-video-memory usually surfaces as `0x887A0005/6` or a C++ `bad_alloc`/`8007000e`; the messages point at drivers, pagefile and Series S but never say "video memory was full" **(unsure what the core prints when VRAM allocation fails)**. Confidence medium.
4. `crash_tail` reads only the last 64 KiB; a very long record (many frames, title output) may lose its header and fall back to generic advice. Low.
5. The hang watchdog message says "compiled shaders are already saved" – true for the pipeline cache, but on a first run without Prepare Shaders this can repeat. Low.
6. `guest_code` only runs on Linux; on Windows a record whose header names a different code than the exit code is handled only for `0xC0000409` via `primary_exception`. Intended. Low.

## How it could be improved
1. **Add a "video memory full" rule** **[low-end] [stability]** – if the core logs VRAM budget/eviction warnings before a `0x887A0005/6`, say so and suggest Series S, lower texture detail or a lower card budget. Impact high for 8 GB cards, effort medium (needs the core to emit a recognisable line).
2. **Suggest turning off Ray Reconstruction on hangs** **[low-end] [stability]** – DEVICE_HUNG on an RTX 20-series card with DLSS RR on (11-17 ms per frame on the owner's PC) is a likely TDR trigger; add RR to the hang advice. Impact medium, effort small.
3. **One shared rule table** for message and card **[maintainability]**. Impact medium, effort medium.
4. **Move build-specific offsets into data** keyed by game build ID **[maintainability]**. Impact medium, effort medium.
5. **Read `crashes.log` from the end by records** rather than a fixed 64 KiB **[stability]**. Impact low, effort small.

## Related
- [[larp-launcher - process runner (game process, log capture, shader preparation progress)]]
- [[larp-launcher - launch (game command line and environment)]]
- [[larp-launcher - PC setup checks and fixes (System tab)]] (pagefile, NVIDIA profile, HAGS checks referenced by the advice)
