---
crate: larp-gpu
files:
  - crates/larp-gpu/src/pipeline/created.rs (1369 lines)
  - crates/larp-gpu/src/pipeline/manifest.rs (1337 lines)
lines: 2706
tags: [audit, audit/larp-gpu, topic/pipelines, topic/disk-cache, topic/stutter]
aliases: [created-pipelines.bin, created-shaders.bin, drawn-pipelines.txt, quad-pipelines.txt, pipeline creation list, replay list, warm manifest, warm-manifest-v2, VICPSOS1, VICPSHD1, VICMAN02, LARP_WARM_MANIFEST, manifest identity, RUNTIME_ONLY, sibling keys, drawn history]
---
# Pipeline creation lists and the warm manifest (created.rs, manifest.rs)

**In one paragraph:** The game creates the same ~84,000 pipelines in every run, about 60,000 before its menu and 23,500 more just ~23 s before the world appears (`created.rs:5-15`). Compiling that second batch from scratch takes minutes. `created.rs` writes every creation to disk (its shaders and its settings) so the **next** launch can start compiling all of them while the menu is still showing. It also remembers which pipelines were actually **drawn** and which needed a "quad mask" variant, so those get loaded into RAM first. `manifest.rs` is a speed-up on top: a table from each pipeline's key to the name of its compiled blob on disk, valid only for exactly the same build and settings, so a later launch can skip a pipeline whose blob exists **without even translating its shaders** to work out the blob name.

## At a glance
| | |
|---|---|
| Job | Record title pipeline creations, their shader containers, drawn keys and quad keys; replay them at start; map pipeline keys to blob names (warm manifest) |
| Runs on | `note*` on title threads (just a mutex push); `save` on a blob writer thread every 20 s and at exit; `list`/`containers` on `larp-pipelines-listed` at start; `manifest::load` on the listing thread; `expected`/`note` on pipeline workers |
| Hot path? | `note_drawn`/`note_quad` run on the first draw of each pipeline (mutex + HashSet insert). Otherwise startup and background only |
| Depends on | [[larp-gpu - pipeline blobs (on-disk PSO cache)]] (folder, writer, `save_created`), [[larp-gpu - pipeline host (host PSO building and root signatures)]] (`GraphicsState::read`), [[larp-gpu - pipeline make (compile queue, workers and memory limits)]] (`key_of`), [[larp-gpu - shader cache (translated shader disk cache)]] and [[larp-gpu - shader replace (replacement shaders)]] (manifest identity) |
| Used by | `make::listed`/`created`/`ready`, `pipeline::hand_out`, `pipeline::drawn_shaders_to_prepare` (offline warm) |

## How it works

### 1. Recording a creation (`created.rs`)
- `Record` (`crates/larp-gpu/src/pipeline/created.rs:74`) is filled during `create_stream`: each shader as stage number + 8-byte hash (`Record::shader`, `created.rs:88`), and each accepted stream subobject as type, length, data. Input layouts are written out by value (names and fields) since the title's pointers die after the call (`created.rs:102-138`).
- `note(key, record, shaders)` (`created.rs:171`) puts a new key's record and any new shader containers (as `Arc<Shader>`, no copy) aside in `NOTED`. `note_quad` and `note_drawn` (`created.rs:188`, `201`) do the same for keys a draw asked a quad variant of, or actually drew. Nothing is kept without a cache folder.
- `save()` (`created.rs:417`), called by a blob writer (see blobs note), first indexes the files once (keys only, `load_disk`, `created.rs:318`), then appends only what the files lack, containers first so the list never names a missing shader. Writes use `append` (`created.rs:335`): truncate to the last whole record (so a crash-torn tail is overwritten), buffered 1 MiB writes, then `sync_data`. Failures put the data back for the next save.

Files beside the blobs:
| File | Content |
|---|---|
| `created-pipelines.bin` | tag `VICPSOS1`, then length-prefixed records |
| `created-shaders.bin` | tag `VICPSHD1`, then length-prefixed shader containers (the raw console shaders) |
| `drawn-pipelines.txt` | one 32-hex key per line: pipelines actually drawn |
| `quad-pipelines.txt` | keys whose quad mask variant was drawn |

Readers stop at the first incomplete record (`read_records`, `created.rs:284`); real I/O errors propagate so a failed scan cannot truncate a file (`created.rs:268-280`). Text key files accept LF/CRLF, skip junk and overlong lines, and fix a torn last line before appending (`read_key_lines`, `append_keys`, `created.rs:355-410`).

### 2. Replaying at start
- `list()` (`created.rs:1190`) reads the **whole** `created-pipelines.bin` into memory and parses it (`parse`, `created.rs:1022`). Identical state streams are shared (`Rc<Stream>`) and decoded lazily into `GraphicsState` through the very same `GraphicsState::read` the live path uses, so replay follows any change to how state is read (`Stream::decode`, `created.rs:868`).
- `containers()` / `selected_containers(needed)` (`created.rs:595-612`) stream `created-shaders.bin`, hashing containers in parallel batches (up to 8 threads, 4096 records or 16 MiB per batch, `created.rs:503-569`), keyed by 16-hex hash. `StoredShader::resolve` (`created.rs:581`) hands the bytes to the global shader table once, reusing the title's own copy if it already created that shader.
- `drawn()` / `quads()` (`created.rs:805-814`) read the key files.
- `sibling_keys` (`created.rs:835`): for the optional `LARP_WARM_SIBLINGS` prediction, other pipelines with exactly the same ordered shader set as a drawn one, up to a limit.

### 3. The warm manifest (`manifest.rs`)
- File: `warm-manifest-v2-<identity hex>.bin` in the blobs folder: `VICMAN02`, 32-byte identity, sorted 32-byte records (16-byte pipeline key, 16-byte blob name), BLAKE3 digest of everything (`manifest.rs:25-31`, `48-57`). Any damaged byte discards the whole file (`decode`, `manifest.rs:520`; tested byte by byte at `manifest.rs:1231`).
- **Identity** (`Parts`, `manifest.rs:654`; `identity_now`, `manifest.rs:708`): blobs folder, **BLAKE3 of the whole executable**, translation settings (loop limit, view heap limits, wave size, float mode, AMD settings, NVIDIA flag, shader optimisation level, every `larp_shader::SWITCHES` env var), the post-effect strip settings (vignette, gradient, depth of field, heat haze), diagnostics build flag, shader replacement identity, static sampler identity, **path and full-file hash of `d3d12.dll` and `D3D12Core.dll`**, and every `LARP_*`/`VKD3D_*` env var except a long `RUNTIME_ONLY` allow-list (`manifest.rs:62-242`) of switches known not to affect pipelines.
- `load()` (`manifest.rs:334`) runs on the listing thread before the list is queued; it hashes the exe and DLLs, reads the file, touches its modified time for retention, and logs "pipeline warm manifest: loaded, pipelines with a blob on disk are passed over undescribed" with entry count and ms.
- `warm_decision` (`manifest.rs:292`): only for warm-only jobs whose key is listed **and** whose blob is on disk: `On` = skip, `Verify` = build anyway and compare names (warn up to 16 mismatches), `Off` = normal.
- `note` (`manifest.rs:422`) records key -> name after each graphics/mesh make; names that include this run's own sampler tag are never stored (and drop the entry). `forget` removes entries that failed verification.
- `flush` (`manifest.rs:480`) is called from `blobs::save_created`: snapshot under lock, sort and hash outside it, write to `.tmp` + `sync_data` + rename. After the first successful write, `trim_manifests` (`manifest.rs:590`) keeps at most 8 manifests (newest by modified time), never touching v1 files, temp files or unrecognised ones.

## File by file
- **`crates/larp-gpu/src/pipeline/created.rs`**: recording, saving and replaying creations and the drawn/quad key lists. Tests (`replay_tests`, `stream_tests`, `tests`): torn headers/lengths/bodies stop replay at the same record the save index does; selected replay keeps only requested containers; runs of empty records; large records across buffers and read errors discard partial results; parallel hashing keeps the last duplicate; replay hands a container off once and reuses the title's copy; an ignored WARP test (`LARP_WARP=1`, `LARP_TEST_COMPUTE_CONTAINER`) that offline preparation reads drawn history without opening hardware; sibling selection bounds; identical streams share decoded state; empty vs absent stream; incomplete subobjects; key file parsing with junk, CRLF, invalid UTF-8, read errors, torn last lines; an exclusively locked file is an error not "empty"; append replaces an incomplete tail and writes the tag once.
- **`crates/larp-gpu/src/pipeline/manifest.rs`**: the warm manifest. Tests: sort order and round trip; float mode changes the translation identity; each of 16 identity parts changes it; runtime-only env vars are left out (and listed inputs are not); `LARP_VIEW_STRIPES` is runtime-only; a long list of runtime knobs reuses entries while description inputs (e.g. `LARP_SHADER_REPLACE`, `VKD3D_CONFIG`, `LARP_AMD_GLASS_PREPASS`) invalidate; two identities share one folder; v1 is never imported or overwritten; damaged manifests rebuild; retention keeps 8 and ignores unknown files; a failed checkpoint retries; any damaged byte rejects; digest alone is not enough; only 32-hex keys kept; run-own sampler names dropped; the decision table; switch parsing.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `Record` / `note` / `note_drawn` / `note_quad` | `created.rs:74`, `171`, `201`, `188` | Put creations and draw history aside |
| `save` / `append` / `append_keys` | `created.rs:417`, `335`, `355` | Append to the files |
| `list` / `parse` / `Listed` | `created.rs:1190`, `1022`, `819` | Replay records |
| `containers` / `selected_containers` / `StoredShader` | `created.rs:595`, `601`, `575` | Replay shader containers |
| `drawn` / `quads` / `sibling_keys` | `created.rs:811`, `805`, `835` | History for preload priority |
| `manifest::load` / `expected` / `note` / `forget` / `flush` | `manifest.rs:334`, `409`, `422`, `445`, `480` | Warm manifest lifecycle |
| `warm_decision` | `manifest.rs:292` | Skip / verify / normal |
| `Parts::identity` / `identity_now` / `affects_blobs` | `manifest.rs:680`, `708`, `826` | What invalidates the manifest |
| `trim_manifests` | `manifest.rs:590` | Keep 8 newest |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `LARP_WARM_MANIFEST` | on | `0/off/false/no` off, `verify` checks names, anything else on (warns if unknown) | `manifest.rs:338` |
| Every other `LARP_*` / `VKD3D_*` not in `RUNTIME_ONLY` | - | Changing its value invalidates the manifest (not the blobs) | `manifest.rs:826-844` |
| `KEEP_MANIFESTS` | 8 | Manifests kept per folder | `manifest.rs:50` |
| `IO_BUFFER` / `BATCH_BYTES` / `BATCH_RECORDS` | 1 MiB / 16 MiB / 4096 | Replay I/O and hashing batches | `created.rs:240`, `503-504` |

## Log messages
- "pipeline warm manifest: loaded, pipelines with a blob on disk are passed over undescribed" / "no entries" / "off (LARP_WARM_MANIFEST)" (info), with `file` = current / none / invalid manifest / unreadable.
- "pipeline warm manifest: not read, written anew" / "off, the executable cannot be read" (warn).
- "pipeline warm manifest: an entry names another blob than the pipeline's (LARP_WARM_MANIFEST=verify), it is replaced" (warn, up to 16).
- "pipeline warm manifest: written" (debug); "LARP_WARM_MANIFEST: ... is none of ...; ignored" (warn).
- Saves are reported by the blobs writer ("pipeline creations: listed for the next start", "pipeline warm manifest: saved for the next start").

## Performance
- **Startup reads**: `list()` reads the entire creation list into RAM at once (`std::fs::read`, `created.rs:1192`); `containers()` streams the shader file (many MB of console shaders) and hashes all of it with up to 8 threads. On a SATA SSD this is seconds of I/O on the listing thread, overlapped with the menu.
- **Manifest identity** hashes the whole game executable plus `d3d12.dll` and `D3D12Core.dll` every launch (`manifest.rs:772-823`). For a large executable this is a few hundred ms of disk read and hashing on the listing thread **(unsure of exe size)**.
- **The manifest is a big win**: without it, every warm-only pipeline would need its shaders translated (or read from the shader cache) and its root signature built just to compute the blob name.
- `note_drawn` takes the `NOTED` mutex on each pipeline's first draw only; cheap.
- The creation list keeps growing across game patches (old records are never removed), and every old record is replayed at start, so after several game updates the startup queue includes pipelines the game no longer creates.

## Risks, bugs and oddities
1. **Any change to an "identity" env var or DLL wipes the manifest benefit** (not the blobs): e.g. a Windows update replacing `D3D12Core.dll`, or toggling a `LARP_*` switch not in `RUNTIME_ONLY`. The next start translates every listed pipeline again (slower start, no stutter in game). Confidence high.
2. **`RUNTIME_ONLY` is a hand-maintained allow-list** (`manifest.rs:62-240`): a new runtime-only switch not added there silently invalidates manifests; the opposite mistake (a pipeline-affecting switch added there) could make the manifest skip a pipeline whose blob name changed, although the blob is still checked on disk so the worst case is a missing preload. Confidence medium.
3. **The creation list never shrinks** (`created.rs:22-26` says the files are "to be deleted for a run to write anew" after format changes): stale records from old game versions are replayed and compiled forever. Confidence high.
4. **`list()` loads the whole file**: memory spike proportional to the list size (tens of MB) at start. Confidence medium, impact low on 64 GB.
5. **Record shaders with a non-hex hash are silently dropped** (`created.rs:89-92`), producing a record with fewer shaders than the pipeline; only the quad-mask synthetic shaders have such hashes and they are not recorded. Confidence low.

## How it could be improved
1. **[stutter] [low-end]** Prune `created-pipelines.bin` of records not created in the last N runs (track a per-run "seen" set and rewrite the file occasionally). Shrinks startup work after game patches. Impact medium, effort medium.
2. **[low-end]** Cache the executable/DLL hashes keyed by file size + modified time to avoid re-hashing large files every launch. Impact low-medium (faster start on SATA), effort small.
3. **[stutter]** Save `drawn-pipelines.txt` with a count or last-frame so preload can be ordered by how often/early a pipeline is drawn (world start area first). Impact medium, effort medium.
4. **[maintainability]** Invert `RUNTIME_ONLY` into an explicit list of pipeline-affecting switches declared next to each switch, checked by a test. Impact low, effort medium.
5. **[stability]** Log at info how many listed records reference shaders missing from `created-shaders.bin` (already counted as `without_a_stored_shader` in make) with a hint to delete the files. Impact low, effort small.

## Related
- [[larp-gpu - pipeline make (compile queue, workers and memory limits)]]
- [[larp-gpu - pipeline blobs (on-disk PSO cache)]]
- [[larp-gpu - pipeline host (host PSO building and root signatures)]]
- [[larp-gpu - shader cache (translated shader disk cache)]]
- [[larp-gpu - shader replace (replacement shaders)]]
