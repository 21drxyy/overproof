---
crate: docs
files:
  - docs/cpu-replay.md (54 lines)
  - docs/frame-warp.md (77 lines)
  - docs/gpu-replay.md (88 lines)
  - docs/visual-regression.md (64 lines)
lines: 283
tags: [audit, audit/docs, topic/frame-warp, topic/replay, topic/benchmarking, topic/visual-regression]
aliases: [Frame Warp, Reflex 2, latewarp, nvngx_latewarp.dll, frame_warp, frame_warp_reach, LARP_FRAME_WARP_ORBIT, LARP_FRAME_WARP_PITCH, LARP_FRAME_WARP_EDGE_PAD, LARP_FRAME_WARP_WITH_FG, LARP_FRAME_WARP_FG_FIELD, LARP_FRAME_WARP_MAX_DEG, LARP_FRAME_WARP_INPUT_DELAY_MS, LARP_FRAME_WARP_TRACE, LARP_REPLAY_CAPTURE, LARP_REPLAY_AFTER, LARP_TABLE_REPLAY_CAPTURE, LARP_TABLE_REPLAY_AFTER, LARP_REPLAY_UNPACED, LARP_THIN_TRACE_MS, LARP_CARD_TIMES, LARP_CAPTURE, LARP_LAZY_PIPELINES, LARP_LAZY_DRAWN_REPLAY, vodka.exe replay, replay-tables]
---
# Developer guides: CPU/GPU replay, Frame Warp and visual regression

**In one paragraph:** Four Markdown guides in `docs/`. They are not code, but they describe features and switches that exist in the runtime: **Frame Warp** (NVIDIA Reflex 2 "late warp": re-aims the finished frame using the newest camera input just before it is shown, to cut perceived input lag), **GPU replay** (re-run one captured post-processing pass offline to A/B a shader), **CPU replay** (re-run captured descriptor-table decodes offline to measure CPU work), and the **visual regression** procedure (how to prove a faster build still draws everything). They are the instructions the owner would follow to test low-end optimisations safely.

## At a glance
| | |
|---|---|
| Job | Explain developer features and measurement procedures |
| Runs on | n/a (documentation) |
| Hot path? | n/a |
| Depends on | Runtime features in `larp-gpu` (framewarp, sharpen replay, tablefill), `scripts/replay_stats.py`, `scripts/visual_compare.py` |
| Used by | Developers; Frame Warp section is user-facing |

## How it works (what each guide says)

### frame-warp.md
- Uses NVIDIA NGX directly with optional `nvngx_latewarp.dll` (downloadable through the launcher's **System -> Get Runtimes** or `get-runtimes.ps1 -Components DLSSLATEWARP`) (`docs/frame-warp.md:3`).
- Off by default; `frame_warp = on` in `settings.ini` or F10 -> Picture. Needs an NVIDIA RTX card, the DLL in `dlss/`, `streamline/` or beside `vodka.exe`, and an active upscaler. Works alone and experimentally with DLSS Frame Generation; pauses under FSR/XeSS frame generation (`:5`).
- `frame_warp_reach` 1.0-4.0 degrees, default 1.9; above 1.9 can smear screen edges (`:5`).
- Environment overrides table (`:19-28`): `LARP_FRAME_WARP_ORBIT` (0), `…_PITCH` (0), `…_EDGE_PAD` (96 px, mirrored edges, `0` disables), `…_WITH_FG` (1), `…_FG_FIELD` (1), `…_MAX_DEG` (1.9, range 0.5-15), `…_INPUT_DELAY_MS` (0, 0-50), `…_TRACE` (unset). Effective values are logged as `frame warp: effective tuning` (`:30`).
- Prediction details for stick, mouse (online calibrator) and timing; everything resets on camera cuts, menus or missed presents (`:32-40`).
- F9/F10 status strings: `Reflex 2`, `Reflex 2 ready`, `calibrating mouse`, `no latewarp DLL`, `NGX failed`, `FG unsupported`, `off with FG (env)`, `field refused`, `off: stretched` (`:44-56`).
- Credits ported code from `chasmlol/reflex2-framewarp-reshade` and tomk134's patches (`:7-13`). Verification test commands (`:70-75`).

### gpu-replay.md
- Build: `cargo build --locked --release -p larp --features replay` (`:12`). Capture with `LARP_REPLAY_CAPTURE=<path>.vkr`, `LARP_REPLAY_AFTER=<n eligible dispatches, default 120>`, `LARP_SHARPEN_RCAS_TILE=0`, with DLSS + AMD RCAS sharpening on (`:20-27`). Log line: `RCAS replay capture saved`.
- Run with the game closed: `vodka.exe replay scene.vkr --out dir --blocks 24`, optionally `--candidate shader.dxil`, then `replay_stats.py` (`:33-60`).
- Method: warm-up 64 dispatches, A/A then A/B, ABBA/BAAB order, GPU timestamps around the dispatch only, byte-for-byte output check after every sample; ~900 ms GPU conditioning; clock range ≥10% invalidates (`:62-71`).
- Live direction check with `LARP_REPLAY_LIVE=1`, `LARP_CARD_TIMES=1`; log `live RCAS dispatch timing` (`:73-75`). File format `VKRCAS01` (`:79`).

### cpu-replay.md
- Capture with `LARP_TABLE_REPLAY_CAPTURE=<path>.vkt` and `LARP_TABLE_REPLAY_AFTER=<call count>`; records 65,536 decodes, up to 32 MiB; log `table replay capture saved` (`:11-20`). Replay: `vodka.exe replay-tables tables.vkt --out dir --workers N` (≤32 workers) (`:22-35`). Format `VKTABLE1`.
- Live CPU headroom: `LARP_THIN_TRACE_MS`, `LARP_CARD_TIMES=1`, and `LARP_REPLAY_UNPACED=1` (replay builds only) to bypass the game's 16,667 µs frame-event waits (`:43-54`). Procedure: compare two low internal resolutions; if throughput still rises when resolution drops, the GPU is still the limit (`:53`).

### visual-regression.md
- Three runs: reference, unchanged repeat (control), candidate; record everything (`:5-8`). Capture variables `LARP_CAPTURE=<dir>`, `LARP_CAPTURE_FULLRES=1`, `LARP_CAPTURE_WORLD=1`, `LARP_CAPTURE_WORLD_EVERY=12`, `LARP_LOG=info`; `LARP_CAPTURE_SCENE` for scene-only; `LARP_CAPTURE_FRAMES` plus a file named `now` for bursts (`:11-20`). Never time a capture run (`:21`).
- `visual_compare.py` usage and `run.json` schema with `draw_samples` rows (seconds, draws, dropped, pending pipelines, dropped indirect) (`:27-48`). Replay builds log `render interval totals` (`:50`).
- Late geometry: `phase-ready-graphics.txt`, `capture: requested pipeline still unavailable` (≤128 keys); experiment `LARP_LAZY_PIPELINES=1` + `LARP_LAZY_DRAWN_REPLAY=1` (`:54-58`).
- Exit code meanings and what to inspect (`:60-64`).

## File by file
- **cpu-replay.md** - descriptor-table CPU replay and live CPU headroom diagnostics.
- **frame-warp.md** - user and developer guide for Frame Warp.
- **gpu-replay.md** - offline RCAS shader A/B.
- **visual-regression.md** - screenshot regression procedure.

## Key types and functions
n/a (documentation). Commands: `vodka.exe replay`, `vodka.exe replay-tables`, `scripts/replay_stats.py`, `scripts/visual_compare.py`.

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `frame_warp` (settings.ini, F10) | off | Enable Frame Warp | `docs/frame-warp.md:5` (code in larp-gpu) |
| `frame_warp_reach` | 1.9° | Max warp per frame | `docs/frame-warp.md:5` |
| `LARP_FRAME_WARP_*` (8 vars) | see table | Frame Warp tuning | `docs/frame-warp.md:19-28` |
| `LARP_REPLAY_CAPTURE`, `LARP_REPLAY_AFTER`, `LARP_REPLAY_LIVE`, `LARP_SHARPEN_RCAS_TILE` | unset / 120 / unset / - | GPU replay capture and live check | `docs/gpu-replay.md:22-24,75` |
| `LARP_TABLE_REPLAY_CAPTURE`, `LARP_TABLE_REPLAY_AFTER` | unset | CPU replay capture | `docs/cpu-replay.md:14-15` |
| `LARP_REPLAY_UNPACED`, `LARP_THIN_TRACE_MS`, `LARP_CARD_TIMES` | unset | CPU headroom diagnostics | `docs/cpu-replay.md:45-52` |
| `LARP_CAPTURE`, `LARP_CAPTURE_FULLRES`, `LARP_CAPTURE_WORLD`, `LARP_CAPTURE_WORLD_EVERY`, `LARP_CAPTURE_SCENE`, `LARP_CAPTURE_FRAMES`, `LARP_LOG` | unset | Screenshot capture | `docs/visual-regression.md:12-20` |
| `LARP_LAZY_PIPELINES`, `LARP_LAZY_DRAWN_REPLAY` | unset | Lazy pipeline experiment | `docs/visual-regression.md:58` |
These are documented here; the code that reads them belongs to other crates (mainly `larp-gpu`), audited in other notes.

## Log messages
`frame warp: effective tuning`, `RCAS replay capture saved`, `live RCAS dispatch timing`, `table replay capture saved`, `descriptor tables from the title's fills`, `render interval totals`, `capture: requested pipeline still unavailable` - meanings above.

## Performance
- **Frame Warp on the owner's PC:** the 2070 is an RTX card, so Frame Warp may run (unsure whether NVIDIA's latewarp DLL supports Turing; the doc only says "an NVIDIA RTX card"). At 15-25 fps it can make camera turns feel more responsive without raising fps, but the warp costs GPU time (the F9 timer shows it) and mirrored edges can duplicate objects. DLSS Frame Generation officially needs RTX 40+ (`docs/frame-warp.md:77`), which matches the owner's bad smearing experience.
- Capture/replay modes add copies, synchronisation and disk writes; never use them for fps measurements (`docs/gpu-replay.md:27`, `docs/visual-regression.md:21`).

## Risks, bugs and oddities
- Guides reference `vodka.exe`, `vodka-replay` temp folders and "VODKA" throughout; rename needed for the fork. Low.
- `cpu-replay.md:18` says the skip count must be estimated from earlier logs; easy to capture the wrong scene. Low.

## How it could be improved
1. **Write an Overproof "low-end tuning" guide** using the same method: for each candidate setting (RR off, lower internal resolution, sharpening, Frame Warp reach) run the visual-regression procedure and a capture-free timing run on an RTX 2070. **[low-end] [visual]** impact high, effort medium.
2. **Document a recommended Frame Warp preset for 20-30 fps** (smaller reach, edge pad) once tested. **[visual]** impact medium, effort small.

## Related
- [[scripts - GPU replay and visual comparison tools]]
- [[larp-gpu - framewarp]]
- [[larp-gpu - replay]]
