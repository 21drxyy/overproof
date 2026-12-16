---
crate: larp-hle
files:
  - crates/larp-hle/src/modules/gameinput/feedback.rs (133 lines)
  - crates/larp-hle/src/modules/gameinput/haptics.rs (1142 lines)
  - crates/larp-hle/src/modules/gameinput/haptics/cadence.rs (305 lines)
lines: 1580
tags: [audit, audit/larp-hle, topic/controller, topic/haptics, topic/audio]
aliases: [rumble mute, vibration strength, Vibration & Haptics Strength, feedback generation, DualSense haptics, PadHaptics, USB haptics, haptic actuators, WASAPI, LARP_DS_HAPTICS, LARP_HAPTICS_GAIN_DB, LARP_HAPTICS_LOG, LARP_MIXER_CADENCE, mixer cadence, mixer hook]
---
# Controller feedback: the vibration slider, DualSense haptics, mixer cadence probe

**In one paragraph:** Three related pieces. `feedback.rs` makes the in-game "Vibration & Haptics Strength" slider work as a true **mute** at 0: the game can still send rumble at 0, so this code stamps every rumble request with a "generation" number and throws away anything from before a mute. `haptics.rs` gives a **USB DualSense real PS5-style haptics**: the Xbox build already mixes the PS5 haptic sounds into an audio group called `PadHaptics` but sends it nowhere; a hook copies that audio out each mixer frame and a thread plays it on channels 3 and 4 (the haptic actuators) of the controller's USB audio device. `cadence.rs` (diagnostics builds only) times how regularly the game's audio mixer runs.

## At a glance
| | |
|---|---|
| Job | Mute all feedback at slider 0; route PadHaptics audio to DualSense actuators; optional mixer timing probe |
| Runs on | Title's settings code (slider); the title's mixer thread (hook, once per mixer frame per group); "larp-haptics" player thread (3 ms loop) |
| Hot path? | The hook runs in the game's audio mixer for every live group, every mixer frame (~5.3 ms of audio per 256 samples at 48 kHz) |
| Depends on | `crate::runtime` (image base/size), Windows WASAPI/COM, [[larp-hle - gameinput playstation (DualSense and DualShock 4 over HID)]] (`present`, `clear_triggers`) |
| Used by | [[larp-hle - settings]] (`set_feedback_strength`, `crates/larp-hle/src/settings.rs:953`), [[larp-hle - gameinput (input hub, polling and readings)]] (`install_dualsense_triggers`, `shutdown`, rumble thread), playstation.rs (`on_playstation_connected`) |

## How it works

### Feedback generation (`feedback.rs`)
- A global counter `GENERATION`; **even = audible, odd = muted** (`crates/larp-hle/src/modules/gameinput/feedback.rs:10-26`).
- `set_feedback_strength(0..=10)` flips the generation only when crossing between 0 and non-zero; values above 10 are ignored (`with_strength`, `:28-34`; `:47-62`). On mute it clears DualSense trigger effects and pending haptics audio.
- `Feedback::motors` packs (generation, low, high) into one u64; `Motors::at` returns zero speeds if the generation is no longer current, so a request queued before a mute (or before mute + unmute) can never replay (`:36-80`). `needs_send` makes the rumble thread send one stop when the generation changes even without a new request (`:82-86`). Non-zero slider positions do **not** apply any extra gain: the game already scales its own levels.

### PadHaptics hook (`haptics.rs`)
1. `install` (`crates/larp-hle/src/modules/gameinput/haptics.rs:900-912`) runs once before the game starts, from `install_dualsense_triggers`.
2. `apply_asked` (`:502-608`): `LARP_DS_HAPTICS=0` disables; with Auto and `LARP_DUALSENSE=0` also disabled (`hook_disabled_by`, `:482-493`). It checks the 17-byte prologue of the mixer's per-group output step at offset 0x4e59960 (game build specific); if it matches, copies the prologue into a fresh executable trampoline and writes a 14-byte jump to `output_step`. Otherwise logs "not hooked ... another build?".
3. `output_step` (`:248-267`): if feedback is enabled and capture is active and this group is `PadHaptics` (found from the mix-group manager and the group index globals, `pad_haptics_group`, `:231-245`), `take` copies the 256 stereo samples into the ring (`:273-306`). Then calls the original.
4. The player starts at once if a PlayStation pad is present or `LARP_DS_HAPTICS=1`; otherwise "standby" until a pad connects (`on_playstation_connected`, `:373-381`).
5. Player thread (`player::run`, `:645-682`): finds an **active render endpoint whose name contains "DualSense" or "Wireless Controller" and whose mix format has exactly 4 channels** (USB only; Bluetooth endpoints are stereo or unavailable) (`select_endpoint`, `:692-713`). If none, warns once and retries every 3 s (woken early on pad connect).
6. `play` (`:757-894`): WASAPI shared mode, 40 ms buffer, keeps about **25 ms** queued; loop sleeps **3 ms**; trims the ring to at most 2048 frames (~43 ms) so latency stays bounded; writes samples × gain into channels 3 and 4, zero elsewhere (`interleave`, `:191-200`); supports 32-bit float or 16-bit. On a mute/unmute it stops and resets the stream to drop audio already queued. When nothing is queued the endpoint plays silence rather than adding latency.
7. Gain: default **+8 dB** (the game's PC value is +14 dB, which clips), `LARP_HAPTICS_GAIN_DB` overrides, clamped to -24..+24 dB (`:71`, `:203-225`).
8. `stop` (`:453-458`): on exit, stop capture and wake the player.

### Mixer cadence probe (`cadence.rs`, diagnostics feature only)
- `LARP_MIXER_CADENCE=1` arms a probe through the existing hook (it never installs the hook by itself) (`on_hook`, `crates/larp-hle/src/modules/gameinput/haptics/cadence.rs:130-168`).
- It pins the first group that has an output object and records the QPC time and thread of each visit into a fixed array of 300 s worth of slots (`LIMIT`, `:14`; `Probe::record`, `:67-99`), lock-free.
- Every GPU report it logs median and worst interval between visits, never bridging a thread or output change (`report`, `:193-225`). The file warns that a long gap alone does not prove an audio underrun.

### Low frame rates
The mixer runs on its own thread, independent of the GPU frame rate; haptics audio latency is bounded by the 25 ms target plus 43 ms backlog cap, not by fps. Rumble requests come from the game's input update, which runs per frame, so at 15-25 fps rumble changes arrive at most 15-25 times a second.

## File by file
- **`crates/larp-hle/src/modules/gameinput/feedback.rs`** (133 lines): generation counter, `Feedback`, `Motors`, `set_feedback_strength`. Tests: non-zero strength keeps levels, invalid values ignored, queued requests cannot replay after mute, one stop is sent without a new request.
- **`crates/larp-hle/src/modules/gameinput/haptics.rs`** (1142 lines): offsets of the game's mixer structures, ring buffer, interleaving, gain parsing, the hook, player start/stop/wake, live-mode setters (dead code in this fork), WASAPI player. Tests: slider mutes all feedback (child process), ring order and dropping, channel 3/4 interleave, endpoint names and selection, prompt wake, mode/env parsing, gain clamping.
- **`crates/larp-hle/src/modules/gameinput/haptics/cadence.rs`** (305 lines): lock-free visit probe and report. Tests: arming rules, pinning one group, gaps never bridging threads/outputs, waiting for unpublished slots.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `Feedback`, `Motors`, `set_feedback_strength` | `crates/larp-hle/src/modules/gameinput/feedback.rs:13`, `:67`, `:47` | Mute-safe rumble requests |
| `apply_asked`, `install` | `crates/larp-hle/src/modules/gameinput/haptics.rs:502`, `:900` | Hook the mixer output step |
| `output_step`, `take` | `crates/larp-hle/src/modules/gameinput/haptics.rs:248`, `:273` | Copy PadHaptics audio |
| `Ring` | `crates/larp-hle/src/modules/gameinput/haptics.rs:117` | Mixer-to-player buffer |
| `player::run`, `player::play`, `select_endpoint` | `crates/larp-hle/src/modules/gameinput/haptics.rs:645`, `:757`, `:692` | WASAPI playback |
| `Probe`, `observe`, `report` | `crates/larp-hle/src/modules/gameinput/haptics/cadence.rs:50`, `:172`, `:193` | Mixer cadence |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| In-game Vibration & Haptics Strength | game | 0 mutes rumble, trigger effects and haptics | `crates/larp-hle/src/settings.rs:953` → `feedback.rs:47` |
| `LARP_DS_HAPTICS` | auto | 0 off, 1 force on, unset/auto = on when a PlayStation pad is present | `crates/larp-hle/src/modules/gameinput/haptics.rs:506` |
| `LARP_HAPTICS_GAIN_DB` | 8 | Actuator gain, clamped ±24 dB | `crates/larp-hle/src/modules/gameinput/haptics.rs:224` |
| `LARP_HAPTICS_LOG` | off | Logs group state once and levels every 5 s | `crates/larp-hle/src/modules/gameinput/haptics.rs:526` |
| `LARP_MIXER_CADENCE` | off | Diagnostics builds: mixer timing probe | `crates/larp-hle/src/modules/gameinput/haptics/cadence.rs:131` |
| `LARP_DUALSENSE=0` | - | Also disables the hook in Auto haptics mode | `crates/larp-hle/src/modules/gameinput/haptics.rs:488` |
| Constants | RING 4096, BACKLOG 2048, buffer 40 ms, target 25 ms, loop 3 ms, retry 3 s | Player tuning | `crates/larp-hle/src/modules/gameinput/haptics.rs:68-71`, `:637-638`, `:816`, `:680` |
| Test-only | `LARP_TEST_CONTROLLER_FEEDBACK`, `LARP_DS_TRIGGERS` | child test | `crates/larp-hle/src/modules/gameinput/haptics.rs:924-929` |

## Log messages
- `controller feedback: applied in-game Vibration & Haptics Strength` (strength, muted) (info).
- `haptics: the PadHaptics submix goes to the DualSense's actuators (...)` (info): player started, with gain.
- `haptics: mixer hook ready in standby (will start automatically when a PlayStation pad connects ...)` (info).
- `haptics: not hooked, the mixer's output step is not the expected code (another build?)` (warn): game build differs; no haptics.
- `haptics: no 4-channel DualSense audio endpoint (connect it by USB); looking again every few seconds` (warn): Bluetooth or not plugged in.
- `haptics: playing on the controller's channels 3 and 4` (info); `haptics: playback stopped; looking for the controller again` (warn); `the controller's mix format is not 32-bit float or 16-bit` / `rate is not 48 kHz` (warn).
- `haptics: levels` (info, with `LARP_HAPTICS_LOG=1`): mixer frames/s, dropped, peak dB, played/s, starved.
- `LARP_HAPTICS_GAIN_DB is outside -24..+24 dB; clamped` (warn).
- `audio: mixer cadence armed` / `audio: mixer group visits ...` / `audio: mixer cadence unavailable` (diagnostics).

## Performance
- The hook adds a few loads and a compare per mixer group per mixer frame; copying 512 floats under a mutex only for the PadHaptics group. Very small.
- The player thread wakes every 3 ms (~333 times a second) while a USB DualSense endpoint is found; otherwise it sleeps 3 s between searches. Small, but measurable on a 6-core CPU.
- No GPU or video memory use.

## Risks, bugs and oddities
1. Offsets (`OUTPUT_STEP`, `MANAGER`, `PAD_HAPTICS_ID`, group layout, `crates/larp-hle/src/modules/gameinput/haptics.rs:43-61`) are tied to one game build; the prologue check makes a mismatch safe but haptics silently absent. Confidence: high.
2. The mixer thread and player share a `Mutex<Ring>`; if the player holds it during a slow COM call the mixer thread would wait. In practice the lock is only held for copies (`:841-855`). Confidence: low risk.
3. Live setters (`set_live_mode`, `set_gain_db`, `is_hooked`) are dead code in this fork (`:384-440`): gain and mode only change by restarting with new env vars. Confidence: high.
4. Bluetooth DualSense gets no haptics (only USB exposes the 4-channel endpoint). Confidence: high (by design).

## How it could be improved
1. **Event-driven player** [low-end]: use WASAPI event mode (`AUDCLNT_STREAMFLAGS_EVENTCALLBACK`) instead of a 3 ms sleep loop. Impact: low. Effort: medium.
2. **Wire gain and mode into F10** [maintainability]. Impact: low. Effort: small.
3. **Lock-free ring** (single producer/consumer) [stutter]: removes any chance of the game's mixer thread waiting. Impact: low. Effort: small.

## Related
- [[larp-hle - gameinput playstation (DualSense and DualShock 4 over HID)]]
- [[larp-hle - gameinput (input hub, polling and readings)]]
- [[larp-hle - settings]]
