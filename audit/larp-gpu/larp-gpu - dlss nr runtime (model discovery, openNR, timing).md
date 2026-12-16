---
crate: larp-gpu
files:
  - crates/larp-gpu/src/dlss/nr/runtime.rs (1076 lines)
  - crates/larp-gpu/src/dlss/nr/runtime/caller.rs (293 lines)
  - crates/larp-gpu/src/dlss/nr/runtime/digest.rs (114 lines)
  - crates/larp-gpu/src/dlss/nr/runtime/direct.rs (151 lines)
  - crates/larp-gpu/src/dlss/nr/timing.rs (93 lines)
lines: 1727
tags: [audit, audit/larp-gpu, topic/dlss, topic/neural-rendering, topic/security, topic/dll-loading]
aliases: [openNR, dlss-nr-compat, nvngx_dlssnr.dll, signed NGX, Authenticode, SHA-256 pin, Get Runtimes, driver 610.88, NvAPI driver version, GetModuleFileName alias, IAT patch, NR GPU timing, RTX 20 eligibility]
---
# DLSS 5 neural rendering: runtime discovery, openNR backend and GPU timing

**In one paragraph:** before neural rendering ([[larp-gpu - dlss nr (DLSS 5 neural rendering)]]) can run, this code decides **which** model DLL may be used and proves it is genuine. RTX 50 cards (and RTX PRO Blackwell) must use NVIDIA's signed `nvngx_dlssnr.dll` through NGX. RTX 20/30/40 (and older workstation cards) may instead use a community "openNR" build, but only the exact file pinned by SHA-256, loaded from the program's `dlss-nr-compat` folder, called directly (not via NGX). Every folder NGX searches is checked for local, non-redirected paths and every copy of the DLL there must carry NVIDIA's signature. `timing.rs` adds optional GPU timestamps.

## At a glance
| | |
|---|---|
| Job | Choose and verify the NR backend; own its session and features; time evaluations |
| Runs on | `check` once on the first NR present (`OnceLock`); `Backend::open`/`Feature::*` from `nr::evaluate` under the NGX lock |
| Hot path? | No (once), except `Feature::evaluate` per frame and the timer every 300th frame |
| Depends on | [[larp-gpu - dlss (upscaler switch, DLSS Super Resolution)]] (NGX table and lock), [[larp-gpu - streamline]] (`verify_signed_by`), [[larp-gpu - reflex]] (NvAPI query interface), [[larp-gpu - host (core state, copy queue and object lifetimes)]] (`nr_adapter`, `on_wine`) |
| Used by | [[larp-gpu - dlss nr (DLSS 5 neural rendering)]] |

## How it works

### Card eligibility (`card`, `runtime.rs:85-109`; `workstation_card`, `:39-83`)
NVIDIA vendor, not under Wine. GeForce RTX 2xxx/3xxx/4xxx (with Ti/D suffixes) → **Legacy**; RTX 50xx → **Blackwell**. Workstation names matched exactly (A-series and Ada → Legacy; RTX PRO Blackwell → Blackwell). The owner's "GeForce RTX 2070" → Legacy. Kept in sync with the launcher's `neuralRenderingGpu` (`runtime.rs:37-38`).

### Folder safety (`runtime.rs:111-306`)
- `local` (`:123-158`): drive-letter paths only, no `..`, the drive must map directly to a `\Device\…` (no SUBST) and be removable, fixed or RAM.
- `local_copy` (`:261-285`) opens every ancestor folder from the root down with reparse-point opening and a read-only share mode, rejecting links/junctions (`check_component`, `:167-177`), then opens the DLL and confirms its final path is the same location. The handles stay open (pinned) for the run so files cannot be swapped.
- `verify_copy` (`:287-296`) checks the Authenticode signer is "NVIDIA Corporation" and re-confirms the file ID did not change (`recheck`, `:298-306`).
- `signed_copies` (`:451-467`) checks the program folder, `LARP_DLSS_PATH` model folder and extra folders, i.e. everywhere NGX searches; any invalid copy stops both routes.

### Driver and capability (`runtime.rs:327-387`)
`driver_version` uses NvAPI `NvAPI_SYS_GetDriverAndBranchVersion` (`:330-344`). Minimum **610.88** (`MIN_DRIVER`, `:29`); forcing direct mode on older drivers "can hang the GPU" (`:328-329`). NGX capability map: `DLSSNR.Available`, `NeedsUpdatedDriver`, `FeatureInitResult` (`Parameters::probe`, `:422-432`). `select` (`:365-387`): too-old driver → "Update the NVIDIA driver to 610.88 or newer"; signed copy and NGX says available → **SignedNgx**; else Legacy card with a known driver version → **OpenNrDirect**; else Blackwell without a signed copy → "Install DLSS 5 NR via Get Runtimes".

### openNR compatibility (`compatibility`, `runtime.rs:313-325`; `digest.rs`; `direct.rs`; `caller.rs`)
- File: `<program>\dlss-nr-compat\nvngx_dlssnr.dll`, pinned, hashed with Windows CNG SHA-256 from the open handle in 256 KiB chunks (`digest.rs:38-80`); only `CDFA6C1E…F3ED` (openNR 310.9.16.0) is allowed (`digest.rs:8-12`).
- `direct::Session::open` (`direct.rs:50-150`): re-probes capability, re-checks the pinned file, loads it with `LoadLibraryExW(…, LOAD_LIBRARY_SEARCH_SYSTEM32)` so only System32 dependencies resolve, confirms the loaded path, gets `NVSDK_NGX_D3D12_Init_Ext`, `CreateFeature`, `EvaluateFeature`, `ReleaseFeature`, `Shutdown1`, patches its imports, and calls `Init_Ext` with app id `0x24480451` and the temp folder.
- `caller.rs`: openNR asks Windows for the host program's file name; this module patches **only that DLL's** import table entries for `GetModuleFileNameW/A` (`Imports::install`, `caller.rs:154-235`) so that, **only on the calling thread and only during a direct call** (`scoped`, `:21-31`), asking about the main executable returns `nvngx.dll` (`alias`, `:37-58`). Writes use compare-exchange and restore page protection; if protection cannot be restored after a retry the process aborts rather than continue with a writable import table (`Slot::swap_with`, `:102-133`). Imports are restored before the DLL is freed (`Imports::drop`, `:139-150`; field drop order in `direct.rs:27-35`).

### Backend and feature ownership (`runtime.rs:522-643`)
`Backend::SignedNgx` uses NGX's own create/evaluate/release; `OpenNrDirect` uses the DLL's and keeps the `Session` alive. `Feature` holds its parameter map, an `Arc` of its backend and the handle, so a feature is always released through the backend that made it, even when old and new features overlap during a resize; the session shuts down only after the last feature is retired (`runtime.rs:562-643`, test `:649-734`). All calls take the global NGX lock.

### GPU timing (`timing.rs`)
Only when debug logging is enabled (`timing.rs:18`): a 4-entry timestamp query heap and a 32-byte readback buffer. Every 300th evaluation while idle (`nr.rs:1308-1311`), four timestamps bracket the proxy pass, the model and the resolve; when the fence passes, logs `gpu_eval_us` (model only) and `gpu_pass_us` (all) as "DLSS neural rendering: GPU timing" (`timing.rs:64-92`).

## File by file
- **`runtime.rs`**: card eligibility, path pinning and signature checks, driver gate, route selection, parameter-map ownership, backend and feature types. Tests: features release through their creator before shutdown; reparse/type checks; only native RTX names qualify (long negative list); workstation names map to the right architecture; signed discovery checks every NGX folder; signed NGX wins and compatibility only for Legacy cards; old drivers never reach either backend; missing/tampered compat DLL gives F10 guidance; non-local folders rejected; redirected paths rejected; ordinary local file pinned but still needs a signature; unsigned executable rejected.
- **`runtime/caller.rs`**: thread-scoped `GetModuleFileName` alias and IAT patching. Tests: failed restore retries original protection; alias is thread- and module-local, nests, and truncates correctly.
- **`runtime/digest.rs`**: streaming SHA-256 and the allow-list. Test: only the 310.9.16 hash passes; known vectors for "abc" and a million "a".
- **`runtime/direct.rs`**: the openNR session (load, init, shutdown). No tests.
- **`timing.rs`**: sparse GPU timestamps for NR. No tests.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `card` | `runtime.rs:85` | Legacy / Blackwell / ineligible |
| `local`, `local_copy`, `verify_copy` | `runtime.rs:123`, `:261`, `:287` | Path pinning and signature |
| `select` | `runtime.rs:365` | Route choice |
| `discover`, `check` | `runtime.rs:469`, `:518` | One-time selection |
| `Backend::open` | `runtime.rs:545` | Session for the route |
| `Feature::prepare/create/evaluate` | `runtime.rs:571-626` | NGX feature 18 lifecycle |
| `sha256`, `allowed` | `digest.rs:38`, `:10` | Hash pin |
| `Session::open` | `direct.rs:50` | Load and init openNR |
| `Imports::install`, `scoped` | `caller.rs:154`, `:21` | Module-name alias |
| `Timer` | `timing.rs:9` | GPU timestamps |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| (none of its own) | | Driven by settings `neural_rendering`; folders come from NGX's (`LARP_DLSS_PATH`, `LARP_LATEWARP_PATH`, `LARP_STREAMLINE_DIR`) | `runtime.rs:484-489` |
| `MIN_DRIVER` | 61088 | Driver gate | `runtime.rs:29` |
| Allowed openNR hash | 310.9.16.0 | Only build accepted | `digest.rs:8` |
| `APP_ID` | 0x24480451 | openNR init id | `direct.rs:17` |
| Debug log level | off | Enables `Timer` | `timing.rs:18` |

## Log messages
- "DLSS neural rendering: selected runtime" (info, route and driver).
- "DLSS neural rendering: feature release failed" (warn); "openNR shutdown failed" (warn); "openNR load failed" (warn); "openNR import rollback error" (warn).
- "DLSS neural rendering: Cannot restore openNR import page protection after retry" (error, then abort).
- "DLSS neural rendering: GPU timing" (debug, `gpu_eval_us`, `gpu_pass_us`).
- F10 reasons (via `nr::give_up`): "Invalid NVIDIA signature on nvngx_dlssnr.dll", "Install DLSS 5 NR via Get Runtimes", "The NVIDIA NGX core is unavailable", "Use absolute local NGX model folders without redirects", "Cannot verify all local copies of nvngx_dlssnr.dll", "Invalid openNR DLL. Reinstall via Get Runtimes", "Update the NVIDIA driver to 610.88 or newer", "Requires an eligible NVIDIA RTX GPU on native Windows", "Cannot verify NVIDIA driver version for openNR", "NGX did not offer DLSS 5. Check driver and runtime", "Cannot load openNR. Check Get Runtimes", "openNR init failed (0x…). Check driver", "Cannot verify openNR caller imports".

## Performance
One-time costs on first enable: directory walks, Authenticode verification, hashing the DLL (tens of MB, streamed; a noticeable one-off pause on a SATA SSD is possible, unsure) and loading the model. Per frame: only the evaluate call. Timer: one 4-query heap and a 32-byte readback, every 300th frame, debug builds/levels only.

## Risks, bugs and oddities
1. **Patching another DLL's import table** (`caller.rs`) is delicate; it is scoped tightly and aborts on unsafe states. Medium complexity risk, high care in code.
2. **Selection is cached for the run** (`runtime.rs:511-515`): installing runtimes while the game runs needs a restart. Low.
3. **Legacy cards get openNR** even though their speed may make it impractical (RTX 2070). Not a bug; a usability gap.
4. `driver_version` depends on Reflex's NvAPI interface; if NvAPI is unavailable, Legacy cards are refused ("Cannot verify NVIDIA driver version for openNR"). Low.

## How it could be improved
1. **[low-end]** Add a performance gate or warning for Turing cards (no FP8, unsure of NR's precision needs) before enabling. Impact medium, effort small.
2. **[stutter]** Run discovery and hashing on a background thread when the setting is first enabled, instead of inside the present. Impact low-medium (one-off hitch), effort medium.
3. **[maintainability]** Share the path-pinning helpers with the FSR loader (`ffx.rs`) and other DLL loads. Impact low, effort medium.

## Related
- [[larp-gpu - dlss nr (DLSS 5 neural rendering)]]
- [[larp-gpu - dlss (upscaler switch, DLSS Super Resolution)]]
- [[larp-gpu - streamline]]
- [[larp-gpu - reflex]]
