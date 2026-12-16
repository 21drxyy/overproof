---
crate: larp-shader
files:
  - crates/larp-shader/src/emit/abi.rs (814 lines)
lines: 814
tags: [audit, audit/larp-shader, topic/root-signature, topic/descriptors, topic/binding]
aliases: [ABI planner, unified ABI planner, binding promotion, root CBV promotion, root SRV promotion, descriptor bundle, LARP_UNIFIED_ABI_PLANNER, LARP_PROMOTE_SAMPLERS, LARP_PROMOTE_TABLE_UAVS, LARP_BUNDLE_TABLE_SRVS, root signature budget, loop boost]
---
# Binding planner: which resources get fast root-signature slots

**In one paragraph:** the console finds textures and buffers through tables in memory; the translated shader by default does the same through D3D12's big descriptor heap (an extra indirection per access). A D3D12 **root signature** (the small list of bindings set directly per draw, max 64 DWORDs) can instead hold a few bindings directly: a **root CBV/SRV** (2 DWORDs, no indirection) or a **descriptor table** (1 DWORD). This file decides, for one shader stage, which of its static table bindings are worth promoting, ranking each by how often the shader uses it (uses inside loops count 8x per nesting level) per DWORD it costs, and taking them greedily within the stage's DWORD budget. It is pure logic: candidates in, a `Plan` out; `lower.rs` collects candidates and maps the plan onto registers.

## At a glance
| | |
|---|---|
| Job | Greedy, deterministic choice of promoted bindings under a DWORD budget |
| Runs on | Translation threads, once per lowering attempt (`lower.rs:11751`) |
| Hot path? | No at translation; the result changes per-draw GPU and CPU binding cost |
| Depends on | `crate::ir` (`reverse_postorder`, `idoms`) |
| Used by | [[larp-shader - lower]] (`lower.rs:4798`, `11670-11839`), indirectly [[larp-gpu - pipeline]] which builds the root signature from `HostShader::promoted_*` ([[larp-shader - emit (translation entry and form selection)]]) |

## How it works
1. **Candidates** (`Candidate`, `abi.rs:66-72`): a table place `(root parameter, entry)`, a `Kind` (`abi.rs:49-64`): `Cbv` (2 DW), `ConstRaw{max_bytes}` (raw buffer read at fixed offsets: root SRV 2 DW, or raw table 1 DW), `Raw` (table SRV), `View{shape, props1}` (texture/typed buffer: own table or the bundle), `Uav`, `Samplers{count}`; and a `weight`.
2. **Weight**: `use_weight(depth) = 8^min(depth,3)` per use (`abi.rs:163-165`, `LOOP_BOOST`, `LOOP_LEVELS` `abi.rs:29-31`), loop depth from `loop_depths` (natural loops via dominators, `abi.rs:483-534`), multiplied by `stage_weight` (`abi.rs:143-152`): pixel textures 6, mesh raw buffers 6, compute raw/UAV 5, samplers 2, else 4.
3. **Ranking** (`plan`, `abi.rs:169-479`): samplers always last (only spare DWORDs, never demote others, `abi.rs:177-187`, `396-404`); others by weight per DWORD, ties to lower place.
4. **Taking**: root CBVs up to `MOST_CBVS` 14; constant-offset raw → root SRV, else raw table; raw → table (max 16 raw views total, `RAW_VIEWS`, each uses 2 bits of `USER_PROMOTED_SRV_SHIFTS`); views → own table or later the bundle; UAVs share one table (max 8, `MOST_UAVS`, raw UAVs sorted first, `abi.rs:409`).
5. **Bundles** (`Bundle`, `abi.rs:76-84`, `LARP_BUNDLE_TABLE_SRVS`): `Overflow` (default) – views that do not fit share one 1-DWORD table; `All` – every view in one table; `Off`. Under pressure `reclaim` (`abi.rs:211-260`) first moves lowest-weight individual view tables into the bundle, then (only on PS/CS, `allow_bundle_raw`, `abi.rs:97-101`) folds raw tables + views into one SRV bundle (`bundle_raw`). On MS/VS this is disabled because per-draw raw buffers "thrash the bundle cache".
6. `Plan::dwords` (`abi.rs:128-138`) counts the cost; tests prove it never exceeds the budget.

Global kill switch: `with_promote_cbvs_disabled` / `promote_bindings_enabled` (in `lower`, tested here `abi.rs:806-813`). Per-stage caps come from `stage_root_cap` (CS 64, PS 36, others 28, `mod.rs:520-526`).

## File by file
**`abi.rs`** – constants, `Kind`, `Candidate`, `Bundle`, `Limits`, `Plan`, `stage_weight`, `use_weight`, `plan`, `loop_depths`, switch readers `unified`, `promote_samplers`, `promote_table_uavs`, `bundle_mode`/`bundle_of`. Tests (`abi.rs:154-160`, `570-814`): weights favour stage-local work; a plan never passes its budget (all modes, budgets 0-64, no place twice, caps); ranking by weight per DWORD; constant raw → root SRV or table; bundle modes; overflow reclaim for CBVs; raw tables and UAVs bundling under a tight budget; switch parsing; loop depths; kill switch.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `plan` | `abi.rs:169-479` | The greedy planner |
| `Plan` | `abi.rs:107-139` | Chosen CBVs, root SRVs, raw tables, views, bundle, UAVs, samplers |
| `Limits` | `abi.rs:88-103` | Budget and caps |
| `stage_weight`, `use_weight` | `abi.rs:143-165` | Scoring |
| `loop_depths` | `abi.rs:483-534` | Loop nesting per block |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `LARP_UNIFIED_ABI_PLANNER` | on | `0/off/false`: old three planners in sequence | `abi.rs:540` |
| `LARP_PROMOTE_SAMPLERS` | on | Sampler tables as root tables | `abi.rs:546` |
| `LARP_PROMOTE_TABLE_UAVS` | on | Table UAVs as one root table | `abi.rs:552` |
| `LARP_BUNDLE_TABLE_SRVS` | `overflow` | `all`, `overflow`/`1`, `0/off/false` | `abi.rs:559` |
| `LOOP_BOOST` / `LOOP_LEVELS` | 8 / 3 | Loop weighting | `abi.rs:29-31` |
| `RAW_VIEWS`, `MOST_CBVS`, `MOST_TABLES`, `MOST_BUNDLED`, `MOST_UAVS` | 16, 14, 24, 48, 8 | Caps | `abi.rs:35-42` |
| `LARP_PROMOTE_BINDINGS`, `LARP_PROMOTE_CBVS`, `LARP_ROOT_BUDGET_GUARD` | (in `lower`) | Global switches around this planner | not in this file |

## Log messages
None.

## Performance
- **GPU:** root CBV/SRV removes one descriptor fetch per access; on NVIDIA root CBVs are typically fastest for constants. Hot loop accesses benefit most, which the 8x-per-level weighting targets.
- **CPU per draw:** more root parameters mean more `SetGraphicsRoot*` calls per draw in `larp-gpu` (unsure of exact cost there). On a 6-core CPU with a GPU-limited game this is minor, but bundles exist partly to avoid copying descriptors per draw.
- Translation cost: sorting a few dozen candidates, negligible.

## Risks, bugs and oddities
- `let _ = left;` at `abi.rs:477` — leftover; harmless.
- The bundle logic has many paths (`reclaim`, `bundle_raw`, overflow folding, `abi.rs:211-476`); tests cover budget invariants but not GPU correctness of every layout. Medium maintainability risk.
- `stage_weight` constants are hand-tuned guesses, not measured (no comment citing measurements). Low confidence they are optimal for NVIDIA Turing.

## How it could be improved
1. **Measure with PIX/Nsight on the 2070** whether VS/MS stages (cap 28) would gain from a higher cap; most heavy GPU time is pixel/compute, so maybe give PS more than 36 when VS uses little. **[low-end]** Impact low-medium, effort small (A/B with caps).
2. **Feed real per-binding access counts** (from a diagnostics run) instead of static loop depth, for the hottest shaders. **[low-end]** Impact low, effort medium.
3. **Simplify `reclaim`** into an explicit two-phase "pick, then pack overflow" to make it testable. **[maintainability]** Impact low, effort medium.

## Related
- [[larp-shader - emit (translation entry and form selection)]]
- [[larp-shader - lower]]
- [[larp-gpu - pipeline]]
