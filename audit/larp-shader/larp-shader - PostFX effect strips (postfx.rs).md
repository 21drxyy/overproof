---
crate: larp-shader
files:
  - crates/larp-shader/src/emit/postfx.rs (993 lines)
lines: 993
tags: [audit, audit/larp-shader, topic/postfx, topic/settings, topic/shader-translation]
aliases: [screen effects, vignette, dark edges, dark screen edges, screen gradient, postfx_grad, depth of field, DOF, circle of confusion, CoC, heat haze, heat shimmer, LARP_VIGNETTE, LARP_DARK_EDGES, LARP_DEPTH_OF_FIELD, LARP_HEAT_HAZE, LARP_TEST_HEATHAZE_DIR, Strips, with_postfx_strips, postfx_strips_for, F10 screen effects]
---
# PostFX effect strips: turning off vignette, dark edges, depth of field and heat haze

**In one paragraph:** Four optional "screen effects" the game draws can be switched off in the F10 menu or by environment variable: the **vignette** (darkened picture corners), the **dark screen edges** (a top-to-bottom and left-to-right colour gradient that darkens the edges, stronger at night), **depth of field** (blur of things out of focus) and **heat haze** (shimmering distortion above hot surfaces). The game has no PC setting for them, so Overproof edits the game's own shader machine code *before* translating it: it searches each shader for one exact instruction pattern and overwrites a few 4-byte words (turn a conditional branch into an always-taken one, turn a multiply by the gradient into a multiply by 1.0, turn a blur-radius clamp into "radius 0"). A shader that does not match exactly is left alone. The code was ported from Darner (GPL-3.0), which ported it from VIda; see `postfx.rs:1-21`.

## At a glance
| | |
|---|---|
| Job | Patch console shader code so chosen screen effects are skipped |
| Runs on | Shader translation threads; once per shader at translation; the choice is read once at the first translation |
| Hot path? | No. `postfx_strips_for` is a cheap byte scan run for every shader while any effect is off (`postfx.rs:522`) |
| Depends on | `crate::gfx10` decoder, `super::by_hash::code_rules`, `crate::native_programs` |
| Used by | `crates/larp-shader/src/emit/mod.rs:639` (`postfx::apply` inside `translate_for_host`); `crates/larp-gpu/src/shader_cache.rs:421-542` (cache key and scope); settings in `crates/larp-game/src/settings.rs:701-776` |

## How it works

### Turning the switches into a per-thread value
1. Settings (`larp-game/src/settings.rs:701-776`) call `ask_depth_of_field` / `ask_vignette` / `ask_dark_edges` / `ask_heat_haze` in `larp-gpu/src/shader_cache.rs:458-480`. These are **read once at the first translation** (`postfx_asked`, `shader_cache.rs:510-531`); changing them later logs a warning and needs a restart (`shader_cache.rs:482-493`).
2. For each shader container, `postfx_strips` (`shader_cache.rs:536-542`) calls `postfx_strips_for` (`postfx.rs:519-568`), which returns only the effects that would *actually change* this shader. That value goes into the shader-cache key, so stripped and unstripped translations are cached separately (`shader_cache.rs:421`, `431-437`).
3. The translation runs inside `with_postfx_strips(strips, ...)` (`postfx.rs:61-70`), which sets a **thread-local** `STRIPS` (`postfx.rs:43-53`) and puts the old value back on return or panic (a drop guard, `postfx.rs:62-68`).
4. `translate_for_host` calls `postfx::apply` (`emit/mod.rs:639`, `postfx.rs:509-514`), which computes `patches` (`postfx.rs:488-506`) from the original code and writes each `(byte offset, new word)` into `native.code`.
5. **Programs with a by-hash code rule are never stripped** (`ruled`, `postfx.rs:482-484`; checked in `patches` at `postfx.rs:490` and in `postfx_strips_for` at `postfx.rs:556-557`), because that rule is keyed to the unmodified code.

### Cheap pre-filter (`postfx_strips_for`, `postfx.rs:519-568`)
Before decoding, the raw container bytes are searched for names:
- composite: container ≤ 16 384 bytes and contains `Composite` (`postfx.rs:523`);
- grid: gradient asked, ≤ 65 536 bytes, contains `ComputeLuminanceBilateralGrid` (`postfx.rs:524-526`);
- DoF: ≤ 16 384 bytes and contains one of `CoC`, `DOF`, `Composite`, `TileDownsample`, `Downsample8x8` (`postfx.rs:528-539`);
- heat haze: ≤ 16 384 bytes and contains `HeatHaze` (`postfx.rs:540-542`).
Then the DXIL part is parsed into native programs and each matcher is run (`postfx.rs:546-567`).

### Vignette (`LARP_VIGNETTE=0`, F10 `vignette`)
`vignette_branch` (`postfx.rs:75-112`), pixel shaders only. Looks for four instructions in a row: `s_buffer_load_dwordx4 s[d:d+3]` at constant-buffer offset **544**, `s_waitcnt`, `s_cmp_eq_u32 s[d+3], 0`, and `s_cbranch_scc1 +83` (exact word `0xbf850053`, `GUARD`, `postfx.rs:56`). That is the game's own "skip the vignette if its weight is 0" test (shared inline `ApplyVignette` block of `PS_Composite*` and `PS_LateComposite`). The branch becomes `s_branch +83` (`ALWAYS`, `0xbf820053`, `postfx.rs:57`), so the vignette block is always skipped. One word changed.

### Dark screen edges / gradient (`LARP_DARK_EDGES=0`, F10 `dark_edges`)
Two matchers, both turn six `v_mul_legacy_f32` into multiplies by the inline constant 1.0 (`0xf2`), so colour passes unchanged:
- **Composite** (`find_postfx_gradient_muls`, `postfx.rs:130-198`), pixel shaders: finds the 16-dword constant loads at 0x290 (vertical gradient) and 0x2d0 (horizontal), up to the next `s_cbranch_scc1`. A "first" multiply is `a = gv * c` where `gv` was last written by a one-word `v_fmac_f32` lerp on v5 (pixel height); a "second" is `a' = a * gh` where `gh` was lerped on v4 (pixel width) and `a` is one of the firsts. Exactly 3 firsts and 3 seconds, each second paired with a distinct first, or nothing (`postfx.rs:177-185`). The gradient comes from the timecycle `postfx_grad_*` values (at night the top is ×0.1 and the bottom ×0.3, `postfx.rs:114-117`).
- **Local-exposure grid** (`find_grid_gradient_muls`, `postfx.rs:215-285`), compute shaders: `BilateralGrid:CS_ComputeLuminanceBilateralGrid` multiplies the scene by the same gradient when building the local-exposure grid. If only the composite were stripped, the brightness lookup would not match the grid and **grid-sized light/dark blocks** appear where bright meets dark (sky against trees, poles, sun; noted 2026-11-30, `postfx.rs:200-214`). Here the first multiply's colour must come from an image sample (`sampled`, MIMG encoding `w >> 26 == 0x3c`), all firsts lerp on one register and all seconds on another (`postfx.rs:263-266`).
- `writes_vgpr` (`postfx.rs:289-312`) decides by raw encoding whether an instruction may write a VGPR; memory loads count as writing four registers so doubt never creates a match.
The F10 text calls this "partial: if square blocks show, turn it back on" (`settings.rs:761`), meaning some variants may still not match.

### Depth of field (`LARP_DEPTH_OF_FIELD=0`, F10 `depth_of_field`)
`dof_clamps` (`postfx.rs:328-358`), pixel or compute. Every program that computes a pixel's **circle of confusion** (CoC, the blur radius) ends with a clamp to ±23 pixels: `v_med3_f32 coc, x, low, 23.0` where `low` is an SGPR set by `s_mov_b32 low, -23.0` earlier, or the inline 0. Each match becomes `v_mov_b32 coc, 0` followed by two `s_nop` (same 3 dwords), so everything is in focus. Seen in `PS_CopyColorAndCoC`, `PS_DownsampleColorAndCoC`, tile classifications, `DOFAware` temporal resolves and some composites (`postfx.rs:320-327`). The pattern requires no abs/neg/clamp/omod bits (`postfx.rs:347`).

### Heat haze (`LARP_HEAT_HAZE=0`, F10 `heat_haze`)
`heat_haze_patch` (`postfx.rs:475-477`) tries two matchers:
- **Early composite** (`early_composite_heat_haze_branch`, `postfx.rs:369-409`), pixel shaders `PS_EarlyComposite_HeatHaze_*` (Simple, Double, and Downsample variants): an 11-instruction window starting with `s_buffer_load_dwordx2` at CB offset 0x118 (the heat-haze intensity) and ending in `s_cbranch_vccnz +rel`. The branch becomes `s_branch +rel`: the shader's own no-haze path, exporting the undistorted UVs it already put in the export registers. The 8-sample spherical-noise UV distortion is skipped.
- **Atmospheric scattering** (`scattering_heat_haze_guard`, `postfx.rs:423-471`), compute shaders `CS_ApplyDiffusionInScattering_HeatHaze` and `CS_IndirectApplyDiffusionInScattering_HeatHaze`. Only if the program contains `v_cmpx_lt_f32` with the 1e-5 amplitude threshold `0x3727c5ac`. A 6-instruction window: guard, `s_cbranch_execz +2`, `v_mov_b32 v<h>, 0`, `s_waitcnt`, `s_andn2_b64`, `s_cbranch_execz +rel` (rel 0x100..0x8000). The guard `s_and_saveexec_b64 s[d:d+1], vcc` becomes `s_mov_b64 s[d:d+1], exec` (all lanes take the "no haze" side, VCC untouched), or a `v_cmpx_eq_u32 exec, 0, v<m>` guard becomes `s_nop`. The sky and atmospheric in-scattering that follow still run.

## File by file
- **`postfx.rs`**: the `Strips` type (`postfx.rs:29-41`), thread-local scope (`43-70`), the six matchers, `patches`/`apply`, the container pre-filter `postfx_strips_for`, and tests (`postfx.rs:570-993`). Tests use hand-assembled programs: DoF clamps become zero and a clamp whose low SGPR is not -23.0 is left (`624-642`); the vignette guard only changes when asked and only at offset 544 (`724-739`); gradient multiplies become ×1.0 for both composite and grid (`741-757`); a gradient missing one channel is left (`759-766`); non-containers are never stripped (`768-775`); nothing changes with no strips (`777-792`); each strip only matches its own shape and stage (`794-840`); strips are restored after return, panic and nesting (`842-870`); heat-haze guards for all three shapes (`872-947`). One ignored test validates real game heat-haze containers with `dxil.dll` and expects exactly 6 matched and 3 skipped containers (`949-992`, needs `LARP_TEST_HEATHAZE_DIR`).

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `Strips` | `postfx.rs:29-41` | Four booleans: vignette, gradient, dof, heat_haze |
| `with_postfx_strips` | `postfx.rs:61` | Sets the thread's strips for a translation, restores after |
| `postfx_strips_for` | `postfx.rs:519` | Which asked strips change this container (goes into the cache key) |
| `apply` / `patches` | `postfx.rs:509` / `488` | Find and write all patches |
| `vignette_branch` | `postfx.rs:75` | Vignette guard branch → always skip |
| `find_postfx_gradient_muls`, `find_grid_gradient_muls` | `postfx.rs:130`, `215` | Gradient multiplies → ×1.0 |
| `dof_clamps` | `postfx.rs:328` | CoC clamp → 0 |
| `early_composite_heat_haze_branch`, `scattering_heat_haze_guard` | `postfx.rs:369`, `423` | Heat-haze skip paths |
| `ruled` | `postfx.rs:482` | Programs with a by-hash rule are never stripped |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `LARP_VIGNETTE` / F10 `vignette` | on (kept) | `0`: vignette guard becomes `s_branch` | `settings.rs:737-746`, `shader_cache.rs:464`, `postfx.rs:493-495` |
| `LARP_DARK_EDGES` / F10 `dark_edges` | on | `0`: composite and grid gradient multiplies become ×1.0 | `settings.rs:757-766`, `postfx.rs:496-498` |
| `LARP_DEPTH_OF_FIELD` / F10 `depth_of_field` | on | `0`: every CoC clamp gives 0 | `settings.rs:701-710`, `postfx.rs:499-501` |
| `LARP_HEAT_HAZE` / F10 `heat_haze` | on | `0`: heat-haze skip paths always taken | `settings.rs:767-776`, `postfx.rs:502-504` |
| `LARP_TEST_HEATHAZE_DIR` | unset | Test only: folder of `.cdxil` containers for the ignored validation test | `postfx.rs:952` |
| Size limits | 16 384 B (composite, DoF, heat haze), 65 536 B (grid) | Larger containers are never stripped | `postfx.rs:523-542` |
All four are applied **only at start** (first translation). Note: `LARP_AIM_VIGNETTE` (aim/speed vignette) is a different, title-code patch and is not in this file.

## Log messages
This file logs nothing itself. Related lines from `larp-gpu/src/shader_cache.rs`:
- `screen effects left out (F10 depth_of_field / vignette / dark_edges / heat_haze, LARP_... = 0): the programs they change are translated without them` (info, once) (`shader_cache.rs:519-527`).
- `screen effects: asked after the first translation, it takes effect at the next start` (warn) (`shader_cache.rs:487-491`).
- `stripped(...)` at `shader_cache.rs:439` records each stripped program (**unsure** of its exact text; not in this file).

## Performance
- Patching is a few word writes; matchers decode the whole program (`gfx10::decode`) once per matcher per program, only for containers that pass the name pre-filter. Negligible.
- **GPU effect**: vignette and heat haze skip real work (vignette: one block in the final composite; heat haze: an 8-sample noise distortion per pixel in the early composite and a 6-sample distortion in scattering). Gradient: same instruction count (multiply by 1.0), no saving. **Depth of field: no GPU saving**: the DoF passes still run fully, they just blur by 0 pixels. On the owner's GPU-limited PC, turning DoF off improves sharpness but not fps.
- The F10 text says the vignette off makes "the final pass run a little slower" (`settings.rs:741`). From the code the patch only skips work, so the slowdown is more likely from a different compiled shader or the unstripped cache missing (**unsure**).
- Stripped programs get separate cache keys, so changing a switch triggers retranslation of those programs (a one-off hitch at next start, not every run).

## Risks, bugs and oddities
- **Container size cut-offs** (medium): a composite or DoF container larger than 16 KB, or a grid over 64 KB, is silently never stripped (`postfx.rs:523-542`). A game update that grows a shader breaks the switch without a log line.
- **DoF low register not data-flow checked** (low): `lows` collects every SGPR ever set to -23.0 earlier in the program, even if overwritten before the clamp (`postfx.rs:345`). Outcome is still "CoC 0", so harmless.
- **Gradient partial** (medium, acknowledged): variants whose multiplies are not exactly three plus three, or not one-word VOP2, are left alone (`postfx.rs:177-185`); with the composite stripped but the grid not (or vice versa) the block artifacts return.
- `postfx_strips_for` matches `Composite` for DoF too (`postfx.rs:531`), so every composite is decoded for DoF clamps; fine but broad.
- Exact-word matching (`GUARD` = `+83` dwords) means any compiler change in a game patch disables the switch silently (medium).
- Heat-haze ignored test hardcodes 6 matched / 3 skipped containers (`postfx.rs:990-991`): tied to one game build.

## How it could be improved
1. **[low-end]** Make DoF-off actually save GPU time: when `dof` is stripped, skip the DoF blur dispatches/draws themselves (or patch the tile classification to report "no DoF tiles") instead of blurring with radius 0. Impact medium (a few hundred µs to 1+ ms at 1080p, **unsure**), effort medium.
2. **[low-end]** Add more optional strips for GPU-limited cards using the same mechanism: motion blur, lens flares, film grain, chromatic aberration, bloom quality. Impact medium, effort medium each.
3. **[stability]** Log, at the first translation, which of the asked strips matched no program at all (e.g. "vignette asked off but no composite matched"), so a game update that breaks a matcher is visible. Impact medium, effort small.
4. **[maintainability]** Replace the 16 KB/64 KB size pre-filters with the hash/name of the program, or raise them, and log when a name matches but size is over the limit. Impact low-medium, effort small.
5. **[visual]** For the gradient, require both the composite and the grid to match before stripping either, avoiding the block artifact. Impact medium for visuals, effort small-medium (needs cross-program state at the cache level).
6. **[stutter]** Allow these switches to apply without restart by retranslating only the affected few programs in the background. Impact low, effort medium.

## Related
- [[larp-gpu - shader_cache]]
- [[larp-game - settings]]
- [[larp-shader - emit (by_hash rules)]]
- [[larp-shader - ray query sites (sites.rs)]] (runs right after the strips in `translate_for_host`)
