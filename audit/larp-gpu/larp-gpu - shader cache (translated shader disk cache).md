---
crate: larp-gpu
files:
  - crates/larp-gpu/src/shader_cache.rs (1390 lines)
lines: 1390
tags: [audit, audit/larp-gpu, topic/shader-translation, topic/disk-cache, topic/stutter, topic/post-effects]
aliases: [shader cache, translation cache, translated DXIL cache, VSH5, shader.dxil, shader-quad-mask.dxil, shader-replace-base.dxil, shader-quad-mask-lean.dxil, postfx strips, screen effects, depth of field off, vignette off, dark edges, heat haze, LARP_DEPTH_OF_FIELD, LARP_VIGNETTE, LARP_DARK_EDGES, LARP_HEAT_HAZE, LARP_SHADER_LOOP_LIMIT, LARP_WARP, warm_container, offline preparation, F10 screen effects]
---
# Translated shader disk cache and screen-effect strips (shader_cache.rs)

**In one paragraph:** Turning one console shader into PC DXIL (the PC GPU shader format) is slow, so every translation is saved on disk and reused next launch. `shader_cache.rs` decides the cache **key** (so that a changed translator, changed settings, or different GPU never get a stale translation), reads/writes entries in its own binary format, counts hits and misses, and provides the "probe" used to prove a translation is safely on disk before RAM copies are freed. It also implements the **screen-effect options** (depth of field, vignette, dark screen edges, heat haze) which are removed by translating the affected programs differently; only those programs get separate cache entries. This is a separate cache from the compiled-PSO blobs: shader cache = console code to DXIL; blob cache = DXIL plus settings to GPU machine code (see [[larp-gpu - pipeline blobs (on-disk PSO cache)]]).

## At a glance
| | |
|---|---|
| Job | Cache key, read, decode, translate on miss, encode, store; screen-effect strips; offline preparation entry points |
| Runs on | Whichever thread first needs a shader's translation (mostly pipeline workers, sometimes title threads compiling in place); offline preparation tool threads |
| Hot path? | No (once per unique shader and variant), but a miss costs a full translation |
| Depends on | `larp_pipeline::Cache` (content-addressed atomic file store, another crate), `larp_shader::emit` (translator, rules, strips), `crate::host` (adapter), `crate::descriptor::host::probe_view_limit`, [[larp-gpu - shader replace (replacement shaders)]] |
| Used by | [[larp-gpu - pipeline (title pipelines and shader translations)]] (`host_shader*`, `cached_dxil`, `replacement_abi`, `postfx_strips`), [[larp-gpu - pipeline created and manifest (creation lists and cache manifest)]] (`postfx_asked`, `hash_amd_settings`), [[larp-gpu - pipeline blobs (on-disk PSO cache)]] (`counts`, `store_failures`), launcher (`use_shader_cache`, `ask_*`, `warm_container`, `pipeline_host`, `prepare_host_for_cache`, `stats`) |

## How it works

### 1. Opening
`use_shader_cache(dir)` (`crates/larp-gpu/src/shader_cache.rs:68`) opens a `larp_pipeline::Cache`. If it cannot be opened, every shader is translated afresh every run, warns once "shader cache: cannot be opened, every shader is translated afresh", and counts one store failure (`shader_cache.rs:51-64`).

### 2. The cache key
`translation_key` (`shader_cache.rs:396`) -> `cache_key` (`shader_cache.rs:587`): `CacheKey::for_version(variant_id, 2, build ++ wave32 ++ diagnostics ++ rules ++ container)`.
- **variant id** (`shader_cache.rs:387`): `shader.dxil` (normal), `shader-quad-mask.dxil`, `shader-replace-base.dxil` (unpromoted bindings, for replacements and the 64-DWORD fallback), `shader-quad-mask-lean.dxil`.
- **build** (`build`, `shader_cache.rs:293`, computed once): BLAKE3 of all translator source files plus this file, **with comments and extra whitespace removed** (`hash_source_normalized`, `shader_cache.rs:186`) so comment-only edits do not wipe the cache; plus loop limit (`LARP_SHADER_LOOP_LIMIT`, logged if not default), view heap limit and title view limit (GPU-dependent), wave32 use and max wave size, host float mode, AMD settings (`hash_amd_settings`, `shader_cache.rs:279`: RDNA 2 flag and `LARP_KILLS_GO_ON`), NVIDIA flag, every translator switch in `larp_shader::SWITCHES` with its value, and the clean-up pass level.
- **diagnostics**: only for programs whose translation differs in diagnostics builds.
- **rules**: digest of the per-hash fix-up rules that apply to that program (`larp_shader::emit::rules_for`), with the screen-effect strips mixed in only when they change this program (`postfx_key`, `shader_cache.rs:548`).

So: updating Overproof's translator invalidates the whole cache (first launch after an update translates everything again); editing a rule for one shader re-translates only that shader.

### 3. Lookup, translate, store (`ShaderCache::cached`)
`cached` (`shader_cache.rs:627`): compute key and path; `read_shader` (`shader_cache.rs:608`) reads the whole file and `decode`s it; hit counts `hits`. On miss, run the translator, count `misses`, `encode`, `store` (the store is atomic in `larp_pipeline`). A failed write warns once "shader cache: write failed, using the translation in memory" and counts `store_failures`; the translation is still returned. A damaged entry is never deleted by name (another writer may have replaced it) and is overwritten after a successful re-translation (`shader_cache.rs:612-616`).

Public entry points: `host_shader`, `host_shader_unpromoted` (translation with `with_promote_cbvs_disabled`), `host_shader_quad_masked`, `host_shader_quad_unpromoted` (`shader_cache.rs:344-377`). All go through `translation` (`shader_cache.rs:424`), which applies the screen-effect strips to the translator and logs per stripped program.

### 4. Probe for DXIL shedding
`cached_dxil` / `cached_dxil_variant` (`shader_cache.rs:409-422`) read an entry without translating or counting, used by `pipeline::shed_dxil` to prove a translation is on disk before freeing its RAM copy, and to reload it later.

### 5. Entry format (`VSH5`)
`encode`/`decode` (`shader_cache.rs:717`, `833`): magic `VSH5`, stage, DXIL, user data, samplers, static samplers, root CBV/SRV/UAV slots, root-indexed views, half views, half accesses, LDS meetings, constant reads, slot views, all promoted binding lists, packed shifts flag and raw UAV shift base, then a BLAKE3 digest of the **key plus body** (`entry_digest`, `shader_cache.rs:709`) so an entry copied under another variant's name fails. Decoding rejects any trailing bytes or out-of-range values. A new `HostShader` field must be added to both (`shader_cache.rs:15-17`).

### 6. Screen-effect strips (F10 menu options)
- `ask_depth_of_field`, `ask_vignette`, `ask_dark_edges`, `ask_heat_haze` (`shader_cache.rs:458-480`) are called by the settings loader (`larp_hle::settings`, F10 rows `depth_of_field`, `vignette`, `dark_edges`, `heat_haze`, env `LARP_DEPTH_OF_FIELD`, `LARP_VIGNETTE`, `LARP_DARK_EDGES`, `LARP_HEAT_HAZE` = 0). They are read **once at the first translation** (`postfx_asked`, `shader_cache.rs:510`); changing them later warns "screen effects: asked after the first translation, it takes effect at the next start".
- `postfx_strips(container)` (`shader_cache.rs:536`) asks the translator which of the requested strips apply to this exact program shape. Only those programs get different keys.
- Effects: depth of field removes the circle-of-confusion work; vignette removes the final composite darkening; dark edges removes the screen gradient from the composite and the local-exposure grid together; heat haze takes the game's own "zero heat haze" path in `PS_EarlyComposite_HeatHaze_*` and `CS_*ApplyDiffusionInScattering_HeatHaze`. Ported from a fork called Darner.
- A stripped program never uses its shader replacement (see `pipeline::replace` and `replacement_abi`, `shader_cache.rs:141`).

**For a GPU-limited RTX 2070** these are free performance options: turning off depth of field and heat haze removes real GPU work (full-screen passes); vignette and dark edges are cheap.

### 7. Offline preparation
- `pipeline_host()` (`shader_cache.rs:111`): device for an offline cache warm. `LARP_WARP=1` uses Microsoft's software rasterizer (WARP) for validation only; otherwise the real adapter with the same settings as play, wrapping PSO creation in the compiler guard.
- `prepare_host_for_cache()` (`shader_cache.rs:95`), `warm_container(container)` (`shader_cache.rs:130`): translate through the same keys as `larp run`, choosing the unpromoted ABI when a replacement needs it (`use_replacement_abi`, `shader_cache.rs:154`, tested to agree between offline and live).
- `offline_warp()` (`shader_cache.rs:104`) tells other code a WARP device was chosen.

## File by file
**`crates/larp-gpu/src/shader_cache.rs`**: everything above. Tests (`shader_cache.rs:995-1390`): offline and live choose the same binding ABI; an unopened cache skips probes and counts the open failure once; the probe reads only the persisted variant without changing stats and rejects truncated metadata; wave32/older-build keys cannot be reused; damaged entries miss and rebuild once; base and quad entries cannot be swapped; truncated and legacy (`VSH1`) entries are rejected even with a matching digest; a failed publication keeps the shader and retries; invalid entries are replaced only after translation succeeds; concurrent misses leave one readable entry; only stripped programs get their own key; each effect is its own strip; promoted bindings round-trip.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `ShaderCache` / `CACHE` | `shader_cache.rs:30`, `28` | Disk cache handle and counters |
| `use_shader_cache` | `shader_cache.rs:68` | Open the cache |
| `build` | `shader_cache.rs:293` | Translator identity hash |
| `hash_source_normalized` | `shader_cache.rs:186` | Comment-insensitive source hashing |
| `translation_key` / `cache_key` | `shader_cache.rs:396`, `587` | Entry key |
| `host_shader*` | `shader_cache.rs:344-377` | Cached translation variants |
| `cached` / `read_shader` | `shader_cache.rs:627`, `608` | Lookup and store |
| `cached_dxil(_variant)` | `shader_cache.rs:409`, `414` | Side-effect-free probe |
| `encode` / `decode` / `entry_digest` | `shader_cache.rs:717`, `833`, `709` | `VSH5` format |
| `ask_*` / `postfx_asked` / `postfx_strips` / `postfx_key` | `shader_cache.rs:458-562` | Screen-effect options |
| `replacement_abi` / `use_replacement_abi` | `shader_cache.rs:141`, `154` | Which ABI a replacement needs |
| `pipeline_host` / `warm_container` / `prepare_host_for_cache` | `shader_cache.rs:111`, `130`, `95` | Offline warm |
| `counts` / `stats` / `store_failures` | `shader_cache.rs:73`, `173`, `82` | Reporting |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `LARP_DEPTH_OF_FIELD` / F10 `depth_of_field` | kept | `0` strips depth of field (via settings loader) | `shader_cache.rs:458` (set by `larp_hle::settings`) |
| `LARP_VIGNETTE` / F10 `vignette` | kept | `0` strips vignette | `shader_cache.rs:464` |
| `LARP_DARK_EDGES` / F10 `dark_edges` | kept | `0` strips screen gradient and local exposure grid gradient | `shader_cache.rs:471` |
| `LARP_HEAT_HAZE` / F10 `heat_haze` | kept | `0` takes the zero-heat-haze path | `shader_cache.rs:478` |
| `LARP_SHADER_LOOP_LIMIT` | `DEFAULT_LOOP_LIMIT` | Translated loops stop sooner; part of the key | `shader_cache.rs:296` (via `larp_shader`) |
| `LARP_KILLS_GO_ON` | (AMD only) | Part of the key on AMD | `shader_cache.rs:285` |
| All `larp_shader::SWITCHES` | - | Part of the key | `shader_cache.rs:328-335` |
| `LARP_WARP` | off | `1` = offline preparation on WARP | `shader_cache.rs:112` |

## Log messages
- "shader cache: cannot be opened, every shader is translated afresh" (warn).
- "shader cache: write failed, using the translation in memory" (warn, once).
- "shader cache: invalid entry" (debug).
- "LARP_SHADER_LOOP_LIMIT: translated loops stop sooner" (info).
- "screen effects left out (...): the programs they change are translated without them" (info) / "screen effects: asked after the first translation, it takes effect at the next start" (warn) / "screen effects left out: the program does not translate without them" (warn) / "screen effects left out of this program" (debug).
- trace: "shader cache: from the cache" / "translated and cached".

## Performance
- One full file read plus BLAKE3 of key+body per lookup; translation on a miss can take milliseconds to seconds per program.
- `build()` hashes all translator sources once per process (embedded strings; fast).
- `cached_dxil` probes during shedding read each entry fully (see the pipeline note).
- Changing any translator switch, the loop limit, the GPU, or updating Overproof invalidates the whole cache: the next launch has a long first compile and, for shaders first needed in-world, translation stalls on top of PSO compile stalls.
- The four screen-effect options remove GPU passes when off; worth recommending on the owner's GPU-limited setup (depth of field and heat haze especially).

## Risks, bugs and oddities
1. **No eviction**: old-build entries are never removed (the key changes, old files stay). Disk grows with each Overproof update. Confidence high (nothing in this file deletes entries; `larp_pipeline::Cache` not audited here **(unsure)**).
2. **Screen-effect settings are frozen at first translation** (`shader_cache.rs:510`): toggling in the F10 menu mid-session silently needs a restart (warned in log only). Confidence high.
3. **Normalizer is heuristic** (`shader_cache.rs:186-274`): a source edit that only changes whitespace inside a token boundary could theoretically be missed or a comment-like sequence in a raw string mis-stripped. Low risk. Confidence low.
4. **Damaged entries kept until a successful translation** (by design, `shader_cache.rs:612-616`): fine.

## How it could be improved
1. **[low-end]** Add cache housekeeping: on start, delete entries whose key build-hash differs from the current one (store build id in a side index), keeping the SATA SSD tidy. Impact low-medium, effort medium.
2. **[low-end] [visual]** Expose the four screen-effect switches prominently in the launcher's "performance" preset for GPU-limited PCs (depth of field off, heat haze off). Impact medium for 15-25 fps users, effort small.
3. **[stutter]** Ship a pre-translated shader cache for the current build (or run an offline warm automatically after an update, using `warm_container`), so the first launch after an update does not translate in-game. Impact high after updates, effort medium.
4. **[maintainability]** Generate `encode`/`decode` from one field list (a macro) so a new `HostShader` field cannot be forgotten. Impact low, effort medium.
5. **[visual]** Allow changing screen effects without restart by treating the strips as part of the live key (already keyed separately) and recreating the affected few PSOs. Impact low, effort large.

## Related
- [[larp-gpu - pipeline (title pipelines and shader translations)]]
- [[larp-gpu - shader replace (replacement shaders)]]
- [[larp-gpu - pipeline blobs (on-disk PSO cache)]]
- [[larp-gpu - pipeline created and manifest (creation lists and cache manifest)]]
