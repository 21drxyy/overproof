---
crate: larp-loader
files:
  - crates/larp-loader/src/detour.rs (368 lines)
  - crates/larp-loader/src/callhook.rs (216 lines)
  - crates/larp-loader/src/after.rs (135 lines)
  - crates/larp-loader/src/relocate.rs (427 lines)
lines: 1146
tags: [audit, audit/larp-loader, topic/hooks, topic/patching, topic/code-modification]
aliases: [detour, hook, function hook, trampoline, call_site, replace, patch, call_stub, near_data, callhook, redirect_call, hook_entry, after_stub, call_after, move_data, Moved, function_ends, enlarge game table, relay page, rel32]
---
# Patching the game's code: detours, call-site hooks, "after" hooks and moving tables

**In one paragraph:** Almost every Overproof/VODKA feature that changes game behaviour (rain fix, weather, mip handling, extra render threads, first-person FOV, mouse look, prompts, and more) works by editing the game's machine code in memory before the game starts. This group of files is the toolbox for that: replace a function with ours but keep the original callable (**detour**), replace it for good (**replace**), retarget one `call` instruction (**call_site**), overwrite a few instructions (**patch**, **call_stub**), run a small routine of ours before a call or function (**callhook**), run something right after a call returns (**call_after**), and give one of the game's fixed-size global tables more room by moving it and re-aiming every instruction that uses it (**move_data**). Every tool first checks that the bytes in memory are exactly the ones it was written for, so a different game build is refused rather than broken.

## At a glance
| | |
|---|---|
| Job | Safe, build-checked editing of the game's code before it runs |
| Runs on | The launching thread at start-up (all edits happen "before the title runs"); hook bodies later run on game threads |
| Hot path? | The edits: no. The generated thunks: yes, they run every time the game calls a hooked function (some per frame, some per draw) |
| Depends on | `crate::tls::near`/`near_block` (memory within ±2 GiB of the image), `iced-x86` (relocate only) |
| Used by | `apps/larp/src/hooks.rs` (dozens of detours/patches), `apps/larp/src/subrender.rs` (move_data, call_after, call_stub, call_site), `rain.rs`, `weather.rs`, `mips.rs`, `pieces.rs`, `copyback.rs`, `heap_events.rs`, `first_person_fov.rs`, `larp-hle/src/mouselook.rs`, `larp-game/src/prompts/hook.rs`, [[larp-loader - render-state replay for added recording threads]], [[larp-loader - title-specific fixes (parachute, R2 notch, PS5 rumble)]] |

## How it works

### Why "near" pages
x86-64 jumps and calls usually carry a 32-bit offset, so they reach only ±2 GiB. VODKA's own code may be far from the game image, so each tool puts a small "relay" (`jmp [rip+0]; <64-bit address>`, 14 bytes) in a page allocated within reach of the game (`tls::near`, searching 64 KiB steps up to 1 GiB each side). Pages are shared: `detour.rs` keeps a list of (page, bytes used) (`detour.rs:50-51`) and reuses a page within 1.5 GiB (`REACH`, `detour.rs:44-48`) that still has a free 48-byte slot (`SLOT`, `detour.rs:41-42`).

### detour (`detour.rs:82-164`)
Layout (`detour.rs:3-8`): the function's first instructions are replaced with `jmp relay`; the relay jumps to the hook; a copy of the displaced instructions follows, then a jump back to the rest of the function. That copy is what `original` points to, so the hook can call the game's function as it was.
- The caller supplies the exact displaced bytes (5 to 19, `MAX_DISPLACED`, `detour.rs:38-40`) taken from a disassembly of the one supported build, and the offsets of any RIP-relative 32-bit fields inside them (`detour.rs:19-26`). There is **no instruction decoder** here: the bytes are compared to memory and a mismatch is refused with `OtherCode` (`detour.rs:96-99`).
- RIP-relative fields in the copy are re-aimed to point where they did before (`detour.rs:118-126`).
- The relay page is written and flushed, `original` is published, then the 5-byte jump and `int3` padding are written over the function's start (`detour.rs:135-156`).
- Restrictions (contract, `detour.rs:76-81`): displaced bytes must be whole instructions, contain no relative branch, and not be a branch target; nothing may be running them (the write is not atomic).
- `trace` log: `detour: placed`.

### replace (`detour.rs:225-255`)
Like detour but without keeping the original: the start becomes a jump to the hook (directly when in ±2 GiB, else through a relay, `reach`, `detour.rs:169-202`). Because the old bytes never run again, they may contain branches or RIP-relative operands (`detour.rs:212-217`). `trace` log: `replacement: placed`.

### call_site (`detour.rs:267-280`)
Re-aims one `E8 rel32` call to `hook` (through a relay if needed). The hook has the callee's signature at that site.

### patch / call_stub / near_data
- `patch` (`detour.rs:297-317`): overwrite equal-length bytes after checking the old ones.
- `call_stub` (`detour.rs:330-368`): put up to 48 bytes of position-independent code in a near page and replace the instructions at `target` with `call stub` plus NOPs; the stub does what the old instructions did and more.
- `near_data` (`detour.rs:286-288`): zeroed, writable memory near the code, for a moved table.

### callhook (`callhook.rs`, ported from the Darner project, `callhook.rs:1`)
A higher-level, register-preserving hook: the generated thunk saves the flags, all volatile general registers and xmm0-5, calls `before(&mut Regs)` on an aligned stack, restores everything, runs the replaced bytes and jumps on (`before_thunk`, `callhook.rs:60-79`). The routine can read and change the saved registers (`Regs`, `callhook.rs:31-43`), including the return address, to divert the function's return into an `after_stub` (`callhook.rs:83-93`, `callhook.rs:200-216`) that hands the function's RAX to a second routine.
- `redirect_call(site, target, before)` (`callhook.rs:144-155`): for a `call target` at `site`.
- `hook_entry(entry, prologue, before)` (`callhook.rs:166-181`): for a function entry whose first ≥5 bytes are `prologue` (position independent).
- `patch_bytes` (`callhook.rs:188-196`).
- Each thunk gets **a fresh page of its own** (`place`, `callhook.rs:96-109`).
Used by first-person FOV and mouse look.

### call_after (`after.rs`)
Runs `after(rcx, cookie)` right after one call in the game returns, whatever that function takes and returns (`after.rs:1-12`). The call is aimed at a 24-byte stub (`mov r11, site; mov rax, thunk; jmp rax`, `after.rs:116-122`) leading to the shared assembly thunk `larp_after_thunk` (`after.rs:53-98`):
1. Saves argument registers (rcx, rdx, r8, r9, r10, xmm0-3), calls `enter(site, return address, rcx)` which pushes (site, return, rcx) on a thread-local stack and returns the real callee (`after.rs:37-40`).
2. Replaces its own return address with label `2:` and jumps to the callee, so the callee sees exactly the original arguments and stack.
3. When the callee returns to `2:`, saves RAX and xmm0, calls `leave()` which pops the record, runs `after(first_arg, cookie)` and returns the real return address (`after.rs:42-47`), then jumps there with the callee's RAX/xmm0.
Caveat in the docs: while the callee runs, a stack walk above it is wrong (`after.rs:10-12`), and the callee must return normally (no exception through it, `after.rs:104-107`).
Used by the extra-render-thread code (`apps/larp/src/subrender.rs:4761`, `:4805`).

### move_data (`relocate.rs`)
Gives one of the game's static tables more elements (`relocate.rs:1-25`). The table is copied into a block of ours near the image with zeroes behind it, and every instruction that addresses it is re-aimed. The references are **found in the code**, not listed by the caller:
1. `layout` reads section headers, the function table (exception directory) and absolute pointers from base relocations (`relocate.rs:90-140`).
2. `search` (`relocate.rs:195-326`): refuses if any absolute pointer points into a range (`relocate.rs:205-211`); scans every 4-byte window of code for values that, as a RIP-relative displacement (with 0/1/2/4 trailing immediate bytes) or as an image-base offset, land in a range (`relocate.rs:213-233`); then decodes each candidate's whole function with `iced-x86` (`decode`, `relocate.rs:165-187`) and records true RIP-relative 4-byte displacements (`relocate.rs:267-274`). A `[reg + disp]` whose displacement looks like an image offset into the range aborts with `ImageRelative` (`relocate.rs:275-287`), since that cannot be safely moved.
3. The count found per range **must equal** the count the caller expects for that build, or nothing is moved (`relocate.rs:292-296`, error `Sites`). Extra sites the caller names (`Moved::extra`, `Moved::fields`) are checked and added (`relocate.rs:298-323`).
4. `move_data` (`relocate.rs:338-390`) keeps each range's address modulo 64 (some stores need alignment, `relocate.rs:346-348`), allocates one block near the ranges, computes all new displacements (failing with `Reach` if any is out of ±2 GiB) before writing anything, copies the bytes, then patches section by section. Logs `title data: moved` (debug) with ranges, references, block and bytes.
5. `function_ends` (`relocate.rs:398-427`) gives function end offsets from the function table, or for leaf functions the first `ret` within 256 bytes.
Used by the extra-render-thread work to grow per-slot tables (`apps/larp/src/subrender.rs:4670-4677`).

## File by file
- **detour.rs** - `detour`, `replace`, `call_site`, `patch`, `call_stub`, `near_data`, the shared relay page pool and `DetourError` (`detour.rs:53-67`). No tests in this file.
- **callhook.rs** - register-saving before-hooks, after-stubs, `is_call_to`, `patch_bytes`. Ported from Darner `v2026.12.04.01`. No tests.
- **after.rs** - `call_after` and its assembly thunk. No tests.
- **relocate.rs** - finding and re-aiming every reference to a moved table, `function_ends`. No tests in this file (it is exercised through `subrender`).

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `detour` | `detour.rs:82` | Hook a function, keep the original callable |
| `replace` | `detour.rs:225` | Hook a function for good |
| `call_site` | `detour.rs:267` | Retarget one `call rel32` |
| `patch` | `detour.rs:297` | Checked same-length overwrite |
| `call_stub` | `detour.rs:330` | Replace instructions with a call to a near stub |
| `near_data` | `detour.rs:286` | Zeroed memory near code for moved tables |
| `DetourError` | `detour.rs:54` | Length, Displacement, OtherCode, NoRoom, Reach, Protect |
| `callhook::redirect_call` / `hook_entry` | `callhook.rs:144`, `:166` | Register-saving before-hooks |
| `callhook::Regs` | `callhook.rs:33` | Saved registers a before-routine can edit |
| `callhook::after_stub` | `callhook.rs:200` | Divert a function's return to a routine of ours |
| `call_after` | `after.rs:108` | Run something after a call returns |
| `Moved` | `relocate.rs:39` | A table range to move, expected reference count |
| `move_data` | `relocate.rs:338` | Move tables and re-aim references |
| `function_ends` | `relocate.rs:398` | Function end offsets |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| none | | Constants only: `MAX_DISPLACED` 19 (`detour.rs:40`), `SLOT` 48 bytes (`detour.rs:42`), `REACH` 0x6000_0000 (`detour.rs:48`), after-stub 24 bytes (`after.rs:109`) | |

## Log messages
- `detour: placed`, `replacement: placed` (trace) - normally invisible.
- `title data: moved ranges=… references=… block=0x… bytes=…` (debug).
- Errors surface through callers, for example "`the code at 0x… is not the code the hook was written for`" (`DetourError::OtherCode`) usually means a different game build; "`range N (title+0x…) has X references in this image, not Y`" (`MoveError::Sites`) means the table move was refused for this build.

## Performance
- **Edits:** one-time, microseconds each, except `relocate::search`, which scans every byte of code and decodes candidate functions (`relocate.rs:217-290`): a one-time start-up cost likely in the tens to hundreds of milliseconds for a large game (unsure, not measured).
- **detour/replace/call_site at runtime:** one or two extra jumps per call, negligible.
- **callhook:** saves/restores ~10 registers and 6 XMM registers per call, plus a call into Rust: tens of cycles. Fine unless placed on a per-draw path.
- **call_after: takes a global `Mutex` twice per hooked call** (`after.rs:39`, `after.rs:44`) and pushes/pops a thread-local `Vec`. If a hooked call runs on several render threads per frame, the mutex serialises them. On a 6-core CPU with extra recording threads this is a possible (small) contention point. Confidence: medium.
- **Memory:** `call_after` does one `VirtualAlloc` per site for a 24-byte stub (`after.rs:126`), and `callhook::place` one per thunk (`callhook.rs:100`); each reserves 64 KiB of address space. Negligible at the handful of sites used.

## Risks, bugs and oddities
- **detour error path leaks a slot:** if making the target writable fails after the relay was written, `original` has already been set and the slot consumed (`detour.rs:143-148`). The function itself stays unchanged, as documented. Low.
- **`leave()` panics if the thread-local stack is empty** (`after.rs:43`, `expect`). Inside an `extern "C"` function this aborts the process. It can only happen if the hooked callee exits abnormally (longjmp, exception), which the contract forbids. Low.
- **`relocate::layout` trusts header values without bounds checks** (`relocate.rs:90-140`; for example the relocation loop does not check `at + block <= end` the way `prepare.rs:144` does). The game image is trusted, so low.
- **Stack walks are wrong while a `call_after` callee runs** (`after.rs:10-12`), so crash reports from inside such calls show a bogus frame. Low-medium for diagnosis.
- All tools assume **no game thread is running** when they write (non-atomic multi-byte writes). Any future hook installed after start (for example on a settings change) would need a different technique. Medium (design constraint worth knowing).

## How it could be improved
1. **Make `call_after` lock-free:** the site table never changes after start-up, so store it in a leaked slice or `OnceLock<Box<[Site]>>` and index without the mutex. Removes per-call lock traffic on render threads. **[stutter]** impact low-medium, effort small.
2. **Pool callhook/after stubs into shared near pages** like `detour.rs` does, instead of one 64 KiB reservation each. **[maintainability]** impact low, effort small.
3. **Add unit tests for `relocate::search`** with a synthetic image (as `prepare.rs` does), since it is the riskiest tool (it rewrites displacements it found by scanning). **[stability]** impact medium, effort medium.
4. **Add a "hooks summary" log line** listing each installed hook and whether it was refused for this build, to make version mismatches obvious after a game patch. **[maintainability] [stability]** impact medium, effort small.

## Related
- [[larp-loader - loading pipeline (prepare, map, bind, start)]]
- [[larp-loader - render-state replay for added recording threads]]
- [[larp-loader - title-specific fixes (parachute, R2 notch, PS5 rumble)]]
- [[larp - hooks]]
- [[larp - subrender (extra render threads)]]
