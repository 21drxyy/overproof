---
crate: larp-gpu
files:
  - crates/larp-gpu/src/barriers.rs (3473 lines)
lines: 3473
tags: [audit, audit/larp-gpu, topic/barriers, topic/gpu-sync, topic/frame-submission]
aliases: [barriers, enhanced barriers, BarrierX, barrier groups, texture layouts, resource states, global barrier, GPU sync, pipeline sync 0x420, depth twin, barrier merge, barrier coalescing, LARP_BARRIER_MERGE, LARP_COALESCE_LIST_BARRIERS, LARP_TRANSITION_RUNS, VODKA_SCOPED_BARRIERS, LARP_ASYNC_COMPUTE barriers, card_copy_before, wait_for_copy]
---
# Barriers: translating the game's GPU synchronization to PC D3D12

**In one paragraph:** A GPU runs commands in parallel and out of order unless it is told "finish writing X before anyone reads X". Those instructions are **barriers**. The console title records its barriers in the same "enhanced barriers" format PC D3D12 uses (`D3D12_BARRIER_GROUP`s), but it names console resources and a few console-only values. This module reads each barrier call the game makes, turns buffer barriers into **global** barriers (because on PC no single buffer stands for a console buffer address), turns texture barriers into barriers on the matching PC textures (with a few layout fixes), drops ones that order nothing, merges duplicates, and records them. It also provides the layer's own small waits around its copies. Too many or too wide barriers make the GPU sit idle (lower fps); too few cause flicker, corruption or crashes. So this file is directly tied to GPU efficiency on a GPU-limited PC.

## At a glance
| | |
|---|---|
| Job | Read the title's barrier groups, translate to host enhanced barriers, merge/deduplicate, record; provide the layer's own waits and copy brackets; sanitize barriers for compute-queue lists |
| Runs on | Every recording thread, every barrier call the title makes (many per frame) |
| Hot path? | **Yes.** Called for every `BarrierX` and pipeline sync; uses a thread-local reusable `Read` buffer to avoid allocation (`barriers.rs:1941-1943`) |
| Depends on | [[larp-gpu - host (submission and presents)]] (`HostList`, `order_uav_inputs`, `texture_state`), [[larp-gpu - resource]] (`host_side`, `HostTexture`, `Twin`, `depth_and_unordered`), [[larp-gpu - queues]] (`async_compute`), [[larp-gpu - capture (frame dump)]] (diagnostics only) |
| Used by | [[larp-gpu - list]] (title barrier calls), [[larp-gpu - host (submission and presents)]] (brackets around uploads, copy-back, capture, present; card-constant copies), [[larp-gpu - indirect]] (clamp wait), [[larp-gpu - draw]] (diagnostics) |

## How it works

### Background in plain words
- **Sync** = which GPU stages must finish before / may start after (e.g. pixel shading, copy, compute).
- **Access** = what kind of memory use is being ordered (shader read, render target write, copy source...). `COMMON` (0) means "any".
- **Layout** = how a texture is arranged for a use (render target, shader read, copy destination...). Changing layout may cost a GPU decompression pass.
- A **global barrier** orders memory for everything; a **texture barrier** names one texture and can change its layout.

### 1. Reading a title call (`read`, `barriers.rs:782-866`)
- Up to 256 groups per call and 1,024 records per group (`barriers.rs:163-164`). A null pointer, too many groups, a group with 0 or >1,024 records, or an unknown group type becomes a **FULL** barrier (all stages, any access) to be safe (`barriers.rs:800-848`, `FULL` at `barriers.rs:592`).
- **Buffer entries** (`GROUP_BUFFER`) become global barriers with the same four values (`barriers.rs:815-828`). `take()` (`barriers.rs:1225-1237`): an entry whose values are outside what the title's mapping can produce becomes FULL; SyncBefore NONE or SyncAfter NONE entries are **dropped** (they order nothing on the host).
- **Texture entries** go through `Read::texture` (`barriers.rs:1139-1176`): find the host texture (`crate::resource::host_side`), skip textures that are the layer's own (`rest()`), and handle depth "twins" (below). Each becomes a host texture barrier via `push_texture` with both sides converted by `side()` (`barriers.rs:1178-1197`). The list is told what layout each texture now has (`says`) so later layer work knows it.

### 2. Layout fixes (`side`, `barriers.rs:256-284`)
- `SHADER_RESOURCE` layout becomes `GENERIC_READ`, and a shader-read access also gets `COPY_SOURCE` (with `SYNC_COPY`), so the layer's own copies (frame generation inputs, cast views) can read the texture without extra barriers (`barriers.rs:269-276`).
- Layout 31 (console "back buffer handed to the display") becomes `COMMON`, any access, sync ALL (`barriers.rs:261`).
- `UNORDERED_ACCESS` on a **depth** texture becomes `COMMON` (PC gives depth textures no UAV; shaders write a colour "twin" instead) (`barriers.rs:262-268`).
- Scope fix (issue #2389): SyncBefore/After NONE with real access, or ALL combined with other bits, are widened to ALL (`barriers.rs:279-283`). Wider waits are safe, never narrower.

### 3. Depth textures with colour twins
- A console shader may write a depth texture through a UAV; PC cannot, so the layer keeps a colour twin (`crate::resource::Twin`). When a barrier enters `UNORDERED_ACCESS`, the depth is copied into the twin (`twin_in`); when it leaves, the twin is copied back (`twin_out`). Skipped if the barrier discards contents or the other side is UNDEFINED (`twin_barrier_actions`, `barriers.rs:905-922`; test `barriers.rs:2800`).
- Because the texture barrier does not name the twin, its sync/access is also emitted as a global barrier (`barriers.rs:1165-1170`).
- With `VODKA_SCOPED_BARRIERS=1`, a pure UAV-to-UAV shader wait on such a texture becomes a narrow legacy UAV barrier on the twin resources instead of a global barrier (`pure_twin_wait`, `barriers.rs:894-900`; `barriers.rs:1163-1164`, `barriers.rs:1978-1988`).

### 4. Finishing a call (`prepare_for_list`, `barriers.rs:1201-1213`)
1. `widen()` - entries that order indirect-argument reads also order compute reads/shader-resource access, because the layer inserts a compute "clamp" shader before indirect draws (`barriers.rs:1108-1119`).
2. `host_access()` - access pairs D3D12 refuses in a global barrier (would need a layout change) are replaced by COMMON/COMMON, keeping the syncs (`barriers.rs:1125-1134`, rule at `barriers.rs:615-625`).
3. `dedup_globals()` - see below.
4. On a compute-queue list (`LARP_ASYNC_COMPUTE=1`), everything is sanitized for compute rules (`barriers.rs:1615-1725`): graphics-only stages/accesses removed, direct-queue layouts 18-23 mapped to compute-queue layouts 24-29, graphics-only layouts become COMMON, never COMMON access with a non-COMMON layout (issue #206).

### 5. Merging and deduplicating global barriers (`dedup_globals_with`, `barriers.rs:1019-1099`)
- Default (merge on): if FULL is present, keep only FULL plus split-barrier halves. Otherwise (1) merge entries with identical syncs by OR-ing accesses when the result is still legal; (2) drop entries fully covered on both syncs and both accesses by another entry (`sync_covers` expands aggregate scopes DRAW and ALL_SHADING, `barriers.rs:944-960`; `access_covers`, `barriers.rs:969-973`). Split halves are never merged or dropped. Adapted from "OceanDrive 58d4718b8b" (`barriers.rs:942`).
- `LARP_BARRIER_MERGE=0` turns merge/subsume off, leaving exact-duplicate removal and FULL collapse (`barriers.rs:990-1000`).

### 6. Recording: immediate, or coalesced into batches
- `title_groups()` (`barriers.rs:1940-2019`) is the main entry: read, prepare, tell the list each texture's new layout, copy twins out (before) / in (after), then either queue the barriers for coalescing (`list.queue_barriers`, default) or record now.
- **Coalescing** (`LARP_COALESCE_LIST_BARRIERS`, default on, `barriers.rs:1821-1824`): consecutive barrier calls with no work between are merged into one `Barrier` call (`Batch::try_merge`, `barriers.rs:1866-1893`). It refuses to merge across FULL, split, NO_ACCESS, discard or UNDEFINED barriers, overlapping subresources of the same texture, or a global after a texture (order matters) (`barriers.rs:1836-1839`, `barriers.rs:1874-1882`). Fewer `Barrier` calls means fewer pipeline drains on the GPU.
- **Transition runs** (`LARP_TRANSITION_RUNS`, default on): adjacent identical texture barriers on consecutive mips or slices of one texture are joined into one range (`adjacent_transition`, `barriers.rs:1730-1755`; `transition_runs`, `barriers.rs:1757-1777`). Adapted from "Whiskey v0.1.1".
- `record()` emits at most one global group and one texture group in a single `ID3D12GraphicsCommandList7::Barrier` call (`barriers.rs:1781-1808`).
- Legacy `ResourceBarrier` transitions from the title become one enhanced texture barrier (`title_transition`, `barriers.rs:2027-2039`). The title's "wait for earlier work" pipeline sync (vtable +0x420) becomes a FULL global barrier (`sync_wait`, `barriers.rs:2043-2055`).

### 7. The layer's own barriers
- **Brackets** (`bracket`, `append_bracket`, `barriers.rs:396-429`): around the layer's uploads, copy-back of written textures, capture and present, take only the subresources whose current layout does not already allow the copy/shader access to a copy layout and back (`holds`, `barriers.rs:337-339`). `resting_scope` gives the "back" barrier's sync: ALL/COMMON normally, or the layout's narrow scope with `VODKA_SCOPED_BARRIERS=1` (`barriers.rs:442-457`, `barriers.rs:466-480`). `can_prepend_upload` keeps scoped returns out of the title's batch (`barriers.rs:438-440`).
- **Waits around card copies** (`Wait`, `barriers.rs:1330-1386`; `wait`, `barriers.rs:1593-1612`): CopyBefore = ALL->COPY, CopyBetween = COPY->COPY, CopyAfter = COPY->ALL, all global. With `VODKA_SCOPED_BARRIERS=1`, `wait_for_copy` uses two buffer barriers on just the source and destination instead (`copy_scope`, `barriers.rs:1547-1589`).
- **Card constants copies** (`card_copy_before`/`card_copy_after`, `barriers.rs:1511-1542`): narrow buffer barriers (writer stages and UAV/COPY_DEST only, never ALL/COMMON) around copying a GPU shadow into the list's private constants slab, so the copy does not drain render-target stages. A test even scans `host.rs` text to make sure every such copy is bracketed this way and uses no legacy barrier (`barriers.rs:3395-3408`).
- **Indirect clamp** (`clamp_after`, `barriers.rs:1391-1411`): a buffer barrier scoped to the scratch buffer, compute-write -> indirect-argument read.
- Helpers: `srv_to_uav_around` (`barriers.rs:484-506`), `depth_written` (`barriers.rs:557-579`), `record_textures` for helper lists (`barriers.rs:533-551`), `state_layout` and `made_in` for creating textures in the right layout (`barriers.rs:291-318`).

### 8. Diagnostics build only
`describe` writes each call into the frame dump's ops file (`barriers.rs:1244-1326`); `Marks`, `used`, `submitted` check that every title texture use happens in a layout the title's own barriers stated (`barriers.rs:2066-2236`); `stats::report` prints per-frame barrier statistics (`barriers.rs:2433-2572`).

## File by file
- **`barriers.rs`** - all of the above, plus tests: batch clearing and capacity, transition runs (joins only full rectangles, never across gaps/scopes), batch coalescing order and overlap, dedup/merge/subsume rules including splits and NO_ACCESS, kill switch, SYNC_NONE/ALL scope fixes, copy-source layout holding, multi-subresource layout resolution, compute sanitization against the SDK's values, direct/compute/direct layout tracking, scoped copy waits, prepend-upload safety, resting scopes, card-copy barriers never using ALL/COMMON, and a source scan of `host.rs`.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `title_groups` | `barriers.rs:1940` | Main entry for a title barrier call |
| `read`, `Read` | `barriers.rs:782`, `:734` | Parse a call into kept globals and texture barriers |
| `side` | `barriers.rs:256` | Layout/access/sync fix-ups for one side of a texture barrier |
| `dedup_globals_with` | `barriers.rs:1019` | Merge and subsume global barriers |
| `Batch`, `try_merge`, `record_batches` | `barriers.rs:1812-1930` | Coalesce consecutive calls |
| `transition_runs` | `barriers.rs:1757` | Join adjacent mip/slice transitions |
| `bracket`, `around` | `barriers.rs:396`, `:462` | Layer's own layout round trips |
| `wait`, `wait_for_copy`, `Wait` | `barriers.rs:1593`, `:1573`, `:1330` | Layer's own copy waits |
| `card_copy_before/after` | `barriers.rs:1511`, `:1531` | Narrow barriers for constants-slab copies |
| `sanitize_compute_global/texture` | `barriers.rs:1715`, `:1721` | Compute-queue legality |
| `sync_wait` | `barriers.rs:2043` | Title's "wait for earlier work" as FULL |
| `title_transition` | `barriers.rs:2027` | Legacy title transition as enhanced barrier |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `LARP_BARRIER_MERGE` | on | `0` disables same-sync merge and subsumption | `barriers.rs:999` |
| `LARP_COALESCE_LIST_BARRIERS` | on | `0`/`off` disables merging consecutive barrier calls | `barriers.rs:1823` |
| `LARP_TRANSITION_RUNS` | on | `0`/`off` disables joining adjacent mip/slice transitions | `barriers.rs:1783` |
| `VODKA_SCOPED_BARRIERS` | off | `1` uses narrower barriers for brackets, copy waits and depth-twin UAV waits (experimental, "adapted from Whiskey v0.1.2") | `barriers.rs:407` |
| `LARP_ASYNC_COMPUTE` | (read elsewhere) | Compute lists get sanitized barriers | `crate::queues::async_compute` |
| `MOST_GROUPS` / `MOST_RECORDS` | 256 / 1024 | Sanity limits; beyond them a FULL barrier | `barriers.rs:163-164` |
All `on` defaults use `crate::enabled_by_default` (`lib.rs:222-227`): only `0` or `off` disables.

## Log messages
- `a host list is no ID3D12GraphicsCommandList7 (...)` - fatal failure (`crate::host::fail`) if the driver has no enhanced-barrier list interface (`barriers.rs:549`). Requires an up-to-date driver / Agility SDK.
- Diagnostics builds only (debug level): `title barriers per frame: ...`, `the layer's own on title textures per frame: ...`, `uses of title textures by the title's commands per frame ...`, `title barrier entries per frame by their values ...`, `indirect executions of the title's own record per frame ...`, `commands per frame binding an unordered access view ...`, `host barrier calls per frame by site: ...` (`barriers.rs:2447-2571`).

## Performance
- CPU: per call, a thread-local `Read` is reused, so steady state allocates nothing except in `Batch` and transition runs (`Cow::Owned` only when something joins). Merge is O(n^2) in entries per call but n is small.
- GPU: this is where barrier cost is decided. Each `Barrier` call can drain the GPU pipeline. FULL barriers (unknown values, the title's 0x420 sync, `CopyBefore/After` waits without scoped mode) force a full drain. Coalescing and merge (on by default) reduce drains. `VODKA_SCOPED_BARRIERS=1` narrows the layer's own waits further.
- Shader reads get `COPY_SOURCE` added (`barriers.rs:271-272`) which slightly widens the sync scope of every shader-read transition; this trades a little GPU parallelism for not needing separate barriers before frame-generation copies.

## Risks, bugs and oddities
1. **Global barriers for every buffer barrier** (`barriers.rs:822-826`): a console barrier on one small buffer becomes a wait on all memory. Unavoidable with the current design (no one host buffer per title buffer), but it is a likely source of GPU idle time. Confidence high (by design).
2. **Unknown values become FULL** (`barriers.rs:1226-1229`). If the title uses a value outside the mapped image, each one is a full drain. Diagnostics counts these (`UNKNOWN_VALUES`). Medium.
3. **Scoped barriers are opt-in and experimental** (`barriers.rs:403-408`) - the safe default uses ALL/COMMON for the layer's own copy waits. Medium potential gain left on the table.
4. `subresources_overlap` treats any flat-index vs range pair as overlapping unless clearly different (`barriers.rs:1826-1834`): conservative, can stop coalescing. Low.
5. The test `host_card_copies_bracket_every_copy_with_scoped_barriers` parses `host.rs` as text (`barriers.rs:3396-3407`); a harmless reformat of host.rs could break the test. Low (maintainability).
6. `record_textures` fails fatally if a list is not `ID3D12GraphicsCommandList7` (`barriers.rs:549`) - drivers without enhanced barriers cannot run at all. Medium (old drivers).

## How it could be improved
1. **Measure, then default `VODKA_SCOPED_BARRIERS` on** if it is stable: it removes full drains around every layer copy and upload. On a GPU-limited RTX 2070 this is free fps. **[low-end] [stutter]** Impact medium, effort small (testing).
2. **Track which host buffer backs a title buffer range** for the common case (one shadow buffer) and emit buffer barriers instead of global ones. **[low-end]** Impact medium-high, effort large.
3. **Count FULL barriers per frame in release builds** (a single atomic) and show it in the F9 Full panel or log line, so regressions are visible without a diagnostics build. **[maintainability]** Impact medium, effort small.
4. **Drop the automatic `COPY_SOURCE` on shader-read transitions when frame generation is off** (the reason it exists, `barriers.rs:45-50`). **[low-end]** Impact low-medium, effort medium.
5. Replace the host.rs text-scan test with a structural check (a helper function both sides call). **[maintainability]** Impact low, effort small.

## Related
- [[larp-gpu - list]]
- [[larp-gpu - host (submission and presents)]]
- [[larp-gpu - resource]]
- [[larp-gpu - indirect]]
- [[larp-gpu - crate overview]]
