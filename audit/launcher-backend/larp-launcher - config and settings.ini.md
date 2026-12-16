---
crate: larp-launcher
files:
  - launcher/src-tauri/src/config.rs (729 lines)
  - launcher/src-tauri/src/settings.rs (484 lines)
lines: 1213
tags: [audit, audit/larp-launcher, topic/launcher, topic/settings, topic/config]
aliases: [launcher-config.json, settings.ini, launch options, LaunchOptions, Config, game settings, picture settings, untested settings, atomic write, config migration, subrenderWorkers, dlssPreset, dlssInt8, mipBias, streamBudget, cardBudget, keptMipsMb, dstorageCacheGb, prepareMode, lazyPipelines, rt hardware, theme, language, 7952987A]
---
# Launcher settings: `launcher-config.json` and the game's `settings.ini`

**In one paragraph:** The launcher keeps two different settings files. **`launcher-config.json`** (in the launcher's base folder) holds the launcher's own choices: folders, "launch options" that become command-line flags and `LARP_*` environment variables for `vodka.exe`, theme and language. **`settings.ini`** (in `<data folder>/7952987A/`, `7952987A` being the game's title ID) holds the in-game graphics/gameplay overrides that the runtime reads and that the in-game F10 menu also edits. `config.rs` defines, validates, migrates and saves the JSON. `settings.rs` reads and rewrites the INI carefully, keeping the player's comments, unknown lines and F10 edits.

## At a glance
| | |
|---|---|
| Job | Define launch options and folder paths; validate them; migrate old configs; read/write `settings.ini` without destroying hand edits |
| Runs on | Command threads (bootstrap on a background thread; `save_config`/`save_settings` on the main thread) |
| Hot path? | No. Read at launcher start and before Play |
| Depends on | `crates/larp-game/src/settings.rs` (the list of game settings, pulled in with `#[path]`, `settings.rs:10-13`), [[larp-launcher - platform (Windows)]] (first-run paths, `migrate_core`) |
| Used by | [[larp-launcher - process runner]] (turns options into env vars), [[larp-launcher - app shell, locks and command table]], [[larp-launcher - hardware, CPU check and VRAM advisor]], [[larp-launcher - diagnostics report]], [[larp-launcher - updater]] |

## How it works

### `launcher-config.json`
**Structure** (`config.rs:193-205`): `paths`, `launch`, `theme`, `language`, `rememberWindowState` (plus a `linux` block on Linux). Every struct uses `#[serde(default)]`, so missing keys get defaults and unknown keys are ignored on read but **dropped on the next save** (tested, `tests_contract.rs:245-271`).

**Loading** (`Config::load`, `config.rs:243-279`):
1. `read_saved` reads the file, strips a UTF-8 byte-order mark (Notepad/PowerShell add one) and parses JSON. Missing file → `None` (`config.rs:228-241`).
2. If there is no file: check the base folder is usable and return first-run defaults from `platform::initial` (`config.rs:274-277`).
3. If there is a file, run **migrations**, saving silently if anything changed (`config.rs:251-271`):
   - `platform::migrate_core` → on Windows `migrate_core_exe` (`config.rs:509-534`): a saved `larp.exe` is replaced by a sibling `vodka.exe` if present; an empty or missing runner path becomes `vodka.exe` beside the launcher.
   - `subrenderWorkers` other than 0 is clamped into 5–8 (`config.rs:252-256`).
   - **`rt` is forced to `"hardware"`** (`config.rs:257-260`). So ray tracing "off" can never stick (see Risks).
   - Unknown launcher language → `auto`; unknown game language → `auto` (`config.rs:261-268`).
4. The old checkbox `dsPreferNative` is read only when the newer `dsInput` is absent (`config.rs:51-76`).

**Saving** (`Config::save`, `config.rs:281-290`): validate, pretty-print JSON plus newline, `atomic_write` (see below).

**Validation** (`Config::validate`, `config.rs:292-387`): console is `series-x` or `series-s`; resolution is `default` or one of the game's resolution choices; DLSS preset in `default, M, L, K, J, E, D, C, B, A`; DLSS INT8 mode in the list below; `rt` is `hardware` or `off`; languages from fixed lists (`config.rs:184-191`); mip bias finite; prepare mode `full|balanced|fast`; sub-render workers 0 or 5–8 ("Choose Auto to match your CPU or select 5 to 8 rendering threads."); stream/card budget ≥1 MB; DirectStorage cache cap not absurdly large; theme preset in `ember, obsidian, paper, zinc, chalk`; custom colours only for the 14 `THEME_TOKENS` and only `#rrggbb` (`config.rs:12-27`, `377-385`).

**Path checks** (`validate_path`, `config.rs:456-506`), used by every folder picker:
- `gameDir` must contain `game_scarlett_master.exe` (`GAME_EXE`, `config.rs:11`).
- `larpExe` must be an existing `.exe` and pass `validate_runner_target`: not the game exe, not `vodka-launcher.exe`/`larp-launcher.exe`, and not the running launcher itself, checked on both the given name and the resolved target (`config.rs:427-454`, issue #1456).
- `dataDir` must be writable and its `7952987A` subfolder must be creatable (`config.rs:415-423`).
- `cacheDir` must be writable; neither may be inside a source checkout (a folder containing `.larp-root`) (`config.rs:396-413`).
- `modsDir`, `shaderReplace`: empty or an existing folder. `bindings`: empty or an existing `.ini`. `mfgUnlocker`: empty or an existing `.dll`.
- All paths must be absolute (`config.rs:390-394`).

### `settings.ini` (game overrides)
**Where:** `<dataDir>/7952987A/settings.ini` (`settings.rs:150-152`).

**What settings exist:** the list `SETTINGS` lives in the game crate (`crates/larp-game/src/settings.rs`), compiled into the launcher with `#[path]` (`settings.rs:10-13`). The launcher shows every setting that is not "INI only" (`settings.rs:30-32`). For the UI, `definitions()` sends key, label, description, choices, the default detail, whether it is "advanced" (page `Untested`) and whether it is "launch only" (`settings.rs:34-46`). Examples seen in tests: `frame_rate`, `upscaler`, `upscaler_mode`, `ray_reconstruction`, `frame_generation`, `frame_warp`, `neural_rendering`, `neural_rendering_scale`, `first_person_fov` (70–120), `motion_blur`, `vehicle_hd_count`, `water_quality`, `depth_of_field`, `vignette`, `aim_vignette`, `dark_edges`, `heat_haze`, `taa`. See [[larp-game - settings]] for the full list and what each does in game.

**Reading** (`parse`, `settings.rs:73-91`): skip lines starting with `;`, `#` or `[`; split `key = value`; cut inline `;`/`#` comments (`settings.rs:48-55`); accept only known, non-launch settings; match a value by its text (case-insensitive) or by number within 0.0001 (so `upscaler_mode = 0.5` reads as `performance`) (`settings.rs:57-71`). A value equal to the default removes the key. The last line for a key wins.

**Writing** (`rewrite`, `settings.rs:165-286`, called by `save`, `settings.rs:288-296`):
1. Reject unknown keys, launch-only keys (e.g. `resolution`, which is passed as an env var instead) and invalid values (`settings.rs:167-177`).
2. Keep the BOM and the file's line ending style (CRLF for new files) (`settings.rs:179-186`).
3. For each existing line: if the key is changed and this is its **last** occurrence, rewrite the value in place keeping spacing and trailing comment (`settings.rs:217-232`); earlier duplicates and lines set back to default are reduced to their comment only (`settings.rs:233-242`); launch-only and default-valued lines are dropped but their comments kept; unknown keys and sections are kept untouched.
4. New keys are appended under the last `[picture]` or `[untested]` section, creating the section if needed (`settings.rs:248-280`).
5. Write only if the text changed (`settings.rs:292-294`).

### Atomic writes (shared by many features)
`atomic_write` = `stage_write` (create a temp file in the same folder, write, flush to disk) + `persist_staged` (rename over the target) (`settings.rs:101-148`). If Windows says "permission denied" (typically an antivirus or indexer holding the file for a moment) it retries **20 times, 25 ms apart** (~0.5 s total), re-running a caller-supplied check before each try so a concurrent edit (e.g. F10 in game) is not overwritten (`settings.rs:116-136`). Adapted from readmet3xt-lab/Beer-by-Foxhound (`settings.rs:105`).

## File by file
- **`config.rs`** — the `Config`, `Paths`, `LaunchOptions`, `Theme`, `PlayStationInput` types and defaults; load/migrate/save/validate; path pickers; runner-name safety; `larp.exe` → `vodka.exe` migration; tests for runner names, DualSense input migration, prepare mode, DLSS INT8 modes, language fallback, BOM handling, `rt` migration, legacy exe migration, round-trip of theme colours, and portable sub-folder discovery (`config.rs:536-729`).
- **`settings.rs`** — the bridge to the game's settings list, INI parse/rewrite, atomic write with retry; tests for the retry policy (`settings.rs:302-341`), concurrent-edit abort (`343-360`), FOV choices, Frame Warp and neural scale, upscaler mode by text or number, comment/section preservation with F10 edits, duplicate defaults, and screen-effect toggles (`settings.rs:362-483`).

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `Paths` | `config.rs:29-40` | gameDir, larpExe, dataDir, cacheDir, bindings, shaderReplace, modsDir |
| `LaunchOptions` | `config.rs:78-161` | All launch options and their defaults |
| `Config::load` / `read_saved` / `save` / `validate` | `config.rs:221-387` | Life cycle of `launcher-config.json` |
| `validate_path` | `config.rs:456` | Folder/file picker rules |
| `validate_runner_target` | `config.rs:427` | Never launch the game exe or the launcher as the "core" |
| `data_dir`, `writable_dir`, `absolute` | `config.rs:390-423` | Path sanity |
| `migrate_core_exe` | `config.rs:509` | `larp.exe` → `vodka.exe` |
| `definitions` | `settings.rs:34` | Settings list for the UI |
| `load` / `save` / `rewrite` / `parse` | `settings.rs:73-296` | `settings.ini` I/O |
| `atomic_write`, `stage_write`, `persist_staged` | `settings.rs:101-148` | Crash-safe file replacement |

## Settings and environment variables
Launch options (`launcher-config.json` → `launch`). "Becomes" shows what the runner passes to `vodka.exe` (from `process/environment.rs:344-486`, not in this note's files).

| Name | Default | Effect | Read at |
|---|---|---|---|
| `console` | `series-s` | Which console the game believes it is on (`--console`); Series S = lower internal resolution and memory | `config.rs:124`, `environment.rs:473` |
| `resolution` | `default` | Output resolution env var from the game setting definition; default = 1080p on Series S, 4K on Series X (per budget model) | `config.rs:125`, `environment.rs:344-347` |
| `skipIntro` | `true` | Adds `-skipToIIS` | `config.rs:126`, `environment.rs:483` |
| `streamBudget` / `cardBudget` | none | `--stream-budget` / `--card-budget` in MB (texture streaming / graphics card memory budgets) | `config.rs:127-128`, `environment.rs:474-481` |
| `keptMipsMb` | none | `LARP_KEPT_MIPS_MB` (how much of low-detail texture levels to keep resident) | `config.rs:129`, `environment.rs:462` |
| `ultimateEdition`, `viceCityPack` | false | `LARP_OWNED` with store IDs `9PN4LLBR8RCH`, `9PLVSSH8849X` | `environment.rs:397-406` |
| `dlssPreset` | `default` | `LARP_DLSS_PRESET` (A–M); NVIDIA's DLSS model letter | `environment.rs:394` |
| `dlssInt8` | `off` | `LARP_DLSS_INT8` + `LARP_DLSS_INT8_DIR`; modes `auto-precision, auto-performance, m-int8, m-perf, l-int8, l-perf` | `environment.rs:348-354` |
| `rt` | `hardware` | **Ignored**: the runner always sends `LARP_RT=hardware`; load forces it back to `hardware` | `config.rs:257`, `environment.rs:356` |
| `mipBias` | none | `LARP_MIP_BIAS` (negative = sharper textures, positive = blurrier and cheaper) | `environment.rs:367` |
| `subrenderWorkers` | 0 (auto) | `LARP_SUBRENDER_WORKERS` 5–8, or unset for auto | `config.rs:136`, `environment.rs:408-412` |
| `lazyPipelines` | false | `LARP_LAZY_PIPELINES` 0/1 (build pipelines on demand instead of up front) | `environment.rs:413-417` |
| `prepareMode` | `full` | Shader preparation mode `full / balanced / fast` | `config.rs:138`, `environment.rs:209` |
| `perfOverlay` | false | `LARP_PERF_OVERLAY` | `environment.rs:418-421` |
| `hidePipelineBanner` | false | `LARP_HIDE_PIPELINE_BANNER=1` | `environment.rs:422` |
| `autoMinimize` | true | Minimise the launcher when Play starts | `process/runner.rs:155` |
| `gameLanguage` | `auto` | `LARP_GAME_LANGUAGE` | `environment.rs:425` |
| `ultrawide` | false | `LARP_ULTRAWIDE` 0/1 | `environment.rs:357` |
| `disableNativeMods` | false | Turns off native mod loading | `environment.rs:361` |
| `allowTearing` | true | `LARP_NO_TEARING=1` when false | `environment.rs:428` |
| `vsync` | false | `LARP_VSYNC=1` | `environment.rs:431` |
| `asyncCompute` | true | `LARP_ASYNC_COMPUTE=0` when false | `environment.rs:434` |
| `weatherFix` / `rainFix` | false | `LARP_WEATHER_FIX` / `LARP_RAIN_FIX` (rain only for Play) | `environment.rs:437-444` |
| `gpuCrashDiagnostics` | false | `LARP_D3D12_DRED=1` (extra crash data, small GPU cost) | `environment.rs:373` |
| `dsInput` | `auto` | DualSense: `native` / `sdl` env vars | `config.rs:42-76`, `environment.rs:379-389` |
| `dsTriggers`, `dsTriggerStrength`, `dsLightbar`, `dsHaptics` | true, `strong`, `dynamic`, true | DualSense env vars | `environment.rs:447-461` |
| `dstorageCacheGb` | none | `LARP_DSTORAGE_CACHE_GB` (decoded asset cache cap) | `environment.rs:465` |
| `useMfgUnlocker`, `mfgUnlocker` | true, empty | Optional frame-generation unlocker DLL | `config.rs:157-158` |
| `theme.preset` / `theme.colors` | `ember` / {} | Launcher look | `config.rs:170-177` |
| `language` | `auto` | Launcher UI language | `config.rs:180-186` |
| `rememberWindowState` | true | Save window position | `config.rs:203-204` |
| `LARP_*` path env vars | unset | Seed first-run paths (platform code) | `tests_contract.rs:159-165` |
| Persist retry | 20 × 25 ms | Antivirus/indexer tolerance | `settings.rs:123`, `131` |

## Log messages
No `launcher.log` lines. User-visible validation errors include "Choose a console", "Choose a supported resolution", "Choose a supported DLSS preset", "Choose a supported DLSS INT8 mode", "Choose a ray tracing mode", "Choose a supported shader preparation mode", "Choose Auto to match your CPU or select 5 to 8 rendering threads.", "Stream budget must be a positive number of MB", "Invalid theme color …", "Select the folder containing game_scarlett_master.exe", "Check the VODKA core in Settings → Folders.", "That is the launcher itself…", "Choose a folder outside the LARP source tree", "Choose the data directory in Settings → Folders first.", "Unknown setting …", "… is a launch setting", "Invalid value for …", and "Replacing <path>" when an atomic write finally fails.

## Performance
- Tiny files; parsing is microseconds. Atomic write does an `fsync` (`settings.rs:146`), a few ms on a SATA SSD.
- Retry loop can block the calling thread for up to ~0.5 s if antivirus holds the file (`settings.rs:123-132`). `save_settings`/`save_config` run on the main thread, so the UI could stall that long in the worst case.
- Nothing here affects in-game frame time directly, but these options decide GPU load: `console`, `resolution`, `dlssPreset`, `mipBias`, `streamBudget`, `cardBudget`, `keptMipsMb` and the `settings.ini` upscaler/RT/frame-gen keys are the main levers for an 8 GB RTX 2070.

## Risks, bugs and oddities
1. **Ray tracing "off" is impossible from the launcher.** Validation accepts `rt: "off"` (`config.rs:331-334`) but every load rewrites it to `hardware` (`config.rs:257-260`), and the runner hard-codes `LARP_RT=hardware` anyway (`process/environment.rs:356`). Whether the runtime still supports a non-RT path is **(unsure)**. For a GPU-limited RTX 2070 this is the single biggest missing lever. Confidence high (that the launcher cannot turn it off).
2. **Silent migration saves.** Migration write errors are ignored (`config.rs:270`), so a read-only config is re-migrated every start without telling the user. Low impact. Confidence high.
3. **Loose numeric validation.** `mipBias` only needs to be finite (`config.rs:343-346`); `keptMipsMb` is not validated at all; budgets can be up to ~17 TB (`config.rs:355-363`). A typo could pass absurd values to the runtime. Confidence high, impact low–medium.
4. **Unknown keys are lost on save** (by design, tested). A newer launcher's settings vanish if an older one saves. Confidence high.
5. **`settings.ini` values cannot contain `;` or `#`** — both start a comment (`settings.rs:54`). Fine for current choices. Low.
6. **Sub-render workers limited to 5–8.** On a 6-core/12-thread CPU the runtime's own "auto" is used unless the player picks 5–8; 4 or fewer cannot be chosen (`config.rs:252-256`, `352-354`). Whether fewer would help on a 6-core is **(unsure)**.

## How it could be improved
1. **[low-end] [visual]** Revisit `rt`: if the runtime can render without hardware RT (or with a cheaper RT tier), stop forcing `hardware` (`config.rs:257-260`, `environment.rs:356`) and expose "RT off / low". On a Turing card where Ray Reconstruction alone cost 11–17 ms, this could be the largest frame-rate gain. Impact high (if supported), effort medium.
2. **[low-end] [pop-in]** Add a "Low-VRAM 8 GB" preset button that sets Series S, `upscaler_mode=performance`, `ray_reconstruction=off`, `frame_generation=off`, sensible `cardBudget`/`streamBudget`/`keptMipsMb` and a small positive `mipBias`, using the existing `save` paths. Impact high, effort small–medium.
3. **[stability]** Range-check `mipBias` (e.g. −2…+3), `keptMipsMb`, and budgets against the detected VRAM. Impact low–medium, effort small.
4. **[stutter]** Let advanced users try `subrenderWorkers` 3–4 on 6-core CPUs to leave cores for shader compilation and streaming threads; measure. Impact unknown, effort small.
5. **[maintainability]** Warn in the UI when a migration could not be saved (`config.rs:270`). Impact low, effort small.

## Related
- [[larp-launcher - app shell, locks and command table]]
- [[larp-launcher - process runner]] (turns these into env vars)
- [[larp-game - settings]] (definitions of every `settings.ini` key)
- [[larp-launcher - keybindings (bindings.ini)]] (also uses `atomic_write`)
- [[larp-launcher - hardware, CPU check and VRAM advisor]]
