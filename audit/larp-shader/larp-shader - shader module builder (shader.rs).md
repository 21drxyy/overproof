---
crate: larp-shader
files:
  - crates/larp-shader/src/emit/shader.rs (1888 lines)
  - crates/larp-shader/src/emit/shader/nonuniform.rs (108 lines)
lines: 1996
tags: [audit, audit/larp-shader, topic/shader-translation, topic/dxil, topic/root-signature]
aliases: [Shader struct, DXIL container, dx.op, root slots, SLOT_STRIDES, SLOT_SHIFTS, SLOT_TABLES, SLOT_MEMORY, SLOT_FAULTS, USER_ZERO, USER_GROUP_BASE, USER_QUAD_MASK, USER_VIEW_BIAS, view heap limit, loop report, mesh count report, early depth, LARP_EARLY_DEPTH_RECOVER, LARP_HEAP_NONUNIFORM, LARP_HEAP_FIRST_LANE, NonUniformResourceIndex, SM 6.6]
---
# Shader module builder: how a translated shader is packaged as DXIL

**In one paragraph:** Every console shader the layer translates ends up as a `Shader`: a DXIL module (the PC GPU's shader bytecode, here Shader Model 6.6, validator 1.6) under construction. This file holds that builder: it creates resource handles (constant buffers, raw buffers, textures, the ray-tracing structure, samplers, bindless heap descriptors), wraps every `dx.op` call (and silently clamps buffer offsets so bad console addresses cannot crash NVIDIA drivers), and in `finish()` writes all the metadata, signatures and the final container. It also defines the **ABI between translated shaders and `larp-gpu`**: which root slots and user-data codes carry the host's extra tables (strides, view shifts, title-memory directory, fault list, ray-tracing structures, counters). `nonuniform.rs` is a tiny AMD-only workaround that marks one known program's descriptor index as non-uniform.

## At a glance
| | |
|---|---|
| Job | Build DXIL modules, resource bindings, metadata and container; define the shader↔host slot ABI |
| Runs on | Shader translation threads, once per translation |
| Hot path? | Translation-time only; but its clamps and handle choices are in every generated shader |
| Depends on | `super::bitcode` (`Module`, `V`, optimiser), `super::container` (`psv`, `signature`, `build`), `super::lower` (switches), `super::by_hash` |
| Used by | Every lowering file: [[larp-shader - lower]], [[larp-shader - ray queries and triangle intersection (rayquery.rs, intersect.rs)]], [[larp-shader - rectangle lists, samplers and host checks (rect.rs, sampler.rs, host.rs)]], `larp-gpu` (constants such as `SLOT_*`, `USER_*`, `heap_view_slot`, `loop_report_read`) |

## How it works

### The slot ABI (constants at `shader.rs:17-290`)
Plain words: the translated shader cannot see the console's memory and descriptors directly, so the host passes extra "helper" buffers at fixed slots.
| Name | Value | Meaning | Where |
|---|---|---|---|
| `USER_DATA_SPACE` / `b0` | space 0 | The console's user data (root constants) | `shader.rs:18` |
| `ROOT_CBV_SPACE` | space 1 | `b<n>`/`t<n>`/`u<n>` = root parameter n | `shader.rs:23` |
| `PROMOTED_TABLE_SRV_SPACE` | space 2 | Tier-3 promoted 1-dword table SRVs/samplers/UAVs | `shader.rs:26` |
| `PROMOTED_CBV_BASE`, `PROMOTED_SRV_BASE` | 128 | First register for CBVs/SRVs promoted to root (`LARP_PROMOTE_CBVS`, `LARP_PROMOTE_SRVS`) | `shader.rs:30-34` |
| `SHIFT_PACK_SHIFT`, `TABLE_SLOT_MASK` | 28, 0x0fffffff | Packed view shift in table words (`LARP_PACKED_SHIFTS`) | `shader.rs:38-41` |
| `SLOT_STRIDES` | t255 | Per-heap-slot element stride (console descriptors hold it; D3D12 code must look it up), 2^21 dwords; flags `VIEW_INTEGER`, `VIEW_SIGNED`, `SLOT_STRIDE_CBV` | `shader.rs:54-66` |
| `SLOT_SHIFTS` | t253 | Bytes (0/4/8/12) a host raw view starts before the console's (D3D12 raw views must start on 16 bytes); `SHIFT_STRUCTURE = 0x80` marks a slot that holds an RT structure | `shader.rs:84-95` |
| `SLOT_TABLES` | t252 | Raw buffer mapping console descriptor tables to host heap slots; `CONSTANTS_IN_HEAP`/`BYTES_IN_HEAP` bit 31 = read in place from title memory via `heap_view_slot()` | `shader.rs:116-134` |
| `heap_view_slot()` | title limit + 1 | Raw view of title memory read in place | `shader.rs:142-144` |
| `loop_report_slot()` | +2 | Buffer where loops stopped by the iteration limit record (hash, offset), 65 536 entries | `shader.rs:148-175` |
| `mesh_report_slot()` | +3 | Mesh count report (64 buckets × 16 dwords), cells in `mesh_report_cell` | `shader.rs:179-220` |
| `SLOT_MEMORY` | t254 | Directory of 2^21 64 KiB pages of title memory → (host copy, offset) | `shader.rs:239-243` |
| `SLOT_FAULTS` | u253 | Pages a shader needed but no copy existed (4096 dwords); host makes copies for later frames | `shader.rs:241-245` |
| `USER_MEMORY_BASE` 0x100, `USER_VIEW_ADDRESS` 0x101/0x102, `USER_VIEW_BIAS` 0x103, `USER_GROUP_BASE` 0x104, (`USER_RTAS` 0x105-0x108), `USER_QUAD_MASK` 0x109, `USER_ZERO` 0x10a, `USER_PROMOTED_SRV_SHIFTS` 0x10b | | Host-computed user-data dwords | `shader.rs:248-290` |
Notable: `USER_GROUP_BASE` splits console dispatches over 65 535 groups (`shader.rs:264-269`); `USER_ZERO` works around NVIDIA drivers (RTX 20 to 50, drivers 566-621) returning stale root constants in pixel shaders of mesh pipelines ("objects drawn black or flashing"); reads add a zero the driver cannot know at compile time (`shader.rs:278-286`).

### Heap limits (`shader.rs:342-373`)
`set_view_heap_limit` / `set_view_title_limit` (set by `larp-gpu`) make every computed heap index `UMin`-clamped to a null slot, because reading past the heap hung NVIDIA (capped at 1 000 000 views) and page-faulted AMD RDNA3.

### Handle creation
`user_data_handle`, `root_cbv_handle`, `root_srv_handle`, `table_srv_handle`, `table_sampler_handle`, `table_uav_handle`, `rtas_handle` (shape 16, sets `RAYTRACING_TIER_1_1`), `root_uav_handle`, `sampler_handle` (`shader.rs:630-868`). Each is created once in the entry block and cached by slot. `heap_handle` (`shader.rs:885-954`):
1. `nonuniform::for_index` decides `NonUniformResourceIndex` (below).
2. On pixel shaders with a uniform, non-constant index, and when `LARP_HEAP_FIRST_LANE` is on (default: on for AMD hosts only), the index is read from the first lane (`WaveReadLaneFirst`) to stop an AMD driver bug (`shader.rs:895-906`; switch at `lower.rs:3105-3111`).
3. Clamp: views to `VIEW_LIMIT`, samplers to 2047 (`shader.rs:908-927`).
4. ROV bit for "ordered views" programs, globally-coherent bit when `coherent_views` (`shader.rs:944-953`).

### `op()` offset clamp (`shader.rs:563-627`)
Every `rawBufferLoad/Store` (139/140), `bufferLoad/Store` (68/69) and atomic (78/79) gets its offset `UMin`'d to 0x7fffffc0 bytes (0x07ffffff elements for typed). Reason in the comment: title offsets that wrap near 2^32 made NVIDIA under vkd3d-proton fault the MMU and hang (base project PRs 526, 542, RTX 5090). Cost: one integer min per memory access.

### `finish()` (`shader.rs:1015-1609`)
1. Fix the user-data CBV size; fast-FP and FMA-contraction per `shader_opt() & FAST_FP` (`LARP_SHADER_OPT`, `LARP_AMD_FAST_FP`, `emit/mod.rs:264-276`); strict outputs for depth/coverage/position-like outputs (`shader.rs:1021-1031`).
2. More than 8 UAVs → `UAVS_64` flag (`shader.rs:1032-1034`).
3. Unused pixel inputs inherit the interpolation mode of others sharing their row (`shader.rs:1035-1048`).
4. Module optimiser passes (`shader.rs:1049-1079`), including `guard_material_work` for compute/pixel; flags whose feature the code no longer uses are removed; **early depth recovery**: if a pixel shader has no discard, no UAV writes, no ROVs, no depth/coverage/stencil outputs and is not quad-masked, `ForceEarlyDepthStencil` is set (`can_recover_early_depth`, `shader.rs:1612-1619`), when `LARP_EARLY_DEPTH_RECOVER` is on (**default on**: `env_switch_on` treats unset as on, `lower.rs:502-512`; read at `shader.rs:1670-1673`).
5. Resource metadata (`dx.resources`) and PSV bindings for every handle kind (`shader.rs:1080-1390`); RT structures declared as `RaytracingAccelerationStructure` (`shader.rs:1157-1163`).
6. View-ID dependency state, signatures, entry properties (flags, geometry state, thread group / mesh state, wave size) (`shader.rs:1392-1497`).
7. `dx.version`/`dx.valver` 1.6, shader model 6.6, `llvm.ident = "larp"` (`shader.rs:1504-1523`).
8. `single_latches` + `shape_loops` for vkd3d-proton's structuriser (`shader.rs:1527-1528`); write bitcode, DXIL part header, `SFI0` feature bits, `ISG1`/`OSG1`/`PSG1`, `PSV0`, a zero `HASH`, build container (`shader.rs:1529-1608`). Note the HASH part is all zeros (unsigned): D3D12 accepts it only with the experimental/unsigned-DXIL path or a later signing step (**unsure** where signing happens; see [[larp-shader - validator]]).

### Thread groups and lane pairs
- `flat_group`/`host_threads` (`shader.rs:426-455`): a compute shader with a required wave size whose group width is not a multiple of it (e.g. 8×4 in waves of 32) is declared as one row; otherwise under Proton/vkd3d the RT programs' per-thread LDS stacks collided and never finished.
- `pair_lanes` (`shader.rs:526-548`): a wave64 compute program rewritten for host waves of 32 where each thread carries console lanes n and n+32. See [[larp-shader - wave and lane helpers (wave.rs, partial_wave_tests.rs, widen_tests.rs)]].

### Other helpers
`report_loop` (`shader.rs:960-974`) stores a loop-limit entry; `mesh_report_handle` (`shader.rs:978-986`); `kill_by_quad_mask` (`shader.rs:993-1012`) discards pixels whose bit in the quad sample mask is clear.

### `nonuniform.rs`
`for_index` (`nonuniform.rs:54-66`): constant indices and indices already per-lane keep their flag. Otherwise the policy from `LARP_HEAP_NONUNIFORM` decides: default marks only program `0x3e28ebd6128bd351` on AMD RDNA2 hosts; `on/1` forces that program on any host; `off/0` none; a comma list of 16-hex-digit hashes, optionally with `default` (`nonuniform.rs:16-51`). Adapted from clancy-larp `CLANCY_HEAP_NONUNIFORM`. **Has no effect on NVIDIA by default.**

## File by file
- **`shader.rs`**: slot/ABI constants, heap limits, `Shader` struct and constructor, handle builders, `op` with offset clamps, loop and mesh report helpers, quad-mask kill, `finish` (metadata + container), early-depth recovery, signature row ordering. Tests: `packed_signature_rows_follow_semantic_name_offsets` (`shader.rs:1692-1726`) checks elements in the same register are ordered by name offset; `shader_op_fast_path_matches_slow_path_bit_exact` (`shader.rs:1796-1799`) checks the cached-function fast path of `op` writes the same bytes as declaring functions directly; `early_depth_recover_rejects_...` (`shader.rs:1801-1887`) checks early depth is recovered only for clean pixel shaders.
- **`shader/nonuniform.rs`**: the per-program NonUniformResourceIndex policy and three tests: constants/explicit flags preserved, the default is one program on AMD RDNA2 only (any garbage value falls back to default), explicit lists replace or extend it.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `Shader` | `shader.rs:375-421` | Module under construction with its resources |
| `Shader::op` | `shader.rs:563` | Emit a `dx.op` call, clamping offsets |
| `heap_handle` | `shader.rs:885` | Bindless descriptor handle with clamps and AMD workarounds |
| `rtas_handle` | `shader.rs:794` | Host RT structure handle (`t248-251`) |
| `finish` | `shader.rs:1015` | Optimise, declare, package |
| `can_recover_early_depth` | `shader.rs:1612` | Early-Z eligibility |
| `host_threads`, `pair_lanes` | `shader.rs:452`, `526` | Thread group shape for the host |
| `loop_report_entry` / `loop_report_read` | `shader.rs:163`, `173` | Loop-limit report encoding |
| `nonuniform::for_index` | `nonuniform.rs:54` | NonUniformResourceIndex policy |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `LARP_EARLY_DEPTH_RECOVER` | on (unset = on) | Mark eligible pixel shaders `ForceEarlyDepthStencil` | `shader.rs:1670-1673` |
| `LARP_HEAP_FIRST_LANE` | on for AMD hosts, off otherwise | First-lane read of uniform heap indices in pixel shaders | `shader.rs:899`, `lower.rs:3109` |
| `LARP_HEAP_NONUNIFORM` | one program on AMD RDNA2 | Force NonUniformResourceIndex for listed program hashes | `nonuniform.rs:60` |
| `LARP_SHADER_OPT`, `LARP_AMD_FAST_FP` | per host | Optimiser passes and fast float (affects `finish`) | `emit/mod.rs:269-270`, `shader.rs:1021`, `1049` |
| `LARP_PROMOTE_CBVS`, `LARP_PROMOTE_SRVS`, `LARP_PACKED_SHIFTS` | (elsewhere) | Promoted root CBV/SRV and packed shift layouts these constants serve | `shader.rs:27-41` (constants only) |
| Constants: `SLOT_STRIDES_COUNT` 2^21, `MEMORY_PAGES` 2^21, `MEMORY_FAULTS` 4096, `LOOP_REPORT_ENTRIES` 65 536, `MESH_REPORT_BUCKETS` 64, sampler clamp 2047, offset clamp 0x7fffffc0 | | | see above |

## Log messages
None.

## Performance
- Every buffer access pays one extra integer `min` (`shader.rs:589-605`), and every bindless index another (`shader.rs:910-927`). Negligible ALU on a GPU-limited card, but it is in every shader.
- `SLOT_STRIDES` and `SLOT_SHIFTS` are 2^21 dwords (8 MiB each) of video memory if the host allocates them fully (**unsure**, allocation is in `larp-gpu`); on an 8 GB card at 96% use this matters.
- Early depth recovery (on by default) lets the GPU reject hidden pixels before running the pixel shader: a real GPU win for opaque passes.
- `guard_material_work` and other optimiser passes reduce per-pixel work (see [[larp-shader - bitcode optimiser]]).

## Risks, bugs and oddities
- The sampler index clamp uses the fixed 2047 regardless of the actual heap size (`shader.rs:916-924`), acknowledged "shortcut". Low.
- Comment on `can_recover_early_depth` says "The user-data buffer's annotation carries its size" (`shader.rs:1611`): a stale doc comment belonging to `fix_user_data_size`. Cosmetic.
- Early depth is forced based on what the code does, not on what the game's pipeline expects; a shader that relies on late depth (e.g. writes depth via an unusual path not in the output kinds checked) could misrender. Low; the check covers discard, UAVs, ROVs and depth/coverage/stencil outputs.
- `HASH` part is zeros (`shader.rs:1600`). Medium-low, depends on how the host loads DXIL.

## How it could be improved
1. **[low-end]** Make `LARP_EARLY_DEPTH_RECOVER` smarter for alpha-tested shaders: those with discard could still use conservative depth (`SV_DepthGreaterEqual`-style) or a depth pre-pass; on GPU-limited foliage-heavy scenes this saves pixel work. Impact medium, effort large.
2. **[low-end]** Size `SLOT_STRIDES`/`SLOT_SHIFTS` buffers to the actual heap size instead of 2^21 dwords, saving up to ~16 MiB of VRAM on an 8 GB card (**unsure** of current allocation). Impact low-medium, effort small (in `larp-gpu`).
3. **[maintainability]** Move the slot ABI constants into a dedicated `abi.rs` shared by both crates with a table of who owns each slot. Impact low, effort small.
4. **[stability]** Use the real sampler heap size for the sampler clamp. Impact low, effort small.
5. **[low-end]** Skip the offset `UMin` when the offset is provably in range (constant offsets, `tid * 4` with a known dispatch size). Impact low, effort medium.

## Related
- [[larp-shader - lower]]
- [[larp-shader - bitcode]]
- [[larp-shader - container]]
- [[larp-shader - ray queries and triangle intersection (rayquery.rs, intersect.rs)]]
- [[larp-gpu - descriptor]]
- [[larp-gpu - pipeline host]]
