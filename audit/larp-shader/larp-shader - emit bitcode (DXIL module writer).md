---
crate: larp-shader
files:
  - crates/larp-shader/src/emit/bitcode.rs (2654 lines)
lines: 2654
tags: [audit, audit/larp-shader, topic/dxil, topic/llvm-bitcode, topic/fast-math, topic/wave64]
aliases: [bitcode writer, DXIL module, LLVM 3.7 bitcode, Module, fast math flags, strict fp cone, IEEE exact outputs, single latches, ping pong exchange, coalesce exchanges, FxHasher, float bounds]
---
# DXIL module builder and LLVM bitcode writer

**In one paragraph:** DXIL is LLVM 3.7 "bitcode" (a compact binary form of a compiler's intermediate program) inside a DXBC container. Microsoft's own compiler (DXC) is not used; the translator builds the program itself in an in-memory `Module` (types, constants, functions, blocks of instructions) and writes it out bit by bit here. Beyond plain writing, this file holds a few safety and speed decisions that affect every translated shader: which float maths may be marked **fast** (lets the NVIDIA compiler fuse multiply-adds and use fast reciprocals), which must stay exactly IEEE (screen position, depth, NaN checks), loop-shape fixes that drivers need, and the two tricks that make wave64 programs cheaper on 32-lane cards (merging and ping-ponging the LDS exchanges between the two half-waves).

## At a glance
| | |
|---|---|
| Job | In-memory DXIL program (`Module`) with an instruction builder, analysis helpers, loop and exchange rewrites, and the bitstream writer |
| Runs on | Shader translation threads, once per emitted form of a shader |
| Hot path? | No (translation time only). But it fixes properties of the GPU code for every frame (fast-math, block layout, barrier count) |
| Depends on | [[larp-shader - emit bitcode optimiser (opt.rs)]] (passes on the module), [[larp-shader - emit bitcode loops and lane pairs]] |
| Used by | [[larp-shader - shader]] (`Shader` wraps a `Module`), [[larp-shader - lower]], [[larp-shader - emit (translation entry and form selection)]] |

## How it works

### Values and building
- Values are symbolic while building (`V::Global/Func/Const/Inst`, `bitcode.rs:104-112`) and numbered only when written (globals, functions, constants, then instructions in block order, `bitcode.rs:4-6`, `bitcode.rs:2048-2160`).
- Types and constants are de-duplicated in hash maps; the hot primitive types (`void`, `i1`, `i8`, `i32`, `f32`) are cached in fields to avoid hashing (`bitcode.rs:315-321`, `bitcode.rs:363-413`). The hasher is a deterministic FxHash (`bitcode.rs:15-85`) only used for lookups that are never iterated, so output never depends on hash order.
- Builder methods (`bin`, `cast`, `cmp`, `select`, `call`, `phi`, `load`, `store`, `atomic`, `cmpxchg`…, `bitcode.rs:1273-1407`). Terminators are stored separately so a block can keep growing (`bitcode.rs:1305-1311`).
- `existing_dx_op` (`bitcode.rs:1184-1214`) finds an already declared `dx.op.*` intrinsic without allocating, checking the signature matches.
- `remap_pixel_inputs` (`bitcode.rs:487-506`) renumbers pixel input signature ids after linking (used when a pixel shader is re-linked to a reduced mesh output).

### Compare predicates that drivers mishandle
`pred` (`bitcode.rs:195-229`): `FALSE`/`TRUE` are never emitted because **WARP removes its device** on them; `ONE` (ordered not-equal) is never emitted because the **AMD D3D12 driver treats it as UNE**, so `v_cmp_lg` is lowered as `OLT | OGT` instead.

### Float facts (interval analysis)
Small proof helpers used by the optimiser to decide when a NaN/Inf/zero guard can be dropped:
- `is_nonneg_not_nan`, `is_nonpos_not_nan` (`bitcode.rs:641-720`)
- `float_bounds`: conservative finite `[lo, hi]` through add/sub/mul/select/phi/casts and dx ops `saturate`, `abs`, `sin/cos`, `exp2`, `sqrt`, `max`, `min`, `mad` (`bitcode.rs:724-870`)
- `min_positive_bound` (`bitcode.rs:874-944`), `is_provably_nonzero_float` (`bitcode.rs:947-984`)
- `may_be_non_finite`: only `fdiv`, `exp2` above 120, `log2` of possibly 0, `rsqrt` of possibly 0, and non-finite constants are sources (`bitcode.rs:990-1069`).

### Fast math vs. strict IEEE
- `set_fast_fp` enables the `fast` flag (`0x1f`, all LLVM fast-math bits) on f32 `add/sub/mul/div` at write time (`bitcode.rs:556-558`, `bitcode.rs:2232-2248`). The comment states the goal: NVIDIA's compiler can use one-instruction `MUFU.RCP` for `1/x` and fuse `FFMA`.
- **Strict cone** (`strict_fp_cone`, `bitcode.rs:1107-1167`): everything that feeds `SV_Position`, `SV_Depth*`, clip/cull distance outputs (`set_strict_outputs`, `bitcode.rs:562-564`) stays exact so the depth pre-pass and G-buffer pass produce bit-identical depth (`DepthFunc = EQUAL`), and everything feeding `isSpecialFloat` or `fcmp ord/uno` stays exact so NaN checks in simulations (ShallowWaterSim, PS_InteractionFoam) are not optimised away. Once the walk reaches any `load`, **every store's value in the program** joins the cone (it follows data through LDS conservatively) (`bitcode.rs:1150-1161`).
- `strict_fp_insts` (`bitcode.rs:1073-1097`) also keeps any fdiv, and any add/sub/mul with a possibly non-finite operand, exact (expected infinities like `1/0` in ShallowWaterSim and `log2(0)*0.25` in PS_FoamIntensity). Negation `0 - x` is never flagged (`bitcode.rs:2238`).
- `backward_cone` (`bitcode.rs:584-613`) and `note_class_product`/`note_class_input` (`bitcode.rs:570-579`) support the `CLASS_CONE_MUL` pass: exact legacy multiplies are kept only where a float class check reads them.
- `allow_fmad_contract` lets the optimiser fuse `fmul + fadd` into `FMad` outside the strict set (`bitcode.rs:617-619`).

### Loop shape fixes (always on)
`single_latches` (`bitcode.rs:1467-1476`) is called for every shader (from `shader.rs:1527`):
- `split_shared_latches` (`bitcode.rs:1483-1519`): a block that branches back to both an inner and an outer loop header gets its own latch for the outer loop.
- `unify_latches` (`bitcode.rs:1526-1569`): a loop header with two or more back edges gets one latch block (like LLVM's loop-simplify). Both exist because **dxil-spirv (vkd3d-proton, Linux/Proton)** never finished structurising such loops; on Windows they are harmless.
- In `write`, an **empty latch** (only a branch back) is folded into its single predecessor "so the exiting block is the latch as in DXC's loops; **the AMD driver hangs on divergent loops otherwise**" (`bitcode.rs:2103-2127`).
- Blocks are written in reverse postorder so every back edge jumps backwards, as drivers expect (`bitcode.rs:2075-2102`). Phis nobody reads are dropped (`live`, `bitcode.rs:1431-1456`, used at `bitcode.rs:2072-2073`).

### Cheaper half-wave exchanges (wave64 on a 32-lane GPU)
When a console wave of 64 runs as two host waves of 32, values the whole wave shares are swapped through LDS (group-shared memory) between two group barriers; a third "write-after-read" barrier stops the next exchange overwriting the slot before the other half read it.
- `coalesce_exchanges` (`bitcode.rs:1647-1850`): consecutive independent exchanges in one block are packed into one barrier by placing each in its own 2-dword slice (+2, +4, +6) of the first one's bank, hoisting the pure instructions they need above that barrier. Blocks with intervening stores/atomics or non-pure calls are left alone (`bitcode.rs:1695-1733`).
- `ping_pong_exchanges` (`bitcode.rs:1854-1924`): alternates every exchange between two LDS banks (offset 0 and `stride`) with a per-path toggle (phis at joins) and **deletes every trailing write-after-read barrier**. Called from `lower.rs:4960-4983`; switched by `LARP_PINGPONG_EXCHANGE`, **default on**, `0/off/false` disables (`lower.rs:7027-7035`).
- `ExchangeSite` records each site (`bitcode.rs:273-282`).

### Writing the bitstream
`write` (`bitcode.rs:1926-2304`): magic `BC 0xC0DE`, module version 1 (relative ids), 4 attribute groups (`readnone`, `nounwind`, `readonly`, `noduplicate` for barriers), type table, triple `dxil-ms-dx` and data layout, globals and functions, constants, metadata (and the 14 standard metadata kind names DXC writes), value symbol table, then the one function body. Every record is **unabbreviated** (`Writer::record`, `bitcode.rs:2471-2478`): simple and allowed, but larger than DXC output. Loads/stores are 4-byte aligned, atomics sequentially consistent (`bitcode.rs:2276-2285`). `Writer` packs bits into little-endian 32-bit words (`bitcode.rs:2389-2502`).

## File by file
**`bitcode.rs`** – everything above. Tests (`bitcode.rs:2504-2654`): `strict_fp_traces_denominator_through_division` (the denominator of a reciprocal checked with `uno` is strict), `strict_fp_traces_both_inputs_of_guarded_output_consumers` (strict outputs pull their whole cone; ordinary shading keeps only local guards), `writer_record_bytes_and_finish_match_reference` (byte records equal plain records), `primitive_type_cache_preserves_insertion_order_and_single_latches` (type cache order, latch rewrite on a nested loop, output starts with the magic).

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `Module` | `bitcode.rs:311-360` | The in-memory DXIL program |
| `V`, `Ty`, `Op`, `Term` | `bitcode.rs:87-262` | Values, types, instructions, terminators |
| `pred` | `bitcode.rs:195-229` | Compare codes, with driver-bug exclusions |
| `float_bounds` etc. | `bitcode.rs:641-1069` | Float range proofs |
| `strict_fp_insts`, `strict_fp_cone` | `bitcode.rs:1073-1167` | What may not be fast-math |
| `single_latches` | `bitcode.rs:1467-1569` | One latch per loop |
| `analyze` | `bitcode.rs:1573-1640` | RPO, predecessors, dominators (Cooper-Harvey-Kennedy) |
| `coalesce_exchanges` | `bitcode.rs:1647-1850` | Merge half-wave exchanges under one barrier |
| `ping_pong_exchanges` | `bitcode.rs:1854-1924` | Two LDS banks, drop trailing barriers |
| `write` | `bitcode.rs:1926-2304` | Module to bitcode bytes |
| `Writer` | `bitcode.rs:2391-2502` | Bitstream primitive writer |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| (none read in this file) | | The module's `fast_fp`, `allow_fmad_contract`, `abi_wide`, `gfx_reg`, `wave_uniform` fields are set by callers from `LARP_SHADER_OPT`, `LARP_ABI_WIDE_LOADS`, `LARP_GFX_REG_OPT`, `LARP_WAVE_UNIFORM_OPT` | fields `bitcode.rs:331-350`; read in [[larp-shader - emit bitcode optimiser (opt.rs)]] (unsure of exact lines) |
| `fast` flag value | `0x1f` | All LLVM 3.7 fast-math bits | `bitcode.rs:2245` |
| `LARP_PINGPONG_EXCHANGE` | on | Whether `ping_pong_exchanges` runs | `lower.rs:7031` (caller) |

## Log messages
None. Internal `assert!`/`panic!` texts: `use of a void value`, `forward reference outside a phi`, `unterminated block`, `aggregate of a non-constant`, `function pointer type` (`bitcode.rs:2156`, `2227`, `2291`, `479`, `1300`). These would indicate a translator bug.

## Performance
- **GPU:** fast-math on (default on NVIDIA) lets the driver fuse and use fast reciprocal; the strict cone limits it. Because any `load` in the cone pulls in *every* store in the program (`bitcode.rs:1150-1161`), shaders that write LDS and output depth/position may lose fast math on much of their arithmetic. Fewer group barriers through coalescing/ping-pong directly saves GPU time in wave64-on-wave32 compute passes.
- **CPU:** `write` is linear; dominator analysis is iterative but fine. `coalesce_exchanges` uses `position` searches per candidate (quadratic in block length) – negligible at shader sizes.
- **Disk/IO:** unabbreviated records make DXIL larger than DXC's, so the shader cache on disk and driver parse time grow somewhat (unsure by how much; likely 1.5-3x the minimal size).

## Risks, bugs and oddities
- Strict cone over-approximation through stores (`bitcode.rs:1150-1161`, also `backward_cone` `bitcode.rs:597-608`): correct but may cost speed. Medium confidence it matters for some pixel shaders.
- Several `panic!`/`assert!` on malformed modules (`bitcode.rs:479`, `1263`, `1300`, `1332`, `1338`, `1358-1369`, `2156`, `2227`, `2291`). If translation is not wrapped in `catch_unwind`, a translator bug would crash the worker thread (unsure whether it is caught upstream). Medium confidence this is a stability risk.
- `type_of(V::Func)` requires the function pointer type to have been created beforehand (`bitcode.rs:1293-1301`); callers do `self.ptr(fty)` by convention (`pairs.rs:542`). Fragile. Low confidence of a real bug.
- `Bin::SDiv` doubles as float division (LLVM shares the opcode) – correct but reads oddly (`bitcode.rs:996`, `2243`).

## How it could be improved
1. **Narrow the strict cone through memory**: follow only stores to the same global/LDS array as the load (address space and base pointer), not all stores (`bitcode.rs:1150-1161`). More arithmetic would get fast math. **[low-end]** Impact low-medium (GPU-limited shaders writing LDS and depth), effort small-medium; must keep depth bit-exactness tests.
2. **Abbreviated records** in `Writer` (DXC-style abbreviations for common instructions) to shrink DXIL. Smaller shader cache, faster cache loads on a SATA SSD, slightly faster driver compile. **[stutter]** Impact low, effort medium.
3. **Turn `assert!`s in `write` into errors** returned as `ShaderError::Unsupported`, so a translator bug drops one shader instead of a thread. **[stability]** Impact medium, effort small.
4. **Extend coalescing across blocks**: `coalesce_exchanges` only merges exchanges inside one block (`bitcode.rs:1657-1667`); exchanges split by a trivial branch still pay separate barriers. Merging along straight-line block chains would cut more barriers in wave64-on-wave32 compute. **[low-end]** Impact low-medium, effort medium. (Ping-pong, `LARP_PINGPONG_EXCHANGE`, is already default on.)

## Related
- [[larp-shader - emit (translation entry and form selection)]]
- [[larp-shader - emit bitcode loops and lane pairs]]
- [[larp-shader - emit bitcode optimiser (opt.rs)]]
- [[larp-shader - emit container and validator]]
- [[larp-shader - shader]]
