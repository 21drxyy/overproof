---
crate: larp-shader
files:
  - crates/larp-shader/src/emit/lower.rs lines 1-1219 (of 19945)
lines: 1219
tags: [audit, audit/larp-shader, topic/shader-translation, topic/dxil, topic/lowering]
aliases: [lower.rs, shader lowering, IR to DXIL, instruction lowering, Lowered, lower(), LARP_PROMOTE_BINDINGS, LARP_ROOT_BUDGET_GUARD, root budget guard, buffer formats, UniformJoins, Readers, legacy multiply, float class]
---
# Shader lowering, part 1: overview, entry point and the retry loop

**In one paragraph:** The console's GPU (AMD RDNA 2, "GFX10") runs machine code that a Windows PC GPU cannot run. Overproof translates each console shader into DXIL, the shader language that DirectX 12 drivers accept. `lower.rs` is the last big step of that translation: it walks the console program one machine instruction at a time and writes an equivalent DXIL instruction (or a small group of them) for each. "Lowering" just means turning a higher-level description into a lower-level one. This note covers the first 1,219 lines: the file's ground rules, small helper translations used everywhere (legacy multiply, round, float class tests), the record of what a finished translation produces (`Lowered`), the shared facts computed once per program, and the `lower()` entry point with its retry loop. The other parts are listed under Related.

## The whole lowering in plain words (read this first)

1. Earlier stages (see [[larp-shader - ir]], [[larp-shader - structure]], [[larp-shader - resource]]) have already decoded the console machine code into an "IR" (intermediate representation: one record per instruction, with every register value numbered), worked out the control flow (which branches each lane takes), and found which memory views ("descriptors") each instruction uses.
2. `lower()` makes a `Lower` object and calls `run()`. `run()` walks each block of the program and, for each console instruction, calls a translator for its family: scalar ALU (`sop`), vector ALU (`valu`), memory (`buffer`, `image`, `smem`, `flat`, `ds`), interpolation (`interp`), export (`export`), and control flow (`exit`).
3. Each translator writes DXIL through the `Shader`/`Module` builder ([[larp-shader - emit bitcode (DXIL module writer)]]).
4. A value the translator cannot express becomes `Missing("reason")`. That only fails the program if something with a visible effect (a write, an export, a branch) needs it (`lower.rs:1-7`).
5. If the attempt hits something it can fix by trying again with different choices, it stops with `Stop::Retry` or `Stop::Ask` and `lower()` tries again (`lower.rs:1000-1040`).

The key design rule (`lower.rs:3-5`): every console register dword is an `i32` in DXIL; the scalar condition flag SCC is an `i1`; float maths bitcasts (reinterprets the bits of) its operands to `float` and back. Lane masks (the console's 64-bit "which lanes are active" registers) are never stored as numbers; they exist only as per-lane true/false values built by the structuriser. This matters for speed: lots of `bitcast` instructions appear in the DXIL, but these are free on the GPU (the driver compiler removes them).

## At a glance
| | |
|---|---|
| Job | Turn one structured console shader (IR) into DXIL bytes plus the binding layout the host needs |
| Runs on | Shader compile worker threads (one program per call), whenever a new console shader is seen; results are cached |
| Hot path? | Not per frame. It is on the shader-compile path, which causes hitches the first time a shader appears (see [[larp-shader - emit (translation entry and form selection)]] for caching) |
| Depends on | [[larp-shader - emit bitcode (DXIL module writer)]] (DXIL builder), [[larp-shader - shader module builder (shader.rs)]] (`Shader` wrapper), [[larp-shader - ir]], [[larp-shader - structure]], [[larp-shader - resource]], [[larp-shader - native]], [[larp-shader - io]], [[larp-shader - emit by_hash (per-shader fixes)]] |
| Used by | [[larp-shader - emit (translation entry and form selection)]] which calls `lower()` and wraps `Lowered.dxil` into a container |

## How it works

### Child modules (`lower.rs:23-36`)
Four files are compiled as children of `lower.rs` so they can reach its private state: `intersect.rs` (ray/box tests of `image_bvh_intersect_ray`), `rayquery.rs` (host ray queries replacing the title's own BVH walks), `halves.rs` (typed buffer accesses that move 16-bit halves) and `meshcounts.rs` (exact mesh output counts, `LARP_MESH_EXACT`). These are documented in their own notes.

### Small helpers used by many translators
- `water_ray_accepted` (`lower.rs:40-45`): tests a per-title "water reject" bit (`by_hash::WATER_REJECT_BIT`) in a ray id; one AND plus one compare.
- `heap_load_kind` / `raw_heap_load_guard` (`lower.rs:51-74`): when a shader reads a descriptor slot of the view heap ("t255" masked word) as a raw buffer, decides whether the slot really is a buffer. On non-AMD hosts (your RTX 2070) it only checks "stride is not zero" (`lower.rs:54-55`). On AMD it also excludes slots tagged as constant buffers, because reading an image descriptor as a buffer can crash a Radeon.
- `raw_buffer_handle` (`lower.rs:64-66`): typed buffer loads with an explicit format are unpacked in the shader from raw bytes; only a typed load without explicit format uses a typed descriptor.
- `round_rpi` (`lower.rs:79-87`): round-half-up done as `floor`, subtract, compare with 0.5, select. Four DXIL ops instead of `x+0.5` floor, which would be wrong for some values.
- `legacy_product` (`lower.rs:89-117`): the console's "legacy" multiply (`v_mul_legacy_f32`, DirectX 9 rule: 0 times anything, even infinity or NaN, is 0). A PC multiply gives NaN for 0 times infinity, so the translation adds two compares, an OR and a select (5 instructions). With `LARP_HOST_FLOAT` bit 1 on an NVIDIA host, if one factor is a known normal constant it only checks the other factor (3 instructions, `lower.rs:99-111`). `fast` (decided elsewhere) returns the plain multiply.
- `emit_float_class` (`lower.rs:163-234`) and `f32_class_test` (`lower.rs:236-309`): the console's `v_cmp_class` instruction asks "is this float in any of these 10 categories" (signalling NaN, quiet NaN, minus infinity, minus normal, minus denormal, minus zero, plus zero, plus denormal, plus normal, plus infinity). When the mask is a constant and the host supports it, common masks map to one DXIL `isSpecialFloat` op (NaN, infinity, finite, normal) or one integer compare/range check (`lower.rs:265-306`). Masks with more than 5 bits set are tested inverted (`lower.rs:179`). Otherwise the generic form decodes exponent and mantissa with about 25 integer ops (`lower.rs:191-233`).

### `Eval` and `Val` (`lower.rs:311-330`)
`Eval` says how an interpolated pixel input channel is read: a DXIL interpolation mode, or computed by hand from the three vertex values with barycentric weights (`P0 + i*(P1-P0) + j*(P2-P0)`). `Val` is what a console register value became: a 32-bit int, a 1-bit flag, or `Missing(reason)`.

### Binding promotion switches and the root budget (`lower.rs:332-400`)
"Promotion" means giving a frequently used constant buffer, texture, sampler or UAV its own direct slot in the D3D12 root signature (the small table of bindings set per draw), instead of fetching it through the console-style descriptor heap. That saves a memory indirection in every shader invocation.
- `promote_bindings_enabled()` (`lower.rs:343-349`): master switch `LARP_PROMOTE_BINDINGS`, on by default. Can be switched off per thread with `with_promote_cbvs_disabled`.
- `root_budget_guard()` (`lower.rs:354-357`): `LARP_ROOT_BUDGET_GUARD`, on by default. D3D12 allows only 64 DWORDs of root signature. If a lowered stage with promotions comes out larger than the stage's cap, it is lowered again.
- `root_overshoot` / `overshoot` (`lower.rs:367-395`): counts the root DWORDs (user data rounded up to 4, root CBV/SRV/UAVs, promoted tables) via `root_dwords_of` and `stage_root_cap` in [[larp-shader - emit (translation entry and form selection)]].
- `use_weight_at` (`lower.rs:361-363`): weights a use by its loop depth (via `abi::use_weight`) when ranking which bindings to promote.

### Mesh and linked pixel settings (`lower.rs:402-446`)
Thread-local `MESH_INPUTS` and `LINK_PIXEL` are set by the caller for one translation. `linked_exports` (`lower.rs:425-446`) shrinks the number of columns each mesh/vertex output exports to only those the linked pixel shader actually reads, and numbers the outputs that remain. Fewer exported columns means less attribute memory traffic between stages.

### `Lowered`: the result (`lower.rs:448-499`)
Holds the DXIL bytes plus everything the host needs to build the root signature and bind resources: root CBV/SRV/UAV registers, `promoted_*` lists, sampler states, `cmp_samplers` (which immediate samplers are comparison samplers), user data rows, the wave size the shader requires (`wave_size`), whether a split console wave needs loop barriers (`loop_barriers`), whether returning LDS atomics may run in a different order (`split_lds_atomics`), LDS meeting counts, mesh-exact info and f16 narrowing sites.

### Environment switch helpers (`lower.rs:501-512`)
`env_switch_on(name)`: on by default; off only for `0`, `off` or `false` (trimmed, case-insensitive).

### `Parts` and `Stop` (`lower.rs:514-537`)
`Parts` bundles the inputs: native program, IR, structure, I/O description, resources, DXIL signature elements, and the mesh group stride. `Stop` is how an attempt ends early: `Retry(value, why)` (a loop-joined value had no DXIL form; retry with it marked missing), `Ask(...)` (branches a stripped form left out need group-wide questions; retry with those), `Fail(error)`.

### `color_outputs` (`lower.rs:549-577`)
Maps each console colour export (`mrt0..mrt7`) to a DXIL output element. The console's `CB_SHADER_MASK` says which render targets are enabled. If the exports cover exactly the first N enabled rows, they are numbered compactly; otherwise the direct mapping is kept (`lower.rs:576`). Tests at `lower.rs:18781-18855` cover this.

### `Shared` and `UniformJoins` (`lower.rs:579-984`)
`Shared` is computed once per program and reused by every retry: where each phi sits, who reads each value (`Readers`), the block that defines each value, the 16-bit rounding mode per block, and two lazily computed facts.

`UniformJoins` (`lower.rs:641-984`) proves that a descriptor chosen by control flow (a "phi" of descriptors where branches meet) is still the same for the whole wave. Why it matters: a texture handle that differs per lane must be marked "non-uniform" in DXIL, which is much slower on any GPU (the driver loops over the distinct values). It:
1. computes reverse postorder and immediate dominators (`lower.rs:654-659`),
2. finds scalar values that are provably wave-uniform, iterating to a fixed point (`lower.rs:699-830`): inputs, scalar ALU/memory results from uniform inputs, `s_mov_b64` copies, `v_readfirstlane_b32`/`v_readlane_b32` results (but not waterfall-loop reads, and in pixel shaders only if the vector source is lane-uniform),
3. `hammock_is_uniform` (`lower.rs:854-970`) checks that a join's predecessors are only split by branches on uniform conditions (a "hammock" is an if/else region with one entry and one exit). It limits to 64 predecessors (`lower.rs:876`) and rejects loops back to the dominator unless the use block lies strictly between.

### `lower()` and the retry loop (`lower.rs:986-1041`)
1. Opens a Tracy profiler zone "shader: lower" (`lower.rs:987`).
2. Builds `Shared` once (`lower.rs:988`).
3. Saves the thread's promotion budget and restores it when finished, even on panic (`Budget` guard, `lower.rs:991-998`).
4. Loops: resets `LIVE_QUADS`, builds a fresh `Lower` and runs it.
   - Success but root parameters too big: first retry shrinks the promotion budget by the overshoot plus 2 (`ABI_SHRINK`), second retry disables promotion entirely (`lower.rs:1004-1012`).
   - Success with a mesh class: records counts via `meshcounts::settled` (`lower.rs:1013-1016`).
   - `Retry(v)`: marks `v` bad; if the same value fails twice, gives up with "a phi that does not settle" (`lower.rs:1018-1025`).
   - `Ask(...)`: adds the branch sets; if nothing new was added, gives up with "branches left out that do not settle" (`lower.rs:1026-1037`).

Each retry is a full re-lowering of the program. For big shaders this multiplies compile time (see Performance).

### Constants and buffer formats (`lower.rs:1043-1114`)
- `TWO_PI`, and `GS_ALLOC_REQ = 9` (the `s_sendmsg` id a mesh/NGG shader uses to request output space).
- `inline_f16` (`lower.rs:1049-1053`): the 16-bit forms of the console's inline float constants 0.5, -0.5, 1, -1, 2, -2, 4, -4 and 1/(2 pi).
- `buffer_format` (`lower.rs:1071-1104`): decodes the GFX10 unified buffer format number into channel bit widths (lowest first) and numeric type (unorm, snorm, uscaled, sscaled, uint, sint, float). Fourteen families from LLVM's `UfmtGFX10`; channel order from Mesa.
- `half_shift` (`lower.rs:1111-1114`): how far an 11- or 10-bit packed float is shifted to become a half float so `legacyF16ToF32` widens it exactly.

### `Readers` (`lower.rs:1116-1218`)
A reverse index built once per lowering: for each value, which phis and which instructions read it, and which descriptors are built from each load. The comment (`lower.rs:1116-1120`) records that walking the whole program at every descriptor load instead made translation time grow with the square of program size and took "over half of all translation time". `computed_with_readers` (`lower.rs:1182-1218`) asks whether a value is used in arithmetic (not just moved or compared), following moves up to `depth` levels.

## File by file
- **`crates/larp-shader/src/emit/lower.rs` lines 1-1219**: module docs, child module declarations, small numeric helpers and two unit tests (`host_float_bits_gating_and_legacy_mul_shortcut` at `lower.rs:121-147` checks the NVIDIA `LARP_HOST_FLOAT` bit gating and that the legacy multiply shortcut emits 3 instead of 5 instructions; `legacy_product_fast_path_emits_one_instruction` at `lower.rs:151-159`), binding promotion switches, `Lowered`, `Parts`, `Stop`, colour output mapping, `Shared`, `UniformJoins`, `lower()`, buffer format table and `Readers`.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `lower` | `lower.rs:986` | Entry point; runs `Lower` attempts until one succeeds or fails for good |
| `Lowered` | `lower.rs:448` | Result: DXIL bytes and binding layout |
| `Parts` | `lower.rs:514` | Inputs to lowering |
| `Stop` | `lower.rs:527` | Retry / Ask / Fail outcomes of an attempt |
| `Val` | `lower.rs:326` | A lowered register value or a missing one with a reason |
| `legacy_product` | `lower.rs:89` | DX9-style multiply (0 times anything is 0) |
| `emit_float_class` | `lower.rs:163` | `v_cmp_class` float category test |
| `round_rpi` | `lower.rs:79` | Round half toward +infinity |
| `color_outputs` | `lower.rs:549` | Colour export to DXIL output mapping |
| `Shared` | `lower.rs:579` | Per-program facts kept across retries |
| `UniformJoins` | `lower.rs:641` | Proves descriptor joins stay wave-uniform |
| `buffer_format` | `lower.rs:1071` | GFX10 buffer format decoder |
| `Readers` | `lower.rs:1121` | Who reads each value (speeds up translation a lot) |
| `env_switch_on` | `lower.rs:502` | Default-on env switch parser |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `LARP_PROMOTE_BINDINGS` | on | Off (`0`/`off`/`false`) disables every promoted root binding (CBV, SRV, table SRV, sampler, table UAV, packed shifts) | `lower.rs:343-349` (read once per process) |
| `LARP_ROOT_BUDGET_GUARD` | on | Re-lowers a stage whose root signature is over its cap, first with a smaller promotion budget, then with none | `lower.rs:354-357` |
| `LARP_HOST_FLOAT` | 0 (off) | NVIDIA-only float shortcuts; bit 1 shortens legacy multiply (see [[larp-shader - lower 03 (host switches and translation modes)]]) | `lower.rs:99`, defined `lower.rs:3164` |
| Root DWORD cap | per stage | from `stage_root_cap` in `emit/mod.rs` | `lower.rs:394` |
| Hammock predecessor limit | 64 | joins with more predecessors are not proven uniform | `lower.rs:876` |

## Log messages
None in these lines. Errors returned: "a phi that does not settle" (`lower.rs:1022`), "branches left out that do not settle" (`lower.rs:1034`); these surface as unsupported-shader errors in the translation log written elsewhere.

## Performance
- Compile time, not frame time: each retry re-lowers the whole program from scratch (`lower.rs:1000-1040`). The root budget guard can add up to two extra full lowerings per stage (`lower.rs:1004-1012`); `Ask` can add more, one per new set of branches.
- `UniformJoins::of` is a fixed-point loop over every instruction (`lower.rs:699-830`) and `hammock_is_uniform` does depth-first walks per join; computed lazily and cached in `Shared`, so it is paid once per program, not per retry.
- GPU cost on an RTX 2070: the legacy multiply costs 4 extra ALU ops per multiply by default (`lower.rs:113-116`). Turing executes these at full rate and they are cheap compared with memory, but in ALU-heavy lighting shaders with many legacy multiplies it adds up. `LARP_HOST_FLOAT=2` (or 7) trims the common constant case.
- Proving descriptor joins uniform (`UniformJoins`) avoids `NonUniformResourceIndex`, which on NVIDIA turns into a loop over distinct handles per warp. This is a real GPU saving.

### Summary: translations that are slow on an RTX 2070 (all parts)
| Translation | Why it is slow on Turing | Part |
|---|---|---|
| 16-bit float maths (`v_*_f16`, `v_pk_*`, d16 texture results) | widened to f32, then about 20 integer ops of exact rounding per result; Turing's native half2 unused | [[larp-shader - lower 06 (operands and float helpers)]], [[larp-shader - lower 10 (vector ALU, 16-bit, 64-bit and compares)]] |
| `v_mad_f32` / `v_mac_f32` | kept as separate multiply and add (2 ops, not 1 FFMA) for position invariance | part 10 |
| Console wave64 compute split into two 32-wide warps | LDS exchanges with group barriers for lane reads, reductions, masks, LDS accesses | [[larp-shader - lower 02 (lane, wave and LDS analysis)]], [[larp-shader - lower 07 (cross-lane, guards and LDS)]] |
| Unpromoted descriptors and table constants | extra dependent loads (t252 list, shifts, strides) before each resource access; constants via raw loads instead of the constant cache | [[larp-shader - lower 09 (descriptors, constant buffers and binding promotion)]] |
| Exact min/max/med3/sin/cos/legacy multiply | 4 to 11 extra ops each unless `LARP_HOST_FLOAT`/`FAST_FP` | part 6 |
| Address-based memory (BVH walks) | directory lookup + non-uniform heap handle per access | [[larp-shader - lower 05 (inputs, user data and memory addresses)]] |
| Code-table constants | per-thread local-memory array on NVIDIA | [[larp-shader - lower 04 (setup, sections and the run loop)]] |
| Loop counters | one add and compare per iteration (and loops cut at 128 pixel iterations) | [[larp-shader - lower 12 (exports, control flow and phis)]] |

## Risks, bugs and oddities
- `root_overshoot` counts user rows as `max(index)+1` rounded to 4 (`lower.rs:376`); if the real layout differs, the guard might not trigger (low confidence, depends on `root_dwords_of`).
- `Readers::from_program` (`lower.rs:1160-1179`) duplicates `Readers::of` without `taken`; tests only.
- `computed_with_readers` treats any non-move scalar/vector ALU use as "computed", including bit masks of a descriptor word, so it is a conservative over-approximation (medium confidence, by design).
- The retry loop has no explicit iteration cap: `Ask` stops only when no new branch is added, `Retry` only when a value repeats. In theory, many distinct bad phis could cause many full re-lowerings (low risk, slow compile not hang).

## How it could be improved
1. **Cap and log the retry count** per program, and record which reason caused retries, so slow-to-translate shaders can be found. **[stutter] [maintainability]** impact medium, effort small.
2. **Turn on `LARP_HOST_FLOAT` bit 1 by default on NVIDIA** after checking images for differences; it removes two compares from many legacy multiplies. **[low-end]** impact low-medium, effort small (needs visual check).
3. **Predict the root budget before lowering** (count candidate promotions first) to avoid the extra full re-lowering when the first attempt overshoots. **[stutter]** impact low-medium, effort medium.
4. **Reuse more of `Shared` across retries** (for example the result of `all_lane_blocks` and `lane_uniform`, which the `Lower::new` recomputes per attempt, see part 4). **[stutter]** impact low, effort small.

## Related
- [[larp-shader - lower 02 (lane, wave and LDS analysis)]]
- [[larp-shader - lower 03 (host switches and translation modes)]]
- [[larp-shader - lower 04 (setup, sections and the run loop)]]
- [[larp-shader - lower 05 (inputs, user data and memory addresses)]]
- [[larp-shader - lower 06 (operands and float helpers)]]
- [[larp-shader - lower 07 (cross-lane, guards and LDS)]]
- [[larp-shader - lower 08 (instruction dispatch and scalar ALU)]]
- [[larp-shader - lower 09 (descriptors, constant buffers and binding promotion)]]
- [[larp-shader - lower 10 (vector ALU, 16-bit, 64-bit and compares)]]
- [[larp-shader - lower 11 (interpolation, images and buffers)]]
- [[larp-shader - lower 12 (exports, control flow and phis)]]
- [[larp-shader - lower 13 (helpers and tests)]]
- [[larp-shader - emit (translation entry and form selection)]], [[larp-shader - emit bitcode (DXIL module writer)]], [[larp-shader - structure]], [[larp-shader - resource]]
