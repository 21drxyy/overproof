---
crate: larp-shader
files:
  - crates/larp-shader/src/emit/meshexact.rs (355 lines)
  - crates/larp-shader/src/emit/meshcounts.rs (314 lines)
lines: 669
tags: [audit, audit/larp-shader, topic/mesh-shaders, topic/geometry]
aliases: [LARP_MESH_EXACT, mesh exact counts, setMeshOutputCounts, mesh output counts, s_sendmsg alloc request, mesh report, meshreport, shape_mismatch, cut_vertices, cut_primitives, over_max]
---
# Mesh shaders: telling the GPU the real number of vertices and triangles

**In one paragraph:** The game draws most geometry with **mesh shaders** (each thread group outputs a small batch of vertices and triangles). On the console, thread 0 sends the real counts in one hardware message (`s_sendmsg` "allocation request", `m0 = vertices | primitives << 12`). D3D12 needs one `SetMeshOutputCounts(v, p)` call that all threads make before any output is written. The simple translation always declares the shader's **maximum** counts, which makes the GPU process (and rasterise culled placeholder) unused vertex and primitive slots. With `LARP_MESH_EXACT` (on by default) the translation finds where the two count values are computed and calls `SetMeshOutputCounts` with the program's own counts, clamped to the maxima, and culls primitives that name vertices past the count. `report` and `verify` modes measure and check this on the GPU.

## At a glance
| | |
|---|---|
| Job | Use real mesh output counts instead of declared maxima |
| Runs on | Translation threads (plan and lowering); report atomics on GPU in report/verify modes |
| Hot path? | Generated code runs per mesh group every frame; less output = less GPU work |
| Depends on | `crate::ir` (dominators), [[larp-shader - lower]] (`Lower` fields `mesh_plan`, `mesh_mode`, export code), [[larp-shader - shader module builder (shader.rs)]] (`mesh_report_slot`, `mesh_report_cell`) |
| Used by | Mesh-program lowering in `lower.rs`; `larp-gpu` `meshreport` reads the report buffer |

## How it works

### Finding the counts (`meshexact::plan`, `meshexact.rs:120-218`)
1. Exactly one `s_sendmsg` whose low 4 bits are the allocation-request id (`meshexact.rs:121-133`), else `requests`.
2. Its `m0` must come (through plain `s_mov_b32` copies) from `s_or_b32` of `vertices` and `primitives << 12` (`s_lshl_b32 x, 12`) (`meshexact.rs:163-179`), else `m0 shape`.
3. Both values must be made outside the request block (`meshexact.rs:181-186`).
4. D = immediate dominator of the request block (`meshexact.rs:187-196`): the call goes at D's exit. Refused if the request is in the entry block, if an export is reachable without passing D (`export not behind`), if some path ends without passing D (`not every lane`), or if D is in a loop (`in a loop`) (`meshexact.rs:197-216`).

### Lowering (`meshcounts.rs`)
- `mesh_exact_live` (`meshcounts.rs:24-39`): drops the plan if D is in a region a stripped form left out (`gone region`) or not every lane runs it (`not every lane`).
- `mesh_counts_at` (`meshcounts.rs:61-138`) at D's exit: clamp counts to the maxima with `select(v < max, v, max)`. **Live**: `setMeshOutputCounts(v, p)` and pre-culls (`mesh_pre_cull`, in `lower.rs`). If values are missing: falls back to the maxima (`count value missing`). **Report/Verify**: thread 0 of each group atomically adds groups, vertices, declared vertices, primitives, declared primitives to bucket `groupId & 63`; verify adds `OVER_MAX` and, per host wave, `UNEQUAL` if lanes disagree on the counts (`waveActiveAllEqual`).
- `mesh_check_primitive` (`meshcounts.rs:164-186`): Live: a primitive whose corner index is ≥ the vertex count is culled. Verify: counts primitives that would be cut but are not culled (`CUT_INDICES`, `CUT_PRIMITIVES`). `mesh_check_vertex` (`150-157`) counts `CUT_VERTICES`.
- `settled` (`meshcounts.rs:258-271`): tallies the program's class; in verify, lowers the exact form a second time (`with_mode(Live, ...)`) and compares shapes (`alike`, `meshcounts.rs:274-285`: one count call each, same numbers of stores, same signatures, maxima, wave size, and the exact call dominates every write).

### Modes (`meshexact.rs:11-21`, parse `60-72`)
| Value | Behaviour |
|---|---|
| unset, `1`, `on`, empty | **Live**: exact counts, no report buffer |
| `0`, `off` | Maxima (old behaviour) |
| `report` | Maxima live; GPU report buffer counts; translation class tally |
| `verify` | Report + must-be-zero counters + second exact lowering compared |
| anything else | Off |
`with_mode` (`meshexact.rs:103-105`) overrides the mode per thread (used by verify), restored on panic (test at `meshcounts.rs:287-314`, regression for #1505).

## File by file
- **`meshexact.rs`**: switch, `Plan` and `plan`, `reached`, `dominates_all`, `Shape`, class/shape tallies, `summary`, parse test.
- **`meshcounts.rs`**: `Lower` methods for the count call, culls and report atomics; `settled` / `alike`; unwind-safety test of `with_mode`.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `MeshExact`, `mesh_exact`, `with_mode` | `meshexact.rs:34`, `92`, `103` | Switch and per-thread override |
| `plan` | `meshexact.rs:120` | Find counts and the block D |
| `dominates_all` | `meshexact.rs:242` | Host-graph dominance check for verify |
| `summary` | `meshexact.rs:308` | Text summary |
| `mesh_counts_at` | `meshcounts.rs:61` | Emit count call / report |
| `mesh_check_primitive` | `meshcounts.rs:164` | Extra culls / verify counts |
| `settled` | `meshcounts.rs:258` | Class tally and verify comparison |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `LARP_MESH_EXACT` | on (`1`) | See modes table; part of the shader cache key (`crate::SWITCHES`) | `meshexact.rs:79` |
| `MESH_REPORT_BUCKETS` / `MESH_REPORT_DWORDS` | 64 / 16 | Report buffer layout | `shader.rs:179-182` |

## Log messages
- `mesh exact (LARP_MESH_EXACT=1): mesh programs lowered this run N: exact E (x.x %), fallback F [requests=.., m0 shape=.., export not behind=.., not every lane=.., in a loop=.., gone region=.., count value missing=..]` (`meshexact.rs:319-325`). Translations served from the cache are not counted.
- In verify: `; forms compared N, shape_mismatch M (must be 0) e.g. <hashes>` (`meshexact.rs:329-334`).
- GPU report lines are printed by `larp-gpu` `meshreport` (not in this file).

## Performance
- **Good for the RTX 2070**: fewer output vertices/primitives per group means less work in the mesh and rasterizer stages, especially for LOD'd or partially culled meshlets. How much depends on how far real counts are below maxima; `report` mode measures it (sum of `VERTICES` vs `VERTICES_DECLARED`).
- Report/verify add global atomics per group: only for diagnosis, do not leave on while playing.
- Verify lowers each exact mesh program twice: slower translation.

## Risks, bugs and oddities
- Unknown values (`yes`, `true`) turn it **off** (`meshexact.rs:70`). Medium.
- Programs whose request is inside a loop or in the entry block keep the maxima (fallback). Low, by design.
- The cull of primitives naming vertices past the count (`meshcounts.rs:175-176`) changes behaviour only for primitives the console would have dropped anyway; if the console instead read garbage vertices there, visual differences could appear (**unsure**, verify mode exists to catch this).

## How it could be improved
1. **[low-end]** Run `report` once on the owner's PC to see the exact-vs-declared ratio and fallback classes; the biggest fallback class is the next target. Impact high for prioritising, effort small.
2. **[low-end]** Handle the `in a loop` / `request in the entry` classes by hoisting the count computation where the values are loop-invariant. Impact medium (if those classes are common), effort medium.
3. **[stability]** Accept `true`/`yes` and warn on unknown values. Impact low, effort small.
4. **[low-end]** Combine with a per-meshlet cone/frustum cull in the translated mesh shader when the console code does not cull, reducing triangles further. Impact medium-high, effort large.

## Related
- [[larp-shader - lower]]
- [[larp-shader - shader module builder (shader.rs)]]
- [[larp-gpu - meshreport]]
