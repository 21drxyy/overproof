# Overproof

Overproof is a fork of [VODKA](https://github.com/skuza-oss/vodka), an Xbox Series compatibility layer for x64 Windows, tuned for lower-end PCs. It runs the title from a copy you supply and aims for steady frame pacing, less pop-in and sensible defaults on mid-range hardware such as an 8 GB RTX 20-series card and a 6-core CPU.

**This repository contains no original game files, game code, game assets, saves, caches or proprietary SDK binaries.** Supply your own copy of the Xbox Series title. The project is independent of the game's developer and publisher.

> **Status:** 0.1.0, the first release, based on VODKA 0.7.7. Early software: expect rough edges, and report what you find.

## Install

1. Download `Overproof-Setup.exe` from the [latest release](https://github.com/21drxyy/overproof/releases/latest) and run it. It installs for your user only, with optional desktop and Start menu shortcuts. Windows SmartScreen may warn about an unknown publisher, because the installer is not code-signed: choose **More info → Run anyway**.
2. Open Overproof, then **Settings → Folders → Game folder**: the folder of your own copy of the game.
3. **System:** install the runtimes it lists (the Direct3D 12 Agility SDK, DLSS and the others).
4. Press **Play**. The first start prepares the game's shaders and pipelines, which takes a while once; later starts are quick.

Coming from VODKA? You can point **Settings → Folders** at VODKA's data and cache folders to keep your saves and skip shader preparation.

## What Overproof changes

Work in progress and planned, in order. The full plan with sources is in [`audit/Improvement backlog.md`](audit/Improvement%20backlog.md).

1. **Measurement first:** real per-pass GPU timing, so every change is judged by numbers on the target hardware.
2. **Defaults for mid-range PCs:** frame generation only when the base frame rate can support it, a one-click low-end preset, more frame-rate caps, a HUD drawn at output size instead of 4K.
3. **Less pop-in and stutter:** compile pipelines for skipped draws first, keep distant textures from staying degraded at low frame rates, better use of RAM on 32-64 GB PCs.
4. **Lower GPU cost:** cheaper ray tracing on first-generation RT cores, keeping hot data in video memory on cards without Resizable BAR, better translated shader code.
5. **Hold my frame rate:** adjust crowds, traffic, draw distance and render scale live to hold a chosen frame rate.
6. **A simpler launcher** with presets matched to your PC and an advanced mode.

Done so far (details and measurements in [`OVERPROOF-CHANGELOG.md`](OVERPROOF-CHANGELOG.md)):

- **Hold my FPS:** thins crowds and traffic, then a little draw distance, live to hold a chosen frame rate.
- **Smoother frame pacing:** translator scheduling and memory allocator fixes cut stutters by almost half on the test PC.
- **Faster submission paths (opt-in while measured):** frames sent to the GPU in parts as they translate, and translation caches that keep what didn't change.
- **GPU time per effect on the F9 panel**, and a cache report in the log.
- Texture recovery timed in seconds instead of frames, a 16 GB decoded-archive cache on 64 GB PCs, and the launcher's own identity, theme, installer and update source.

## Code audit

[`audit/`](audit/) is an [Obsidian](https://obsidian.md) vault with about 270 notes documenting every backend source file: what each part does, how it works line by line, its switches and log messages, likely bugs, and how it could improve. Start at [`audit/00 Start here.md`](audit/00%20Start%20here.md).

## Requirements

- Windows 10 or 11 x64 and an x86-64-v3 CPU with AVX2.
- A Direct3D 12 GPU and driver with enhanced barriers, Shader Model 6.6, Resource Binding Tier 3 and 32-lane waves; hardware ray tracing requires DXR. NVIDIA GeForce RTX is the tested configuration; AMD Radeon RDNA 2 and newer is experimental.
- Microsoft Direct3D 12 Agility SDK 1.620.2 beside the executable; the launcher offers it, plus DLSS, FidelityFX, Streamline and SDL3 for the features you use.

## Build from source

Install Rust via rustup (the toolchain is pinned in `rust-toolchain.toml`), Visual Studio 2022 Build Tools with the C++ x64 workload and Windows SDK (which includes DXC), Node.js 24, pnpm 11 and WebView2.

```powershell
cargo build --release --locked -p larp     # the runtime
.\scripts\check.ps1                        # runtime and launcher checks
.\scripts\build-release.ps1 -SkipInstaller # portable package under dist\
```

See [`audit/build-and-loader/build - how to build and release Overproof.md`](audit/build-and-loader/build%20-%20how%20to%20build%20and%20release%20Overproof.md) for every command and option.

## License and credits

Overproof is licensed under **GPL-3.0-or-later**, as is VODKA. Third-party source retains its upstream notices. Each binary release is published with the complete corresponding source for that exact build. See [LICENSE](LICENSE).

Overproof is built on **[VODKA](https://github.com/skuza-oss/vodka)** by **skuza** and its contributors, and on the projects VODKA credits:

- **VIctory**, by Marvisak and contributors, provides the original Xbox Series compatibility layer. [VIctory](https://github.com/Marvisak/VIctory).
- **XCL**, by ivall and contributors, served as a reference for title behavior. The resulting fixes were written in VIctory's code. [XCL](https://github.com/ivall/xcl).
- **[@frizzynero](https://github.com/nerofrizzy)** (GitHub nerofrizzy) contributed the ideas and implementation behind the shader cache write fallback and opt-in sun-shadow tile packing adapted from [Whiskey v0.1.1](https://github.com/nerofrizzy/Whiskey/releases/tag/v0.1.1).
- **[oVolkra](https://github.com/skuza-oss/vodka/pull/991)** corrected the layout of 3D texture mip levels across depth blocks in VODKA and [LarpCity](https://github.com/larpcity/larp/pull/4123).
- **[wh0am-i](https://github.com/skuza-oss/vodka/pull/1314)** contributed the design for retaining warm pipeline lists across configurations.
- **[borxR](https://github.com/skuza-oss/vodka/pull/1324)** contributed save read size checks.
- **[YCX81](https://github.com/skuza-oss/vodka/pull/1327)** contributed launcher diagnostics for fatal missing imports.
- **[CreativeNa](https://github.com/skuza-oss/vodka/issues/1323)** reported a compiler compatibility problem in two replacement shaders.
- **[VGLALALA](https://github.com/VGLALALA/vodka-rdna/pull/63)** identified five pixel shaders for the optional Radeon discard workaround.
- **[geektechniquestudios](https://github.com/larpcity/larp/pull/2998)** developed the fog tile bounds fix, ported to VODKA by **[rinsrevenge](https://github.com/skuza-oss/vodka/pull/404)**.
- **Darner**, by TrustNo1 and contributors, provided mouse and keyboard bindings, 1:1 mouse look, map and menu hooks, and post-processing shader/hook strips (`depth_of_field`, `vignette`, `aim_vignette`, `dark_edges`, originally by way of VIda and ZiZc3's VI-Patch) ported from `v2026.12.04.01`. Darner also provided the benchmark baseline. [Darner](https://git.gtahub.st/TrustNo1/Darner).
- **larp (CNF build)** and its contributors provided the direct source base for VODKA. [CNF-larp](https://github.com/roystonfernz21/CNF-larp-GTA-6).
- **Community Enhanced larp** (`gamingwithhomie/larp`) and its contributors provided several ported correctness, stability, performance, and screen-effect toggles. [gamingwithhomie/larp](https://github.com/gamingwithhomie/larp).
- **VI-Ultrawide**, by outcome, provides ultrawide and any-resolution support with a scaled HUD (v0.1.9, built in as `crates/larp-ultrawide`). [outcome/VI-Ultrawide](https://github.com/outcome/VI-Ultrawide).
- **Universal MFG-Unlocker** (`dashdogy/MFG-Unlocker`), downloaded on demand with pinned SHA-256 verification, unlocks native Streamline DLSS Frame Generation on RTX 20/30/40 GPUs. [dashdogy/MFG-Unlocker](https://github.com/dashdogy/MFG-Unlocker).
- **OceanDrive**, by SpaYco and contributors (GPL-3.0), provided async PSO compilation, slow PSO stall diagnostics, the Series S native TAAU upscaler fallback, and automatic NVIDIA shader-heap profile setup. [OceanDrive](https://oceanport.site/SpaYco/OceanDrive).
- **Upstream `larpcity/larp`** contributors (GPL-3.0-or-later) provided dozens of ported CPU, GPU, DXR, shader and correctness improvements. [larpcity/larp](https://github.com/larpcity/larp).
- **GIMZZY** (`GimzzyLarpSrcV3.0.0`, GPL-3.0-or-later) provided the audio crackling fix suite, RAM and VRAM leak and settle-hitch fixes, GPU overlap and RT improvements, and `larp-shader` passes (`meshexact`, `interphigh`, `f16native`).
- **DropItLikeItsHot** (`RicerBoy/DropItLikeItsHot`), **MiniXS** (`Androtim/MiniXS`) and **Boxon** (`CaullenOmdahl/Boxon`), all GPL-3.0-or-later, provided `LARP_FILLED_LEVELS`, descriptor fixes, address-striped write tracking, hybrid frame pacing and the MMCSS worker boost.

VODKA's full changelog, kept as history, is in [CHANGELOG.md](CHANGELOG.md).
