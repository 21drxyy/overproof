---
crate: larp-shader
files:
  - crates/larp-shader/src/lib.rs (254 lines)
  - crates/larp-shader/Cargo.toml (32 lines)
  - crates/larp-shader/src/bvh.rs (94 lines)
  - crates/larp-shader/tests/sources.rs (126 lines)
  - crates/larp-shader/tests/fog_tile_bounds.rs (175 lines)
  - crates/larp-shader/tests/shadow_atlas.rs (188 lines)
lines: 869
tags: [audit, audit/larp-shader, topic/shader-translation, topic/overview]
aliases: [shader translator, shader translation pipeline, console shader to PC shader, larp-shader, sources(), SWITCHES, shader cache key, ShaderError, translation settings, BVH node test, image_bvh_intersect_ray, fog tile bounds, shadow atlas, LARP_PAIRED_SHADOWS]
---
# larp-shader: the console-shader-to-PC-shader translator (crate overview)

**In one paragraph:** Every shader the game uses was compiled for the console's AMD GPU. `larp-shader` turns each one into a DXIL shader that Direct3D 12 on a PC can run (on the owner's RTX 2070). It does this from the console's **machine code** (GFX10), not from the DXIL inside the file, because that DXIL may use console-only features (`crates/larp-shader/src/lib.rs:1-7`). The translation is a pipeline of analyses (decode, SSA IR, per-lane control flow, resource tracking, I/O) followed by code generation (lowering to LLVM/DXIL, optimisation, container, validation). It runs on CPU worker threads the first time a shader is needed; results are cached on disk by larp-gpu, so a cache miss is a one-off hitch, while the *quality* of the generated code affects GPU time on every frame.

## At a glance
| | |
|---|---|
| Job | Console shader container (DXBC + XDAT + GFX10 code) -> host DXIL shader (`HostShader`) |
| Runs on | larp-gpu pipeline worker threads on a translation-cache miss ([[larp-gpu - pipeline make (compile queue, workers and memory limits)]]) |
| Hot path? | Not per frame. A miss costs CPU time at first use (hitch / delayed draw); the generated shader runs every frame on the GPU. |
| Depends on | `thiserror`, `zlib-rs`, `blake3`, `larp-tracy`, `windows-sys`, optional `windows` (`Cargo.toml:10-23`) |
| Used by | [[larp-gpu - shader cache (translated shader disk cache)]] (`crates/larp-gpu/src/shader_cache.rs:344-366`), [[larp-gpu - pipeline (title pipelines and shader translations)]] |

## The pipeline, stage by stage
Entry: `emit::translate(container)` (`crates/larp-shader/src/emit/mod.rs:617-628`) -> `translate_for_host` (`emit/mod.rs:632-650`).

| # | Stage | What happens | Note |
|---|---|---|---|
| 1 | Container | `Container::parse`, find the `DXIL` part (`dxbc.rs`) | [[larp-shader - native]] |
| 2 | Native programs | XDAT -> XBCH -> zlib -> FSSM; pick the VS, PS, CS or MS program (`native_programs`, `emit/mod.rs:752-768`) | [[larp-shader - native]] |
| 3 | Screen-effect strips | `postfx::apply` removes effects the user turned off (`emit/mod.rs:636-639`) | [[larp-shader - PostFX effect strips (postfx.rs)]] |
| 4 | Code patches | `patched_code`: rules-by-hash code replacement and the pixel 32-bit export patch | [[larp-shader - native]], [[larp-shader - by_hash]] |
| 5 | Decode | `gfx10::decode` follows control flow, names opcodes, decodes operands | [[larp-shader - gfx10]] |
| 6 | IR | `ir::build`: blocks, register effects, unspill of lane-parked scalars, irreducible loop splitting, SSA (`spill::build`, `emit/mod.rs:640`) | [[larp-shader - ir]] |
| 7 | Spilled user data | compute root parameters read from a memory table become register inputs | [[larp-shader - native]] |
| 8 | Ray-query sites | optional substitution of listed BVH walks by host ray queries (`emit/mod.rs:641-648`) | [[larp-shader - ray query sites (sites.rs)]] |
| 9 | Pixel kills | live-quad form first, fallback without (`translate_built`, `emit/mod.rs:786-811`) | [[larp-shader - structure]], [[larp-shader - emit (mod)]] |
| 10 | Structurisation | lane masks -> per-lane booleans, EXEC guards (`emit/mod.rs:1074`) | [[larp-shader - structure]] |
| 11 | Resource tracking | each descriptor/address -> root parameters, waterfall proofs (`emit/mod.rs:1075`) | [[larp-shader - resource]] |
| 12 | I/O raising | inputs, interpolations, exports (`emit/mod.rs:1076`) | [[larp-shader - io]] |
| 13 | Emit and retry forms | rules by hash, `choose_form` (stripped forms `ir::without_early_outs`/`without_skips`, wide branches `structure_wide`, lane pairs) (`emit/mod.rs:1082-1146`) | [[larp-shader - emit (mod)]] |
| 14 | Lowering | IR -> LLVM bitcode / DXIL operations | [[larp-shader - lower 01 (overview, entry and retry loop)]] and lower 02-13 |
| 15 | Bitcode optimisation | clean-up passes over the generated module | [[larp-shader - bitcode]] (`emit/bitcode/opt.rs` and friends) |
| 16 | Container and validation | DXIL container, optional validator, host PSO checks | [[larp-shader - emit (mod)]] |
| 17 | AMD retry | on AMD 64-lane hosts, a program that fails is retried with 32-lane forms (`emit/mod.rs:619-626`); not relevant on NVIDIA | [[larp-shader - lower 03 (host switches and translation modes)]] |

## How the crate root works (`lib.rs`)
- **Modules** (`lib.rs:9-19`) and re-exports (`lib.rs:21-25`).
- **`ShaderError`** (`lib.rs:48-59`): `NotDxbc`, `Malformed(reason)`, `Isa{offset, reason}` ("GFX10 code at 0x..: reason"), `Unsupported{offset, what}` ("GFX10 code at 0x..: what is not supported"). These texts appear in launcher.log in larp-gpu's warning `shader: does not translate, its pipelines' draws are dropped` (`crates/larp-gpu/src/pipeline.rs:392-397`).
- **`with_translation_setting`** (`lib.rs:27-46`, adapted from hodenbaer's #1505): sets a thread-local mode for the duration of a closure and restores it even on panic, because pipeline workers catch translation panics and reuse the thread. Used by the IR and structure modes.
- **`sources()`** (`lib.rs:61-120`): the text of every translator source file (all except the per-program rule tables `emit/by_hash/*.rs` and `emit/sites/table.rs`, and test-only files). larp-gpu hashes these, with comments and whitespace normalised away, into the translation cache key (`crates/larp-gpu/src/shader_cache.rs:186-274`, `293-340`). **Any code change in any listed file invalidates every cached translation**; comment-only edits do not.
- **`SWITCHES`** (`lib.rs:122-188`): the 57 `LARP_*` environment variables a translation reads; their values are also hashed into the cache key (`shader_cache.rs:328-335`) and the pipeline manifest (`crates/larp-gpu/src/pipeline/manifest.rs:753-756`). Screen-effect options (`LARP_DEPTH_OF_FIELD`, `LARP_VIGNETTE`, `LARP_DARK_EDGES`) are deliberately not in the list; the shader cache keys only the programs they change (`lib.rs:122-129`).
- **`paired_shadows()`** (`lib.rs:190-199`): reads `LARP_PAIRED_SHADOWS` once (see [[larp-shader - ir]], unspill).
- Test `sources_includes_emit_abi_and_every_non_table_translator_file` (`lib.rs:201-254`).

## The BVH node test constants (`bvh.rs`)
`bvh.rs` documents the console's ray-tracing node instruction `image_bvh_intersect_ray` / `image_bvh64_intersect_ray` (`bvh.rs:1-67`): it tests one ray against one 64-byte node of a bounding-volume hierarchy and returns 4 dwords; traversal is the program's own code. Node pointer = kind in the low 3 bits (0-3 triangle k, 4 box with f16 bounds, 5 box with f32 bounds, 6 instance, 7 procedural), offset in 8-byte units (`bvh.rs:11-26`). Box nodes return the children entered, nearest first when the descriptor's sort bit is set; triangle nodes return the hit distance numerator/denominator and barycentric numerators (watertight test, Woop/Benthin/Wald) (`bvh.rs:28-54`). The source is the public software emulation in the open-source Vulkan driver, checked against what the title's own builder writes; unknowns are rounding, tie order between equal boxes, and exact-edge hits (`bvh.rs:56-67`). Constants: `NONE`, `TRIANGLE_VERTICES`, `BOX_SORT`, `RETURN_BARYCENTRICS`, `DESCRIPTOR_TYPE`, `vertex_map`, `MISS` (`bvh.rs:69-94`). Used by [[larp-shader - resource]] (`BvhNodes`) and the intersection lowering ([[larp-shader - ray queries and triangle intersection (rayquery.rs, intersect.rs)]]).

## File by file
- **`lib.rs`** - crate root: modules, `ShaderError`, `with_translation_setting`, `sources()`, `SWITCHES`, `paired_shadows`, and a completeness test of `sources()` (it is itself a hashed source, so editing that test changes the cache key).
- **`Cargo.toml`** - dependencies (thiserror, zlib-rs, blake3 for rule keys, larp-tracy, windows-sys `LibraryLoader`, optional `windows` D3D12/DXGI), features `host` (D3D12 pipeline checks in `emit::host`) and `diagnostics` (dumps and extra checks).
- **`bvh.rs`** - constants and documentation of the console BVH node test.
- **`tests/sources.rs`** - checks `sources()` holds every translator file exactly once, excludes data-entry files (first line `// The entries of `) and test-only modules (`#[cfg(test)] mod x;`), and that `emit/lower.rs` (which contains tests) stays listed (`sources.rs:57-126`).
- **`tests/fog_tile_bounds.rs`** - Issue #271 (larp #2998): decodes the rule `emit/by_hash/fog_tile_bounds.rs` for `CS_GenerateRayCoords` (022eb4531da1421b, the atmospheric fog classifier) and simulates 2x2 groups on grids up to 161x161 and the largest D3D12 texture, asserting padded lanes never reserve a tile-list slot, coordinates are compared unsigned, and both lists stay addressable (`fog_tile_bounds.rs:63-175`).
- **`tests/shadow_atlas.rs`** - Issue #2806: the local-shadow atlas stores `round(63*sqrt(v)) << 2 | min(class, 3)`. Reads rule words from `emit/by_hash/code.rs`, decodes them to SP3 text and checks the stores shift the value above the class (`shadow_atlas.rs:54-93`); when replacement HLSL exists in `shaders/replace` (not in this repo variant) checks those too, the ballot reuse fix (larp #3958) and the shadow-ray guard before `TraceRayInline` (`shadow_atlas.rs:95-188`).

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `ShaderError` | `lib.rs:48-59` | Every translation error |
| `with_translation_setting` | `lib.rs:30-46` | Panic-safe thread-local mode |
| `sources` | `lib.rs:69-120` | Translator identity for the cache key |
| `SWITCHES` | `lib.rs:130-188` | Env vars that change translations |
| `paired_shadows` | `lib.rs:193-199` | `LARP_PAIRED_SHADOWS` |
| `emit::translate` | `emit/mod.rs:617` | Pipeline entry (other note) |
| `bvh::*` | `bvh.rs:69-94` | BVH node test constants |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `LARP_PAIRED_SHADOWS` | on | `0`/`false`/`off`: disables the unspill pairing fallback ([[larp-shader - ir]]) | `lib.rs:193-199` |
| `SWITCHES` list | | Not read here; listed so their values key the cache: `LARP_ABI_WIDE_LOADS`, `LARP_ADA_FEEDBACK`, `LARP_BINDLESS_WIDE`, `LARP_BOUNDED_ROOT_BYTES`, `LARP_BUNDLE_TABLE_SRVS`, `LARP_BVH_FENCES`, `LARP_CLASSIFIER_UINT`, `LARP_COHERENT_VIEWS`, `LARP_EARLY_DEPTH_RECOVER`, `LARP_EXACT_VIEW_ID`, `LARP_EXEC_CLEANUP`, `LARP_EXEC_EDGES`, `LARP_F16_NATIVE`, `LARP_FORWARD_RAW_LANES`, `LARP_GFX_REG_OPT`, `LARP_HALF_INDEX`, `LARP_HEAP_FIRST_LANE`, `LARP_HEAP_NONUNIFORM`, `LARP_INPUT_CASTS`, `LARP_INTERP_HIGH_HALF`, `LARP_JOINED_TABLES`, `LARP_LIGHTING_GATES`, `LARP_LOCAL_INPUTS`, `LARP_LOCAL_LANE_READS`, `LARP_LOOP_LIGHTING_GATES`, `LARP_LOOP_REPORT`, `LARP_LOOP_SHAPE`, `LARP_LOOP_SHAPE_DEMOTE`, `LARP_LOOP_SHAPE_OFF`, `LARP_MATERIAL_READS`, `LARP_MESH_EDGE_FLAGS`, `LARP_MESH_EXACT`, `LARP_MESH_THREAD_BOUNDS`, `LARP_NEXTGEN_CODEGEN`, `LARP_NO_LIVE_QUADS`, `LARP_PACKED_SHIFTS`, `LARP_PAIRED_SHADOWS`, `LARP_PINGPONG_EXCHANGE`, `LARP_PIXEL_WAVE_SKIP`, `LARP_PLAIN_INTS`, `LARP_PROMOTE_BINDINGS`, `LARP_PROMOTE_CBVS`, `LARP_PROMOTE_SAMPLERS`, `LARP_PROMOTE_SRVS`, `LARP_PROMOTE_TABLE_SRVS`, `LARP_PROMOTE_TABLE_UAVS`, `LARP_REMATERIALIZE`, `LARP_ROOT_BUDGET_GUARD`, `LARP_SCHED_LOADS`, `LARP_SHADER_LOOP_LIMIT`, `LARP_SHADER_OPT`, `LARP_SHADOW_CS_RELIEF`, `LARP_STAGE_WEIGHTS`, `LARP_UNIFIED_ABI_PLANNER`, `LARP_WAVE32_INTRINSICS`, `LARP_WAVE_FAST_SKIP`, `LARP_WAVE_UNIFORM_OPT`. Defaults and effects: see the emit and lower notes. | `lib.rs:130-188`; hashed at `crates/larp-gpu/src/shader_cache.rs:328-335` |
| Feature `host` | off unless enabled by larp-gpu (unsure) | D3D12 checks of emitted shaders | `Cargo.toml:26-27` |
| Feature `diagnostics` | off | Dumps, extra assertions (e.g. `structure.rs:625`) | `Cargo.toml:28-29` |

## Log messages
The crate logs nearly nothing itself; its errors are logged by larp-gpu: `shader: does not translate, its pipelines' draws are dropped` with `error = <ShaderError text>` and the shader hash (`crates/larp-gpu/src/pipeline.rs:392-397`). A dropped draw means missing objects or effects on screen. Per-stage error texts are listed in each stage note. Tracy profiler zones: "shader: translate", "shader: decode", "shader: build IR", "shader: structurise", "shader: resource tracking", "shader: I/O", "shader: emit".

## Performance
- **CPU, on a cache miss only.** Analyses rerun for each retry form; structurisation can use tens of MB transiently per worker. On a 6-core CPU, translations of a newly visited area compete with the game's own threads; this is a first-visit hitch source, not a steady fps cost.
- **Cache invalidation is broad.** Because the key includes the normalised text of all translator files (`shader_cache.rs:304-306`) and all `SWITCHES` values, every update that edits translator code, and every change of a `LARP_*` switch, means re-translating every shader again (stutter for the first session after an update or setting change).
- **GPU cost of the output** depends on the quality of later stages (guards kept by [[larp-shader - structure]], non-uniform indexing from [[larp-shader - resource]], the optimisation passes). For a GPU-limited RTX 2070 these matter most.

## Risks, bugs and oddities
1. **The `sources()` completeness test lives inside `lib.rs`** (`lib.rs:201-254`), itself a hashed source; `tests/sources.rs` says tests were moved out of hashed files precisely to avoid key changes (`tests/sources.rs:6-7`). Editing that test invalidates the cache for no reason. Two overlapping tests check the same thing with different exclusion rules (`lib.rs:240-245` vs `tests/sources.rs:78-93`). Confidence: high. Impact: low.
2. **`SWITCHES` must be kept in sync by hand.** A new `LARP_*` read in emit that is not added would let a cached translation made with another setting be served. Nothing checks this automatically (unsure whether a test elsewhere does). Confidence: medium.
3. **`bvh.rs` unknowns** (rounding, tie order, exact-edge hits, kinds 6/7) are documented guesses (`bvh.rs:63-67`); differences would show as rare ray-tracing artefacts. Confidence: low.

## How it could be improved
1. **Make cache invalidation finer.** Key translations on a hand-bumped "output version" plus a test that diffs translator output on a corpus, or per-module hashes, so refactors that do not change output keep the cache. Fewer full retranslations after updates = less stutter. **[stutter]** Impact: high. Effort: medium.
2. **Ship or pre-build the translation cache** (background pre-translation of every shader in the pipeline manifest at start, on idle cores) so the first session after an update does not hitch. **[stutter] [pop-in]** Impact: high. Effort: medium (mostly larp-gpu).
3. **Cut translation CPU cost**: memoise analyses across retry forms, reuse BDD tables, faster hashing (see [[larp-shader - ir]], [[larp-shader - structure]]). **[stutter]** Impact: medium. Effort: medium.
4. **Generate fewer guards and more uniform descriptor accesses** (see [[larp-shader - structure]], [[larp-shader - resource]]): directly reduces GPU time per frame on an 8 GB RTX 2070. **[low-end]** Impact: medium (unmeasured). Effort: medium-large.
5. **Aggregate "does not translate" reasons** into one launcher.log summary line per session, so the most common unsupported construct (missing draws) can be fixed first. **[visual] [stability]** Impact: medium. Effort: small.
6. **Add a test that every `LARP_*` read under `src/` is in `SWITCHES`** and move the `lib.rs` test into `tests/`. **[stability] [maintainability]** Impact: low-medium. Effort: small.

## Related
- [[larp-shader - native]] - [[larp-shader - gfx10]] - [[larp-shader - ir]] - [[larp-shader - structure]] - [[larp-shader - resource]] - [[larp-shader - io]]
- [[larp-shader - emit (mod)]] - [[larp-shader - lower 01 (overview, entry and retry loop)]] - [[larp-shader - bitcode]] - [[larp-shader - by_hash]]
- [[larp-shader - ray query sites (sites.rs)]] - [[larp-shader - PostFX effect strips (postfx.rs)]]
- [[larp-gpu - shader cache (translated shader disk cache)]] - [[larp-gpu - pipeline (title pipelines and shader translations)]]
