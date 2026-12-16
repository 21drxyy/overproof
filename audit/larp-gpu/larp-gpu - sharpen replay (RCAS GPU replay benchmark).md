---
crate: larp-gpu
files:
  - crates/larp-gpu/src/sharpen/replay.rs (348 lines)
  - crates/larp-gpu/src/sharpen/replay/device.rs (482 lines)
  - crates/larp-gpu/src/sharpen/replay/record.rs (368 lines)
  - crates/larp-gpu/src/sharpen/replay/telemetry.rs (133 lines)
  - crates/larp-gpu/src/sharpen/replay/wire.rs (200 lines)
lines: 1531
tags: [audit, audit/larp-gpu, topic/sharpening, topic/benchmarking, topic/developer-tools]
aliases: [GPU replay, RCAS replay, vkr file, VKRCAS01, LARP_REPLAY_CAPTURE, LARP_REPLAY_AFTER, LARP_REPLAY_LIVE, sharpen benchmark, NVML clock, tiled RCAS benchmark]
---
# RCAS GPU replay (capture one sharpen dispatch and benchmark shader variants)

**In one paragraph:** a developer tool, only built with the `replay` cargo feature (`sharpen.rs:37-38`). It can (a) **capture** one real linear-HDR RCAS sharpen dispatch from a running game into a `.vkr` file (the input picture, the expected output, the root signature and the shader), and (b) **replay** that dispatch later in its own process, with no game needed, to time a candidate shader (by default the tiled RCAS) against the production one on the GPU, checking every output byte matches. It also has a "live" mode that alternates the two shaders in the running game for timing. Normal players never run any of this.

## At a glance
| | |
|---|---|
| Job | Capture and benchmark the linear HDR RCAS sharpen pass |
| Runs on | Capture: inside `sharpen::record_from` (`sharpen.rs:666-702`) on the title's recording thread, once; landing: host after the list's fence (`record::land`). Replay: a separate offline process (`replay::run`) |
| Hot path? | No (feature-gated; off unless env vars set) |
| Depends on | [[larp-gpu - sharpen (RCAS and CAS on DLSS output)]], [[larp-gpu - host (core state, copy queue and object lifetimes)]] (`offline_host`, `capture::read_back`), `larp_shader::emit::validator`, `blake3` |
| Used by | Developers measuring shader performance |

## How it works

### Capture (`record.rs`)
1. `LARP_REPLAY_CAPTURE` must be an absolute path to a **new** `.vkr` file (`record.rs:58-69`). `LARP_REPLAY_AFTER` (default 120) skips that many eligible dispatches first (`record.rs:70-79`).
2. `begin` (`record.rs:126-162`) only accepts single-mip RGBA16F textures of the dispatch size (`matches_texture`, `record.rs:89-98`) and a strength in (0, 1] and size 8..4096 (`replay.rs:28-37`). It claims the request atomically (`Request::claim`, `record.rs:30-48`) and records a GPU copy of the input (DLSS's scratch).
3. `finish` (`record.rs:169-185`) records a copy of the sharpened output and defers publishing until the list is submitted; an unsubmitted, reset list releases the claim (`Claim::drop`, `record.rs:50-56`).
4. `land` (`record.rs:200-220`), called by the host after that list's fence, reads both readbacks (`Readback::read`, `record.rs:250-280`, validating footprints with `readback_lengths`, `:224-247`) and saves the file (`replay::save_capture` → `wire::save`).

### File format (`wire.rs`)
`VKRCAS01` magic, 12 little-endian words (width, height, strength bits, 0, format 10 = RGBA16F, group counts, root/shader/image lengths), root signature, shader bytecode, input image, expected image, and a BLAKE3 hash of everything before it (`wire.rs:24-61`). `decode` rejects any mismatch, bad checksum or size over the limit (`wire.rs:87-146`). Files are created with `create_new` and synced (`wire.rs:63-72`).

### Replay (`replay.rs::run`, `replay.rs:161-307`)
1. Requires an even block count 2..512 and a new output folder; rejects a capture whose expected image is uniform (`replay.rs:163-177`).
2. Creates an offline D3D12 host, recompiles the production shader and root signature and refuses the capture unless they match byte for byte (`replay.rs:178-186`).
3. Candidate: the tiled RCAS (`source(Rcas, true, true)`) or a trusted DXBC/DXIL file up to 1 MiB that passes the validator (`candidate`, `replay.rs:57-73`); must differ from the baseline.
4. Builds an `Engine` (`device.rs`) with four pipelines: captured, identical copy (control), candidate, and a known-wrong shader that writes zeros (`WRONG`, `replay.rs:77-84`). Verifies each against the expected image; the wrong one must fail (negative control) (`replay.rs:198-208`).
5. Warms the GPU for 900 ms, then runs phase "aa" (baseline vs identical copy) and phase "ab" (baseline vs candidate), each with 64 warm-ups and `blocks` blocks in ABBA/BAAB order (`order`, `replay.rs:107-113`), verifying every sample's output.
6. Writes `direct.hlsl`, `tiled.hlsl`, `run.json` (metadata and hashes) and `samples.csv` (ticks, frequency, GPU clock MHz, VRAM used/budget) (`replay.rs:255-301`).

### The engine (`device.rs`)
A private direct queue, one list/allocator, fence and event (`device.rs:23-41`). Uploads input to `src` and the **bitwise-inverted** expected image to a `poison` texture (`pack`, `device.rs:450-462`) so any texel the shader fails to write is detected. Each sample: copy poison → output, dispatch between two timestamps, resolve, optionally read the image back (`sample`, `device.rs:249-300`). Waits with a 30 s timeout; on a failed wait it quarantines (leaks) the queue rather than freeing objects the GPU may still use (`device.rs:302-323`, `:335-365`).

### GPU clock (`telemetry.rs`)
Loads `nvml.dll` from System32 only and reads the graphics clock, but only if exactly one NVIDIA adapter exists in both DXGI and NVML and it matches the device's LUID (`telemetry.rs:48-124`).

### Live mode (`replay.rs::live`, `replay.rs:126-156`)
With `LARP_REPLAY_LIVE=1`, no capture requested, and card-zone timing on, the in-game sharpen pass alternates baseline/identical/tiled pipelines in a 16-dispatch cycle (`live_arm`, `replay.rs:117-124`) and labels each GPU zone ("aa-A", "ab-B", …) so the existing zone timer measures them.

## File by file
- **`replay.rs`**: capture limits, live comparison, offline `run`, verification. Tests: live cycle order; partial outputs and changed channels rejected.
- **`replay/device.rs`**: the offline GPU engine. Test: row packing preserves padding and poisons every reference byte.
- **`replay/record.rs`**: in-game capture of one dispatch. Tests: an unsubmitted claim re-arms, a submitted one does not; footprint validation.
- **`replay/telemetry.rs`**: optional NVML clock reader. No tests.
- **`replay/wire.rs`**: `.vkr` encode/decode. Test: truncated, corrupted and differently-bound files rejected.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `run` | `replay.rs:161` | Offline benchmark |
| `live` | `replay.rs:126` | In-game A/B pipeline choice |
| `Engine::sample` | `device.rs:249` | One timed, verified dispatch |
| `begin` / `finish` / `land` | `record.rs:126` / `:169` / `:200` | Capture flow |
| `encode` / `decode` | `wire.rs:24` / `:87` | File format |
| `Clock::mhz` | `telemetry.rs:126` | GPU clock |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| cargo feature `replay` | off | Compiles all of this | `sharpen.rs:37` |
| `LARP_REPLAY_CAPTURE` | unset | Absolute path of a new `.vkr` to write | `record.rs:62` |
| `LARP_REPLAY_AFTER` | 120 | Eligible dispatches to skip before capturing | `record.rs:70` |
| `LARP_REPLAY_LIVE` | off | `1`: in-game A/B timing of tiled RCAS | `replay.rs:140` |
| Limits | 8..4096 px, ≤ 4096×2160, strength (0,1], code ≤ 1 MiB | Capture validity | `replay.rs:28-37`, `wire.rs:9-10` |
| Timeouts | 30 s fence wait; 900 ms warm-up | Replay engine | `device.rs:345`, `replay.rs:216` |

## Log messages
- "RCAS replay requires an absolute path to a new .vkr file" (warn).
- "LARP_REPLAY_AFTER must be an unsigned dispatch count" (warn).
- "RCAS replay needs matching single-mip RGBA16F textures" (warn, once).
- "RCAS replay could not record the input readback" / "… output readback" (warn).
- "RCAS replay capture saved" (info) / "RCAS replay capture failed" (warn).
- "live RCAS timing with identical and tiled controls enabled" (info) / "live RCAS comparison unavailable" (warn).
- Console (offline run): "RCAS replay verified N dispatch samples in X ms. GPU times are in samples.csv."

## Performance
Nothing in normal play. A capture adds two full-frame GPU copies and readback buffers (about 2 × 16.6 MB at 1080p RGBA16F) for one frame, then a CPU read and file write on the host's landing thread. Live mode only switches pipelines.

## Risks, bugs and oddities
1. `LIVE` pipeline is only remembered for the production direct linear HDR RCAS (`sharpen.rs:511-513`); captures from SDR or CAS are impossible by design. Low.
2. The saved file is written on whatever thread calls `land` (host fence retirement); a slow disk could stall that thread once (low; one-off).
3. On a failed fence wait the engine leaks the GPU objects deliberately (`device.rs:318`). Correct for safety. Low.

## How it could be improved
1. **[low-end]** Run the replay on an RTX 2070 and publish whether tiled RCAS is faster on Turing; flip `LARP_SHARPEN_RCAS_TILE` default if so. Impact low, effort small.
2. **[maintainability]** Generalise the wire format to other single-dispatch passes (RR conversion, NR proxy) to benchmark them the same way. Impact medium for development, effort medium.

## Related
- [[larp-gpu - sharpen (RCAS and CAS on DLSS output)]]
- [[larp-gpu - cardzones]]
