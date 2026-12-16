---
crate: larp-ultrawide
files:
  - crates/larp-ultrawide/Cargo.toml (14 lines)
  - crates/larp-ultrawide/CREDITS.txt (10 lines)
  - crates/larp-ultrawide/UPSTREAM-CHANGELOG.md (119 lines)
  - crates/larp-ultrawide/src/lib.rs (164 lines)
  - crates/larp-ultrawide/src/options.rs (357 lines)
  - crates/larp-ultrawide/src/sys.rs (55 lines)
  - crates/larp-ultrawide/src/window.rs (77 lines)
  - crates/larp-ultrawide/src/tiles.rs (436 lines)
lines: 1232
tags: [audit, audit/larp-ultrawide, topic/resolution, topic/ultrawide, topic/window]
aliases: [ultrawide, VI-Ultrawide, uw-options.ini, LARP_ULTRAWIDE, auto_res, res_x, res_y, hud_scale, fov_scale, borderless_fullscreen, scale_to_fit, stretch_to_fit, loading_art, disable_upscaling, disable_fsr, ignore_gamever, VICTORY_RENDER_SCALE, VICTORY_GAME_DIR, lighting past 4096 px, tile list shader patch, borderless watcher]
---
# Ultrawide and any-resolution support (VI-Ultrawide built in)

**In one paragraph:** `larp-ultrawide` is outcome's VI-Ultrawide v0.1.9 mod, vendored into VODKA (commit 2368fc4, plus outcome's pause-map fix b97f616 and VODKA changes) (`crates/larp-ultrawide/src/lib.rs:1-10`, `CREDITS.txt:4-8`). It lets the game run at resolutions it does not list (21:9, 32:9, 16:10, 4:3, up to 7680x4320), with the right camera aspect, a correctly sized HUD and menus, an optional FOV multiplier, native-resolution rendering, a borderless window, and a shader fix for lighting past 4,096 pixels. It runs when the launcher's Ultrawide toggle sets `LARP_ULTRAWIDE=1`, or automatically (ignoring its ini) when the Resolution setting picks a size the game does not list (3440x1440 or a 16:10 size; see [[larp-game - settings (every player setting)]]). The game patches themselves are in [[larp-ultrawide - patches (in-memory game patches)]]. On the owner's 1920x1080 16:9 monitor with Resolution 1920x1080 and the toggle off, **none of this runs**.

## At a glance
| | |
|---|---|
| Job | Read `uw-options.ini`, start the in-memory patcher thread, the borderless window watcher, and the compute-shader rewriter for very wide lighting |
| Runs on | Thread `ultrawide-patcher` (polls until the game image is mapped, then patches once); thread `ultrawide-window` (every 250 ms forever, if borderless is on); compute pipeline creation (only if render width > 4096) |
| Hot path? | No, except the window watcher's 250 ms loop and the patcher's 1 ms poll while waiting |
| Depends on | `miniz_oxide` (zlib), Win32 (`sys.rs`) |
| Used by | `apps/larp/src/mods.rs:159-188` (`start_ultrawide`), `apps/larp/src/hooks.rs` (`settle`, `ui_size`), `larp_hle::settings::any_size_patches` |

## How it works

### Start (`lib.rs:53-93`)
`start_at(dir, game_dir, custom)`:
1. Create `dir` (VODKA passes `ultrawide\` next to the exe, `apps/larp/src/mods.rs:165`) and remember it (`sys::DIR`).
2. Set `VICTORY_GAME_DIR` if unset (for the version check).
3. `restore_exe()`: put back a game exe an old version patched on disk.
4. Options: with a `custom` size (VODKA's Resolution choice), use only that size, `hosted = true`, **ini not read**; otherwise read the ini and set `hosted` if VODKA's own memory capacities cover what this run needs (`resolve_options`, `lib.rs:41-47`; `patches::host_covers`).
5. If `disable_upscaling` is not off, set `VICTORY_RENDER_SCALE=1`.
6. Start `ultrawide-patcher` if anything is asked (a resolution, FOV or native render), and `ultrawide-window` if borderless is on.
7. Return `Started { res, ui, hosted, patching, ini }`.

`settle()` (`lib.rs:101-103`) lets VODKA wait until every patch is written (or close the gate so none are written late) before sizing memory from the outcome. `ui_size(res)` gives the UI layout size for the default HUD scale (`lib.rs:109-115`).

"Hosted" means VODKA owns the back-buffer block, render-target heap and page pool sizes (its `apps/larp` capacities hooks), so the mod skips those patches to avoid both writing the same sites.

### uw-options.ini (`options.rs`)
Created once in the options folder, never overwritten; missing options are inserted in their proper place with comments (`top_up`, `options.rs:78-95`); an old `disable_fsr` line migrates to `disable_upscaling` keeping its value (`options.rs:99-128`). Comments start with `//`, `;` or `#`; unknown keys ignored (`options.rs:162-170`). Out-of-range numbers are ignored with a message.

| Key | Default in shipped file | Values | Effect | Line |
|---|---|---|---|---|
| auto_res | true | true/false | If res_x/res_y empty, use the primary monitor's size (DPI-aware) | 12-16, 202-208 |
| res_x / res_y | empty | 640-7680 / 360-4320, both or neither | Output resolution | 17-21, 232-239 |
| borderless_fullscreen | empty (off) | true/fit, stretch/fill, false | Borderless window: fit with black bars, or stretch | 22-26, 241-245 |
| scale_to_fit | empty | true/false | Same as borderless fit | 27-31, 248-250 |
| stretch_to_fit | empty | true/false | Same as borderless stretch (wins over scale_to_fit) | 32-36, 246-247 |
| fov_scale | empty | 0.5-2 (1 = no change) | Camera FOV multiplier | 37-40, 251 |
| hud_scale | empty (= 1, 4K proportions) | 0.8-2 | UI size on top of 4K proportions; below 0.8 menu text gets cut | 41-45, 253 |
| loading_art | fit | fit/fill | Loading screens shown whole with bars (fit) or zoomed (fill) | 46-50, 263-271 |
| disable_upscaling | off | off / game / full (true = full) | Render at native resolution; `full` also reverts a fork's FSR4/DLSS patches | 51-56, 255-262 |
| ignore_gamever | false | true/false | Patch an unsupported game version (bytes still checked) | 57-61, 254 |

`screen_size()` temporarily sets the thread per-monitor DPI aware so a 150% scaled 5120x2160 monitor is not reported as 3413x1440 (a VODKA fix, `options.rs:212-229`).

### Borderless window watcher (`window.rs`)
Every 250 ms forever: pump messages, find this process's largest visible top-level window (>= 640 wide), strip caption/frame styles, compute the target rect on its monitor (`Fit` keeps aspect, centred; `Stretch` fills), create a black `STATIC` backdrop window for the bars if needed, keep the backdrop and game window topmost only while the game has focus (so Alt+Tab works), and move the game window if it is not already there (`window.rs:37-77`).

### Lighting past 4096 pixels (`tiles.rs`)
The game's lighting tile list packs a 16-pixel tile as `x | y<<8 | flags<<16`, so x stops at 255 tiles = 4,096 px and everything to the right goes unlit (`tiles.rs:1-5`). Only when the render width exceeds 4,096 (`patches::lighting`), the game's `D3D12XboxCreateDevice` thunk is redirected to `create_device` (`tiles.rs:299-319`), which replaces three device vtable methods (CreateComputePipelineState slot 11, ...X slot 62, CreatePipelineState slot 86). Each compute shader container passing through is parsed (DXBC -> DXIL part -> XDAT entry kind 0x0D -> "XBCH" zlib-packed native GPU code, `tiles.rs:145-219`); if its native RDNA (GFX10) code reads or writes the tile list (an x/y/flags bit-extract triple, or the `v_or3_b32` writer), those instructions are rewritten so bit 8 of x lives in bit 30, with stubs placed in the code's padding and relay jumps for programs longer than 32,767 words (`patch_code`, `tiles.rs:102-143`). Logs `uw: lighting past 4096 px: rewrote shader #n`. Irrelevant at 1080p.

### sys.rs
Raw Win32 declarations (user32/kernel32) and `wide()`, `DIR`, `dll_dir()` (`sys.rs:1-55`).

## File by file
- `Cargo.toml`: depends only on `miniz_oxide 0.8`; feature `sitex` (debug per-site HUD switch).
- `CREDITS.txt`: credit to outcome; launcher toggle Graphics > Ultrawide or `LARP_ULTRAWIDE=1`.
- `UPSTREAM-CHANGELOG.md`: upstream history v0.1.0-v0.1.9 (Series S pause map fixes, loading art, crash fix reading memory via ReadProcessMemory, large driver DLL rejection, disable_upscaling, 30-minute wait, lighting past 4096, version check, auto_res, HUD 4K proportions, memory-only patching). Known issues listed upstream: some title cards and the intro cutscene stretched on ultrawide; lighting seam near the right edge at 7680x1080 in some cutscenes.
- `src/lib.rs`: `Started`, `resolve_options`, `start`, `start_at`, `settle`, `ui_size`; 3 tests (toggle path is hosted but keeps ini options and gives a 6450x2700 UI at 3440x1440 with hud 0.8; 5120x2160 with hud 0.8 is not hosted; an explicit size ignores the ini and gives a 3840x2400 UI at 2560x1600).
- `src/options.rs`: ini text, top-up, migration, parse, `screen_size`; 6 tests (DPI context restored, shipped text only enables auto_res, migration, only missing options added, inserted in place, value checks).
- `src/sys.rs`: Win32 declarations.
- `src/window.rs`: borderless watcher and `fit`.
- `src/tiles.rs`: shader rewriter and device vtable hook; 5 tests (reader stub, only full x/y/flags triples, writer stub, relay jumps on long programs, container rebuild).

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `start_at` | `lib.rs:64` | Start everything |
| `settle` | `lib.rs:101` | Wait for patches / close the gate |
| `ui_size` | `lib.rs:109` | UI layout size for a resolution |
| `options::options` | `options.rs:183` | Read/create/upgrade the ini |
| `borderless_watcher` | `window.rs:37` | Keep the window borderless |
| `tiles::widen` | `tiles.rs:161` | Rewrite one compute container |
| `tiles::create_device` | `tiles.rs:299` | Hook compute PSO creation |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| LARP_ULTRAWIDE | unset | `1` starts this crate with the ini | `apps/larp/src/mods.rs:160` |
| VICTORY_GAME_DIR | set to game dir if unset | Where `MicrosoftGame.Config` is read for the version message | `lib.rs:67-71`, `patches.rs:963` |
| VICTORY_RENDER_SCALE | set to 1 when disable_upscaling != off | For forks that render the title themselves | `lib.rs:75-77` |
| uw-options.ini keys | table above | | `options.rs` |
| Window poll | 250 ms | Borderless watcher interval | `window.rs:42` |

## Log messages
All via `eprintln!` (stderr), not `tracing` (**unsure** whether they reach launcher.log): `uw: created/added missing options to <path>`, `uw: migrated disable_fsr ...`, `uw: cannot write ...`, `uw: auto_res: using the monitor's WxH`, `uw: auto_res: monitor size unknown or out of range`, `uw: <key> = <v> is not a number from a to b; ignored`, `uw: res_x and res_y must both be set`, `uw: loading_art = <v> is not fit or fill`, `uw: lighting past 4096 px: watching the title's compute shaders`, `uw: lighting past 4096 px: rewrote shader #n`. VODKA itself logs `ultrawide on` (tracing) and prints which mode started (`apps/larp/src/mods.rs:179-187`).

## Performance
- The window watcher wakes 4 times a second forever, enumerates all windows and calls `SetWindowPos` (topmost) every tick while focused with bars (`window.rs:74`). Small but constant; on a 6-core CPU it is noise.
- The shader rewriter inflates and re-deflates every compute shader passing through (only above 4,096 px render width).
- **On 1920x1080 you gain nothing** from this crate except borderless, which VODKA already does (`display_mode`).

## Risks, bugs and oddities
1. **Two borderless systems** (medium): VODKA's own `display_mode` (borderless default, Alt+Enter) and this watcher could both move/style the window if `borderless_fullscreen` is set with the toggle on (**unsure** whether they conflict in practice).
2. **`auto_res` uses the primary monitor** (`GetSystemMetrics`), not the monitor the game is on (low).
3. **Logs on stderr** (low): may be invisible in launcher.log.
4. **`tiles::create_device` assumes one device vtable**: originals captured once with `get_or_init`; a second device with a different vtable would call the first one's originals (low).
5. **Watcher never exits** (low).

## How it could be improved
1. **Do not start the borderless watcher when VODKA's own display mode is borderless** [stability]: impact low, effort small.
2. **Route `uw:` messages through `tracing`** [maintainability]: impact low, effort small.
3. **Make the watcher event-driven** (window message hook) instead of polling [low-end]: impact low, effort medium.
4. **Reuse `hud_scale` for a smaller HUD at 1080p** [visual]: the owner could try `LARP_ULTRAWIDE=1` with `res_x=1920,res_y=1080,hud_scale=...`, but note at 1080p the UI is already laid out at 4K proportions (k=2), so its UI target would be 3840x2160: **extra VRAM on an 8 GB card**. Not recommended for the owner.

## Related
- [[larp-ultrawide - patches (in-memory game patches)]]
- [[larp-game - settings (every player setting)]]
- [[larp-game - hooks (per-build hook table)]]
