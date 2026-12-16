---
crate: larp-shader
files:
  - crates/larp-shader/src/emit/f16native.rs (628 lines)
  - crates/larp-shader/src/emit/halves.rs (298 lines)
  - crates/larp-shader/src/emit/interphigh.rs (180 lines)
lines: 1106
tags: [audit, audit/larp-shader, topic/precision, topic/shader-translation]
aliases: [half float, f16, fp16, binary16, f16 narrowing, LARP_F16_NATIVE, LARP_INTERP_HIGH_HALF, v_interp_p2_f16, op_sel, half views, R16G16B16A16_UINT, face network tensors, d16 buffer loads]
---
# 16-bit float handling: fast exact half rounding, half-typed buffers, and f16 interpolation

**In one paragraph:** The console GPU does a lot of maths in 16-bit floats ("halves", fp16). The translated shaders compute in 32-bit and must round back to 16 bits exactly like the console, or colours and positions drift. Three small pieces deal with that. **`f16native.rs`** (`LARP_F16_NATIVE`, on by default) controls a shorter, bit-identical way of rounding a 32-bit float to a half: 19-24 GPU operations instead of 43, proven equal on every one of the 65 536 halves and a large sample of f32 inputs (and optionally all 2^32). **`halves.rs`** finds typed buffer reads/writes that really move raw 16-bit halves (the game keeps its facial-animation neural network's tensors in `R16G16B16A16_UINT`/`R16_UINT` buffers) and tells the host to bind an unsigned-integer view so the bits are not converted. **`interphigh.rs`** (`LARP_INTERP_HIGH_HALF`, on by default) makes 16-bit pixel interpolation write the half of the register the instruction asks for, with clamp and output modifier.

## At a glance
| | |
|---|---|
| Job | Exact f16 rounding cost, 16-bit buffer views, f16 interpolation correctness |
| Runs on | Translation threads; switches read once per process |
| Hot path? | The **generated code** is per pixel/thread: f16native cuts ~20 ALU ops per narrowing |
| Depends on | [[larp-shader - lower]] (`Lower::f16_emulated`, `f16_short`, `f16_bits`, `Readers`, `Source`) |
| Used by | [[larp-shader - lower]], `crate::SWITCHES` and the shader cache key; `larp translate` tool prints the summaries |

## How it works

### f16native.rs: the short exact narrowing
- Switch `LARP_F16_NATIVE` (`f16native.rs:65-72`): unset, `1`, `on`, empty → **Live** (short form); `0`/`off` → Off (43-op emulation); `report` → emulation plus counting; **any other value (e.g. `yes`) → Off** (`f16native.rs:50-61`).
- Cost table (`f16native.rs:87-89`): emulation 43 ops (round to nearest even) / 27 (toward zero); short form 24 / 22; 19 for results that are already halves ("exact kinds": max/min/med3/trunc/floor/ceil/rndne on halves, `EXACT_KINDS`, `f16native.rs:309-321`).
- The short form avoids the expensive denormal path by adding 0x0C000000 to the f32 bits (scaling by 2^24) and using `Round_ne`/`Round_z` to integer plus `fptoui`, all exact in D3D (`f16native.rs:10-13`; CPU model `model::short`, `f16native.rs:369-406`). When the `FAST_FP` pass is on, `Lower::f16_bits` uses the 1-op `legacyF32ToF16` instead (`f16native.rs:13-14`).
- Counting: `begin` clears per-thread attempts before a program's forms are tried (`f16native.rs:162-166`); `attempt` records each lowering's narrowings keyed by a hash of its DXIL (`169-174`); `settle` keeps the one whose DXIL actually stood and adds it once per program hash into a global `Mutex` tally (`196-223`). `summary` (`238-277`) and `program_lines` (`281-305`) produce text.
- Only Live changes the DXIL, so only that value is in the shader cache key (`f16_native_live`, `f16native.rs:81-83`).

### halves.rs: typed buffers that carry raw halves
- `read_only_as_halves_with` (`halves.rs:21-67`): follows a loaded value through phis; true if every use is `v_cvt_f32_f16` or a `v_fma_mix*` operand whose `op_sel_hi` bit selects a half.
- `format_load_read_as_halves` (`halves.rs:102-121`): a `buffer_load_format_x/xy/xyz/xyzw` all of whose channels are only read as halves. `moves_halves` (`halves.rs:125-129`): that, or any `buffer_*_format_d16_*`.
- `places_read_as_halves` (`halves.rs:137-177`): the (root parameter, table dword) descriptor places used only by half-moving accesses; a place also used otherwise, or a table also indexed dynamically, is dropped. These become `HostShader::half_views`, and the host shows a 16-bit float or signed view there as its unsigned twin, so the 16 bits pass untouched.
- `half_place` (`halves.rs:181-184`) answers per access during lowering.

### interphigh.rs: f16 interpolation into the correct half
- `v_interp_p2_f16` carries op_sel[3] (bit 14) for which half of the destination to write. Before this switch the lowering always wrote the low half and ignored clamp and omod (`interphigh.rs:1-11`).
- Switch `LARP_INTERP_HIGH_HALF` parsed like f16native (`interphigh.rs:49-71`): default Live (omod, then clamp, then one rounding to 16 bits into the op_sel half, other half kept); `report` counts only; unknown values → Off. Part of `crate::SWITCHES` (cache key).
- `scan` (`interphigh.rs:103-133`) counts per stage, once per program hash; `summary` (`136-163`).

## File by file
- **`f16native.rs`**: the switch, op-count constants, per-program narrowing tally, summaries, `EXACT_KINDS`, CPU models of both sequences (test-only) and tests: switch parsing; every half round-trips in every form (`f16native.rs:488-501`); short form equals emulation equals IEEE on 7.3 million sampled f32s (`518-527`); NaN payloads and infinities (`530-545`); 400 000 random operations per producing instruction kind, checked also against exact f64 IEEE for add/sub/mul (`550-615`); ignored exhaustive 2^32 test (`619-627`).
- **`halves.rs`**: half-view detection; tests compare the indexed `Readers` version with an older full-scan version (same results, `halves.rs:252-268`) and an ignored benchmark over 2 040 instructions (`270-297`).
- **`interphigh.rs`**: the switch, scan, summary; one parsing test.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `F16Native`, `f16_native`, `f16_native_live` | `f16native.rs:31`, `75`, `81` | Switch |
| `Sites::add`, `attempt`, `settle`, `summary` | `f16native.rs:126`, `169`, `196`, `238` | Narrowing counts |
| `EXACT_KINDS` | `f16native.rs:309` | Ops whose result is already a half |
| `read_only_as_halves_with` | `halves.rs:21` | Uses-only-as-halves test |
| `places_read_as_halves` | `halves.rs:137` | Descriptor places needing unsigned twins |
| `InterpHigh`, `scan`, `summary` | `interphigh.rs:30`, `103`, `136` | Interp switch and counts |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `LARP_F16_NATIVE` | on (`1`) | `0`/`off`: 43-op emulation; `report`: count only; unknown → off | `f16native.rs:68` |
| `LARP_INTERP_HIGH_HALF` | on (`1`) | `0`/`off`: legacy low-half write; `report`: count only; unknown → off | `interphigh.rs:67` |

## Log messages
Printed by callers (e.g. `larp translate`), searchable text:
- `f16 narrowing (LARP_F16_NATIVE=1, short exact form emitted): programs translated this run N (...); narrowings ...; top 20 programs by narrowings ...` (`f16native.rs:255-276`).
- `f16 narrowing  <hash> <stage>: N (exact-valued ..., toward zero ..., short ..., ops ...): <kinds>` (`f16native.rs:293`).
- `interp high half (LARP_INTERP_HIGH_HALF=1, lowered into the op_sel half with clamp and omod): programs translated this run by stage: ...` (`interphigh.rs:157-162`).

## Performance
- **f16native is a real GPU win**: every f16 result saves ~19-24 ALU ops vs the emulation. The game uses halves heavily in post-processing and materials, so on a GPU-limited RTX 2070 keeping `LARP_F16_NATIVE` on (default) matters. Turing has fast native fp16, but D3D gives no exact f16 rounding op, hence this emulation.
- Tallies take a global mutex once per translated program; negligible.
- halves.rs's analysis was made indexed (`Readers`) for translation speed (benchmark in tests).

## Risks, bugs and oddities
- **Typos disable the speed-up** (medium): `LARP_F16_NATIVE=yes` or `true` turns it *off* silently (`f16native.rs:59`); same for interphigh. A log line is printed only by tools that call `f16_native_setting` (**unsure** whether the launcher warns).
- `summary` text says "kept in the emulation 0 (no reason left...)" as a fixed string (`f16native.rs:257-258`), not a computed number. Cosmetic.
- halves.rs: a view used both as halves and as numbers stays a float view (`halves.rs:175`), so those half accesses get converted values; correct only if the title never does that in a way that matters. Low.

## How it could be improved
1. **[low-end]** Treat `true`/`yes` as on and warn on unknown values for both switches. Impact low (prevents accidental slow path), effort small.
2. **[low-end]** Where a narrowed half is only ever widened back to f32 and used in f32 maths that tolerate it (e.g. colour outputs written to 8-bit targets), allow an opt-in `legacyF32ToF16` 1-op path on NVIDIA (like FAST_FP) for a few % GPU in post-processing. Impact medium, effort medium, risk of tiny visual differences.
3. **[low-end]** Use SM 6.2 native 16-bit types (`min16float`/`-enable-16bit-types` DXIL `half`) for exact-kind chains (max/min/floor) so no narrowing is needed at all. Impact medium, effort large.
4. **[maintainability]** Compute the "kept in the emulation" number instead of the literal 0. Impact low, effort small.

## Related
- [[larp-shader - lower]]
- [[larp-shader - shader module builder (shader.rs)]]
- [[larp-gpu - shader_cache]]
