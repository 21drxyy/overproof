---
crate: larp-gpu
files:
  - crates/larp-gpu/src/fsr.rs (483 lines)
  - crates/larp-gpu/src/fsr/history_tests.rs (257 lines)
  - crates/larp-gpu/src/ffx.rs (405 lines)
lines: 1145
tags: [audit, audit/larp-gpu, topic/upscaling, topic/fsr, topic/fidelityfx]
aliases: [FSR, FSR 3.1, FSR 4, AMD FidelityFX, FidelityFX runtime, amd_fidelityfx_loader_dx12.dll, amd_fidelityfx_upscaler_dx12.dll, amd_fidelityfx_framegeneration_dx12.dll, LARP_FSR_PATH, ffxCreateContext, ffxDispatch, ffxQuery, FSR upscaler, FSR sharpening]
---
# AMD FSR upscaling and the FidelityFX PC runtime

**In one paragraph:** FSR is the second way the layer can answer the title's FidelityFX upscaler calls (the first is DLSS, [[larp-gpu - dlss (upscaler switch, DLSS Super Resolution)]]). Because the title already speaks FidelityFX's public API, FSR is mostly "pass the title's own call through to AMD's PC runtime", replacing the console-only parts: the backend (device) description, the command list, and every resource pointer, which become the host's copies. `ffx.rs` loads AMD's runtime DLLs from the folder in `LARP_FSR_PATH`, exposes its five functions and helpers to describe D3D12 textures in FidelityFX terms; FSR frame generation ([[larp-gpu - dlssfg (frame generation)]]) uses it too. On an NVIDIA RTX 2070 the runtime runs FSR 3.1 (FSR 4 needs specific AMD cards, `fsr.rs:8-9`).

## At a glance
| | |
|---|---|
| Job | Load AMD's FidelityFX runtime; run FSR in place of the title's upscaler |
| Runs on | `ffx::prepare`/`fsr::prepare` once at start; `create` at each frame reset; `query` and `dispatch` once per frame on the title's recording thread |
| Hot path? | Yes when FSR is selected (one dispatch per frame) |
| Depends on | [[larp-gpu - host (core state, copy queue and object lifetimes)]], [[larp-gpu - barriers]], [[larp-gpu - list (command lists and their methods)]], [[larp-gpu - resource]], [[larp-gpu - descriptor]] (`device_removed`) |
| Used by | `dlss::create_context`/`query`/`dispatch` (`dlss.rs:1150-1153`, `:1228-1238`, `:1924-1926`), [[larp-gpu - dlssfg (frame generation)]], [[larp-gpu - sharpen (RCAS and CAS on DLSS output)]] (strength) |

## How it works

### Loading the runtime (`ffx.rs:359-405`)
`LARP_FSR_PATH` must name the folder of `amd_fidelityfx_loader_dx12.dll`; it is loaded with `LOAD_WITH_ALTERED_SEARCH_PATH` so the effect DLLs beside it are found (`ffx.rs:367-378`). The five exports `ffxCreateContext`, `ffxDestroyContext`, `ffxConfigure`, `ffxQuery`, `ffxDispatch` are looked up (`ffx.rs:380-396`). `versions` queries which upscaler and frame-generation versions the device offers, newest first (`ffx.rs:304-342`). The answer is cached for the run (`ffx.rs:359-362`). `fsr::prepare` additionally requires at least one upscaler version (`fsr.rs:107-117`).

### Describing textures (`ffx.rs`)
- `resource` (`ffx.rs:162-205`) builds an `FfxApiResource`: pointer, type (1D/2D/cube/3D), format via `surface_format` (`ffx.rs:113-158`), size, mips, usage flags (depth, stencil, UAV) and the stated state.
- `legacy_state` (`ffx.rs:55-68`) maps FidelityFX state bits to D3D12 legacy states; `texture_legacy_state` (`ffx.rs:72-77`) refuses mixed write states or unknown bits (used by DLSS's reactive mask handling, `dlss.rs:1817`).
- `device_removed` (`ffx.rs:279-281`): when the device is lost the runtime is never called (its frame generation crashed with a null `this` in that case, `ffx.rs:274-278`).

### Creating an FSR context (`fsr::create`, `fsr.rs:241-300`)
Reads the title's create description (flags, max render size, max output size), finds the title's chained version description (`title_version`, `fsr.rs:217-234`), chains the host's D3D12 backend description (and the version if present), adds a message callback that logs the runtime's first 50 messages (`fsr.rs:199-213`), and calls `ffxCreateContext`. Logs video memory before and after. On success records which FSR version runs (`ffx::provider`, `fsr.rs:288`). A refusal leaves a context with no runtime; its dispatches do nothing and the output keeps its old picture.

### Queries (`fsr::query`, `fsr.rs:307-325`)
Jitter phase count, jitter offset and GPU memory queries are copied (their chain pointer cleared) and passed to the runtime under the context's lock.

### Dispatch (`fsr::dispatch`, `fsr.rs:344-464`)
1. Inside the title's host list (`crate::list::with_state`).
2. If the runtime or context is missing, or the device is removed: mark a history gap, count `SKIPPED`, tell frame generation (`fsr.rs:356-364`).
3. AMD needs inputs readable by compute and the output writable. Resources stated by the title in a state without that access (typically its reactive and transparency masks) are transitioned for the dispatch and back afterwards with title-style barriers (`fsr.rs:369-376`, `:417-419`).
4. Replaces each resource with its host copy (`dlss::input_resource`/`output_resource`); colour, depth, motion vectors and output are required (`fsr.rs:91-94`, `:383`).
5. Sets the command list to the host list, **sharpening from the layer's strength** (`sharpen = strength > 0`, `sharpness = strength`, `fsr.rs:396-398`), and dispatches under the context lock through `Upscaler::record` (`fsr.rs:151-157`), which forces `reset` if the previous dispatch failed or was missed (a "gap").
6. Holds the context until the list has run (`fsr.rs:427`), hands depth/motion/camera to frame generation (`fsr.rs:437-454`).

## File by file
- **`fsr.rs`**: `#[repr(C)]` mirrors of `ffxCreateContextDescUpscale` and `ffxDispatchDescUpscale` with compile-time offset checks (`fsr.rs:37-89`), prepare/version, create, query, dispatch, report (diagnostics). 
- **`fsr/history_tests.rs`**: tests for the gap logic: only a successful dispatch clears a gap (`history_tests.rs:28-43`); a failed title reset is retried on the next success (`:45-51`); and an ignored GPU test with real FidelityFX binaries showing that a missed dispatch followed by an automatic reset gives exactly the same image as an explicit reset (`:53-257`).
- **`ffx.rs`**: runtime loader, API table, constants, state and format mapping, resource description, version queries.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `ffx::prepare` / `load` | `ffx.rs:359` / `:364` | Load the runtime from `LARP_FSR_PATH` |
| `ffx::versions` | `ffx.rs:304` | Versions offered per effect |
| `ffx::resource` | `ffx.rs:162` | D3D12 texture → `FfxApiResource` |
| `ffx::legacy_state` | `ffx.rs:55` | FFX state → D3D12 state |
| `fsr::prepare`, `ready`, `version` | `fsr.rs:107`, `:120`, `:129` | Availability and version |
| `fsr::create` | `fsr.rs:241` | FSR context from the title's description |
| `Upscaler::record` | `fsr.rs:151` | Dispatch with gap-forced reset |
| `fsr::dispatch` | `fsr.rs:344` | Per-frame FSR dispatch |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `LARP_FSR_PATH` | unset (FSR unavailable) | Folder of `amd_fidelityfx_loader_dx12.dll` | `ffx.rs:367` |
| settings `upscaler = fsr` / `LARP_UPSCALER` | Default picks DLSS first on NVIDIA | Choose FSR | `dlss.rs:216` |
| settings `upscaler_sharpening` | 0.2 | Passed to FSR's RCAS | `fsr.rs:396` |
| Render scale | same rules as DLSS, 16-px grid always | `dlss.rs:413-423` | |
| Runtime message cap | 50 | Messages logged | `fsr.rs:201` |

## Log messages
- Startup line: "FidelityFX loader <path>; upscaler versions …; frame generation versions …"; errors "LARP_FSR_PATH unset (…)", "no FidelityFX loader at …", "the FidelityFX loader has no …", "the FidelityFX runtime offers no upscaler on this device (…)".
- "FSR: the title's upscaler context made" (with flags, sizes, header version, running version).
- "FSR: the title's upscaler context was not made: <why>; its dispatches record nothing and the output keeps what it had" (error). Reasons: "no FidelityFX runtime", "the host device is removed", "no host device", "the runtime refused it".
- "FSR: the runtime says: …" (warn, first 50).
- "FSR: a context could not be destroyed".
- "FSR: a call failed; the title's upscaled picture is not written (said once; counted)".
- "FSR: a dispatch recorded nothing; a resource the title named (by its place: colour 0, depth 1, motion vectors 2, output 6) has no host copy …".

## Performance
- GPU: FSR 3.1 upscaling is a set of compute passes; at 1080p output it is usually cheaper than DLSS on a 20-series card (unsure, roughly 1 ms; not measured here). Its quality at 960x544 is noticeably worse than DLSS (more shimmer and disocclusion artifacts), so on the owner's RTX 2070, DLSS SR is the better choice.
- CPU: a 0x1B0-byte copy, a handful of barriers, one runtime call under a mutex. Negligible.
- VRAM: the runtime's own context memory (logged around creation), not counted in a pool.

## Risks, bugs and oddities
1. **The runtime is loaded from any folder `LARP_FSR_PATH` names, with an altered search path** (`ffx.rs:375`); there is no signature check, unlike NR's model handling. Medium (trust depends on the launcher).
2. **The "query" answer for GPU memory** is the runtime's real one for FSR (unlike DLSS's 0). Fine.
3. **Unknown whether the runtime records its own barriers** on what it is handed (`fsr.rs:22-24`); stated as not known in the code. Low.
4. **`title_version` walks at most 8 chained descriptions** (`fsr.rs:221`). Fine.

## How it could be improved
1. **[stability]** Verify the AMD DLLs' Authenticode signature before loading, as `nr/runtime.rs` does for NVIDIA's. Impact medium, effort small.
2. **[low-end]** Surface FSR's measured GPU time in F9 so owners of older cards can compare DLSS vs FSR. Impact low, effort small.

## Related
- [[larp-gpu - dlss (upscaler switch, DLSS Super Resolution)]]
- [[larp-gpu - Upscaling guide (modes, presets, render sizes, costs)]]
- [[larp-gpu - dlssfg (frame generation)]]
- [[larp-gpu - sharpen (RCAS and CAS on DLSS output)]]
