---
tags: [audit/index]
aliases: [start, index, map of the code, home]
---
# Start here

This vault documents every part of Overproof's backend, a fork of VODKA 0.7.6, as of 15 December 2026. About 270 notes cover 539 source files and 113 replacement shaders; each note says what a part is, how it works line by line, its switches, its log messages, its bugs and how it could improve.

**Where to go:**
- **What to work on next:** [[Improvement backlog]]
- **Any `LARP_*` switch:** [[Settings and environment variables]]
- **Any player setting:** [[larp-game - settings (every player setting)]]
- **How the game starts:** [[apps-larp - how vodka.exe starts and runs the game]]
- **How to build:** [[build - how to build and release Overproof]]
- **Every agent's summary and top ideas:** [[Agent reports]]

## How the pieces fit

The game is the console's own program. VODKA loads it into a Windows process, answers its calls to the console's system libraries on the PC, and turns its console graphics work into Direct3D 12.

| Step | What happens | Start with |
|---|---|---|
| 1. Launch | The launcher sets about 60 environment variables and starts vodka.exe | [[larp-launcher - launch (game command line and environment)]] |
| 2. Load | vodka.exe maps the game's executable, binds its imports and patches its code | [[larp-loader - loading pipeline (prepare, map, bind, start)]], [[apps-larp - hooks (game code patches placed before start)]] |
| 3. System services | Files, memory, saves, input, audio and DirectStorage are emulated | [[larp-hle - crate overview]] |
| 4. Shaders | Console GPU programs are translated to PC shaders, optimised and cached; 94 are replaced by hand-written ones | [[larp-shader - crate overview]], [[shaders - how replacement shaders work]] |
| 5. Pipelines | Translated shaders become D3D12 pipelines, compiled by worker threads | [[larp-gpu - pipeline make (compile queue, workers and memory limits)]] |
| 6. Recording | The game's command lists are rewritten into D3D12 lists by translator threads | [[larp-gpu - list thin (deferred list translators)]], [[larp-gpu - draw (overview)]] |
| 7. Submission | Lists are submitted, memory is kept in sync, frames are presented | [[larp-gpu - host (submission and presents)]] |
| 8. Upscaling | DLSS, FSR or XeSS, Ray Reconstruction, frame generation | [[larp-gpu - Upscaling guide (modes, presets, render sizes, costs)]], [[larp-gpu - dlssfg (frame generation and pacing)]] |

## Topic guides

| Topic | Guide |
|---|---|
| Video memory | [[larp-gpu - video memory map (start here for VRAM)]] |
| Pop-in while driving | [[larp-hle - world streaming and pop-in (overview)]], [[larp-gpu - streamed textures (overview and pop-in guide)]] |
| Ray tracing | [[larp-gpu - rt (host ray tracing)]], [[shaders - catalogue of every replacement]] |
| In-game overlay and advisor | [[larp-gpu - overlay perf (F9 performance panel)]], [[larp-gpu - overlay advisor (Limiter, Perf Alerts, F11)]] |
| Controls | [[larp-hle - gameinput controls reference (every key, button and hotkey)]] |
| F10 menu | [[larp-hle - F10 settings menu]] |
| Updater and fork identity | [[larp-launcher - updater]] |

## Folders

| Folder | What it covers |
|---|---|
| larp-gpu | D3D12 translation: draws, memory, textures, ray tracing, upscalers, overlay (start: [[larp-gpu - crate overview]]) |
| larp-shader | Shader translation and optimisation (start: [[larp-shader - crate overview]]) |
| larp-hle | Console system services (start: [[larp-hle - crate overview]]) |
| apps-larp | vodka.exe itself |
| support-crates | Formats, game tables, ultrawide, small libraries |
| launcher-backend | The launcher's Rust side |
| build-and-loader | Executable loader, scripts, Linux, CI, docs |
| shaders | The replacement shaders |
| _meta | Note format, agent reports, raw helper reports |
