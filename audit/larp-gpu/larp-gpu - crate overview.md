---
crate: larp-gpu
files:
  - crates/larp-gpu/src/lib.rs (227 lines)
  - crates/larp-gpu/Cargo.toml (47 lines)
  - crates/larp-gpu/build.rs (38 lines)
lines: 312
tags: [audit, audit/larp-gpu, topic/crate-overview, topic/build]
aliases: [larp-gpu, GPU crate, D3D12.X translation, crate map, features, diagnostics feature, replay feature, aftermath feature, D3D12 Memory Allocator, D3D12MA, enabled_by_default, mapping_call]
---
# larp-gpu: crate overview (the graphics translation layer)

**In one paragraph:** `larp-gpu` is the part of Overproof that turns the console game's graphics (Xbox "D3D12.X") into ordinary PC Direct3D 12 calls on your graphics card. The game was compiled to write GPU commands straight into memory; Overproof sets the game's command-buffer limits to zero so every command becomes a function call into this crate instead (`lib.rs:3-7`). Because the Xbox shares one memory pool between CPU and GPU, the game's "GPU addresses" are just CPU addresses, and this crate keeps copies of that memory on the PC card, tracks what changed, translates shaders and pipeline states, synchronizes work, manages video memory, runs upscalers and frame generation (DLSS, FSR, XeSS), and draws the overlays. It is by far the biggest crate (about 150 source files).

## At a glance
| | |
|---|---|
| Job | Implement the console D3D12.X device/lists/queues/resources on top of host D3D12; manage GPU memory, copies, pipelines, presents, upscaling and overlays |
| Runs on | Every game thread that records GPU commands, the submission/present thread, and many worker threads (pipeline compiles, F9 overlay, advisor, reaper, capture) |
| Hot path? | Yes; most of it |
| Depends on | `larp-formats`, `larp-pipeline`, `larp-shader` (feature `host`), `larp-tracy`, Windows APIs; C++ D3D12 Memory Allocator via `build.rs` |
| Used by | `larp-hle` (runtime/kernel emulation: memory mapping, input keys, settings menu), the `larp` app |

## How it works

### Module map (`lib.rs:18-146`)
Grouped by job (each links to its note where one exists):
- **Console-facing objects:** `device`, `dxgi`, `object`, `console` ([[larp-gpu - device, DXGI and console objects]]); `resource`, `heaps`, `fence`, `queue`, `queues`, `list`, `descriptor`, `root`, `rootsize`, `signature`, `pipeline`, `query` ([[larp-gpu - query heaps (occlusion queries)]]), `frame`, `framewaits`.
- **Recording and submission:** `host` (the central 19k-line host/present engine, [[larp-gpu - host (submission and presents)]]), `draw`, `indirect`, `barriers` ([[larp-gpu - barriers (GPU sync and texture layouts)]]), `submitzones`, `submitahead`, `finals`, `fillclose`, `halves`, `passes` (diagnostics), `primitive`, `sampler`.
- **Title memory and copies:** `watch` ([[larp-gpu - watch (title memory write tracking)]]), `shadow`, `safecopy`, `staging`, `memory`, `titleviews`, `vmcalls`, `regions`, `copyback`, `bufobj`, `wcheap`, `wcdemand`, `heapfeed`, `pieces`, `byteviews`, `formatviews`, `nullviews` (diag), `tablefill`, `slotfree`, `tableslots` (diag).
- **Video memory and streaming:** `cardmem`, `cardzones`, `hostmem`, `poolheap`, `ownedslab`, `texheap` (uses D3D12MA), `allocators`, `residency`, `pager`, `mips`, `mip_bias`, `sparse`, `refill`, `streamed`, `texture`, `texevents`, `texlevels` (diag), `detile_gpu`, `made`.
- **Pipelines and shaders:** `pipeline`, `shader_cache`, `shader_replace`, `retired_shaders`, `drivercache`, `nvprofile`, `cullfirst` ([[larp-gpu - render options, perf flags, culling chain and present planes]]).
- **Ray tracing:** `rt`, `bvh`.
- **Upscaling, frame generation, latency:** `dlss`, `dlssfg`, `rr` (Ray Reconstruction), `framewarp` (Reflex 2), `reflex`, `streamline`, `ffx`, `fsr`, `fsrfg`, `xess`, `xefg`, `sharpen`, `hdr`.
- **Presentation and overlays:** `planes` (display planes), `overlay` ([[larp-gpu - overlay (panel drawing, F10 menu, themes)]], [[larp-gpu - overlay perf (F9 performance panel)]], [[larp-gpu - overlay advisor (Limiter, Perf Alerts, F11)]]).
- **Diagnostics and tooling:** `capture` ([[larp-gpu - capture (frame dump)]]), `pix`, `aftermath` (feature), `askwhy`, `constcheck`, `pickwatch`, `shows`, `skinstat` ([[larp-gpu - diagnostics helpers (askwhy, constcheck, pickwatch, shows, skinstat)]]), `copystat`, `loopreport`, `writers`, `passrec`, `stall`.
- **Switches:** `perf_flags`, `renderopt` ([[larp-gpu - render options, perf flags, culling chain and present planes]]).

### Re-exports used by other crates (`lib.rs:148-220`)
- From `host`: window/display functions (`alt_enter`, `ask_display_mode`, `display_mode_status`, `closes_game_window`, `on_window_input`, `window_input`, `on_window_gone`), thread registration (`on_frame_thread`, `on_background_thread`, `set_frame_threads`), failure reporting (`on_failure`, `on_report`, `on_every_report`), `mesh_shader_support`, `require_gameplay_device` (`lib.rs:149-153`).
- `world_drawn_for` from `draw` (used by the advisor's 5-second wait), `title_wc_heap`, `title_memory_view`.
- From `watch`: `title_memory_remapping`, `title_memory_reading`, `title_memory_remapped`, `title_memory_view_*`, `kernel_write_begins`, `kernel_wrote`, `ViewShort` (`lib.rs:216-220`): the hooks `larp-hle`'s memory mapping calls.
- `mapping_call`, `mapping_call_of`, `mapping_note`, `mapping_change` (`lib.rs:159-215`): wrappers that put Tracy profiler zones around `larp-hle`'s map/unmap/split calls and (diagnostics) time and count them via `vmcalls`.

### `enabled_by_default` (`lib.rs:222-227`)
The shared rule for "on unless turned off" switches: a variable is off only if its trimmed value is `0` or `off` (case-insensitive). Used by `LARP_CULL_FIRST`, `LARP_COALESCE_LIST_BARRIERS`, `LARP_TRANSITION_RUNS` and others.

### Features (`Cargo.toml:38-44`)
| Feature | Default | What it adds |
|---|---|---|
| `diagnostics` | off | Frame capture dumps, debug-layer switches, per-draw data, counting allocator (`Counting`, `lib.rs:79`), and the modules `passes`, `constcheck`, `passrec`, `copystat`, `loopreport`, `nullviews`, `skinstat`, `pickwatch`, `texlevels`, `tableslots`, `writers` |
| `replay` | off | Opt-in recording and standalone execution of supported compute workloads |
| `aftermath` | off | NVIDIA Nsight Aftermath GPU crash dumps (`aftermath.rs`) |

Release builds for players have none of these, so all diagnostics code compiles away.

### Dependencies (`Cargo.toml:10-36`)
- `blake3` (hashing caches and keys), `zlib-rs` (PNG compression in capture), `tracing` (logging to launcher.log), `larp-tracy` (profiler zones), `anyhow`, `smallvec`.
- Workspace crates `larp-formats` (texture formats), `larp-pipeline` (cache keys), `larp-shader` with `host` feature (shader translation to DXIL).
- `windows-sys` and `windows` with D3D12, DXGI, FXC (HLSL compile for small built-in shaders like the planes pass), GDI, memory, threading, registry, performance counters, tool help, process status.
- Build: `cc` to compile C++.

### build.rs
- Compiles **D3D12 Memory Allocator** (`d3d12ma/D3D12MemAlloc.cpp`) and a small C++ shim for `texheap.rs` (`build.rs:9-27`), C++17, only for Windows targets.
- Defines `_DISABLE_CONSTEXPR_MUTEX_CONSTRUCTOR` to avoid a crash (`0xc0000005` in `MSVCP140.dll!_Mtx_lock`) on PCs with a Visual C++ Redistributable older than 14.40 (`build.rs:13-15`).
- Adds `/EHsc` on MSVC so C++ exceptions caught by the shim run destructors (otherwise a lock guard could stay locked; "LarpCity PR #5691", `build.rs:20-26`).
- Compiles `d3d12ma/seh_guard.c` separately for MSVC x64 SEH (`build.rs:28-33`), and links `uuid` on MinGW (`build.rs:34-37`).

## File by file
- **`lib.rs`** - crate docs, module list with feature gates, public re-exports, memory-mapping instrumentation wrappers, `enabled_by_default`. No tests.
- **`Cargo.toml`** - package metadata (versions from the workspace), dependencies with Windows API feature lists, `cc` build dependency, three features.
- **`build.rs`** - compiles D3D12MA, the shim and the SEH guard.
- Note: the crate's integration test `tests/v072_cache_compat.rs` is in [[larp-gpu - v0.7.2 cache compatibility test]].

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `mapping_call` | `lib.rs:159` | Times/zones a map or unmap of title memory |
| `mapping_call_of`, `MappingCall::Split` | `lib.rs:178`, `:170` | Same for placeholder splits |
| `mapping_note`, `mapping_change`, `MappingOrigin` | `lib.rs:192-215` | Diagnostics counters of mapping activity |
| `enabled_by_default` | `lib.rs:222` | On-unless-0/off switch rule |

## Settings and environment variables
None read directly in these files (`enabled_by_default` is the helper others use). Build-time: target OS/env/arch only.

## Log messages
None in these files.

## Performance
- `mapping_call*` adds a Tracy zone (free unless the profiler is attached) and, in diagnostics builds only, timing.
- D3D12MA is a mature allocator; using it for textures (`texheap`) avoids one committed resource per texture, which matters for VRAM fragmentation on 8 GB cards.

## Risks, bugs and oddities
1. The `lib.rs` header still lists "Planned: `present` (swap chain)" (`lib.rs:16`) though presents live in `host`; stale doc. Low.
2. Many modules are `pub` (`lib.rs`), widening the API other crates can depend on; makes refactoring harder. Low (maintainability).
3. Very large single files (`host.rs` 19k, `draw.rs` 14k lines) make the crate hard to review; not a runtime risk. Low.

## How it could be improved
1. Split `host.rs` and `draw.rs` into submodules by job (presents, window, memory figures, submission). **[maintainability]** Impact medium, effort large.
2. Add a crate-level `README`-style doc comment that maps env vars to modules (there are dozens of `LARP_*` switches spread over files). **[maintainability]** Impact medium, effort small.
3. Gather all release-build performance switches into one module (like `perf_flags.rs`) that logs every switch's value at start, so one log line shows the full configuration. **[maintainability] [low-end]** Impact medium, effort medium.

## Related
- [[larp-gpu - host (submission and presents)]]
- [[larp-gpu - device, DXGI and console objects]]
- [[larp-gpu - v0.7.2 cache compatibility test]]
- [[larp-hle - xmem]]
