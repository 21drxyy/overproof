---
crate: larp (apps/larp, builds vodka.exe)
files:
  - apps/larp/src/main.rs (423 lines)
  - apps/larp/src/run.rs (629 lines)
  - apps/larp/Cargo.toml (53 lines)
lines: 1105
tags: [audit, audit/apps-larp, topic/startup, topic/command-line, topic/hooks-order]
aliases: [vodka.exe, vodka run, larp run, start-up sequence, startup order, launch sequence, command line, CLI, subcommands, vodka --execute, --stream-budget, --card-budget, --console, LARP_PROMPTS, LARP_PARACHUTE_GUARD, LARP_TITLE_DENOISERS, LARP_VIEW_LIMIT, mimalloc, allocator tuning, MIMALLOC_PURGE_DELAY, VODKA_BUILD_ID, LateDlls, LoaderLock, bvh_builder, dlss setup, prompts hook]
---
# How vodka.exe starts and runs the game

**In one paragraph:** `vodka.exe` is the program the launcher starts. `main.rs` reads the command line and picks a subcommand; the one that plays the game is `vodka run <game exe> --execute`. `run.rs` then does everything a console would do before the game's first instruction runs: it reads the game's executable, identifies the exact build by its hash, maps it into memory, connects every function the game asks Windows/Xbox for to Overproof's own replacements, sets up the virtual console drives, and then places dozens of "hooks" (small redirects inside the game's own code) that fix bugs, add features and feed the graphics layer. Only when every hook is in place does it start the game's main thread and wait for it to finish. The order matters: some steps must come before others, and several failures stop the run on purpose.

## At a glance
| | |
|---|---|
| Job | Command-line front end; the whole start-up of the game and the order of every hook |
| Runs on | The process's main thread (`larp-main`), once at start; `LateDlls::load` later on any game thread that calls `LoadLibrary` |
| Hot path? | No. Start-up only. But it decides which per-frame hooks exist, so it decides a lot of per-frame cost |
| Depends on | [[larp-loader - loader]], [[larp-hle - runtime]], [[larp-gpu - host]], [[larp-game - hooks]], [[larp-core - config and logging]] |
| Used by | The launcher (VILauncher / Overproof launcher) that starts `vodka.exe run ... --execute` |

## The start-up sequence, step by step

The numbers below are the order things happen in when the launcher starts the game. Each step links to the note that explains that part.

### Phase 1: the program itself starts (`main.rs`)
1. **Allocator tuning.** The whole program uses mimalloc (a fast memory allocator with a private heap per thread) instead of Windows' heap (`main.rs:33-35`). In a `diagnostics` build it is wrapped in a counting allocator from larp-gpu (`main.rs:37-39`). Before anything else, `tune_allocator` (`main.rs:66-72`, called at `main.rs:252`) sets two mimalloc defaults: freed pages are given back to Windows after 200 ms instead of 1000 ms (`mi_option_purge_delay` = 15) and pages are committed only when touched (`mi_option_page_commit_on_demand` = 40). These lower the "commit charge" (memory Windows promises the program). Only Rust's own allocations use mimalloc; the game's `malloc`, `XMemVirtualAlloc`, D3D12 and the driver do not (`main.rs:28-32`). The env vars `MIMALLOC_PURGE_DELAY` / `MIMALLOC_PAGE_COMMIT_ON_DEMAND` still win (`main.rs:62-64`).
2. **Logging starts** (`main.rs:253`) and a guard flushes the log however `main` ends (`main.rs:254-260`).
3. **CPU marker.** If the binary was built for x86-64-v3 (AVX2, BMI, FMA...), the text `VODKA-CPU:x86-64-v3;` is kept in the exe so the launcher can refuse to start it on older CPUs (`main.rs:263-276`). The owner's Ryzen 5 5600G supports v3.
4. **Build identity logged**: `vodka build` with version and `VODKA-BUILD-ID:<id>;` (`main.rs:74-77`, `main.rs:278-282`). The id comes from `build.rs` (see [[apps-larp - build script and replacement shaders]]).
5. **Profiler hookup**: the thread is named `larp-main` and, in a Tracy build, waits for the profiler (`main.rs:283-284`).
6. **Command line parsed** with clap (`main.rs:285-288`). A bad command line flushes the log then exits.
7. For `run --execute` only: **ultrawide and mods first** (`main.rs:356-359`): `mods::start_ultrawide` then `mods::load_mods` — see [[apps-larp - mods loader and ultrawide]]. Mods' `DllMain`s therefore run before the game is even read from disk.
8. `run::run(...)` (`main.rs:360`).

### Phase 2: read, identify and map the game (`run.rs:24-72`)
9. **Wait for a previous copy** of the game that relaunched itself to exit (`run.rs:25`, `larp_hle::modules::lifecycle::wait_for_previous`).
10. **Config** (`LARP_GAME_DIR`, `LARP_CACHE_DIR`, `LARP_DATA_DIR`) loaded (`run.rs:26`).
11. **Read the exe** whole into memory and `larp_loader::prepare` it (`run.rs:27-28`). Its BLAKE3 hash picks the build: `build <label> (<hash>)` or `build unknown` is printed (`run.rs:29-33`). Every later hook looks up its addresses by this hash ([[larp-game - hooks]]).
12. **Ultra GI table fix** on retail 1.0.2.1 only: the prepared copy's Ultra reflection ranges are repaired (`run.rs:37-46`). See [[apps-larp - Agility SDK exports and Ultra GI range fix]].
13. **Cache folders**: `images` (mapped copies), `shaders` (the translated shader disk cache) and `dstorage` (DirectStorage decoded results) under the cache dir (`run.rs:47-52`). The **replacement shaders** folder is opened before the game starts (`run.rs:50`); an error here stops the run.
14. **Map the game** (`run.rs:53`, `larp_loader::load`). The loader writes a mapped copy to the `images` cache and maps the program from it.
15. **Watchdog heartbeat**: the game's own watchdog is fed while a draw waits for its pipeline (`run.rs:56-58`), so long first-time shader compiles do not trip the game's "hung" detector.
16. **Free the two file copies** (`run.rs:63-64`). The comment says each is 114.7 MB for this title, so about 229 MB of RAM is given back here.
17. Register the main image, its path and the game's command-line arguments (`run.rs:65-67`); print `mapped at`.

### Phase 3: console environment (`run.rs:73-106`)
18. **Import resolver**: `HostPolicy::default()` lets some calls go straight to real Windows ("host pass-through"); `--strict` turns that off (`run.rs:73-77`).
19. **Title identity** from `MicrosoftGame.config` beside the exe (`run.rs:81-83`). Missing file = title id 0 and no storage quota. Save storage folder = `<data dir>/<id>/storage` (`run.rs:84`).
20. **Virtual drives**: the game folder becomes `G:`, a temp folder `<data dir>/<id>/temp` becomes `T:` (`run.rs:92-94`).
21. **Console model**: Series X (default) or Series S (`--console`), which changes the device type and memory the game sees (`run.rs:96-100`).
22. **Card memory budget** from `--card-budget MB` (`run.rs:101`, `larp_hle::cardmem::ask`) — lets you pretend the card is smaller. See [[larp-hle - cardmem]].
23. **Game DLLs** beside the exe are mapped (`run.rs:102-106`).
24. **Imports bound** for each DLL then the exe; each prints `bound <name>: N hle, N host, N title, N missing`, and each missing function `missing dll!symbol` (`run.rs:108-132`). `--unimplemented trap` (default) makes a missing function stop the game when called; `zero` returns 0.
25. Without `--execute`, stop here (`run.rs:133-136`). This is a useful "dry run" that shows what is missing.

### Phase 4: before any game code (`run.rs:137-279`)
26. **Low 4 GB cushion** reserved so driver/upscaler start-up cannot take the address range the game's 32-bit graphics heap needs (`run.rs:139`).
27. **No sleep / no screensaver** while playing: `SetThreadExecutionState(ES_CONTINUOUS|ES_SYSTEM_REQUIRED|ES_DISPLAY_REQUIRED)`, undone by a guard when `run` returns (`run.rs:142-167`).
28. **Button prompts** (keyboard key caps, PlayStation symbols or stock Xbox) (`run.rs:171-248`). `LARP_PROMPTS` wins (`off/xbox/none/0`, `playstation/ps/dualsense`, `keys/keycaps/keyboard/kb`, `auto`), else `Prompts` in `bindings.ini`. In `auto` a live picker follows the last input device (`run.rs:209-217`). The hook is placed in the game code ([[larp-game - prompts]]).
29. **DualSense** triggers, rumble, light bar hooks; released when `run` returns (`run.rs:252-259`).
30. **Thread placement** starts before any game thread exists (`run.rs:261`) — which cores game threads run on ([[larp-hle - placement]]).
31. **Settings file** loaded before the hooks that read it (`run.rs:263`) ([[larp-hle - settings]]).
32. **Crash reporting**: crash reports, optional parachute-mission guard (`LARP_PARACHUTE_GUARD=1`, `run.rs:265-271`), `crashes.log` next to the temp folder (`run.rs:272`), host aborts, saving pipelines when the console window closes, console timers, and stack dumps when the game stalls for good (`run.rs:264-277`). `diagnostics` builds also schedule stack dumps and an audio timing probe (`run.rs:500-504`).

### Phase 5: hooks into the game's code, in this exact order (`run.rs:280-325`)
Every item looks up this build's addresses by hash and is skipped (with a log line) on an unknown build, unless noted as fatal.

| # | Line | Hook | Note |
|---|---|---|---|
| 33 | `run.rs:281` | **Extra recording threads + LPT scheduler + lighting split** — must be first, because it re-aims game instructions at moved arrays and a later detour's copied instructions would not follow | [[apps-larp - subrender (extra recording threads, LPT scheduler, lighting split)]] |
| 34 | `run.rs:282`, `run.rs:356-387` | Ray-tracing structure builder (`XboxBvhBuilder.dll`) imports → host DXR, only if all four imports are bound and both memory detours placed | [[apps-larp - hooks (game code patches placed before start)]] (`bvh_memory`), [[larp-gpu - bvh]] |
| 35 | `run.rs:283-290` | constant buffer 256-byte alignment; GPU fence wait (WaitOnAddress); spatial audio fallback; audio mix unlock; heap/alias pool capacities + back-buffer budget; range allocator lock | [[apps-larp - hooks (game code patches placed before start)]] |
| 36 | `run.rs:291` | **pieces** (streamed buffer pieces) — **fatal on error** | [[apps-larp - pieces]] |
| 37 | `run.rs:292` | **stream pager** replaced by the layer's allocator, with `--stream-budget` — **fatal on error** | hooks note, [[larp-gpu - pager]] |
| 38 | `run.rs:293` | **mips** (texture mip streaming) — **fatal on error** | [[apps-larp - mips]] |
| 39 | `run.rs:294` | streamed chunks become "final" for host copies | hooks note |
| 40 | `run.rs:295-297` | mouse-look, vehicle controls, native actions | [[larp-hle - mouselook]], [[larp-hle - vehicle]] |
| 41 | `run.rs:298-303` | render phases (profiling/priority), wait for pipelines at render-phase creation, Reflex ticks, global tables lock, descriptor table fills, write-combined heap events | hooks note |
| 42 | `run.rs:304`, `run.rs:395-464` | **Upscaler**: FidelityFX imports answered by DLSS/FSR/XeSS, frame generation camera | see "Upscaler set-up" below |
| 43 | `run.rs:308` | **GPU device required** — if the D3D12 device failed, stop now with the real error (**fatal**) | [[larp-gpu - host]] |
| 44 | `run.rs:309`, `run.rs:466-497` | optional title denoiser patches (`LARP_TITLE_DENOISERS`) | below |
| 45 | `run.rs:310-317` | freed view slots, texture-detail band choice, settings apply, first person (+FOV), turn limit, population sliders, aim vignette, rain height range | hooks note, [[apps-larp - first-person FOV]] |
| 46 | `run.rs:318-320` | weather, rain, copyback (copyback **fatal on error**) | [[apps-larp - weather]], [[apps-larp - rain]], [[apps-larp - copyback]] |
| 47 | `run.rs:321-325` | mip counts (adaptive mip limits), speech logging (diagnostics), video planes, heap events | hooks note, [[apps-larp - heap events]] |

### Phase 6: run the game (`run.rs:326-346`)
48. **Late DLL loader** registered: any DLL the game loads itself with `LoadLibrary` (for example its upscaler behind the FidelityFX loader) comes to `LateDlls::load` (`run.rs:326-336`, `run.rs:511-599`).
49. **Main thread spawned** on the placement's title cores (`run.rs:338`) and joined (`run.rs:339-341`). From here the game runs; `run` just waits.
50. On exit: **saves drained** (`run.rs:344`) because a direct return from the entry point skips the CRT exit hook; `title exited with <code>` printed. Then guards run: DualSense released, sleep inhibition cleared, log flushed.

## Upscaler set-up (`run.rs:389-464`)
- `LARP_UPSCALER=off` (read in `larp_hle::dlss::wanted`) → only the Series S fallback detour is placed so the game's FSR4 path falls back to its own TAAU (`run.rs:398-403`).
- Otherwise checks, in order: this build has upscaler hooks (`run.rs:409-412`); the four imports `ffxCreateContext/ffxDestroyContext/ffxDispatch/ffxQuery` from `amd_fidelityfx_loader_xbox` are bound (`run.rs:413-422`); then DLSS, FSR and XeSS are each prepared separately (`run.rs:425-440`) — one missing does not block the others. None ready → fallback and `dlss not used: none of DLSS, FSR and XeSS is there`.
- Then the four imports are redirected to the layer (`run.rs:449-452`) and the game's upscaler pick is detoured (`run.rs:453`, see hooks note). If placed: the frame-generation camera source is connected and DLSS-G / AMD frame generation prepared (`run.rs:454-462`).
- Returns "Ray Reconstruction active at start" (`run.rs:463`) — but that value is **ignored** by `apply_denoiser_patches` (parameter `_rr_active`, `run.rs:466`).

## Title denoisers (`run.rs:466-497`)
By default the game's own reflection and shadow denoisers stay on even with Ray Reconstruction, because turning the reflection filters off caused red/salmon car-window reflections and 16-34% GPU regressions in reflective scenes (`run.rs:472-476`). `LARP_TITLE_DENOISERS=0` patches out both filters and histories; `=reflections` only the filters (`run.rs:477-483`). Each patch checks the expected bytes first (`run.rs:488`).

## Late DLL loading and the loader lock (`run.rs:511-629`)
`LateDlls::load` imitates Windows' `LoadLibrary`: under a re-entrant lock shaped like the Windows loader lock (`LoaderLock`, `run.rs:603-629`), it returns an already-mapped image, or maps the DLL and the game DLLs it needs, binds them against everything mapped so far, makes them visible, then runs each `DllMain` (`run.rs:536-578`). If a `DllMain` fails, everything this load attached is detached in reverse and unmapped (`run.rs:580-596`), as Windows does.

## File by file
- **`apps/larp/src/main.rs`** — the allocator choice and tuning, the CLI definition (`Command` enum, `main.rs:90-236`), the dispatch in `main()` (`main.rs:250-369`), `vodka config` (`show_config`, `main.rs:371-387`, prints the three paths and a `POLICY VIOLATION` line if one is inside the repository), `default_paths` (`main.rs:390-397`, falls back to `LARP_GAME_DIR`), and two tests that `nvprofile` also answers to `nv-profile` and that the alias shows in `--help` (`main.rs:399-423`).
- **`apps/larp/src/run.rs`** — `run()` (the whole sequence above), `bvh_builder`, `dlss`, `apply_denoiser_patches`, `diagnostics`, `title_dll` (DLLs the host or runtime provide are never taken from the game folder, `run.rs:507-509`), `LateDlls`, `LoaderLock`. It includes `gi_ultra.rs` as a sub-module (`run.rs:7-8`). No tests.
- **`apps/larp/Cargo.toml`** — package `larp` version 0.7.6, binary name `vodka`, dependencies on every larp crate, and features: `replay` (offline replay tools), `diagnostics` (debug logs, stack dumps, host debug layer, counting allocator), `tracy` (profiler), `aftermath` (NVIDIA crash dumps, `LARP_AFTERMATH`).

## The subcommands (`main.rs:90-236`)
| Command | What it does | Note |
|---|---|---|
| `run <exe> [--execute] [--console series-x/series-s] [--stream-budget MB] [--card-budget MB] [--strict] [--unimplemented trap/zero] [-- args]` | Plays the game (above) | this note |
| `inspect <file> [--imports] [--exports]` | Summary of one PE file | [[apps-larp - inspect and census tools]] |
| `census [paths] [--strict] [--missing]` | Which imported functions are covered | same |
| `lib-exports <lib> [--list]` | What an import library describes | same |
| `shader-info [paths] [--verbose] [--disasm]` | Find shader containers | [[apps-larp - shader]] |
| `translate [paths] [--validate] [--pipelines] [--list] [--jobs N]` | Run every shader through the translator. `LARP_VIEW_LIMIT=<n>` translates as if the host view heap were capped (`main.rs:323-327`) | [[apps-larp - translate]] |
| `prepare-shaders [paths] [--pipelines] [--prepare-mode fast/full] [--jobs N]` | Pre-warm the gameplay shader cache with the same device limits and cache key as `run` (`main.rs:181-195`, `333-344`) | [[apps-larp - translate]] |
| `config` | Show and check the three paths | this note |
| `nvprofile` / `nv-profile` | Put NVIDIA's shader heap setting into this program's driver profile; exit 0 set, 1 failed, 2 needs admin, 3 nothing to do (`main.rs:230-235`, `363-367`) | [[larp-hle - nvprofile]] |
| `replay-tables`, `replay` | Only with the `replay` feature: offline replays of captured descriptor tables / HDR sharpening | [[larp-gpu - tablefill]], [[larp-gpu - sharpen]] |

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `HEAP` | `main.rs:33-39` | Global allocator: mimalloc (counting wrapper in diagnostics) |
| `tune_allocator` | `main.rs:66-72` | Purge delay 200 ms, commit on demand |
| `BUILD_ID` | `main.rs:77` | `VODKA-BUILD-ID:<id>;` kept in the exe |
| `Cli`, `Command` | `main.rs:79-236` | Command-line definition |
| `run::run` | `run.rs:10-347` | The whole start-up |
| `bvh_builder` | `run.rs:356-387` | All-or-nothing hook of the 4 ray-tracing builder imports |
| `dlss` | `run.rs:395-464` | Upscaler and frame generation set-up |
| `apply_denoiser_patches` | `run.rs:466-497` | `LARP_TITLE_DENOISERS` patches |
| `title_dll` | `run.rs:507-509` | Which DLLs may be loaded from the game folder |
| `LateDlls::load` | `run.rs:528-598` | The game's own `LoadLibrary` |
| `LoaderLock::hold` | `run.rs:610-628` | Re-entrant one-thread-at-a-time lock |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `--execute` | off | Without it, stop after binding imports | `main.rs:205-207`, `run.rs:133` |
| `--console` | `series-x` | Console model the game sees | `main.rs:209-210`, `run.rs:96-99` |
| `--stream-budget MB` | none | Target for lowering texture/geometry streaming categories | `main.rs:211-216`, `run.rs:292` |
| `--card-budget MB` | none | Treat the card as having at most this much memory | `main.rs:217-221`, `run.rs:101` |
| `--strict` | off | No host pass-through | `run.rs:73-77` |
| `--unimplemented` | `trap` | Missing import: trap or return zero | `run.rs:108-111` |
| `LARP_GAME_DIR`, `LARP_CACHE_DIR`, `LARP_DATA_DIR` | from config | Game, cache and data folders | `run.rs:26`, `main.rs:371-397` |
| `MIMALLOC_PURGE_DELAY`, `MIMALLOC_PAGE_COMMIT_ON_DEMAND` | 200 / 1 (set by code) | Override the allocator tuning | `main.rs:62-72` |
| `LARP_VIEW_LIMIT` | unset | `translate` only: act as a host with a capped view heap | `main.rs:325-327` |
| `LARP_PROMPTS` | unset (use `bindings.ini`) | Button prompt style | `run.rs:174-193` |
| `Prompts` in `bindings.ini` | `auto` (unsure) | Same, when env var is unset | `run.rs:187-192` |
| `LARP_PARACHUTE_GUARD` | off | `1` enables the parachute mission guard | `run.rs:265` |
| `LARP_UPSCALER` | on | `off` keeps the game's own upscaler | `run.rs:398` (via `larp_hle::dlss::wanted`) |
| `LARP_TITLE_DENOISERS` | keep denoisers | `0` = remove filters + histories, `reflections` = filters only | `run.rs:470-483` |
| `VODKA_BUILD_ID` | `dev` | Build id baked in at compile time | `main.rs:77`, `build.rs:48-52` |

## Log messages
| Message | Meaning |
|---|---|
| `vodka build` (with `version`, `build`) | First line of every run |
| `build <label> (<hash>)` / `build unknown (<hash>)` | Which game build was recognised. "unknown" means almost every hook below will be skipped |
| `reflections: restored finite Ultra GI ranges in the prepared image` / `unrecognized GI table` | Ultra GI fix applied or skipped |
| `bound <name>: N hle, N host, N title, N missing` and `missing dll!fn` | Import binding summary; missing ones trap if called |
| `title dll <name> at 0x... (loaded by the title)` | A DLL the game loaded later |
| `prompts live auto ...: hook placed` / `prompts Keyboard key caps: hook placed` | Button prompt hook result |
| `parachute mission guard enabled/unavailable` | `LARP_PARACHUTE_GUARD=1` result |
| `hook: none for the ray-tracing structure builder: ...` | Host ray tracing of the game's BVH not set up; no ray-traced structures get built |
| `dlss <name>: <line>` / `dlss <name> not there: <why>` / `dlss not used: <why>` | Upscaler readiness |
| `dlss LARP_TITLE_DENOISERS=...: patched N title denoiser site(s)` | Denoiser patches applied |
| `title exited with <code>` | Clean end |

Note: `println!` lines go to standard output; whether the launcher copies them into launcher.log is **(unsure)** — the `tracing::` lines go through `larp_core::logging`.

## Performance
- Start-up only; nothing in these two files runs per frame except `LateDlls::load` (rare) and the prompt picker closure (`run.rs:209-217`, called by the game's prompt hook — cheap).
- Freeing the prepared and original copies (`run.rs:63-64`) returns about 229 MB of RAM.
- mimalloc tuning lowers commit charge; with 64 GB RAM this barely matters on the owner's PC.
- The real per-frame cost is in what gets installed. The most important per-frame features for a GPU-limited 6-core PC are the recording threads (which also **turn off the game's async compute**), the fence wait, the texture band choice and the upscaler hooks. See the linked notes.

## Risks, bugs and oddities
1. **Ray Reconstruction flag ignored.** `dlss()` returns whether RR is active (`run.rs:463`) and `apply_denoiser_patches` takes it as `_rr_active` but never uses it (`run.rs:466`). Not a bug today (the comment explains why denoisers stay on), but an unfinished hook. Confidence high.
2. **`LoaderLock::hold` is not panic-safe.** If `f()` panics (`run.rs:620`), the owner/count is never reset and every other thread calling `LoadLibrary` waits forever (`run.rs:615-617`). Low likelihood, high impact (hang instead of crash report). Confidence medium.
3. **Mods load before the previous process has exited.** `mods::load_mods()` runs in `main.rs:358` before `wait_for_previous()` at `run.rs:25`. A mod that grabs a shared resource could clash with a relaunching game. Confidence low.
4. **Three fatal steps sit in the middle of the hook list** (`run.rs:291-293`, `run.rs:308`, `run.rs:320`): an unknown build or one changed byte stops the game rather than running without the feature. Deliberate, but it means a game update blocks play entirely until tables are updated. Confidence high.
5. `larp_game::identify(&hash)` is computed three times (`run.rs:30`, `run.rs:197`, `run.rs:467`) — harmless.

## How it could be improved
1. **[low-end] [visual]** Use the ignored RR flag: when Ray Reconstruction is active *and* the PC is GPU-limited, offer an opt-in preset that turns off only the title's shadow-history denoiser (not reflections) and measure. RR costs 11-17 ms on the owner's PC; the title denoisers are a second, overlapping cost. Impact medium, effort small (A/B test needed).
2. **[low-end]** Add a start-up "low-end profile" switch here (one place) that sets the recommended env vars for an 8 GB / 6-core PC (for example `LARP_SUBRENDER_WORKERS=5` to keep async compute, a `--card-budget` a bit under 8 GB, a lower `--stream-budget`). Today these are scattered across crates. Impact medium, effort small.
3. **[stability]** Make `LoaderLock::hold` release on unwind (a drop guard). Impact low, effort small.
4. **[stability]** Downgrade `pieces`, `mips` and `copyback` failures to warnings with the feature off, where safe, so a minor table mismatch does not block play. Impact medium (for future game patches), effort medium.
5. **[maintainability]** Write the hook order as a table with "must come before" reasons (as the comments at `run.rs:280` and `run.rs:262` do) and assert it in a test. Impact low, effort small.
6. **[stutter]** Log the time each hook group takes at start-up (one line), so slow starts can be traced. Impact low, effort small.

## Related
- [[apps-larp - hooks (game code patches placed before start)]]
- [[apps-larp - subrender (extra recording threads, LPT scheduler, lighting split)]]
- [[apps-larp - mods loader and ultrawide]]
- [[apps-larp - first-person FOV]]
- [[apps-larp - Agility SDK exports and Ultra GI range fix]]
- [[apps-larp - inspect and census tools]]
- [[apps-larp - build script and replacement shaders]]
- [[apps-larp - pieces]], [[apps-larp - mips]], [[apps-larp - copyback]], [[apps-larp - weather]], [[apps-larp - rain]], [[apps-larp - heap events]], [[apps-larp - translate]], [[apps-larp - shader]]
- [[larp-loader - loader]], [[larp-hle - runtime]], [[larp-hle - placement]], [[larp-hle - settings]], [[larp-gpu - host]], [[larp-gpu - dlss]], [[larp-game - hooks]]
