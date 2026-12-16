---
crate: larp-ultrawide
files:
  - crates/larp-ultrawide/src/patches.rs (1536 lines)
lines: 1536
tags: [audit, audit/larp-ultrawide, topic/resolution, topic/ultrawide, topic/patches, topic/hud]
aliases: [ultrawide patches, memory_patcher, patch_list, resolution patches, aspect patch, FOV cave, HUD scale stubs, UI_SIZE, pause map fix, loading art ShowAll, render-target heap size, page pool, back-buffer pool, disable_upscaling patches, FSR4 revert, Gate, settle, uw patched the game in memory]
---
# VI-Ultrawide's in-memory game patches

**In one paragraph:** `patches.rs` is the heart of the ultrawide crate. A background thread scans the process for the game's executable image, checks it is build 1.0.2.1 (by PE timestamp and size), builds a list of byte edits for the options asked (resolution, aspect, UI layout at 4K proportions, pause map, FOV, native render, memory pools, lighting past 4,096 px), checks **every** expected byte first, and only then writes them all in one go. If any byte differs, it writes nothing for that group. Several patches are "code caves": small machine-code routines written into unused space at the end of the game's `.text` section or into freshly allocated memory near the image, with jumps into them.

## At a glance
| | |
|---|---|
| Job | Find the game image, build and verify the edit list, write it once |
| Runs on | Thread `ultrawide-patcher`, polling every 1 ms until patched or 30 minutes pass |
| Hot path? | The patcher: only during load. The installed HUD stubs run on **every** read of the UI size (66 sites) during play |
| Depends on | `options`, `tiles`, `sys`; `ReadProcessMemory`/`VirtualQuery`/`VirtualProtect`/`VirtualAlloc` |
| Used by | `lib.rs` (`start_at`, `settle`, `ui_size`) |

## How it works

### 1. Finding the game (`memory_patcher`, `crates/larp-ultrawide/src/patches.rs:1098-1185`)
Loop for up to 1,800 s: walk the address space with `VirtualQuery`; for each committed allocation base (not vodka.exe itself) whose first bytes read `MZ` (read with `ReadProcessMemory` so a page vanishing mid-read cannot crash, `peek`, `patches.rs:1033-1038`), read the PE id (TimeDateStamp, SizeOfImage) and skip images under 64 MiB. Accept it if `is_game_image` (known build, an `.xbld` section, or an export name ending `.exe`; rejects large driver DLLs like `nvgpucomp64.dll`, `patches.rs:934-959`) and `version_ok` (known build 0x6AF783D4/0xB06D000 = 1.0.2.1, or `ignore_gamever`) (`patches.rs:921`, `974-987`). Then allocate fresh executable memory within ±2 GB of the image for the HUD stubs (8 KiB) and, unless hosted, the page-pool array (1 MiB) (`alloc_near`, `near_addresses`: above first, then below, `patches.rs:778-795`). Build `memory_only` + `lighting` edits and `patch_list`; if all expected bytes match, claim the `Gate`, write everything with `VirtualProtect` RWX, finish the gate, log and return. Sleep 1 ms between scans.

### 2. The Gate (`patches.rs:1042-1096`)
Four states: OPEN, WRITING, IN, CLOSED. The patcher claims WRITING before its first write; VODKA's `settle()` waits while WRITING, returns true when IN, or closes the gate (CLOSED) if the patcher has not started, so no patch lands after VODKA already sized memory without it.

### 3. Every patch group (RVAs for 1.0.2.1)

**Resolution and aspect** (`resolution`, `patches.rs:216-355`), when a resolution is set:
| Edit | RVA | What |
|---|---|---|
| Mode preset table | 0x615C0C0 + 16*i | Every preset at least as big as the target, and the last one, becomes res_x x res_y |
| Pool assert | 0x247AF2B | `jbe` -> `jmp` (skip a pool-size assert) |
| Output size | 0x224352B (61 bytes) | `output_code`: write the asked size into the settings (+0x204/+0x208) and call the screen-size setter, so a stale saved size cannot fall back to 2560x1440; accepts a fork's already-patched bytes (`resolve_output`) |
| Render-target heap (not hosted) | Series X row 0x6186250+0x50+0x18, Series S row +0x18 | Grown with pixel count above 4K (stock 2199 MB X, 1277 MB S), capped below 4 GB (32-bit allocator); Series S raised to Series X's |
| Target allocator path (not hosted, big outputs) | 0x193E1E3 `jne`->`jmp`, 0x193E202 `je`->NOPs | Send every render target to direct title memory first, heap as fallback |
| Series S page pool (not hosted) | 0x1D488AC `mov eax,1290h` -> 2C60h | Series S gets Series X's page count |
| FSR4 on Series S | 0x7E9426 `cmovne` -> NOPs | Unless 1920x1080, take the game's own TAAU (FSR4 tables only exist for 1080p; otherwise divide-by-zero) |
| UI size on Series S | 0x1DE411F | Always use output size, not fixed 3840x2160 |
| Back-buffer block (not hosted) | 0x247AD45 (10 bytes) | `mov eax/ecx` sized for output + UI pair at 12 bytes/px (padded 128-px tiles), never shrinking a fork's larger values |
| UI projection cave | CAVE 0x5F40966, hook 0x4FA3227 | Replace the UI ortho constants 2/3840, -2/2160 with 2/w, -2/h (skipped on Series S UI plane) |
| Default viewport | 0x615A3EC | 3840x2160 floats -> w x h |
| Screen rect / UI pixel size | 0x58048D8, 0x1F77FC8, 0x1F77FD7 | Point to the output-size globals instead of the 4K ones |
| Narrowed UI window | 0x32BE289 `jbe`->`jmp` | Skip the centred 16:9 UI window past 16:9 |
| Series S UI plane target | 0x5EB2614, 0x5EB261B | `mov r9d/r8d` = UI size |
| Aspect table | 0x654FC80 (+0x14) | Add the new aspect in slot 5 if not present |
| Camera aspect stub | STUB 0x5F409EE + 5 calls (0x417AB11, 0x4193A69, 0x418AAC9, 0x41798AA, 0x4163225) | Camera aspect getter returns the nearest table entry (3D and cutscenes) |
| FOV aspect factor | 0x4163244 | Points at the same entry |

**FOV** (`fov`, `fov_cave`, `patches.rs:78-89`, `798-805`): hook 0x416324C jumps to CAVE2 (0x5F409D2) which multiplies by `fov_scale`.

**Native render** (`full_render_scale`, `patches.rs:809-814`): 0x28F1E78 `mov dword [rcx+90h], 2/3` -> 1.0. `detect_upscalers`/`disable_fsr_4k` (`patches.rs:831-873`): with `full`, revert a fork's forced FSR4 renderer (0x7E9421 `mov eax,7`->6, restore 0x7E9426 cmov) and its sizing at 0x28EF69A/0x28EF6A8/0x28EF6B2. `game` mode does nothing if `VICTORY_DLSS=1`.

**Memory-only patches** (`memory_only`, `patches.rs:437-489`), in the zero-filled tail of the last `.text` page or fresh memory:
- Page pool (not hosted, big outputs): rewrite 0x1D488AC block to a 64-bit `pages << 16` reserve with `pages = 0x2C60 * px / 4K px` sized for native render, and retarget the page array's four users (0x2473FA4, 0x247407C, 0x24740EF, 0x5EB2790) to the new 1 MiB array.
- Stretched canvases (`fit_cave`, FIT_CAVE 0x5F40A00, hook call at 0x12A5002): full-screen 3840x2160 "stretch" canvases ("LOAD SAVED GAME?") get their design width widened to the screen aspect.
- Loading art (`loading_art`, SHOWALL_CAVE 0x5F40A6E, hooks 0x13CC090 and 0x13CC16F) unless `loading_art = fill`: NoBorder movies shown as ShowAll and scissored to the 16:9 stage.
- Pause submenus (`menu_cave`, MENU_CAVE 0x5F40B00, hook SetViewport 0x13CBCA0): remembers the pause sidebar as "root"; a generic movie built while the sidebar lives is a submenu and its full-screen viewport gets a canvas of (w*k, h*k) at scale k. Identifies the sidebar by wrapper fields (0x10, 0x7B) at +0x70/+0x74, and may read a dead root from freed heap (`patches.rs:91-106`).
- HUD scale (`hud_stubs`, `patches.rs:565-642`): when `hud_k` (4K proportions / hud_scale, capped at 16384 px, or 1.01 for non-16:9 at native scale) applies, **all 66 instructions that read `UI_SIZE` (0x92D7924)** are hooked to return the size times k, so every UI movie is laid out for a larger screen and drawn back smaller. A per-thread slot list marks threads inside a hud/minimap update (`HUD_UPDATE` 0x590C90, hashes of "hud" and "minimap"); a switch byte allows modes 0/1/2 for debugging. Plus two HUD depth `jne` NOPs (0x31A7DC, 0x1EDBA18) so the HUD always gets its own depth buffer.
- Pause map (`pause_map`, `patches.rs:689-774`): hooks on the map camera window (0xACA563), overlay size (0x2A60E7D), map window (0x1833EA0), cursor x/y/draw (0x2324701, 0x2324714, 0x232474A) and five cursor reads, plus five in-place edits making the map renderer use its camera size (`MAP_CAM_SIZE`). Checks Series S (flag 0xA9438F4) and whether a fork detoured `frame_settings_mgr_apply` (0x1D70C40 first byte 0x41) to choose 3840x2160 vs scaled sizes.

**Lighting past 4,096 px** (`lighting`, `patches.rs:427-432`): only if render width > 4096: device-creation thunk 0x5F3FD80 jumps through slot 0x5F40FF0 to `tiles::create_device` (see [[larp-ultrawide - overview, options and window]]).

### 4. Pool sizing rules
`pool_px` (`patches.rs:198-203`): grow pools only when the render (output x 4/9, or x 9/4 of that when native) exceeds 3840x2160 pixels or the UI exceeds 6450x2700. `host_covers` (`patches.rs:210-212`): VODKA hosts when not native and pool_px <= 14.4 M pixels.

## File by file
- `crates/larp-ultrawide/src/patches.rs`: constants and helpers (`f32b`, `rel`, `hex`), caves (`ui_cave`, `fov_cave`, `menu_cave`, `output_code`, `fit_cave`, `showall_cave`), groups (`resolution`, `loading_art`, `lighting`, `memory_only`, `hud_stubs`, `pause_map`, `fov`, `full_render_scale`, `detect_upscalers`, `disable_fsr_4k`), `ui_scale`, `hud_k`, `ui_size`, `Asm` mini-assembler, `patch_list`, `differing`, version checks, `restore_exe`, `peek`, `Gate`, `memory_patcher`; tests in three modules (24 tests): gate states, version from header/config, memory found below a high image, HUD stubs reach the game from below, pool growth thresholds, hosting coverage, pause map hooks at native non-16:9, render scale only on known bytes, menu cave scale, lighting threshold, fit cave, loading art, HUD stub count (78 + 5 + 2) and size 5160x2160, non-game DLL rejection, fork render scale, FSR4 revert, output patch with fork bytes, fork-sized pool kept, padded ultrawide pool 202 MiB at 5440x1440, hosted leaves capacities to VODKA.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `memory_patcher` | `patches.rs:1098` | Find image, verify, write |
| `patch_list` | `patches.rs:881` | Collect option groups, verify bytes |
| `resolution` | `patches.rs:216` | Resolution, aspect, pools |
| `memory_only` | `patches.rs:437` | Caves in .text tail / fresh memory |
| `hud_stubs` | `patches.rs:565` | 66 UI-size read hooks |
| `hud_k` / `ui_scale` | `patches.rs:515/510` | UI scale factor |
| `host_covers` | `patches.rs:210` | Can VODKA own the pools? |
| `Gate` | `patches.rs:1042` | Patch-in-or-none handshake |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| VICTORY_DLSS | unset | `1` makes `disable_upscaling = game` do nothing | `patches.rs:835` |
| VICTORY_GAME_DIR | set by lib | Version message from MicrosoftGame.Config | `patches.rs:963` |
| VICTORY_CONFIG | unset | Path to victory.toml for `game_dir` (restore_exe) | `patches.rs:996` |
| Patcher timeout | 1,800 s | Stop looking for the game | `patches.rs:1107` |
| Poll interval | 1 ms | Between address-space scans | `patches.rs:1178` |
| HUD_MEM / PAGES_MEM | 8 KiB / 1 MiB | Fresh memory sizes | `patches.rs:502-504` |
| Lighting threshold | render width > 4096 | Shader rewriter on | `patches.rs:429` |

## Log messages
`uw: game version 1.0.2.1`; `uw: invalid game version ...; no ultrawide patches`; `uw: game version ... is not supported ...; ignore_gamever = true, patching anyway`; `uw: no memory near the game for the HUD scale` / `for the page pool`; `uw: game code differs at <offsets>; HUD scale, menu and page pool patches left out`; `uw: disable_upscaling = full: disabled active FSR_4K/upscaler patch in memory`; `uw: the host went on without the patches; none made`; `uw: patched the game in memory at 0x... (N patches)`; `uw: game image not found in memory; no ultrawide patches`; `uw: game code differs at ...; no ultrawide patches`; `uw: restored the original ... from its .bak-uw` / `cannot restore ...`. All stderr.

## Performance
- **Waiting loop**: every 1 ms it walks the entire user address space with `VirtualQuery` and `ReadProcessMemory` on each allocation base. Until the game maps, that is one thread busy scanning thousands of regions per millisecond.
- **Bug: it keeps looping after a mismatch**. If `patch_list` returns `Err` (bytes differ), the loop records `bad` and continues (`patches.rs:1152-1153`), rebuilding and re-verifying the whole list every millisecond for up to 30 minutes. On a 6-core CPU that steals most of a core during gameplay for nothing.
- During play, 66 UI-size reads go through a stub with `pushfq/popfq` and up to 8 thread-id compares; cheap compared to a frame.
- Growing pools costs VRAM/RAM; at 1080p nothing grows.

## Risks, bugs and oddities
1. **Spin on mismatch** (high confidence, `patches.rs:1148-1153`): see above. Also when `version_ok` is false the image is cached as not ok but the outer scan still runs every 1 ms for 30 minutes.
2. **Freed-heap read** in the menu cave (medium): the root wrapper may be dead; "the game's pools keep mapped" (`patches.rs:103-105`). Use-after-free by design.
3. **Sidebar identified by magic fields** (low): an update changes them and submenus just stay unscaled.
4. **RWX memory** allocated near the image (low): security tools may flag it.
5. **Single build** (high): `BUILDS` has one entry.

## How it could be improved
1. **Stop the patcher after a definite mismatch or wrong version** [stutter] [low-end]: impact medium (frees a core when it misfires), effort small. Return once the game image has been seen and judged, or back off to 100 ms.
2. **Back off the wait poll** from 1 ms to 10-50 ms [low-end]: impact low-medium, effort small; patches are still in long before the first frame.
3. **Log through `tracing`** [maintainability]: impact low, effort small.
4. **Replace the freed-heap root check** with a hook on the sidebar's destruction [stability]: impact low, effort medium.

## Related
- [[larp-ultrawide - overview, options and window]]
- [[larp-game - settings (every player setting)]] (`ui_plane` mirrors `hud_k`)
- [[larp-game - hooks (per-build hook table)]] (Capacities: the same heap, pool and back-buffer sites VODKA patches when hosted)
