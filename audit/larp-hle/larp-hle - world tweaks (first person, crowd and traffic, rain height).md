---
crate: larp-hle
files:
  - crates/larp-hle/src/firstperson.rs (76 lines)
  - crates/larp-hle/src/population.rs (264 lines)
  - crates/larp-hle/src/rainrange.rs (106 lines)
lines: 446
tags: [audit, audit/larp-hle, topic/gameplay-tweaks, topic/cpu, topic/weather]
aliases: [first person, first-person view, F7, view mode 2, crowd density, traffic density, population, pedestrians, parked cars, LARP_CROWD_DENSITY, LARP_TRAFFIC_DENSITY, rain fog jump, rain height range, weathering heightmap, ground fog flicker]
---
# World tweaks: first-person view, crowd and traffic density, rain height range

**In one paragraph:** Three small pieces of state that hooks in `apps/larp` read inside the game's own code. **First person** forces the game's hidden first-person camera on (F7 or the `first_person` setting). **Population** multiplies the game's pedestrian and traffic density values live, so fewer people and cars spawn (cheaper on CPU and draw calls). **Rain range** fixes a one-frame jump of ground fog in the rain, caused by the game reading the next frame's height range together with the current frame's depth map. All three are for game build 1.0.2.1.

## At a glance
| | |
|---|---|
| Job | Hold the camera view mode at first person; supply crowd/traffic multipliers to naked-asm detours; keep a consistent copy of the rain height range |
| Runs on | `firstperson::selecting`: the game's camera thread at its camera selector entry. Population multipliers: read by detours wherever the game calls its density getters. `rainrange::prepared`: render-phase prepare (update/render sync); `rainrange::read`: render thread while recording the heightmap build |
| Hot path? | Yes, but each is a couple of atomic loads/stores |
| Depends on | `larp_gpu::framewarp` (first person flag), `larp_game::hooks::RainHeightRange` |
| Used by | `apps/larp/src/hooks.rs:2565` (`selecting`), `:3151-3192` (population), `:2393-2422` (rain range), [[larp-hle - settings (settings.ini and how values reach the game)]] (`ours` sets first person and densities), [[larp-hle - F10 settings menu]] (F7) |

## How it works

### First person (`firstperson.rs`)
- `set(on)` stores the option and tells Frame Warp (`larp_gpu::framewarp::set_first_person`) (`crates/larp-hle/src/firstperson.rs:22-25`).
- The game shows first person when its view mode equals 2. `selecting(mode)` (`:38-53`), at the entry of the camera selector: while on, if the mode is not 2 it saves the game's mode once (`HELD`/`SAVED`) and writes 2; when switched off it writes the saved mode back once. A short black cut happens, as when the game itself changes view.
- Test (`:55-76`): holds 2, does not save 2 as the game's mode on a second look, restores 1.

### Crowd and traffic density (`population.rs`)
- The game's density getters return a float multiplier in `xmm0`. `apps/larp` places small detours after them that multiply by a value loaded with one RIP-relative `vmulss` from atomics living in the binary crate; `set_hook_targets` registers those three atomics: crowd cap, crowd, traffic (`crates/larp-hle/src/population.rs:156-162`).
- `set_crowd(scale)` clamps to 0..1.5 (`MAX_DENSITY_SCALE`, NaN/None = 1.0); the desired-pool-cap multiplier is additionally capped at 1.0 so the ped pool is never asked for more than its capacity (`:78-85`). `set_traffic` clamps the same way (`:115-119`). Covered getters (per the doc comments): `ped_desired_scale`, `ped_density`, `ped_scenario_density` (crowd group) and `vehicle_density`, `vehicle_parked_density` (traffic group).
- `mark_hooked(crowd, traffic)` (`:167-169`): a group whose detours were not all placed stays locked at 1.0 (`effective_*`, `:99-135`), so a partial install never half-applies. `sync_targets` pushes effective values into the hook atomics on every change.
- `crowd_status`/`traffic_status` give the F10 line "Crowd density hooks are unavailable for this build." when not hooked.
- Tests: clamping (negative -> 0, 2.5 -> 1.5, NaN/inf -> 1.0, cap <= 1.0); partial readiness keeps the failed group at 1.0.

### Rain height range (`rainrange.rs`)
- In rain the game draws a top-down depth map around the camera and builds a world height map from it: height = top + depth x (bottom - top). The game tick writes the view and the top/bottom together; the render prepare copies the view but not top/bottom, and the build reads them later on the render thread, when the next tick may already have written new ones. Result: one frame of wrong heights and the ground fog jumps (`crates/larp-hle/src/rainrange.rs:1-20`).
- Fix: `prepared(phase)` copies the two floats at `phase + range_at` right after the prepare (`:46-54`), and `read()` returns a fake object address so the build's two loads after its getter calls read the copy instead (`:59-64`). `hooked(table)` records the build's offsets before the hooks are placed.
- Diagnostics builds count how often the live range had already moved on at read time and log `rain height range since the last report: read N times ... M of them after the phase's own range had moved on` (`:69-106`).

## File by file
- **`firstperson.rs`**: option flag and the view-mode hold; one test.
- **`population.rs`**: `PopulationState` (scales as f32 bits in atomics, hooked flags, hook targets), public setters/getters/status, two tests.
- **`rainrange.rs`**: offsets table, copied range, prepare/read hook bodies, diagnostics counter. No tests.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `firstperson::set`, `on`, `selecting` | `crates/larp-hle/src/firstperson.rs:22`, `:27`, `:38` | Option and camera-selector hook body |
| `population::set_crowd`, `set_traffic`, `mark_hooked`, `set_hook_targets` | `crates/larp-hle/src/population.rs:173`, `:188`, `:167`, `:156` | Live density control |
| `rainrange::hooked`, `prepared`, `read` | `crates/larp-hle/src/rainrange.rs:34`, `:46`, `:59` | Rain height range copy |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `first_person` (settings.ini, F10, F7) / `LARP_FIRST_PERSON` | off | Force first-person view | live |
| `crowd_density` / `LARP_CROWD_DENSITY` | 100% | 0..150% pedestrians | live |
| `traffic_density` / `LARP_TRAFFIC_DENSITY` | 100% | 0..150% road and parked vehicles | live |
| `MAX_DENSITY_SCALE` | 1.5 | Upper clamp | constant |
| Rain fix itself (`rain_fix`, `LARP_RAIN_FIX`) | launcher | Handled in `apps/larp/src/rain.rs`, not here | |

## Log messages
- None in release builds from these files. Diagnostics: the rain height range report line.

## Performance
- All three are a few atomic operations per call. The density hooks are the cheap way to cut CPU load: fewer peds and vehicles means less AI, physics, animation and fewer draw calls. On the owner's GPU-limited PC the GPU share is smaller than the CPU share, but fewer skinned characters and cars still reduce vertex and shadow work (unsure how much).

## Risks, bugs and oddities
1. `firstperson::selecting` uses Relaxed ordering on `HELD`/`SAVED` (`:43-51`); fine because it runs on one thread. Low.
2. Turning first person on/off produces a black cut by design.
3. `population` clamps the cap at 1.0 but density up to 1.5: above 100% you get denser scenarios but not a bigger pool, so 125-150% may only shift where peds appear (unsure).
4. `rainrange::read` returns `RANGE - range_at` as a fake base pointer (`:63`); safe only because the game reads exactly the two floats at `+range_at`. Low.

## How it could be improved
1. **[low-end]** Suggest 65-75% crowd and traffic in a low-end preset; the visual loss is small and CPU/draw savings are direct. Impact medium, effort small (settings default/preset only).
2. **[pop-in]** Lower density also reduces streaming pressure from many unique vehicle/ped models, which may reduce pop-in while driving (unsure, needs measurement). Impact unknown, effort none (testing).
3. **[maintainability]** Add a unit test for `rainrange::read` address arithmetic. Impact low, effort small.

## Related
- [[larp-hle - settings (settings.ini and how values reach the game)]]
- [[larp-hle - F10 settings menu]]
- [[apps-larp - hooks]] (the detours that call into these)
