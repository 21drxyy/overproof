---
crate: larp
files:
  - apps/larp/src/translate.rs (1195 lines)
  - apps/larp/src/shader.rs (236 lines)
lines: 1431
tags: [audit, audit/larp, topic/shader-translation, topic/developer-tools, topic/shader-preparation]
aliases: [vodka translate, translate command, shader-info, shader survey, offline translator, translation report, worker_threads, Skipped reasons, VertexStubs, stub vertex shader, MAX_FILE, LARP_HOST_MAX_WAVE, LARP_HOST_NVIDIA, LARP_EMIT_DUMP, LARP_VIEW_LIMIT, LARP_DXIL, --validate, --list, decision 0003]
---
# Offline shader survey tools (`translate` and `shader-info`) and shared preparation helpers

**In one paragraph:** these two files hold two developer commands of `vodka.exe` and a few helpers that the real [[larp - prepare-shaders (shader preparation modes)]] step reuses. `vodka shader-info <folder>` lists every shader container found in the game files and what kind it is. `vodka translate <folder>` pushes every shader through every stage of the translator and prints a long statistics report of what works and what fails (and, with flags, validates the result and builds test pipelines). Players never run these directly, but the helpers in `translate.rs` decide **how many worker threads shader preparation uses**, how stub partner shaders are built for pipeline checks, and how the "skipped" reasons are summarised in the preparation output.

## At a glance
| | |
|---|---|
| Job | Developer reports on shader coverage; shared helpers for prepare-shaders |
| Runs on | Command line only. `translate` spawns a pool of worker threads per input file; `shader-info` is single-threaded |
| Hot path? | No |
| Depends on | [[larp-shader - emit]], [[larp-shader - structure]], [[larp-shader - resource]], [[larp-shader - io]], [[larp-gpu - pipeline]], [[larp-gpu - shader_replace]], [[larp-game - sgd5]] |
| Used by | `apps/larp/src/main.rs:311-332` (commands), [[larp - prepare-shaders (shader preparation modes)]] (helpers) |

## How it works

### `shader-info` (`apps/larp/src/shader.rs:77-227`)
1. Walks every file under the given paths; skips files over 2 GiB with `skipping large file <path>` (`shader.rs:85-92`). Reads each file whole into memory (`shader.rs:93`).
2. `sources()` (`shader.rs:40-56`) lists every container: all packed records of an SGD5 archive (if the file is one), then every raw `DXBC` the container parser accepts, with exactly the parsed size (so bytes after it are not part of its hash).
3. For each container it counts: has a DXIL part, has parsable LLVM bitcode, PC-standard layout, Xbox extras (`XDAT` prefix, `xbop` trailer), program kind, whether it carries native console GPU code ("native programs") and which stages, whether that code decodes, how many instructions, and opcodes missing from the decoder's table (`shader.rs:96-187`).
4. With `--disasm` it prints each native program's code size, FNV-1a key (what a hand-made replacement rule is keyed by), layout, used resources and every decoded instruction (`shader.rs:127-140`, `format_instruction` at `shader.rs:229-236`).
5. Prints totals; the 10 most common unknown opcodes; and "(none found: shaders may sit in compressed or encrypted archives)" when nothing was found (`shader.rs:190-226`).

### `translate` (`apps/larp/src/translate.rs:215-366`)
1. Loads hand-made shader replacements exactly as the game does (`translate.rs:224`).
2. Optional environment: `LARP_HOST_MAX_WAVE` translates as for a GPU whose waves have at most that many lanes (`translate.rs:225-229`); `LARP_HOST_NVIDIA=1/on/true` translates as for an NVIDIA host (`translate.rs:230-234`); `LARP_VIEW_LIMIT` (read in `main.rs:323-327`) translates as for a host whose view heap is capped.
3. `--validate` loads Microsoft's `dxil.dll` validator (`LARP_DXIL`, else the newest Windows SDK's, per `main.rs:166-168`) and prints `validator <path>` (`translate.rs:235-243`). Each worker loads its own validator (`translate.rs:275-278`); if any fails to load, the whole batch fails (test `translate.rs:1071-1082`).
4. `--pipelines` opens **one** shared D3D12 device for the whole run (`open_host`, `translate.rs:875-877`). Earlier versions made one per worker, which could mean one per logical processor (comment `translate.rs:868-874`, issue #129).
5. For each file: reads it whole, lists its containers with `sources()`, and starts a pool of `min(threads, containers)` workers that pull containers by an atomic index (`translate.rs:251-288`). A new pool is spawned for every file.
6. Per container (`translate`, `translate.rs:368-408`): hashes the bytes (the first 16 hex digits are the `hash=` name used in run logs such as "first bind", "shader does not translate", "host pipeline refused", comment `translate.rs:379-381`); rejects containers without a DXIL part ("no DXIL part (SM5 or older)"); skips containers whose DXIL code is identical to one already seen (counted as duplicates); extracts native programs.
7. Per program (`translate_program`, `translate.rs:451-597`), in order: build the IR (`spill::build`); substitute listed structure walks as host ray queries; structure the control flow; trace resources (descriptors, scalar loads); raise inputs/outputs; then emit DXIL. Each stage's failure is tallied with its reason and one example. After emission: counts kills whose lanes continue with their quad ("live quads") and compute programs split into two host waves around shared-memory (LDS) accesses; applies a hand-made replacement if one matches; then `check`.
8. A pixel program that fails while using "live quads" is retried once with killed lanes leaving at the kill, as the runtime does (`translate_programs`, `translate.rs:410-448`).
9. A program that did not emit but has a hand-made replacement with its own interface is replaced and checked anyway (`translate.rs:579-595`).
10. `check` (`translate.rs:600-688`): with `--list` notes half-precision views, slot views and raw view shifts (t253); with `LARP_EMIT_DUMP=<dir>` and `--list` writes every emitted shader to a file; with `--pipelines` builds a test pipeline (skipping AMD-excluded hashes) through `check_pipeline`; with `--validate` runs the validator, and on failure (with `LARP_EMIT_DUMP`) writes up to three failing examples per reason (`.dxil` + `.txt`).
11. Prints the report (`translate.rs:290-364`) and the failure reasons sorted by count.

### Shared helpers used by prepare-shaders
- **`worker_threads`** (`translate.rs:911-930`): translation only = `--jobs` or every logical processor; with pipelines = `--jobs` clamped 1..24, else 3/4 of logical processors clamped 2..24, at most 8 on an AMD GPU (AMD compiler crash, larp #208); then limited by memory "slots". On a 12-thread CPU with NVIDIA: 12 for Fast, 9 for Full/Balanced. Tests at `translate.rs:1172-1194`.
- **`spawn_workers` / `pool`** (`translate.rs:880-902`): scoped threads built by `larp_gpu::pipeline::worker_builder` (8 MiB stack by default, `LARP_WORKER_STACK_MB`; test `translate.rs:1084-1115`). `pool` keeps the first error and returns it after all threads end.
- **`check_pipeline`** (`translate.rs:201-213`): builds the right kind of test pipeline per stage inside `with_offline_shader`, which names the shader for the native compiler crash guard.
- **`VertexStubs`** (`translate.rs:173-199`): a pixel shader needs a vertex shader partner. The stub depends only on the pixel shader's input signature (ISG1 part). Each worker keeps the last 16 stubs (`LIMIT`), and does not cache entries over 16 KiB or shaders without an ISG1 part. Tests `translate.rs:1124-1170`.
- **`Skipped`** (`translate.rs:937-983`, adapted from Beer-by-Foxhound 3a862ed): groups translation failures by the first line of the error, cut to 160 characters, with every digit replaced by `#` so "opcode 12 at 40" and "opcode 15 at 96" count as one reason. Keeps the 8 smallest hashes per reason regardless of thread order (deterministic output) and prints at most 40 reasons plus "and N more reasons". Tests `translate.rs:995-1028`.
- **`input_files`** (`translate.rs:985-989`): every file up to `MAX_FILE` (2 GiB) under the paths.
- **`MAX_FILE`** and **`Source`/`sources`** in `shader.rs:12-56`.

## File by file
- **`apps/larp/src/translate.rs`**: the `translate` command (tallies, per-program pipeline through the translator, validation, test pipelines, report) and the helpers above. Tests (`translate.rs:991-1195`): Skipped grouping and sorting; Skipped caps and deterministic examples; one host device shared by every worker across batches; translation-only pool runs without a device; one failing validator fails the batch; worker stack size honours `LARP_WORKER_STACK_MB` (Windows, in a child process); `Host` and `HostShader` are thread-safe; stub cache reuse and eviction; invalid, missing and oversized signatures are not cached; worker counts under commit headroom.
- **`apps/larp/src/shader.rs`**: `MAX_FILE`, the `Source` type (raw container or packed SGD5 record) and `sources()`, plus the `shader-info` command and its instruction formatter. No tests in this file (discovery's tests compare against `sources()`).

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `Tally` | `translate.rs:22-163` | All counters of a translate run; `fail` records a reason with one example; `merge` sums worker tallies |
| `Checks` | `translate.rs:167-171` | Per-worker validator, shared device, stub cache |
| `VertexStubs` | `translate.rs:173-199` | Small per-worker cache of stub vertex shaders |
| `check_pipeline` | `translate.rs:201-213` | Test pipeline per stage with stub partners |
| `run` | `translate.rs:215-366` | The `translate` command |
| `translate` / `translate_programs` / `translate_program` | `translate.rs:368-597` | One container / its programs / one program through all stages |
| `check` | `translate.rs:600-688` | Dumps, pipeline check, validation |
| `counter` | `translate.rs:692-714` | Picks the right counter for graphics, compute or mesh |
| `tally_io`, `tally_resources`, `tally_structured` | `translate.rs:716-862` | Detailed statistics per stage |
| `open_host` | `translate.rs:875-877` | One device for the whole run |
| `pool`, `spawn_workers` | `translate.rs:880-902` | Scoped worker threads |
| `worker_threads` | `translate.rs:911-930` | How many workers |
| `Skipped` | `translate.rs:937-983` | Grouped skipped-shader report |
| `input_files` | `translate.rs:985-989` | File walk with the size limit |
| `MAX_FILE` | `shader.rs:13` | 2 GiB file size limit |
| `Source`, `sources` | `shader.rs:16-56` | Container listing within one file |
| `run` (shader-info) | `shader.rs:77-227` | The `shader-info` command |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `LARP_HOST_MAX_WAVE` | unset | Translate as for a host with at most N lanes per wave | `translate.rs:227-229` |
| `LARP_HOST_NVIDIA` | unset | `1`/`on`/`true`: translate as for an NVIDIA host | `translate.rs:230-234` |
| `LARP_EMIT_DUMP` | unset | Folder to write emitted / failing DXIL | `translate.rs:626-637`, `translate.rs:667-684` |
| `LARP_VIEW_LIMIT` | unset | Translate as for a capped view heap | `main.rs:325-327` |
| `LARP_DXIL` | newest SDK dxil.dll | Validator DLL | `main.rs:166-168` (via `Validator::default_path`) |
| `LARP_WORKER_STACK_MB` | 8 | Worker stack size | via `worker_builder` |
| `--validate`, `--pipelines`, `--list`, `--jobs` | off / auto | See above | `main.rs:164-180` |
| `shader-info --verbose`, `--disasm` | off | One line per container; instruction listing | `main.rs:153-161` |
| `VertexStubs::LIMIT` | 16 | Stub cache entries per worker | `translate.rs:177` |
| Stub size cap | 16 KiB | Larger stubs not cached | `translate.rs:190` |
| `Skipped::EXAMPLES` / `REASONS` | 8 / 40 | Report size | `translate.rs:941-942` |
| `MAX_FILE` | 2 GiB | Files above are skipped | `shader.rs:13` |
| `VODKA_TEST_OFFLINE_STACK` | test only | Child-process marker in a test | `translate.rs:1088` |

## Log messages
Printed to standard output (these are developer commands, not part of launcher.log):
- `translate`: `validator`, `containers N (M duplicates skipped)`, `programs`, `structured`, `resources`, `used-resource entries`, `I/O`, `DXIL` (graphics/compute/mesh: emitted, validated, pipelines), `live quads`, `LDS meetings`, `replaced N programs by our own code; R replacements refused, U for programs that do not translate`, then `  <count>  <reason>  (e.g. <file>@<offset> #<hash> ~<code hash> <stage> at <offset>)`. With `--list`, one line per program (validated, pipeline created, duplicate, replaced, killed lanes ...).
- `shader-info`: `containers found`, `with DXIL part`, `with LLVM bitcode`, `PC-standard layout`, `XDAT prefix`, `xbop trailer`, kinds, `with native code`, per stage counts, `native unreadable`, `decoded programs`, `decode failed`, `opcode not in table <op> xN`, `skipping large file`, `corrupt record`.
- In prepare-shaders: `skipped      N x <reason> (hashes)` and `skipped      and N more reasons` from `Skipped::lines`.

## Performance
- `translate` reads each whole file into RAM (up to 2 GiB per file, `translate.rs:259`) and spawns a fresh thread pool per file (`translate.rs:265`). Fine for a developer tool; would be wasteful if users ran it.
- The duplicate check uses one global mutex-protected hash set (`translate.rs:249`, `translate.rs:396`).
- With `--pipelines`, worker count is limited by memory slots once at the start (`translate.rs:246-248`), not re-checked during the run (unlike prepare-shaders).
- `shader-info` is single-threaded and reads whole files.

## Risks, bugs and oddities
- `MAX_FILE`'s comment "read whole into memory for now" (`shader.rs:12`) is still true for these commands but no longer for prepare-shaders, which shares the constant and therefore still skips files over 2 GiB. Confidence high. See [[larp - prepare-shaders (shader preparation modes)]].
- `worker_threads` doc claims explicit `--jobs` is clamped like `LARP_PIPELINE_WORKERS`; the runtime's clamp is 1..32, not 1..24 (`crates/larp-gpu/src/pipeline/make.rs:3223`). Confidence high, harmless.
- `tally_resources` has an `unreachable!` for phi/select leaves (`translate.rs:762-767`); if the resource tracker ever returned one as a leaf, the developer tool would panic. Confidence low that it can happen.
- The `translate` command's `--pipelines` worker cap is decided once; on a low-memory machine a long run may still exhaust commit. Low impact (developer tool).

## How it could be improved
1. **[maintainability]** Separate `MAX_FILE` for "read whole" tools from the streaming limit used by prepare-shaders. Impact medium (indirectly fixes a preparation gap), effort small.
2. **[maintainability]** Reuse one worker pool across files in `translate` instead of one per file. Impact low, effort small.
3. **[low-end]** Let `translate --pipelines` use the same live memory throttle as prepare-shaders (`Queue::take`). Impact low, effort medium.
4. **[stutter]** Add a mode to `translate` (or prepare) that reports, per shader hash, whether the hash is already in the disk cache, so users can verify that preparation covered what their logs show as "shader does not translate" or slow first binds. Impact medium, effort medium.

## Related
- [[larp - prepare-shaders (shader preparation modes)]]
- [[larp-gpu - pipeline]]
- [[larp-gpu - shader_replace]]
- [[larp-shader - emit]]
