---
crate: larp-gpu
files:
  - crates/larp-gpu/src/shader_replace.rs (2166 lines)
  - crates/larp-gpu/src/retired_shaders.rs (30 lines)
lines: 2196
tags: [audit, audit/larp-gpu, topic/shader-translation, topic/shader-replacement, topic/visual]
aliases: [shader replacement, shader-replace folder, replacement shaders, LARP_SHADER_REPLACE, hand-written HLSL, .dxil replacement, .views, .cbvs, .srvs, .tsrvs, .tuavs, .interface, retired replacements, RETIRED, nvidia-od, Blackwell shadow workaround, face rig, CS_FormulaOperation, shader pack, PSV0]
---
# Replacement shaders (shader_replace.rs, retired_shaders.rs)

**In one paragraph:** For some console shaders the automatic translation is wrong, slow, or impossible. Overproof ships hand-written, pre-compiled PC shaders in a `shader-replace` folder, named by the 16-hex-digit hash of the console program and its stage (for example `191ecaed66eea3b1.compute.dxil`). At start the folder is read and every file is checked; at a program's first use the replacement's code is swapped in place of the translator's DXIL while keeping the translator's description of what the shader binds. If anything does not match, the translation is used instead. `retired_shaders.rs` lists replacements that shipped broken and must be ignored even if an old copy is still on disk.

## At a glance
| | |
|---|---|
| Job | Find, validate and apply replacement DXIL files and their sidecar declaration files |
| Runs on | `open()` once at start (launcher thread, before any translation); `apply` / `has` / `without_translation` on whichever thread translates a shader |
| Hot path? | No. `heap_structures` takes a mutex and is read when building PSOs only |
| Depends on | `larp_shader` (containers, `HostShader`, binding spaces), `crate::host` (vendor, Wine, Blackwell checks), `crate::rt` (ray tracing slots) |
| Used by | [[larp-gpu - pipeline (title pipelines and shader translations)]] (`replace`, `untranslated`, `shader_for_preparation`), [[larp-gpu - shader cache (translated shader disk cache)]] (`has`, `stage_name`), [[larp-gpu - pipeline host (host PSO building and root signatures)]] (`heap_structures`), [[larp-gpu - pipeline created and manifest (creation lists and cache manifest)]] (`identity`), the compiler guard labels (`stage_name`) |

## How it works

### 1. Finding the folder (`folder`, `open`)
`LARP_SHADER_REPLACE=<folder>` if set, else the first existing of `<exe folder>\shader-replace` and `<exe folder>\..\..\shader-replace` (build tree) (`crates/larp-gpu/src/shader_replace.rs:600-616`). `open()` (`shader_replace.rs:440`) reads it once; if none exists `larp run` stops with an error naming the folders. The folder counts as "bundled" (strict checks) when it is the default one (`bundled_dir`, `shader_replace.rs:449`).

### 2. Reading files (`read`, `load_file`)
`read` (`shader_replace.rs:625`):
1. Lists files, skipping any whose name starts with a **retired** entry (`retired`, `shader_replace.rs:621`; list in `retired_shaders.rs`, included via `include!` at `shader_replace.rs:618`).
2. Loads every `<hash>.<stage>.dxil` (`load_file`, `shader_replace.rs:1182`): must parse as a container whose size matches, contain a DXIL part of the right shader kind, have **no root signature of its own** (the host builds it from the translation), and have a `PSV0` part listing its bindings (`bindings`, `shader_replace.rs:1233`). A wrong container digest is fixed in memory for custom files but **refused** for bundled files ("invalid DXIL digest; restore shader-replace from the matching release").
3. Attaches sidecar files, each refused (and its `.dxil` dropped) if malformed:
   - `.views`: ray-tracing structure views the replacement traces, `<k> <root parameter> <dword> [positions]`, plus optional `heap` (`views`, `shader_replace.rs:862`).
   - `.cbvs`: promoted root constant buffers `<b_reg> <table_slot> <entry>` (`cbvs_of`, `shader_replace.rs:916`).
   - `.srvs`: `shift <dword>` and promoted root SRVs `<t_reg> <table_slot> <entry> <max_bytes>` (`srvs_of`, `shader_replace.rs:957`).
   - `.tsrvs`: table SRVs with shapes `raw`, `buf`, `tex2d`... (`tsrvs_of`, `shader_replace.rs:1019`).
   - `.tuavs`: up to 16 table UAVs, compute/pixel only (`tuavs_of`, `shader_replace.rs:1088`).
   - `.interface`: for programs that do **not** translate: `user <i> group-base`, `strides`, `sampler <n> <4 hex words> [compare]` (`read_interface`, `shader_replace.rs:1130`).
4. `validate_sidecars` (`shader_replace.rs:298`): every promoted register the DXIL binds must be declared (catches old updaters that copied DXIL without sidecars), shift dwords must agree and not overlap, and for bundled files the declarations must equal the compiled-in contract of the four promoted compute replacements (`PROMOTIONS`, `shader_replace.rs:184-189`, built from `shaders/replace/*.cbvs|srvs|tsrvs|tuavs` at compile time) and match the DXIL in both directions. Refusals tell the user "Reinstall with VODKA-Setup.exe or extract the full vodka-win64.zip".
5. Logs "shader replacements: folder read" with usable / with structure views / with interface / refused counts.

### 3. Choosing the active file (`Replacements::active`)
`active` (`shader_replace.rs:479`) returns nothing when:
- the file uses promoted bindings but promotion is disabled (`LARP_PROMOTE_BINDINGS=0`, via `larp_shader::emit::promote_bindings_enabled`);
- it is the facial-rig shader `0aa7934094794dbf` (`CS_FormulaOperation`) and the host is not AMD + Wine + wave64 + the portable heap layout (`face_rig_supported`, `shader_replace.rs:352`);
- it is the tiled-shadow shader `191ecaed66eea3b1` on a **Blackwell (RTX 50) NVIDIA card with driver 616 to 620** and the shader is not the known safe structured build: then the `nvidia-od/` unoptimised variant is used if present, else no replacement (`needs_shadow_od`, `shader_replace.rs:369`; logs "Blackwell 616-620: using -Od shadow replacement" or "skipping shadow replacement"). **Not relevant to the owner's RTX 2070.**

`identity()` (`shader_replace.rs:465`) hashes every active file and its declarations for the warm manifest.

### 4. Applying (`apply`)
`apply(hash, stage, host)` (`shader_replace.rs:1390`), called once per program during translation:
1. Adds declared structure views to the translation's interface (`with_views`, `shader_replace.rs:1356`), refusing if they conflict.
2. Normalises the binding layout back to the plain ("unpromoted") interface that hand-written HLSL expects (tables through `t<SLOT_TABLES>`, shifts through `t<SLOT_SHIFTS>`), removes unused system SRVs, then re-adds the file's own declared promotions and shift dword (`shader_replace.rs:1405-1497`).
3. Checks every binding in the DXIL's `PSV0` is declared by the host interface (`declared`, `shader_replace.rs:1270`); else refuses: "shader replacement refused: it binds <x>, which the host does not declare for this program (it declares: ...); the translation is used".
4. Swaps in the file's DXIL, clears half-view, slot-view and LDS-meeting data that belonged to the translation, records heap-structure users, and logs **"shader replaced"** (info) with hash, file, size, BLAKE3, vkd3d hash, structure views and interface.

### 5. Programs that do not translate (`without_translation`, `untranslated`)
If translation fails and a replacement has an `.interface` file, `without_translation` (`shader_replace.rs:1598`) builds a binding interface directly from the console program's layout (user-data dwords, table lists, root descriptors) plus the interface file; refused for programs with a spilled user-data table. Without an interface file, `untranslated` warns "shader replacement not used: the program does not translate...".

### 6. Retired replacements (`retired_shaders.rs`)
`RETIRED` (`crates/larp-gpu/src/retired_shaders.rs:5-30`): 19 names skipped by filename prefix, so stale files left by an installer that only adds/overwrites are ignored:
- 4 foliage mesh shaders that caused vertex explosions on palms and plants (issue #16);
- 6 foliage pixel shaders and 5 tiled-lighting/DoF vertex shaders plus 2 mesh shaders whose hand-written constant reads bypassed an NVIDIA fix (black objects, red foliage flicker, tree model swapping on NVIDIA);
- `6697dff15287e544.compute`: a local light march that left bright blocks in nightclub fog.
Note the five retired vertex shaders are exactly the `ZERO_GS_RECT_VS` list in `host.rs`, so that optimisation is inactive (see [[larp-gpu - pipeline host (host PSO building and root signatures)]]).

## File by file
- **`crates/larp-gpu/src/shader_replace.rs`**: folder discovery, parsing and validation of `.dxil` and sidecars, active selection, apply, untranslated interfaces, counters, diagnostics report. Tests (`shader_replace.rs:1729-2166`): facial rig conditions; Blackwell driver detection by name and driver build; two ignored tests over the packaged release folder (facial rig bindings; shadow variant selection with legacy and structured builds); promoted table dimensions must match `PSV0`; raw SRV shift bits cannot overlap; bundled contracts detect wrong guest entries; sidecars must match in both directions; shadow lookup and manifest identity use only the selected variant; retired names match whole names only; filename hash format; `.tuavs` parsing and the 16 limit; typed UAVs bind only at declared table UAVs; promoted replacements bypass cleanly when promotion is disabled and the repo's 16 sidecar files parse.
- **`crates/larp-gpu/src/retired_shaders.rs`**: just the `RETIRED` list (no tests of its own; tested via `retired_replacements_match_whole_names_only`).

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `open` / `folder` / `read` | `shader_replace.rs:440`, `600`, `625` | Read the folder once |
| `load_file` / `bindings` | `shader_replace.rs:1182`, `1233` | Validate one `.dxil` |
| `File` / `Binding` / `View` / `Interface` | `shader_replace.rs:192`, `75`, `118`, `424` | Parsed data |
| `File::validate_sidecars` / `missing_promotion` / `validate_contract` | `shader_replace.rs:298`, `226`, `283` | Consistency checks |
| `Replacements::active` / `identity` | `shader_replace.rs:479`, `517` | Selection and manifest identity |
| `needs_shadow_od` / `face_rig_supported` | `shader_replace.rs:369`, `352` | Vendor-specific gates |
| `apply` / `with_views` / `declared` | `shader_replace.rs:1390`, `1356`, `1270` | Swap in a replacement |
| `has` / `untranslated` / `without_translation` | `shader_replace.rs:1559`, `1565`, `1598` | Queries and untranslatable programs |
| `heap_structures` / `counts` / `stage_name` | `shader_replace.rs:1703`, `1709`, `63` | Misc |
| `RETIRED` / `retired` | `retired_shaders.rs:5`, `shader_replace.rs:621` | Ignored stale files |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `LARP_SHADER_REPLACE` | `<exe>\shader-replace` | Replacement folder; launcher sets it even for the default | `shader_replace.rs:601`, `450` |
| `LARP_PROMOTE_BINDINGS` | on | `0` disables files with promoted-binding sidecars (via `larp_shader`) | `shader_replace.rs:481` |
| `RETIRED` | 19 names | Replacements ignored | `retired_shaders.rs:5` |
| `MOST_TABLE_UAVS` | 16 | Max `.tuavs` lines | `shader_replace.rs:1080` |

## Log messages
- "shader replacements: folder read" (info) with counts.
- "shader replacement refused: <why>; the translation is used" (warn): bad name, unparsable container, wrong stage, own root signature, no `PSV0`, invalid digest (bundled), malformed sidecar, undeclared binding, conflicting views, shift collision.
- "... Using the translation. Reinstall with VODKA-Setup.exe or extract the full vodka-win64.zip." (warn): sidecar/DXIL mismatch, usually a partial update.
- "shader replacement interface refused" (warn).
- **"shader replaced"** (info): one per replaced program at first use.
- "shader replacement not used: the program does not translate, and its binding interface comes from the translation" (warn).
- "shader replacement: the program does not translate, the replacement's interface is made from the console layout and its .interface file" (debug).
- "Blackwell 616-620: using -Od shadow replacement" (info) / "skipping shadow replacement" (warn).
- "shader replacements since the start: ..." (debug, diagnostics).

## Performance
- `open` reads every file in the folder at start (small folder; negligible).
- Replacements usually exist **to be faster or more correct** than the translation (e.g. a structured tiled-shadow compute shader); they directly affect GPU time on the owner's RTX 2070. They are only applied where active; refused files silently fall back to (possibly slower) translations, so the "refused" count in the folder-read line is worth checking after updates.
- Applying is per program, once.

## Risks, bugs and oddities
1. **Partial updates silently fall back**: if an updater leaves old DXIL with new sidecars (or the reverse), replacements are refused and the slower/buggier translation is used, with only a log warning. Confidence high.
2. **Retired list is name-based**: a fixed replacement reusing a retired name is ignored until the list is edited (documented at `retired_shaders.rs:4`). Confidence high.
3. **`heap_structures` uses a global `Mutex<Vec>` linear search** (`shader_replace.rs:1703`): called per stage when building PSOs, list is tiny. Low impact.
4. **Hash-based selection is game-build specific**: a game patch changes shader hashes and every replacement silently stops applying (no warning that none matched). Confidence high.
5. **Custom (non-bundled) replacement digests are rewritten in memory** (`shader_replace.rs:1204-1210`): permissive by design for shader packs.

## How it could be improved
1. **[visual] [stability]** At the end of startup, log how many replacements were actually applied vs present in the folder ("12 of 40 replacements matched this game build"), so a game patch that breaks them is visible. Impact medium, effort small.
2. **[stability]** Show refused replacements in the on-screen overlay once (not only the log), with the reinstall hint. Impact medium, effort small.
3. **[low-end]** Profile which replacements save GPU time on Turing (RTX 20) cards and consider adding replacements for the heaviest translated passes (lighting, ray-traced denoise) aimed at 8 GB GPUs. Impact potentially high, effort large.
4. **[maintainability]** Move the retired list to a data file shipped with the release (versioned), so retiring a broken file does not need a code rebuild. Impact low, effort small.
5. **[maintainability]** Re-validate or remove the `ZERO_GS_RECT_VS` path in `host.rs`, since all its vertex shaders are retired. Impact low, effort small.

## Related
- [[larp-gpu - pipeline (title pipelines and shader translations)]]
- [[larp-gpu - shader cache (translated shader disk cache)]]
- [[larp-gpu - pipeline host (host PSO building and root signatures)]]
- [[larp-gpu - pipeline created and manifest (creation lists and cache manifest)]]
