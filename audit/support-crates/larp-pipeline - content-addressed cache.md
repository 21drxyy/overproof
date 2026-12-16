---
crate: larp-pipeline
files:
  - crates/larp-pipeline/src/lib.rs (23 lines)
  - crates/larp-pipeline/src/cache.rs (340 lines)
  - crates/larp-pipeline/Cargo.toml (18 lines)
lines: 381
tags: [audit, audit/larp-pipeline, topic/cache, topic/shaders, topic/stutter]
aliases: [Cache, CacheKey, Converter, content-addressed cache, blake3 cache, shader cache storage, disk cache, cache: hit, cache: write]
---
# larp-pipeline: the content-addressed disk cache

**In one paragraph:** When VODKA converts something from the game into a PC format (most importantly console shaders into DirectX shaders), it saves the result so the next run can skip the work. This crate is that store. Each result is named by a **BLAKE3 hash** of the converter's name, its version number and the exact input bytes, so the same input always finds the same file, and a changed converter (new version number) automatically uses new files. Files are written to a temporary name and renamed, so a half-written file is never read. The shader cache in larp-gpu is its main user.

## At a glance
| | |
|---|---|
| Job | Key (`CacheKey`), store (`Cache::store`) and look up / convert (`Cache::get_or_convert`) results on disk. |
| Runs on | Whatever thread compiles/loads shaders (larp-gpu shader cache). |
| Hot path? | Can be: a lookup during gameplay when a new shader is needed costs a hash plus a file-existence check. |
| Depends on | [[larp-core - config, policy, switches and keyboard pad]] (`ensure_outside_repo`), `blake3`, `anyhow`, `tracing`, [[larp-tracy - Tracy profiler hooks]]. |
| Used by | [[larp-gpu - shader cache]] (`crates/larp-gpu/src/shader_cache.rs:23`); v0.7.2 compatibility test (`crates/larp-gpu/tests/v072_cache_compat.rs:62`, key `shader.dxil` version 2). |

## How it works
- **`Converter` trait** (`lib.rs:17-23`): `id()` (e.g. `"texture.detile"`), `version()` (bump when output changes), `convert(bytes) -> bytes`.
- **`CacheKey`** (`cache.rs:10-35`): BLAKE3 over `id`, a zero byte (so `"ab"+""` differs from `"a"+"b"`), the version as 4 little-endian bytes, and the input (`cache.rs:18-25`). `for_version` lets callers make the key without a `Converter`.
- **`Cache::open`** (`cache.rs:45-50`): refuses folders inside a source tree, creates the root.
- **`path_for`** (`cache.rs:52-55`): `<root>/<first 2 hex chars>/<remaining 62>`, so no folder holds too many files.
- **`get_or_convert`** (`cache.rs:58-73`): hash, check `path.is_file()`; hit = return the path (logs `cache: hit` at trace level); miss = convert, store, return the path. A failed conversion stores nothing (test `cache.rs:273-287`).
- **`store`** (`cache.rs:78-100`): create the folder, write to `.tmp-<pid>-<counter>` with `create_new`, rename over the final name. If writing or renaming fails, delete the temp file; if the final file already exists with **identical bytes** (another thread or process won the race, or Windows refused to replace a file open for reading), treat it as success (`cache.rs:91-97`).

## File by file
- **`lib.rs`** (23): crate doc and the `Converter` trait.
- **`cache.rs`** (340): key, cache, temp names (`tempfile_in`, `cache.rs:103-108`); tests for key contents, cleanup after a failed rename, Windows locked destination, convert-once, failed conversions, empty outputs, 8 threads racing on one key, refusing a cache inside the source tree.
- **`Cargo.toml`** (18): dependencies.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `Converter` | `lib.rs:17` | Deterministic conversion interface. |
| `CacheKey::new` / `for_version` | `cache.rs:13`, `:18` | BLAKE3 key. |
| `Cache::open` | `cache.rs:45` | Open/create under a checked root. |
| `Cache::get_or_convert` | `cache.rs:58` | Lookup or convert+store. |
| `Cache::store` | `cache.rs:78` | Atomic publish. |

## Settings and environment variables
None directly. The root comes from the caller, normally a subfolder of `LARP_CACHE_DIR` (default `%LOCALAPPDATA%\larp\cache`).

## Log messages
- `cache: hit` (trace level, with `converter` and `key`) (`cache.rs:65`); not shown in release builds.
- Errors: `converter <id> v<version>: <reason>` (`cache.rs:70`).
- Tracy zones `cache: look up` and `cache: write` (`cache.rs:59`, `:80`).

## Performance
- BLAKE3 hashes at several GB/s; a shader's bytes hash in microseconds.
- Each lookup is one filesystem metadata call (`is_file`, `cache.rs:62`). On Windows with antivirus scanning, that is typically 20-200 microseconds **(unsure)**; fine at load time, noticeable only if hundreds happen in one frame.
- Each store creates a file and renames it; Windows Defender may scan new files, adding milliseconds on a SATA SSD. These happen on first-time shader compiles, which already stutter for other reasons.
- No size limit and no eviction: the folder grows forever across converter versions (old versions' files stay, test `cache.rs:262-269`).

## Risks, bugs and oddities
- **No `fsync`/flush before rename** (`cache.rs:85-91`). After a power cut or crash right after writing, NTFS could leave a correctly named but empty or zero-filled file, which later loads would treat as a hit. Whether the shader cache validates contents is **(unsure)**. Confidence medium.
- **Unbounded growth** of the cache folder. Low-medium (disk space).
- Temp files from a crashed process (`.tmp-<pid>-N`) are never cleaned up. Low.

## How it could be improved
1. **Keep an in-memory set of known keys** (scan the folder once at start) so gameplay lookups never touch the disk. **[stutter]** Impact low-medium, effort small.
2. **Store a small header with length and checksum**, or `sync_all` before rename, so a damaged entry is detected and rebuilt instead of loaded. **[stability]** Impact medium, effort small.
3. **Evict files from old converter versions / cap total size**, and delete stale `.tmp-*` files at start. **[maintainability]** Impact low, effort small.
4. **Pack many small results into one file** (a pack file plus index) to cut per-file open/scan costs on Windows. **[stutter]** Impact low-medium, effort medium.

## Related
- [[larp-gpu - shader cache]], [[larp-gpu - pipeline (title pipelines and shader translations)]]
- [[larp-core - config, policy, switches and keyboard pad]]
