---
crate: larp-gpu
files:
  - crates/larp-gpu/src/root.rs (208 lines)
  - crates/larp-gpu/src/signature.rs (94 lines)
  - crates/larp-gpu/src/sampler.rs (113 lines)
  - crates/larp-gpu/src/rootsize.rs (324 lines)
  - crates/larp-gpu/src/primitive.rs (159 lines)
lines: 898
tags: [audit, audit/larp-gpu, topic/root-signature, topic/samplers, topic/command-signature, topic/rectangles, topic/root-view-sizes]
aliases: [root signature, D3D12SerializeRootSignature, D3D12SerializeVersionedRootSignature, D3D12CreateRootSignatureDeserializer, command signature, ExecuteIndirect layout, sampler description, CreateSamplerX, console sampler, anisotropic filtering, comparison sampler, mip bias, root view sizes, rootsize, learned, rect list, rectangle list, expand_rects, CPU rectangle expansion, half float]
---
# Root signatures, command signatures, samplers, root view sizes and CPU rectangles

**In one paragraph:** These five small files are the "glue" objects the game creates before it can draw. A **root signature** is the table of contents of a shader's inputs (which slots hold constants, which hold descriptor tables, which hold direct buffer addresses); `root.rs` makes the game's root signatures with Windows' own `d3d12.dll`. A **command signature** is the record layout of an indirect draw ("the GPU reads draw arguments from a buffer"); `signature.rs` stores it so `ExecuteIndirect` can be translated later. `sampler.rs` turns the console's 27-word sampler description (how textures are filtered: bilinear, anisotropic, clamp, compare...) into a PC `D3D12_SAMPLER_DESC`. `rootsize.rs` lets the game's own engine tell us how big a "root view" (a buffer bound by address alone) really is, so we copy only those bytes per draw instead of "everything up to the end of the buffer". `primitive.rs` is the last-resort CPU path that turns the console's **rectangle list** primitive (3 corners per rectangle, which PC GPUs do not have) into two triangles.

## At a glance
| | |
|---|---|
| Job | Create root/command signature objects; translate samplers; carry engine-known root view sizes; expand rectangles on the CPU |
| Runs on | Root/command signatures and samplers: game threads at load time and when new pipelines or samplers appear (on demand). `rootsize::learned`/`bound`: every root view set and bind on the game's recording threads (per draw). `expand_rects`: per CPU-expanded rectangle draw, at submission time |
| Hot path? | `rootsize::bound` yes (per root SRV bind, but cheap: one thread-local read). `expand_rects` yes when it is used (CPU copy of vertices). The rest no |
| Depends on | `crate::object` (COM-like object tables), `crate::resource::PAGEABLE_IIDS`, `crate::frame::current`, Windows `d3d12.dll` in System32 |
| Used by | [[larp-gpu - pipeline host (host PSO building and root signatures)]] (reads the kept blob), [[larp-gpu - list (command lists and their methods)]] (`signature::layout` at `list.rs:2634`, `rootsize::bound` at `list.rs:2372`), [[larp-gpu - draw (draw calls, indirect and fixed-function state)]] (`primitive::expand_rects` at `draw.rs:10669`, `draw.rs:10679`), [[larp-gpu - draw (descriptor walk bookkeeping, counters and heap picks)]] (`rootsize::used` at `draw.rs:3890`, `draw.rs:3897`), [[larp-gpu - draw (bind)]] (`draw.rs:6154`), `mip_bias.rs:210` and `mip_bias.rs:256` (samplers), `larp-hle/src/modules/d3d12x.rs:76-85` (exports), `apps/larp/src/pieces.rs:267`, `:281`, `:532` (root size hooks), `device.rs:378` and `device.rs:395` (device methods) |

## How it works

### 1. Root signatures (`root.rs`)
- **Serialize.** The game calls `D3D12SerializeRootSignature` / `D3D12SerializeVersionedRootSignature` from its console `d3d12_xs` library; the HLE layer points those exports at `root::serialize` and `root::serialize_versioned` (`larp-hle/src/modules/d3d12x.rs:76`, `:80`). The console's description struct is laid out like the PC one (`root.rs:30-46`), so the code just forwards it to the real Windows function.
- **Finding the Windows function.** `host_export` (`root.rs:54-74`) loads `d3d12.dll` **only from System32** (`LOAD_LIBRARY_SEARCH_SYSTEM32`, `root.rs:65`) and looks the export up once, cached in a `OnceLock` per function (`root.rs:100`, `:126`, `:155`). If it is missing, it warns and returns `E_NOTIMPL` (`root.rs:101-104`).
- **Console-only flags removed.** Bits 24 and up of the flags (`CONSOLE_FLAGS = 0xff00_0000`, `root.rs:28`) mean nothing on PC and would make Windows reject the signature, so `without_console_flags` clears them and logs at debug level (`root.rs:76-87`).
- **Deserializer.** `create_deserializer` (`root.rs:146-162`) forwards to Windows' `D3D12CreateRootSignatureDeserializer`; the doc comment says the game's upscaler asks for it with the PC interface id (`root.rs:142-145`).
- **Creating the object.** The device method `create` (`root.rs:172-191`, device table slot 16 at `device.rs:378`) copies the serialized blob into a `RootSignature` object (`root.rs:164-169`) and hands it out. It does **not** create a PC root signature here: the blob is kept "for translating pipelines later" (`root.rs:167`); the real PC root signature is built per pipeline in [[larp-gpu - pipeline host (host PSO building and root signatures)]]. The node mask is ignored (`root.rs:174`).
- **Object table.** `FUNCTIONS` (`root.rs:202-208`) fills IUnknown QueryInterface (slot 0), Release (slot 2) and GetDevice (slot 7); everything else is the "missing" table from `object::missing_table`.

### 2. Command signatures (`signature.rs`)
- `create` (`signature.rs:39-66`, device slot 41 at `device.rs:395`) checks the description, copies `count` argument records (each `[u32; 4]`: type plus up to three fields, `signature.rs:26-27`) and keeps the byte stride. The root signature argument is ignored (`signature.rs:42`).
- `layout` (`signature.rs:70-77`) gives the stride and argument list back to `list.rs:2634` when the game records `ExecuteIndirect`; [[larp-gpu - draw (draw calls, indirect and fixed-function state)]] then builds the PC command signature from it.

### 3. Samplers (`sampler.rs`)
`console(words)` (`sampler.rs:79-95`) reads the 27-word console sampler (`CreateSamplerX`): mag/min/mip filter in words 1-3, filter mode (plain/min/max) in 5, address modes 6-8, min/max LOD 9-10, LOD bias 11, anisotropy 13, comparison 16, border colour 17-20. `Fields::host` (`sampler.rs:30-72`) builds the PC description:
- **Filter bits** (`sampler.rs:45-49`): anisotropic if either mag or min is 2 or 3 (`0x55`), else min-linear bit 4, mag-linear bit 2, mip-linear bit 0 (D3D12's encoding).
- **Reduction** (`sampler.rs:40-44`): min mode -> 2, max mode -> 3, otherwise "comparison" (1) only when the compare function is a real test LESS..GREATER_EQUAL (2..7, `sampler.rs:37-39`). NEVER/ALWAYS/none stay plain samplers. Reduction goes in bits 7-8 (`sampler.rs:51`).
- **Anisotropy** clamped to 1..16 when anisotropic, else 1 (`sampler.rs:57-61`).
- **Comparison function** forced to at least 1 (NEVER) so it is always valid (`sampler.rs:62`).
- **Mip bias is passed through unchanged** (`sampler.rs:55-56`); the user's `LARP_MIP_BIAS` is applied afterwards by `mip_bias.rs` (`mip_bias.rs:210` calls `adjust(crate::sampler::console(words))`).
- **No mip filter** means "mip 0 only" on console, so `MaxLOD` is set to `MinLOD` (`sampler.rs:65-70`).

### 4. Root view sizes (`rootsize.rs`)
The problem (doc comment `rootsize.rs:1-55`): the game binds a "root view" (a buffer read directly by address, no descriptor) by address only. Without a size, the layer must treat the view as "everything left in the buffer" and refresh all of it for every draw, which can be a lot of copying. The game's engine, however, stores the size next to the address just before binding.
1. **Hook installed.** The front end replaces those engine setters (`apps/larp/src/pieces.rs`) and calls `hooked()` once (`rootsize.rs:136-138`, called at `pieces.rs:532`).
2. **Setter ran.** `learned(compute, address, size)` (`rootsize.rs:149-166`) stores `(address, size, frame)` in a **thread-local** slot, one for graphics and one for compute (`rootsize.rs:81-86`). Address 0 is ignored.
3. **Bind.** When the same thread binds a root SRV, `bound` (`rootsize.rs:180-202`, called from `list.rs:2372`) returns the stored size only if the address matches exactly and the store is from this frame or the previous one (`rootsize.rs:190`); the slot is then emptied ("used up"). UAVs (writable views) and null addresses never get a size (`rootsize.rs:184`), and neither does a size of 0 (`rootsize.rs:195`).
4. **Use.** The size travels with the bound root to each draw; a sized root SRV is refreshed for exactly that many bytes via `Step::Exact` / `Shadow::take_exact` in [[larp-gpu - host (card-memory copies, compare and fetch)]] and [[larp-gpu - shadow (host copies of title memory)]].
5. **Why "carried, not looked up".** An earlier address-to-size map gave wrong sizes to the BVH builder's compute binds (74 of 620 slot-7 binds a frame in one measurement, `rootsize.rs:18-21`), so the size is now only carried from setter to the very next bind on the same thread.
6. **Assumption** (`rootsize.rs:50-55`): shaders do not read past the engine's size. If one does, those bytes stay stale. A previous experiment cutting root views at 1 MiB produced "meshes without bodies, exploded triangles"; real sizes seen go up to 0.58 MB.
7. **Diagnostics** (feature `diagnostics` only): `tally_bind` (`rootsize.rs:206-218`), `used` (`rootsize.rs:225-251`), `taken_exact` (`rootsize.rs:257-264`) and `report` (`rootsize.rs:269-324`, called from `copystat.rs:1423`) count sized vs unsized binds, bytes, and views reaching past the end of our copy.

### 5. CPU rectangle expansion (`primitive.rs`)
The console has a "rectangle list" primitive: 3 corners per rectangle, the hardware adds the 4th at `v0 + v2 - v1` (`primitive.rs:1-6`). Most pipelines get a geometry-shader stage that does this on the GPU (`primitive.rs:15-19`); `expand_rects` is the fallback.
- `expand_rects` (`primitive.rs:24-55`) writes 6 vertices per rectangle: `(v0, v1, v2)` and `(v0, v2, v3)` (`primitive.rs:35-37`). The 4th vertex starts as a copy of `v0` (`primitive.rs:39`) and then, for each vertex element whose format it knows, every component inside the vertex is set to `v0 + v2 - v1` (`primitive.rs:40-53`).
- Known formats (`primitive.rs:66-80`, DXGI numbers): float32 x4/x3/x2/x1 (2, 6, 16, 41), float16 x4/x2/x1 (10, 34, 54), unorm16 x4/x2 (11, 35), unorm8 x4 RGBA/BGRA incl. sRGB (28, 29, 87, 91). Unknown formats keep `v0`'s value.
- Unorm results are clamped to 0..1 and rounded (`primitive.rs:107-110`). Half-float conversion helpers are `half_to_f32` (`primitive.rs:115-130`) and `f32_to_half` (`primitive.rs:132-159`).
- **Shortcut** (`primitive.rs:8-13`): computed from vertex *inputs*, not vertex shader *outputs*. That is exact only for vertex shaders that are linear in their inputs (blits, 2D quads).

## File by file
- **`root.rs`** (208 lines): console root signature serialize/deserialize exports forwarded to System32 `d3d12.dll` with console flags stripped, and the device's `CreateRootSignature` that keeps the blob. No tests.
- **`signature.rs`** (94 lines): the device's `CreateCommandSignature`, storing stride and argument records, and `layout()` to read them back. No tests.
- **`sampler.rs`** (113 lines): console 27-word sampler to `D3D12_SAMPLER_DESC`. One test, `console_passes_title_bias_to_the_shared_policy_unchanged` (`sampler.rs:101-112`), checks that for four filter combinations and three biases (-1.5, -0.0, 0.5) the LOD bias comes out bit-identical, i.e. this file never applies `LARP_MIP_BIAS` itself.
- **`rootsize.rs`** (324 lines): per-thread carrying of engine-known root SRV sizes, plus diagnostics-only counting and the report. No tests.
- **`primitive.rs`** (159 lines): CPU rectangle-list to triangle-list expansion and half-float helpers. No tests.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `host_export` | `root.rs:54` | Looks up an export of System32 `d3d12.dll` once |
| `without_console_flags` | `root.rs:76` | Clears flag bits 24-31 |
| `serialize`, `serialize_versioned` | `root.rs:90`, `root.rs:117` | Console serialize exports, forwarded to Windows |
| `create_deserializer` | `root.rs:146` | Forwards to Windows' deserializer |
| `create` (root) | `root.rs:172` | Device method; keeps the blob in a `RootSignature` |
| `create` (command signature) | `signature.rs:39` | Device method; keeps stride and arguments |
| `layout` | `signature.rs:70` | Stride and arguments of a command signature |
| `Fields::host` | `sampler.rs:30` | Builds the PC sampler description |
| `console` | `sampler.rs:79` | Reads the console's 27 words |
| `hooked`, `learned`, `bound` | `rootsize.rs:136`, `:149`, `:180` | Hook flag, setter capture, bind lookup |
| `used`, `taken_exact`, `report` | `rootsize.rs:225`, `:257`, `:269` | Diagnostics counting and report |
| `expand_rects` | `primitive.rs:24` | Rectangles to 6 vertices each |
| `components` | `primitive.rs:66` | Component count and kind per vertex format |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `LARP_MIP_BIAS` | (see mip_bias.rs) | Not read here; the comment at `sampler.rs:55` says the bias is left to the shared host policy in `mip_bias.rs` | `mip_bias.rs` |
| `CONSOLE_FLAGS` constant | `0xff00_0000` | Root signature flag bits dropped | `root.rs:28` |
| Anisotropy clamp | 1..16 | Max anisotropy passed to the PC | `sampler.rs:58` |
| Root size frame window | this frame or the last | How long a learned size stays valid | `rootsize.rs:190` |
| Cargo feature `diagnostics` | off in normal builds | Turns on root size counting and report | `rootsize.rs:58-79` |

## Log messages
- `root signature: the console's flags dropped` (debug, with `flags`): the game used console-only flags; harmless (`root.rs:80`).
- `root signatures: no host d3d12.dll to serialize them` / `... to deserialize them` (warn): Windows' `d3d12.dll` or the export was not found; the game will probably fail to create pipelines (`root.rs:102`, `:128`, `:157`).
- `root signature: created` (debug, with `size`) (`root.rs:185`).
- `command signature: created` (debug, with stride and arguments) (`signature.rs:59`).
- Diagnostics report lines beginning `root view sizes:`, `root view binds, ...`, `root view uses, SRV/UAV: ...`, `root view sizes used: per frame ...`, `root view sizes past the end of our copy of the buffer: ...` (`rootsize.rs:275-323`): how many root views got an engine size, megabytes copied, and the worst over-read.

## Performance
- Root signature and command signature creation are one-time per object; a blob copy and a heap allocation each. Not relevant to frame rate.
- `rootsize::bound` costs one atomic load and a thread-local read per root SRV bind. In normal builds there is no lock. In `diagnostics` builds `learned` and `bound` each take a global `Mutex` (`rootsize.rs:161`, `:208`), which perturbs timings slightly.
- The big win from `rootsize` is **less CPU copying of title memory per draw**: sized root SRVs are refreshed for exactly their size instead of the rest of the buffer. On a 6-core CPU this lowers submission-thread work.
- `expand_rects` copies every rectangle's vertices on the CPU and needs the vertex data in hand; it is only used when a pipeline could not get the GPU geometry stage.
- Samplers: anisotropic 16x is cheap on an RTX 2070 but not free at 1080p with heavy texture bandwidth.

## Risks, bugs and oddities
- **Root views read past the engine size stay stale** (`rootsize.rs:50-55`): by design; would show as geometry glitches. Confidence: medium that it is rare, as the authors measured it.
- **Another thread binding the same address between setter and bind** takes the engine's size (`rootsize.rs:22-25`). Low.
- **`signature::layout` trusts the pointer** (`signature.rs:75`): if the game ever passed a command signature that is not ours it would read garbage. Low.
- **CPU rectangles use inputs, not outputs** (`primitive.rs:8-13`): any rectangle draw with a non-linear vertex shader (e.g. one that transforms by a matrix with a perspective divide in the shader) would put the 4th corner in the wrong place. Unknown vertex formats keep `v0`, so a rectangle can come out as a triangle with a degenerate corner. Medium (only on the fallback path).
- **`f32_to_half` rounds half-up rather than ties-to-even** for normal numbers (`primitive.rs:158`) and turns NaN into infinity (`primitive.rs:137-139`). Visually negligible. Low.
- **sRGB vertex formats (29, 91) are treated as linear bytes** (`primitive.rs:77`). Since `v0 + v2 - v1` is linear in the stored bytes this is correct for a parallelogram. Low.
- **Anisotropic "point" (2) becomes full anisotropic (`0x55`)** (`sampler.rs:32`, `:45-46`), which also implies linear mip filtering. A slight quality/cost difference from console. Low.
- **Root signature node mask and command signature root signature are ignored** (`root.rs:174`, `signature.rs:42`): fine for a single GPU.

## How it could be improved
1. **Cap anisotropy for low-end cards** [low-end] [visual]: add a setting (e.g. `LARP_MAX_ANISO=8`) applied at `sampler.rs:58`. Impact low-to-medium on a bandwidth-bound RTX 2070, effort small.
2. **Mip bias policy tied to the real render scale** [low-end] [visual]: the bias is passed through here and adjusted in `mip_bias.rs`; making sure the negative bias for DLSS is not stronger than `log2(render/output)` keeps texture bandwidth and VRAM residency down at 960x544. Impact medium, effort small (lives in `mip_bias.rs`).
3. **Extend root view sizes to UAVs and compute slots** [low-end] [stutter]: today UAVs and most compute views never get a size (`rootsize.rs:184`, doc at `rootsize.rs:41-48`). Hooking those setters too would cut per-dispatch copy work. Impact medium, effort medium; needs the same "carried" safety.
4. **Diagnostics counter for CPU rectangle expansions** [maintainability]: count how often `expand_rects` runs and for which pipelines, so missing GPU geometry stages can be found and fixed. Impact low, effort small.
5. **Warn once when the 4th vertex uses an unknown format** [visual]: at `primitive.rs:42-44`, so broken rectangles are explainable. Impact low, effort small.
6. **Release the `d3d12.dll` handle / pin it explicitly** [maintainability]: `host_export` leaks a module reference per function; harmless, but a single shared module handle would be cleaner. Impact low, effort small.

## Related
- [[larp-gpu - draw (overview)]]
- [[larp-gpu - pipeline host (host PSO building and root signatures)]]
- [[larp-gpu - draw (draw calls, indirect and fixed-function state)]]
- [[larp-gpu - list (command lists and their methods)]]
- [[larp-gpu - indirect (ExecuteIndirect argument validation)]]
- [[larp-gpu - shadow (host copies of title memory)]]
