---
crate: larp-shader
files:
  - crates/larp-shader/src/dxbc.rs (138 lines)
  - crates/larp-shader/src/dxil.rs (132 lines)
  - crates/larp-shader/src/native.rs (727 lines)
  - crates/larp-shader/src/spill.rs (282 lines)
lines: 1279
tags: [audit, audit/larp-shader, topic/shader-translation, topic/shader-container]
aliases: [DXBC container, DXIL part, XDAT, XBCH, FSSM, native program, precompiled GFX10 code, root layout, used resources, stage data, export patch, spilled user data, user SGPRs, native_programs, NativeProgram, HwStage, RootParam, RootType, XboxBvhBuilder]
---
# Shader containers and the console's native programs (DXBC, DXIL, XDAT/FSSM, spilled user data)

**In one paragraph:** A console shader arrives as a file in the same outer format PC Direct3D uses (a "DXBC container": a header plus tagged parts). Inside its `DXIL` part the console adds extra blobs; one of them is a zlib-compressed package holding the **native programs**: the finished AMD GPU machine code plus everything the console driver needs to run it (which registers the root signature's parameters arrive in, which descriptors it reads, the pixel shader's input and output layout, the compute thread-group size, the mesh shader's limits). This note covers reading those layers (`dxbc.rs`, `dxil.rs`, `native.rs`) and one fix-up done right after building the IR: compute programs whose root parameters did not fit in registers and are read from memory instead (`spill.rs`). Everything the translator knows about a shader besides its instructions comes from here.

## At a glance
| | |
|---|---|
| Job | Parse the container, find and inflate the native programs, decode their records and stage data; rewrite spilled user-data loads |
| Runs on | Shader translation workers, per translation attempt. Also called by larp-gpu when it needs a program's layout or I/O (unsure which call sites). |
| Hot path? | No (once per shader translation; results are cached on disk by larp-gpu) |
| Depends on | `zlib-rs` (inflate), `larp-tracy` (profiler zones), [[larp-shader - ir]] (`spill::build` calls `ir::build`), `emit::by_hash::replace_code` ([[larp-shader - emit (mod)]]) |
| Used by | `emit::translated_program` (`crates/larp-shader/src/emit/mod.rs:752-768`), [[larp-shader - resource]] (`RootParam`, `HwStage::user_sgpr`), [[larp-shader - io]] (`StageIo`), the lowering, larp-gpu |

Words used below:
- **Root signature**: the D3D12 list of what a shader is given (constants, descriptor tables, buffer addresses). Each entry is a **root parameter**.
- **User SGPRs / user data**: on AMD hardware, root parameters arrive in the first scalar registers of a wave. "User-data dword N" is the N-th of them.
- **Descriptor**: a small block (4 or 8 dwords) describing a texture, buffer or sampler.
- **Stage**: the hardware shader stage the program runs as: LS/HS/ES/GS (merged geometry stages), VS (vertex), PS (pixel), MS (mesh), CS (compute).

## How it works

### 1. The DXBC container (`dxbc.rs`)
Layout (`dxbc.rs:1-11`): `"DXBC"`, a 16-byte digest, version, total size, part count, part offsets; each part is a FourCC tag, a size and data. `Container::parse` (`dxbc.rs:74-115`):
- rejects anything shorter than the 32-byte header or without the magic (`NotDxbc`, `dxbc.rs:75-77`);
- trusts only the header's total size, and only if it fits the data (`dxbc.rs:80-84`): bytes after the container are ignored;
- refuses more than 256 parts (`MAX_PARTS`, `dxbc.rs:71`, `86-88`);
- bounds-checks every part header and body (`dxbc.rs:90-101`).
`raw` keeps exactly the container's bytes, which is what a program's identifying hash is taken from (`dxbc.rs:65-67`). Known tags (`dxbc.rs:18-31`): `DXIL`, `STAT`, `RTS0` (root signature), `PSV0`, `ISG1`/`OSG1`/`PSG1` (input, output and mesh per-primitive signatures), `SFI0`, `HASH`, `ILDB`, `ILDN`. Little-endian readers `u16_at`/`u32_at`/`u64_at` return `Malformed("truncated")` instead of panicking (`dxbc.rs:122-138`).

### 2. The DXIL program header (`dxil.rs`)
`DxilProgram::parse` (`dxil.rs:86-119`) reads the program header (`dxil.rs:3-10`): shader kind and model, size in dwords (checked against the part, at least 24 bytes), the `"DXIL"` magic, and where the LLVM bitcode sits. The bitcode must start with `BC C0 DE` (`dxil.rs:15`, `105-107`). On PC there is nothing between the header and the bitcode or after it; on the console there is: `prefix` and `trailer` (`dxil.rs:70-73`). `xbox_extras` reports an `XDAT` table at the start of the prefix and an `xbop` (compiler options) blob in the trailer (`dxil.rs:126-131`). `ShaderKind` covers all 16 D3D kinds (`dxil.rs:17-61`). The translator itself goes straight to the native programs; this parser documents the layout and is exported for other crates (`crates/larp-shader/src/lib.rs:22`).

### 3. The native programs (`native.rs`)
The module comment (`native.rs:1-70`) is the reverse-engineered format, "as observed in shipped titles". Step by step, `native_programs(part)` (`native.rs:420-441`):
1. **XDAT index** at byte 0x18 of the DXIL part (`XDAT_OFFSET`, `native.rs:75`). No `XDAT` -> a plain PC shader -> empty list (`native.rs:422-424`). At most 64 entries (`native.rs:76`, `426-428`). Each entry is (kind, offset, size); only kind `0x0d` holds native code (`KIND_NATIVE`, `native.rs:77`, `432-434`). Other kinds seen: 0x07 header + bitcode (or a stub when stripped), 0x0a `xbop`, 0x0e undecoded, 0x10 shader hash, 0x12 (`native.rs:67-70`).
2. **XBCH blob** (`unpack`, `native.rs:443-460`): magic `XBCH`, version 3 only, packed and unpacked sizes; unpacked size must be at most 16 MiB (`MAX_UNPACKED`, `native.rs:126`).
3. **Inflate** (`inflate_zlib_exact`, `native.rs:465-512`): zlib inflate that grows its output buffer step by step (starting at min(expected, 4 x input, at least 4 KiB), doubling) instead of trusting the declared size up front, and rejects streams that are truncated, corrupt, shorter or longer than declared.
4. **FSSM payload** (`programs`, `native.rs:514-611`): magic `FSSM`, version 0x101, payload size must match, graphics slot count must be 6. Then up to 8 record offsets: LS, HS, ES, GS, VS, PS at 0x08-0x30, mesh at 0x48, compute at 0x60 (`SLOTS`, `native.rs:84-93`); `0xDEADBEEF_DEADBEEF` = absent (`native.rs:94`).
5. **Each record** (0x54 bytes): code offset and size, flags (bit 5 = wave32, else wave64; `native.rs:97`, `602`), VGPR count (bits 0-9 of +0x50, must be <= 256; `native.rs:538-541`), the root **layout** table and the **used-resource** table (20-byte entries each; `native.rs:542-583`), LDS bytes at +0x4c for mesh programs (`native.rs:122`, `597`).
   - `RootParam` (`native.rs:380-393`): root type (`Constants`, `Descriptor` = 64-bit buffer address, `Table` = 32-bit heap address of a descriptor range, `ImmediateSampler`, `ResourceHeap`/`SamplerHeap` for SM 6.6 dynamic resources; `native.rs:349-377`), offset within its table, how many user SGPRs it occupies, its shader register, its first user-data dword, its root-signature slot.
   - `UsedResource` (`native.rs:404-417`): SRV/Sampler/CBV/UAV, root type, table offset, lower bound, stride, descriptor size (4 or 8 dwords), user-data dword, slot.
6. **Stage data** after the record (`native.rs:31-62`, `585-599`):
   - **PS** (`ps_io`, `native.rs:623-670`): up to 32 inputs of 8 bytes (usage, signature row, channel mask, `v_interp` attribute number, flat/linear/fp16/packed flags) -> `PsInput` (`native.rs:208-222`); `SPI_PS_INPUT_ADDR` (which system values arrive in VGPRs), `DB_SHADER_CONTROL` (depth export, kill), `CB_SHADER_MASK`; and the **export patches**: per render target, where in the code the colour export sits and the replacement code for each of 10 colour formats.
   - **VS** (`vs_io`, `native.rs:672-697`): up to 32 inputs of 5 bytes (usage, row, mask, first VGPR) and 32 outputs of 6 bytes (usage, row, `exp param<n>` number, fp16 / two-fp16-per-dword flags).
   - **CS**: `COMPUTE_PGM_RSRC2` and the thread-group size (`native.rs:589-596`).
   - **MS** (`ms_io`, `native.rs:699-716`): outputs as VS (bit 7 of the param byte = per-primitive output), `PA_CL_VS_OUT_CNTL` (clip/cull distances), thread-group lanes, max vertices, max primitives, topology, LDS bytes.
   - Merged stages (LS/HS/ES/GS) get `StageIo::None` (`native.rs:598`): their stage data is in another layout that is not read (`native.rs:65`). The translator only picks a VS, PS, CS or MS program from a container (`crates/larp-shader/src/emit/mod.rs:758-763`).
7. **Unknown versions are rejected on purpose** so a format change shows up as an error, not as garbage (`native.rs:70`).

`ComputeIo` helpers (`native.rs:309-347`) decode `COMPUTE_PGM_RSRC2`: user SGPR count (bits 1-5), which group-id SGPRs (bits 7-9) and the group-info SGPR (bit 10) follow, how many SGPRs the hardware initialises (plus one for the scratch offset when bit 0 is set), thread-id VGPR count (bits 11-12), LDS size in 512-byte granules (bits 15-23).

`HwStage::user_sgpr` (`native.rs:142-151`): merged stages and mesh programs have 8 system SGPRs first, so user-data dword N is `s(N+8)` there and `sN` for VS, PS and CS.

### 4. The 32-bit export patch (`NativeProgram::patched_code`)
On the console the driver rewrites each pixel shader's colour exports at pipeline creation to convert to the render target's format. The stage data stores those variants; `patched_code` (`native.rs:175-187`) always applies variant 9, "32_ABGR", which exports every channel as a raw 32-bit value (`PATCH_FULL`, `native.rs:112-113`, `653`). So the translated shader writes unconverted values and the host's render-target format does the conversion. Before that, `emit::by_hash::replace_code` swaps in hand-made code for specific programs (rules keyed by the code's own hash; same length, in place, `crates/larp-shader/src/emit/by_hash.rs:164-176`). Patch sizes are checked: at most 10 dwords, and inside the code (`native.rs:640-652`).

### 5. Spilled user data (`spill.rs`)
Some compute programs need more root-parameter dwords than the 16 user SGPRs available (every compute program of the console's ray-tracing structure builder, `XboxBvhBuilder.dll`, is like this; 118 of 118 loads measured to land on a declared parameter, `spill.rs:9-11`). Then user-data dwords 0 and 1 hold a 40-bit pointer to a table in memory (`s0`, and `s1 & 0xff`), and the parameter declared at user-data index N >= 16 is at byte `4*(N-16)` of that table (`spill.rs:3-11`).

`spill::build` (`spill.rs:29-34`) is the real entry point of IR building for every program: `ir::build(native.patched_code(), wave64, vgprs)` then `user_data`. `user_data` (`spill.rs:71-282`):
1. Only for compute programs whose layout has entries past the user SGPRs, the first at index 16 (`FIRST`, `spill.rs:25`), with at least 2 user SGPRs (`spilled`, `spill.rs:40-56`).
2. Finds the pointer's halves: `s0` and its `s_mov_b32` copies; `s1 & 0xff` (literal) and copies (`spill.rs:80-135`). These forming instructions are remembered.
3. For every `s_load_dword*` through that pointer with a constant, dword-aligned, non-negative offset and no offset register (`spill.rs:161-181`), each loaded dword becomes a **new entry value** of SGPR `s<index>`, as if the parameter had arrived in a register (`spill.rs:182-218`). A dword the program reads that no layout entry declares, or an index above s105, leaves the load alone (`spill.rs:191-204`).
4. Renames every read of the loaded values (`spill.rs:225-238`), deletes the loads and then the pointer-forming instructions nothing reads any more (`spill.rs:239-272`), and drops `s0`/`s1` from the inputs when unused (`spill.rs:273-280`).
After this, resource tracking and lowering treat a spilled parameter like any other, because the host binds user data by root slot and dword, not by register (`spill.rs:13-17`). `is_spilled` (`spill.rs:61-63`) exposes the test for other code.

## File by file
- **`dxbc.rs`** - DXBC container parser (`Container`, `Part`, `FourCC`) and the bounded little-endian readers used crate-wide. No tests.
- **`dxil.rs`** - DXIL program header parser (`DxilProgram`, `ShaderKind`, `XboxExtras`). No tests.
- **`native.rs`** - the console's native program package: XDAT -> XBCH -> zlib -> FSSM -> per-stage records, root layout, used resources and stage data (`NativeProgram`, `StageIo`, `PsInput`, `VsInput`, `VsOutput`, `MeshIo`, `ComputeIo`, `RootParam`, `UsedResource`, `ExportPatch`), and `patched_code`. No tests in the file.
- **`spill.rs`** - `spill::build` (the IR entry point used by the translator) and the spilled user-data rewrite for compute programs. No tests in the file.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `Container::parse` | `dxbc.rs:74-115` | Parse a DXBC container |
| `Container::part` | `dxbc.rs:117-119` | First part with a tag |
| `DxilProgram::parse` | `dxil.rs:86-119` | Program header, bitcode, console prefix/trailer |
| `native_programs` | `native.rs:420-441` | All native programs of a DXIL part |
| `unpack`, `inflate_zlib_exact` | `native.rs:443-512` | XBCH and bounded zlib inflate |
| `programs` | `native.rs:514-611` | FSSM records -> `NativeProgram`s |
| `NativeProgram` | `native.rs:153-167` | Stage, wave size, VGPRs, layout, used, I/O, code |
| `NativeProgram::patched_code` | `native.rs:175-187` | Code with rules by hash and 32-bit export patches applied |
| `HwStage::user_sgpr` | `native.rs:142-151` | SGPR of a user-data dword |
| `ComputeIo::*` | `native.rs:309-347` | Decode `COMPUTE_PGM_RSRC2` |
| `spill::build` | `spill.rs:29-34` | Build the IR of a native program |
| `spill::user_data` | `spill.rs:71-282` | Turn spilled user-data loads into entry values |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| none (environment) | | These files read no environment variables. | |
| `MAX_PARTS` | 256 | Max container parts | `dxbc.rs:71` |
| `MAX_XDAT_ENTRIES` | 64 | Max XDAT entries | `native.rs:76` |
| `MAX_UNPACKED` | 16 MiB | Max inflated native blob | `native.rs:126` |
| `MAX_SEMANTICS` | 32 | Max PS/VS inputs or outputs | `native.rs:103` |
| `PATCH_FULL` | 9 (32_ABGR) | Which export variant is applied | `native.rs:113` |
| `FIRST` | 16 | User-data index where a spilled table starts | `spill.rs:25` |

## Log messages
No direct logging. Errors surface through larp-gpu's `shader: does not translate, its pipelines' draws are dropped` (`crates/larp-gpu/src/pipeline.rs:392-397`) as `error = ...`:
| Text | Meaning |
|---|---|
| `not a DXBC container` | Input is not a shader container |
| `malformed shader: container size disagrees with data` / `implausible part count` / `part header out of bounds` / `part data out of bounds` / `truncated` | Corrupt container |
| `malformed shader: implausible XDAT entry count` / `XDAT entry out of bounds` | Corrupt console index |
| `malformed shader: native blob lacks XBCH magic` / `unknown XBCH version` / `implausible XBCH unpacked size` / `XBCH stream out of bounds` / `XBCH stream does not inflate to its stated size` | Native package unreadable or a new format version |
| `malformed shader: native blob lacks FSSM magic` / `unknown FSSM version` / `FSSM payload size disagrees` / `unexpected FSSM slot count` / `FSSM record out of bounds` / `native code out of bounds` / `implausible VGPR count` / `FSSM root table out of bounds` | Record format changed or corrupt |
| `malformed shader: implausible semantic count` / `stage data out of bounds` / `implausible export patch size` / `export patch outside the code` | Stage data unreadable |
| `malformed shader: no DXIL part` | Container without a DXIL part (`emit/mod.rs:753-755`) |
| `... a container without a vertex, pixel, compute or mesh program is not supported` | Only merged-stage code (`emit/mod.rs:764-767`) |

## Performance
- Per translation: one zlib inflate of a few KiB (`native.rs:125`) and copies of the code (`native.rs:607`, `176`). Negligible.
- `native_programs` decodes **every** native program in a container, then the translator keeps the first VS/PS/CS/MS (`emit/mod.rs:756-763`); the rest is thrown away. Small waste.
- `spill::user_data` uses `Vec::contains` inside loops (`spill.rs:248`, `258`, `270`): quadratic in the number of loads, harmless for the program sizes involved.
- No GPU memory, no locks.

## Risks, bugs and oddities
1. **Mesh stage data reads the VS input table too.** `ms_io` calls `vs_io` (`native.rs:700`), which validates the VS input count at E+0xc4 (`native.rs:673`). If a mesh record held other data there, a count above 32 would fail the whole mesh program with "implausible semantic count". Works on observed data. Confidence: low.
2. **Spilled parameter values can merge with a real uninitialised register read.** When a spilled dword maps to `s<index>` and the program already reads that SGPR before writing it, the existing entry value is reused (`spill.rs:208-210`). That conflates "garbage on entry" with the parameter. In practice registers past the user SGPRs are not read before being written. Confidence: low.
3. **Only one spilled arrangement is supported** (table starting at index 16, `spill.rs:54-55`); anything else is refused later by resource tracking as an untraceable address. Fine for the one DLL that uses it. Confidence: high (by design).
4. **All XDAT kinds but 0x0d are ignored**, including 0x0e ("a table not decoded yet", `native.rs:68`). If that table ever matters (for example for merged stages), it is silently dropped. Confidence: medium (unknown content).
5. `DxilProgram` (`dxil.rs`) is not used by the translation path, which goes straight from container to `native_programs` (`emit/mod.rs:752-756`). Not a bug.

## How it could be improved
1. **Decode only the program that will be translated.** Stop after the first VS/PS/CS/MS record instead of building every `NativeProgram` and copying every code blob (`native.rs:529-609`, `emit/mod.rs:756-763`). **[stutter]** Impact: low. Effort: small.
2. **Cache `native_programs` per container hash in memory** so retries and the several translation variants larp-gpu asks for (base, unpromoted, quad-masked) do not inflate and parse again. **[stutter]** Impact: low. Effort: small.
3. **Read merged-stage stage data (LS/HS/ES/GS).** Today those programs cannot be translated at all (`native.rs:65`, `598`). If the title ever uses tessellation or geometry shaders outside the mesh path, objects drawn with them are dropped. **[visual] [stability]** Impact: unknown (depends on the title). Effort: large.
4. **Give `ms_io` its own reader** that does not parse the VS input table. **[stability]** Impact: low. Effort: small.
5. **Document and test the format** with a small sample container in `tests/` (synthetic XDAT/XBCH/FSSM) so a parser change cannot break silently. **[maintainability]** Impact: low. Effort: small.

## Related
- [[larp-shader - crate overview]]
- [[larp-shader - gfx10]] (decodes the code bytes)
- [[larp-shader - ir]] (`spill::build` builds it)
- [[larp-shader - resource]] (uses `RootParam`, `HwStage`)
- [[larp-shader - io]] (uses `StageIo`)
- [[larp-shader - emit (mod)]]
- [[larp-gpu - shader cache (translated shader disk cache)]]
