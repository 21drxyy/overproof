---
crate: larp (apps/larp)
files:
  - apps/larp/src/mods.rs (285 lines)
lines: 285
tags: [audit, audit/apps-larp, topic/mods, topic/ultrawide, topic/resolution]
aliases: [mods folder, asi loader, dll mods, ViceHook, LARP_MODS_DIR, LARP_NO_MODS, LARP_ULTRAWIDE, LARP_RESOLUTION, VI-Ultrawide, uw-options.ini, 3440x1440, 16:10, UltrawideTarget]
---
# Mods loader and ultrawide start

**In one paragraph:** Before the game starts, `vodka.exe` loads every `.dll` and `.asi` file in the `mods` folder beside it (and in `LARP_MODS_DIR` if set), the way PC mod loaders do. It also starts the built-in VI-Ultrawide patches when the launcher's Ultrawide toggle is on, or when the chosen resolution is one the game does not list itself (3440x1440 or a 16:10 size).

## At a glance
| | |
|---|---|
| Job | Load native mods; start ultrawide / unlisted-resolution patches |
| Runs on | Main thread, once, before `run::run` (`main.rs:356-359`) |
| Hot path? | No |
| Depends on | `larp-ultrawide` crate ([[larp-ultrawide - VI-Ultrawide]]), [[larp-game - settings]], [[larp-hle - settings]] |
| Used by | `main.rs:357-358`; `ultrawide_target()` is read by the back-buffer budget in [[apps-larp - hooks (game code patches placed before start)]] (`hooks.rs:422`) |

## How it works
### Mods (`mods.rs:68-134`, `202-238`)
1. `LARP_NO_MODS=1` turns it off (`mods.rs:205-208`).
2. Folders, in order: `LARP_MODS_DIR` (if non-empty), then `mods\` beside `vodka.exe` (`mod_dirs`, `mods.rs:123-134`).
3. Each folder's `.dll` and `.asi` files are sorted by name; a file name already loaded from an earlier folder is skipped (case-insensitive) (`load_folders`, `mods.rs:74-119`).
4. If a folder has a plugin host (`vicehook.dll`, `ASI_HOSTS`, `mods.rs:21`), its `.asi` files wait: if the host loaded, they are left to it (it loads them itself — loading them here too would run them twice, or fail with error 126); if the host failed, they are loaded here (`mods.rs:102-117`).
5. Each load is `LoadLibraryW`; the module stays loaded for the whole process (`mods.rs:37-53`). Results are logged and printed (`mods.rs:220-237`).

### Ultrawide (`mods.rs:136-200`)
- `start_ultrawide` runs if `LARP_ULTRAWIDE=1` or `LARP_RESOLUTION` names a size the game does not list (`unlisted_resolution`, `mods.rs:196-200`).
- It starts `larp_ultrawide::start_at(<exe dir>\ultrawide, game dir, custom size)` (`mods.rs:165-168`). With a custom unlisted size only the resolution, aspect and UI patches run and `uw-options.ini` is ignored (`mods.rs:152-158`, `182-184`).
- If patching started with a resolution, `ULTRAWIDE_TARGET` records the output size, UI size and whether it is "hosted" (`mods.rs:169-177`), and the settings are told any size is allowed (`any_size_patches`). The back-buffer budget then uses those sizes (`hooks.rs:574-611`).

## File by file
- **`apps/larp/src/mods.rs`** — `ModEvent`, `load_library`, `load_folders`, `mod_dirs`, `UltrawideTarget`, `ultrawide_target`, `start_ultrawide`, `unlisted_resolution`, `load_mods`. Tests (`mods.rs:240-285`): loads dlls and asis and skips duplicate names across folders; `.asi` files beside ViceHook are left to it unless it fails to load.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `load_mods` | `mods.rs:204` | Entry point for mods |
| `load_folders` | `mods.rs:74` | Ordering, dedupe, plugin host rule |
| `start_ultrawide` | `mods.rs:159` | Starts VI-Ultrawide patches |
| `UltrawideTarget`, `ultrawide_target` | `mods.rs:139`, `147` | Pending output/UI sizes for the back-buffer budget |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `LARP_NO_MODS` | off | `1` = load no mods | `mods.rs:205` |
| `LARP_MODS_DIR` | unset | Extra mods folder, searched first | `mods.rs:125` |
| `LARP_ULTRAWIDE` | off | `1` = start VI-Ultrawide with `ultrawide\uw-options.ini` | `mods.rs:160` |
| `LARP_RESOLUTION` | unset | An unlisted size (3440x1440, 16:10) starts only the resolution/aspect/UI patches | `mods.rs:197` |

## Log messages
| Message | Meaning |
|---|---|
| `mods: off (LARP_NO_MODS=1)` | Mods disabled |
| `mod loaded` / `Mod <name> loaded (<path>).` | Loaded |
| `mod failed to load` / `Mod <name> did not load (Windows error N): running without it.` | 126 = a DLL it needs is missing; 193 = not a 64-bit DLL |
| `mod left to its plugin host` | `.asi` left to ViceHook |
| `ultrawide on` (with res, patching, toggled, hosted) | Ultrawide started |
| `Resolution WxH requests the built-in VI-Ultrawide patches ...` | Unlisted resolution path |

## Performance
Start-up only. Mods themselves can cost anything; a mod that hooks per-frame code can cause stutter that is not Overproof's.

## Risks, bugs and oddities
1. Mods load before `wait_for_previous` (`main.rs:358` vs `run.rs:25`) and before the game is mapped; a mod expecting the game image at `DllMain` time will not find it. Confidence medium (by design, "as LarpCity's do", `main.rs:355`).
2. No allow-list or signature check: anything named `.dll` in `mods\` runs inside the process. Normal for mod loaders, but worth knowing. Confidence high.
3. Mods load from `current_exe()`'s folder, not the game folder (`mods.rs:128`). Confidence high.

## How it could be improved
1. **[stability]** Log each mod's load time and print a summary line ("3 mods loaded"), so a slow or crashing mod is easy to spot. Impact low, effort small.
2. **[stability]** A `mods\disabled\` convention or launcher checkboxes to turn single mods off without deleting them. Impact low, effort small.
3. **[low-end]** For 1080p owners nothing here applies; no performance change needed.

## Related
- [[apps-larp - how vodka.exe starts and runs the game]]
- [[apps-larp - hooks (game code patches placed before start)]] (capacities, back-buffer budget)
- [[larp-ultrawide - VI-Ultrawide]]
