---
crate: larp-loader
files:
  - crates/larp-loader/src/replay.rs (537 lines)
lines: 537
tags: [audit, audit/larp-loader, topic/render-threads, topic/cpu, topic/hooks]
aliases: [replay thunk, recording threads, render slots, added slots, extra render threads, subrender, state setters, dirty bits, replay_install, replay_for, replay_bytes, replay_dirty, detour_found, MAX_ADDED, larp_replay_thunk]
---
# Replaying render-state setters for extra recording threads

**In one paragraph:** The game records its GPU command lists on a fixed number of "recording threads", and keeps one copy of the current render state per recording thread (a "slot"). When a state-setting function is called **from** a recording thread it changes only that thread's slot; when it is called from any **other** thread it changes *every* slot, using code the compiler wrote out once per slot the console build has. VODKA adds extra recording threads (slots) so the game can use more PC CPU cores, but the game's "change every slot" code does not know about them. This file fixes that: each such setter is detoured so that, off a recording thread, it is first called once per added slot while the thread pretends to be that slot's recording thread, and then called normally. The result is identical to the game having been built with more slots.

## At a glance
| | |
|---|---|
| Job | Keep added render-recording slots in sync with the game's own slots |
| Runs on | Every game thread that calls a hooked state setter |
| Hot path? | **Yes.** Render state setters are called many times per frame; every call off a recording thread runs the function N+1 times (N = added slots) |
| Depends on | [[larp-loader - code patching (detours, call hooks, data moves)]] (`detour`), `iced-x86`, `title_tls_index` from [[larp-loader - loading pipeline (prepare, map, bind, start)]] |
| Used by | `apps/larp/src/subrender.rs` (`replay_bytes` `:4735`, `replay_dirty` `:4737`, `replay_install` `:4740`, `replay_for` `:1387`, `detour_found` `:4725`, `MAX_ADDED` `:4658`) - see [[larp - subrender (extra render threads)]] |

## How it works

### Setup (called by subrender before the game runs)
1. `replay_bytes(tls_index, flag_at, index_at)` (`replay.rs:386-390`): where, in the game's thread-local block, the "I am a recording thread" flag byte and the slot index byte live.
2. `replay_dirty(rows)` (`replay.rs:403-407`): addresses of three rows of per-slot "dirty" words.
3. `replay_install(functions)` (`replay.rs:429-469`): for each (start, end, dirty bits) it creates an `Entry` (original pointer + dirty bits, leaked, `replay.rs:70-78`, `replay.rs:432`) and a 24-byte stub `mov r11, entry; mov rax, thunk; jmp rax` (`replay.rs:441-447`), then **decodes** the function start with `iced-x86` to find whole instructions of 5+ bytes with no branch and no branch into them (`displaced`, `replay.rs:326-366`) and installs a `detour` to the stub. Functions that cannot be detoured are returned with the reason.
4. `replay_for(index_bytes)` (`replay.rs:394-400`): the slot index bytes of the added threads, up to `MAX_ADDED = 16` (`replay.rs:44`). From now on replays happen. Can be called again at runtime to change the set.

### The thunk (`larp_replay_thunk`, `replay.rs:195-268`)
1. **Recording thread?** Reads `gs:[0x58]` -> TLS array -> game block -> flag byte; if non-zero, jumps straight to the original function (`recording_jump!`, `replay.rs:177-190`). Cost: a few loads.
2. Otherwise saves rcx, rdx, r8, r9, r10, xmm0-3 and the 8 stack arguments (`replay.rs:220-228`, `run!` macro `replay.rs:155-174`).
3. `begin()` (`replay.rs:91-98`) returns how many added runs to make: `ADDED_COUNT` at nesting depth 0, else 0 (a setter called from inside another replayed setter is not replayed again, because the outer replay already went through it once per slot).
4. For each added slot: `pass(left)` (`replay.rs:102-119`) writes that slot's index and flag=1 into the thread's TLS bytes (saving the real index the first time), then calls the original with the same arguments.
5. `restore()` (`replay.rs:124-134`) puts the thread's bytes back, then the original is called **last** as the game called it, so the caller's own state ends up exactly as without the hook (`replay.rs:15-18`).
6. `end()` decrements the depth; returns the last run's RAX and xmm0 (`replay.rs:247-258`).
The thunk has proper SEH unwind directives (`.seh_proc`, `.seh_pushreg`, …) so stack walks and exceptions work through it.

### "Dirty" setters (`larp_replay_dirty_thunk`, `replay.rs:274-311`)
Some setters store only into the first slot and mark every slot dirty. Those are not re-run; the thunk calls the function once, then `end_dirty` ORs the entry's dirty bits into each added slot's word in all three rows (`replay.rs:140-152`).

### Alternative entry
`detour_found(target, end, hook, original)` (`replay.rs:374-382`) is the same decode-then-detour helper exposed for other hooks.

## File by file
- **replay.rs** - everything above. One test (`replay.rs:477-537`) uses the test binary's own TLS block, a naked-asm caller with a float and eight stack arguments, and checks: on a recording thread the function runs once with flag 1; a dirty setter runs once and sets bits only in the added slots' words (indexes 6 and 8 = slots 5+1 and 7+1); a full setter runs for slot 5, slot 7, then the caller's own slot, with arguments forwarded correctly and depth back at 0.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `replay_install` | `replay.rs:429` | Detour each setter to the replay thunk |
| `replay_bytes` | `replay.rs:386` | Where the flag/index bytes live in TLS |
| `replay_for` | `replay.rs:394` | Set which slots are added (≤16) |
| `replay_dirty` | `replay.rs:403` | Where the dirty-bit rows live |
| `replayed` | `replay.rs:410` | Count of replays (diagnostics builds only, else 0) |
| `detour_found` | `replay.rs:374` | Decode-based detour |
| `displaced` | `replay.rs:326` | Find safe instructions to displace |
| `larp_replay_thunk` / `larp_replay_dirty_thunk` | `replay.rs:195`, `:274` | The assembly thunks |
| `MAX_ADDED` | `replay.rs:44` | 16 |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| none here | | The number of added slots is decided by the caller (`apps/larp/src/subrender.rs`) | |
| `MAX_ADDED` | 16 | Hard cap on added slots | `replay.rs:44` |
| `diagnostics` feature | off | Counts replays (`REPLAYED`) | `replay.rs:55-56` |

## Log messages
None in this file. Failures are returned to the caller as `(address, DetourError)`.

## Performance
- **This is CPU work on the game's render-submission path.** Every hooked setter called off a recording thread costs (N+1) calls instead of 1, plus argument copying (`rep movsq` of 8 stack words per run). With e.g. 4 added slots that is 5x the setter work on those calls. On recording threads the overhead is a TLS read and a branch.
- On the owner's PC, which is GPU-limited at 15-25 fps, this mostly matters for frame-time spikes on the main/game thread rather than average fps. The benefit (more parallel recording on a 6-core/12-thread CPU) should outweigh it, but **more added slots is not free**: each one adds a replay of every off-thread setter call.
- No locks and no allocation on the hot path (thread-locals and atomics only).

## Risks, bugs and oddities
- **The recording-thread check dereferences the game's TLS block blindly** (`replay.rs:180-184`). A non-game thread (one with no game TLS block, slot value 0) calling a hooked setter would read near address 0 and crash. Only game code calls these functions, so low.
- **Correctness depends on the caller's knowledge** that each setter does nothing else a repeat would change (`replay.rs:27-29`). A wrong entry in subrender's list would apply side effects N+1 times (for example counters, allocations). Medium, and invisible in logs.
- `replay_for` can change `ADDED_COUNT` while another thread is between `begin()` and its last `pass()`. `pass` uses `count.checked_sub(left)` and returns early if it would underflow (`replay.rs:104`), so it degrades gracefully, but one frame could replay into a slot that is being removed. Low.
- `end_dirty` writes to `row + slot*4` for each added slot (`replay.rs:143-150`) trusting `replay_dirty` was called; with rows still 0 it would write to low addresses. Only if misconfigured. Low.

## How it could be improved
1. **Let the number of added slots follow the CPU** (for example physical cores minus the game's own threads) and expose it as a setting, so a 6-core PC like the owner's does not pay for slots it cannot run in parallel. **[low-end] [stutter]** impact medium, effort small (in subrender).
2. **Count replays in release builds too** (one relaxed atomic) and show it in the F9 overlay, so the cost of added slots can be measured on real hardware. **[maintainability]** impact low, effort small.
3. **Skip replays for setters whose new value equals the slot's current value** (if the setter's state layout is known), cutting redundant work. **[low-end]** impact medium, effort large.

## Related
- [[larp-loader - code patching (detours, call hooks, data moves)]]
- [[larp - subrender (extra render threads)]]
- [[larp-loader - loading pipeline (prepare, map, bind, start)]]
