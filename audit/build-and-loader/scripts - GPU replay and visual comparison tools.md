---
crate: scripts
files:
  - scripts/replay_stats.py (265 lines)
  - scripts/visual_compare.py (374 lines)
  - scripts/tests/test_replay_stats.py (207 lines)
  - scripts/tests/test_visual_compare.py (227 lines)
lines: 1073
tags: [audit, audit/scripts, topic/benchmarking, topic/visual-regression, topic/replay]
aliases: [replay_stats.py, visual_compare.py, ABBA BAAB, A/A noise, bootstrap interval, shader A/B test, screenshot comparison, SSIM, heatmap, side-by-side, run.json, intervals.log, render interval totals]
---
# GPU replay statistics and screenshot comparison tools

**In one paragraph:** Two Python developer tools for proving that a change is really faster **and** still looks right. `replay_stats.py` reads the timing samples written by `vodka.exe replay` (an offline re-run of one captured GPU pass with the old and a new shader) and decides, with proper statistics, whether the new shader is faster, slower or "can't tell". `visual_compare.py` compares three sets of screenshots (reference build, an unchanged repeat of it, and the candidate) and flags any region where the candidate differs more than the repeat does. The procedures are in [[docs - replay, frame warp and visual regression guides]].

## At a glance
| | |
|---|---|
| Job | Statistically sound A/B timing; screenshot regression screening |
| Runs on | Developer PC, Python 3 (visual_compare needs NumPy and Pillow) |
| Hot path? | No |
| Depends on | Output of `vodka.exe replay` (`samples.csv`, `run.json`) and capture runs (`LARP_CAPTURE*`) |
| Used by | Developers; docs `gpu-replay.md`, `visual-regression.md` |

## How it works

### replay_stats.py
- Input: a CSV with header `phase,block,slot,variant,ticks,frequency,match,clock_mhz,vram_used_mib,vram_budget_mib,capture_hash,shader_hash` (`replay_stats.py:21-24`), phase `aa` (identical code both sides, to measure noise) then `ab` (old vs new). Blocks alternate `ABBA` and `BAAB` (`replay_stats.py:25`) so ordering and warm-up effects cancel.
- Strict validation (`read_samples`, `replay_stats.py:59-107`): exact order of blocks/slots/variants, every sample `match=1` (output bit-identical), consistent capture hash, frequency and shader hashes, complete pairs of blocks (multiples of 8 samples), different A and B shaders.
- Per block: percent change of summed B ticks vs A ticks (`summarize`, `replay_stats.py:130-165`); median, 95% bootstrap interval (5000 resamples, seed 711, stratified by order, `interval`, `replay_stats.py:115-123`), A/A noise floor = 95th percentile of absolute A/A block changes.
- Verdict (`analyze`, `replay_stats.py:168-221`): "shorter"/"longer" only if both order medians and the whole interval clear the noise floor; flags make it "inconclusive": fewer than 8 blocks, missing clock or VRAM telemetry, clock imbalance ≥2% (p95), clock range ≥10% across phases (`clock_drift`), VRAM use ≥90% of budget (`memory_pressure`).
- `check_run` (`replay_stats.py:224-240`) cross-checks the sibling `run.json` (hashes, frequency, dispatch counts, `exact_match_every_sample`, `negative_control_rejected`). CLI: `python -B scripts/replay_stats.py samples.csv --output report.json`; refuses to overwrite its inputs (`replay_stats.py:243-261`).

### visual_compare.py
- Input: `--reference`, `--control`, `--candidate` folders of same-named PNGs, `--out` new folder, optional `--sequence` (consecutive frames, adds temporal comparison) and `--require-metadata` (`visual_compare.py:353-370`).
- Per frame (`compare`, `visual_compare.py:116-150`): mean absolute RGB error of control and candidate vs reference, 8x8-pixel window errors, luminance SSIM (`ssim_luma`, `visual_compare.py:65-76`). Flags: `local_change` (a window where candidate error exceeds 1.5x control plus 6 levels), `global_change` (candidate MAE ≥ 1.5x control + 2), `*_scene_mismatch` (MAE ≥30, or ≥12 with SSIM <0.5), `temporal_change` in sequences (signed frame-to-frame motion compared). Thresholds in `LIMITS` (`visual_compare.py:28-37`).
- Writes `NNNNNN-side-by-side.png` (reference | control | candidate) and `NNNNNN-heatmap.png` (excess candidate error x8) (`visual_compare.py:153-161`), and `report.json` with `human_review_required: true`.
- With metadata (`check_capture`, `visual_compare.py:231-282`): each folder's `run.json` must be `ready`, have per-interval draw samples with zero dropped draws, pending pipelines and dropped indirect executions (`check_rendering`, `:164-188`), optionally an `intervals.log` of `render interval totals` lines one second apart with all-zero losses (`check_intervals`, `:191-228`), SHA-256 of every frame, matching events and settings, distinct run IDs, and identical build and replacement hashes for reference and control.
- Exit code 0 = report complete (not "approved"), 2 = bad input.

### Tests
- **tests/test_replay_stats.py** - synthetic CSVs: balanced pairs and units, outliers, order disagreement, A/A noise, bootstrap spanning zero, too few blocks, missing telemetry, clock imbalance and drift, memory pressure, every invalid-row case, unbalanced/duplicate data, CLI output and input protection, `run.json` checks.
- **tests/test_visual_compare.py** - synthetic PNGs: identical frames and refusal to overwrite, normal noise, a small local shadow at a partial edge window (checks heatmap pixel values), scene mismatches, broken/missing/mis-sized frames breaking a sequence, empty input, temporal signed changes, metadata validation (skipped presents, `ready=false`, late render loss, interval logs, replacement mismatch, reused captures, tampered frames).

## File by file
Covered above.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `read_samples` | `replay_stats.py:59` | Validate CSV |
| `summarize` / `interval` | `replay_stats.py:130`, `:115` | Block changes, bootstrap |
| `analyze` | `replay_stats.py:168` | Verdict and flags |
| `compare` | `visual_compare.py:116` | Per-frame metrics and flags |
| `check_capture` / `check_rendering` / `check_intervals` | `visual_compare.py:231`, `:164`, `:191` | Evidence validation |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| none (CLI options only) | | Thresholds are constants: `MIN_BLOCKS` 8, `CLOCK_LIMIT_PCT` 2, `CLOCK_SPREAD_LIMIT_PCT` 10, `VRAM_LIMIT_PCT` 90 (`replay_stats.py:28-31`); `LIMITS` (`visual_compare.py:28`) | |

## Log messages
None; output is JSON reports and PNGs. Errors print through argparse (`replay_stats.py:261`) or `visual_compare: <error>` (`visual_compare.py:368`).

## Performance
Offline. `visual_compare.py` loads three full-resolution RGB images per frame into memory; fine for 1080p.

## Risks, bugs and oddities
- The VRAM-pressure flag (≥90% of budget) will **always** trigger on the owner's RTX 2070 running the game near 96% VRAM if replay is measured in-process with the game's footprint; replay runs with the game closed, so this only matters for live checks. Low.
- `visual_compare.py` requires exactly identical image sizes; captures at different internal resolutions must be output-resolution captures (`LARP_CAPTURE_FULLRES=1`). Low.

## How it could be improved
1. **Use these tools for low-end experiments:** A/B a cheaper sharpening/denoise shader or lower internal resolution with `visual_compare.py` to see exactly where quality is lost (for example the blocky edges seen at 960x544). **[low-end] [visual]** impact high (as a process), effort small.
2. **Add a "perceptual budget" mode** that reports which frames would pass with a looser threshold, to help pick acceptable quality cuts for weak GPUs. **[low-end]** impact medium, effort medium.

## Related
- [[docs - replay, frame warp and visual regression guides]]
- [[scripts - release packaging, installer, runtimes and checks]]
- [[larp-gpu - replay]]
