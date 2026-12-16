---
crate: larp-launcher
files:
  - launcher/src-tauri/src/hardware.rs (136 lines)
  - launcher/src-tauri/src/cpu.rs (105 lines)
  - launcher/src-tauri/src/budget.rs (394 lines)
lines: 635
tags: [audit, audit/larp-launcher, topic/launcher, topic/hardware, topic/vram]
aliases: [hardware_info, GPU detection, GPU family, turing, ampere, ada, blackwell, rdna, arc, VRAM budget, config fit, VRAM advisor, budget.ts, evaluate_config_fit, trim actions, x86-64-v3, AVX2 check, VODKA-CPU marker, CPU incompatibility]
---
# Hardware info, the CPU compatibility check and the VRAM "config fit" advisor

**In one paragraph:** Three small helpers that judge the player's PC. `hardware.rs` describes the graphics card (name, family such as "turing" for an RTX 20-series, video memory, driver) and CPU thread count; the actual detection lives in the Windows platform code. `cpu.rs` stops a build compiled for newer CPUs (x86-64-v3, i.e. AVX2-era) from being started on an older CPU, which would otherwise crash with an "illegal instruction". `budget.rs` is a rough **video-memory (VRAM) estimator**: from the console choice, resolution and graphics features it guesses how many GB the game will need, compares that to 88% of the card's VRAM, and suggests what to turn off first. In the Rust backend it is only used inside the diagnostics report; the launcher page has its own copy (`launcher/src/budget.ts`) that the tests keep in sync.

## At a glance
| | |
|---|---|
| Job | Describe the GPU; refuse a CPU-incompatible core; estimate VRAM fit and trim order |
| Runs on | Background threads (`hardware_info`, diagnostics); `cpu::incompatibility` runs before Play and in PC checks |
| Hot path? | No |
| Depends on | [[larp-launcher - platform (Windows)]] (`platform::detect`) |
| Used by | `hardware_info` command, [[larp-launcher - diagnostics report]] (`budget::evaluate_config_fit`, `diagnostics.rs:231`), CPU check from `process/environment.rs:159` and `platform/windows/checks.rs:509`, `:571` |

## How it works

### Hardware description (`hardware.rs`)
- `Hardware` (`hardware.rs:6-16`): `gpu` name, `arch` family, PCI `vendor_id` (0x10de = NVIDIA), `vram_bytes`, `logical_cores`, `os`, `driver`. Filled by `platform::detect` (`hardware.rs:3-4`).
- `adapter_family` (`hardware.rs:23-65`) guesses the family from the adapter name and must stay in sync with the runtime's overlay advisor (`crates/larp-gpu` `overlay/advisor.rs`, `hardware.rs:22`):
  - Workstation "RTX … Ada/Blackwell" and "Quadro RTX" first.
  - AMD "RX" + exactly 4 digits: 6xxx = rdna2, 7xxx = rdna3, 9xxx = rdna4.
  - Name with spaces removed contains `titanrtx`/`rtx20`/`gtx16` → **turing**; `rtxa`/`rtx2050`/`rtx30` → ampere; `rtx40` → ada; `rtx50` → blackwell; Intel Arc → arc; else `unknown`.
  - **The owner's "NVIDIA GeForce RTX 2070" → `turing`.**

### CPU baseline check (`cpu.rs`)
1. `unavailable()` asks the CPU (with Rust's runtime feature detection, which also checks the OS enabled AVX) for the x86-64-v3 feature set: AVX2, AVX, BMI1, BMI2, F16C, FMA, LZCNT, MOVBE, XSAVE, SSE3, SSSE3, SSE4.1, SSE4.2, POPCNT, CMPXCHG16B (`cpu.rs:8-37`).
2. Only if something is missing does it open `vodka.exe` and stream it in 64 KB chunks looking for the marker `VODKA-CPU:x86-64-v3;` (handling a marker split across chunks) (`cpu.rs:45-64`).
3. If the build is marked v3 and features are missing, return "This build needs an x86-64-v3 CPU. Unavailable features: …" (`cpu.rs:66-80`). A file that cannot be read never produces a CPU error (`cpu.rs:67-70`).
- **The owner's Ryzen 5 5600G (Zen 3) has all v3 features**, so this check is skipped without even reading the file.

### VRAM advisor (`budget.rs`)
All numbers are in hundredths of a GB (`gb()`, `budget.rs:44-46`).

**Estimate** (`measure`, `budget.rs:65-226`):
| Part | Cost | Condition |
|---|---|---|
| Console base | Series S 5.40 GB, Series X 5.70 GB | always (`budget.rs:116-121`) |
| Resolution | 0 at ≤1080p, rising linearly by pixel count to +0.50 GB at 1440p, then +0.60 GB more by 4K | output; `default` = 1080p on Series S, 4K on Series X (`budget.rs:48-73`) |
| Ray Reconstruction | +0.90 GB | NVIDIA + DLSS + `ray_reconstruction=on` (`budget.rs:123-130`) |
| Neural Rendering (DLSS 5) | +0.80 GB | NVIDIA, upscaler not off, `neural_rendering=on`, Windows (`budget.rs:131-142`) |
| Frame generation | 2x +0.45, 3x +0.60, 4x +0.75 | `frame_generation` (`budget.rs:97-102`) |
| Reflex 2 Frame Warp | +0.25 GB | NVIDIA, upscaler on, `frame_warp=on`, and no non-DLSS frame generator (`budget.rs:144-150`) |
| DLSS mode | Quality +0.15, Ultra Quality +0.30, Native +0.45 | DLSS active; default/auto = Quality on Series S; "native" above 1440p-class outputs counts as Quality (`budget.rs:78-96`, `151-163`) |

**Verdict** (`budget.rs:165-216`): budget = 88% of VRAM (`budget.rs:166`). `over` if estimate ≥ budget; `tight` if estimate + **0.55 GB** (`TIGHT_MARGIN`, `budget.rs:8`) ≥ budget; also `tight` on Turing/Ampere with DLSS on, RR off, and DLSS preset M or L (or INT8 M/L) — "DLSS preset {0} is demanding on this GPU. Try preset K." (`budget.rs:191-208`). Unknown VRAM → always `fits`.

**Trim order** (`evaluate_config_fit`, `budget.rs:228-280`): while not fitting, turn off in this order, re-measuring after each: Neural Rendering → Ray Reconstruction → Frame Warp → DLSS INT8 → DLSS preset back to default → frame generation → upscaler mode Performance → Series S. Memory items are only trimmed while `over`; preset items also while `tight` for the compute warning.

**Worked example on the owner's PC (8 GB RTX 2070, Series S, 1080p default):** budget = 7.04 GB. Base 5.40 + DLSS Quality 0.15 = 5.55 → fits. With RR on: 6.45 → still "fits" (6.45 + 0.55 = 7.00 < 7.04). RR + 2x frame generation: 6.90 → **tight**. RR + 3x: 7.05 → **over**. Real measurements on this PC showed ~96% VRAM use, so the model under-estimates real use (it ignores texture streaming budgets, mip residency and caches).

## File by file
- **`hardware.rs`** — `Hardware` struct, `architecture()`/`adapter_family()` classifier, and tests that 27 adapter names map to the right family and that the JSON carries name and vendor even without a driver version (`hardware.rs:67-136`).
- **`cpu.rs`** — x86-64-v3 feature probe, marker scanner and two tests (`cpu.rs:82-105`): only marked builds are blocked, and a marker straddling a 64 KB read boundary is still found.
- **`budget.rs`** — the estimator and trimmer; tests run every case in `launcher/tests/budget-cases.json` (shared with the TypeScript copy) and check the trim order round-trips through the real `settings.ini` writer (`budget.rs:282-394`).

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `Hardware` | `hardware.rs:8` | GPU/CPU facts sent to UI and diagnostics |
| `architecture` / `adapter_family` | `hardware.rs:18`, `23` | Name → family |
| `incompatibility` | `cpu.rs:78` | Error text if this CPU cannot run a v3 build |
| `marked_v3` | `cpu.rs:45` | Streams the exe for the marker |
| `ConfigFit`, `Segment`, `Reason`, `TrimAction` | `budget.rs:10-42` | Advisor output |
| `measure` | `budget.rs:65` | One estimate |
| `evaluate_config_fit` | `budget.rs:228` | Estimate + trim plan |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `TIGHT_MARGIN` | 0.55 GB | Headroom below which the verdict is "tight" | `budget.rs:8` |
| Usable budget | 88% of VRAM | Budget line | `budget.rs:166` |
| `V3_MARKER` | `VODKA-CPU:x86-64-v3;` | Marks a v3 build | `cpu.rs:6` |
| Settings read by the advisor | — | `upscaler`, `upscaler_mode`, `ray_reconstruction`, `neural_rendering`, `frame_generation`, `frame_generator`, `frame_warp` from `settings.ini`; `console`, `resolution`, `dlssPreset`, `dlssInt8` from launch options | `budget.rs:67-196` |

## Log messages
None written to `launcher.log`. The diagnostics report contains a line **"Config fit: tight|over (est. X / Y GB usable on Z GB <arch>; active: …)"** when the verdict is not "fits" (`diagnostics.rs:262-268`). Play/PC checks can show **"This build needs an x86-64-v3 CPU. Unavailable features: …"**.

## Performance
Pure arithmetic; microseconds. The CPU check reads the whole `vodka.exe` only on CPUs that lack a v3 feature. No effect on the game.

## Risks, bugs and oddities
1. **The advisor under-counts.** It models only feature overheads, not texture streaming (`streamBudget`, `cardBudget`, `keptMipsMb`), shader/pipeline caches or resolution scaling from `upscaler_mode` beyond DLSS mode. On the owner's PC it says "fits" while real VRAM use was ~96%. Confidence high.
2. **No GPU-time advice for Turing.** It flags RR only as +0.90 GB VRAM, not as compute; on an RTX 2070 RR cost 11–17 ms per frame, which matters far more than its memory. Only preset M/L get a compute warning (`budget.rs:197-208`). Confidence high.
3. **Advice is not used to act.** In the backend the trim plan only appears in diagnostics; whether the UI offers a one-click "apply trims" is in the TypeScript copy **(unsure)**.
4. **Name-based family detection** fails for unusual names (e.g. OEM strings); `vendor_id` 0x10de still marks NVIDIA for DLSS purposes (`budget.rs:74-75`). Low.
5. **Two copies of the same model** (Rust and `budget.ts`) can drift; mitigated by the shared JSON test cases (`budget.rs:299-335`). Low.

## How it could be improved
1. **[low-end] [stutter]** Add Turing-specific *compute* advice: warn that Ray Reconstruction and frame generation are expensive on RTX 20-series and suggest turning RR off and keeping frame generation off below ~50 base fps (frame generation smeared badly at 15–25 fps on this PC). Impact high, effort small.
2. **[low-end] [pop-in]** Include `cardBudget`, `streamBudget` and `keptMipsMb` in the estimate and suggest values that leave ~0.8–1 GB headroom on 8 GB cards, so streaming does not thrash (pop-in while driving). Impact medium–high, effort medium.
3. **[low-end]** Feed real numbers back: have the runtime log peak VRAM use (DXGI budget/usage) at exit and let the advisor calibrate from the last session. Impact medium, effort medium.
4. **[low-end]** Offer the trim list as a one-click "Make it fit" in the UI, applying launch options and `settings.ini` changes through the existing writers (the test at `budget.rs:337-393` already proves the round trip). Impact medium, effort small.
5. **[maintainability]** Generate `budget.ts` from the Rust model (or vice versa) instead of keeping two hand-written copies. Impact low, effort medium.

## Related
- [[larp-launcher - diagnostics report]]
- [[larp-launcher - config and settings.ini]]
- [[larp-launcher - platform (Windows)]]
- [[larp-gpu - overlay advisor]]
- [[launcher-frontend - overview]]
