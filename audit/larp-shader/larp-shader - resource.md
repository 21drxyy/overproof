---
crate: larp-shader
files:
  - crates/larp-shader/src/resource.rs (2543 lines)
lines: 2543
tags: [audit, audit/larp-shader, topic/shader-translation, topic/descriptors]
aliases: [resource tracking, descriptor tracing, root parameters, root signature, descriptor table, root descriptor, waterfall loop, per-lane descriptor, NonUniformResourceIndex, v_readfirstlane, s_load_dwordx8, scalar loads, global loads, Source, Address, Resources, RootIndexedView, BvhNodes, CODE, MEMORY, a descriptor neither loaded nor built]
---
# Resource tracking: where every texture, buffer and sampler comes from (resource.rs)

**In one paragraph:** On the console, a shader finds its textures and buffers by loading raw "descriptors" (small blocks of bits that describe a texture) from memory addresses that arrive in its first registers. On PC, a shader must instead name resources through the root signature and descriptor heap (slots the driver understands). So for **every** texture sample, buffer read, sampler and scalar memory load, this module works backwards through the program's values to answer: "this descriptor was loaded from root parameter X, table entry Y (maybe plus a computed index)", or "built around root buffer address Z", or "a constant", or "picked per lane in a waterfall loop". The lowering then emits the matching PC resource access. If it cannot answer, the shader does not translate and its draws are dropped.

## At a glance
| | |
|---|---|
| Job | Trace each descriptor operand and each scalar/global memory address to root parameters; prove waterfall loops; find ray-tracing node sources |
| Runs on | Shader translation workers, after structurisation, per translation attempt (`crates/larp-shader/src/emit/mod.rs:1074-1075`) |
| Hot path? | No for frames; part of first-use translation |
| Depends on | [[larp-shader - ir]], [[larp-shader - structure]] (lane paths, `meet`), [[larp-shader - native]] (`RootParam`, `RootType`, `HwStage`), [[larp-shader - gfx10]] |
| Used by | The lowering ([[larp-shader - lower 09 (descriptors, constant buffers and binding promotion)]], [[larp-shader - lower 05 (inputs, user data and memory addresses)]]), ray-tracing lowering (`emit/intersect.rs`) |

Words used below:
- **Root parameter**: an entry of the root signature: root constants, a root descriptor (64-bit buffer address), a descriptor table (32-bit heap address of a range), or the SM 6.6 heap bases (`RootType`, `crates/larp-shader/src/native.rs:349-363`).
- **Scalar load**: `s_load_dword*`, the console's way to read descriptors and constants into SGPRs.
- **Waterfall loop**: when different lanes need different descriptors, the code loops: take the first active lane's descriptor (`v_readfirstlane_b32`), run the access for all lanes with the same one, repeat for the rest. On PC this becomes one access with a non-uniform index.
- **Origin / Term**: what a value is after following plain copies: a constant or an original value (`Term`, `resource.rs:390-395`).

## How it works

### 1. Output (`Resources`, `resource.rs:139-158`)
- `scalar`: every `s_load_*`/`s_store_*` and every `global_*` access, with its `Address` (`resource.rs:24-34`): root parameter index (or `CODE` = a constant table the compiler appended to the program, read via `s_getpc_b64`, `resource.rs:36-39`; or `MEMORY` = raw title memory, compute only, `resource.rs:41-47`), a 32-bit constant offset and at most one computed term.
- `descriptors`: per image/buffer/`s_buffer_load` resource and sampler operand, a `Source` (`resource.rs:59-97`): `Loaded{load, first}` (dwords of a scalar load), `Built{address, bits, words}` (buffer descriptor made around a root address), `Constant` (e.g. immediate sampler), `Phi`/`Select` (chosen by control flow or SCC), `Fetched` (per-lane `global_load`), `Lanes` (per-lane `v_cndmask`), `LanePhi` (per-lane by path).
- `root_indexed_views` (`resource.rs:128-137`, `620-654`): descriptors whose heap slot is `table base + (root constant << shift) + offset`, which the host can evaluate when binding the draw.
- `params` (inputs that are root parameters), `lane_copied`, `waterfall` (proven compares/reads/loads), `bvh` (where `image_bvh*_intersect_ray` nodes live: a host buffer, or title memory with constant flag dwords; `resource.rs:160-174`, `259-284`).

### 2. Copy propagation (`propagate_copies`, `resource.rs:505-558`)
Optimistic fixpoint over RPO: a move's result has its source's origin (`copy_source`, `resource.rs:2494-2524`: `s_mov_b32/b64`, `s_movk_i32`, inline constants, `s_brev`/`s_not` of a constant, sign-extended 64-bit inline integers), a phi whose arguments agree has their origin, and `v_readlane_b32` of a lane where the code spilled an SGPR with `v_writelane_b32` gets that SGPR (`restored`/`spilled`, `resource.rs:2421-2482`). Max 64 rounds (`MAX_ROUNDS`, `438`), else "copies that do not settle".

### 3. Addresses (`smem_address`, `flat_address`, `address`, `sum`)
- `sum` (`resource.rs:656-733`) breaks a 32-bit value into (root parameter base, constant, one computed term) through `s_add_u32/i32` and `v_add_co_u32`/`v_add_nc_u32`, `s_getpc_b64` (code tables), joins of code-table paths (`code_join`, `741-755`: the fog reconstruction picks one of two sample-offset tables per sample; when refused, "the lit frame was multiplied by a fog transmittance nothing had written"), and values read from the first lane (`first_lane`, `817-833`).
- `address` (`resource.rs:954-1011`) checks the high half: zero for tables and heaps, the root descriptor's own high dword (possibly plus a carry: `high_half`, `carried`, `1013-1075`) for root descriptors. "Shortcut": with a computed term, any carry into the high half is accepted, assuming offsets below 4 GB (`998-1004`). The high half is looked at as the lanes reaching the access hold it, through joins they can enter by only one edge (`live`, `only_edge`, `1238-1312`; the title's `CS_Alpha_Schedule` clears a table address's high half inside a branch).
- An untraceable address in a **compute** program falls back to `MEMORY` for five specific reasons (`RAW`, `resource.rs:51-57`; `by_address`, `895-905`): used by the ray-tracing structure builder and walkers. Graphics programs get the error instead.

### 4. Descriptor sources (`descriptor`, `classify`, `resource.rs:1134-1227`)
For each descriptor operand, the reach of the access's block and the access's EXEC guard ([[larp-shader - structure]]) are taken as known facts (`1142-1148`). `classify` tries in order: a phi of one block (`phi`, `1316-1375`; if one incoming edge holds no descriptor but lanes that read it can only come by one other edge, that one, `1360-1371`, and `only_edge_in_exec` `1385-1392` for stripped forms, e.g. `CS_AlphTransmissionPrefilterMip`), an SCC select (`select`/`picked`, `1396-1483`), first-lane reads (`lane_copies`, then `per_lane`), constants, consecutive dwords of one scalar load (`loaded`, `2188-2207`), or a buffer descriptor built around an address with constant dwords 2-3 and bits OR-ed into dword 1 (`set_bits`, `1486-1507`). Nesting of joins/selects is limited to 8 (`MAX_JOINS`, `439`).

### 5. Per-lane descriptors and waterfall proofs
- `per_lane` (`resource.rs:1669-1710`): dwords each lane holds itself: `fetched` (lined-up `global_load_dword*`, `1715-1762`), `lane_select` (`v_cndmask_b32` by one mask, `1766-1855`), `lane_phi` (by the path the lane took, using `meet` to drop impossible edges, `1864-1944`). `runs` (`1649-1662`) refuses when some lane might skip the VGPR write and keep an old descriptor.
- `lane_copies` (`resource.rs:2209-2281`): a descriptor loaded on both sides of a per-lane branch, kept in VGPRs and read back per lane; if every copy is the same dword of loads from one constant address, the lanes agree and it is just that load. Up to 64 VGPR values followed (`MAX_COPIES`, `441`).
- `waterfall` (`resource.rs:1972-2111`): proves a single-block loop `s_cbranch_execnz` back to itself where each pass serves exactly the lanes whose `v_cmp_eq` matches the first lane's dwords and the retry keeps exactly the rest; the proof uses `meet` queries. Documented shortcut: only the accesses are proven, other per-lane work in the loop is assumed to run once per lane (`1967-1971`). `track` groups accesses per block and refuses unproven first-lane descriptor reads (`356-367`); unproven offset reads stay first-lane (`368-378`). `sampler_waterfall_is_dead` (`2115-2185`) collapses a waterfall around an already-resolved sampler when nothing else in the loop uses its words (unit test at `2366-2413`).

## File by file
- **`resource.rs`** - `track` (entry point), the `Resources`/`Source`/`Address`/`Waterfall`/`BvhNodes`/`RootIndexedView` types, the `Tracer` with copy propagation, address arithmetic, descriptor classification, per-lane and waterfall proofs, spill-lane following, and one unit test of the sampler waterfall collapse.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `track` | `resource.rs:201-388` | Trace everything in a program |
| `Address`, `CODE`, `MEMORY` | `resource.rs:24-47` | Byte address forms |
| `Source` | `resource.rs:59-112` | Where a descriptor comes from |
| `Resources` | `resource.rs:139-158` | Output |
| `Tracer::propagate_copies` | `resource.rs:505-558` | Copy propagation |
| `Tracer::sum`, `address`, `smem_address`, `flat_address` | `resource.rs:656-1131` | Address tracing |
| `Tracer::classify`, `phi`, `select`, `loaded`, `set_bits` | `resource.rs:1152-1507`, `2188-2207` | Descriptor tracing |
| `Tracer::per_lane`, `fetched`, `lane_select`, `lane_phi`, `lane_copies` | `resource.rs:1669-1944`, `2209-2332` | Per-lane descriptors |
| `Tracer::waterfall`, `sampler_waterfall_is_dead` | `resource.rs:1972-2185` | Waterfall loop proofs |
| `Tracer::root_indexed_view` | `resource.rs:620-654` | Draw-time evaluable heap index |
| `inline` | `resource.rs:2527-2543` | Inline constant values |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| none (environment) | | No environment variables read here. | |
| `MAX_ROUNDS` | 64 | Copy propagation rounds | `resource.rs:438` |
| `MAX_JOINS` | 8 | Nesting of joins/selects per descriptor; also join-following depth | `resource.rs:439` |
| `MAX_COPIES` | 64 | VGPR values followed per per-lane descriptor dword | `resource.rs:441` |

## Log messages
No direct logging; profiler zone "shader: resource tracking". Errors appear as `GFX10 code at 0x..: <what> is not supported` inside `shader: does not translate, its pipelines' draws are dropped` (`crates/larp-gpu/src/pipeline.rs:392-397`). Common `<what>` texts and meaning:
| Text | Meaning |
|---|---|
| `a descriptor neither loaded nor built` / `a descriptor changed after loading` | Descriptor computed in a way not modelled |
| `a descriptor joined in several blocks` / `that changes in a loop` / `joined too often` / `chosen by several conditions` | Control flow too complex for the tracer |
| `a descriptor read from the first lane outside a waterfall loop` / `a waterfall loop nested in another or split over blocks` / `... whose compares do not select the access's lanes` / `... whose retry does not keep the lanes still waiting` | Waterfall proof failed |
| `a descriptor read from the first lane of <an input VGPR / a phi / an LDS read / a buffer load / computed VGPRs / ...>` | Per-lane descriptor of an unsupported origin |
| `a per-lane descriptor written where some lanes may keep the old one` | Proof that every lane runs the write failed |
| `an address with an untracked high half` / `an address with two computed terms` / `an offset from a root parameter` / `a constant address` / `an address relative to the program counter` / `a root descriptor without its high half` | Address not expressible |
| `an address not from a root parameter` (and the other `RAW` reasons) | Graphics program reading raw memory (compute programs fall back to raw memory) |
| `copies that do not settle` | Copy propagation did not converge |

## Performance
- Copy propagation is O(rounds x values); tracing is per access with recursion bounded by `MAX_JOINS`. `meet` queries go through the shared `Meets` memo (`resource.rs:422-424`, `563-567`).
- `track` scans `out.scalar` linearly per descriptor (`resource.rs:250`): quadratic in loads, negligible at these sizes.
- **GPU side**: what this module proves decides how the PC shader indexes resources. A proven uniform descriptor becomes a plain heap index; per-lane ones become non-uniform indexing (`NonUniformResourceIndex`), which is slower on NVIDIA. `root_indexed_views` let the host resolve slots at bind time.

## Risks, bugs and oddities
1. **Waterfall shortcut**: other per-lane work inside the loop is assumed to run once per lane (`resource.rs:1967-1971`). A loop body that accumulates (a counter before the mask narrows) would differ. Compilers put nothing else there; confidence it bites: low.
2. **4 GB assumption** for high halves with a computed term (`resource.rs:998-1004`). Confidence it bites: low.
3. **`lane_copies` shortcut** ignores what else the VGPRs held on paths that never read them as a descriptor (`resource.rs:2218-2221`). Confidence: low.
4. **Graphics programs reading raw memory are refused** (`by_address` only for `HwStage::Cs`, `resource.rs:896`): a graphics shader doing that does not translate. Confidence: high (by design).
5. **`meet` giving up answers "possible"**, which can make `only_edge`/`lane_phi` fail and refuse a descriptor in very large programs. Confidence: medium.

## How it could be improved
1. **Prove more descriptors uniform**: where a waterfall proof or `only_edge` fails only because of the `meet` budget, retry with a larger budget. Uniform indexing is cheaper on an RTX 2070 than non-uniform indexing. **[low-end]** Impact: low-medium. Effort: small.
2. **Summarise refusals**: count `does not translate` reasons from this module across a session and print a top list in launcher.log. Each refused program is missing geometry or effects on screen. **[visual] [stability]** Impact: medium. Effort: small.
3. **Allow raw memory in graphics stages** the way compute already has it, if the title needs it. **[visual]** Impact: unknown. Effort: medium.
4. **Index `out.scalar` by site** with a map instead of linear search (`resource.rs:250`). **[stutter]** Impact: low. Effort: small.
5. **Unit tests per `Source` kind** (only one test exists in the file) to protect the shortcuts. **[maintainability]** Impact: low. Effort: medium.

## Related
- [[larp-shader - crate overview]]
- [[larp-shader - ir]]
- [[larp-shader - structure]]
- [[larp-shader - native]]
- [[larp-shader - lower 09 (descriptors, constant buffers and binding promotion)]]
- [[larp-shader - lower 05 (inputs, user data and memory addresses)]]
