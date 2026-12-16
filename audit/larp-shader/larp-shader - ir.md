---
crate: larp-shader
files:
  - crates/larp-shader/src/ir.rs (2624 lines)
  - crates/larp-shader/src/ir/tests.rs (436 lines)
  - crates/larp-shader/tests/scalar_scc.rs (161 lines)
lines: 3221
tags: [audit, audit/larp-shader, topic/shader-translation, topic/ssa-ir]
aliases: [IR, SSA form, intermediate representation, basic blocks, phi, ir::build, unspill, parked scalars, lane spills, v_writelane, v_readlane, early-out, without_early_outs, without_skips, stripped forms, marks, stall guard, irreducible control flow, node splitting, LARP_PAIRED_SHADOWS, CS_TransmissionVolumetrics_Tiled, water mosaic]
---
# The IR: console machine code as SSA blocks (ir.rs)

**In one paragraph:** After the decoder ([[larp-shader - gfx10]]) has cut the console GPU code into instructions, this module turns them into a form a compiler can reason about: **basic blocks** (runs of instructions with one entry and one exit) linked by jumps, where every register write creates a new named **value** and joins of control flow get **phis** (small "pick the value from whichever way you came" nodes). This is called SSA (static single assignment) form. Nothing is "raised" to a higher-level language: each instruction keeps its original opcode and operands, so its exact meaning stays with it (`crates/larp-shader/src/ir.rs:1-9`). On top of that this file does three important repairs: it removes the console compiler's trick of **parking scalar registers in vector-register lanes** (which cannot be translated safely), it splits **irreducible loops** (which DXIL cannot express), and it builds **"stripped forms"** of a program with its "no lane left, skip ahead" branches taken out, which the translator needs when a console wave of 64 lanes runs as two PC waves of 32 (NVIDIA cards like the RTX 2070 only run 32-lane waves).

## At a glance
| | |
|---|---|
| Job | Decoded instructions -> `Program` (blocks, phis, `Inst` with explicit register reads/writes); repairs (unspill, irreducible splitting); alternative stripped forms for retries |
| Runs on | Shader translation workers. `ir::build` once per translation via `spill::build` (`crates/larp-shader/src/spill.rs:29-34`); `without_early_outs`/`without_skips`/`rebuilt`/`thread_edges` again for each retry form the emitter tries |
| Hot path? | No for frames; part of first-use shader translation cost |
| Depends on | [[larp-shader - gfx10]], `lib.rs` (`with_translation_setting`, `paired_shadows`), `emit::sites::Synthetic` (`ir.rs:2196`) |
| Used by | [[larp-shader - native]] (`spill`), [[larp-shader - structure]], [[larp-shader - resource]], [[larp-shader - io]], the emitter and lowering ([[larp-shader - emit (mod)]], [[larp-shader - lower 01 (overview, entry and retry loop)]]), `emit::sites` |

Words used below:
- **Lane / wave / EXEC**: a wave is 32 or 64 GPU threads in lock-step; EXEC is the bit mask of lanes currently switched on. A vector instruction only changes lanes whose EXEC bit is set.
- **SGPR / VGPR**: scalar register (one value for the whole wave) / vector register (one value per lane). **SCC** is the one-bit scalar condition flag; **VCC** a per-lane mask register; **M0** an index helper.
- **Reverse postorder (RPO)**: an ordering of blocks where (ignoring loops) every block comes after the blocks that lead to it.
- **Dominator**: block A dominates B if every path from the entry to B passes A.
- **Reducible control flow**: every loop has exactly one entry block. DXIL requires this.

## How it works

### 1. Data model
- `Reg` (`ir.rs:21-30`): `S(code)` scalar dword (0-105 SGPRs, 106/107 VCC, 108-123 trap temporaries, 124 M0, 126/127 EXEC, **128+ "parked" scalars** that no machine word can name, see section 4), `Scc`, `V(n)`.
- `Value` (`ir.rs:38-40`): an SSA value, the content of one register dword.
- `Program` (`ir.rs:42-54`): wave size, VGPR count, blocks (block 0 is the entry), and `inputs`: registers read before any write, with their entry value (what the hardware or the fetch shader set up: user SGPRs, system values, vertex inputs).
- `Block` (`ir.rs:56-65`): byte offset of its first instruction, predecessors, phis, instructions, `Exit`: `Jump`, `Branch{taken, not_taken}`, `End` (`s_endpgm`), `Indirect` (`s_setpc_b64` to a register address, e.g. the hand-over to the second half of a merged stage) (`ir.rs:67-80`). `Successors` is an allocation-free 0-2 element list (`ir.rs:82-123`).
- `Inst` (`ir.rs:133-157`): the machine instruction, its decoded `Fields`, and `reads`/`writes` as (register dword, value) lists. `Phi` (`ir.rs:125-131`): register, value, one argument per predecessor.

### 2. Building (`build`, `ir.rs:162-260`)
1. Decode everything (`ir.rs:163`).
2. **Leaders** (block starts): offset 0, every jump/branch target, and the instruction after any non-fall-through (`ir.rs:167-184`).
3. **Unspill** parked scalars (section 4, `ir.rs:185`).
4. Create one block per leader; for each instruction: refuse unknown opcodes ("unknown opcode", `ir.rs:207-210`), patch in the parked register codes (`ir.rs:212-219`), set the block's exit when the instruction ends it (`ir.rs:220-233`; errors "jump into a block", "falls off the code"), and compute its register **effects** (section 3). Instructions the IR drops (scheduling hints) produce no `Inst` (`ir.rs:234`).
5. **Every VGPR write also reads the register's old value**, because lanes switched off in EXEC keep it (`ir.rs:235-240`). This is what lets later passes reason about partially-active waves.
6. `link` recomputes predecessors (`ir.rs:1873-1882`). A branch back to block 0 is refused: "a branch to the program entry" (`ir.rs:251-256`).
7. `split_irreducible` (section 6), then `rename` into SSA (section 5).

### 3. What each instruction reads and writes (`effects`, `ir.rs:2207-2482`)
This is the single source of truth for register dependencies, used by `build`, `inst_of` and `operand_reads` (`ir.rs:2194-2203`):
- **Dropped** (no effect on results): `s_nop`, all `s_waitcnt*`, `s_wait_idle`, `s_inst_prefetch`, `s_clause`, `s_setprio`, `s_sleep`, trace and perf-level instructions, `v_nop`, `v_pipeflush`, `v_clrexcp` (`DROPPED`, `ir.rs:2167-2187`).
- **Refused** as "not supported": `s_movrel*`, `s_subvector_loop*`, `s_call_b64`, `s_rfe_b64` (`ir.rs:2235-2240`); any SOPP not in the allowed list (so `s_trap`, `s_setkill`, `s_sethalt`... `ir.rs:2268-2284`); SMEM other than loads, stores, `s_memtime`, `s_memrealtime`, `s_get_waveid_in_workgroup` and the cache invalidations (`ir.rs:2285-2309`); buffer ops that are not load/store/atomic (`ir.rs:2425-2427`). The error text is the instruction name, e.g. `GFX10 code at 0x1a4: s_trap is not supported`.
- **Implicit operands made explicit**: SCC is read by `s_addc_u32`, `s_subb_u32`, `s_cselect_*`, `s_cmov*`, `s_cmovk_i32` and written by the instructions `writes_scc` lists (`ir.rs:2254-2266`, `2486-2529`; includes the signed adds, tested by `tests/scalar_scc.rs`); `saveexec`/`wrexec` read and write EXEC (`ir.rs:2260-2263`); branches read SCC, VCC or EXEC (`ir.rs:2269-2271`); `s_sendmsg` reads M0 (`ir.rs:2272`); interpolation, M0-relative moves, GDS/ordered-count/append/consume and LDS-direct buffer loads read M0 (`ir.rs:2364-2366`, `2370`, `2386-2392`, `2410-2412`); `v_div_fmas` reads VCC (`ir.rs:2361`); `v_cmpx` writes only EXEC (`ir.rs:2335-2337`); **every vector-side instruction reads EXEC** (`ir.rs:2229-2232`, `2472-2474`).
- `s_bitset*`, `s_cmov*`, `s_addk_i32`, `s_mulk_i32` also read their destination (`ir.rs:2246-2252`).
- **M0-relative VGPR access** (`v_movrels/d/sd_b32`, `v_swaprel_b32`) names every VGPR from the encoded one up to the program's VGPR count, because M0 could select any of them (`ir.rs:2311-2327`; module comment `ir.rs:14-16`).
- Atomics with `glc` return the old value (half the data for compare-swap, `ir.rs:2533-2541`).
- Reading the special sources `vccz`, `execz`, `scc`, `lds_direct` reads the register behind them (`add_regs`, `ir.rs:2545-2571`). Register ranges past the machine's limits give "register range out of bounds".

### 4. Unspill: scalars parked in vector lanes (`unspill`, `ir.rs:262-617`)
When the console compiler runs out of SGPRs it saves one into one lane of a spare VGPR (`v_writelane_b32 vN, sX, K`) and reads it back later (`v_readlane_b32 sX, vN, K`) (`ir.rs:264-268`). That is a cross-lane operation: if a console wave of 64 runs as two host waves of 32, lane K may live in the other wave or be switched off, and the value is lost. So `unspill` turns each such (VGPR, lane) "slot" into a scalar register of its own and rewrites the save and restore into plain `s_mov_b32` copies (`ir.rs:269-277`). Later stages then simply see copies, and a parked descriptor traces back to its load.

Steps:
1. Fast exit when no `v_writelane_b32`/`v_readlane_b32` exists (`ir.rs:314-322`).
2. Classify every instruction: is it a plain save/restore with a constant lane (`parked`, `ir.rs:295-313`)? Collect which SGPR codes the program uses and which VGPRs are used for anything other than parking (`ir.rs:323-372`). `v_movrels_b32` reads do not disqualify a VGPR (it indexes small arrays, never the parking lanes; `ir.rs:351-359`). A VGPR used for anything else is not a parking VGPR (`ir.rs:373-378`).
3. **Pairs** (wave64 only): a 64-bit value (a lane mask or address) parked in two neighbouring lanes, whose every save and restore come together in the same block with nothing in between touching the registers, moves as one `s_mov_b64` so a parked lane mask comes back as a mask (`ir.rs:383-449`, `partner` at `396-434`). Wave32 never pairs: a wave32 mask is one dword (`ir.rs:390-391`; test `a_pair_parked_for_a_wave32_program_stays_two_scalars`).
4. **Webs** (ported from the "VIctory" commit 077f9da by Bruno Magalhaes, `ir.rs:283-285`): when a lane is reused for other scalars elsewhere, pairs can still move together site by site. `site_pairs` (`ir.rs:769-864`) joins saves with their partner saves, restores with partner restores, and each restore with every save that can reach it (a small reaching-definitions pass, `reaching_saves`/`reach_blocks`, `ir.rs:654-709`, gives up past 63 saves of one lane), using union-find (`root_of`, `ir.rs:711-717`). A web is accepted only if it is closed, balanced, each restore pair reads exactly one save pair, and no path reaches a restore without a save (`ir.rs:761-768`, `restores_read_their_pair` `ir.rs:740-759`).
5. **Register codes** for the new scalars (`ir.rs:450-523`): first the 16 trap temporaries (108-123), then user SGPRs the program never names (from the top), then codes 128-254 that only the IR can name (`PARKED`, `ir.rs:35-36`). A material-resolve program parks up to 63 scalars (`ir.rs:458-459`). If the webs cannot all get a pair of codes, no web keeps any (`ir.rs:502-522`); when `LARP_PAIRED_SHADOWS=0` that fallback is disabled and the whole unspill is abandoned instead (`ir.rs:514`). If there are not enough codes at all, the program is left as it is (`ir.rs:471-474`, `517-519`; test `a_pair_too_many_for_the_codes_left_leaves_the_others_moved_one_by_one`).
6. Rewrite: saves/restores become `s_mov_b32`/`s_mov_b64` words (with `s0` standing in for codes 128+ that do not fit the 7-bit field), the other half of a pair becomes `s_nop` (dropped later) (`ir.rs:526-575`). `build` then writes the true codes into the decoded fields (`ir.rs:212-219`).

### 5. SSA renaming (`rename`, `ir.rs:867-932`)
1. RPO order (`reverse_postorder`, `ir.rs:1848-1870`) and per-block liveness as 513-bit sets (256 scalar codes + SCC + 256 VGPRs; `REGS`, `ir.rs:1805-1807`; `liveness`, `ir.rs:2077-2117`).
2. Per block: live-in registers get a new input value (entry block), the predecessor's value (one predecessor), or a phi (several) (`ir.rs:881-900`). Reads take the current value; writes make new ones (`ir.rs:901-910`).
3. Phi arguments are filled from each predecessor's live-out values (`ir.rs:915-924`), then **trivial phis** (all arguments the same value or the phi itself) are removed repeatedly (`remove_trivial_phis`, `ir.rs:2121-2164`).

### 6. Irreducible loops: node splitting (`split_irreducible`, `ir.rs:1952-2023`)
Compilers sometimes rotate a loop so that its peeled first test jumps into the middle of the body: the loop then has two entries. While such an edge exists (`irreducible_edge`, `ir.rs:1887-1909`, using the Cooper-Harvey-Kennedy dominator algorithm `idoms`, `ir.rs:1914-1950`), `multi_entry_loop` (`ir.rs:2028-2075`) finds a loop with several entries; the entry first in RPO stays the header, and everything another entry reaches before the header is **copied**, with the outside predecessors redirected to the copies. The copies run the same instructions, so behaviour is unchanged (`ir.rs:1952-1957`). Copies are capped at `4 * blocks + 64` blocks; past that, or when no multi-entry loop is found, the program is refused: "irreducible control flow is not supported" (`ir.rs:1959`, `1969-1975`).

### 7. Rebuilding after edits
- `rebuilt` (`ir.rs:938-950`): run a caller's edit on phi-less blocks, then relink, split and rename (used by `emit::sites` to substitute ray-query code).
- `inst_of` (`ir.rs:954-976`): the IR instruction of a new machine instruction.
- `thread_edges` (`ir.rs:980-1009`): duplicates a join block per proven (predecessor, join, destination) edge ("jump threading") so each path gets its own copy.

### 8. Stripped forms: leaving out "no lane left" branches
**Why**: a console wave of 64 lanes run as two PC waves of 32 must keep both halves together at group barriers and LDS (shared memory) exchanges. Console code is full of `s_cbranch_execz` ("if no lane is active, jump past this"). If one host half has no active lane and jumps, while the other half waits at a barrier inside the skipped region, the GPU hangs or produces garbage. Removing the branch makes every lane walk the region with EXEC cleared instead (`ir.rs:1011-1016`).

- **`without_early_outs`** (`ir.rs:1030-1035`): leaves out `s_cbranch_execz` to a block that only ends the program (`ends_program`, `ir.rs:1350-1356`), and the far-jump form `s_cbranch_execnz` over a far jump to such a block (`far_jump_to_end`, `ir.rs:1361-1370`; `early_out_continuation`, `ir.rs:1377-1386`; ported from VIctory 077f9da).
- **`without_skips(p, deep)`** (`ir.rs:1411-1707`): additionally leaves out `s_cbranch_execz` that only skips a region rejoining at the target (`if (c) { ... }`), **if** the code after the join cannot tell the difference: no scalar register or SCC that the region changes may reach the join's phis with a different value (`ir.rs:1666-1684`). `deep` looks closer: follows scalar copies and pass-through phis (`copy_through_phis`, `single_source`, `follow`, `ir.rs:1757-1801`), ignores joins nothing reads (a liveness pass with "idle" scalar ops, `ir.rs:1415-1460`), and allows other ways into the join (`ir.rs:1685-1690`). This "leaves out most of the skips of the title's large lighting programs" (`ir.rs:1409-1410`).
- **Stall guard** ("water mosaic" fix, port of Darner's fix for `CS_TransmissionVolumetrics_Tiled`, Issue #24; `ir.rs:1465-1468`): a skip is kept if, with EXEC empty, the skipped region contains a loop that would never end (the GPU watchdog then aborted the tile and left dark 8x8 slabs on the water). `stalls` (`ir.rs:1469-1642`) simulates the region with facts "this mask value is empty" and known SCC values: `decided_cycle` follows branches decided by those facts looking for a cycle; the **cautious half** `any_cycle` treats any cycle as a stall when the region reads a lane (`v_readfirstlane`/`v_readlane`) (`ir.rs:1633-1641`). Both have a 20,000-step budget; `any_cycle` assumes a stall when the budget runs out (`ir.rs:1577`, `1613`, `1623-1625`).
- **Marks** (`gone_on`, `ir.rs:1091-1098`): for programs named in `emit::by_hash::STRIPPED_GONE`, the left-out `s_cbranch_execz` instruction is kept as the last instruction of a block that just goes on (`leave_out`, `ir.rs:1077-1089`). The lowering then asks there "has this wave any lane left?", and a wave with none skips loads/stores behind it and leaves each loop at its next test (`ways`, `ir.rs:1181-1261`). `left` (`ir.rs:1709-1755`) lists these marks with their region. `strip` (`ir.rs:1042-1071`) re-adds branches that turn out `unfit` (`ir.rs:1271-1338`): the region is not entirely dominated by the branch, or a wave with no lane could circle a loop without passing a conditional branch.
- **Translation modes are thread-local** (`ir.rs:1100-1141`): `STALL_GUARD_OFF`, `STILL_WIDE`, `LOOPS_OPEN`, `GONE`, set through `crate::with_translation_setting`, which restores the old value even if translation panics, so a worker thread that catches a panic and moves on does not leak a mode into the next shader (`crates/larp-shader/src/lib.rs:27-46`; tests `worker_unwind`, `ir.rs:2576-2624`). `loops_open` names programs that may drop the cautious half of the stall guard (`emit::by_hash::LOOPS_OPEN`, `ir.rs:1125-1131`).

## File by file
- **`ir.rs`** - everything above: types, `build`, `effects`, `unspill` with pairs and webs, SSA `rename`, liveness, dominators, node splitting, `rebuilt`/`inst_of`/`thread_edges`, stripped forms with stall guard and marks, loop analysis (`loops`, `ways`), thread-local modes, and two unwind tests.
- **`ir/tests.rs`** - small hand-assembled GFX10 programs for the three cases of the tiled cascade shadow programs (VIctory 077f9da): a far early-out is left out by every stripped form and what follows runs for every lane (`tests.rs:61-100`); a far jump that does work is not an early-out (`tests.rs:102-113`); a skip whose scalars pass an inner branch unchanged is left out only with `deep`, also as a mark (`tests.rs:115-175`); a skip before a counted loop that reads a lane is kept by the cautious stall guard unless the program is named for both marks and open loops, or the guard is off (`tests.rs:177-210`); parked pairs move as `s_mov_b64` even when the lanes are reused (`tests.rs:238-274`), never in wave32 (`tests.rs:276-290`), not when another save/restore shares a lane (`tests.rs:292-322`); the code budget edge cases at 236/237/239 fillers (`tests.rs:348-371`) and "webs that do not all get a pair keep none" (`tests.rs:407-436`).
- **`tests/scalar_scc.rs`** - integration test of the whole pipeline (IR, structure, resource tracking, I/O, emit, and DXIL validation when a validator DLL is available) on tiny compute programs that read SCC after `s_add_i32`, `s_sub_i32` and `s_addk_i32` (`scalar_scc.rs:35-123`), plus a check of the signed-overflow formula the emitter uses against Rust's checked arithmetic (`scalar_scc.rs:125-161`).

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `Reg`, `Value`, `PARKED` | `ir.rs:21-40` | Register dword, SSA value, first IR-only scalar code |
| `Program`, `Block`, `Exit`, `Phi`, `Inst` | `ir.rs:42-157` | The IR |
| `build` | `ir.rs:162-260` | Code -> SSA program |
| `unspill` | `ir.rs:286-576` | Parked scalars -> scalar moves |
| `site_pairs`, `reaching_saves` | `ir.rs:677-864` | Webs of lane pairs |
| `rename`, `liveness`, `remove_trivial_phis` | `ir.rs:867-932`, `2077-2164` | SSA construction |
| `rebuilt`, `inst_of`, `thread_edges` | `ir.rs:938-1009` | Rebuild after edits |
| `without_early_outs` | `ir.rs:1030-1035` | Form without early-outs |
| `without_skips` | `ir.rs:1411-1707` | Form without skips (and stall guard) |
| `left`, `Left` | `ir.rs:1709-1755` | Left-out branches kept as marks |
| `ways`, `Way` | `ir.rs:1181-1261` | Way out of loops for a wave with no lane |
| `gone_on`, `with_gone`, `loops_open`, `with_loops_open`, `without_stall_guard`, `note_still_wide` | `ir.rs:1091-1141` | Thread-local translation modes |
| `split_irreducible`, `multi_entry_loop`, `irreducible_edge`, `idoms` | `ir.rs:1884-2075` | Node splitting and dominators |
| `effects`, `writes_scc`, `add_regs`, `operand_reads` | `ir.rs:2189-2571` | Register effects of each instruction |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `LARP_PAIRED_SHADOWS` | on (anything but `0`/`false`/`off`) | Off: when the unspill webs do not all get register pairs, give up unspilling entirely instead of retrying without webs | `crates/larp-shader/src/lib.rs:193-199`, used `ir.rs:514` |
| Unspill reaching-save limit | 63 saves per lane | Above it, webs are not formed for that lane | `ir.rs:686` |
| Node-splitting cap | `4 * blocks + 64` blocks | Above it: "irreducible control flow" | `ir.rs:1959` |
| Stall-guard budget | 20,000 steps | Search budget per skipped region | `ir.rs:1577`, `1613` |
| Per-program lists `STRIPPED_GONE`, `LOOPS_OPEN` | by program hash | Enable marks / open loops | `emit::by_hash` (read through `with_gone`, `with_loops_open`, `crates/larp-shader/src/emit/mod.rs:1097-1100`) |

## Log messages
No direct logging. Its errors surface in `shader: does not translate, its pipelines' draws are dropped` (`crates/larp-gpu/src/pipeline.rs:392-397`):
| Text | Meaning |
|---|---|
| `GFX10 code at 0x..: unknown opcode is not supported` | Opcode missing from the tables |
| `GFX10 code at 0x..: <instruction name> is not supported` | An instruction `effects` refuses (calls, `s_movrel*`, traps...) |
| `GFX10 code at 0x0: a branch to the program entry is not supported` | Loop back to the first instruction |
| `GFX10 code at 0x..: irreducible control flow is not supported` | Multi-entry loop that node splitting could not fix within its cap |
| `GFX10 code at 0x..: jump into a block` / `falls off the code` / `register range out of bounds` / `relative VGPR base outside the program's VGPRs` | Malformed or misdecoded code |

## Performance
- **CPU only, at shader first use.** Build is roughly linear; liveness is iterative over 513-bit sets (`ir.rs:2096-2115`); dominators iterative. Fine.
- **Retries multiply the cost**: each stripped form clones all blocks (`ir.rs:1047`), relinks, splits and renames again, and the emitter then re-runs structure, resource tracking and I/O on it ([[larp-shader - emit (mod)]]). Programs that need forms pay several times.
- `unspill` and `without_skips` use `Vec::contains` and repeated scans in loops (`ir.rs:545`, `729`, `1579-1605`); with tens of parked scalars this is small. `without_skips` builds `HashSet`/`BTreeMap` states and can explore up to 20,000 states per candidate branch (`ir.rs:1469-1642`): for a large lighting program with many skips this is the most expensive part of this file.
- Memory: a few `Vec`s per block; a 1,000-block program uses well under a few MB. No GPU memory, no locks (state is thread-local).
- On the owner's 6-core CPU this matters only as part of the hitch when a never-seen shader is translated (a disk-cache miss); see [[larp-gpu - shader cache (translated shader disk cache)]].

## Risks, bugs and oddities
1. **`LARP_PAIRED_SHADOWS=0` does more than its name says.** It does not turn off pairing; it turns off the fallback, and then a program whose webs do not fit loses *all* unspilling (`ir.rs:507-522`). A program with parked scalars then keeps cross-lane `v_writelane`/`v_readlane` that the comment says cannot work across two host waves (`ir.rs:274-277`). Confidence: high on the behaviour; whether it hurts depends on the program.
2. **`s_swappc_b64` passes `effects` as an ordinary scalar move** (not in the refused list, `ir.rs:2235-2240`) while the decoder treats it as fall-through. See [[larp-shader - gfx10]] risk 1. Confidence: medium.
3. **The stall guard is heuristic.** `any_cycle` treats running out of its 20,000-step budget as "stalls" (`ir.rs:1623-1625`), so a huge region keeps its skip (safe, but that program then cannot be widened for two-wave runs and may fail to translate on 32-lane hosts). `decided_cycle` treats budget exhaustion as "no stall" (`ir.rs:1586-1588`): in a very large region a real infinite loop with EXEC empty could be missed, bringing back the water mosaic. Confidence: medium.
4. **Dead code** in `unspill`: the `let _ = i;` loop (`ir.rs:373-378`). Cosmetic.
5. `debug_assert`s guard unset values (`ir.rs:904`, `922`); in release builds a bug there would silently produce `Value(u32::MAX)` reads. Confidence: low.
6. The three thread-local modes are set around a translation and must be restored; that is handled by `with_translation_setting` and tested (`ir.rs:2586-2623`). Good.

## How it could be improved
1. **Rename or split `LARP_PAIRED_SHADOWS`** so "off" means "no webs" and never "no unspill at all", or log when the unspill is abandoned. Prevents an obscure switch from turning a working shader into a broken one. **[stability]** Impact: low-medium. Effort: small.
2. **Memoise the stripped forms and their analyses per program.** The emitter's retries rebuild `without_skips` and re-run structure/resource/I/O; caching the results by (program, form) within one translation cuts first-use translation time for the big lighting programs. **[stutter]** Impact: medium (fewer long hitches when new areas load). Effort: medium.
3. **Log the reason a skip was kept** (stall guard, scalar visible after join, region entered elsewhere) under a diagnostics switch. These decide whether a program can be widened for 32-lane hosts like the RTX 2070; knowing which rule blocks a slow or failing shader makes it fixable. **[stability] [maintainability]** Impact: medium. Effort: small.
4. **Use bitsets for the `Vec::contains` sets** in `unspill`/`site_webs` (`ir.rs:524`, `545`, `729`) and reuse allocations across retries. **[stutter]** Impact: low. Effort: small.
5. **Refuse `s_swappc_b64`** explicitly (one line in `effects`). **[stability]** Impact: low. Effort: small.

## Related
- [[larp-shader - crate overview]]
- [[larp-shader - gfx10]]
- [[larp-shader - native]] (`spill::build`)
- [[larp-shader - structure]]
- [[larp-shader - resource]]
- [[larp-shader - io]]
- [[larp-shader - emit (mod)]]
- [[larp-shader - lower 02 (lane, wave and LDS analysis)]]
