---
crate: larp-shader
files:
  - crates/larp-shader/src/emit/sites/table.rs (1610 lines)
lines: 1610
tags: [audit, audit/larp-shader, topic/ray-tracing, topic/shader-hashes]
aliases: [RT site table, IrradianceCache_ShadowTrace_WithFar, CS_RaytraceShadows_Mixed, LaserLightShadowRaytracing, CS_GatherAlphaVBuffer_WithFar, CS_Primary_GatherVBuffer_WithFar, CS_ScreenProbes_TraceRays_RayBinning_BVH_Mixed_ShaderBinning_WithFar, probe gather, ray traced shadows]
---
# Ray-query site table: which game ray-tracing shaders get hardware ray queries

**In one paragraph:** A data-only list (no logic) of the 7 game compute shaders, identified by 64-bit hash, whose inlined console BVH walks are replaced by host ray queries, with 31 sites in total. Every number in it (byte offsets, register numbers, flags, masks) was read by hand from each shader's console code, and the comments explain in words what each shader does. The code that reads and checks it is [[larp-shader - ray query sites (sites.rs)]]. The table is not part of the translator's global identity: each program's cache key takes only its own entry (`table.rs:1-3`, via `sites::feed`).

## At a glance
| | |
|---|---|
| Job | Per-shader description of each ray-query site (E, X, node tests, ray registers, view, roots, flags, mask, t min, outputs, field loads, candidate body, pair) |
| Runs on | Compile-time constant, `include!`d at `sites.rs:304` |
| Hot path? | No (data) |
| Depends on | Types in `sites.rs` |
| Used by | [[larp-shader - ray query sites (sites.rs)]] |

## How it works
Each `Entry { hash, sites }` lists sites in program order. A site's ordinal (place over all entries) decides its counter slot and sample slot in diagnostics builds.

### The programs (what the game uses ray tracing for)
| Hash | Shader name (from comment) | Sites | What it traces | Flags | Lines |
|---|---|---|---|---|---|
| `0xf607780aa8e502d0` | IrradianceCache_ShadowTrace_WithFar | 2, no bodies | Shadow ray per GI probe toward the light: near structure, then far structure if missed | `FORCE_OPAQUE \| ACCEPT_FIRST_HIT_AND_END_SEARCH`, far also `CULL_FRONT_FACING`; mask 0x40; t min 0 | `table.rs:5-62` |
| `0x0873f80dd84a3c5c` | CS_RaytraceShadows_Mixed | 3, no bodies | Ray-traced shadows per pixel, origin pushed along the normal; t min = h/100 in v7 | `FORCE_OPAQUE \| ACCEPT_FIRST_HIT`, sites 2-3 also `CULL_BACK_FACING`; masks 0x80/0x40 | `table.rs:63-149` |
| `0x32ed072b9f845048` | LaserLightShadowRaytracing | 1, no body, 32-bit node tests (top + bottom) | Closest hit along a laser light; output t + 0.04 | `FORCE_OPAQUE \| CULL_BACK_FACING`; mask 0xd5 | `table.rs:150-188` |
| `0x36f04a4ed0ad1d9b` | CS_GatherAlphaVBuffer_WithFar | 4, all with bodies; sites 2+3 a pair | GI grid cells, 16 directions, t max 10000 if negative; near/far with a sphere split, then straight up | Sites 1-3 `FORCE_NON_OPAQUE`, mask 0x48; site 4 `CULL_BACK_FACING`, mask 0x58 | `table.rs:189-412` |
| `0x3592426e3e9142d8` | CS_Primary_GatherVBuffer_WithFar | 8, all with bodies; pairs 4+6, 5+8 | Probe gather: a wave is a probe, a lane a ray; near (+0x80), far (+0x40), third (+0xc0) structures in two phases | All `FORCE_NON_OPAQUE`, no culling; masks 0x58, site 7 0xff with `Commit::Ne(0xfe)` | `table.rs:413-878` |
| `0xb58eb3ca6ee46427` | (probe gather, built like 3592) | 8, same layout as 3592 | Same as above with other offsets/registers | Same | `table.rs:879-1332` |
| `0xf22a76fcb967ee59` | CS_ScreenProbes_TraceRays_RayBinning_BVH_Mixed_ShaderBinning_WithFar | 5, all with bodies; pair 2+3 | Screen-probe rays (Lumen-like screen-space GI) with a sphere split, then the third structure for misses and for site-2 hits | Sites 1-3 `CULL_BACK_FACING` (real opacity from instance flags + triangle bit), mask 0xda; sites 4-5 `FORCE_NON_OPAQUE`, mask 0xff, `Commit::Ne(0xfe)` | `table.rs:1333-1609` |

### Patterns worth knowing
- **Shadow programs** (`f607`, `0873`) are the cheap case: opaque, first-hit-ends-search, no candidate body. They become a single `Query` each.
- **Probe gather / screen probe programs** run a candidate body per non-opaque candidate. The body reads a title "material record" at instance contribution + geometry index and decides by flag bits and face whether to commit; it also keeps the nearest t of some rejected classes for the code after X (comments at `table.rs:195-204`, `423-430`, `1338-1348`).
- The "third view" sites (3592 site 7, b58e site 7, f22a sites 4-5) keep the nearest **front** face's t and commit a **back** face; the body XORs the instance's counter-clockwise bit into the kind; that register is listed as `Meaning::Zero` because the host's front face already includes the winding (`table.rs:787-826`, `1529-1570`).
- `Zero` outputs are iteration counters or "iteration cap reached" flags; the host query has no cap, so they read 0 (`table.rs:168-170`, `216-218`).
- Pairs (`pair: Some(n)`) are near/far follow-ups whose committed fields are read after both; the first site of the pair lists the shared field loads.

## File by file
- **`sites/table.rs`**: the `&[Entry]` literal with 7 entries and 31 `Site`s, each with a paragraph comment describing the console code (view table offset, root load, loop entry/back edge, node test, mask derivation, cull multiplier, opacity bits, t range checks, body range, committed and candidate registers, loads). No code, no tests.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `Entry` | `sites.rs:299-302` | `{ hash, sites }` |
| `Site` | `sites.rs:213-239` | One site (see the sites note) |
| `FORCE_OPAQUE`, `FORCE_NON_OPAQUE`, `ACCEPT_FIRST_HIT_AND_END_SEARCH`, `CULL_BACK_FACING_TRIANGLES`, `CULL_FRONT_FACING_TRIANGLES` | `sites.rs:74-78` | D3D12 ray flags used in entries |

## Settings and environment variables
None. Everything is compile-time data.

## Log messages
None directly; see `RT-HOST` lines in [[larp-shader - ray query sites (sites.rs)]].

## Performance
- 25 of 31 sites have candidate bodies, and 21 of those force every triangle non-opaque (`FORCE_NON_OPAQUE`): every triangle candidate the RT core finds returns control to shader code. On an RTX 2070 (first-generation RT cores, 36 SMs) this is the most expensive kind of ray query. The probe programs (`3592`, `b58e`) trace up to 8 walks per lane in two phases; these are prime suspects for the GI cost and the "grainy lighting" the owner sees (**unsure**; needs GPU timing per dispatch).
- The shadow programs use first-hit and opaque, already the fastest form.

## Risks, bugs and oddities
- **Game-version lock** (high): every offset is for one build of the game. A patch that recompiles these shaders changes the hash and the entry silently stops applying; the shader then runs the emulated walk.
- `b58e` is described only as "a probe gather ... built as 3592 is" (`table.rs:879-888`): the shader's name is not recorded. Low.
- Comments mention blocks "nothing reaches" next to loop heads (`table.rs:679`, `829`, `894`); `check_site` tolerates them (`sites.rs:1371-1372`). Low.
- Hand-transcribed register numbers: a typo makes the check fail (safe fallback), never silently wrong, because `sites.rs` verifies every value against the code. Low risk, high safety.

## How it could be improved
1. **[low-end]** Per-site switch to drop optional phases on low-end GPUs (e.g. the second phase sites 3/4/6 of the probe gathers, or site 4 of `36f0` "straight up") by forcing their query to a miss. Large GPU saving; visual change; effort medium.
2. **[low-end]** Material-flag pre-pass: if the record flags that make the body reject are known per geometry, build those geometries opaque in the host BLAS and change `FORCE_NON_OPAQUE` to none. High impact, large effort.
3. **[maintainability]** Record the shader name for `b58e`, and a game build/version tag per entry so logs can say "table is for build X". Low impact, small effort.
4. **[maintainability]** A tool that regenerates entries from a disassembly to survive game patches. Medium impact, large effort.

## Related
- [[larp-shader - ray query sites (sites.rs)]]
- [[larp-shader - ray queries and triangle intersection (rayquery.rs, intersect.rs)]]
- [[larp-gpu - rt]]
