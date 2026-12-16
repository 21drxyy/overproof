---
crate: larp-shader
files:
  - crates/larp-shader/src/emit/sites.rs (3109 lines)
lines: 3109
tags: [audit, audit/larp-shader, topic/ray-tracing, topic/shader-translation]
aliases: [RT-HOST, ray query sites, host ray queries, BVH walk substitution, inline ray tracing replacement, SLOT_RTAS, SLOT_RT_COUNTS, USER_RTAS, candidate body, Proceed loop, structure walk]
---
# Ray-query sites: swapping the console's hand-written BVH walks for real ray queries

**In one paragraph:** The game's ray-tracing compute shaders (shadows, GI probes, screen probes, laser shadows) were compiled for the console GPU. On the console, "trace a ray" is not one instruction: the console compiler *inlines a loop* that walks the console's own acceleration-structure format (a BVH, the tree of boxes and triangles the GPU searches to find what a ray hits) node by node using the `image_bvh*_intersect_ray` instruction. A PC GPU cannot run that loop against a PC acceleration structure. This file recognises those loops ("walks") in a fixed list of known programs (by hash, listed in [[larp-shader - ray query site table (sites table.rs)]]), proves with a long series of checks that cutting the loop out is safe, and replaces it with a few *synthetic* instructions that the lowering later turns into a DXR 1.1 `RayQuery` (hardware ray tracing on the RTX 2070's RT cores) against a host structure that `larp-gpu` builds. If any check fails, the program is translated as before, with its walk. Each outcome writes one `RT-HOST` log line.

## At a glance
| | |
|---|---|
| Job | Find, verify and replace inlined console BVH walks with host ray queries |
| Runs on | Shader translation threads, once per shader program (result is cached with the translation) |
| Hot path? | No at runtime (translation time only). But it decides whether the GPU runs a hardware ray query or a slow emulated walk every frame, so its *outcome* is very hot |
| Depends on | [[larp-shader - ray query site table (sites table.rs)]], `crate::structure` (structuriser, lane conditions `Bools`), `crate::resource::track`, `crate::ir`, `crate::gfx10` |
| Used by | `crates/larp-shader/src/emit/mod.rs:643` (`translate_for_host`), [[larp-shader - ray queries and triangle intersection (rayquery.rs, intersect.rs)]] (lowers the synthetic instructions), `larp-gpu` `rt.rs` / `draw.rs` / `pipeline/host.rs` (binds structures and reads counters) |

## How it works

### 1. Where it is called
`translate_for_host` (`crates/larp-shader/src/emit/mod.rs:632-650`) first applies the PostFX strips ([[larp-shader - PostFX effect strips (postfx.rs)]]), builds the IR program, then calls `sites::substituted` (`sites.rs:3057`). If that returns a substituted program and it translates, that is used; if translation of the substituted form fails, a `RT-HOST ... translated with its walks: <error>` line is logged and the original program is translated (`mod.rs:646-649`).

### 2. What a "site" is (`sites.rs:10-31`, struct `Site` at `sites.rs:213-239`)
Byte offsets into the console code, all written by hand into the table:
- **E** (`entry`): the block where the walk loop is entered from outside; **X** (`exit`): the block the walk leaves to; **W**: every block reachable from E without passing X (computed in `check_site`, `sites.rs:1351-1370`).
- `test` / `bottom`: the node-test instruction(s). 64-bit form: one `image_bvh64_intersect_ray`; 32-bit form: top-level `image_bvh_intersect_ray` plus a bottom-level one (`sites.rs:1395-1398`).
- `ray`: 7 VGPRs: t max, origin xyz, direction xyz (`sites.rs:222`).
- `view`: the `s_load_dwordx4` that loads the structure descriptor; `roots`: loads of the root pointer (header +48) outside W, later replaced by the constant 1 ("non-empty root"; the host query decides emptiness) (`sites.rs:17-20`, `2872-2882`).
- `flags` (D3D12 ray flags, constants at `sites.rs:74-78`), `mask` (instance mask), `tmin` (`Tmin::Const` or `Tmin::Reg` read by the walk's triangle test, `sites.rs:205-210`).
- `outputs`: registers read after X with a `Meaning` (`sites.rs:83-112`): `Hit` (committed node pointer; query gives 1 on hit, 0 on miss), `Instance`, `Zero` (iteration counter / cap flag; query has no cap so 0), `CommittedTOrEntry`, `T`, `HitKind` (0xFE front / 0xFF back), `BaryI`, `BaryJ`.
- `loads`: loads after X of fields of the committed instance/triangle, with a `Field` (`sites.rs:129-146`): `InstanceId` (+48 bits 0-23), `Contribution` (+52, hit-group contribution), `Base` (+56/+60, only a base for further loads, becomes 0), `InstanceIndex` (+112), `Geometry` (triangle +48, GeometryIndex<<8), `Primitive` (+52/+56).
- `body` (`Body`, `sites.rs:178-192`): title code the walk runs for each **non-opaque candidate** (like an any-hit shader inlined): first instruction `c`, takeover instruction `j`, a `decision` VGPR, `commit` (`Eq`/`Ne` a value), candidate registers and field loads.
- `pair`: two sites whose committed fields are read by one block after both (`sites.rs:236-238`).

### 3. Checking (`plan` → `check_all`, `sites.rs:733-865`)
Only programs whose hash is in the table are considered (`plan`, `sites.rs:733-736`). Checks in order; the first failure becomes the log reason:
1. **wave64 refused** (`sites.rs:770-772`): sites are read for wave32 only.
2. Structurisation and resource tracking of the unmodified program (`sites.rs:776-779`).
3. Per site `check_site` (`sites.rs:1348-1453`): single block at E and X; X reached; E reached from program entry; one entry and one exit; exactly the listed node tests with the listed form; the node test's address registers equal the listed ray (`sites.rs:1417`); t min register not written in W and read by the listed test; **no store, atomic, export or `s_sendmsg` in W**, LDS only plain reads/writes/swizzles plus the `ds_wrxchg_rtn_b32` stack pop (`sites.rs:1431-1451`).
4. `meanings_check` (`sites.rs:973-1009`): a site without a body may only list `Hit`, `Zero`, `CommittedTOrEntry` and no field loads; no register listed twice; decision register not an output; exactly one candidate triangle pointer.
5. Pair consistency (`sites.rs:787-791`).
6. `check_body` (`sites.rs:1027-1100`): C and J inside W, not in E's block, body entered only at C and left only to J, no loops back to C; no node test, no LDS access, **no scalar load** (on the host lanes in a body need not share a candidate), no cross-lane op (`across_lanes`, `sites.rs:1105-1122`: DPP, readlane, permlane, mbcnt, bcnt, wqm, implicit-derivative samples), no write to an output; must write the decision register; `commit_check` (`sites.rs:1130-1210`) proves J is a `v_cndmask_b32` selecting the candidate pointer by an `eq`/`ne` compare of the decision register against a constant, and that this matches the table's `Commit`.
7. `vcc_keeper` (`sites.rs:1250-1273`): the new loop's test writes VCC; if the walk itself never writes VCC, an SGPR the walk defines and the body leaves alone is chosen to save/restore VCC around the loop.
8. Spare VGPRs: 16 per site (`SPARES`, `sites.rs:325`) placed above every VGPR the program names; fail "no spare VGPR for the queries" if > 256 (`sites.rs:802-804`). Note `spare` advances by 16 for every site, body or not (`sites.rs:820`).
9. Walks must not overlap (`sites.rs:823-829`); EXEC at X must equal EXEC at E (`exec_kept`, a must-analysis over copies/AND/OR/saveexec, `sites.rs:1460-1533`); at most 4 distinct structure views (`sites.rs:852-854`).
10. **Lane-condition checks** (`lane_checks`, `sites.rs:869-963`) using a per-lane liveness analysis (`Lanes`, `sites.rs:1584-1967`; `lane_live_in`, `sites.rs:2021-2126`): code outside walks must not run under a condition a walk computes; nothing a walk defines may be read after X unless listed; nothing a walk defines may be read in the body unless it is a candidate register; pointer outputs may be read only by the committed-status test (`status_test`, `sites.rs:1539-1555`: `== 0` or `& 4`).
11. **Structure-memory check** (`memory_check`, `sites.rs:2487-2635`): the node test really takes its nodes from the listed view; every memory access in kept code whose address derives from a view, node pointer or loaded base is a listed load of the right kind; each listed load takes its address from its own site; `pointer_uses` (`sites.rs:2641-2767`) proves pointer values only feed the status test, address arithmetic or select conditions; `unknown_bits` (`sites.rs:2776-2857`) proves the bits the query cannot give (instance mask/flags in bits 24-31, the geometry opaque bit 0) are always masked off by an AND / right shift / bit-field extract.
If the boolean table overflows at any point, the result is "lane conditions too large" (`TOO_LARGE`, `sites.rs:1559`, checked at `860-862`, `2078-2080`, `2575-2577`, etc.).

### 4. Replacing (`apply` → `edit`, `sites.rs:2860-2888`)
- **Site without a body**: E's instructions become one synthetic `Query`, E jumps to X; root loads become `mov 1` (`sites.rs:2877-2883`).
- **Site with a body** (`body_loop`, `sites.rs:2957-3018`): E becomes `Trace` (+ VCC save), jumping to a new loop head P: `Proceed` then `v_cmp_ne_u32 vcc, 0, flag` and `s_cbranch_vccz` (encoded by hand, `sites.rs:3004-3005`); not done → P' (`Candidate`: writes candidate regs and fields) → C (the original body, split from its block if needed) → J replaced by `Commit` → back to P; done → X' (`Committed` + VCC restore) → X. Listed field loads become copies from field registers (`replace_load`, `sites.rs:2906-2940`). An `Init` at program start zeroes the 16 spares (`init`, `sites.rs:2891-2895`).
- Synthetic instructions are a 6-word `v_nop` (0x7E000000) followed by the mark 0x52544851 and kind/site/spare/fields (`Synthetic::machine`, `sites.rs:596-604`; decode `Synthetic::of`, `sites.rs:587-594`).
- Unreached blocks are dropped (`drop_unreachable`, `sites.rs:3021-3053`) and the program is rebuilt into SSA (`crate::ir::rebuilt`).
- Final guard `loops_kept` (`sites.rs:3087-3103`): every per-lane resource loop ("waterfall" loop, used for non-uniform descriptor indexing) that was proven single-pass before must still be proven after substitution; otherwise fall back.

### 5. Host binding and counters
- `SLOT_RTAS = 248`, `RTAS_VIEWS = 4` (`sites.rs:310-316`): root SRVs t248-t251 in the root CBV space hold the host top-level structures; which one is chosen by `view_slot` (`sites.rs:393-404`). User-data kind `USER_RTAS = 0x105` (+k) names the console table slot (`sites.rs:342`), read in `larp-gpu` `draw.rs:5149` and `pipeline/host.rs:718`.
- Diagnostics builds only (`counted()`, `sites.rs:69-71`): root UAV `u252` (`SLOT_RT_COUNTS`) holds 4 counters per site (lanes traced, candidates, commits, hits; `RT_COUNTS = 4*64` dwords → room for 64 sites) plus hit samples for the first 16 sites, 16 records of 16 dwords each (`sites.rs:321-340`). Read by `larp-gpu/src/rt.rs:7317-7329`.
- `feed` (`sites.rs:432-527`) feeds every table field into the per-program cache key (`by_hash::Feed`) so a table edit invalidates exactly the affected cached translations.

## File by file
- **`sites.rs`**: everything above: site description types, the table include (`include!("sites/table.rs")`, `sites.rs:304`), public lookups used by `larp-gpu`, the verifier (`check_*`, `Lanes`, `memory_check`), the rewriter (`edit`, `body_loop`, `replace_load`), the cache-key feed and the `RT-HOST` logger. No tests in this file.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `Site`, `Body`, `Meaning`, `Field`, `Commit`, `Tmin` | `sites.rs:83-239` | Shape of a table entry |
| `Kind`, `Synthetic` | `sites.rs:531-682` | The 7 synthetic instructions (Query, Init, Trace, Proceed, Candidate, Commit, Committed) and their register effects |
| `substituted` | `sites.rs:3057` | Entry point: plan, apply, log |
| `plan` / `check_all` | `sites.rs:733`, `769` | All checks; returns a `Plan` or the reason |
| `check_site` | `sites.rs:1348` | Checks 1-3 (shape, node tests, side effects) |
| `check_body`, `commit_check` | `sites.rs:1027`, `1130` | Candidate body checks |
| `exec_kept` | `sites.rs:1460` | EXEC at X equals EXEC at E |
| `Lanes`, `lane_live_in`, `backward` | `sites.rs:1584`, `2021`, `2130` | Per-lane liveness with lane conditions |
| `memory_check`, `pointer_uses`, `unknown_bits` | `sites.rs:2487`, `2641`, `2776` | Structure memory and pointer-use proofs |
| `body_loop` | `sites.rs:2957` | Builds the Proceed loop |
| `loops_kept` | `sites.rs:3087` | Final waterfall-loop guard |
| `counter_site`, `view_slot`, `listed`, `has_bodies`, `program_hash` | `sites.rs:347-404` | Lookups for larp-gpu |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| cargo feature `diagnostics` | off in release | Turns on per-site counters and hit samples in `u252` | `sites.rs:69-71` |
| `SLOT_RTAS` / `RTAS_VIEWS` | 248 / 4 | Root SRV slots for host structures | `sites.rs:310-316` |
| `SLOT_RT_COUNTS` / `RT_COUNTS` | 252 / 256 dwords | Counter UAV (64 sites max) | `sites.rs:321-323` |
| `SPARES` | 16 VGPRs per site | Scratch registers for the Proceed loop | `sites.rs:325` |
| `SAMPLE_SITES`, `SAMPLES_KEPT`, `SAMPLE_DWORDS` | 16, 16, 16 | Hit sample buffer layout | `sites.rs:334-340` |
| `USER_RTAS` | 0x105 | Root user-data kind naming the structure slot | `sites.rs:342` |
No environment variables are read here; there is no switch to turn the substitution off.

## Log messages
All via `note` (`sites.rs:3106-3108`, `println!`, so they land in launcher.log), format `RT-HOST <16-hex-digit hash>: <text>`:
- `RT-HOST <hash>: N sites as host ray queries, in place of the walks` — success. With `(with candidate bodies; counted)` in diagnostics builds (`sites.rs:721-727`).
- `RT-HOST <hash>: translated with its walks: <reason>` — a check failed; the reason is one of the strings in the checks, e.g. `a wave64 program (the sites are read for wave32)`, `site 2 (E 0x1418): node tests: not exactly the listed ones...`, `lane conditions too large`, `structure memory: ...`. This means **that shader runs the slow emulated walk**.
- `RT-HOST <hash>: translated with its walks: a per-lane resource loop proven on the program is not proven with the queries` (`sites.rs:3067`).
- `RT-HOST <hash>: translated with its walks: the substitution: <e>` (`sites.rs:3075`) and, from `mod.rs:646`, `... translated with its walks: <translation error>`.

## Performance
- Translation-time cost: the lane analysis is fixed-point iteration over boolean formulas for every block; with 8 sites in one program (`0x3592…`, `0xb58e…`) it repeats `Kept::derive` per listed load (`sites.rs:2603-2632`), so it can be the slowest step of translating those shaders (**unsure** of absolute time; it is zoned as `shader: ray-query sites` in Tracy, `sites.rs:3058`). This happens on shader threads and can show up as a hitch the first time a probe shader is seen if the translation is not cached.
- Runtime: success means the RTX 2070's RT cores do the traversal. Failure means a console-format walk executed as ordinary shader code, which is far slower. Sites with a candidate body use a per-lane `Proceed` loop (non-opaque candidates go back to shader code for every candidate triangle); most probe-gather sites are `FORCE_NON_OPAQUE` (see the table note), so every triangle the ray touches runs the body. That is the most expensive RT pattern on Turing.
- Each body site reserves 16 extra VGPRs above the program's highest (`sites.rs:775`, `820`). In DXIL these are virtual, so the real register cost is decided by the NVIDIA compiler (**unsure**).
- `site(n)` / `counter_site` walk the whole table on each call (`sites.rs:347-389`); it is 31 sites, negligible.

## Risks, bugs and oddities
- **Hash-locked**: any game patch that changes one of these shaders silently drops back to walks (the log line is the only signal). High confidence (`sites.rs:733-736`).
- `RT_COUNTS = 4*64` assumes at most 64 sites; nothing checks the table size against it (`sites.rs:323`); today there are 31. Low risk (diagnostics only).
- `spare` advances for sites without a body too (`sites.rs:820`), wasting the 256-VGPR headroom in mixed programs; can cause a needless "no spare VGPR" refusal. Low.
- `check_all` refuses wave64 programs outright (`sites.rs:770`). On NVIDIA the host wave is 32 so this is fine for the owner; on AMD hosts with wave64 forms it would always fall back. Medium for AMD, none for the RTX 2070.
- `replace_load` only handles inline constants 0..64 and `s_mov_b32` destinations below 106 (`sites.rs:2913-2932`); a table entry outside that fails at apply time with a generic message. Low.
- The `TOO_LARGE` fallback depends on the size of the boolean table in `crate::structure`; very large probe shaders could hit it and silently lose hardware RT. Medium, check logs.

## How it could be improved
1. **[low-end] [visual]** Log a one-line summary at startup of how many listed programs were substituted vs fell back, so a failed substitution (very expensive on GPU) is obvious. Impact high (diagnosis), effort small.
2. **[low-end]** For body sites whose body only decides by material-record flags, precompute an opaque/non-opaque bit per geometry in the host BLAS (D3D12_RAYTRACING_GEOMETRY_FLAG_OPAQUE) and drop `FORCE_NON_OPAQUE`, so most candidates commit in hardware without the Proceed loop. Impact high on RT cost, effort large (needs proof the body commits unconditionally for those materials).
3. **[low-end]** Check that a site without a body has `FORCE_OPAQUE` (or opaque-only geometry): its lowering runs `while Proceed(q) {}` with no commit, so a non-opaque candidate would be dropped silently. Today every body-less site in the table is `FORCE_OPAQUE`; the check would protect future entries. (`RAY_FLAG_SKIP_PROCEDURAL_PRIMITIVES` is already added by the lowering, `rayquery.rs:39`, `140`.) Impact low, effort small.
4. **[stutter]** Cache `plan` results by hash across forms/retries (it is rerun for every translation form) and move the heavy lane analysis behind the persistent shader cache. Impact medium on first-run hitches, effort medium.
5. **[maintainability]** Assert at compile time that `sites_listed() <= RT_COUNTS/4` and only advance `spare` for body sites. Impact low, effort small.
6. **[low-end]** Offer an env switch to cap probe-gather ray counts or lower `t max` for the far-structure sites (sites 2/3/6/8 of the probe gathers) on low-end GPUs. Impact medium-high, effort medium; changes lighting.

## Related
- [[larp-shader - ray query site table (sites table.rs)]]
- [[larp-shader - ray queries and triangle intersection (rayquery.rs, intersect.rs)]]
- [[larp-shader - PostFX effect strips (postfx.rs)]]
- [[larp-gpu - rt]]
