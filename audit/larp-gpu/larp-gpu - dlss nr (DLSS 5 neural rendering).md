---
crate: larp-gpu
files:
  - crates/larp-gpu/src/dlss/nr.rs (1679 lines)
lines: 1679
tags: [audit, audit/larp-gpu, topic/dlss, topic/neural-rendering, topic/presentation, topic/experimental]
aliases: [DLSS 5, DLSS-NR, neural rendering, Feature 18, nvngx_dlssnr.dll, neural_rendering, neural_rendering_scale, NR proxy, NR resolve, openNR]
---
# DLSS 5 neural rendering (NR) on the finished picture

**In one paragraph:** an experimental, off-by-default effect that runs NVIDIA's "DLSS 5 neural rendering" network (NGX feature 18, not in the public headers) over the **finished** picture at present time, using the frame's depth and motion vectors as guides. It runs after upscaling and before frame generation, so generated frames include its result. Our own compute shader first makes an 8-bit "proxy" copy of the picture at the model's working size (100/75/50/25%), the model is evaluated on the proxy, and a second pass lays the model's change back onto the full picture (as a direct copy at full size SDR, or as a per-channel light ratio when the model worked smaller or the picture is HDR10). Which DLL is used and how it is verified is in [[larp-gpu - dlss nr runtime (model discovery, openNR, timing)]].

**For the owner:** an RTX 2070 qualifies for the "openNR" path (`dlss/nr/runtime.rs:104-105`) with driver 610.88 or newer, but this is a large network running every frame at 1080p on a card that is already the bottleneck at 15 to 25 fps. Keep it off.

## At a glance
| | |
|---|---|
| Job | Enhance the presented picture with NGX feature 18 |
| Runs on | `present` from `Host::present` under the presenter lock, once per presented frame |
| Hot path? | Yes when on (two compute passes + model evaluation per frame on our own list) |
| Depends on | [[larp-gpu - dlss (upscaler switch, DLSS Super Resolution)]] (NGX, `Map`), [[larp-gpu - dlssfg (frame generation)]] (`peek_for_nr` guides), [[larp-gpu - host (core state, copy queue and object lifetimes)]] (`run_own_over_picture`, `log_video_memory`), [[larp-gpu - hdr (HDR10 output)]], [[larp-gpu - barriers]] |
| Used by | Host presenter, F10 status (`status`), [[larp-gpu - overlay perf (F9 performance panel)]] advisor |

## How it works

### 1. On, off and "epochs"
- `ask(Some(true))` sets `EPOCH` from 0 to `PENDING` (1); off sets 0 (`nr.rs:110-117`). Only settings.ini / F10 drive it; no environment variables (`nr.rs:89-92`).
- At the next present with an upscaler on, `runtime::check` runs the one-time model discovery; success moves `EPOCH` to a unique value > 1 (`nr.rs:1067-1076`). A failure gives up for the run (`give_up`, `nr.rs:285-290`) with an F10 message limited to 74 characters (`failure_status`, `nr.rs:238-246`).
- `suspend` (`nr.rs:277-282`) drops back to `PENDING` when the upscaler is turned off, so stale guides are never reused.
- NR requires DLSS, FSR or XeSS upscaling to be on (`nr.rs:1053`, `:257-259`), because the guides come from the upscaler dispatch.

### 2. Working scale
`ask_scale` snaps to 1.0/0.75/0.5/0.25 (`nr.rs:134-153`). `Resolution::update` debounces changes by 250 ms so dragging the F10 slider does not rebuild the feature repeatedly (`nr.rs:160-187`). `work_size` keeps sides even and at least 64 px (`nr.rs:191-197`).

### 3. Per present (`present` → `evaluate`, `nr.rs:1047-1442`)
1. Takes the latest guides (`crate::dlssfg::peek_for_nr`); skips if none or the same dispatch serial as last time (`fresh_dispatch`, `nr.rs:387-389`, `:1145-1147`).
2. Accepts only plain 8- or 10-bit single-mip textures at least 64 px, and HDR10 only as 10-bit (`picture`, `nr.rs:310-333`; `valid_surface`, `:335-351`), with format support checked (`usable`, `:353-372`). scRGB HDR is shown unchanged.
3. On a new size/format/working size: retires old textures and feature; checks a lower bound of free video memory (picture × 4 bytes + work × 8 bytes) (`fits_budget`, `nr.rs:374-385`; otherwise gives up: "Insufficient local GPU memory for Neural Rendering"); makes the proxy and model textures (RGBA8 at work size) and a resolved texture at full size (`nr.rs:1185-1211`), counted in the FrameGen pool.
4. First time: opens the backend session and creates the feature on a list of its own; that frame is shown unchanged and evaluation starts once that list has finished (`nr.rs:1212-1275`).
5. Records on one of our own direct lists (`State::run`, `nr.rs:809-870`), submitted behind the title's work and every compute flight (`run_own_over_picture`): pass 1 (mode 0) picture → proxy; model evaluation (`set_evaluation`, `nr.rs:968-1030`: colour, depth, motion vectors, output, sub-rectangles, motion scale, `Reset` on new feature/gap/title reset); pass 2 (mode 1) picture + proxy + model → resolved texture (`nr.rs:1312-1384`). The shader is `nr/shader.hlsl` (`nr.rs:457`; not in this audit's file list).
6. Success: the presenter shows the resolved texture (returned `Arc<HostTexture>`). Failure: counts; first refusal logs; `0xBAD0000C` (driver too old) or 8 failures in a row give up (`GIVE_UP_AFTER`, `nr.rs:87`, `:1411-1431`).
7. Everything the list uses is retired only after our fence passes it (`retire`, `reap_completed`, `nr.rs:734-742`, `:787-801`). Device removal (fence value `u64::MAX`) stops the process via `host::fail` rather than freeing in-use objects (`nr.rs:772-784`).
8. Descriptors: a ring of 16 frames × 8 views; a frame whose slot is still in flight is skipped ("busy") (`nr.rs:479-482`, `:1261-1267`).

### 4. Model tuning (fixed)
`Tuning::DEFAULT` (`nr.rs:211-220`): preset 0, style 0, intensity 1, local structure 1, local tone 0, skin structure −1, auto mask on. No interface/mask inputs (`configure_creation`, `nr.rs:923-956`).

## File by file
- **`dlss/nr.rs`**: state machine, textures, compute passes, list submission and retirement, status. Tests: same guides never evaluated twice; device-removed fence never retires; descriptor reuse waits for the fence; bad surfaces and low budget bypass; 8/10-bit and HDR10 rules; working sizes; quarter scale; slider debounce; F10 error fits one row; status names; shader compiles; guide regions; motion scale 0 means 1; off by default and suspend keeps the preference.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `ask`, `asked`, `epoch`, `suspend` | `nr.rs:110-130`, `:277` | On/off state |
| `ask_scale`, `Resolution` | `nr.rs:134`, `:160` | Working scale + debounce |
| `present` / `evaluate` | `nr.rs:1047` / `:1111` | Per-frame work |
| `picture`, `valid_surface`, `fits_budget` | `nr.rs:310`, `:335`, `:374` | Eligibility |
| `Pass` | `nr.rs:447` | Root signature, PSO, descriptor ring |
| `State::run` | `nr.rs:809` | Our own list + fence |
| `status` | `nr.rs:250` | F10 text |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| settings `neural_rendering` | off | On/off | `nr.rs:110` |
| settings `neural_rendering_scale` | 100% | Model working size | `nr.rs:134` |
| `GIVE_UP_AFTER` | 8 | Refusals before giving up | `nr.rs:87` |
| `MAX_RATIO` | 2.0 | Max brightening of a pixel in ratio mode | `nr.rs:84` |
| Debounce | 250 ms | Scale change settle time | `nr.rs:174` |
| `VIEW_RING` × `VIEWS_PER_FRAME` | 16 × 8 | Descriptor ring | `nr.rs:479-482` |
| `PROXY_FORMAT` | RGBA8 UNORM | Model input/output format | `nr.rs:79` |

## Log messages
- "DLSS neural rendering: off for the rest of the run: <why>" (warn).
- "DLSS neural rendering: not applied to a picture of this kind …" (info, once).
- "DLSS neural rendering: feature made (experimental; …)" (info).
- "DLSS neural rendering: the first frame was evaluated" (info).
- "DLSS neural rendering: NGX refused an evaluation; the frame is shown as it is" (warn, first of a run of failures).
- "DLSS neural rendering: local submission statistics" (debug, first and every 300th).
- "DLSS neural rendering: no host list" / "a list of ours did not record" (warn).
- "DLSS neural rendering: off; its feature and textures are released" (info).
- Fatal via host: "DLSS neural rendering: device removed while checking the submission fence", "… a submitted list could not be tracked".
- Video memory lines "right before/after the DLSS neural rendering feature is made".
- F10: "Enable DLSS, FSR or XeSS upscaling to use Neural Rendering.", "Waiting for depth and motion vectors from DLSS, FSR or XeSS.", "Active at 75% resolution. Pending 50% resolution.", "NR 0x…. Check driver and Get Runtimes. Restart to retry."

## Performance
- GPU: two full-picture compute passes plus the NR model every presented frame. Model cost is not documented here; debug builds log it every 300 frames ("DLSS neural rendering: GPU timing"). Expect it to be large on an RTX 2070 (unsure).
- VRAM: proxy + model at work size (RGBA8) + resolved at full size; at 1080p and 100% about 8 + 8 + 8 MB plus the model's own memory (unsure, likely much more).
- CPU: one list record and submit per frame under the presenter lock; a timing log when sampled.

## Risks, bugs and oddities
1. **Experimental, reverse-engineered parameter names** (`nr.rs:9-11`); a driver change can break it. Medium.
2. **Memory check is only a lower bound** (`nr.rs:374-385`); on a 96%-full 8 GB card NGX may still fail; then a restart is needed. Medium.
3. **Interfaces drawn into the picture go through the model** (`nr.rs:46-48`), so HUD text may be altered. Medium (visual).
4. Give-up is permanent until restart. Low.

## How it could be improved
1. **[low-end]** Hide or warn on the F10 toggle for cards below a GPU-time budget (show measured cost after the first sampled frame). Impact medium, effort small.
2. **[visual]** Pass the title's UI planes as the model's UI inputs so the HUD is excluded. Impact medium, effort large.
3. **[stability]** Allow retry after give-up at the next settings change. Impact low, effort small.

## Related
- [[larp-gpu - dlss nr runtime (model discovery, openNR, timing)]]
- [[larp-gpu - dlss (upscaler switch, DLSS Super Resolution)]]
- [[larp-gpu - dlssfg (frame generation)]]
- [[larp-gpu - hdr (HDR10 output)]]
