---
crate: larp-shader
files:
  - crates/larp-shader/src/io.rs (604 lines)
lines: 604
tags: [audit, audit/larp-shader, topic/shader-translation, topic/shader-io]
aliases: [I/O raising, shader inputs, shader outputs, exports, interpolation, v_interp, barycentrics, SPI_PS_INPUT_ADDR, vertex id, instance id, thread id, group id, mesh group, exp pos, exp param, exp prim, mrt, mrtz, io::raise, Io, Input, Interp, Export, Target]
---
# I/O raising: what a program's input registers and exports mean (io.rs)

**In one paragraph:** A console shader gets its inputs in fixed registers (pixel position, barycentric coordinates, vertex id, thread id...) and writes its results with `exp` (export) instructions to numbered targets (colour target 0-7, depth, position, parameter n). A PC shader instead names inputs and outputs by "semantic" (signature rows). This module reads the program's stage data ([[larp-shader - native]]) and its IR ([[larp-shader - ir]]) and labels every input value and every export with its meaning, and pairs up the two halves of each interpolation instruction, so the lowering can emit proper DXIL inputs and outputs.

## At a glance
| | |
|---|---|
| Job | `Program` + `NativeProgram` -> `Io` (meaning of input values, interpolations, exports) |
| Runs on | Shader translation workers, per translation attempt (`crates/larp-shader/src/emit/mod.rs:1076`) |
| Hot path? | No (cheap, one pass) |
| Depends on | [[larp-shader - ir]], [[larp-shader - native]] (`StageIo`, `PsInput`, `VsOutput`), [[larp-shader - gfx10]] |
| Used by | The lowering ([[larp-shader - lower 11 (interpolation, images and buffers)]], [[larp-shader - lower 12 (exports, control flow and phis)]]) |

## How it works
1. **Which registers hold which input** (`raise`, `io.rs:198-308`), per stage:
   - **Pixel**: the VGPRs enabled by `SPI_PS_INPUT_ADDR`, in hardware order (`PS_VGPRS`, `io.rs:87-106`; `ps_vgprs`, `469-486`): seven barycentric kinds (2 VGPRs each, 3 for pull-model), line stipple, position x/y/z/w, front face, ancillary (sample id), sample coverage, fixed-point position.
   - **Vertex (hardware VS)**: v0 vertex id, v2 primitive id, v3 instance id, and each attribute channel k in its VGPR + k (`io.rs:215-231`).
   - **Compute**: thread id in v0-v2, group ids and group info in the SGPRs after the user data (`io.rs:234-246`, from `ComputeIo::system_sgprs`).
   - **Mesh**: v5 = group id x group size (valid only as the first lane reads it) and s3 = wave index in bits 24-27 (`io.rs:247-306`). The pass follows v5 through phis (except over EXEC-zero edges) and **refuses** a program that reads it per lane: "the mesh group input read per lane" (`io.rs:285-300`; documented shortcut for partial writes).
   - Other stages: "I/O of this stage" is not supported (`io.rs:307`).
2. **Input values** are matched to the IR's entry values (`io.rs:309-313`).
3. **Interpolation** (`io.rs:374-420`): `v_interp_mov_f32` reads one vertex's value (P10/P20/P0); `v_interp_p2_f32`/`v_interp_p2_f16` complete an interpolation whose first half (`v_interp_p1*`) produced its old destination value. `Halves::pair` (`io.rs:528-576`) finds every first half through phis (`sites`, `580-603`), checks they read the same attribute channel ("interpolation halves of different attributes"), and if i and j are both loaded barycentrics of one kind records `Interpolated{attribute, barycentric, first}`; if i or j is computed, each half becomes `Weighted` and is evaluated by hand like the hardware (P0 + i*P10, then + j*P20; `io.rs:142-146`, `push_pair` `510-519`). The attribute must be listed in the stage data ("an interpolated attribute the stage data does not list").
4. **Exports** (`io.rs:421-460`): target 0-7 colour, 8 depth/stencil/sample mask, 9 null, 12-16 position, 20 primitive, 32-63 parameter n looked up in the stage outputs (bit 7 = mesh per-primitive output), `param0` of a VS without outputs = `Unread` (the hardware demands one export). Values per channel, `compressed` (two f16 per dword) and `done` (last export; for pixels it kills lanes not in EXEC).

## File by file
- **`io.rs`** - `Input`, `Barycentric`, `Attribute`, `Interp`, `Target`, `Export`, `Io` types; `raise`; pixel VGPR layout; interpolation pairing (`Halves`, `Pair`). No tests in the file.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `Input` | `io.rs:41-74` | Meaning of an input register |
| `Interp` | `io.rs:129-147` | Interpolation forms |
| `Target`, `Export` | `io.rs:149-182` | Export meaning |
| `Io` | `io.rs:184-194` | Result |
| `raise` | `io.rs:198-466` | Entry point |
| `ps_vgprs` | `io.rs:469-486` | Pixel input VGPR layout |
| `Halves::pair` | `io.rs:534-576` | Pair interpolation halves |

## Settings and environment variables
None. (`initialized_sgprs` for compute is copied from `ComputeIo`, `io.rs:339-342`.)

## Log messages
No direct logging; profiler zone "shader: I/O". Errors inside `shader: does not translate, its pipelines' draws are dropped`:
| Text | Meaning |
|---|---|
| `I/O of this stage is not supported` | Merged stage or stage without read stage data |
| `the mesh group input read per lane is not supported` | Mesh program uses v5 per lane |
| `an interpolated attribute the stage data does not list` / `a parameter export the stage data does not list` | Stage data and code disagree |
| `an interpolation operand` / `an interpolation form` / `an interpolation without its first half` / `interpolation halves of different attributes` / `an export target` | Unmodelled interpolation or export |

## Performance
One pass over the program plus two hash maps of definitions (`io.rs:345-368`). Negligible. The mesh phi-following loop (`io.rs:269-281`) rescans all phis per added value: quadratic in phis, still tiny.

## Risks, bugs and oddities
1. **Position target 16 accepted** (`io.rs:432`, `12..=16` -> pos0-4) while SP3 text prints only pos0-3 (`crates/larp-shader/src/gfx10/sp3.rs:317`). Harmless inconsistency. Confidence: high.
2. **Mesh v5 shortcut** lets some partial writes pass unchecked (`io.rs:285-289`). Confidence it bites: low.
3. `Weighted` halves evaluate interpolation by hand; precision may differ slightly from hardware interpolation (unsure; that is in the lowering).

## How it could be improved
1. **Support merged stages' I/O** if the title needs them (paired with [[larp-shader - native]] idea 3). **[visual]** Impact: unknown. Effort: large.
2. **Precompute a value->input map** instead of `inputs.iter().find` per lookup (`io.rs:314`). **[stutter]** Impact: very low. Effort: small.
3. **Add unit tests** for `ps_vgprs` and interpolation pairing. **[maintainability]** Impact: low. Effort: small.

## Related
- [[larp-shader - crate overview]]
- [[larp-shader - native]]
- [[larp-shader - ir]]
- [[larp-shader - lower 11 (interpolation, images and buffers)]]
- [[larp-shader - lower 12 (exports, control flow and phis)]]
