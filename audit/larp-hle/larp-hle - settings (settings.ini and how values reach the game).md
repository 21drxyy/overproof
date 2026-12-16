---
crate: larp-hle
files:
  - crates/larp-hle/src/settings.rs (2097 lines)
  - crates/larp-hle/src/settings/file.rs (187 lines)
lines: 2284
tags: [audit, audit/larp-hle, topic/settings, topic/graphics-options, topic/hdr]
aliases: [settings.ini, graphics settings, game settings, live settings, restart settings, draw distance scale, draw_scale, frame rate cap, frame_rate, HDR refresh, HDR black level step, UI plane, uiOverlay, uiResolution, settings manager, frame_settings_mgr_apply, frame_settings_mgr_needs_update, LARP_HDR_REFRESH, LARP_FRAME_RATE, LARP_DRAW_SCALE, LARP_PANEL_SCALE, LARP_RESOLUTION, LARP_UPSCALER, LARP_UPSCALER_SCALE, LARP_RR, LARP_TEXTURE_DETAIL, LARP_CROWD_DENSITY, LARP_TRAFFIC_DENSITY, every setting, settings reference]
---
# Settings: settings.ini, the option table and how a value reaches the game

**In one paragraph:** The console build of the game has no graphics menu, so Overproof adds one. Every option lives in a small text file, `settings.ini`, next to the game's saves. At start-up this code reads the file (writing a fully commented default one if there is none), lets launcher environment variables override it, and hands each value to whoever needs it: either the layer itself (DLSS, Reflex, HDR, crowd density and so on) or the game, by writing the value straight into the game's own "settings block" (a 0x6F8-byte structure the game reads its graphics options from) at the moment the game applies its settings. Values changed in the F10 menu are saved to the file immediately and, where the game allows, pushed into the running game the same way the game's own menu pages would do it. This note also holds the **complete list of every setting**, which page it is on, its values, and whether it applies live or needs a restart.

## At a glance
| | |
|---|---|
| Job | Load/save `settings.ini`, merge environment overrides, apply values to the layer and to the game's settings block, push live changes, run the HDR start-up "refresh" workaround, force the UI plane size |
| Runs on | `load` once at start (launcher thread, before the title runs). `applying` on the game thread that runs `frame_settings_mgr_apply` (at boot and every time the game commits settings). `asking` on the game thread that evaluates the settings manager's update condition, **every frame**. Menu changes on the input-polling thread (see [[larp-hle - F10 settings menu]]) |
| Hot path? | `asking` runs every frame but returns after two atomic loads unless a change is queued or the HDR step is pending (`crates/larp-hle/src/settings.rs:1232-1238`). `applying` is rare (boot, and each committed change) |
| Depends on | `larp_game::settings` (the option table `SETTINGS`, offsets, `When`), `larp_game::hooks::SettingsManager` (the manager's offsets for this build), `larp_gpu` (dlss, rr, reflex, framewarp, hdr, sharpen, cardmem, overlay advisor, shader_cache, frame), [[larp-hle - world tweaks (first person, crowd and traffic, rain height)]], [[larp-hle - crate overview]] (`runtime::Title::settings_file`) |
| Used by | `apps/larp/src/run.rs:263` (`load`), `apps/larp/src/hooks.rs:2349` (`applying`), `:2376` (`asking`), `:2497` (`hooked`), `:581-585` (`output_size`, `on_output`), `:2509` (`screen_effect_kept`), `apps/larp/src/mods.rs:177` (`any_size_patches`), `apps/larp/src/rain.rs:658,763` (`rain_fix`, `set_rain_hook_available`), `apps/larp/src/first_person_fov.rs:157` (`first_person_fov`), `apps/larp/src/translate/prepare.rs:438` (`prepare_screen_effects`), `crates/larp-gpu/src/pipeline/manifest.rs:723`, the input poll in `crates/larp-hle/src/modules/gameinput.rs:699` (menu) |

## How it works

### 1. Where the file is
`runtime::Title::settings_file()` puts it beside the saves folder and the persistent-storage folder, under the data directory, never in the cache (`crates/larp-hle/src/runtime.rs:126-128`). The launcher passes that path to `settings::load` (`apps/larp/src/run.rs:263`).

### 2. The option table (defined elsewhere)
The options themselves are **not** defined in this crate. They are the `SETTINGS` table in `crates/larp-game/src/settings.rs:429-1015`. Each entry (`Setting`) has a file key, a menu page (`Picture` or `Untested`), a label, a one-line description, a `Target` (what it changes), a list of `Choice`s (text + number), a `When` (when a change takes effect) and an optional environment variable that wins over the file. The full list is in the reference section at the end of this note.

`Target` falls into two families (`crates/larp-game/src/settings.rs:136-164`):
- **Title fields** (`in_block() == true`): `Field { at, kind }` (a byte/u32/i32/f32 at an offset in the game's settings block), `OutputSize` (two u32s) and `DrawScale` (a composite that rewrites three fields). These can only reach the game through its settings manager.
- **Layer options** (`in_block() == false`): upscaler, DLSS mode, sharpening, Ray Reconstruction, frame generation, Reflex, Frame Warp, texture detail, first person, FOV, screen effects, window mode, HDR, HUD brightness, crowd/traffic density, panel size, rain fix, perf alerts. The layer applies these itself through `ours()`.

### 3. Values in memory: `Opt`
For each table entry the code keeps an `Opt` (`crates/larp-hle/src/settings.rs:49-66`):
- `wanted`: the file's value (`Pick = Option<usize>`, `None` = "default", `crates/larp-hle/src/settings.rs:47`).
- `running`: what this run actually puts in. For a restart-only option it stays at the start-up value even after the menu changes `wanted`.
- `queued`: a live change waiting for the game's settings manager.
- `title`: the game's own value of that field, read from its block (so "default" can be restored and shown as "title (x)").
- `env`: the environment variable's text and number, if one fixes the option.

`Opt::written()` is the number this run writes: the environment value first, else `running` (`crates/larp-hle/src/settings.rs:70-75`). So **an environment variable always beats the file and the menu**; the menu shows such rows as "environment" and refuses to edit them (`crates/larp-hle/src/settings/menu.rs:672-677`).

`Opt::when(live)` decides when a change takes effect in *this* run (`crates/larp-hle/src/settings.rs:79-89`):
- `Now` or `Reset` for a title field becomes `Start(...)` if the hook on the settings manager's update condition was not placed (`live == false`).
- `Reset` for `upscaler` / `upscaler_mode` becomes `Start(...)` if `larp_gpu::dlss::live()` is false (no DLSS/FSR/XeSS, or no hook of the frame reset).

`Opt::text` makes the menu/log text: "Game default" for the FOV, "Game Default (TAAU)" for `upscaler = off`, "default (performance)" style for `upscaler_mode` (the console profile's default from `dlss::default_scale`), "default (x)" for layer options, "title (x)" for title fields whose game value is known (`crates/larp-hle/src/settings.rs:91-109`). `Opt::number` prints a choice's text if a number equals one, sizes as `WxH`, else up to 3 decimals (`crates/larp-hle/src/settings.rs:112-122`).

### 4. Start-up: `load`
`load(path)` (`crates/larp-hle/src/settings.rs:491-526`):
1. `read_settings` reads the file. A missing file is `Ok(None)`. A file containing a NUL byte (for example one Notepad saved as "Unicode"/UTF-16) is rejected as `InvalidData` (`crates/larp-hle/src/settings.rs:418-428`).
2. Missing file: `file::default_text()` is written with `save` and the log says `settings ... written with its defaults`. Unreadable file: a warning and an empty text (all defaults).
3. `file::File::parse` keeps the file as lines (so comments survive later edits).
4. `options()` (`crates/larp-hle/src/settings.rs:530-587`) builds one `Opt` per table entry, reads environment overrides with `env()`, warns about stray lines and unknown keys, skips launch-only keys (`resolution`) with a warning unless they say `default`, and parses each value. **The last valid line for a key wins**; an invalid value is warned about and ignored (the earlier valid one stays, proven by the test at `crates/larp-hle/src/settings.rs:1638-1655`). Finally `running = wanted` for all.
5. Every option's value is given to the layer with `ours()`. `frame_rate` additionally configures the frame pacer (`larp_gpu::frame::configure_fps`) and the performance advisor's cap (`note_frame_cap`) (`crates/larp-hle/src/settings.rs:518-524`).
6. `install()` prints one summary line (which options are set, which are fixed by the environment) and the output-size line, then stores the global `State` (`crates/larp-hle/src/settings.rs:589-638`).

`parse(setting, text)` accepts `default` (and `auto` for `upscaler_mode`, `crates/larp-game/src/settings.rs:312-315`), a choice's text in any case, or a number equal to a choice's value within 0.0001 (`crates/larp-hle/src/settings.rs:177-193`). So `upscaler_mode = 0.5` and `= performance` are the same, but `first_person_fov = 90.5` is rejected (test at `:1863-1880`).

### 5. Environment overrides: `env`
`env()` (`crates/larp-hle/src/settings.rs:218-312`) reads the option's variable and parses it per target:
- `LARP_UPSCALER_SCALE`: a number 0.33 to 1.0 (any value, not only the listed modes).
- Title `Field`s (only `frame_rate` has one, `LARP_FRAME_RATE`): an integer 1 to 1000, so the launcher can set caps the menu does not offer (for example 45).
- `LARP_UPSCALER` / `LARP_FRAME_GENERATOR`: `0`..`3` (0 and 3 only for the upscaler) or the choice text.
- `LARP_SHARPENING`: `off` or 0..1. `LARP_SHARPENER`: `0`/`rcas` or `1`/`cas`. `LARP_REFLEX`: choice text.
- `LARP_FRAME_WARP_MAX_DEG`: through `larp_gpu::framewarp::parse_reach_env`.
- `LARP_FRAME_GENERATION`: `0` none, `1` or `2` = 2x, `3` = 3x, `4` = 4x, or choice text.
- `LARP_RESOLUTION`: one of the resolution choices by text (`2560x1440`).
- `LARP_TEXTURE_DETAIL`: 0..2; `LARP_FIRST_PERSON`: 0/1; or choice text.
- `LARP_RR`, screen-effect variables, `LARP_HDR`: `0/off/false/no` or `1/on/true/yes`.
- `LARP_DISPLAY_MODE`: `windowed/window/0` or `borderless/fullscreen/exclusive/1` (all non-windowed words mean borderless).
- `LARP_DRAW_SCALE`: 0.20 to 1.50, as a factor or with `%`. `LARP_CROWD_DENSITY` / `LARP_TRAFFIC_DENSITY`: 0 to 1.50.
- `LARP_PANEL_SCALE`: a bare percentage 75..200, `120%`, or a factor 0.75..2.0 (`crates/larp-hle/src/settings.rs:197-215`).
- `LARP_HDR_PAPER_WHITE`: through `larp_gpu::hdr::parse_paper_white`.
- `first_person_fov`, `neural_rendering`, `neural_rendering_scale`, `rain_fix`, `perf_alerts`, `frame_warp`: no variable (settings.ini only).
An unusable value logs `settings: VAR=text is not a value this option takes, not used` and is ignored.

### 6. Layer options: `ours`
`ours(target, value)` (`crates/larp-hle/src/settings.rs:322-374`) is the single switchboard from an option to the code that implements it:

| Target | Goes to | Value meaning |
|---|---|---|
| Reflex | `larp_gpu::reflex::set` | 0 Off, 2 Boost, anything else (incl. default) On |
| FrameWarp / FrameWarpReach | `larp_gpu::framewarp::set_mode` / `set_reach` | off/on; degrees |
| FrameGeneration | `larp_gpu::dlssfg::ask` | 0 none, 1..3 generated frames |
| Upscaler / UpscalerScale | `larp_gpu::dlss::ask_upscaler` / `ask_scale` | 0 title's TAAU, 1 DLSS, 2 FSR, 3 XeSS; render scale |
| Sharpening / Sharpener | `larp_gpu::sharpen::ask` (default 0.2) / `ask_mode` | strength; RCAS/CAS |
| RayReconstruction | `larp_gpu::rr::ask` | on/off/default |
| NeuralRendering / Scale | `larp_gpu::dlss::nr::ask` / `ask_scale` | DLSS 5 model and its size |
| FrameGenerator | `larp_gpu::dlssfg::ask_generator` | DLSS/FSR/XeSS |
| TextureDetail | `larp_gpu::cardmem::ask_texture_drop` | levels down 0..2 |
| FirstPerson | `crate::firstperson::set` | see [[larp-hle - world tweaks (first person, crowd and traffic, rain height)]] |
| FirstPersonFov | the `FIRST_PERSON_FOV` atomic (`:145`) read by `first_person_fov()` | whole degrees, 0 = game's own |
| ScreenEffect | `larp_gpu::shader_cache::ask_*` (depth of field, vignette, dark edges, heat haze); the aim vignette is patched by `apps/larp` via `screen_effect_kept` | kept if value is none or >= 0.5 |
| DisplayMode | `larp_gpu::ask_display_mode` | borderless unless windowed |
| Hdr / HdrPaperWhite | `larp_gpu::hdr::ask_hdr` / `ask_paper_white` | |
| CrowdDensity / TrafficDensity | `crate::population::set_crowd` / `set_traffic` | 0..1.5 |
| RainFix | the `RAIN_FIX` atomic (`:154`), read by the weather thread through `rain_fix()` | 0 follow launcher, 1 off, 2 on |
| PanelScale | `larp_gpu::overlay::ask_panel_scale` | percent |
| PerfAlerts | `larp_gpu::overlay::advisor::set_mode` | auto/always/off |
| Field, OutputSize, DrawScale | nothing (they go into the game's block) | |

`ours_status` (`crates/larp-hle/src/settings.rs:378-416`) supplies the status line under a selected row in F10: for HDR sliders "No effect while HDR10 is inactive." or the display peak in nits, for Rain Fix the "unavailable" text when the weather hook is missing, otherwise the owning module's own `status()` string.

### 7. Title fields at the game's apply: `applying`
`apps/larp` detours the game's `frame_settings_mgr_apply(manager, block, flag)` and calls `applying(block)` first (`apps/larp/src/hooks.rs:2346-2353`). `applying` (`crates/larp-hle/src/settings.rs:947-1046`):
1. Reads the **vibration/haptics strength** u32 at block +0x230 and passes it to `gameinput::set_feedback_strength`, on every apply, even with no settings file (`:952-953`).
2. For every title field: reads the game's current value (`get`, `:798-834`). For `hdr_black_level` it undoes the HDR-refresh step so the temporary value is never remembered as the game's default (`hdr_title_level`, `:1377-1383`).
   - If this run writes nothing for it, the game's value is remembered in `o.title` (but not for draw-scale-controlled fields while a draw scale is active, so scaled values do not become the new base, `:975-980`).
   - If this run writes a value, it is `put` into the block (`:841-878`); on the first apply the game's original is remembered and logged as `key value (the title's x)`.
   - A `LARP_FRAME_RATE` that differs from the game's saved cap prints `frame rate     the title's settings held a cap of ... made ... (LARP_FRAME_RATE)`.
3. Tells the performance advisor the effective frame cap (ours, else the game's).
4. Applies the **draw distance scale** (section 9).
5. Runs `ui_layout` (section 10).
6. Handles the HDR step (section 11).
7. On the first apply prints `settings       the title's first settings apply: ours put in: ...`.

The caller guarantees the block is exactly `BLOCK_SIZE` (0x6F8) bytes and not read by another thread meanwhile. The writes are raw unaligned stores (`read`/`write`, `:763-791`) by kind (Bool byte, U32, I32, F32).

### 8. Live changes: `asking` and `give`
A menu change of a title field with `When::Now` or `When::Reset` sets `opt.queued` and the global `QUEUED` flag (`crates/larp-hle/src/settings/menu.rs:732-735`). The game has a job-graph node that updates its settings manager; its *condition* function `frame_settings_mgr_needs_update` runs **every frame**. `apps/larp` detours it to call `asking(manager)` first (`apps/larp/src/hooks.rs:2373-2376`). `asking` (`crates/larp-hle/src/settings.rs:1229-1321`):
1. Runs the HDR step if it is not finished.
2. Returns at once if nothing is queued (the normal case, every frame).
3. If the manager's own *pending* or *restart-pending* flag is set (offsets from `SettingsManager`), waits for a later frame (`:1245-1253`).
4. Copies the manager's current block into a 16-byte-aligned scratch buffer (`vec![0u128; ...]`, `:1255-1261`), writes every queued value into it (a "default" writes back `o.title`), recomputes the draw scale if needed, clears `QUEUED`, then **drops the lock** before calling into the game.
5. A queued `frame_rate` also retimes the layer's frame pacer: `apply_live_fps` for a value, `restore_title_fps` for default (`:1299-1306`).
6. `give` calls the manager's own `set` method through its vtable slot (`:1329-1337`). The game stores the copy as pending and commits it in the same frame's update (`Now`), or, for a field on the game's restart list, stores it as restart-pending and asks for a **frame reset**: at the next frame boundary the render thread rebuilds render targets, pools and passes (`crates/larp-game/src/settings.rs:257-267`). That is why `Reset` options apply "now, resets" and cause a visible hitch.
7. Logs `settings       given at once to the title's settings manager (thread N): key=value ... [(no change)]`.

The doc comment at `crates/larp-hle/src/settings.rs:1210-1225` explains why the condition, not the update, is used: the update only runs when the condition says yes, and the condition is asked after the previous frame's graph run finished, so the set cannot race an update.

### 9. Draw distance scale (`draw_scale`)
`draw_scale` is one option that rewrites three of the game's fields, but only those the user has **not** set explicitly (`crates/larp-hle/src/settings.rs:880-938`):
- `lod_scale` (object detail distance): game value x scale, clamped 0.15 to 4.0 (only if the game's value > 0).
- `grass_lod`: game value x scale, clamped 0.10 to 4.0.
- `small_cull_threshold` (objects smaller than this are not drawn): only below 100%: game value / scale (max 4.0), or `(1 - scale) x 2.5` clamped 0..4 if the game's value is 0. At 80% with a game value of 0 this culls objects under 0.5; at 50%, under 1.25.
With no draw scale, the game's captured values are restored. It applies live (`When::Now`) through the same `asking` path. Lowering it reduces CPU draw calls and some GPU work but **increases pop-in**, which the owner already sees while driving.

### 10. Output size and the UI plane: `ui_layout`
At every apply (`crates/larp-hle/src/settings.rs:1162-1197`):
- **First apply**: `settle_output` reads the output size from the block. If it is not one of the game's five listed 16:9 sizes (3840x2160, 2560x1440, 1920x1080, 1664x936, 1280x720) and the `larp-ultrawide` any-resolution patches are not in (`ANY_SIZE`), it substitutes the largest listed size that fits (`listed_within`, fallback 1280x720) and keeps forcing it at every later apply (`:1074-1103`, `:1138-1145`). It logs the UI plane state the game came with and calls the `ON_OUTPUT` callback once (the back-buffer budget in `apps/larp`).
- **Every apply**: at exactly 3840x2160 the game's UI plane (`uiOverlay`, block +0x638) is switched **off**; at **any other output size it is switched on and set to 3840x2160** (+0x63C, +0x640). With the UI plane on, the game draws its HUD/menus into a second set of back buffers of that size and the layer stretches both planes over the window.

For the owner (1920x1080 output) this means the game keeps a full 4K UI back-buffer set alive and draws its HUD at 4K, then scales it down. See improvement 1.

### 11. HDR start-up refresh (`hdr_step`)
A workaround for intermittently dim HDR at start (`crates/larp-hle/src/settings.rs:1339-1538`). State machine in `HDR_STEP`: WAITING -> GIVEN -> BACK -> DONE.
- WAITING: if `LARP_HDR_REFRESH` disables it, or the display reports no HDR info, go straight to DONE. Wait until HDR is active and the world has drawn for 2 seconds without a break (`world_drawn`, `:1536-1538`).
- Then copy the current block, move the HDR black level one step (`stepped`: +1, or -1 at 100), give it to the manager (GIVEN). When the apply runs, `applying` keeps the step (`keep_hdr_step`) and moves to BACK; if the game changed the level itself meanwhile, it leaves it alone and finishes.
- BACK: on the next `asking`, give the original level back, DONE.
- If the apply hook never ran but the game holds the stepped value (`PendingHdrStep::Applied`) it restores on the next pass; if nothing changed (`NotApplied`) or the game changed it (`Changed`) it stops.
Log lines: `the title's HDR picture: black level A -> B for a frame, so the picture takes its HDR settings`, `... (back)`, `HDR refresh kept the title's changed black level (N)`, `HDR refresh was not applied; keeping black level N`, `startup HDR refresh disabled by LARP_HDR_REFRESH`.

### 12. Saving: `save_choice` and `save`
When the menu changes a value (`crates/larp-hle/src/settings.rs:455-470`):
1. Re-read the file from disk (so a launcher edit made while the game runs is not lost), re-parse it, set only this key (`File::set`), and write.
2. `save` (`:432-451`) writes to a unique sibling `settings.ini.<pid>.<n>.new` created with `create_new` (never truncating another writer's temp file), calls `sync_all` (a full flush to disk), checks the real file did not change while writing, and renames the temp file over `settings.ini`. On any error the temp file is deleted and the menu says `Could not save settings.ini. Check file access and try again.`
3. If the file is unreadable (UTF-16, locked by another program) the save fails and **the change is not applied** (`crates/larp-hle/src/settings/menu.rs:713-722`). Tested at `crates/larp-hle/src/settings.rs:1992-2027`.

`File::set` (`crates/larp-hle/src/settings/file.rs:75-105`) replaces the key's **last** line in place; a new key goes after the last entry of its `[picture]` / `[untested]` section, or a new section is appended. A UTF-8 byte-order mark and CRLF line endings are preserved (`:41-49`, `:107-112`).

### 13. Shader preparation: `prepare_screen_effects`
Offline shader translation needs to know which screen effects are removed before it looks anything up in the shader cache. `prepare_screen_effects(path)` reads the file (no defaults written, no menu, no other option applied) and calls `ours` only for the five screen effects (`crates/larp-hle/src/settings.rs:475-486`).

### 14. Small globals read by other code
- `first_person_fov()` (`:148-151`): the camera hook in `apps/larp/src/first_person_fov.rs` reads it on its hot path, including during an unconfirmed F10 slider preview.
- `rain_fix()` (`:158-164`) and `set_rain_hook_available()` (`:167-169`): the weather thread owns all game writes; the menu only writes the choice.
- `output_size()` (`:642-647`): the environment's resolution, if any.
- `screen_effect_kept(effect)` (`:652-660`): for the aim-vignette code patch before the game runs.
- `hooked(manager, live)` (`:664-674`): records the manager and whether live changes are possible.
- `on_output` / `any_size_patches` (`:1114-1134`).

### 15. Diagnostics builds
With the `diagnostics` feature, `updating` counts entries to `frame_settings_mgr_update` and the `count` module (`:680-757`) logs once per report: calls, pending/restart flags at entry, condition asks, waits, holds, sets given and "taken as no change".

## File by file
- **`settings.rs`**: everything above: the `Opt`/`State` model, `load`/`options`/`install`, environment parsing, `ours`, `applying`/`asking`/`give`, draw scale, output size and UI plane, HDR refresh, saving, plus 21 tests (lines 1546-2097) covering upscaler-mode defaults vs explicit choices, HDR refresh state machine, frame-rate precedence, screen effects precedence, Frame Warp options, panel scale parsing and menu round-trip (run in a child process to isolate global state), perf alerts round-trip, HDR paper white, FOV choices 70..120, "Game Default (TAAU)" label, output fallback (16:10 without patches falls back to 2560x1440 and stays so), `listed_within`, BOM handling, unreadable/locked file handling and merge after recovery, Ray Reconstruction live change from the menu, Neural Rendering defaults.
- **`settings/file.rs`**: the INI model. `File` keeps raw lines plus BOM and newline style. `entry` parses `key = value`, dropping `;`/`#` inline comments. `strays` reports junk lines. `values` formats a setting's allowed values (`default, 70 to 120` for long consecutive integer lists). `when` turns `When` into the sentence used in the file and the menu. `default_text` writes the header comment and, per section, a two-line comment and `key = default` for every option that is not launch-only.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `Opt` | `crates/larp-hle/src/settings.rs:49` | One option's file value, running value, queued change, game value, env override |
| `State`, `STATE` | `:125`, `:138` | Global mutex: path, parsed file, options, menu state, manager, live flag |
| `QUEUED` | `:141` | Atomic "a live change waits" flag read every frame without the lock |
| `load` | `:491` | Start-up read/write-defaults/parse/apply |
| `options` | `:530` | Build `Opt`s from table + file + env |
| `env` | `:218` | Per-target environment parsing |
| `ours` | `:322` | Hand a layer option to its implementation |
| `applying` | `:947` | Hook body at the game's settings apply |
| `asking` | `:1229` | Hook body at the update condition: push queued changes |
| `give` | `:1329` | Call the manager's `set` through its vtable |
| `apply_draw_scale` | `:896` | Draw distance composite |
| `ui_layout`, `settle_output` | `:1162`, `:1074` | UI plane and unlisted-size fallback |
| `hdr_step` | `:1426` | HDR one-frame black-level nudge |
| `save`, `save_choice` | `:432`, `:455` | Safe write with re-read, fsync, compare, rename |
| `File::set` | `crates/larp-hle/src/settings/file.rs:75` | Edit one key, keep comments |
| `default_text` | `crates/larp-hle/src/settings/file.rs:153` | Commented default file |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `settings.ini` (path from `runtime::Title::settings_file`) | written with every key `= default` | All options below | `load` at start; re-read on every F10 save |
| `LARP_HDR_REFRESH` | on | `0/off/false/no` disables the HDR start-up black-level nudge | first `asking` after HDR is available (`:1389-1398`) |
| Every option's own variable (`LARP_RESOLUTION`, `LARP_DISPLAY_MODE`, `LARP_HDR`, `LARP_HDR_PAPER_WHITE`, `LARP_FRAME_RATE`, `LARP_UPSCALER`, `LARP_UPSCALER_SCALE`, `LARP_SHARPENING`, `LARP_SHARPENER`, `LARP_RR`, `LARP_FRAME_GENERATION`, `LARP_FRAME_GENERATOR`, `LARP_REFLEX`, `LARP_FRAME_WARP_MAX_DEG`, `LARP_TEXTURE_DETAIL`, `LARP_DEPTH_OF_FIELD`, `LARP_FIRST_PERSON`, `LARP_VIGNETTE`, `LARP_AIM_VIGNETTE`, `LARP_DARK_EDGES`, `LARP_HEAT_HAZE`, `LARP_DRAW_SCALE`, `LARP_CROWD_DENSITY`, `LARP_TRAFFIC_DENSITY`, `LARP_PANEL_SCALE`) | unset | Wins over the file and locks the F10 row | `options` -> `env` at start |
| `BLOCK_SIZE` | 0x6F8 | Size of the game's settings block | constant (`crates/larp-game/src/settings.rs:13`) |
| World-drawn delay for HDR step | 2 s | `world_drawn` (`:1536-1538`) | constant |
| Draw-scale clamps | lod 0.15..4, grass 0.10..4, cull max 4 | `apply_draw_scale` | constant |
| UI plane size | 3840x2160 unless output is 3840x2160 | `ui_layout` | constant |
| Test-only: `LARP_TEST_PERF_ALERTS`, `LARP_TEST_PANEL_SCALE`, `DARNER_HDR_PAPER_WHITE` (checked) | | child-process isolation in tests | tests |

## Every setting a player can change
Sources: the table in `crates/larp-game/src/settings.rs:429-1015`, the page split in `crates/larp-hle/src/settings/menu.rs:172-181`, the timing rules above. "Live" means it changes while playing; **live + reset** means the game rebuilds its render resources at the next frame (expect a short hitch); **restart** means it is saved now and used at the next start. Title fields only apply live if the settings-manager hooks exist for this build (otherwise everything is "next start", and F10 says "No hooks for this build").

### F10 page "Picture" (file section `[picture]`)
| Key | Label | Values | Default | Applies | Env var | What it does |
|---|---|---|---|---|---|---|
| `resolution` | Resolution | 3840x2400, 3840x2160, 3440x1440, 2560x1600, 2560x1440, 1920x1200, 1920x1080, 1680x1050, 1664x936, 1280x800, 1280x720 | game's saved | **launch only**, not in file or F10 | `LARP_RESOLUTION` | Output size; unlisted sizes need `larp-ultrawide` patches, else fall back (section 10) |
| `display_mode` | Window mode | borderless, windowed | borderless | live | `LARP_DISPLAY_MODE` | Borderless fullscreen or a normal window; Alt+Enter toggles |
| `frame_rate` | Frame-rate cap | 20, 30, 40, 60 | game's own | live (also retimes the layer's pacer) | `LARP_FRAME_RATE` (1..1000) | Frame interval the game asks for **and the smallest step of its game clock** (block +0x660) |
| `upscaler` | Upscaler | off (shown "Game Default (TAAU)"), dlss, fsr, xess | DLSS where the card has it, else FSR | live + reset (restart if no DLSS/FSR/XeSS or no reset hook) | `LARP_UPSCALER` | What replaces the game's upscaler |
| `upscaler_mode` | Upscaler mode | native, ultra quality (0.77), quality (0.667), balanced (0.58), performance (0.5), ultra performance (0.333); `auto` = default | Series S profile: quality; Series X: performance | live + reset (same caveat) | `LARP_UPSCALER_SCALE` (0.33..1.0) | Render size as a part of the output. "native" is hidden unless `dlss::native_available()` |
| `upscaler_sharpening` | Upscaler sharpening | off, 0.1 .. 1 | 0.2 | live | `LARP_SHARPENING` | RCAS/CAS under DLSS, FSR's RCAS under FSR, none with TAAU |
| `upscaler_sharpener` | DLSS sharpener | rcas, cas | rcas | live | `LARP_SHARPENER` | Which AMD filter runs after DLSS |
| `ray_reconstruction` | Ray Reconstruction | off, on | off | live | `LARP_RR` | DLSS denoiser for ray-traced reflections/shadows (needs `nvngx_dlssd.dll`). Measured 11-17 ms/frame on the owner's 2070 |
| `neural_rendering` | Neural Rendering (DLSS 5) | off, on | off | live | none | Experimental model on the finished picture |
| `neural_rendering_scale` | Neural Rendering resolution | 100%, 75%, 50%, 25% | 100% | live | none | Size the model works at |
| `frame_generation` | Frame generation | off, 2x, 3x, 4x | off | live | `LARP_FRAME_GENERATION` | Generated frames per real frame; needs an upscaler of ours |
| `frame_generator` | Frame generator | dlss, fsr, xess | DLSS where the card has it, else FSR | live (XeSS note says restart) | `LARP_FRAME_GENERATOR` | DLSS FG needs RTX 40/50; on a 2070 it is FSR or XeSS |
| `reflex` | NVIDIA Reflex | off, on, boost | on | live | `LARP_REFLEX` | Driver low-latency mode; boost holds max clocks |
| `frame_warp` | Reflex 2 Frame Warp | off, on | off | live | none | Experimental late warp of the view to the newest mouse input |
| `frame_warp_reach` | Frame Warp reach | 1.0, 1.5, 1.9, 2.5, 3.0, 4.0 | 1.9 | live | `LARP_FRAME_WARP_MAX_DEG` | Max degrees warped per frame |
| `texture_detail` | Texture detail | full, 1 level down, 2 levels down | full | live | `LARP_TEXTURE_DETAIL` | Every streamed texture 1-2 mip levels coarser; each level saves about three quarters of the nearest textures' video memory |
| `draw_scale` | Draw distance scale | 20% .. 100%, 125%, 150% | 100% | live | `LARP_DRAW_SCALE` (0.20..1.50) | Scales `lod_scale`, `grass_lod`, raises `small_cull_threshold` below 100% (section 9) |
| `crowd_density` | Crowd density | 0%, 10%, 25%, 40%, 50%, 65%, 75%, 85%, 100%, 125%, 150% | 100% | live | `LARP_CROWD_DENSITY` | Pedestrian and scenario spawn density (build 1.0.2.1 only) |
| `traffic_density` | Traffic density | same as crowd | 100% | live | `LARP_TRAFFIC_DENSITY` | Road and parked vehicle density (1.0.2.1 only) |

### F10 page "HDR & FX" (also file section `[picture]`)
| Key | Label | Values | Default | Applies | Env var | What it does |
|---|---|---|---|---|---|---|
| `hdr` | HDR10 | off, on | off | **restart** | `LARP_HDR` | HDR10 output; needs Windows HDR on |
| `hdr_peak_brightness` | HDR peak brightness | 400..2000 step 100, 2500, 3000, 4000 nits | game's (1000) | live | none | Game field +0x484 |
| `hdr_black_level` | HDR black level | 0..100 step 5 | game's (50) | live | none | Game field +0x488 (also nudged by the HDR refresh) |
| `hdr_brightness` | HDR brightness | 0..100 step 5 | game's (50) | live | none | Game field +0x474 |
| `hdr_paper_white` | HDR HUD brightness | 80, 100, 120, 150, 180, 203, 250, 300, 400, 500 nits | 150 | live | `LARP_HDR_PAPER_WHITE` | HUD/menu/F9/F10 brightness in HDR |
| `depth_of_field` | Depth of field | off, on | on | **restart** (shaders translated once) | `LARP_DEPTH_OF_FIELD` | Off removes DOF blur |
| `first_person` | First-person view | off, on | off | live (F7 toggles) | `LARP_FIRST_PERSON` | Forces the first-person camera (1.0.2.1) |
| `first_person_fov` | First-person FOV | 70..120 whole degrees (slider) | game's | live | none | Horizontal FOV at 16:9 |
| `vignette` | Vignette | off, on | on | **restart** | `LARP_VIGNETTE` | Removes corner darkening (final pass slightly slower when off) |
| `aim_vignette` | Aim and speed vignette | off, on | on | **restart** (code patched before start) | `LARP_AIM_VIGNETTE` | 1.0.2.1 only |
| `dark_edges` | Dark screen edges | off, on | on | **restart** | `LARP_DARK_EDGES` | Experimental; may show square blocks |
| `heat_haze` | Heat haze | off, on | on | **restart** | `LARP_HEAT_HAZE` | Removes shimmer distortion |
| `scaling_mode` | Render scale (title's) | 1/1, 1/2, 2/3, 3/4, 4/5, 5/6, 7/8, 9/10, 11/12, 14/15, 29/30 | game's | live + reset | none | Game's own render scale (ignored while DLSS/FSR upscales) |
| `taa` | Temporal anti-aliasing | 0, 1, 2 | game's (1) | live + reset | none | 0 turns the game's TAA off |
| `motion_blur` | Motion blur | off, on | game's | live + reset | none | |
| `motion_blur_limit` | Motion blur limit | 4, 8, 12, 16, 24, 32 | game's (16) | live | none | |
| `motion_blur_scale` | Motion blur scale | 0.25, 0.5, 0.75, 1, 1.5, 2 | game's (1) | live | none | |
| `gamma` | Gamma | 0..30 | game's (15 = 2.4) | live | none | gamma x 0.0533 + 1.6 |
| `sync_interval` | Sync interval | 1, 2, 3, 4 | game's | live + reset | none | Only sets the frame rate while the cap is 0 |
| `rain_fix` | Rain Fix override (F10) | off, on | follow launcher | live | none (launcher's `LARP_RAIN_FIX` is the default, never locks the row) | |
| `panel_scale` | Performance overlay size | 75%, 100%, 125%, 150%, 200% | 100% | live | `LARP_PANEL_SCALE` | F9 overlay size |
| `perf_alerts` | Perf Alerts | auto, always, off | auto | live | none | When the advisor shows alerts/limiter bar |

### F10 page "Untested" (file section `[untested]`)
Fields the game reads whose effect on PC was not measured. QUALITY = low, medium, high, ultra. All default to the game's own value; none has an environment variable.
| Key | Label | Values | Applies | Block offset |
|---|---|---|---|---|
| `desired_fps` | Desired frame rate | 30, 40, 60 | live | 0x49c (no reader found) |
| `directional_shadow_quality` | Sun shadow quality | QUALITY | live + reset | 0x4a0 |
| `global_illumination_quality` | Global illumination quality | QUALITY | live + reset | 0x4a8 |
| `graphics_quality_preset` | Graphics quality preset | 0..3 | live | 0x4ac (no reader found) |
| `lighting_quality` | Lighting quality | QUALITY | live | 0x4b4 |
| `local_shadow_quality` | Local shadow quality | QUALITY | live + reset | 0x4b8 |
| `mirror_quality` | Mirror quality | QUALITY | live + reset | 0x4bc |
| `particle_quality` | Particle quality | QUALITY | live | 0x4c0 |
| `reflection_quality` | Reflection quality | QUALITY | **restart** (a crash was reported changing it live) | 0x4c4 |
| `subsurface_scatter_quality` | Subsurface scattering | QUALITY | live + reset | 0x4c8 |
| `tessellation` | Tessellation | QUALITY | live | 0x4d0 |
| `texture_quality` | Texture quality | QUALITY | live | 0x4d4 (no reader found) |
| `volumetrics_quality` | Volumetrics quality | QUALITY | live | 0x4d8 |
| `water_quality` | Water quality | QUALITY | live | 0x4dc |
| `async_compute_enabled` | Asynchronous compute | off, on | live | 0x4f0 |
| `alpha_transmission` | Light through thin surfaces | QUALITY | live | 0x4f4 |
| `bvh_quality` | Ray-tracing structure quality | QUALITY | live | 0x4f8 |
| `damage_models_enabled` | Damage models | off, on | live | 0x4fc |
| `decal_quality` | Decal quality | QUALITY | live | 0x500 |
| `decoration_resolution_shift` | Decoration texture shift | 0..3 | live + reset | 0x504 |
| `deepsurface_quality` | Deep surface quality | QUALITY | live + reset | 0x508 |
| `directional_screen_space_shadow_quality` | Sun screen-space shadows | 0..3 | live | 0x50c |
| `fur_display_quality` | Fur display quality | QUALITY | live | 0x514 |
| `grass_lod` | Grass detail distance | 0.25, 0.5, 0.75, 1, 1.5, 2, 4 | live | 0x518 (draw_scale-controlled) |
| `hair_gpu_memory_budget` | Hair memory budget | QUALITY | live | 0x51c |
| `hair_simulation_quality` | Hair simulation quality | QUALITY | live | 0x520 |
| `lod_scale` | Object detail distance | 0.25 .. 4 | live | 0x524 (draw_scale-controlled) |
| `tex_lod_scale_global` | Texture distance, all | 0.25 .. 4 | live | 0x528 |
| `tex_lod_scale_mat_high` | Texture distance, high mat. | 0.0625 .. 1 | live | 0x52c |
| `tex_lod_scale_mat_med` | Texture distance, medium mat. | 0.125 .. 2 | live | 0x530 |
| `tex_lod_scale_mat_low` | Texture distance, low mat. | 0.25 .. 4 | live | 0x534 |
| `tex_lod_scale_buildings` | Texture distance, buildings | 0.25 .. 4 | live | 0x538 |
| `tex_lod_scale_objects` | Texture distance, objects | 0.25 .. 4 | live | 0x53c |
| `tex_lod_scale_hd` | Texture distance, HD models | 0.25 .. 4 | live | 0x540 |
| `tex_lod_scale_orphan_hd` | Texture distance, lone HD | 0.25 .. 4 | live | 0x544 |
| `tex_lod_scale_lod` | Texture distance, distant | 0.5 .. 8 | live | 0x548 |
| `tex_lod_scale_slod1`..`slod4` | Texture distance, far 1..4 | 1..16, 2..32, 4..64, 8..128 | live | 0x54c..0x558 |
| `small_cull_threshold` | Small object cull size | 0, 0.5, 1, 2, 4 | live | 0x55c (draw_scale-controlled) |
| `max_tex_upgrades_per_frame` | Texture upgrades a frame | 1, 2, 5, 10, 20, 40 | live | 0x560 |
| `texture_streaming_quality` | Texture streaming quality | QUALITY | live | 0x564 |
| `lens_flares_screen_res_div_exponent` | Lens flare resolution shift | 0..4 | live | 0x568 |
| `ped_max_texture_quality` | People texture limit | QUALITY | live | 0x57c |
| `ped_prop_max_texture_quality` | People props texture limit | QUALITY | live | 0x580 |
| `pom_quality` | Parallax occlusion quality | QUALITY | live | 0x584 |
| `rt_directional_shadows` | Ray-traced sun shadows | QUALITY | live | 0x588 |
| `rt_local_shadows` | Ray-traced local shadows | QUALITY | live | 0x58c |
| `rt_lod_light_shadows` | Ray-traced distant lights | off, on | live | 0x590 |
| `rt_dynamic_shadows` | Ray-traced moving shadows | off, on | live | 0x591 |
| `shadow_alpha_shadow_quality` | See-through shadow quality | QUALITY | live | 0x59c |
| `shadow_alpha_tinted_shadows` | Tinted see-through shadows | off, on | live | 0x5a0 |
| `shadow_grass_shadows` | Grass shadows | QUALITY | live | 0x5a4 |
| `shadow_long_shadows` | Long shadows | off, on | live | 0x5a8 |
| `shadow_particle_shadows` | Particle shadows | off, on | live | 0x5a9 |
| `shadow_soft_shadows` | Soft shadows | QUALITY | live + reset | 0x5ac |
| `sharpen_intensity` | Sharpening strength (adv.) | 0, 0.25, 0.5, 0.75, 1, 1.25, 1.5, 2 | live | 0x5b4 (no reader found) |
| `ssro_sample_count` | Screen-space samples | 1, 2, 4, 8 | live | 0x5b8 |
| `transfer_queues_enabled` | Transfer queues | off, on | live | 0x5c4 |
| `tree_quality` | Tree quality | QUALITY | live | 0x5c8 |
| `tree_tessellation_enabled` | Tree tessellation | off, on | live | 0x5cc |
| `imposter_quality` | Imposter quality | QUALITY | live | 0x5d0 |
| `vehicle_lod_bias` | Vehicle detail bias | -1, -0.5, 0, 0.5, 1 | live | 0x5d4 |
| `vehicle_max_texture_quality` | Vehicle texture limit | QUALITY | live | 0x5d8 |
| `vehicle_hd_count` | High-detail vehicles | 0, 1, 2, 3, 4, 6, 8 | live | 0x5dc |
| `volumetrics_lighting_quality` | Volumetric lighting quality | QUALITY | live + reset | 0x5e0 |
| `volumetrics_raymarch_resolution_unclamped` | Volumetric full resolution | off, on | live + reset | 0x5e8 |
| `water_lighting_quality` | Water lighting quality | QUALITY | live + reset | 0x5ec |
| `water_reflection_res_x` / `_y` | Water reflection width / height | 256..2048 / 128..1024 | live | 0x5f0 / 0x5f4 |
| `water_reflection_ssr` | Water screen-space reflection | off, on | live | 0x5f8 |
| `water_simulation_quality` | Water simulation quality | QUALITY | live + reset | 0x604 |
| `water_surface_wave_sim_quality` | Water wave simulation | QUALITY | live | 0x608 |
| `water_tessellation_quality` | Water tessellation | QUALITY | live | 0x60c |
| `weapon_max_texture_quality` | Weapon texture limit | QUALITY | live | 0x610 |
| `world_height_shadow_quality` | Height-map shadow quality | 0..3 | live | 0x614 |
| `map_msaa` | Map multisampling | off, on | live | 0x618 |
| `vrs_enabled` | Variable-rate shading | off, on | live | 0x619 |
| `timecycle_quality` | Time-of-day quality | QUALITY | live | 0x61c |
| `manual_mip_bias` | Texture level bias | -2, -1, -0.5, 0, 0.5, 1 | live | 0x620 |

The Controls page (mouse and keyboard) is not in `settings.ini`; it is saved to `bindings.ini`. See [[larp-hle - F10 settings menu]].

## Log messages
| Message (search text) | Meaning |
|---|---|
| `settings       <path> written with its defaults` | No file existed; a commented default was created |
| `settings: <path> not written (...), the defaults are used` / `not read (...)` | File could not be created or read (locked, UTF-16 with NUL bytes, permissions) |
| `settings.ini contains NUL bytes (expected UTF-8)` | The file was saved as UTF-16; re-save as UTF-8 |
| `settings: <path> line N: not a key = value line, ignored` | Junk line |
| `unknown key ..., ignored` / `is not a value of ...` | Typo in key or value; the allowed values are listed |
| `... is given at the launch (LARP_RESOLUTION), not in this file; ignored` | `resolution` cannot be set in the file |
| `settings: VAR=text is not a value this option takes, not used` | Bad environment value |
| `settings       <path>: N of M options set: ...; fixed by the environment: ...` | Start-up summary |
| `resolution     the title's output size this run: ...` | Which output size is used |
| `settings       the title's first settings apply: ours put in: ...` | What was written into the game's block at boot |
| `frame rate     the title's settings held a cap of X frames a second: made Y (LARP_FRAME_RATE)` | Launcher cap overrides the save |
| `ui layout      output WxH; the title's UI plane as it came: on ..., WxH` | UI plane as saved by the game |
| `ui layout      output WxH is not one of the title's sizes and no any-resolution patches are in ...` | Unlisted size fallback |
| `settings       given at once to the title's settings manager (thread N): ...` | A live change was handed to the game (`(no change)` if the game saw none) |
| `settings       menu: key A -> B, <when>; written to <path>` | An F10 change (logged by the menu) |
| `settings: menu choice not saved` (warn) | Save failed; nothing applied |
| HDR refresh lines | See section 11 |

## Performance
- `asking` is called once per game frame on a game thread; with nothing queued it costs two atomic loads (HDR step done, `QUEUED` false). Cheap.
- `applying` takes the `STATE` mutex and loops ~100 options; it runs at boot and once per committed change, not per frame.
- A live change allocates one 0x6F8-byte aligned buffer and calls the game's `set`. Changes on the restart list trigger a **frame reset**, a full rebuild of render targets: expect a visible hitch, and on an 8 GB card at 96% VRAM a brief extra memory spike (unsure).
- Saving does a re-read, a write, `sync_all` (a forced flush to the SATA SSD, typically a few ms to tens of ms) and a rename, on the input-polling thread **while holding the `STATE` mutex** (`crates/larp-hle/src/settings/menu.rs:243`, `:713`). `applying` and the HDR step lock the same mutex on game threads, so a save that coincides with an apply can stall it.
- The forced 4K UI plane (section 10) costs video memory and GPU fill on every non-4K output. Rough size: one 3840x2160 RGBA8 buffer is about 33 MB; the number of buffers in the UI set is not visible here (unsure), so 66-100 MB is a plausible range on the owner's 8 GB card.

## Risks, bugs and oddities
1. **UI plane forced to 3840x2160 at every non-4K output** (`crates/larp-hle/src/settings.rs:1187-1195`). Intentional (keeps the back-buffer budget and `larp-ultrawide` consistent), but on a 1080p, VRAM-bound card it is pure overhead. Confidence high that it happens; medium on the cost.
2. **Fsync under the global lock on the input thread** (`:432-451`, called at `menu.rs:713` inside the lock taken at `menu.rs:243`). Can stall `applying` for the save's duration. Confidence medium; only when changing a setting.
3. **UTF-16 settings.ini is rejected entirely** (`:420-423`): all defaults are used and every F10 save fails until the file is re-saved as UTF-8. The log explains it, but the menu only says "Could not save". Confidence high (tested).
4. **Small race window in `save`**: the "file unchanged" check (`:442`) and the rename (`:445`) are not atomic. A launcher write in between would be overwritten. Confidence low impact.
5. **Frame-rate cap menu choices are only 20/30/40/60** (`crates/larp-game/src/settings.rs:548`). At 15-25 real fps the owner cannot pick 25 or 45 in F10 (only via `LARP_FRAME_RATE`), and "0 = uncapped" (which `sync_interval` depends on) is not offered at all. Confidence high.
6. `hdr_step` depends on `larp_gpu::world_drawn_for` reaching 2 s; if the world never draws 2 s without a break (constant loading hitches) the HDR refresh never runs. Confidence medium, harmless.
7. A live change waits while the manager's pending/restart flag is set (`:1245-1253`); if the game kept one set, F10 changes would wait silently. Confidence low.
8. `give` calls a vtable slot by offset from the build's hook table (`:1329-1337`). Wrong offsets on another build would crash; guarded by the per-build `SettingsManager` table. Confidence low risk.
9. `env()` for `LARP_FRAME_RATE` accepts any integer 1..1000 (`:227-232`), so a cap the game was never tested with (e.g. 1000) is possible. Confidence low.

## How it could be improved
1. **[low-end] [visual]** Size the UI plane to the output (or 2560x1440) on 1080p instead of 3840x2160 (`crates/larp-hle/src/settings.rs:1187-1195`), with the matching change to `apps/larp` `backbuffer_budget`. Saves tens of MB of VRAM and 4K UI fill each frame. Impact medium-high on 8 GB cards, effort medium (must check HUD sharpness and `larp-ultrawide`).
2. **[stutter]** Do the file write and `sync_all` on a background thread after releasing the `STATE` lock; apply the change in memory first and report failure asynchronously. Impact low-medium (hitch only when changing settings), effort small.
3. **[low-end]** Add a "Low-end preset" action row to F10 that sets known-cheap values in one go: `ray_reconstruction = off`, `texture_detail = 1 level down`, `upscaler_mode = performance`, `draw_scale = 90%`, `crowd_density`/`traffic_density = 75%`, and conservative untested fields (`volumetrics_quality`, `rt_local_shadows`, `water_reflection_res_*`). Impact high for the target user, effort medium.
4. **[low-end] [stutter]** Offer more frame caps (25, 35, 45, 50) and an explicit "uncapped (0)" in `SETTINGS.frame_rate`; a cap just under the typical fps gives even pacing, which matters at 15-25 fps. Impact medium, effort small (table change in `larp-game`, the advisor's `HIGHEST_CAP` test).
5. **[pop-in]** Make `draw_scale` aware of driving: keep `lod_scale` at 100% but lower `grass_lod`/`small_cull_threshold` only, or expose a separate "distant detail" option, since lowering `lod_scale` worsens the pop-in the owner sees while driving. Impact medium, effort small.
6. **[maintainability]** Save the menu's numeric results in the file with a comment of the effect measured (e.g. VRAM delta) once measured, and promote measured Untested fields to Picture. Impact low, effort small each.
7. **[stability]** Accept UTF-16 settings.ini by transcoding on read (and writing back UTF-8) instead of refusing it. Impact low, effort small.

## Related
- [[larp-hle - F10 settings menu]]
- [[larp-hle - world tweaks (first person, crowd and traffic, rain height)]]
- [[larp-hle - crate overview]]
- [[larp-game - settings table]] (the `SETTINGS` definitions, `crates/larp-game/src/settings.rs`)
- [[larp-gpu - dlss]], [[larp-gpu - hdr]], [[larp-gpu - overlay and advisor]]
