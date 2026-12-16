---
crate: larp-gpu
files:
  - crates/larp-gpu/src/device.rs (420 lines)
  - crates/larp-gpu/src/dxgi.rs (281 lines)
  - crates/larp-gpu/src/console.rs (50 lines)
  - crates/larp-gpu/src/object.rs (405 lines)
  - crates/larp-gpu/src/pix.rs (64 lines)
lines: 1220
tags: [audit, audit/larp-gpu, topic/device, topic/com-objects, topic/diagnostics]
aliases: [D3D12.X device, device creation, ID3D12Device11, feature support, CheckFeatureSupport, DXGI adapter, display mode, 3840x2160 mode, Series X, Series S, console model, COM object, vtable, method not implemented, private data, SetName, PIX, LARP_PIX, WinPixGpuCapturer]
---
# Device, DXGI and console objects (what the game talks to first)

**In one paragraph:** When the game starts its graphics it asks for a "device" (the object every graphics call goes through), an adapter (the graphics card), an output (the monitor) and a list of display modes. These files fake those objects so they look exactly like the Xbox ones in memory: a table of function pointers in the PC D3D12 order plus console extras, reference counts, private data and names. The device reports Xbox Series hardware features (feature level 12_2, an "AMD" adapter called "larp console GPU", a single 4K 60 Hz display mode) and routes each method to the module that implements it. Any method not written yet logs "method: not implemented" once with its slot offset, so a log shows what to write next. `console.rs` decides whether the game believes it runs on a Series X or Series S (which changes the game's own quality/resolution presets). `pix.rs` optionally loads Microsoft PIX for GPU captures.

## At a glance
| | |
|---|---|
| Job | Provide the console device/DXGI objects with correct memory layout and method tables; answer feature queries; pick the console model; optionally load PIX |
| Runs on | Game threads at startup (device creation, feature queries), and whenever the game calls a device method |
| Hot path? | No for creation/queries. Method dispatch itself is a plain function-pointer call |
| Depends on | Every object module (`queue`, `list`, `pipeline`, `descriptor`, `resource`, `fence`, `query`, `signature`, `root`, `frame`) for the method bodies |
| Used by | The title (through `create` / `configure_virtual_memory` exported by `larp-hle`), [[larp-gpu - overlay advisor (Limiter, Perf Alerts, F11)]] (`console::current` for the estimate), [[larp-gpu - host (submission and presents)]] (`pix::load`, `object::title_name`) |

## How it works

### Device creation (`device.rs:128-157`)
- `create(adapter, parameters, iid, out)`: reads the interface version (first parameter word). Layouts were checked against version **2.4** (`CHECKED_VERSION`, `device.rs:98`); others log a warning but continue.
- Accepts the device IID or any of 9 level IIDs (`ID3D12Device1`..`8` and `11`, `device.rs:34-89`). If the game asks for `ID3D12Device11`, `NEWER` is set, which tells `list` and `queue` to use the newer table layouts (two more methods each) (`device.rs:153-169`). The comment notes this is a heuristic (`device.rs:162-164`).
- There is one static device per process (`DEVICE`, `device.rs:115-119`); its `out_of_line` byte 0 = 1 tells the game's inlined code to call the table instead of writing packets.
- `configure_virtual_memory` (`D3D12ConfigureVirtualMemoryX`) logs the game's settings and returns all of user address space as the GPU address range (`device.rs:200-225`).

### Feature queries (`check_feature_support`, `device.rs:260-342`)
- Options: fixed values an RDNA 2 GPU reports (tiled resources tier 3, binding tier 3, 40 address bits, etc., `device.rs:241-258`).
- Architecture: one node, not tile-based, unified cache-coherent memory.
- Feature levels: highest requested <= 12_2.
- Format support: **claims every use of every format** (`device.rs:304-307`, marked "shortcut").
- Multisample: one quality level for 1, 2, 4, 8 samples.
- Anything else: warning `device: a feature query not implemented; refused` and `E_NOTIMPL`.

### Method table (`FUNCTIONS`, `device.rs:366-420`)
160 slots; implemented: queues, allocators, lists, graphics/compute/stream pipelines, descriptor heaps and views, root signatures, committed/placed/heap resources, fences, footprints, query heaps, command signatures, console extras (`create_x` variants, frame pacing `frame::set_interval/schedule/wait/statistics`, `create_at_address`). Slots 0x1c8 and 0x218 (the game's precompiled pipeline-library fast path) deliberately fail so the game falls back to normal pipeline creation (`unknown_pipeline`, `device.rs:348-359`). `RegisterPagePoolX` (0x250) is left unimplemented because the game's streaming pager does not run (`device.rs:405-407`).

### Common object behaviour (`object.rs`)
- `Object` header = function table pointer, bits, atomic ref count (`object.rs:43-48`). Static objects never die; boxed objects (`hand_out`, `release_boxed`, `release_boxed_held`) are freed at the last release, optionally under a caller-supplied lock so lookups cannot see a freed object (`object.rs:130-172`).
- `answer` hands out a referenced object or logs `interface: not known, none is given` with the IID (`object.rs:100-119`).
- Private data per (object, GUID) in one global `BTreeMap` behind a mutex (`object.rs:175-229`).
- `set_name`: names go to the trace log and, when host naming is on, are passed to the host copy's D3D12 name (useful in PIX/RenderDoc) (`object.rs:243-273`).
- `missing_table` fills every slot with `missing::<KIND, SLOT>`, which logs `method: not implemented` once per slot with the caller's module offset (`object.rs:331-405`). Tables are made longer than known interfaces so a newer game's extra method logs instead of jumping into garbage.

### DXGI side (`dxgi.rs`)
- Static DXGI device, adapter, factory and output objects reachable by interface queries (`dxgi.rs:79-206`).
- Adapter description: name "larp console GPU", vendor AMD (0x1002), dedicated video memory and shared memory = the console's title memory split (Series X 10 GB + 3.5 GB; Series S 0 + 7,776 MiB) (`dxgi.rs:136-161`). Marked "shortcut: not measured".
- Display modes: exactly one, **3840x2160 at 60 Hz** (`dxgi.rs:227-272`), logged once as `display: the mode reported to the title`. The comment says the game looks for 120 Hz to allow 120 Hz frame intervals.

### Console model (`console.rs`)
`Console::SeriesX` (default) or `SeriesS`, set before the game starts by the launcher/settings (`console.rs:40-50`). Games pick presets by it; the advisor's VRAM estimate uses 5.4 GB for Series S and 5.7 GB for Series X profiles (see advisor note).

### PIX (`pix.rs`)
With `LARP_PIX` set, loads `WinPixGpuCapturer.dll` and `WinPixTimingCapturer.dll` from the newest folder under `%ProgramFiles%\Microsoft PIX` before the host device is created (`pix.rs:41-64`); `capturing()` makes the pipeline cache keep separate blobs for capture sessions.

## File by file
- **`device.rs`** - device IIDs, creation, virtual-memory configuration, feature queries, method table.
- **`dxgi.rs`** - DXGI device/adapter/factory/output objects, adapter description, the single display mode.
- **`console.rs`** - Series X/S choice and title memory sizes.
- **`object.rs`** - shared COM-like object header, HRESULT codes, GUID helpers, ref counting, private data, names, unimplemented-slot logging.
- **`pix.rs`** - optional PIX capture library loading.
No tests in these files.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `device::create` | `device.rs:128` | Device creation entry |
| `device::newer` | `device.rs:167` | Newer list/queue layouts flag |
| `check_feature_support` | `device.rs:260` | Feature answers |
| `FUNCTIONS` | `device.rs:366` | Device vtable |
| `adapter_description`, `modes` | `dxgi.rs:136`, `:240` | Adapter info, display modes |
| `Console`, `set`, `current` | `console.rs:9-50` | Console model |
| `Object`, `answer`, `hand_out`, `release_boxed_held` | `object.rs:43-172` | Object plumbing |
| `missing_table`, `missing` | `object.rs:385`, `:331` | Unimplemented method logging |
| `pix::load`, `capturing` | `pix.rs:41`, `:23` | PIX support |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `LARP_PIX` | unset | Any value loads PIX capture DLLs | `pix.rs:42` |
| Console model (launcher / settings) | Series X | What the game believes it runs on | `console::set` (`console.rs:40`) |
| `CHECKED_VERSION` | 0x00020004 | Interface version the layouts were verified for | `device.rs:98` |
| Display mode | 3840x2160@60 | Mode reported to the game | `dxgi.rs:230` |

## Log messages
- `device: D3D12.X device made` (info, with version).
- `device: its layouts were checked against version 0x20004 only` (warn) - a different game/SDK version; crashes may follow.
- `device: asked for as an unknown interface; refused` (warn).
- `device: the title's graphics virtual memory configuration` (debug).
- `device: a feature query not implemented; refused` (warn, with feature number).
- `display: the mode reported to the title` (info, 3840x2160).
- `interface: not known, none is given` (warn, with object kind and IID).
- `method: not implemented` (warn, once per slot, with object kind, slot offset and caller offset) - the key message when a new game build calls something new.
- `object names: the title names its objects, the first` (debug).
- `PIX (LARP_PIX): no WinPixGpuCapturer.dll under %ProgramFiles%\Microsoft PIX; not loaded` / `a capture library did not load` (warn) / `capture library loaded; PIX can attach to the process` (debug).

## Performance
Negligible. Private data and names use global mutexes but are rare calls. Unimplemented-slot reporting is one atomic swap per call.

## Risks, bugs and oddities
1. **Format support claims everything** (`device.rs:306-307`). If the game picks a format path because it is "supported" and the PC card cannot do it, the host side must cope; could cause wrong rendering or fallbacks. Medium.
2. **Display mode is always 4K 60 Hz** (`dxgi.rs:227-234`). The owner's monitor is 1080p 240 Hz. If the game uses the mode to choose its internal resolution or UI size, it may render UI for 4K and pace for 60 Hz (the comment notes the game looks for 120 Hz). Medium, **(unsure)** how much the game uses it.
3. `NEWER` table-layout detection relies only on the creation IID (`device.rs:159-165`). Low (works for the current title).
4. PIX folder selection uses lexicographic max of path names (`pix.rs:37`), which can pick the wrong version for numbers of different lengths. Low.
5. `release` for static objects lets the count go to 0 but never frees (`object.rs:91-96`): fine by design.

## How it could be improved
1. **Report the host monitor's real refresh rates** (including 120 Hz and 240 Hz) and a 1080p mode when the window is 1080p: could let the game choose 120 Hz frame intervals and a resolution suited to the display. **[low-end] [visual]** Impact medium, effort small (must test game behaviour).
2. **Answer format support from the host device** (`CheckFeatureSupport` on the real card) instead of "everything". **[stability]** Impact medium, effort small.
3. Make the Series S profile easy to pick in the launcher with an explanation: the Series S preset is lighter (lower internal resolution, smaller memory use), which can help an 8 GB card. **[low-end] [pop-in]** Impact high (if the game's S preset is lighter), effort small.
4. Collect "method: not implemented" lines into a single summary at exit for bug reports. **[maintainability]** Impact low, effort small.

## Related
- [[larp-gpu - crate overview]]
- [[larp-gpu - query heaps (occlusion queries)]]
- [[larp-gpu - host (submission and presents)]]
- [[larp-gpu - pipeline]]
