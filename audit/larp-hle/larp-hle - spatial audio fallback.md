---
crate: larp-hle
files:
  - crates/larp-hle/src/spatial_fallback.rs (728 lines)
lines: 728
tags: [audit, audit/larp-hle, topic/audio]
aliases: [no sound, silent game, spatial audio, ISpatialAudioClient, SteelSeries Sonar, virtual audio device, force stereo, audio endpoint fallback, headphones flag, SpatialAudioInit]
---
# Spatial audio fallback (fix for a silent game)

**In one paragraph:** The game sets up its sound output through Windows Spatial Audio (`ISpatialAudioClient`). Some default playback devices refuse that, typically virtual audio routers such as SteelSeries GG Sonar or VB-Cable, and then the game runs completely silent. This file wraps the game's audio initializer: it lets the game try first; if that fails, it logs exactly which step failed, retries the same device in forced stereo, and then tries the other active output devices (headphones first, then speakers, then other physical outputs, virtual ones last). Ported from larpcity/larp v1.3.0.

## At a glance
| | |
|---|---|
| Job | Detour the game's spatial-audio initializer; diagnose and recover failures |
| Runs on | The game's audio thread, at start and on every playback-device change |
| Hot path? | No |
| Depends on | `larp_loader::detour`, `larp_game::hooks::SpatialAudioInit` (RVAs for 1.0.2.1: init at 0x1E7F580 and the force-stereo flag), Windows Core Audio (`windows` crate) |
| Used by | `apps/larp/src/hooks.rs:200` (`install`) |

## How it works
1. `install(base, spec)` stores the address of the game's `force_stereo` byte and detours the initializer (`crates/larp-hle/src/spatial_fallback.rs:41-56`). Arguments (from disassembly, `:20-30`): `this`, `IMMDevice*`, headphones flag, device-changed flag, config; returns 1 on success.
2. `hook_spatial_init` (`:170-219`) calls the original. Success logs `audio: the title set up its spatial output on the selected endpoint (no fallback)` with the time taken. Failure runs the recovery inside `catch_unwind`.
3. `recover_spatial_init` (`:372-507`):
   - Probes the failed device (`probe_device`, `:303-365`): its id, friendly name, form factor, and whether `Activate(ISpatialAudioClient)`, `GetSupportedAudioObjectFormatEnumerator` and `GetCount` work. Logs `audio: spatial init failed on selected endpoint` with the failing step and HRESULT. If spatial formats exist, retries the same device with `force_stereo = 1` (`retry_with_force_stereo`, `:142-162`, restores the flag if the retry fails).
   - Enumerates active render endpoints, probes each, and ranks viable ones (`rank_fallback_candidates`, `:115-132`): skip the failed id and devices without spatial formats; order by form factor tier (headphones/headset, speakers, other physical, unknown/virtual), then more formats, then enumeration order.
   - For each candidate: call the original with that device and a headphones flag matching its form factor (`headphones_flag_for_form_factor`, `:95-101`); on failure try it again with forced stereo. First success logs `audio: recovered spatial audio using fallback endpoint [with force_stereo=1]`.
   - Returns 0 if nothing worked (still silent).
4. Only the low byte of the flags is logged; the full register values are forwarded untouched (`logged_flag`, `:166-168`).

## File by file
- **`spatial_fallback.rs`**: detour install, candidate ranking (pure, testable), force-stereo retry, Windows probing in `win_probe`. Tests: forwarding of original arguments and logging only flag bytes; Sonar scenario ranking (headset, speakers, HDMI, Sonar chat; VB-Cable and zero-format endpoints excluded); tie-breaks; headphones flag mapping; force-stereo restore/keep/skip/null; probe summary never invents an HRESULT.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `install` | `crates/larp-hle/src/spatial_fallback.rs:41` | Place the detour |
| `hook_spatial_init` | `:170` | Wrapper around the game's init |
| `recover_spatial_init` | `:372` | Diagnose and fall back |
| `rank_fallback_candidates` | `:115` | Order other devices |
| `retry_with_force_stereo` | `:142` | Temporary stereo retry |

## Settings and environment variables
None.

## Log messages
- `audio: the title set up its spatial output on the selected endpoint (no fallback)`: normal case (each start and device change).
- `audio: spatial init failed on selected endpoint` (endpoint name, id, form factor, failing step, HRESULT, format count): the cause.
- `audio: recovered spatial audio on selected endpoint with force_stereo=1`, `audio: recovered spatial audio using fallback endpoint[ with force_stereo=1]`: recovery worked; sound may come out of a different device than the Windows default.
- `audio: spatial init failed with null IMMDevice`, `audio: spatial fallback could not create IMMDeviceEnumerator`, `could not enumerate active render endpoints`, `panic during spatial audio fallback recovery`.

## Performance
Only on start/device change. Probing activates `ISpatialAudioClient` on every active endpoint, which can take tens of milliseconds per device (unsure) on the audio thread, once.

## Risks, bugs and oddities
1. Sound can silently move to a different device (for example the monitor's HDMI speakers) when the default refuses spatial audio; only the log says so. Medium.
2. `dev.as_raw() == device` (`:450`) compares COM pointers from different enumerations, which will rarely match; the failed device is still skipped by its id. Low.
3. A successful stereo retry leaves the game's `force_stereo` byte set to 1 for the rest of the session. Intended. Low.

## How it could be improved
1. **[stability]** Show a one-time overlay notice when a fallback device was chosen, naming it. Impact low-medium, effort small.
2. **[maintainability]** Allow a `settings.ini`/env choice of preferred audio endpoint by name. Impact low, effort medium.

## Related
- [[larp-hle - audio (APU heap, audio coprocessor and XMA decoder)]]
- [[larp-hle - crate overview]]
