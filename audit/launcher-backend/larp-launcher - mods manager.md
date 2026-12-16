---
crate: larp-launcher
files:
  - launcher/src-tauri/src/mods.rs (1235 lines)
lines: 1235
tags: [audit, audit/larp-launcher, topic/launcher, topic/mods]
aliases: [mods, mod manager, list_mods, toggle_mod, .asi, .dll mods, mods folder, extra mods folder, LARP_MODS_DIR, LARP_NO_MODS, disableNativeMods, ViceHook.dll, VISE, vise_core.dll, xinput1_4.dll proxy, vise.ini, plugins_dir, scripts_dir, luau scripts, .disabled, .off]
---
# Mods manager (native `.dll`/`.asi` mods and the VISE loader)

**In one paragraph:** The game runtime can load extra DLLs ("native mods", `.dll` or `.asi`) from up to two folders, and a separate community loader called **VISE** (installed beside `vodka.exe` as `vise_core.dll` plus an `xinput1_4.dll` "proxy" that the game loads) runs its own plugins (`.asi`) and Lua-like scripts (`.luau`). The launcher's Mods page lists these and switches them on and off **only by renaming files** (adding or removing a `.disabled`/`.off` suffix or moving into a `.disabled` subfolder). It never loads a mod itself, refuses linked folders, system folders and anything that looks like a runtime DLL, and never overwrites a file when renaming.

## At a glance
| | |
|---|---|
| Job | List mod folders, mods and VISE items; validate the extra folder; toggle by rename |
| Runs on | Tauri main thread (`list_mods`, `check_mods_dir`, `toggle_*`, `open_mods_folder` are synchronous) |
| Hot path? | No for the launcher; but mods themselves run inside the game and can cost frame time |
| Depends on | [[larp-launcher - config and settings.ini]] |
| Used by | `list_mods`, `check_mods_dir`, `toggle_mod`, `toggle_vise`, `toggle_vise_item`, `open_mods_folder` (`main.rs:568-610`); the runner passes `LARP_MODS_DIR` from `extra_dir` (`process/environment.rs:363`) |

## How it works

### Native mod folders (`native_folders`, `mods.rs:373-418`)
1. **Extra folder** (searched first by the core): `paths.modsDir` from Settings, or if empty the inherited `LARP_MODS_DIR` environment variable (`resolve_extra`, `extra_dir`, `mods.rs:285-297`). Validated every time (`validate_extra_dir`, `mods.rs:213-283`):
   - local drive path, every component a safe Windows name, no links/junctions (`check_dir`, `mods.rs:127-152`; `metadata`, `mods.rs:104-123`);
   - not inside `Windows`, `Program Files`, `ProgramData` or any runtime folder name (`d3d12`, `dlss`, `streamline`, `shader-replace`, `system32`, …, `mods.rs:173-190`);
   - not inside the data, cache, shader-replace or MFG-unlocker folders; not inside the game or runner folder (unless it *is* `<runner>/mods`);
   - contains no executables or runtime DLLs (`sdl3.dll`, `vise_core.dll`, `xinput1_4.dll`, `d3d12core.dll`, `nvngx_dlss*`, `sl.*`, `libxess*`, …, `mods.rs:192-209`).
2. **Default folder**: `<folder of vodka.exe>/mods` (may not exist yet). If it is the same as the extra folder, it is shown once.
3. `native_mods` (`mods.rs:420-453`) scans each folder for `.dll`/`.asi` (live) and `.dll.disabled`/`.off` (parked). A live name already seen in an earlier folder is **shadowed** (the core loads the first). If an active `ViceHook.dll` is present (and not shadowed), active `.asi` files in that folder are marked "via ViceHook" (it hosts them). Two copies of one logical name in a folder = **conflict** (cannot toggle).
4. `set_enabled` (`mods.rs:787-812`): rescan, find the exact file, refuse conflicts or stale state, rename `name` ↔ `name.disabled`.

### VISE (`mods.rs:455-662`, `814-853`)
- Present if `vise_core.dll` sits beside `vodka.exe` (`vise_root`, `mods.rs:556-561`).
- Proxy: exactly one of `xinput1_4.dll`, `.dll.off`, `.dll.disabled` must exist (`proxy`, `mods.rs:539-554`). It is **verified without running it** (`verify_proxy`, `mods.rs:476-537`): starts with `MZ`, contains the export name `vise_core_bootstrap` and the UTF-16 string `VISE_XINPUT_NO_BOOTSTRAP`, and matches any VISE manifest present (installer manifest must list it; manage/stage manifests must match its SHA-256). Read limit 16 MB. Unverifiable → shown but not toggleable.
- `vise.ini` (≤256 KB, UTF-8): `plugins_dir` (default `plugins`), `scripts_dir` (default `scripts`), `enable_luau_watch` (default true). Folders must be safe relative subfolders (`vise_config`, `relative_dir`, `mods.rs:569-628`).
- Toggle VISE: rename the proxy between `xinput1_4.dll` and `xinput1_4.dll.off`. Toggle an item: move between its folder and `<folder>/.disabled/` (parked `.off`/`.disabled` suffixes are also recognised).

### Safe rename (`rename_new`, `move_file`, `mods.rs:721-785`)
Windows `MoveFileExW` with flags 0 (no replace, no cross-volume copy); Linux `renameat2(RENAME_NOREPLACE)`. Before moving it rechecks both parents and that the target does not exist. Error: "Moving A to B. Close the game and refresh."

## File by file
- **`mods.rs`** — all of the above plus 13 tests (`mods.rs:855-1235`): the game exe as runner cannot create a mods folder; search order/shadowing/ViceHook routing; env fallback and de-duplication; extra folder re-validation; native round trip refusing stale paths and never overwriting; VISE custom folders and `.disabled`; collisions and unsafe ini values; proxy verification after listing; parked suffix recovery; manifest hash; reparse-point detection; symlinks never followed.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `ModList`, `ModFolder`, `ModEntry`, `Vise`, `ViseItem` | `mods.rs:17-71` | Data sent to the UI |
| `safe_name`, `check_dir`, `metadata` | `mods.rs:73-152` | Path safety |
| `validate_extra_dir`, `extra_dir` | `mods.rs:213`, `295` | Extra folder rules |
| `scan`, `native_folders`, `native_mods`, `list` | `mods.rs:322-683` | Listing |
| `verify_proxy`, `proxy`, `vise_config` | `mods.rs:476-628` | VISE checks |
| `set_enabled`, `set_vise_enabled`, `set_vise_item_enabled`, `open_target` | `mods.rs:703-853` | Changes |
| `rename_new` | `mods.rs:724`, `741` | No-overwrite rename |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `paths.modsDir` | empty | Extra mods folder | `mods.rs:286` |
| `LARP_MODS_DIR` | unset | Extra folder if Settings is empty | `mods.rs:296` |
| `LARP_NO_MODS` | unset | If `1`, UI shows "mods disabled" (`noMods`) | `mods.rs:681` |
| `launch.disableNativeMods` | false | Runner disables native mods | `process/environment.rs:361` |
| `SystemRoot`, `WINDIR`, `ProgramFiles*`, `ProgramData` | — | Forbidden extra-folder locations | `mods.rs:225-239` |
| `vise.ini`: `plugins_dir`, `scripts_dir`, `enable_luau_watch` | `plugins`, `scripts`, true | VISE folders | `mods.rs:592-628` |
| Read limits | proxy 16 MB, manifests 4 MB, ini 256 KB | Safety | `mods.rs:480`, `498`, `593` |

## Log messages
None in `launcher.log`. Warnings shown on the Mods page: "Extra mods folder: …", "Default mods folder: …", "VISE: …", "Choose a dedicated mods folder without runtime files or executables (name)", "Linked paths cannot be managed: …", "Cannot verify … as the VISE proxy. It was left untouched.", "VISE proxy differs from …", "Multiple xinput1_4 proxies are present. Resolve the conflict first.", "Mod state changed. Refresh and try again.", "Multiple copies of this mod exist in the same folder".

## Performance
- **Inside the game:** every enabled mod (especially script loaders like VISE with `enable_luau_watch`, which watches files) adds CPU work per frame or per event **(unsure of exact cost)**. On a 6-core GPU-limited PC the impact is usually small, but disabling unneeded mods is the safe choice when chasing stutter.
- **In the launcher:** `list_mods` runs on the main thread and, if VISE is installed, reads the proxy DLL (up to 16 MB) and searches it byte-by-byte twice with a sliding window (`mods.rs:487-489`), plus a SHA-256 if a manifest exists. That can take tens of milliseconds and briefly freeze the launcher window each refresh.

## Risks, bugs and oddities
1. **Main-thread I/O and hashing** in `list_mods` (see Performance). Medium (UI only).
2. **Any `.exe` in the extra folder rejects the whole folder** (`mods.rs:194`), even a harmless mod installer. Low.
3. **Only local drive paths** are accepted on Windows (`mods.rs:132-136`), so a mods folder on a network share or mapped via UNC is refused. Low.
4. The native disable suffix is always `.disabled`; `.off` is only recognised when re-enabling (`mods.rs:805-809`). Fine.

## How it could be improved
1. **[low-end]** Make `list_mods` async and cache proxy verification by file size + modified time. Impact low–medium, effort small.
2. **[stutter]** Show a hint "Mods can cause stutter; try Disable native mods when testing performance" next to the `disableNativeMods` switch. Impact low, effort small.
3. **[stability]** Allow non-runtime `.exe` files in the extra folder (or ignore them with a warning instead of rejecting the folder). Impact low, effort small.

## Related
- [[larp-launcher - app shell, locks and command table]]
- [[larp-launcher - config and settings.ini]]
- [[larp-launcher - process runner]]
- [[larp - native mod loader]]
