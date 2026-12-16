---
crate: larp-gpu
files:
  - crates/larp-gpu/src/nvprofile.rs (440 lines)
  - crates/larp-gpu/src/aftermath.rs (408 lines)
lines: 848
tags: [audit, audit/larp-gpu, topic/nvidia, topic/stability, topic/diagnostics]
aliases: [NVIDIA driver profile, shader heap setting, 0x001ABC0F, larp nvprofile, configure.cmd, NVIDIA Profile Inspector, Aftermath, Nsight Aftermath, GPU crash dump, nv-gpudmp, LARP_AFTERMATH, LARP_AFTERMATH_PATH, device removed]
---
# NVIDIA driver profile fix and Aftermath crash dumps

**In one paragraph:** Two NVIDIA-only helpers that run before the D3D12 device is made (`crates/larp-gpu/src/host.rs:2284-2285`). `nvprofile.rs` writes one hidden NVIDIA driver setting (id `0x001ABC0F`, bit `0x40000000`) into this program's driver profile; it makes the driver's shader heap larger, and without it the game is reported to crash on NVIDIA. It replaces a manual NVIDIA Profile Inspector step. `aftermath.rs` is opt-in crash diagnostics: with `LARP_AFTERMATH=<folder>` it loads NVIDIA's Aftermath library so that when the GPU faults ("device removed"), the driver's crash record is saved as files Nsight Graphics can open.

## At a glance
| | |
|---|---|
| Job | Ensure the shader heap driver setting; optionally capture GPU crash dumps |
| Runs on | Startup (before the device), `larp nvprofile` command, driver threads on a fault |
| Hot path? | No |
| Depends on | NVAPI via `reflex::interface` (`crates/larp-gpu/src/nvprofile.rs:195`), Aftermath SDK DLL |
| Used by | `host.rs` startup, `host::fail` / device-removed handling (`wait_dump`), Windows package `configure.cmd` |

## How it works

### Driver profile (`nvprofile.rs`)
1. `ensure` (`crates/larp-gpu/src/nvprofile.rs:346-364`): skipped in tests, under Wine, or without NVAPI.
2. `write` (`crates/larp-gpu/src/nvprofile.rs:257-329`): open a driver settings session; find the profile that already contains this exe's full path; if none, put the exe name into a profile named `larp` (created if missing). Read setting `0x001ABC0F`; OR in bit `0x40000000`; write and save **only if something changed**, so later starts do nothing.
3. Writing needs administrator rights (status -137). `apply` at game start logs what happened (`crates/larp-gpu/src/nvprofile.rs:374-405`); `larp nvprofile` (`command`, `crates/larp-gpu/src/nvprofile.rs:411-440`) prints one line and exits 0 set, 1 failed, 2 needs admin, 3 nothing to do. `configure.cmd` runs it as user, then as admin if needed.
4. The change persists in the driver after Overproof is removed; undo by deleting the profile. Whether a write takes effect in the same run is unknown, so the log says the next start has it for certain.

### Aftermath (`aftermath.rs`)
1. Only with `LARP_AFTERMATH` set, not under Wine (`folder`, `crates/larp-gpu/src/aftermath.rs:114-126`). When wanted, host objects get debug names (`wanted`, `crates/larp-gpu/src/aftermath.rs:130-132`).
2. `enable` (`crates/larp-gpu/src/aftermath.rs:160-240`): create the folder, load `GFSDK_Aftermath_Lib.x64.dll` from `LARP_AFTERMATH_PATH` or by name, enable crash dumps (API 0x21B) with deferred shader debug info.
3. `initialize` (`crates/larp-gpu/src/aftermath.rs:244-259`): on the new device, ask for resource tracking and shader debug info (not shader error reporting, markers or call stacks).
4. On a fault the driver calls `on_dump` (`crates/larp-gpu/src/aftermath.rs:349-378`): writes `larp-<pid>-<date>_<time>.nv-gpudmp`, a decoded `.json` beside it, and starts a 15 s timer that ends the run if nothing else does. `on_debug_info` writes `shader-<id>.nvdbg` files (`crates/larp-gpu/src/aftermath.rs:383-401`).
5. `wait_dump` (`crates/larp-gpu/src/aftermath.rs:266-290`): after device removal, waits up to 10 s for the driver to notice a fault, then 30 s for the dump.

## File by file
**`crates/larp-gpu/src/nvprofile.rs`** (440 lines): NVAPI DRS function ids and structure layouts with size asserts, `write`, `ensure`, `apply`, `command`, and one test that GPU tests never touch the driver database (`crates/larp-gpu/src/nvprofile.rs:366-369`).

**`crates/larp-gpu/src/aftermath.rs`** (408 lines): Aftermath constants and function table, enable/initialize, dump wait, JSON decode, the three driver callbacks. No tests.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `nvprofile::ensure` | `crates/larp-gpu/src/nvprofile.rs:346` | Checks/writes the setting |
| `nvprofile::apply` | `crates/larp-gpu/src/nvprofile.rs:374` | Startup log line |
| `nvprofile::command` | `crates/larp-gpu/src/nvprofile.rs:411` | `larp nvprofile` |
| `aftermath::enable` | `crates/larp-gpu/src/aftermath.rs:160` | Loads library, enables dumps |
| `aftermath::wait_dump` | `crates/larp-gpu/src/aftermath.rs:266` | Waits for the dump |
| `on_dump` | `crates/larp-gpu/src/aftermath.rs:349` | Writes dump + JSON |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| Driver setting `0x001ABC0F` bit `0x40000000` | written once | Larger driver shader heap | `crates/larp-gpu/src/nvprofile.rs:57-58` |
| Profile name | `larp` | Profile for a program with none | `crates/larp-gpu/src/nvprofile.rs:61` |
| `LARP_AFTERMATH` | unset | Dump folder, enables Aftermath | `crates/larp-gpu/src/aftermath.rs:118` |
| `LARP_AFTERMATH_PATH` | beside program | Folder of the Aftermath DLL | `crates/larp-gpu/src/aftermath.rs:166` |
| `END_S` | 15 s | End the run after a dump | `crates/larp-gpu/src/aftermath.rs:72` |
| Dump wait | 10 s / 30 s | `wait_dump` limits | `crates/larp-gpu/src/aftermath.rs:277` |

## Log messages
- `NVIDIA driver profile: the shader heap setting is set` (normal every start).
- `NVIDIA driver profile: the shader heap setting was written for this program; ... the next start has it for certain`.
- `NVIDIA driver profile: the shader heap setting is not set, and writing it needs administrator rights: run larp nvprofile as administrator once ...` **If you see this, crashes on NVIDIA are more likely; run the package's configure.cmd.**
- `NVIDIA driver profile: the shader heap setting could not be written; set it by hand ...`.
- `Aftermath: the card driver's dump of a fault` (path), `Aftermath: the dump decoded`, `Aftermath: no dump, the driver named no fault of the card in 10 s`, `Aftermath: the library did not load ...; off`, `Aftermath: crash dumps were not enabled: <reason>; off`.

## Performance
- nvprofile: a few NVAPI calls at startup; no write after the first successful one.
- Aftermath: resource tracking and shader debug info cost driver CPU time and some memory for the whole run; use only when chasing GPU crashes.

## Risks, bugs and oddities
1. **Aftermath DLL loaded by bare name** when `LARP_AFTERMATH_PATH` is unset (`crates/larp-gpu/src/aftermath.rs:168`), so Windows' search order decides which file loads. Low (opt-in debug feature).
2. **Undocumented driver setting**: its exact meaning comes from community knowledge, not NVAPI headers (`crates/larp-gpu/src/nvprofile.rs:6-9`). Medium.
3. **The 15 s end timer** can end a run that was still writing other diagnostics. Low.

## How it could be improved
1. **Show the profile status in the F10 menu** (set / needs admin) so users know whether the crash fix is active **[stability]**. Impact medium, effort small.
2. **Load Aftermath by full path** (exe folder) **[stability]**. Impact low, effort small.

## Related
- [[larp-gpu - streamline and reflex (DLSS-G plumbing and latency)]] (shared NVAPI loader)
- [[larp-gpu - host (submission and presents)]]
