---
crate: larp-shader
files:
  - crates/larp-shader/src/emit/lower.rs lines 9947-13162 (of 19945)
lines: 3216
tags: [audit, audit/larp-shader, topic/shader-translation, topic/descriptors, topic/root-signature, topic/gpu-cost]
aliases: [descriptors, descriptor heap, SLOT_TABLES, t252, heap_index, heap_slot, handle, createHandleFromHeap, non-uniform resource index, waterfall, constant buffers, s_buffer_load, cbufferLoadLegacy, raw_buffer_load_dwords, descriptor_data, getDimensions, texture size from descriptor, format_load, typed buffer formats, view_shift, SLOT_SHIFTS, slot_stride, SLOT_STRIDES, binding promotion, root CBV, root SRV, table SRV, promoted samplers, table UAVs, plan_unified, LARP_PROMOTE_CBVS, LARP_PROMOTE_SRVS, LARP_PROMOTE_TABLE_SRVS, LARP_PACKED_SHIFTS, LARP_JOINED_TABLES, LARP_STAGE_WEIGHTS, LARP_BOUNDED_ROOT_BYTES, LARP_UNIFIED_ABI_PLANNER, meshlet culling]
---
# Shader lowering, part 9: descriptors, constant buffers and binding promotion

**In one paragraph:** On the console a shader finds its textures and buffers by reading small records called "descriptors" from memory tables the game prepared, and it reads constants by loading straight from memory addresses. On the PC, DirectX 12 wants "handles" from a descriptor heap or from a root signature. This part translates every way the console finds a resource into a PC handle, translates constant loads into constant-buffer or raw-buffer reads, fakes the descriptor bits the shader reads as numbers (texture sizes, buffer lengths), and decides which frequently used resources get "promoted" to direct root-signature slots. Promotion matters a lot for speed on NVIDIA: an unpromoted access costs an extra dependent memory read (to look up where the resource is) before the real read, while a promoted constant buffer is read through NVIDIA's fast constant cache.

## At a glance
| | |
|---|---|
| Job | Resource handles, constant reads, descriptor-as-data, typed buffer format decode, promotion planning |
| Runs on | Compile worker threads; planning once per lowering attempt in `run` |
| Hot path? | The emitted lookups run in every shader invocation that touches a resource: yes on the GPU |
| Depends on | [[larp-shader - resource]] (`Source`, `Address`, waterfall info), [[larp-shader - native]] (layout and used resources), [[larp-shader - shader module builder (shader.rs)]] (`heap_handle`, `SLOT_*`, `USER_*`, `PROMOTED_*`), [[larp-shader - emit binding planner (abi)]] (`plan`, `use_weight`, `loop_depths`) |
| Used by | `smem`, `buffer`, `image`, `flat` |

## How it works

### Plain-words model of a console resource access on the PC
1. The console code loads a descriptor from a table at `base + offset` (`s_load_dwordx8`).
2. Overproof keeps, per stage, a list `SLOT_TABLES` (root SRV "t252") that maps each table entry to a PC descriptor-heap slot. `heap_index` reads that list (`lower.rs:13069-13128`).
3. A handle is created from the heap slot (`Shader::heap_handle`), marked non-uniform if the value can differ between lanes.
4. Raw buffer views may start a few bytes before the console's address (alignment), so a per-slot "shift" (`SLOT_SHIFTS`, t253) is added to offsets (`view_shift`), and heap-picked buffers need their stride from `SLOT_STRIDES` (t255) (`slot_stride`).
5. If the resource was promoted, steps 2 to 4 are skipped: the handle is a fixed root CBV/SRV/table register.

### `raw_buffer_load_dwords` (`lower.rs:9947-9999`)
Loads N consecutive dwords from a raw buffer in chunks of 4 or 2 (one `rawBufferLoad` with mask 15 or 3) when the chunk's addresses cannot wrap past 2^32, else one dword at a time. Adds the view shift (saturating unless promoted-constant).

### `smem`: scalar memory loads (`lower.rs:10001-10216`)
- Code tables (`code_smem`), title memory by address (`memory_smem`), and descriptor loads (`descriptor_data`) branch off first.
- `s_buffer_load_dword[x2..x16]` from a buffer descriptor:
  - Code-table descriptors read `code_dword`.
  - Heap-picked buffers with no used-resource entry: read the slot's stride; if it is a buffer, raw loads; if it is tagged as a CBV, constant-buffer loads; a Radeon texture or empty slot gives zeros (`lower.rs:10078-10111`). The comment records the bug this fixed: the title's meshlet culling (BatchCullMeshlets etc.) read its records as a constant buffer, got nothing, "so it passed no meshlet and every indirect mesh draw ran empty".
  - SRV buffers: raw loads, with `BOUNDED_SCALAR_READS` per-shader bounds (`lower.rs:10112-10139`).
  - Constant buffers: promoted root CBV (`cbufferLoadLegacy`, the hardware constant cache) or table constants (raw loads through the t252 list and the heap view), or a heap CBV handle. Constant offsets reuse 16-byte rows (`lower.rs:10140-10215`).

### `descriptor_data`: descriptor bits read as numbers (`lower.rs:10218-10524`)
The console compiler often computes a texture's width or a buffer's element count from descriptor bits instead of asking. The translator rebuilds just those fields in GFX10 layout from `getDimensions` (DXIL op 72) on the PC view: image width-1 (dword 1 bits 30-31, dword 2 bits 0-13), height-1, identity swizzle, last mip level, type, depth or layers-1; buffer record count (bytes over stride, minus the shift); and the address when computed with and known. Other dwords (addresses, formats, tiling) become `Missing` and are marked "stale". It finds the view kind from how the descriptor is used, or from a "twin" load of the same address. Special cases: lane-copied descriptors (waterfall compare dwords stand in as table positions), samplers, constant buffers (refused, stale), view addresses for BVH walks, and `MEASURED` 2D images (PS_PuddleDetect). It skips everything when the dwords are not read as numbers (`read_as_numbers`). `size_view_handle` (`lower.rs:10807-10826`) gives buffer size queries their own non-uniform handle to avoid an AMD compiler crash.

### Constant helpers and formats (`lower.rs:10526-10715`)
- `code_smem` (`lower.rs:10527-10567`): scalar loads from the code table; a per-lane address term gets `waveReadLaneFirst`.
- `cbuffer_dword` (`lower.rs:10570-10594`): a computed-offset constant read: `cbufferLoadLegacy` of row `a >> 4`, then 3 compares and selects to pick the component.
- `format_load` (`lower.rs:10605-10715`): typed buffer loads with an explicit GFX10 format are decoded in the shader from raw bytes: extract each channel, then unorm/snorm (convert and divide by max), scaled, int, or small floats (shift into a half and `legacyF16ToF32`). Missing channels read 0,0,0,1. Shortcut: identity swizzle; the AMD driver's divide may be 1 ULP off.

### Root views (`lower.rs:10717-10802`)
`built_offset` (descriptors built around a root view), `root_bias` (root UAVs, and root SRVs of spilled programs, add a `USER_VIEW_BIAS` host word because the PC raw view may start earlier), `used_kind` (finds the used-resource entry for any `Source`).

### `handle`: making a resource handle (`lower.rs:10828-10987`)
Order of preference:
1. Joined identical table entries (`joined_entry`, `LARP_JOINED_TABLES`) use the promoted table sampler/SRV.
2. Loaded descriptors: promoted table sampler, promoted table UAV, promoted root SRV (raw), promoted table SRV, else heap handle from `heap_index` + `listed`, cached per block/load/props. Waterfall loads are per-lane (non-uniform).
3. Constant samplers: up to 64 immediate (static) samplers, keyed by words and comparison mode.
4. Built (root) descriptors: root CBV, root SRV, root UAV; writes through a root SRV refused.
5. Phi/Select of descriptors: a heap index phi (`descriptor_phi`, up to 8 joins deep) or select (`select_index`); `split_join` decides uniform vs per-lane.
6. Per-lane descriptors (Fetched, Lanes, LanePhi): `lane_heap_index`, always non-uniform.

### Uniformity of joined descriptors (`lower.rs:10989-11100`)
`split_join` returns "uniform" if `joined_alike_at` proves all lanes see the same descriptor (all predecessors whole-wave, or `UniformJoins` proves the hammock uniform, part 1). Otherwise in small compute programs it asks for a retry with the branches taken wave-wide (`need`, `split_join_needed`), else marks the handle non-uniform. Memoised.

### Table lists and constants (`lower.rs:11102-11339`)
`listed` (slot vs heap-view byte, `TABLE_SLOT_MASK` with packed shifts), `read_as_numbers`, `note_slot` (records which table entries are used as slots, for the host), `in_heap` (top bit of a list word: bytes live in the heap view of title memory, low 28 bits offset in 16-byte units), `through_tables`, `table_constants` (raw view + byte where a table's constants begin), `constants_row` (16-byte row load), `constants_dword`.

### Promotion queries (`lower.rs:11341-11462`)
`promoted_srv_reg`, `promoted_table_srv_info`, `promoted_table_uav_info`, `sampler_place` (table samplers at fixed 16-byte places; sampler-heap constant offsets use slot `u8::MAX`), `joined_entry` (`LARP_JOINED_TABLES`, default on).

### Promotion planning (`lower.rs:11464-12643`)
Candidates are counted by uses, weighted by loop depth (`use_weight_at`), banning places read as numbers, read as halves, used two different ways, or reached through waterfall loads:
- `sampler_candidates`, `table_uav_candidates`, `table_srv_candidates`, `const_srv_candidates` (raw SRV reads at fixed offsets up to 64 KiB), `cbv_candidates`.
- `plan_unified` (`lower.rs:11653-11816`, when `abi::unified()`): one budget (stage cap minus fixed dwords; compute keeps 4 spare). Root CBVs weigh 4x ("moves loads onto NVIDIA's dedicated ULDC constant cache (offloading L1TEX)", `lower.rs:11676-11678`), constant root SRVs 3x, raw table UAVs 2x; optional per-stage weights (`LARP_STAGE_WEIGHTS`). `abi::plan` chooses. Then assigns registers: CBVs from `PROMOTED_CBV_BASE`, SRVs from `PROMOTED_SRV_BASE`, raw tables first, then views, then the bundle; UAVs; up to 128 sampler registers.
- Separate planners when not unified: `plan_promoted_cbvs` (`lower.rs:12475-12524`; at most 14 CS / 8 PS / 3 VS-MS), `plan_promoted_srvs` (`lower.rs:12213-12271`; 12 / 6 / 3), `plan_promoted_table_srvs` (`lower.rs:11822-11881`; 20 / 12 / 6, raw at most 16 minus root SRVs).
- `abi_fixed_dwords` (`lower.rs:11889-11963`): user data (+1 for shifts, +1 for `USER_ZERO` on NVIDIA graphics), root descriptors actually used, host system SRVs (1 to 5 dwords), title memory (4), ray tracing (6), and `ABI_SHRINK`.
- Mode switches `table_srv_promotion`, `srv_promotion_on`, `cbv_promotion_on`, `packed_shifts_enabled` (`lower.rs:11969-12019`, `12276-12320`, `12528-12569`, `12456-12470`).
- `note_constants` records read extents for the host (`lower.rs:12634-12643`).

### Choosing descriptors by control flow (`lower.rs:12645-12752`)
`select_index` (SCC chooses between two loaded descriptors), `descriptor_phi` (heap index phi built at the ends of predecessors), `chosen_samplers` (by-hash `CHOSEN_SAMPLERS`: a phi of immediate samplers becomes one handle per sampler plus an index).

### Heap lookups (`lower.rs:12754-13161`)
- `slot_stride`, `integer_view`, `slot_word` (`SLOT_STRIDES` dword for heap-picked buffers, clamped index).
- `view_shift` (`lower.rs:12823-12877`): promoted raw views read their 2-bit-packed shift from `USER_PROMOTED_SRV_SHIFTS`; others from `SLOT_SHIFTS` or (packed shifts) from bits 28-29 of the list word itself (`listed_shift`, `lower.rs:12883-12905`).
- `shift_at`, `host_table_dword` (an `i32` raw load from a host root SRV), `shifted` (`UMax(off, off+shift)`, so an out-of-range offset does not wrap into bytes before the view).
- `lane_heap_index`, `fetched_index` (per-lane descriptor loads by global address), `heap_index` (with a hoisted shift so adjacent table entries share one load and can be coalesced into 64-128-bit loads, `lower.rs:13095-13120`), `heap_slot` (table list lookup, or heap index clamped at `view_title_limit`).

## File by file
- **`crates/larp-shader/src/emit/lower.rs` lines 9947-13162**: everything listed above, from `raw_buffer_load_dwords` to `heap_slot`. No tests in this range (scalar buffer load tests are in part 13).

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `raw_buffer_load_dwords` | `lower.rs:9947` | Chunked raw loads |
| `smem` | `lower.rs:10001` | Scalar loads: constants, buffers |
| `descriptor_data` | `lower.rs:10230` | Fake descriptor bits from `getDimensions` |
| `cbuffer_dword` | `lower.rs:10570` | Computed-offset constant read |
| `format_load` | `lower.rs:10605` | Decode GFX10 typed buffer formats |
| `handle` | `lower.rs:10829` | Resource handle for any descriptor source |
| `split_join` / `joined_alike_at` | `lower.rs:11000` / `lower.rs:11052` | Uniform or per-lane handle |
| `table_constants` | `lower.rs:11252` | Constants of a table's CBV |
| `plan_unified` | `lower.rs:11653` | One-budget promotion planner |
| `plan_promoted_cbvs/srvs/table_srvs` | `lower.rs:12475` / `12213` / `11822` | Separate planners |
| `abi_fixed_dwords` | `lower.rs:11889` | Root signature dwords before promotion |
| `view_shift` | `lower.rs:12823` | Raw view start correction |
| `heap_index` / `heap_slot` | `lower.rs:13069` / `lower.rs:13137` | Table entry to heap slot |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `LARP_PROMOTE_CBVS` | all | `0`/`off`, `cs`, `ps`, or hex hash list | `lower.rs:12528-12569` |
| `LARP_PROMOTE_SRVS` | all | same choices; never with bounded scalar reads | `lower.rs:12276-12320` |
| `LARP_PROMOTE_TABLE_SRVS` | all | `0`/`off`, `raw`, `tex`, `cs`, `ps`, hashes | `lower.rs:11969-12019` |
| `LARP_PACKED_SHIFTS` | on | View shifts packed into list words | `lower.rs:12456-12470` |
| `LARP_JOINED_TABLES` | on | Identical-entry joins use promoted bindings | `lower.rs:11439-11442` |
| `LARP_STAGE_WEIGHTS` | on | Per-stage candidate weights | `lower.rs:11745-11750` |
| `LARP_BOUNDED_ROOT_BYTES` | 0 | Constant SRVs of at least this size become raw tables | `lower.rs:11689-11691` |
| `LARP_UNIFIED_ABI_PLANNER`, `LARP_BUNDLE_TABLE_SRVS`, `LARP_PROMOTE_TABLE_UAVS`, `LARP_PROMOTE_SAMPLERS` | read in `emit/abi.rs` | named in doc comment `lower.rs:11646-11652` | [[larp-shader - emit binding planner (abi)]] |
| `LARP_PROMOTE_BINDINGS` | on | master switch | part 1 |
| Promotion caps | CBV 14/8/3, SRV 12/6/3, table SRV 20/12/6 (CS/PS/VS-MS) | | `lower.rs:12506-12510`, `12252-12256`, `11830-11835` |
| Immediate samplers | 64 max | | `lower.rs:10914` |
| Constant SRV max | 64 KiB | | `lower.rs:12331` |
| by_hash `BOUNDED_SCALAR_READS`, `COUNTED_VIEWS`, `CHOSEN_SAMPLERS`, `uint_buffer` | off | per shader | various |

## Log messages
None written here. Refusals include "a scalar buffer load", "an untracked descriptor", "a descriptor's address or format read as data", "a constant buffer's descriptor read as data", "a sampler's descriptor read as data", "a descriptor read only as data", "an image dimension (cube or MSAA)", "a buffer format", "more than 64 immediate samplers", "a constant resource descriptor", "a write through a root SRV", "a typed root view", "a descriptor chosen by control flow", "a constant view chosen between a table's and another descriptor", "a per-lane descriptor load", "a descriptor outside the heaps".

## Performance
This is one of the most important areas for GPU time on the RTX 2070:
- **Unpromoted resource access = extra dependent loads.** Each texture or buffer handle from a table needs a `rawBufferLoad` from t252 (the list) before the handle exists; raw buffers then need the shift (t253 or packed bits) and heap-picked buffers the stride (t255). These are small, cached loads, but they add latency in front of every texture fetch chain. Handles are cached per DXIL block (`handles`, `strides`, `shifts`, `constants`), not across blocks, so a resource used in many blocks repeats the lookup (the later optimiser may merge some, **(unsure)**).
- **Constants through tables are raw buffer loads** (L1/texture path) unless promoted to a root CBV, which NVIDIA serves from the uniform constant cache. The planner already weights CBVs 4x for this reason.
- **Non-uniform handles** (waterfall loads, per-lane descriptors, unproven joins) make NVIDIA loop over distinct descriptors per warp. `UniformJoins` and `split_join` exist to avoid this.
- **`cbuffer_dword`** with a computed offset costs one row load plus 3 compare/selects.
- **`format_load`** divides for unorm/snorm (a float division costs several instructions on NVIDIA; multiplying by a reciprocal constant would be cheaper but may differ by 1 ULP).
- **`descriptor_data`** adds a `getDimensions` per descriptor-size read (cheap).
- **Compile time**: candidate functions each walk the whole program and call `read_as_numbers` for every scalar load; `plan_unified` calls several of them. Moderate.

## Risks, bugs and oddities
- The meshlet culling comment (`lower.rs:10066-10077`) shows how a wrong resource type silently produced empty draws (missing geometry, which looks like pop-in). Similar misclassifications elsewhere would look the same (medium).
- `descriptor_data` shortcut: base mip level reads 0 (`lower.rs:10226-10229`); a 3D or array image in `MEASURED` mode reports depth 1 (`lower.rs:10399`) (low).
- `format_load` shortcut: identity swizzle assumed (`lower.rs:10599-10604`) (low).
- `plan_promoted_*` budgets are estimates (`ud_est` capped at 24); the root-budget guard (part 1) catches overshoot by re-lowering (medium compile cost, no runtime bug).
- `heap_index` hoisting assumes table bases stay below 2^28 (`lower.rs:13097-13099`) (low).

## How it could be improved
1. **Cache table list lookups per program, not per block** (hoist `heap_index` of fixed table entries into the entry block when the table base is uniform and defined there). Removes repeated t252 loads in multi-block shaders. **[low-end]** impact medium, effort medium.
2. **Raise the CBV promotion cap for pixel shaders** (8) when the root budget allows, since NVIDIA's constant cache is much faster than raw loads; measure with the RTX 2070. **[low-end]** impact medium, effort small.
3. **Replace unorm/snorm division by multiplication with an exact correction** (multiply by `1/max`, then one integer check) in `format_load`. **[low-end]** impact low, effort small.
4. **Log the promotion plan per shader** (what was promoted, what stayed in the heap and why) to tune budgets. **[maintainability] [low-end]** impact medium, effort small.
5. **Add a check that warns when an indirect draw's culling shader reads zero-only data** (the meshlet case), to catch empty draws early. **[pop-in] [stability]** impact medium, effort medium.

## Related
- [[larp-shader - lower 01 (overview, entry and retry loop)]] (root budget guard, `UniformJoins`)
- [[larp-shader - lower 05 (inputs, user data and memory addresses)]] (`host_word`, `view_address`)
- [[larp-shader - lower 11 (interpolation, images and buffers)]] (callers)
- [[larp-shader - emit binding planner (abi)]], [[larp-shader - shader module builder (shader.rs)]], [[larp-shader - resource]]
