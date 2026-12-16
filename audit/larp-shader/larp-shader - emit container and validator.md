---
crate: larp-shader
files:
  - crates/larp-shader/src/emit/container.rs (561 lines)
  - crates/larp-shader/src/emit/validator.rs (463 lines)
lines: 1024
tags: [audit, audit/larp-shader, topic/dxil, topic/dxbc-container, topic/validation]
aliases: [DXBC container, container hash, DXIL hash, MD5 container hash, PSV0, ISG1, OSG1, SFI0, signature, dxil.dll, IDxcValidator, LARP_DXIL, mesh output limit]
---
# Shader container (DXBC) packaging and the optional DXIL validator

**In one paragraph:** D3D12 does not take raw DXIL; it takes a **DXBC container**: a small file with named parts (feature flags `SFI0`, input/output signatures `ISG1`/`OSG1`, pipeline state info `PSV0`, the program `DXIL`) and a 16-byte hash in its header. Normally Microsoft's validator (`dxil.dll`) "signs" a shader by writing that hash; the translator instead computes the hash itself (`container.rs`), so no Microsoft DLL is needed at game time. `validator.rs` can still load `dxil.dll` for offline batch checks and tests.

## At a glance
| | |
|---|---|
| Job | Write signature parts and `PSV0`; assemble the container; compute the D3D12 container hash (MD5 variant). Optionally validate with `dxil.dll` |
| Runs on | Translation threads (container), offline tools/tests (validator) |
| Hot path? | No |
| Depends on | `windows_sys` (validator) |
| Used by | [[larp-shader - shader]] (`container::psv`, `container::build` at `shader.rs:1587-1608`), [[larp-shader - emit (translation entry and form selection)]] (`container_digest`, `SigElement`), [[larp-shader - emit bitcode loops and lane pairs]] tests (`Validator`) |

## How it works

### Signatures (`ISG1`, `OSG1`)
`SigElement` (`container.rs:8-25`) is one row: semantic name and index, DXIL kind (0 arbitrary, 1 vertex id, 3 position, 16 target…), component type, interpolation, register row/column, usage mask, and whether it was 16-bit on the console (declared 32-bit here). `signature()` (`container.rs:68-116`) writes 32-byte rows sorted by register, unallocated last, with names deduplicated for system values exactly as validator 1.6 does (`container.rs:72-91`). For inputs the read mask is the usage; for outputs the "never written" mask (`container.rs:96-97`).

### Pipeline state validation (`PSV0`)
`psv()` (`container.rs:171-316`) writes runtime info version 2: depth-output/position flags, per-sample frequency for pixel shaders (`container.rs:189-197`), **min/max wave size** (`container.rs:198-200`, how a wave64 requirement is declared), shader kind, thread-group size, signature counts, mesh fields (shared bytes, max vertices/primitives, topology) and geometry-shader fields (triangles in, strips out). Then resource bindings, the string and index tables, signature elements, and the input-to-output dependency bitmatrix (exact if `deps` is given, else "everything depends on everything", `container.rs:279-314`).

### Mesh output size
`mesh_output_bytes` (`container.rs:124-133`) reproduces the validator's measure: 4 bytes per component × maxima rounded up to 32, compared against `MESH_OUTPUT_LIMIT` = 32 KiB (`container.rs:119`). Used elsewhere to decide whether a mesh stage must be reduced (unsure of the exact caller; likely `lower`/`meshexact`).

### Container and hash
`build()` (`container.rs:323-346`): `DXBC` magic, 16 zero bytes for the digest, version 1.0, total size, part count, part offsets, then each part (fourcc, size, data); finally `hash(&out[20..])` is written into bytes 4..20. `hash()` (`container.rs:370-401`) is **MD5 with a non-standard final block**: the bit count first and `2 × bytes + 1` last instead of the standard padding, which is what D3D12 checks. `md5_block` (`container.rs:404-460`) is a table-driven MD5 round function.

### Validator (`validator.rs`)
- `Validator::default_path` (`validator.rs:149-162`): `LARP_DXIL` if set, else the newest `C:\Program Files (x86)\Windows Kits\10\bin\<ver>\x64\dxil.dll`.
- `load` (`validator.rs:165-183`): `LoadLibraryW`, `GetProcAddress("DxcCreateInstance")`, creates `IDxcValidator` (`validator.rs:188-206`).
- `validate` (`validator.rs:210-252`): wraps the bytes in a stack `IDxcBlob` with a hand-made vtable (`validator.rs:79-135`), calls `Validate` with `InPlaceEdit` (signs in place), then `GetStatus`; on failure copies the error text (`error_text`, `validator.rs:258-274`).
- COM references are released by `ComRef::drop` even on failure (`validator.rs:47-56`), and the DLL is freed after the object (`validator.rs:137-141`).

## File by file
**`container.rs`** – `SigElement`, `signature`, `mesh_output_bytes`, `Binding`, `Psv`, `psv`, `build`, `hash`, MD5 constants. Tests (`container.rs:462-561`): `md5_constants_and_container_hash_are_bit_exact` (against a slow reference for lengths 0-200 and larger) and an ignored benchmark.

**`validator.rs`** – the `dxil.dll` wrapper. Tests (`validator.rs:276-463`) use fake COM objects to check that every partially created object is released before the DLL is unloaded, and that error texts are copied only from valid buffers.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `SigElement` | `container.rs:8-65` | One signature row |
| `signature` | `container.rs:68-116` | `ISG1`/`OSG1` bytes |
| `Psv`, `psv` | `container.rs:146-316` | `PSV0` bytes |
| `build` | `container.rs:323-346` | Container with hash |
| `hash` | `container.rs:370-401` | D3D12 container digest |
| `MESH_OUTPUT_LIMIT` | `container.rs:119` | 32 KiB |
| `Validator::{default_path, load, validate}` | `validator.rs:147-252` | Optional DXC validation |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `LARP_DXIL` | newest Windows SDK `dxil.dll` | Path of the validator DLL | `validator.rs:150` |
| `MESH_OUTPUT_LIMIT` | 32,768 bytes | D3D12 mesh output limit | `container.rs:119` |

## Log messages
Validator errors (returned as strings, used by tools/tests): `cannot load <path>`, `dxil.dll lacks DxcCreateInstance`, `DxcCreateInstance(validator) failed: 0x…`, `Validate failed: 0x…`, `GetStatus failed: 0x…`, `rejected (0x…)` or the validator's own text (`validator.rs:176-250`).

## Performance
Negligible. The MD5 is a few hundred MB/s at least; a shader is tens of KB. The validator is not used at game time.

## Risks, bugs and oddities
- The hash is computed with `(len as u32) << 3` (`container.rs:375`): containers over 512 MB would overflow. Irrelevant in practice.
- `SigElement::mask` computes `(1u8 << cols) - 1` (`container.rs:62-64`); `cols` is at most 4, safe.
- `psv` writes element counts into single bytes (`container.rs:205-208`, `230`): more than 255 elements would truncate. Impossible for real signatures.
- The validator is unused in the shipped path, so DXIL errors that the driver tolerates are only caught by tests. Medium confidence this hides latent bugs; low impact.
- `Validator` is `Send` by assumption that DXC's validator is free-threaded (`validator.rs:143-145`). Fine for tests.

## How it could be improved
1. **Validation sampling in debug builds**: optionally validate the first N new translations per session with `dxil.dll` and log failures, catching translator regressions before they become driver crashes. **[stability]** Impact low-medium, effort small.
2. Nothing here helps frame rate; leave as is. **[maintainability]** —

## Related
- [[larp-shader - emit bitcode (DXIL module writer)]]
- [[larp-shader - shader]]
- [[larp-shader - emit (translation entry and form selection)]]
