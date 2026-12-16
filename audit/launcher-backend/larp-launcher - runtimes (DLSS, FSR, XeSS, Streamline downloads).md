---
crate: larp-launcher
files:
  - launcher/src-tauri/src/runtimes.rs (902 lines)
  - launcher/src-tauri/src/runtimes/tests_contract.rs (252 lines)
lines: 1154
tags: [audit, audit/larp-launcher, topic/runtimes, topic/downloads, topic/launcher, topic/upscaling]
aliases: [Components, runtime downloads, install runtimes, Agility SDK download, D3D12Core.dll, SDL3.dll, nvngx_dlss.dll, nvngx_dlssd.dll, DLSS Ray Reconstruction download, nvngx_latewarp.dll, Reflex 2 Frame Warp, DLSS 5 Neural Rendering, nvngx_dlssnr.dll, openNR, dlss-nr-compat, DLSS INT8 Accelerator, dlssg_sm86, FidelityFX FSR download, XeSS download, libxess.dll, Streamline download, sl.interposer.dll, MFG-Unlocker download, MFGUnlocker.dll, runtime-progress event, SHA-256 pin, import runtime file, open runtime folder, PACKAGES]
---
# Runtimes: downloading and verifying DLSS, FSR, XeSS, Streamline and friends

**In one paragraph:** VODKA needs several third-party DLLs that it does not ship itself: Microsoft's Direct3D 12 runtime (Agility SDK), SDL3 (windows and controllers), NVIDIA DLSS (upscaling), DLSS Ray Reconstruction (denoising), Reflex 2 Frame Warp, NVIDIA Streamline (DLSS frame generation and Reflex), AMD FidelityFX (FSR), Intel XeSS, an INT8 accelerator for DLSS on older RTX cards, the MFG-Unlocker (frame generation on RTX 20/30/40), and experimental "DLSS 5 Neural Rendering". This module is the catalog of those downloads: where each comes from, which files it installs, the SHA-256 checksum (a fingerprint that proves a file is byte-for-byte the expected one) of every file, and safe download/extract/install code. Nothing unverified is ever installed.

## At a glance
| | |
|---|---|
| Job | List, download, verify and install runtime packages; import them from local files |
| Runs on | On demand from the Components UI (IPC in `lib.rs`), blocking HTTP on a background thread |
| Hot path? | No |
| Depends on | `reqwest` (blocking HTTPS), `zip`, `sha2`, `tempfile`, [[larp-launcher - platform layer (Windows)]] (`runtime_allowed`, `validate_runtime`, `open`) |
| Used by | Components UI; the files it installs are found at launch by [[larp-launcher - launch (game command line and environment)]] |

## How it works

### 1. Status of each package (`status`, `runtimes.rs:458-490`)
Each member file in `<runtime folder>\<package folder>` is checked: missing → **Missing**; present but hash differs or unreadable → **Installed** (shown "unverified"); all match → **Verified**. Missing beats mismatched (`tests_contract.rs:158-195`). `list` returns this for every package allowed on the platform (Agility is Windows-only) (`runtimes.rs:492-512`).

### 2. Install
`install(app, root, id)` (`runtimes.rs:769-796`):
- HTTP client: HTTPS only, 15 s connect timeout, 900 s total timeout, user agent `LARP Launcher/0.1`.
- One package (`id`): installed if not Verified (so an explicit install also repairs mismatched files).
- No id ("install all"): every **non-Neural-Rendering** package that is **Missing** is installed; mismatched ones are left alone (`State::needs_bulk_install`, `runtimes.rs:384-392`); errors are collected and reported together.
`install_one` (`runtimes.rs:716-761`):
- **Archive source**: download the whole archive into a temp file in the target folder (size limit 512 MiB, or 745,405,590 bytes for NR), verify the archive's own SHA-256 if it is pinned, open it as ZIP, and for each member copy it out (size limit 192 MiB, or 276,162,560 bytes for the NR DLL) and verify its SHA-256 (`extract`, `runtimes.rs:608-632`).
- **Files source**: download only the missing/mismatched members one by one from `base/<file name>` and verify each.
- Everything is staged in temp files in the destination folder, `fsync`ed, then moved into place with `persist` (an atomic rename) only after **all** members verified (`commit`, `runtimes.rs:634-644`). A bad file never replaces a good one (`runtimes.rs:888-901`).
- Progress events `runtime-progress {id, message, bytes, total}` are sent at most every 100 ms (`runtimes.rs:423-441`, `580-583`).
- Network errors are reduced to a stable reason ("HTTP error N.", "Connection timed out.", "Certificate verification failed.", "DNS lookup failed.", "Connection failed.", "Network request failed.") without URLs (issue #819, `runtimes.rs:514-543`).

### 3. Import from local files (`import`, `runtimes.rs:798-833`)
You can pick files you already have. Each file is hashed; if it equals a member's hash it is staged as that member; otherwise, for archive packages, it is treated as the archive and extracted with full verification; otherwise "SHA-256 mismatch: X does not match a file for <package>".

### 4. Neural Rendering safety (`prepare_dir`, `runtimes.rs:678-714`)
The two NR packages install into `dlss` and `dlss-nr-compat`. On Windows the folder is opened with a handle that blocks renaming it, refuses reparse points (links/junctions), and refuses if the two folders are the same directory, so the **unsigned** compat DLL can never land on the folder NVIDIA's NGX loads signed DLLs from (comment `runtimes.rs:173-174`).

### 5. Open folder (`open_runtime_folder`, `runtimes.rs:668-676`)
Accepts only a package id from the UI, recomputes the folder, and refuses one that resolves outside the installation (`component_dir`, `runtimes.rs:655-666`).

## The download catalog
All member files have a pinned SHA-256 in `runtimes.rs`. "Archive pin" = the whole download's SHA-256 is also checked before extracting. Install folder is relative to the folder containing `vodka.exe`.

| id | Title / version | Source URL | Folder | Files installed (from archive path) | Archive pin | Licence file installed |
|---|---|---|---|---|---|---|
| `agility` (Windows only) | Direct3D 12 Agility SDK 1.620.2 | `https://api.nuget.org/v3-flatcontainer/microsoft.direct3d.d3d12/1.620.2/microsoft.direct3d.d3d12.1.620.2.nupkg` | `D3D12` | `D3D12Core.dll` (`build/native/bin/x64/D3D12Core.dll`) | **none** (members pinned) | `LICENSE.txt` |
| `sdl` | SDL3 3.4.20 | `https://github.com/libsdl-org/SDL/releases/download/release-3.4.20/SDL3-3.4.20-win32-x64.zip` | runtime root | `SDL3.dll` | **none** (members pinned) | `LICENSE.txt` → `sdl3-license.txt` |
| `dlss` | NVIDIA DLSS 310.9.16 | `https://github.com/NVIDIA/DLSS/raw/9981c6350dc58c0ce21f024fd65e31e851c31689/lib/Windows_x86_64/rel/nvngx_dlss.dll` | `dlss` | `nvngx_dlss.dll` | n/a (single files) | none |
| `dlss-rr` | DLSS Ray Reconstruction 310.9.16 | same base + `/nvngx_dlssd.dll` | `dlss` | `nvngx_dlssd.dll` | n/a | none |
| `dlss-latewarp` | NVIDIA Reflex 2 Frame Warp 310.7 | `https://github.com/skuza-oss/vodka-runtimes/releases/download/latewarp-310.7/nvngx_latewarp.dll` | `dlss` | `nvngx_latewarp.dll` | n/a | none |
| `dlss-nr` (Windows, explicit only) | DLSS 5 Neural Rendering 310.9.16 (RTX 50, NVIDIA-signed), "Experimental" | `https://github.com/ShyVortex/dlss-unlocked/releases/download/NR-v0.10.11/dlss-unlocked-standalone-NR-v0.10.11.zip` | `dlss` | `nvngx_dlssnr.dll` (`OptiScaler/streamline/nvngx_dlssnr.dll`) | yes `ccdaeed7...88e4` | none |
| `dlss-nr-compat` (Windows, explicit only) | DLSS 5 Neural Rendering 310.9.16 (RTX 20/30/40, unsigned openNR) | same archive | `dlss-nr-compat` | `nvngx_dlssnr.dll` (root of archive) | yes | none |
| `dlss-int8` | DLSS INT8 Accelerator 0.4.3-bugfix2 ("Speeds up DLSS on RTX 20 and 30 series cards") | `https://github.com/sdli1995/dlssg_for_sm86/releases/download/0.4.3-bugfix2/dlssg-release-0.4.3-bugfix2-x64.zip` | `dlss-int8` | `version.dll` renamed to `dlssg_sm86.dll` (so Windows does not auto-load it), plus `dlssg_sm86/backend/sm86_backend.dll`, `kernels/fg_kernels.dll`, `runtime/nvngx_dlssg.dll`, `sr/nvngx_dlss.dll`, `sr/sr_kernels.dll`, `rr/nvngx_dlssd.dll`, `rr/rr_kernels.dll` | yes `032735c0...0860` | `THIRD_PARTY_NOTICES.txt` |
| `fsr` | AMD FidelityFX 2.4.0 | `https://github.com/GPUOpen-LibrariesAndSDKs/FidelityFX-SDK/raw/7539ae8b6568ad29ed78a753404351daf3b5cca7/Kits/FidelityFX/signedbin/<file>` | `fsr` | `amd_fidelityfx_loader_dx12.dll`, `amd_fidelityfx_upscaler_dx12.dll`, `amd_fidelityfx_framegeneration_dx12.dll` | n/a | none |
| `xess` | Intel XeSS 3.0.2 | `https://github.com/intel/xess/releases/download/v3.0.2/XeSS_SDK_3.0.2.zip` | `xess` | `libxess.dll`, `libxess_fg.dll`, `libxell.dll` (from `bin/`) | yes `88b8a373...1990` | `LICENSE.txt` |
| `streamline` | NVIDIA Streamline 2.14.16 | `https://github.com/NVIDIA-RTX/Streamline/releases/download/v2.14.16/streamline-sdk-v2.14.16.zip` | `streamline` | `sl.interposer.dll`, `sl.common.dll`, `sl.dlss_g.dll`, `sl.reflex.dll`, `sl.pcl.dll`, `nvngx_dlssg.dll` (from `bin/x64/`) | yes `32041e51...956b` | **none** |
| `mfg` | Universal MFG-Unlocker 1.7.3 | `https://github.com/dashdogy/MFG-Unlocker/releases/download/v1.7.3/MFGUnlocker-v1.7.3.zip` | `mfg` | `MFGUnlocker.dll` | yes `004a2274...1222` | none |

Checksum handling in short: every installed file is SHA-256 pinned (`Member.sha256`), compared case-insensitively (`runtimes.rs:450-456`); archives with `pin: Some` are also verified whole before extraction; Agility and SDL archives are not pinned but their members are. Licence handling: licence files are simply extra pinned members that get installed next to the DLLs (Agility, SDL, XeSS, INT8). This code shows **no licence acceptance step** and installs no licence for DLSS, Streamline, FSR, Frame Warp, MFG-Unlocker or NR **(any consent UI lives in the frontend; unsure)**.

## File by file
- **`runtimes.rs`** – size limits, `NR_ARCHIVE`, `Member`, `Source` (`Archive {url, pin}` / `Files {base}`), `Package`, the `PACKAGES` catalog, `State`/`Status`/`verification`, `Progress`, `hash`, `verify`, `status`, `list`, `transfer_problem`, `download`, `stage`, `extract`, `commit`, `lookup`, `component_dir`, `open_runtime_folder`, `prepare_dir`, `install_one`, `bulk_packages`, `install`, `import`, and tests (network error text, SDL licence name, nested folders, invalid file never replaces).
- **`runtimes/tests_contract.rs`** – the Windows catalog order/folders/policies, exact id lookup, NR explicit-only with distinct pins and size limits and folder guards, NR shared-directory refusal, an optional offline NR extraction test (`VODKA_TEST_NR_ARCHIVE`), missing-vs-mismatched, explicit-vs-bulk repair, progress JSON, Linux catalog without Agility, and folder-open containment.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `PACKAGES` | `runtimes.rs:86` | the catalog |
| `status` / `list` | `runtimes.rs:458` / `492` | Verified / Installed / Missing |
| `install` / `install_one` | `runtimes.rs:769` / `716` | download, verify, commit |
| `import` | `runtimes.rs:798` | install from local files |
| `extract` / `stage` / `commit` | `runtimes.rs:608` / `590` / `634` | archive-pin check, member verify, atomic move |
| `prepare_dir` | `runtimes.rs:680` | NR folder guards |
| `open_runtime_folder` | `runtimes.rs:669` | IPC: open a package folder |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `MAX_DOWNLOAD` | 512 MiB | per-download cap | `runtimes.rs:16` |
| `MAX_MEMBER` | 192 MiB | per-file cap | `runtimes.rs:17` |
| `NR_ARCHIVE_SIZE` / `NR_MAX_MEMBER` | 745,405,590 / 276,162,560 bytes | NR caps | `runtimes.rs:20-21` |
| connect / total timeout | 15 s / 900 s | HTTP client | `runtimes.rs:773-774` |
| progress interval | 100 ms | UI events | `runtimes.rs:580` |
| `VODKA_TEST_NR_ARCHIVE` | unset | test only | `tests_contract.rs:143` |

## Log messages
Shown in the Components UI (errors bubble up through `crate::reply`):
- `Could not download <title>. <reason>` with the reasons listed above.
- `<name> exceeds the download size limit`, `<file> exceeds the file size limit`, `File exceeds the download limit`.
- `SHA-256 mismatch for <file>. Expected <hash>, received <hash>`.
- `Finding <path> in the runtime archive`, `Opening the runtime archive`, `Installing <path>`.
- `Cannot install Neural Rendering into a linked directory`, `Neural Rendering requires separate runtime directories`.
- `Component folder is outside the installation`, `Unknown runtime package`, `Choose at least one runtime file`, `<file> is not a verified file or archive for <title>`.
- Progress texts: `Downloading official archive`, `Downloading…`, `Verifying archive files`, `Installing verified files`, `Verifying <file>`.

## Performance
- No in-game cost. Downloads stream to disk with a 128 KiB buffer; whole-archive hashing reads the file once more. Status checks hash every installed file each time the list is shown (all DLLs, tens to hundreds of MB; the NR DLL alone is up to ~276 MB), which can take a second or more on the owner's SATA SSD **(unsure, not measured)**.
- What matters for the owner's frame rate is **which of these are used**: `dlss-rr` (Ray Reconstruction, ~11-17 ms per frame measured on the RTX 2070), `streamline` + `mfg` (frame generation, which smeared at 15-25 fps), and `dlss-int8` (claims to speed DLSS up on RTX 20/30; its folder name targets sm86 = RTX 30, so the gain on an RTX 2070 (sm75) is **unsure**). Neural Rendering is far too heavy for an RTX 2070.

## Risks, bugs and oddities
1. **Third-party binaries.** MFG-Unlocker (dashdogy), INT8 accelerator (sdli1995), DLSS NR archive (ShyVortex), and Frame Warp (skuza-oss) come from individual GitHub accounts. The hash pin stops tampering after release, but not a malicious original. Confidence high (trust issue, not a bug).
2. **Agility and SDL archives not pinned** (`runtimes.rs:94`, `116`); members are pinned so the installed result is still safe; only a corrupted/huge archive wastes bandwidth. Low.
3. **No licence files for NVIDIA/AMD redistributables** installed alongside (Streamline, DLSS, FSR) – a distribution-compliance question for the fork **(unsure what those licences require)**. Medium.
4. **Status hashes every file every time** (`runtimes.rs:466-469`). Low, but noticeable with NR installed.
5. Bulk install never repairs a mismatched file (by design); a user with an old DLSS DLL keeps it until they click that package. Intended. Low.

## How it could be improved
1. **Low-end recommendations in Components** **[low-end] [visual]** – on RTX 20-series, label `dlss-rr` "costly on RTX 20 (10-17 ms)", hide NR, and default `mfg` off. Impact medium, effort small.
2. **Measure and document `dlss-int8` on Turing** (RTX 2070) and only recommend it where it helps **[low-end]**. Impact potentially medium (if it reduces DLSS/RR cost), effort small.
3. **Cache verification by size + modification time** so the list does not re-hash hundreds of MB each time **[maintainability]**. Impact low, effort small.
4. **Pin the Agility and SDL archives** too **[stability]**. Impact low, effort small.
5. **Install licence/notice files for every package** (DLSS, Streamline, FSR) **[maintainability]**. Impact low, effort small.

## Related
- [[larp-launcher - launch (game command line and environment)]] (how these folders become `LARP_DLSS_PATH` etc.)
- [[larp-launcher - platform layer (Windows)]]
- [[larp-launcher - PC setup checks and fixes (System tab)]]
