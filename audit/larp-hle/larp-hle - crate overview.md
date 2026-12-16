---
crate: larp-hle
files:
  - crates/larp-hle/Cargo.toml (65 lines)
  - crates/larp-hle/src/lib.rs (121 lines)
  - crates/larp-hle/src/registry.rs (63 lines)
  - crates/larp-hle/src/host.rs (140 lines)
  - crates/larp-hle/src/runtime.rs (273 lines)
lines: 662
tags: [audit, audit/larp-hle, topic/hle, topic/imports, topic/overview]
aliases: [HLE, high-level emulation, larp-hle, import resolution, HleResolver, HostPolicy, registry, hle_export, host pass-through, System32, runtime, Title, MicrosoftGame.config, TitleId, persistent local storage, timeBeginPeriod, EcoQoS, power throttling, LARP_DISABLE_ECOQOS, abort_lost_return]
---
# larp-hle: crate overview (what HLE is and how imports are answered)

**In one paragraph:** The game was compiled for Xbox Series. When Windows loads it, the game asks for functions from DLLs that only exist on the console (`xgameruntime.dll`, `xmem.dll`, `d3d12_xs.dll`, `gameinput.dll`, `XCRDAPI.dll` and so on). "HLE", high-level emulation, means Overproof does not emulate the console's hardware or run its system software; it writes its own Rust functions with the same names and behaviour and hands their addresses to the game instead. `larp-hle` is the crate holding all of those functions, plus a set of game-specific add-ons (F10 settings, 1:1 mouse aim, vehicle controls, density sliders, audio fallback). For every function the game imports, the answer is: our implementation if we have one, else Windows' own function if that DLL is on an allow list (many console APIs are identical to PC ones), else a stub that reports the function as missing.

## At a glance
| | |
|---|---|
| Job | Resolve every title import (our module, host DLL, or missing); hold process-wide runtime facts (title image, paths, manifest, timers) |
| Runs on | Import resolution: the launcher thread while the loader binds imports, before the game starts. Runtime queries: any thread |
| Hot path? | No. Resolution happens once per import at load. `runtime` getters are cheap (an atomic or a small mutex) |
| Depends on | `larp-loader` (`ImportResolver`, `detour`, `callhook`, crash log), `larp-pe` (`ImportSymbol`), `larp-gpu` (re-exported), `larp-game` (per-build offsets, settings table), `larp-core`, `larp-formats`, `larp-deflate`, `larp-opus`, `opus-pure`, `zlib-rs`, `blake3`, `tracing`, `larp-tracy`, `windows`, `windows-sys` |
| Used by | `apps/larp` (the launcher/runtime binary), `crates/larp-gpu` (a few settings hooks) |

## How it works

### 1. Import resolution (`lib.rs`)
`HleResolver` implements the loader's `ImportResolver` (`crates/larp-hle/src/lib.rs:104-121`):
1. Ask the **registry** for `(dll, name)`; ordinal imports are looked up by the text `#n` (`:106-107`). Found -> `Provenance::Hle`.
2. Else ask the **host policy**: if the DLL matches the allow list, load it from System32 and `GetProcAddress` the name or ordinal -> `Provenance::Host`.
3. Else `Resolution::Missing`; the loader then binds an "unimplemented import" stub.
`classify` reports where an import would come from without binding (`:96-101`); `larp census` uses this to list what is still missing. The crate doc (`:1-12`) summarises the three kinds of DLL: shared Windows API sets (pass-through, overridden where console behaviour differs), console-only APIs (implemented here), anything else (stub).

### 2. The registry (`registry.rs`)
- `HleModule { name, dlls, exports }` (`crates/larp-hle/src/registry.rs:16-24`): `dlls` are lower-case names, a trailing `*` matches a prefix (covers versioned API sets like `api-ms-win-core-libraryloader-l1-2-0.dll`), checked case-insensitively by `serves` (`:26-35`).
- `hle_export!(fn)` makes an `HleExport` whose name is the Rust function's name and address its pointer (`:39-47`). Adding an API = write an `extern "system"` function named exactly like the import and list it in its module's `module()` (doc in `crates/larp-hle/src/modules/mod.rs:1-9`).
- `REGISTRY` is built lazily once from `modules::all()` (`:49`). `lookup` scans modules in `all()` order, keeps those serving the DLL, and returns the **first** export with that name (`:56-63`). So if two modules export the same name for the same DLL, the one earlier in `all()` wins (this answers the open question in [[larp-hle - kernel, lifecycle, waits and module list]]).

### 3. Which modules are registered
`modules::all()` (`crates/larp-hle/src/modules/mod.rs:42-62`) registers 17 modules by DLL name: kernel, xgameruntime, gameinput, d3d12x, audio, dsp, xg, apu, media, dstorage, files, lifecycle, net, placement, waits, xmem, xsystem. Eleven more areas are not looked up by DLL name: the game reaches them as COM-like objects through `xgameruntime`'s `QueryApiImpl`, from its `AREAS` table (`crates/larp-hle/src/modules/xgameruntime.rs:100-113`): xasync, xuser, xsystem, xgame, storage, xnetworking, xpackage, display, xgamesave, xstore, xgameui, speech.

### 4. Host pass-through (`host.rs`)
`HostPolicy::default()` allows (`crates/larp-hle/src/host.rs:17-59`): `api-ms-win-core-*`, `api-ms-win-eventing-*`, `api-ms-win-security-*`, `api-ms-win-crt-*`, `kernel32.dll`, `kernelbase.dll`, `ntdll.dll`, `ucrtbase.dll`, `vcruntime140*`, `msvcp140*`, `ws2_32.dll` (off-machine traffic is refused in `modules::net`), `bcrypt.dll`, `crypt32.dll`, `ncrypt.dll`, `winhttp.dll`, `sspicli.dll`, `cabinet.dll`, `avrt.dll`, `ext-ms-win-rtcore-ntuser-*`, `api-ms-win-shcore-*`, `msvcp_win.dll`, `ole32.dll`, `advapi32.dll`, `iphlpapi.dll`, `dbghelp.dll` (the game's crash handler), `xaudio2_9.dll` (same API as the console), `mfplat.dll`, `mfreadwrite.dll`. `HostPolicy::none()` allows nothing (shows the full surface a title needs). Host DLLs are loaded with `LOAD_LIBRARY_SEARCH_SYSTEM32` only, so a same-named DLL in the game folder or PATH is never picked up (`:129-137`); handles are cached per DLL name in a mutex-guarded map. `host::function(dll, name)` lets modules call the host's own version of a function they override.

### 5. Process-wide runtime facts (`runtime.rs`)
- `set_main_image` / `main_image` (`crates/larp-hle/src/runtime.rs:7-30`): where the game's exe is mapped, so `GetModuleHandle(NULL)` answers with the game, not the launcher. `image_size` reads `SizeOfImage` from the PE header (`:16-23`).
- `set_image_path` / `forget_image` / `image_path` / `image_named` (`:33-66`): the original file of each mapped title image, so `GetModuleFileName` gives the real game folder rather than the loader's cache copy.
- `set_title_dll_loader` / `load_title_dll` (`:70-82`): a callback set once by `apps/larp` to map the game's own DLLs when it calls `LoadLibrary`.
- `Title` (`:86-129`): from `MicrosoftGame.config`, `Game/TitleId` (hex), `Game/StoreId`, `Game/PersistentLocalStorage/SizeMB` (quota in bytes), parsed by a tiny XML walker `elements` (`:135-177`, skips comments, CDATA, declarations and attributes, decodes the five standard entities). `saves()` and `settings_file()` are siblings of the storage folder, so **`settings.ini` sits next to `saves`** under the data directory, never in the cache. `set_title` / `title` store it globally.
- `use_console_timers` (`:196-204`): the game paces itself with short sleeps (about 4 ms per 5.3 ms audio mixer block), so it requests 1 ms timer resolution (`timeBeginPeriod(1)`) and opts the process out of Windows power throttling ("EcoQoS"): both execution-speed throttling and timer-resolution throttling (`:208-252`), so timers stay precise even when the window is hidden. `LARP_DISABLE_ECOQOS=0` keeps only the timer opt-out and lets Windows throttle speed. If the combined call is refused (older Windows), each opt-out is tried separately so the timer one is never silently lost.

### 6. Re-exports and the crash helper (`lib.rs`)
`lib.rs` re-exports many `larp_gpu` modules (bvh, cardmem, dlss, dlssfg, rr, ffx, fsr, xess, xefg, sharpen, console, copyback, reflex, nvprofile, pager, mips, streamed, wcheap, heapfeed and others, `:31-65`) so `apps/larp` can reach them through `larp_hle`. `abort_lost_return(site)` (`:72-82`) is used by every return-address hook in this crate (mouselook, vehicle): if a hook's saved return address is missing, the game cannot be resumed safely, so it logs `camera hook <site> lost its return address`, writes the crash log, flushes and aborts.

### 7. Feature notes in this crate
| Part | Note |
|---|---|
| `settings.rs`, `settings/file.rs` | [[larp-hle - settings (settings.ini and how values reach the game)]] (includes the list of every setting) |
| `settings/menu.rs`, `settings/menu/fov.rs` | [[larp-hle - F10 settings menu]] |
| `mouselook.rs` | [[larp-hle - mouselook (1to1 mouse aiming, map and menu mouse)]] |
| `native_actions.rs` | [[larp-hle - native actions (PC controls and minigame detection)]] |
| `vehicle.rs` | [[larp-hle - vehicle (seat detection, camera auto-center, cinematic camera)]] |
| `firstperson.rs`, `population.rs`, `rainrange.rs` | [[larp-hle - world tweaks (first person, crowd and traffic, rain height)]] |
| `spatial_fallback.rs` | [[larp-hle - spatial audio fallback]] |
| `modules/mod.rs`, kernel, lifecycle, waits | [[larp-hle - kernel, lifecycle, waits and module list]] |
| gameinput and its submodules | [[larp-hle - gameinput (input hub, polling and readings)]], [[larp-hle - gameinput mnk (mouse and keyboard bindings)]], [[larp-hle - gameinput menu mouse]], [[larp-hle - gameinput controls reference (every key, button and hotkey)]], [[larp-hle - gameinput playstation (DualSense and DualShock 4 over HID)]], [[larp-hle - gameinput DualSense touchpad and trigger effects]], [[larp-hle - gameinput feedback and haptics (rumble mute, DualSense haptics)]], [[larp-hle - gameinput host pad sources (SDL3 and input script)]], [[larp-hle - gameinput input timing (taps and latency stats)]] |
| dstorage, storage | [[larp-hle - dstorage (DirectStorage scheduler and workers)]], [[larp-hle - dstorage BCPack store (decoded-result disk cache)]], [[larp-hle - dstorage decoded zlib cache (inflate_cache, scratch, stats)]], [[larp-hle - files and storage (virtual drives and title paths)]], [[larp-hle - world streaming and pop-in (overview)]] |
| audio | [[larp-hle - audio (APU heap, audio coprocessor and XMA decoder)]], [[larp-hle - apu and dsp (Opus decoder, reverb convolution, audio workers)]], [[larp-hle - media and speech]] |
| system services | [[larp-hle - xmem (console memory and physical pages)]], [[larp-hle - placement (CPU cores, thread affinity and priorities)]], [[larp-hle - xasync (task queues and async calls)]], [[larp-hle - xgameruntime, xgame and xgameui (runtime entry, title, dialogs)]], [[larp-hle - xgamesave (game saves)]], [[larp-hle - xpackage, xstore, xsystem and xuser (offline console identity)]], [[larp-hle - net and xnetworking (offline network sandbox)]], [[larp-hle - d3d12x and display]], [[larp-hle - xg (texture layout library)]] |

## File by file
- **`Cargo.toml`**: crate metadata from the workspace; dependencies listed above; `windows` features for DualSense audio haptics and Core Audio, `windows-sys` features for devices, HID, GDI, media, registry, power, threading, raw input, XInput and window messages. Features: `diagnostics` (debug switches, enables the same in `larp-gpu` and `larp-loader`, plus performance counters) and `aftermath` (NVIDIA Aftermath GPU crash dumps in `larp-gpu`).
- **`lib.rs`**: module declarations, re-exports, `abort_lost_return`, `HleResolver`.
- **`registry.rs`**: `HleExport`, `HleModule`, `hle_export!`, the lazy registry and `lookup`.
- **`host.rs`**: `HostPolicy` allow list and System32-only resolution with a handle cache.
- **`runtime.rs`**: main image, image paths, title DLL loader, `Title` and its manifest parser, timers and EcoQoS; one test for the throttling masks (combined call, fallback to separate calls, `0` keeping only the timer opt-out).

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `HleResolver` | `crates/larp-hle/src/lib.rs:86` | Registry, then host, then missing |
| `HleModule`, `hle_export!`, `lookup` | `crates/larp-hle/src/registry.rs:17`, `:40`, `:56` | Our implementations table |
| `HostPolicy` | `crates/larp-hle/src/host.rs:12` | Allowed host DLLs |
| `Title`, `Title::settings_file` | `crates/larp-hle/src/runtime.rs:87`, `:126` | Manifest facts and file locations |
| `use_console_timers` | `crates/larp-hle/src/runtime.rs:196` | 1 ms timers, no EcoQoS |
| `abort_lost_return` | `crates/larp-hle/src/lib.rs:73` | Safe abort for broken return hooks |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `LARP_DISABLE_ECOQOS` | unset (opt out of speed and timer throttling) | `0` = only opt out of timer throttling | `use_console_timers` at start |
| Timer resolution | 1 ms | `timeBeginPeriod(1)` | start |
| Cargo features `diagnostics`, `aftermath` | off | Build-time debugging | build |

## Log messages
- `could not set process power throttling` (debug, with mask and error): the Windows call was refused.
- `camera hook <site> lost its return address` (error, then abort).

## Performance
- `lookup` is a linear scan over all modules and exports per import (`registry.rs:56-63`). It runs only while binding imports at load (a few thousand imports), so it costs at most milliseconds once.
- `timeBeginPeriod(1)` raises the system timer rate for the whole machine while the game runs: slightly more power use, but it is what makes the game's short sleeps accurate. Opting out of EcoQoS keeps Windows from parking the game's threads on slow cores or throttling them; on a Ryzen 5 5600G (no efficiency cores) the speed opt-out matters mainly for laptops/power plans, the timer opt-out matters when the window is minimized or covered.

## Risks, bugs and oddities
1. `image_size` trusts the mapped image's headers without bounds checks (`runtime.rs:19-22`). Fine for images we mapped ourselves. Low.
2. The manifest parser is minimal: it takes an element's text only up to its first child, ignores attributes and namespaces. Adequate for the three values read. Low.
3. `host::imp::module` caches handles forever and never frees them; intended. Low.
4. Duplicate export names across modules resolve silently to the first in `all()` order. Low (by design, undocumented).

## How it could be improved
1. **[maintainability]** Build a `HashMap<(dll pattern, name)>` index once in `REGISTRY`, and warn at start-up if two modules export the same name for overlapping DLL patterns. Impact low, effort small.
2. **[stability]** Log at info level (once) which throttling opt-outs were applied, so a user report shows whether EcoQoS was active. Impact low, effort small.
3. **[low-end]** Consider `SetProcessInformation` memory priority / `ProcessPowerThrottling` checks for the GPU-submission threads specifically in `placement` rather than process-wide (see [[larp-hle - placement (CPU cores, thread affinity and priorities)]]). Impact unknown, effort medium.

## Related
- [[larp-loader - loading pipeline (prepare, map, bind, start)]]
- [[larp-hle - kernel, lifecycle, waits and module list]]
- [[larp-hle - settings (settings.ini and how values reach the game)]]
