---
crate: larp-shader
files:
  - crates/larp-shader/src/gfx10/mod.rs (597 lines)
  - crates/larp-shader/src/gfx10/fields.rs (826 lines)
  - crates/larp-shader/src/gfx10/opcodes.rs (1315 lines)
  - crates/larp-shader/src/gfx10/sp3.rs (659 lines)
  - crates/larp-shader/tests/decode_allocations.rs (92 lines)
lines: 3489
tags: [audit, audit/larp-shader, topic/shader-translation, topic/gfx10-decoder]
aliases: [GFX10 decoder, RDNA decoder, console machine code decoder, instruction decoder, disassembler, SP3 text, opcode table, gfx10::decode, Instruction::fields, Instruction::text, far jump]
---
# GFX10 machine code decoder (the console GPU's instruction reader)

**In one paragraph:** The console ships each shader not only as DXIL (the PC-style shader format) but also as the finished machine code its AMD GPU runs. That machine code is "GFX10" (AMD's RDNA 1/2 instruction set). Overproof translates the machine code, not the DXIL, because the DXIL may use console-only features (`crates/larp-shader/src/lib.rs:6-7`). This module is the very first step of that translation: it cuts the raw bytes into individual instructions, names each one (`v_add_f32`, `s_load_dwordx4`, ...), splits out its operands (which registers it reads and writes), and can print it as human-readable AMD assembly ("SP3" syntax) for debugging. It does no translating itself; every later stage ([[larp-shader - ir]], [[larp-shader - structure]], [[larp-shader - resource]], the lowering) reads its output.

## At a glance
| | |
|---|---|
| Job | Bytes of GFX10 code -> list of `Instruction`s (offset, encoding, opcode, raw dwords) -> decoded operand `Fields` -> optional SP3 text |
| Runs on | Shader translation worker threads, once per program translation attempt (and again on every retry form that rebuilds the IR). Not per frame. |
| Hot path? | No for frames. Yes for first-time shader translation (a translation cache miss): it runs before everything else, but it is cheap (linear in code size, table lookups). |
| Depends on | Nothing but `ShaderError` (`crates/larp-shader/src/lib.rs:48-59`) |
| Used by | [[larp-shader - ir]] (`ir::build`, `ir::inst_of`, `unspill`), [[larp-shader - resource]] and [[larp-shader - io]] (through IR `Fields`), the lowering ([[larp-shader - lower 01 (overview, entry and retry loop)]]), rule-by-hash tests |

Words used below:
- **Dword**: 32 bits. Every GFX10 instruction is 1 to 3 (or more for images) dwords.
- **SGPR / VGPR**: scalar register (one value shared by the whole wave) / vector register (one value per lane).
- **Wave**: a group of 32 or 64 GPU threads ("lanes") that run in lock-step. **wave64 / wave32** = 64 or 32 lanes.
- **EXEC, VCC, SCC, M0**: special registers. EXEC is the mask of lanes that are switched on; VCC holds a per-lane compare result; SCC is the one-bit scalar condition flag; M0 is a helper register used for indexing and interpolation.
- **Encoding**: the instruction "family" (SOP2, VOP3, MIMG, ...), which decides where the operand bits sit.

## How it works

### 1. Finding instruction boundaries by following control flow (`decode`)
`decode` (`crates/larp-shader/src/gfx10/mod.rs:67-128`) does **not** read the code front to back. Compilers put constant tables after the end of the program, and those bytes would decode as garbage instructions (`crates/larp-shader/src/gfx10/mod.rs:3-5`). Instead it starts at offset 0 and follows execution:

1. Code size must be a multiple of 4 (`mod.rs:68-70`).
2. A work stack `pending` starts with offset 0 (`mod.rs:76`). For each start offset it decodes instructions one after another until it reaches one it has already seen (`mod.rs:78`).
3. After each instruction it asks `control` where execution goes next (`mod.rs:81-90`): `Next` (fall through), `Stop` (end of program), `Jump(t)` (unconditional) or `Branch(t)` (conditional: both `t` and the next instruction) (`mod.rs:131-139`). A conditional branch pushes its target on the stack and carries on with the fall-through (`mod.rs:110-113`).
4. **The visited index (`slot`) is created lazily.** Straight-line code never revisits an offset, so the decoder only allocates an offset->instruction index when it meets its first branch or jump (`mod.rs:72-75`, `91-97`). It then grows that index on demand, doubling, capped at the code size (`mod.rs:98-104`). This keeps memory proportional to the reachable code, not to the size of any data appended after it (tested by `tests/decode_allocations.rs`, see below).
5. Programs without any branch return the list as decoded (already in order) (`mod.rs:117-119`). Otherwise the list is sorted by offset and checked that no branch lands in the middle of another instruction (`mod.rs:120-126`; error "a branch lands inside an instruction").

### 2. Control flow of one instruction (`flow`, `control`, `far_jump`)
- `flow` (`mod.rs:156-176`) maps names to flow: `s_endpgm`, `s_endpgm_saved`, `s_endpgm_ordered_ps_done`, `s_code_end` stop; `s_branch` jumps; every `s_cbranch_*` branches; `s_call_b64` is treated as a branch; `s_setpc_b64` (jump to an address held in registers) stops. Branch targets are `next + 4 * signed 16-bit immediate` and must lie inside the code (`mod.rs:157-163`).
- **Far jumps.** A branch can only reach +-128 KiB. For longer jumps the console compiler emits `s_getpc_b64 s[n:n+1]` (read program counter), `s_add_u32`/`s_sub_u32 sn, sn, literal`, `s_addc_u32` (carry), then `s_setpc_b64 s[n:n+1]`. `far_jump` (`mod.rs:183-223`) looks back at most 4 instructions of the straight-line run just decoded, finds that pattern and computes the real target (`mod.rs:209-216`). Any other `s_setpc_b64` (for example the hand-over between the two halves of a merged hardware stage) stays `Stop` (`mod.rs:178-182`). `control` wraps this (`mod.rs:143-154`).
- Before the visited index exists, `far_jump` looks back through the plain list (`mod.rs:82-85`); test `first_jump_can_look_back_before_the_index_exists` (`mod.rs:521-540`) covers it.

### 3. Recognising one instruction (`instruction`)
`instruction` (`mod.rs:225-322`) reads the first dword and picks the encoding from its top bits, following the table in the module comment (`mod.rs:8-15`):
- **Vector ALU, 1-dword forms (top bit 0)**: VOP1 (`0x3F`), VOPC (`0x3E`), else VOP2 (`mod.rs:232-260`). One extra dword follows when SRC0 is a literal (`0xFF`), SDWA (`0xF9`), DPP16 (`0xFA`) or DPP8 (`0xE9`/`0xEA`) (`mod.rs:233-235`). `v_nop`, `v_pipeflush`, `v_clrexcp` never take that extra dword, because the console compiler stores a shader hash in their fields (`mod.rs:239-240`, also `fields.rs:432-435`). The `v_madmk`/`v_madak`/`v_fmamk`/`v_fmaak` forms always carry a literal (`mod.rs:245-258`).
- **Scalar ALU (top bits 10)**: SOP1, SOPC, SOPP, SOPK, SOP2 (`mod.rs:261-281`); one extra dword for a literal source; `s_setreg_imm32_b32` always carries one.
- **Everything else** (`mod.rs:282-315`): VINTRP (interpolation, 1 dword), VOP3P and VOP3 (2 dwords + optional literal), DS (local data share, 2), FLAT/SCRATCH/GLOBAL (2; segment from bits 15:14, "reserved FLAT segment" error otherwise), MUBUF and MTBUF (buffer memory, 2), MIMG (image, 2 plus 0-3 extra address dwords for the "NSA" non-sequential-address form, `mod.rs:305-310`), SMEM (scalar memory, 2), EXP (export, 2). Unknown top bits give "unknown encoding".
- If the instruction runs past the end of the code: "instruction runs past the end of the code" (`mod.rs:229`).

### 4. Opcode names (`opcodes.rs` + lookup tables)
`opcodes.rs` holds one sorted `(opcode, name)` table per encoding, generated from Mesa's `aco_opcodes.py` (tag mesa-22.3.0, GFX10 column), with Valve's MIT licence notice (`opcodes.rs:1-26`). Tables: SOP2 (`:28`), SOPK (`:82`), SOP1 (`:112`), SOPC (`:181`), SOPP (`:202`), SMEM (`:242`), VOP2 (`:329`), VOP1 (`:382`), VOPC (`:466`), VOP3-only (`:659`), VOP3P (`:778`), VINTRP (`:809`), DS (`:815`), MUBUF (`:972`), MTBUF (`:1050`), MIMG (`:1069`, includes `image_bvh_intersect_ray`/`image_bvh64_intersect_ray` at `:1171-1172`), FLAT (`:1175`), GLOBAL (`:1232`), SCRATCH (`:1292`).

At compile time `lut` turns each table into a direct array indexed by opcode (`mod.rs:324-356`), so `name()` is one array read (`mod.rs:358-389`). VOP3 also encodes VOPC (0x000-0x0FF), VOP2 (0x100-0x13F) and VOP1 (0x180-0x1FF) at fixed bases; `name` maps those back (`mod.rs:370-376`). EXP has no opcode and is always `"exp"` (`mod.rs:383`). An opcode not in the table has no name; the IR then refuses the program with "unknown opcode" ([[larp-shader - ir]]).

### 5. Operand fields (`Instruction::fields`, `fields.rs`)
`fields(wave64)` (`fields.rs:191-429`) turns raw bits into a `Fields` value per encoding family (`fields.rs:52-137`):
- **`Operand`** (`fields.rs:10-38`): `Scalar{code, dwords}` (0-105 SGPRs, 106/107 VCC, 108-123 trap temporaries, 124 M0, 125 null, 126/127 EXEC; codes 128+ are used later by the IR for "parked" scalars), `Vector{reg, dwords}`, `Const(code)` (inline constants 0..64, -1..-16, 0.5, 1.0, 2.0, 4.0 and negatives, 1/(2 pi), plus read-only sources vccz/execz/scc/lds_direct), `Literal(u32)`, `Attr{index, chan, high}`.
- **Register range sizes come from the opcode name.** `salu_dwords` (`fields.rs:716-728`), `valu_dwords` (`fields.rs:731-752`), `data_dwords` (`fields.rs:755-774`) and `type_dwords` (`fields.rs:708-713`) read suffixes like `_b64`, `_dwordx4`, `_xyzw`, `cmpswap` (doubles the data), `format_d16` (halves it), with explicit exceptions (64-bit shifts take a 32-bit shift amount, `v_mad_u64_u32`, `v_qsad`, ...).
- **Lane masks depend on wave size.** Compares write VCC (or EXEC for `v_cmpx`), carries write VCC; those are 1 dword in wave32 and 2 in wave64 (`fields.rs:254`, `507-514`, `592-598`; test `vop3_cmpx_writes_exec_in_either_wave_size`, `mod.rs:414-423`).
- **VALU** (`fields.rs:431-603`) handles VOP1/VOP2/VOPC including their SDWA (sub-dword select, `fields.rs:454-482`), DPP16 (`fields.rs:483-494`) and DPP8 (`fields.rs:495-501`) forms; VOP2's implicit VCC carry-in for `v_cndmask_b32` and `_co_ci_u32` (`fields.rs:531-536`); the literal positions of `mk`/`ak` forms (`fields.rs:522-528`); VOP3/VOP3P source counts (`fields.rs:543-559`, with `VOP3_TWO_SOURCES` at `fields.rs:607-653`), modifiers (`neg`, `abs`, `opsel`, `clamp`, `omod`), VOP3B carry destinations (`VOP3B`, `fields.rs:656-667`), interpolation attributes in VOP3 (`fields.rs:563-568`), and SGPR destinations of `v_readlane_b32`/`v_readfirstlane_b32` (`fields.rs:691-696`).
- **SMEM** (`fields.rs:237-252`): base register pair (4 dwords for `s_buffer_*`, a buffer descriptor), 21-bit signed offset, offset register, cache bits.
- **DS** (`fields.rs:272-318`): which forms return data, which take an address, how many data operands (`ds_pair` for `read2`/`write2`, `fields.rs:699-705`).
- **Buffer / Image / Flat / Exp** (`fields.rs:319-427`): buffer descriptors are 4 SGPRs; image descriptors 8 (or 4 with `r128`), samplers 4 and only for sample/gather/get_lod; NSA image addresses read one VGPR per address from the extra dwords (`fields.rs:354-365`); `image_addr_dwords` counts address dwords from the opcode suffixes and image dimension (`fields.rs:778-826`); GLOBAL with an SGPR base takes a 1-dword VGPR offset, else a 2-dword address (`fields.rs:390-395`); export targets and compressed (two f16 per dword) mode (`fields.rs:415-427`).

### 6. SP3 text (`sp3.rs`)
`Instruction::text(wave64)` (`sp3.rs:11-19`) prints AMD SP3 assembly, for logs, debugging dumps and tests: registers as `s5`, `v[4:7]`, `vcc`, `exec`, `ttmp[...]` (`sp3.rs:22-67`), constants (`sp3.rs:69-93`), branch targets as `label_<offset>` (`sp3.rs:356-359`), `hwreg(...)` (`sp3.rs:361-375`), `s_waitcnt` counters (`sp3.rs:377-395`), `sendmsg(...)` (`sp3.rs:397-414`), buffer formats (`sp3.rs:416-500`), VALU modifiers, SDWA selects and DPP controls (`sp3.rs:502-659`), image dims and flags (`sp3.rs:224-281`), export targets (`sp3.rs:306-333`). It is not used to translate; the test `tests/shadow_atlas.rs` uses it to check rule code (see [[larp-shader - crate overview]]).

## File by file
- **`gfx10/mod.rs`** - module root: `Encoding` and `Instruction` types, `decode` (control-flow-following decoder with lazy visited index), `control`/`flow`/`far_jump`, `instruction` (encoding and length detection), the compile-time opcode lookup tables and `name`. Tests: operandless VOP1 lengths, `v_cmpx` EXEC width, LUT vs binary search equivalence for every encoding, `valu_dwords` vs a name-split rule, branch decoding and sorting, far jump before the index exists, holes and a 32 KiB trailing payload, plus an ignored benchmark of decode + IR build on 2,000 instructions (`mod.rs:395-597`).
- **`gfx10/fields.rs`** - the `Operand`, `Fields`, `Valu`, `Sdwa`, `Dpp`, `Cache` types and `Instruction::fields`; operand-size helpers read from opcode names; the `VOP3_TWO_SOURCES` and `VOP3B` lists; `image_addr_dwords`.
- **`gfx10/opcodes.rs`** - pure data: the opcode name tables for every encoding (third-party generated, MIT licence header).
- **`gfx10/sp3.rs`** - `Instruction::text` and `Display for Operand`: human-readable AMD assembly.
- **`tests/decode_allocations.rs`** - installs a counting global allocator (`decode_allocations.rs:19-45`) and checks that decoding a two-instruction program (a jump over filler) requests the same number of heap bytes whether the code buffer is 128 KiB or 1 MiB, and that a far jump target costs at most about twice the index for that target (`decode_allocations.rs:68-92`). This guards the lazy index from point 1.4 against regressions.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `Encoding` | `gfx10/mod.rs:25-47` | The 20 instruction families |
| `Instruction` | `gfx10/mod.rs:49-64` | Offset, encoding, opcode, raw dwords; `name()` |
| `decode` | `gfx10/mod.rs:67-128` | All reachable instructions, sorted by offset |
| `Flow`, `control`, `flow` | `gfx10/mod.rs:131-176` | Where execution goes after an instruction |
| `far_jump` | `gfx10/mod.rs:183-223` | Resolves `s_getpc`/`s_add`/`s_setpc` far jumps |
| `instruction` | `gfx10/mod.rs:225-322` | Encoding, opcode and length of the instruction at an offset |
| `lut`, `*_LUT`, `name` | `gfx10/mod.rs:324-389` | O(1) opcode name lookup |
| `Operand` | `gfx10/fields.rs:10-38` | One register range, constant, literal or attribute |
| `Fields`, `Valu` | `gfx10/fields.rs:52-162` | Decoded operands per encoding family |
| `Instruction::fields` | `gfx10/fields.rs:191-429` | Bits -> `Fields` |
| `image_addr_dwords` | `gfx10/fields.rs:778-826` | Address dword count of image instructions |
| `Instruction::text` | `gfx10/sp3.rs:11-19` | SP3 assembly text |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| none | | This module reads no environment variables or settings. | |
| Initial instruction list capacity | `min(words/2, 4096)` | Pre-allocation for the decoded list | `gfx10/mod.rs:75` |
| Visited index minimum | 1024 slots | First size of the lazy offset index | `gfx10/mod.rs:93` |
| Far jump look-back | 4 instructions | How far back the far-jump pattern is searched | `gfx10/mod.rs:191` |

## Log messages
This module writes nothing to the log. Its errors become part of the message larp-gpu logs when a program fails, `shader: does not translate, its pipelines' draws are dropped` with `error = ...` (`crates/larp-gpu/src/pipeline.rs:392-397`). Texts from here, formatted as `GFX10 code at 0x<offset>: <reason>` (`crates/larp-shader/src/lib.rs:54-55`):
| Reason | Meaning |
|---|---|
| `code size is not a multiple of 4` | Corrupt or truncated native code |
| `branch target outside the code` / `far jump target outside the code` | A jump leads outside the program: corrupt code or a pattern misread |
| `a branch lands inside an instruction` | Two decoded instructions overlap: a decoding mistake or data mistaken for code |
| `instruction runs past the end of the code` | Truncated code |
| `unknown encoding` / `reserved FLAT segment` | Bits that are not a GFX10 instruction |

## Performance
- Decoding is linear in the reachable code. Name lookups are array reads (`mod.rs:338-389`). Per instruction it allocates one small `Vec<u32>` for the dwords (`mod.rs:320`): for a 5,000-instruction program that is 5,000 tiny allocations, negligible next to the later analyses.
- `fields()` is recomputed every time it is called (it is not cached on the `Instruction`), and it uses many string comparisons on the opcode name (`name.starts_with(...)`, `contains(...)`). The IR stores the result once per instruction (`crates/larp-shader/src/ir.rs:211`, `242-247`), so this matters little; `ir::unspill` calls it again for every instruction when the program contains lane spills (`ir.rs:333`).
- No locks, no threads, no GPU memory. Translation work happens on larp-gpu's pipeline workers ([[larp-gpu - pipeline make (compile queue, workers and memory limits)]]); on a 6-core CPU this decoder is never the bottleneck.

## Risks, bugs and oddities
1. **`s_swappc_b64` (a function call) is treated as an ordinary instruction that falls through** (`gfx10/mod.rs:164-175` gives it `Flow::Next`; `crates/larp-shader/src/ir.rs:2235-2240` only refuses `s_movrel*`, `s_subvector_loop*`, `s_call_b64`, `s_rfe_b64`). If a program ever called a subroutine with it, the call target would never be decoded and the translation would silently be wrong. The authors exclude it elsewhere (`ir.rs:1424`), so they know it exists. Confidence: medium that it is mis-modelled, low that the title uses it.
2. **`_g16` image forms (16-bit gradients) are counted as 32-bit gradients** in `image_addr_dwords` (`fields.rs:806-817`: the `g16` token is ignored). The decoded address range is then too long, so the IR would read extra VGPRs and the operand order the lowering sees for derivatives would be off. Confidence: medium that the count is wrong; unsure whether the lowering supports `_g16` forms at all.
3. **VOP3 literal detection checks all three source fields** (`mod.rs:283-284`) even for two-source opcodes; an unused src2 field holding `0xFF` would add a phantom literal dword. Compilers zero unused fields, so low risk. Confidence: low.
4. **Export target numbering differs between decoder text and I/O**: SP3 prints `pos0-3` for targets 12-15 (`sp3.rs:317`), the I/O pass accepts 12-16 (`crates/larp-shader/src/io.rs:432`). Cosmetic. Confidence: high (that it differs), impact none.
5. `flags()` strips a leading space only when nothing preceded it (`sp3.rs:351-353`): fine, but its placement means flags for a data-less SMEM/buffer instruction print without a separator. Cosmetic.
6. The benchmark test is `#[ignore]` and prints only (`mod.rs:561-596`): there is no automated guard on decode/IR speed.

## How it could be improved
1. **Model `s_swappc_b64` explicitly** (refuse it as unsupported in `ir::effects`, or follow the call). Turns a possible silent mistranslation into a clear "not supported" log line. **[stability]** Impact: low-medium. Effort: small.
2. **Handle `_g16` gradients in `image_addr_dwords`** (pack derivatives two per dword when the token `g16` is present). **[visual] [stability]** Impact: low (only if the title uses them). Effort: small.
3. **Decode the opcode name to an enum once** and let later stages match on it instead of comparing strings in hundreds of places (`fields.rs`, `ir.rs`, `structure.rs`, `resource.rs`). Speeds up first-time translation a little and catches typos at compile time. **[stutter] [maintainability]** Impact: low-medium (CPU time during shader first use on a 6-core). Effort: large.
4. **Turn the ignored benchmark into a tracked performance test** (run in CI with a generous threshold) so a slow change to decode/IR build shows up before players feel more hitches. **[stutter] [maintainability]** Impact: low. Effort: small.
5. **Store one `Vec<u32>` per program and slice it** instead of one heap vector per instruction (`mod.rs:320`). **[stutter]** Impact: low. Effort: medium.

## Related
- [[larp-shader - crate overview]]
- [[larp-shader - ir]] (consumes `decode` and `fields`)
- [[larp-shader - native]] (where the code bytes come from)
- [[larp-shader - lower 01 (overview, entry and retry loop)]]
- [[larp-gpu - pipeline (title pipelines and shader translations)]]
