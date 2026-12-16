---
crate: larp-gpu
files:
  - crates/larp-gpu/src/xess.rs (686 lines)
  - crates/larp-gpu/src/xefg.rs (647 lines)
lines: 1333
tags: [audit, audit/larp-gpu, topic/upscaling, topic/frame-generation, topic/intel]
aliases: [XeSS, Intel XeSS, XeSS super resolution, libxess.dll, XeSS FG, XeSS frame generation, libxess_fg.dll, XeLL, libxell.dll, LARP_XESS_PATH, LARP_XESS_JITTER, LARP_XESS_FG, frame_generator xess, XeSS preset, DP4a]
---
# Intel XeSS: upscaler (`xess.rs`) and frame generation (`xefg.rs`)

**In one paragraph:** XeSS is Intel's alternative to DLSS. `xess.rs` lets XeSS answer the game's upscaler call (the game was built for AMD FSR; the layer swaps in DLSS, FSR or XeSS, see [[larp-gpu - dlss]]). It runs on any D3D12 card with shader model 6.4, using a slower "DP4a" path on non-Intel cards like the RTX 2070. `xefg.rs` is Intel's frame generation, which works differently from DLSS-G and FSR here: Intel supplies a replacement swap chain made at startup, which generates and paces frames itself, and needs Intel's latency library XeLL. On NVIDIA and AMD cards Intel limits XeSS FG to 2x.

## At a glance
| | |
|---|---|
| Job | XeSS upscaling in the game's command list; XeSS FG swap chain, tagging and XeLL markers |
| Runs on | Recording thread (upscale dispatch), present thread (XeSS FG tag/present), startup (load, swap chain) |
| Hot path? | Yes, once per frame each when chosen; otherwise nothing is loaded |
| Depends on | [[larp-gpu - dlss]] (input/output resource lookup, context plumbing), [[larp-gpu - dlssfg (frame generation and pacing)]] (inputs for XeSS FG), [[larp-gpu - host (submission and presents)]] |
| Used by | `dlss.rs` (XeSS as third upscaler), `host.rs` (`xefg::swap_chain` at `crates/larp-gpu/src/host.rs:16669`, `xefg::tag` at `:16499`, `before_present` at `:16567`), [[larp-gpu - streamline and reflex (DLSS-G plumbing and latency)]] (Reflex pause) |

## How it works

### XeSS upscaler (`xess.rs`)
1. **Finding the DLL** (`library_path`, `crates/larp-gpu/src/xess.rs:176-188`): `LARP_XESS_PATH`, else `xess\` beside the exe, else the exe folder.
2. **Load and probe** (`prepare`/`load`, `crates/larp-gpu/src/xess.rs:206-275`): only when asked for, and only after the host device exists. Makes and destroys a test context to see whether the card takes XeSS.
3. **Context** (`create`, `crates/larp-gpu/src/xess.rs:399-447`): reads the game's FSR create description (flags at 0x10, max render size, output size). Picks a quality **preset** from the output/render ratio (`preset`, `crates/larp-gpu/src/xess.rs:316-325`): <=1.01 native AA, <=1.51 ultra quality, <=1.71 quality, <=2.01 balanced, <=2.31 performance, else ultra performance. Builds pipelines **blocking** for the most likely flags (`crates/larp-gpu/src/xess.rs:432-435`), so the game's start or a context reset waits for shader compiles; the log reports `build_ms`.
4. **Init flags** (`init_flags`, `crates/larp-gpu/src/xess.rs:374-394`): LDR input unless HDR, high-res MVs, jittered MVs, inverted depth, exposure texture or auto-exposure. The game's flags 0x29 give inverted depth + auto-exposure (test at `crates/larp-gpu/src/xess.rs:680-685`).
5. **Dispatch** (`crates/larp-gpu/src/xess.rs:486-648`): checks sizes match the context, finds host copies of colour/depth/MV/output, initialises on the first dispatch (logging video memory before and after, `crates/larp-gpu/src/xess.rs:552-561`), sets velocity scale and exposure multiplier (1 / pre-exposure) only when they change, then `xessD3D12Execute` into the game's list. History resets on the game's reset or the first dispatch. The list holds the context until it has run (`crates/larp-gpu/src/xess.rs:640`). `LARP_XESS_JITTER=negate` flips jitter for debugging (`crates/larp-gpu/src/xess.rs:478-481`).

### XeSS frame generation (`xefg.rs`)
1. **Asked for** (`asked`, `crates/larp-gpu/src/xefg.rs:146-158`): `LARP_XESS_FG=2..4` (a trailing `x` is allowed), else `frame_generator = xess` with `frame_generation` 1..3 (`crates/larp-gpu/src/dlssfg.rs:276-282`). Read once.
2. **DLLs** (`resolve_xess_dir`, `crates/larp-gpu/src/xefg.rs:194-211`): `libxess_fg.dll` and `libxell.dll` in `LARP_XESS_PATH`, `xess\` or the exe folder.
3. **Swap chain** (`swap_chain`, `crates/larp-gpu/src/xefg.rs:378-473`), made instead of the normal one at startup:
   - XeLL context with latency reduction on (required, or XeSS FG generates nothing), no frame cap (`minimum_interval_us: 0`, `crates/larp-gpu/src/xefg.rs:398`);
   - XeSS FG context, init with inverted depth only, `max_interpolated_frames = u32::MAX` (the card's max), UI mode "back buffer + HUD-less" (`crates/larp-gpu/src/xefg.rs:405-420`);
   - reads the card's max interpolations; on NVIDIA/AMD that is 1, so 3x/4x are capped to 2x and logged (`crates/larp-gpu/src/xefg.rs:436-451`).
   - While it presents, `dlssfg` and Frame Warp stay off (`crates/larp-gpu/src/dlssfg.rs:1582-1585`, `crates/larp-gpu/src/framewarp.rs:231-233`), and NVIDIA Reflex is paused (`crates/larp-gpu/src/reflex.rs:196-206`).
4. **Per frame tag** (`tag`, `crates/larp-gpu/src/xefg.rs:495-575`): XeLL sleep for this frame id (only the first time for that id), XeLL simulation/render-submit markers, take the inputs from `dlssfg` (`take_for_xefg`), check the input kind matches the init flags (else paused for that frame), tag depth, MVs, HUD-less picture and constants (view and projection, jitter, MV scale, reset). Returns the depth/MV copies so the caller holds them until the list has run.
5. **Present** (`before_present` / `after_present`, `crates/larp-gpu/src/xefg.rs:603-647`): present id, XeLL present markers, read last status. Frame id increments. **XeLL's sleep for the next frame happens right after the present on the presenting thread** (`crates/larp-gpu/src/xefg.rs:629-630`), not before the game's simulation.
6. **Pacing**: done inside Intel's swap chain. A 5-second log line reports presents per second, pictures shown, longest gaps, gaps over 50/100 ms, frames without inputs, pauses, and XeLL wait times (`Meter`, `crates/larp-gpu/src/xefg.rs:303-364`).

## File by file
**`crates/larp-gpu/src/xess.rs`** (686 lines): XeSS SR SDK structures with layout asserts, loading and probe, preset choice, context create/init/execute, diagnostics report. Tests (`crates/larp-gpu/src/xess.rs:666-686`): presets for common ratios; flags from the game's 0x29.

**`crates/larp-gpu/src/xefg.rs`** (647 lines): XeSS FG 3.0 / XeLL structures, loader, proxy swap chain creation with the Intel cap, per-frame tag and present markers, 5-second meter. Ported from MrEikka/jaxe (GPL-3.0). No tests.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `xess::prepare` / `ready` | `crates/larp-gpu/src/xess.rs:206`, `:219` | Load and probe XeSS |
| `preset` | `crates/larp-gpu/src/xess.rs:316` | Quality preset from ratio |
| `xess::create` | `crates/larp-gpu/src/xess.rs:399` | Context + blocking pipeline build |
| `xess::dispatch` | `crates/larp-gpu/src/xess.rs:486` | Records XeSS into the game's list |
| `xefg::on` / `presents` | `crates/larp-gpu/src/xefg.rs:161`, `:167` | Asked for / swap chain active |
| `xefg::swap_chain` | `crates/larp-gpu/src/xefg.rs:378` | Makes Intel's proxy swap chain |
| `xefg::tag` | `crates/larp-gpu/src/xefg.rs:495` | Per-frame inputs |
| `after_present` | `crates/larp-gpu/src/xefg.rs:617` | Status, frame id, XeLL sleep |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `LARP_XESS_PATH` | unset | Folder of `libxess.dll` / `libxess_fg.dll` / `libxell.dll` | `crates/larp-gpu/src/xess.rs:177`, `crates/larp-gpu/src/xefg.rs:195` |
| `LARP_XESS_JITTER=negate` | unset | Flip jitter sign (debug) | `crates/larp-gpu/src/xess.rs:480` |
| `LARP_XESS_FG` | unset | 2..4 multiplier for XeSS FG | `crates/larp-gpu/src/xefg.rs:148` |
| `frame_generator = xess` + `frame_generation` | off | Same, from settings (startup only) | `crates/larp-gpu/src/dlssfg.rs:276` |
| `LARP_REFLEX_WITH_XEFG=1` | unset | Keep NVIDIA Reflex during XeSS FG | `crates/larp-gpu/src/reflex.rs:176` |
| XeSS log level | 2 (warnings) | Runtime log callback | `crates/larp-gpu/src/xess.rs:426` |
| Meter period | 5 s | XeSS FG log line | `crates/larp-gpu/src/xefg.rs:346` |

## Log messages
- `XeSS: the title's upscaler context made` with preset, pipelines result and `build_ms` (`crates/larp-gpu/src/xess.rs:436-444`).
- `XeSS: context initialised` (`crates/larp-gpu/src/xess.rs:566-572`).
- `XeSS: a dispatch asks sizes the context was not made for ...`, `... a resource the title named has no host copy ...`, `... without the exposure texture ...` (said once each).
- `XeSS: a call failed; the title's upscaled picture is not written` (`crates/larp-gpu/src/xess.rs:453-457`).
- `XeSS: <runtime message>` (warn/error from Intel's runtime).
- `XeSS frame generation: its swap chain presents` with version, asked, most, multiplier (`crates/larp-gpu/src/xefg.rs:462-468`).
- `XeSS frame generation: requested Nx, but Intel libxess_fg caps non-Intel GPUs at 2x ...` (`crates/larp-gpu/src/xefg.rs:441-448`).
- `XeSS frame generation: N presents a second, ...` every 5 s (`crates/larp-gpu/src/xefg.rs:347-358`).
- `XeSS frame generation: generating` / `generating failed; paused for this frame` / `not loaded` / `XeLL could not be made` / `not supported on this device` / `a frame could not be tagged` / `the frame's motion vectors or depth are of another kind`.

## Performance
- On the RTX 2070, XeSS runs the DP4a path, which is generally slower and softer than DLSS on NVIDIA hardware (general knowledge). For the owner, DLSS upscaling is usually the better choice.
- Pipeline build is blocking at context creation (`crates/larp-gpu/src/xess.rs:435`): a one-time stall at the start and at each context reset.
- XeSS FG is capped at 2x on NVIDIA. XeLL's sleep runs on the presenting thread while `RUNNING` is locked (`crates/larp-gpu/src/xefg.rs:501-505`, `:618-630`), which delays the present thread rather than the game's simulation.

## Risks, bugs and oddities
1. **XeLL sleep placement**: the sleep happens after a present, on the present thread (`crates/larp-gpu/src/xefg.rs:630`), not before input is read in the game tick, so its latency benefit is limited **(unsure how much)**. Confidence medium.
2. **`frame_render_time: 0.0`** is always passed (`crates/larp-gpu/src/xefg.rs:545`). Confidence high, impact unknown **(unsure)**.
3. **Depth is tagged with the motion vectors' size** (`crates/larp-gpu/src/xefg.rs:551`). Correct only because the flag check rejects output-size motion vectors (`crates/larp-gpu/src/xefg.rs:518-528`). Confidence high, latent.
4. **Test comment mismatch**: `preset(2.0)` is commented "performance, 1/2" but asserts 102 (balanced) (`crates/larp-gpu/src/xess.rs:675`). The code is consistent with XeSS 1.3 ranges; the comment is wrong. Low.
5. **XeSS FG is startup-only**: changing the generator to XeSS in the menu only turns the layer's FG off until restart (`crates/larp-gpu/src/dlssfg.rs:313-315`).

## How it could be improved
1. **Move XeLL sleep into the game tick** (where NVIDIA Reflex sleeps, `crates/larp-gpu/src/reflex.rs:440`) **[stutter]**. Impact medium, effort medium.
2. **Pass a real frame render time** to XeSS FG **[visual]**. Impact low, effort small.
3. **Cache XeSS pipelines** with a D3D12 pipeline library (the `pipeline_library` param is null, `crates/larp-gpu/src/xess.rs:550`) **[stutter]**. Impact low, effort medium.
4. **Fix the preset test comment** **[maintainability]**. Impact low, effort small.

## Related
- [[larp-gpu - dlss]]
- [[larp-gpu - dlssfg (frame generation and pacing)]]
- [[larp-gpu - streamline and reflex (DLSS-G plumbing and latency)]]
- [[larp-gpu - host (submission and presents)]]
