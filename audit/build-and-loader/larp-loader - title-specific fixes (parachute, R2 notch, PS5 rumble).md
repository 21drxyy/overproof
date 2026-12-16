---
crate: larp-loader
files:
  - crates/larp-loader/src/parachute_guard.rs (228 lines)
  - crates/larp-loader/src/vehicle_notch.rs (315 lines)
  - crates/larp-loader/src/ps5_rumble.rs (145 lines)
lines: 688
tags: [audit, audit/larp-loader, topic/game-fixes, topic/input, topic/dualsense]
aliases: [parachute guard, parachute mission crash, LARP_PARACHUTE_GUARD, R2 notch, throttle notch, adaptive trigger, DualSense trigger, vehicle trigger, PS5 rumble curve, rumble split, haptics, PlayStation pad]
---
# Game-specific fixes: parachute-mission crash guard, DualSense R2 notch, PS5 rumble curve

**In one paragraph:** Three small, build-specific patches that live in the loader because they touch the game's code directly. The **parachute guard** (opt-in) recovers one known crash in the Series X 1.0.2.1 parachute stage, where the game's script interpreter makes a virtual call on an optional object that was already cleared. The **R2 notch** copies a feature from the game's PS5 version: with a DualSense, the right trigger gets a "bump" at 70% of its travel in most cars. The **PS5 rumble curve** makes single-strength rumble feel like the PS5 version by splitting it between the two motors with the PS5's curve. The last two only act while a PlayStation pad is active.

## At a glance
| | |
|---|---|
| Job | Recover one script crash; port the PS5 throttle-notch trigger effect and rumble split |
| Runs on | Parachute: inside the crash handler, on the faulting thread. Notch: the game thread that runs the per-frame vehicle trigger producer. Rumble: the game's pad/rumble thread |
| Hot path? | Notch: once per frame (small). Rumble: per rumble update (small). Parachute: only on that one access violation |
| Depends on | [[larp-loader - crash reporter and AMD instruction fallbacks]] (calls `parachute_guard::recover`), [[larp-loader - code patching (detours, call hooks, data moves)]] (`call_site`) |
| Used by | `apps/larp/src/run.rs:265-271` (parachute), `crates/larp-hle/src/modules/gameinput/playstation.rs:225-226, 655-669` (notch, rumble install and on/off) - see [[larp-hle - gameinput (controllers, DualSense)]] |

## How it works

### Parachute guard (`parachute_guard.rs`)
- Enabled only when `LARP_PARACHUTE_GUARD=1` (`apps/larp/src/run.rs:265`) **and** the full BLAKE3 hash matches build 1.0.2.1 (`parachute_guard.rs:12`) **and** the bytes at the fault and resume addresses match (`matches_image`, `parachute_guard.rs:39-43`). Logs `parachute mission guard enabled` or `... unavailable for this title image` (in run.rs).
- `recover` (`parachute_guard.rs:94-143`) accepts only an exact fingerprint: a read access violation at address 0, at `base+0x3de5cea`, with r15=0, r14=3 (argument count), rbx=0x82a6 (method type), rbp=40 (method slot) (`parachute_guard.rs:103-116`), and then checks the interpreter's state through the stack: program id `0x3f825ed2`, next script bytes, the VM stack pointer in r13, and arguments `[0, 0x863939b8, 1]` (`matched_call`, `parachute_guard.rs:65-92`). All reads use `ReadProcessMemory`, so a stale pointer cannot fault again.
- Recovery: pops two of the three arguments off the script VM's stack (the zero receiver stays as the "false" result), sets rbp/rdi as the interpreter expects and resumes at the post-call dispatch `base+0x3de5e47` (`parachute_guard.rs:121-142`). The script's own "object unavailable" branch then runs.
- Test (`parachute_guard.rs:145-228`) builds a fake image, program, VM and stack and checks that every single mismatch is refused, then that the real case resumes correctly.

### R2 notch (`vehicle_notch.rs`)
- `install(base, size, log, active)` (`vehicle_notch.rs:242-277`) retargets the producer call at `base+0xd1ab6a` (expected bytes computed at compile time, `vehicle_notch.rs:231-235`) to `producer` via `detour::call_site`. A mismatch logs `R2 notch: not installed, the call is not the expected one (another build?)`.
- `producer` (`vehicle_notch.rs:122-130`) calls the game's original Xbox producer, then, if `ACTIVE`, runs `notch` (`vehicle_notch.rs:136-228`), a port of the PS5 block: find the player's vehicle; skip class 8; ask the game's control mode, profile chooser, producer gate and two vehicle components; read the right trigger from the pad object at +0x4c (`throttle`, `vehicle_notch.rs:100-113`); decide with `decide` (`vehicle_notch.rs:79-96`); then find the notch source (`1937662562`) and either set its key (apply) or clear it.
- `decide`: gate off -> no; classes 9-11 -> yes; "geared" (component 17 words set) -> yes and record the throttle; otherwise hold while the trigger stays within ±0.1 of the recorded value, else drop and reset the record to -1.
- Logs each change of decision when logging is on: `R2 notch (PS5 vehicle block)` with class, gate, flags, throttle, apply, key.
- `set_active(on)` and `set_pad(pad)` are called by the PlayStation input code when a pad connects/disconnects.
- Tests: decision table (`vehicle_notch.rs:283-304`) and that the expected call bytes target the producer (`vehicle_notch.rs:306-314`).

### PS5 rumble curve (`ps5_rumble.rs`)
- `install(base, size, active)` (`ps5_rumble.rs:94-125`) replaces a function-pointer table entry at `base+0x6194e18` with `single`, after checking it holds the expected emitter (`base+0x41c5e30`); otherwise logs `PS5 rumble curve: not installed, the table entry is not the expected emitter (another build?)`.
- `single` (`ps5_rumble.rs:62-87`): if inactive, calls the original Xbox emitter; otherwise reads strength at +0x10, splits it with `split` and calls the game's two-motor emitter with a struct built like the Xbox one.
- `split` (`ps5_rumble.rs:45-60`): below 0.1 only the small motor at `5.8333v+0.41667`; 0.1-0.9 the large motor at `0.925v+0.075`; from 0.9 also the small motor full. (The Xbox curve is described in `ps5_rumble.rs:13-14`.)
- Test `ps5_split` (`ps5_rumble.rs:131-144`).

## File by file
- **parachute_guard.rs** - opt-in crash recovery for one script call, with an exhaustive negative test.
- **vehicle_notch.rs** - DualSense R2 throttle notch ported from the PS5 build; 2 tests.
- **ps5_rumble.rs** - PS5 single-strength rumble split; 1 test.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `enable_parachute_guard` | `parachute_guard.rs:33` | Turn the guard on for a verified image |
| `recover` / `recover_for` | `parachute_guard.rs:94`, `:102` | Fingerprint and recover the fault |
| `vehicle_notch::install` | `vehicle_notch.rs:242` | Hook the vehicle trigger producer |
| `vehicle_notch::set_active` / `set_pad` | `vehicle_notch.rs:68`, `:73` | Runtime on/off and pad pointer |
| `decide` | `vehicle_notch.rs:79` | PS5 notch decision |
| `ps5_rumble::install` / `set_active` | `ps5_rumble.rs:94`, `:39` | Hook and toggle the rumble split |
| `split` | `ps5_rumble.rs:45` | PS5 motor curve |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `LARP_PARACHUTE_GUARD` | unset (off) | `1` enables the parachute-mission recovery on build 1.0.2.1 | `apps/larp/src/run.rs:265` |
| notch `log` flag, `active` flags | set by caller | Notch decision logging; whether a PlayStation pad is active | `vehicle_notch.rs:242`, `ps5_rumble.rs:94` (callers in `larp-hle/.../playstation.rs`) |

## Log messages
- `parachute mission guard enabled` / `parachute mission guard unavailable for this title image`.
- `R2 notch: the PS5 vehicle block runs after the title's vehicle trigger producer` (info) / `R2 notch: hook placed in standby until a PlayStation pad connects` (debug) / `R2 notch: not installed …` (warn).
- `R2 notch (PS5 vehicle block)` (info, on change, when logging is on).
- `PS5 rumble curve: single-strength rumble is split between the motors as on the PS5` / `… hook placed in standby …` / `… not installed …`.

## Performance
Negligible: a few title-function calls and memory reads per frame for the notch when a DualSense is active, nothing otherwise. The parachute check runs only on access violations and first tests a single atomic (`parachute_guard.rs:95-98`).

## Risks, bugs and oddities
- **Notch reads the pad object pointer after the pad may be gone** (`vehicle_notch.rs:101-107`; the comment assumes the pad outlives play). If `ACTIVE` stays true briefly after a disconnect frees the object, this is a read of freed memory. Confidence: low-medium.
- **Notch and rumble are gated only by byte checks, not the build hash** (`vehicle_notch.rs:243-266`, `ps5_rumble.rs:96-107`); `ps5_rumble` checks a pointer value, which is weaker evidence than code bytes. Another build would almost certainly fail the check rather than misbehave. Low.
- `ps5_rumble::install` stores `BASE`/`ACTIVE` before the `VirtualProtect` that may fail (`ps5_rumble.rs:108-114`); harmless because the slot is then unchanged. Low.
- The parachute guard is **off by default**, so players hitting that crash must know the variable. Medium (usability).

## How it could be improved
1. **Expose the parachute guard as a launcher toggle** (or enable it by default on 1.0.2.1, since its fingerprint is extremely strict). **[stability]** impact medium, effort small.
2. **Clear `PAD` in the disconnect path** (alongside `set_active(false)`) so the notch can never read a freed pad. **[stability]** impact low, effort small.
3. **Gate notch/rumble installs by the build hash** like `hooks.rs` and the parachute guard. **[maintainability]** impact low, effort small.

## Related
- [[larp-loader - crash reporter and AMD instruction fallbacks]]
- [[larp-loader - code patching (detours, call hooks, data moves)]]
- [[larp-hle - gameinput (controllers, DualSense)]]
