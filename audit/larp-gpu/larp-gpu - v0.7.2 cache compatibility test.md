---
crate: larp-gpu
files:
  - crates/larp-gpu/tests/v072_cache_compat.rs (513 lines)
lines: 513
tags: [audit, audit/larp-gpu, topic/tests, topic/shader-cache, topic/release]
aliases: [v072_cache_compat, v0.7.2 cache compatibility, release guard, shader cache format, warm manifest, pipeline cache keys, shader replacements, SHA256SUMS, VODKA_SHADER_REPLACE_DIR, VSH5, VICMAN02, VICBLOB1, VICPSOS1]
---
# v0.7.2 cache compatibility test (release guard)

**In one paragraph:** An integration test that makes sure a new build can still **reuse the shader and pipeline caches made by VODKA v0.7.2** (commit `eeb86ae`). Players' caches (translated shaders, compiled pipelines, the "warm manifest" listing what to pre-build) are keyed by hashes of code and inputs; if any of those inputs change, every cache entry misses and the game has to recompile everything, which means long shader preparation and in-game stutter. This test pins the file-format magic numbers, the exact text of the key-building code, the shader translator's sources, the replacement shaders and their compiler options, and the SHA-256 of all 182 shipped replacement shader files. For Overproof this is the guard that says "this change will invalidate everyone's cache".

## At a glance
| | |
|---|---|
| Job | Fail the build/test run if cache formats, cache-key inputs or shipped replacement shaders differ from v0.7.2 |
| Runs on | `cargo test` only |
| Hot path? | No |
| Depends on | `larp-pipeline::CacheKey`, `larp-shader::sources()`, `blake3`, the source files it `include_str!`s, the built `target/shader-replace` folder or `VODKA_SHADER_REPLACE_DIR`, PowerShell `Get-FileHash` (Windows) or `sha256sum` |
| Used by | Release process |

## How it works
1. **`disk_formats`** (`v072_cache_compat.rs:29-67`): asserts exact declaration lines still exist: shader cache magic `VSH5` and key version 2 (`shader_cache.rs`), manifest prefix `warm-manifest-v2-`, magic `VICMAN02`, identity/record sizes (`pipeline/manifest.rs`), blob tag `VICBLOB1` and header size (`pipeline/blobs.rs`), `VICPSOS1`/`VICPSHD1` tags and stage list (`pipeline/created.rs`), sampler generation 1, root signature version 1.1. Also checks one `CacheKey` hex value.
2. **`pin`** (`:71-80`) hashes inputs (line endings normalized, each length-prefixed) with BLAKE3 and compares with a fixed hex.
3. **`translation_inputs`** (`:96-120`): pins the shader translator's sources plus `shader_cache.rs`, and the per-program rule files under `crates/larp-shader/src/emit/by_hash` and `sites/table.rs`.
4. **`pipeline_keys`** (`:135-196`): pins specific sections of code (`section()` cuts from a start marker to an end marker): warm identity, pipeline key functions, root signature and blob inputs, static sampler encoding, blob directory and payload format.
5. **`replacement_inputs`** (`:198-225`): pins all source files in `shaders/replace` (except `.md`) and the compile sections of `apps/larp/build.rs`.
6. **`shipped_replacements`** (`:266-327`): every `.dxil/.views/.interface/.cbvs/.srvs/.tsrvs/.tuavs` file in the build's `target/shader-replace` (or `VODKA_SHADER_REPLACE_DIR`) must be one of the 182 listed in `SHA256SUMS` (`:331-513`, taken from the published `vodka-win64.zip`), none missing, and each SHA-256 must match. Retired shaders (`retired_shaders.rs`, included at `:12`) are skipped when checking the build tree. Hashing runs one PowerShell `Get-FileHash` batch with file names passed through an environment variable, never as shell code (`sha256`, `:229-264`).

## File by file
- **`tests/v072_cache_compat.rs`** - five tests (`disk_formats`, `translation_inputs`, `pipeline_keys`, `replacement_inputs`, `shipped_replacements`) and helpers (`repo`, `pin`, `files`, `section`, `sha256`), plus the 182-line SHA-256 list.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `pin` | `v072_cache_compat.rs:71` | BLAKE3 snapshot compare |
| `section` | `:124` | Cut a code section by markers |
| `sha256` | `:229` | Batch SHA-256 via PowerShell/sha256sum |
| `SHA256SUMS` | `:331` | Expected hashes of shipped replacements |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `VODKA_SHADER_REPLACE_DIR` | `target/shader-replace` | Check a staged package instead of the build tree | `v072_cache_compat.rs:268` |
| `VODKA_HASH_FILES` | (set by the test) | File list passed to PowerShell | `:242` |
Run `cargo test -- --skip shipped_replacements` before building to check only source invariants (`:3`).

## Log messages
None (test assertion messages only, e.g. `changed v0.7.2 declaration: ...`, `... changed since v0.7.2`, `unexpected replacement`, `missing replacement`, `v0.7.2 SHA-256 mismatch`).

## Performance
Not runtime code.

## Risks, bugs and oddities
1. **Any Overproof change to shader translation, pipeline keys or replacement shaders will fail this test by design.** That is correct if the change is meant to keep caches; if Overproof intentionally changes shaders (e.g. lighter replacement shaders for low-end cards), the pins must be updated and players' caches will rebuild. High (process).
2. The test pins source *text*, so harmless reformatting (rustfmt, comments) inside pinned sections breaks it. Medium (maintainability).
3. `shipped_replacements` needs a built tree or a staged package; it fails on a clean checkout unless skipped. Low.

## How it could be improved
1. **Add an Overproof-specific pin set** (e.g. `overproof_cache_compat.rs`) once the fork ships its first release, so fork releases keep each other's caches valid. **[stutter] [maintainability]** Impact medium, effort small.
2. Pin normalized token streams instead of raw text to tolerate formatting changes. **[maintainability]** Impact low, effort medium.
3. Document in the launcher when a build invalidates caches ("first launch will rebuild shaders, ~N minutes"). **[stutter]** Impact medium, effort small.

## Related
- [[larp-gpu - pipeline]]
- [[larp-gpu - shader_cache]]
- [[larp-gpu - shader_replace]]
- [[larp-gpu - crate overview]]
