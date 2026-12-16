---
crate: larp-hle
files:
  - crates/larp-hle/src/modules/d3d12x.rs (94 lines)
  - crates/larp-hle/src/modules/display.rs (169 lines)
lines: 263
tags: [audit, audit/larp-hle, topic/gpu, topic/hdr, topic/display]
aliases: [d3d12_xs.dll, D3D12XboxCreateDevice, device creation, root signature, host GPU failure, device removed, shader cache folder, pipeline cache folder, HDR, HDR10, screen timeout, screenshots, launch URI]
---
# GPU device entry points (`d3d12x`) and display services (`display`)

**In one paragraph:** `d3d12x.rs` is the thin front door to Overproof's GPU layer: when the game creates its Direct3D 12 device, it wires up the memory allocator, the "GPU failed" handler and the "window gone" handler, then hands everything to `larp-gpu`. It also points the shader and pipeline caches at their folders. `display.rs` answers the console shell: whether HDR is on, keeping the screen awake, launching web links (refused) and screenshots (not supported).

## At a glance
| | |
|---|---|
| Job | Device creation hand-off, cache folders, GPU-failure exit; HDR mode, display deferral, URI launch, screenshot |
| Runs on | Game's device-creation thread; shell calls on demand |
| Hot path? | No |
| Depends on | `larp_gpu` (`device`, `root`, `resource`, `pipeline`, `shader_cache`, `hdr`), [[larp-hle - xmem (console memory and physical pages)]], [[larp-hle - kernel, lifecycle, waits and module list]] |
| Used by | The game (`d3d12_xs.dll` imports, xgameruntime interfaces); `apps/larp` (cache setup) |

## How it works
### `d3d12x.rs`
- Exports (`module`, `d3d12x.rs:61`): `D3D12ConfigureVirtualMemoryX`, `D3D12XboxCreateDevice`, `D3D12SerializeRootSignature`, `D3D12SerializeVersionedRootSignature`, `D3D12CreateRootSignatureDeserializer` (AMD upscaler, Series S), and the data export `IID_ID3D12Device`.
- `create_device` (`d3d12x.rs:14`): gives the GPU layer `XMemAlloc`/`XMemFree` for resource memory (so the game's allocator hooks apply), registers `host_gpu_failed` and `lifecycle::window_gone`, then `device::create`.
- `host_gpu_failed` (`d3d12x.rs:28`): writes `larp: host GPU failure: <what>` to the crash log, stops controller effects and ends the process with exit code `0x887A0005` (DXGI device removed). On an 8 GB card running out of video memory, this is the path a device-removed crash takes. **(unsure which failures `larp-gpu` routes here)**
- `use_shader_cache` (`d3d12x.rs:41`): shader translations in `dir`, compiled pipelines in the sibling `pipelines` folder.
- Re-exports for the app: `save_pipeline_cache`, `stacks_at_stall`, `wait_until_all_made`, shader-cache warming (`larp prepare-shaders`), `shader_replace`, `feed_watchdog_at` (keeps the game's watchdog fed while it waits for pipelines).

### `display.rs`
- `try_enable_hdr` (`display.rs:62`): if `larp_gpu::hdr::display_info()` returns luminance values (HDR enabled in settings, `hdr = on` / `LARP_HDR=1`, and Windows HDR on, per the comment), fills the game's min/max/max-full-frame luminance and returns 1 (HDR10); else 2 (SDR).
- `launch_uri` (`display.rs:80`): never launches; `NOT_SUPPORTED`.
- `acquire_deferral` / `close_deferral` (`display.rs:87-128`): a Windows power request "display required", so the monitor does not sleep during cutscenes.
- `take_screenshot` (`display.rs:140`): not supported (comment sketches how to add it).

## File by file
- `d3d12x.rs`: device-creation wiring, GPU-failure exit, cache folders, re-exports. No tests.
- `display.rs`: HDR, shell (URI and display deferral) and capture interfaces. No tests.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `create_device` | `d3d12x.rs:14` | Device creation hand-off |
| `host_gpu_failed` | `d3d12x.rs:28` | Crash-log and exit on GPU failure |
| `use_shader_cache` | `d3d12x.rs:41` | Shader and pipeline cache folders |
| `try_enable_hdr` | `display.rs:62` | HDR answer |
| `acquire_deferral`, `close_deferral` | `display.rs:87-128` | Keep display on |
| `launch_uri`, `take_screenshot` | `display.rs:80`, `140` | Not supported |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `LARP_HDR` / settings `hdr` | off | HDR10 output when Windows HDR is on | in `larp_gpu::hdr` (mentioned at `display.rs:60`) |

## Log messages
- Crash log `larp: host GPU failure: ...`: the GPU or driver failed (device removed, often out of video memory or a driver crash).
- `HDR mode: enabled (HDR10)` (info) / `HDR mode: disabled (SDR presentation)` (debug).
- `URI: not launched`, `screenshot: not taken` (debug).

## Performance
Nothing per frame. Device creation happens once.

## Risks, bugs and oddities
- GPU failure ends the process immediately; no pipeline-cache save happens on this path (`d3d12x.rs:28-36`). Confidence: high.
- Screenshots and links silently fail; harmless. Confidence: high.

## How it could be improved
1. **Save the pipeline cache before ending on GPU failure** **[stutter]**, if the device state allows it. Impact medium, effort small.
2. **Add a VRAM hint to the GPU-failure crash message** **[low-end]**: on 8 GB cards, suggest lowering texture/streaming budgets (`--card-budget`). Impact low-medium, effort small.
3. **Implement screenshots** via the comment's sketch (`display.rs:136-139`). Impact low, effort medium.

## Related
- [[larp-hle - xmem (console memory and physical pages)]]
- [[larp-hle - kernel, lifecycle, waits and module list]]
- [[larp-gpu - device]], [[larp-gpu - pipeline]], [[larp-gpu - hdr]] (other agents)
