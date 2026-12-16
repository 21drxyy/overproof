---
crate: larp (apps/larp)
files:
  - apps/larp/build.rs (251 lines)
  - apps/larp/build_support/shader_output.rs (30 lines)
  - apps/larp/tests/shader_output.rs (113 lines)
  - apps/larp/tests/untranslated_replacements.rs (126 lines)
lines: 520
tags: [audit, audit/apps-larp, topic/build, topic/shaders, topic/replacement-shaders]
aliases: [build.rs, dxc, replacement shaders, shader-replace, shaders/replace, target/shader-replace, nvidia-od, Blackwell -Od, VODKA_BUILD_ID, DXC, NUM_JOBS, .vodka-build, .interface, .views, cbvs, srvs, tsrvs, tuavs, LARP_SHADER_REPLACE]
---
# Build script and replacement shaders

**In one paragraph:** When `vodka.exe` is compiled, `build.rs` does three things: it exports the Agility SDK symbols (so Windows loads the newer D3D12 runtime), bakes a build id into the program, and compiles Overproof's **replacement shaders** — hand-written HLSL versions of some of the game's shaders that are used instead of the automatic translation — with Microsoft's `dxc` compiler. The tests check that the compiled shaders are staged where `vodka.exe` finds them, and that a replacement without its side files is refused (falling back to translation).

## At a glance
| | |
|---|---|
| Job | Build-time: exports, build id, compile/stage replacement shaders. Tests for staging and replacement rules |
| Runs on | The developer's machine during `cargo build` / `cargo test` |
| Hot path? | No (but the shaders it produces run on the GPU every frame) |
| Depends on | `dxc.exe` (Windows SDK or `DXC`), `shaders/replace/` sources |
| Used by | [[larp-gpu - shader_replace]] (loads `target/shader-replace/`), [[apps-larp - Agility SDK exports and Ultra GI range fix]] |

## How it works
### `build.rs`
1. **Exports** `D3D12SDKVersion` and `D3D12SDKPath` as DATA on MSVC (`build.rs:36-39`).
2. **Build id** (`build.rs:48-52`): `VODKA_BUILD_ID` (set by `scripts/build-release.ps1` to commit + nonce) or `dev`, embedded as `BUILD_ID` in `main.rs`; the release script checks the text so it never ships a stale exe.
3. **Replacement shaders** (`replacements`, `build.rs:183-251`):
   - Sources: `shaders/replace/<16 hex>.<stage>.hlsl`, stage = compute/pixel/vertex/mesh → profiles `cs_6_6/ps_6_6/vs_6_6/ms_6_6` (`build.rs:55-65`). A misnamed file fails the build (`build.rs:218-221`).
   - Side files `.views`, `.interface`, `.cbvs`, `.srvs`, `.tsrvs`, `.tuavs` are copied beside the output when newer (`build.rs:215`, `226-233`).
   - Output: `target/shader-replace/<name>.dxil`. Recompiled when missing or older than the source or any `*.hlsli`/`*.h` under `shaders/` (`build.rs:204-237`, `newest_include` `build.rs:72-81`).
   - Flags: `-T <profile> -E main -HV 2021 -O3 -Qstrip_reflect`, validation on (it writes the container hash native D3D12 needs) (`build.rs:107-120`). Written to `.dxil.part` then renamed so a reader never sees half a file.
   - **Special case:** `191ecaed66eea3b1.compute` is also compiled with `-Od` into `nvidia-od/` for affected NVIDIA Blackwell drivers (`build.rs:238-246`).
   - Compiler: `DXC` env var, else the newest Windows Kits `x64\dxc.exe`, else `dxc` on PATH (`build.rs:83-103`).
   - Parallel: up to `NUM_JOBS` clamped to 1..4 workers (`build.rs:156-181`), and a file lock `target/shader-replace.lock` so debug/release builds do not race (`build.rs:197-203`).
   - Any failure fails the build with the dxc error (`build.rs:249`).
4. **Staging** (`stage_replacements`, `build.rs:125-151`): the loader looks beside the exe and two folders up; for non-standard target layouts the files are also copied to `<profile>/shader-replace/` using `shader_output::stage`.

### `build_support/shader_output.rs`
`stage(dir, built)` (`shader_output.rs:7-30`) only updates a folder it created itself (marked by a `.vodka-build` subfolder); an existing folder without the marker (a user's custom shader pack) or a symlink is left alone and returns `false`. Files are copied only when different, via a temp file in the marker folder then rename.

## File by file
- **`apps/larp/build.rs`** — everything in "build.rs" above.
- **`apps/larp/build_support/shader_output.rs`** — the staging helper, shared with the tests by `#[path]`.
- **`apps/larp/tests/shader_output.rs`** — 3 tests: staging refreshes its own files but never touches a custom folder (`tests/shader_output.rs:8-29`); the built `vodka translate tests/` runs and staged files equal compiled ones (`tests/shader_output.rs:31-66`); a "promoted" replacement (`2dc364df5d3278b8.compute`) is refused unless all four side files (`cbvs/srvs/tsrvs/tuavs`) are present, and the log then points users to `VODKA-Setup.exe` / `vodka-win64.zip` (`tests/shader_output.rs:68-113`).
- **`apps/larp/tests/untranslated_replacements.rs`** — Windows only. Re-runs itself in a child with `LARP_SHADER_REPLACE` set (`tests/untranslated_replacements.rs:56-76`). Checks that `CS_ProjDecalResolve_Scalarized` (`e4a9f58e3acfcf7b`), whose translation can be refused on 32-lane-wave GPUs, gets its replacement *without* a translation only because its `.interface` file declares the extra inputs (group base at user-data 8, stride tables, an immediate sampler), at both view-heap limits (999,999 and 2,097,151); and that `1250dc0656b3c091`, which has no `.interface`, is not served that way (`tests/untranslated_replacements.rs:77-126`).

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `build_id` | `build.rs:48` | Bakes `VODKA_BUILD_ID` |
| `replacements` | `build.rs:183` | Compile + copy replacement shaders |
| `compile`, `compile_pending`, `dxc` | `build.rs:107`, `156`, `83` | dxc invocation |
| `stage_replacements`, `shader_output::stage` | `build.rs:125`, `shader_output.rs:7` | Put outputs where the exe finds them |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `VODKA_BUILD_ID` | `dev` | Build id in the exe | `build.rs:49-51` |
| `DXC` | newest Windows Kits dxc | Which compiler | `build.rs:84`, `190` |
| `NUM_JOBS` | 1 | Parallel dxc jobs (max 4) | `build.rs:161-166` |
| `LARP_SHADER_REPLACE` | build folder | (Runtime, read by larp-gpu) folder of replacements; used by tests | `tests/shader_output.rs:36`, `82`; `tests/untranslated_replacements.rs:59` |

## Log messages
Build warnings: `Cannot locate the profile folder from ...`, `Leaving custom shader folder intact: ...`. Build failure: `replacement shaders:` followed by each failed file. Runtime summary checked by tests: `shader replacements: folder read ... usable=N ... refused=N`.

## Performance
Build-time only. At run time, replacement shaders replace translated ones; they are `-O3` except the Blackwell `-Od` variant, which is slower on purpose for broken drivers. The RTX 2070 (Turing) is not Blackwell, so it uses the `-O3` one **(unsure how the runtime picks `nvidia-od`; see [[larp-gpu - shader_replace]])**.

## Risks, bugs and oddities
1. The `-O3` flag is passed explicitly and `-Od` only for one shader; any further driver workaround needs a code change here. Confidence high.
2. `newest_include` makes every shader recompile when any header under `shaders/` changes (`build.rs:234`) — correct but slow. Confidence high.
3. `cargo_binary_finds_compiled_replacements_without_an_override` silently passes when the staged folder has no marker (`tests/shader_output.rs:51-53`). Confidence high.
4. The file lock uses `std::fs::File::lock` (`build.rs:203`), which needs a recent Rust toolchain. Confidence medium.

## How it could be improved
1. **[low-end]** Add replacement shaders for the heaviest GPU passes measured on Turing (RTX 20-series) — e.g. a cheaper denoise or SSR variant selected only on low-end cards. This is the most direct way to cut GPU time without touching the translator. Impact potentially high, effort large.
2. **[maintainability]** Track dependencies per shader (dxc `-MD`) instead of "any header newer" to speed up builds. Impact low, effort small.
3. **[stability]** Make the "no marker" test case fail loudly in CI. Impact low, effort small.

## Related
- [[apps-larp - Agility SDK exports and Ultra GI range fix]]
- [[apps-larp - how vodka.exe starts and runs the game]] (`shader_replace::open` at `run.rs:50`)
- [[larp-gpu - shader_replace]], [[larp-shader - emit]], [[apps-larp - translate]]
