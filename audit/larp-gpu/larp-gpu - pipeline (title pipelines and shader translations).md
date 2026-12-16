---
crate: larp-gpu
files:
  - crates/larp-gpu/src/pipeline.rs (1732 lines)
lines: 1732
tags: [audit, audit/larp-gpu, topic/pipelines, topic/shader-translation, topic/stutter]
aliases: [pipeline state, PSO, title pipeline, shader container, shader translation, Translated, shed DXIL, LARP_SHED_DXIL, LARP_SKIP_PIPELINES, LARP_SHADER_SAVE, LARP_WORKER_STACK_MB, quad mask variant, structure builder, holding input, compile_slots, compile_budget, drawn_shaders_to_prepare]
---
# Title pipelines and shader translations (pipeline.rs)

**In one paragraph:** When the game asks the (emulated) console GPU to "create a pipeline", it hands over a *PSO* (pipeline state object: the bundle of shaders and fixed settings the GPU needs before it can draw). The console's shaders are AMD machine code inside a "container", which a PC GPU cannot run. `pipeline.rs` is the front door: it receives the game's create calls, stores each distinct shader container exactly once (deduplicated by a BLAKE3 content hash), and hands back a fake pipeline object. It does **not** build the real PC (D3D12) pipeline right away. The game creates about 60,000 pipelines in its first 20 seconds but draws with only a few dozen, so the real host pipeline is built lazily by background workers (see [[larp-gpu - pipeline make (compile queue, workers and memory limits)]]). This file also owns the per-shader translation (console code to PC DXIL) cache in memory, the "shed DXIL after warmup" memory saver, the quad-mask variants, and several public helpers the launcher uses (worker stack size, compile slot budget, input hold during startup).

## At a glance
| | |
|---|---|
| Job | Receive `CreateGraphicsPipelineState` / `CreateComputePipelineState` / `CreatePipelineState` (stream) from the title; deduplicate shaders; translate each shader once on first use; hand the host-pipeline job to `make` |
| Runs on | Title threads (create calls, often many at once during loading); pipeline worker threads (translation via `Shader::translated`); recording threads (`bound`, `host_pipeline`) |
| Hot path? | Partly. `host_pipeline`/`peek_host_pipeline`/`bound` run on every draw's pipeline bind and are lock-free fast paths. `create_*` runs in bursts at load. Translation is cold (once per shader) but expensive |
| Depends on | [[larp-gpu - pipeline make (compile queue, workers and memory limits)]], [[larp-gpu - shader cache (translated shader disk cache)]], [[larp-gpu - shader replace (replacement shaders)]], [[larp-gpu - pipeline created and manifest (creation lists and cache manifest)]], [[larp-gpu - pipeline blobs (on-disk PSO cache)]], `larp_shader` (the translator), `cullfirst`, `halves`, `descriptor::host` |
| Used by | Device method table (`create_graphics`, `create_compute`, `create_compute_x`, `create_stream`), command-list recording (`bound`, `host_pipeline`, `quad_pipeline`), draw code (`is_builder`, `is_skipped`, `note_drop`), launcher (`compile_slots`, `worker_builder`, `holding_input`, `use_pipeline_cache`, `save_pipeline_cache`, `wait_until_all_made`) |

## How it works

### 1. The title creates a pipeline
Three device entry points exist:
- `create_graphics` (`crates/larp-gpu/src/pipeline.rs:1153`) reads the plain graphics description: a root signature then five stage bytecodes in the order vertex, pixel, domain, hull, geometry (`GRAPHICS_STAGES`, `pipeline.rs:929`). It keeps only the shaders. Graphics state is `None`, so per the file's header comment (`pipeline.rs:12-16`) the plain graphics description gets **no host pipeline** ("shortcut").
- `create_compute` (`pipeline.rs:1169`) and `create_compute_x` (`pipeline.rs:1192`, device method 0x1f0, which ignores the console shader "extensions") keep the one compute shader.
- `create_stream` (`pipeline.rs:1241`) walks a "stream" description: a list of subobjects, each a 4-byte type then data, padded to 8 bytes. `subobject()` (`pipeline.rs:1214`) gives each known type's size and, for shader types, the stage name. The console numbers amplification/mesh as 23/24 (PC uses 24/25). An unknown type stops parsing with the warning "pipeline subobject: of unknown size, the rest of the description is ignored" (`pipeline.rs:1262`). Each subobject is offered to `host::GraphicsState::read` and, if accepted, copied into the creation record (`pipeline.rs:1276-1278`) so it can be replayed next run.

Each stage's bytes go through `copy` (`pipeline.rs:1108`) -> `shader` (`pipeline.rs:167`) -> `shared_shader` (`pipeline.rs:172`). The latter takes the global `SHADERS` mutex (`pipeline.rs:92`), keyed by the full 32-byte BLAKE3 of the container. A new container is copied into a `Shader` struct; its short `hash` is the first 16 hex digits (8 bytes) of the BLAKE3 (`pipeline.rs:182`). This 16-digit hash is the name used everywhere in logs, the replacement folder and `LARP_SKIP_PIPELINES`. `cull` marks shaders in the title's culling chain (`cullfirst`, `pipeline.rs:183`). Containers are **never freed** (`pipeline.rs:97`); `KEPT[0..2]` counts them and their bytes for the memory report.

### 2. Handing out the fake pipeline
`hand_out` (`pipeline.rs:1118`):
1. Builds `make::Pending::new(shaders, graphics)` (the job description for a host pipeline).
2. Checks `of_builder` (`pipeline.rs:855`): a single compute shader with a "spilled user-data table" is the console's ray-tracing structure builder (`XboxBvhBuilder.dll`). Its work is answered by host BVH code instead, so it never gets a host pipeline and its dispatches are dropped (`pipeline.rs:849-853`).
3. Otherwise each shader is added to the creation record, the record is noted for next run's list (`created::note`, `pipeline.rs:1136`), and the job is queued to the workers immediately (`make::created`, `pipeline.rs:1137`). So even though the doc comment says "made on first draw", in practice every non-builder pipeline is queued at creation and a draw raises its priority (see the make note).
4. Allocates the `Pipeline` COM-like object (`pipeline.rs:909`): an `Object` header, a 32-byte `packet` kept zero (asserted at offset 0x10, `pipeline.rs:926`), the shader list, a `bound` flag, the `host` job, an optional `quad` job and the `builder` flag.

The vtable `FUNCTIONS` (`pipeline.rs:1294`) has 24 slots; only QueryInterface, Release and GetDevice (`f[7]`) are filled; the rest come from `object::missing_table`.

### 3. Draw time: getting the host pipeline
- `bound` (`pipeline.rs:938`) runs when a command list binds a pipeline. A relaxed load then swap elects exactly one thread to log "pipeline: first bind" (trace) with each shader's hash and size. Cheap after the first time.
- `host_pipeline` (`pipeline.rs:959`) calls `make::ready`, which returns the built PSO or `None` while it is still being made (and starts/raises it). `None` means the draw is **dropped**, which is what the player sees as missing objects or a blank frame part, not as a hitch, unless the make code chooses to wait (see make note).
- `peek_host_pipeline` (`pipeline.rs:968`) is a non-blocking look that never queues anything, for read-only probes.
- `quad_pipeline` (`pipeline.rs:980`) lazily creates the "quad mask variant" job: a version whose pixel shader first kills pixels outside the draw's quad sample mask. Queued on first use.
- `making()`/`host_counts()` (`pipeline.rs:989-999`) give the performance panel: made by driver compile, loaded from the on-disk library, being made now, waiting.

### 4. Translating a shader (console code to DXIL)
`Shader::translated()` (`pipeline.rs:308`) is an inline fast path over a `OnceLock`; the slow path `translated_slow` (`pipeline.rs:317`) runs once per shader, on whichever thread asks first (usually a pipeline worker). Others asking at the same time block on the `OnceLock` until it finishes. Steps:
1. `replacement_abi` asks the shader cache whether a replacement for this hash needs the "unpromoted" binding layout (`pipeline.rs:323`).
2. `translate` (`pipeline.rs:786`) parses the container, decodes console programs, records whether it's a spilled structure-builder program, then gets DXIL from the **shader cache** (`shader_cache::host_shader*`, `pipeline.rs:803-811`) which either reads it from disk or runs the translator. `probe_view_limit()` is called first because translation depends on the descriptor heap cap (`pipeline.rs:794`).
3. If translation fails but a replacement shader exists with its own interface, `untranslated` (`pipeline.rs:765`) builds a translation record from the replacement alone (debug log "shader: does not translate, its replacement is used without a translation").
4. If `LARP_SHADER_SAVE=<dir>` is set, the original container (`.cdxil`) and translated DXIL (`.dxil`) are written to that folder named `<hash>.<stage>` (`pipeline.rs:343-351`). This runs on every translation and does synchronous file writes.
5. `replace` (`pipeline.rs:699`) applies a replacement shader from the replacement folder, unless the shader cache says screen effects ("postfx") were stripped from this program; then the stripped translation is kept and an info line explains why (`pipeline.rs:706-714`). `select_replacement` (`pipeline.rs:718`) encodes the rules and is unit-tested.
6. `halves::translated` is told; diagnostics counters for LDS meetings, live quad kills and lane reads are bumped (diagnostics builds only).
7. `store_dxil` (`pipeline.rs:222`) moves the DXIL into a sheddable `Mutex<Option<Arc<[u8]>>>` and adds it to `KEPT[2..4]`.
8. Failure logs **"shader: does not translate, its pipelines' draws are dropped"** (warn, `pipeline.rs:392`).

The time spent is added to `TRANSLATION_NS` (`pipeline.rs:615`) by `timed` (`pipeline.rs:620`): slot 0 for the thread that did the work, slot 1 for threads that waited on it. This feeds the "host pipelines: all made" log line.

`native_half` (`pipeline.rs:816`) fills `Translated`: which console resources the code reads (`used`), whether it can store to buffers, to raw addresses, or to images (`store_flags`, `pipeline.rs:868`, one decode pass over the GFX10 instructions; undecodable code or indirect jumps `s_setpc_b64`/`s_swappc_b64` "fail closed" as storing), and the compute thread-group size.

Other translation variants, each in its own `OnceLock`:
- `unreplaced_translated` (`pipeline.rs:436`): the pure translation without the replacement, only built if D3D12 refuses a pipeline that used a replacement.
- `unpromoted_translated` (`pipeline.rs:474`): translation with no bindings promoted out of tables, used when the root signature would exceed D3D12's 64-DWORD limit. Stored in a separate global map whose `OnceLock`s are `Box::leak`ed (never freed; `pipeline.rs:478-485`).
- `quad_translated` (`pipeline.rs:535`): pixel-only quad-mask variant; none for replaced pixel programs (warn "quad mask variant: none for a replaced pixel program...").
- `quad_mask_stage` (`pipeline.rs:658`): when a pipeline has no pixel shader, makes a tiny pixel stage from the vertex stage's DXIL that only kills by the mask.

### 5. Shedding DXIL after warmup (memory saver)
`shed_dxil` (`pipeline.rs:140`) is called once warmup ends (from make). For every shader and each of the normal, quad and unreplaced slots, `shed_slot` (`pipeline.rs:590`) frees the held DXIL **only if** the slot is not a replacement and the on-disk shader cache returns byte-identical DXIL (`shader_cache::cached_dxil` probe, `pipeline.rs:601`). Later pipelines reload DXIL from the disk cache without re-pinning it (`dxil_bytes_with`, `pipeline.rs:266`). It logs "shader translations: shed DXIL blobs after warmup (reloaded from shader cache on demand)" with the count and MB freed. Disabled by `LARP_SHED_DXIL=0/off/false/no`. Ported from a fork called DarlingLucia (commit `03ad2d8`).

Note the cost: the probe reads every cached DXIL back from disk at the moment warmup ends, one shader at a time on the calling thread (`pipeline.rs:150-161`). On a SATA SSD with thousands of shaders this is a burst of disk reads at the end of loading. **(unsure)** which thread calls it; see the make note.

### 6. Skipping pipelines (debug)
`LARP_SKIP_PIPELINES=hash1,hash2` (`pipeline.rs:1026-1039`): comma list of 16-hex-digit shader hashes; any pipeline containing one is skipped (its draws dropped), except pipelines in the culling chain. Malformed hashes warn "LARP_SKIP_PIPELINES: expects 16-digit shader hashes, this one is ignored".

### 7. Diagnostics drop counting
In `diagnostics` builds, `note_drop` (`pipeline.rs:1048`) records why a draw was dropped ("no pipeline set", "skipped shader X", or make's reason such as "being made"), also writing a `DROPPED ...` line to the capture listing. `take_drops` (`pipeline.rs:1098`) returns them sorted by count, ties by name so frame reports are stable.

### 8. Launcher-facing helpers
- `use_pipeline_cache(dir)` / `save_pipeline_cache()` / `prepare_host()` / `save_lists_soon()` / `removal_note()` forward to [[larp-gpu - pipeline blobs (on-disk PSO cache)]].
- `feed_watchdog_at(at)` (`pipeline.rs:1338`): the title's watchdog heartbeat address, fed while title threads wait for pipelines.
- `holding_input()` (`pipeline.rs:1356`): keyboard/mouse/controller input is held while startup compilation is active, **unless** a verified "render phase wait" hook was installed (`render_phase_wait_installed`, `pipeline.rs:1346`). Tested at `pipeline.rs:1370`.
- `wait_until_all_made()` (`pipeline.rs:1380`): blocks a title thread until the queue is empty.
- `compile_slots(max)` / `compile_budget(max)` (`pipeline.rs:1388-1412`): how many compile threads memory allows, from make's commit/physical memory sample, and which limit (commit charge or RAM) is tighter. Test `offline_limit_only_reports_reduced_parallelism` (`pipeline.rs:1415`) shows: ~1.9 GB commit free with 8 asked gives 2 slots; 800 MB RAM free gives 1 slot.
- `drawn_shaders_to_prepare()` (`pipeline.rs:1426`): for offline cache warming; returns hashes of shaders from pipelines that were actually **drawn** in earlier runs and whose PSO blob is not already valid in the cache manifest (hardware only, not WARP).
- `worker_builder()` (`pipeline.rs:1468`): thread builder for workers that translate shaders and create pipelines. Stack 8 MiB native, 64 MiB on Wine (vkd3d's compiler needs deep stacks), `LARP_WORKER_STACK_MB` overrides, 0 leaves the Rust default, capped at 1024. Tested at `pipeline.rs:1479-1494`.
- `left_out_on_amd(hash)` and `set_glass_safe_device`: AMD glass prepass policy, from make.
- `stacks_at_stall(dump)` (`pipeline.rs:1326`): the stall watcher prints every thread's stack once per run at its second stall report.

## File by file
**`crates/larp-gpu/src/pipeline.rs`** holds everything above plus the module declarations (`blobs`, `created`, `host`, `samplers`, `make`, `manifest`, and test-only `cache_hardware`, `pipeline.rs:19-20, 1302-1307`). Its tests: `offline_and_gameplay_share_replacement_and_fallback_rules` (`pipeline.rs:734`), `only_a_working_render_phase_barrier_allows_input_during_startup` (`pipeline.rs:1370`), `offline_limit_only_reports_reduced_parallelism` (`pipeline.rs:1415`), two worker stack tests (`pipeline.rs:1479-1494`), and the `shed_tests` module (`pipeline.rs:1578-1732`) which checks the `LARP_SHED_DXIL` parser, that `store_dxil` moves bytes, that shedding/reloading round-trips for normal and quad variants without re-pinning, that opt-out, replaced and not-persisted shaders are not shed, and that missing disk entries keep resident bytes. The tests serialize on a `DXIL_FIXTURES` mutex because `KEPT` is process-wide.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `Shader` | `pipeline.rs:65` | One deduplicated console shader container plus its lazily made translations |
| `SHADERS` | `pipeline.rs:92` | Global map BLAKE3 -> `Arc<Shader>`, one mutex |
| `KEPT` | `pipeline.rs:96` | Counters: containers, container bytes, translations, DXIL bytes |
| `Translated` | `pipeline.rs:198` | Host shader, used resources, store flags, thread size, replaced flag, sheddable DXIL, binding plan |
| `Translated::plan` | `pipeline.rs:230` | Binding plan (`host::Plan::of`) computed once |
| `Shader::translated` | `pipeline.rs:308` | Translation on first use |
| `Shader::dxil_bytes(_for)` | `pipeline.rs:254-265` | DXIL for PSO creation, reloading from disk if shed; `lean` picks the unpromoted variant |
| `shed_dxil` | `pipeline.rs:140` | Frees DXIL copies that the disk cache can supply again |
| `translate` | `pipeline.rs:786` | Calls the shader cache for normal / quad / unpromoted DXIL |
| `store_flags` | `pipeline.rs:868` | Decodes console code to see if it writes memory |
| `Pipeline` | `pipeline.rs:909` | The object handed to the title |
| `hand_out` | `pipeline.rs:1118` | Records and queues the host pipeline job |
| `create_stream` / `subobject` | `pipeline.rs:1241`, `1214` | Stream description parser |
| `host_pipeline` / `peek_host_pipeline` / `quad_pipeline` | `pipeline.rs:959-986` | Draw-time lookup |
| `skipped_shader` | `pipeline.rs:1026` | `LARP_SKIP_PIPELINES` |
| `compile_budget` / `budget_for` | `pipeline.rs:1405-1412` | Memory-limited compile thread count |
| `drawn_shaders_to_prepare` | `pipeline.rs:1426` | Offline warm list |
| `worker_builder` | `pipeline.rs:1468` | Worker thread stack size |
| `holding_input` | `pipeline.rs:1356` | Input hold during startup compile |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `LARP_SHED_DXIL` | on | `0/off/false/no` keeps all translated DXIL in RAM after warmup | `pipeline.rs:117-120` (read once) |
| `LARP_SHADER_SAVE` | unset | Folder to dump every shader's console container and translated DXIL | `pipeline.rs:343` (every translation) |
| `LARP_SKIP_PIPELINES` | empty | Comma list of 16-hex shader hashes whose pipelines are skipped | `pipeline.rs:1029` (once) |
| `LARP_WORKER_STACK_MB` | 8 (native), 64 (Wine) | Stack size of pipeline worker threads; 0 = Rust default; max 1024 | `pipeline.rs:1470` |
| Stream subobject sizes | table | Unknown subobject kinds stop parsing | `pipeline.rs:1214` |

## Log messages
- "shader: does not translate, its pipelines' draws are dropped" (warn): translator failed and no replacement; anything using this shader will be invisible.
- "shader: does not translate, its replacement is used without a translation" (debug).
- "shader replacement not used: screen effects are left out of this program, its replacement has them; the translation without them is used" (info).
- "shader: unreplaced fallback does not translate" / "shader: unpromoted fallback does not translate" (warn).
- "quad mask variant: none for a replaced pixel program..." / "quad mask variant: does not translate..." / "quad mask variant: no pixel stage made" (warn): draws with a quad sample mask are drawn whole (slightly wrong pixels at edges, not missing).
- "shader translations: shed DXIL blobs after warmup (reloaded from shader cache on demand)" (info) with `count` and `freed_mb`.
- "shader: shed DXIL could not be reloaded from shader cache" (warn): a late pipeline needed DXIL that was shed and the disk read failed, so that pipeline is not made.
- "pipeline subobject: of unknown size, the rest of the description is ignored" (warn).
- "LARP_SKIP_PIPELINES: expects 16-digit shader hashes, this one is ignored" (warn).
- "pipeline: first bind" / "pipeline: created" / "shader: translated" (trace only).

## Performance
- **`SHADERS` mutex** (`pipeline.rs:173`) is taken on every shader of every pipeline creation, while hashing has already happened outside the lock. 60,000 creations in 20 s across a few title threads is ~3,000/s; a HashMap lookup per shader is cheap, so contention should be minor, but the copy of new containers (`bytes.into_owned()`, `pipeline.rs:184`) happens inside the lock.
- **BLAKE3 of every container on every create** (`pipeline.rs:168`) even when it is a duplicate. BLAKE3 is fast (GB/s), so small.
- **Translation** happens once per unique shader, mostly on pipeline workers, and reads/writes the disk shader cache. Threads that need the same shader block on its `OnceLock` (counted in `TRANSLATION_NS[1]`).
- **Memory**: containers are never freed. Translated DXIL is freed after warmup if reloadable. The unpromoted map leaks one small box per (hash, stage, quad) used. With 64 GB RAM this does not matter on the owner's PC; on 16 GB machines it matters more.
- **Draw-time**: `host_pipeline` is a couple of atomic loads when ready. A dropped draw costs nothing on the CPU but is a missing object on screen.
- **Shedding** does a full disk read and compare of each cached translation in one burst (`pipeline.rs:601`): on a ~550 MB/s SATA SSD this could be noticeable at the warmup boundary if the cache is hundreds of MB.

## Risks, bugs and oddities
1. **Plain graphics description never gets a host pipeline** (`pipeline.rs:12-16`, `1165` passes `graphics = None`). If a title uses `CreateGraphicsPipelineState` rather than streams, those draws are dropped. Documented shortcut. Confidence high that it is intentional; medium on impact for this title.
2. **Mesh, tessellation and geometry pipelines get no host pipeline** (`pipeline.rs:12-14`). Effects using them are invisible. Confidence high (documented).
3. **Doc comment says host pipelines are made on first draw** (`pipeline.rs:6-8`) but `hand_out` queues every non-builder pipeline at creation (`pipeline.rs:1137`). The ordering/priority logic in make decides what is actually compiled first. Confidence medium (depends on what `make::created` does; see that note).
4. **`LARP_SHADER_SAVE` writes on the translating thread** with no error reporting (`pipeline.rs:345-350`). Debug-only, but it would add stutter if left on. Confidence high.
5. **Shed probe reads all DXIL from disk** synchronously (`pipeline.rs:150-161`, `601`). Confidence medium that it is noticeable.
6. **Leaked `OnceLock`s** for unpromoted translations (`pipeline.rs:484`): bounded by the number of shaders that need it; low risk.
7. **`subobject` table unknown kinds stop parsing** (`pipeline.rs:1261-1267`): later subobjects (for example blend or depth state) would be lost, making a wrong-looking pipeline. Confidence medium; logged.
8. **Store flags fail closed** (`pipeline.rs:870-871`): an undecodable program is treated as storing everywhere, which can force extra barriers elsewhere (performance, not correctness). Confidence medium.

## How it could be improved
1. **[stutter] [low-end]** Move `shed_dxil`'s disk probe off any latency-sensitive thread and rate-limit it (for example 32 shaders per tick on an idle-priority thread). Impact medium, effort small.
2. **[low-end]** Instead of probing disk to prove reloadability, keep a hash of the DXIL from when it was written to the cache and compare hashes; avoids reading hundreds of MB at the warmup boundary. Impact medium, effort medium.
3. **[visual]** Implement host pipelines for the plain graphics description (it already parses root signature and stages; the graphics state would need a non-stream reader). Impact unknown for this title (likely low), effort medium.
4. **[stability]** In `create_stream`, when an unknown subobject is hit, mark the pipeline as "incomplete" so it is not compiled with missing state (and logged once per kind rather than per pipeline). Impact low, effort small.
5. **[stutter]** Copy the container bytes outside the `SHADERS` lock: hash, check presence, allocate, then insert with a second lookup. Impact low, effort small.
6. **[maintainability]** Fix the header comment to match the "queued at creation, prioritized on draw" behaviour. Impact low, effort small.
7. **[low-end]** Free containers of shaders whose every pipeline was released and whose DXIL is on disk (reference count via `Arc::strong_count` on `SHADERS`). Helps 16 GB machines; little for 64 GB. Impact low, effort medium.

## Related
- [[larp-gpu - pipeline make (compile queue, workers and memory limits)]]
- [[larp-gpu - pipeline host (host PSO building and root signatures)]]
- [[larp-gpu - pipeline blobs (on-disk PSO cache)]]
- [[larp-gpu - pipeline created and manifest (creation lists and cache manifest)]]
- [[larp-gpu - shader cache (translated shader disk cache)]]
- [[larp-gpu - shader replace (replacement shaders)]]
- [[larp-gpu - drivercache (driver shader cache control)]]
