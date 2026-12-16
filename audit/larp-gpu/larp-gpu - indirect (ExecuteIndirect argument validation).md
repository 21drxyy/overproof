---
crate: larp-gpu
files:
  - crates/larp-gpu/src/indirect.rs (1478 lines)
lines: 1478
tags: [audit, audit/larp-gpu, topic/indirect, topic/gpu-safety, topic/ray-tracing]
aliases: [indirect, ExecuteIndirect, indirect arguments, argument clamp, clamp shader, indirect budget, GPU hang guard, TDR guard, FinalGather split, bound_split, OVER programs, BOUNDED programs, GUARDED programs, LARP_GUARD_RT_DISPATCH, rectangle list expansion, TOPO 19, RECTANGLES, 65535 groups]
---
# Indirect execution: checking and clamping GPU-written draw and dispatch arguments

**In one paragraph:** Many of the game's draws and compute passes are "indirect": the number of vertices, instances or thread groups is not given by the CPU but read from a buffer that an earlier GPU pass wrote (GPU-driven rendering, used for culling, lighting tiles, ray-tracing bins). If VODKA drops or mistranslates the pass that writes that buffer, the buffer holds garbage, and a draw of four billion vertices or a dispatch past the PC's limits makes the GPU run until Windows resets the driver (a "TDR", the black-screen-then-recover crash). This file holds a small compute shader (the "clamp") that copies such argument records into VODKA's own scratch memory and caps them before the GPU uses them, plus the tables of which game shaders need it, plus a pass that splits very large dispatches (over 65,535 groups, the PC limit per dimension) into up to six parts. It also validates the CPU-side layout of every ExecuteIndirect call.

## At a glance
| | |
|---|---|
| Job | Validate ExecuteIndirect buffers; compile and record the GPU "clamp" pass that bounds, splits or expands indirect argument records |
| Runs on | The thread recording the list (game render worker or `larp-list-N` translator); the clamp shader itself runs on the GPU right before the indirect draw/dispatch |
| Hot path? | Validation yes (every ExecuteIndirect). The clamp pass only for specific shaders (by hash) |
| Depends on | `crate::host` (`HostList::indirect_slot`, `HostList::budget`, root signature helpers), `crate::barriers::clamp_after`, `D3DCompile` (the system HLSL compiler, or vkd3d-shader under Wine) |
| Used by | [[larp-gpu - list (command lists and their methods)]] (`records`), [[larp-gpu - draw (draw calls, indirect and fixed-function state)]] (`bounded`, `bound_split`, `bound_guarded`, `expand_rect_draw`, `record_check`), `crate::pipeline::blobs` (`own_pipeline`) |

## How it works

### 1. Validating an ExecuteIndirect call (CPU side)
`records(spec, arguments, count)` (`crates/larp-gpu/src/indirect.rs:539-554`) is called from `execute_indirect_with` in [[larp-gpu - list (command lists and their methods)]]. `spec` is (kind, stride, max records). It checks:
- The kind is supported and the stride is at least its minimum: draw 16, indexed draw 20, dispatch or mesh dispatch 12 bytes (`min_stride`, `crates/larp-gpu/src/indirect.rs:468-475`).
- Stride and both offsets are multiples of 4 (`record_bytes`, `aligned_offsets`, `crates/larp-gpu/src/indirect.rs:479-494`).
- The full maximum number of records fits inside the argument buffer, and 4 bytes of count fit inside the count buffer, with overflow-checked arithmetic (`Buffer::address`, `crates/larp-gpu/src/indirect.rs:519-528`). The whole maximum is validated even if a count will cut it, because the GPU may write the count later (`crates/larp-gpu/src/indirect.rs:537-538`).

Failing any check means the call is dropped by the caller (logged once per signature).

### 2. The clamp shader (GPU side)
The HLSL source (`SOURCE`, `crates/larp-gpu/src/indirect.rs:61-361`) is written to compile under both Microsoft's compiler and vkd3d-shader under Wine (no byte-address buffers, no embedded root signature) (`crates/larp-gpu/src/indirect.rs:57-60`). It is compiled once as `cs_5_1` on first use (`clamp`, `make_from`, `crates/larp-gpu/src/indirect.rs:373-451`) with a root signature of six constants, two SRVs and two UAVs (`crates/larp-gpu/src/indirect.rs:454-465`). Each thread handles one record, 64 per group (`[numthreads(64,1,1)]`). What it does per record:
- **Draw records** (kind 0/1): a vertex/index count of 2^23 or more means "a slot the game never filled" (all ones); it runs empty and charges nothing (a checker once found 90 records of 2^24 vertices in one list). Instances are capped so count x instances is at most 2^26 (`crates/larp-gpu/src/indirect.rs:173-187`).
- **Dispatch records** (kind 2): each dimension capped to 65,535 (`PART`), and the total to 2^20 groups; in "split" mode a one-dimensional x up to 6 x 65,535 is kept whole (`crates/larp-gpu/src/indirect.rs:188-211`).
- **Mesh dispatches**: x over 65,535 means an unfilled slot and runs empty; y and z forced to 1 (console mesh dispatches are one-dimensional) (`crates/larp-gpu/src/indirect.rs:212-227`).
- **Per-list budget:** every list has a budget word of 2^27 "work units" (vertex instances, or threads with a group counting 64 and a mesh group 128) (`BUDGET`, `crates/larp-gpu/src/indirect.rs:558`). Each group of 64 records sums its cost once and charges the budget with a compare-and-swap loop; records past the budget run empty, saturating without wraparound, so thousands of garbage records cannot run for seconds (`crates/larp-gpu/src/indirect.rs:238-298`). This group-level charging replaced a per-record atomic that was slow (`crates/larp-gpu/src/indirect.rs:86-91`, `:244`, `:300`).
- With a count buffer, threads at or past `min(max, count)` do nothing (`crates/larp-gpu/src/indirect.rs:152-157`).
- It writes the clamped record into a list-owned scratch slot (device-local), never touching the game's buffers (`crates/larp-gpu/src/indirect.rs:329-359`), and keeps statistics in budget words 1 to 9 (largest mesh request, records changed, records seen, diagnostics probes) (`crates/larp-gpu/src/indirect.rs:315-325`).

Ordering: the clamp reads after the game's own barrier (widened to compute read), and one global barrier after the clamp (`crate::barriers::clamp_after`) orders its write before the indirect fetch (`crates/larp-gpu/src/indirect.rs:11-19`, `:905-910`).

### 3. Which programs use it
Programs are identified by a 16-hex-digit shader hash.
- **`OVER`** (11 programs, `crates/larp-gpu/src/indirect.rs:675-687`): their dispatch can exceed 65,535 groups at resolutions VODKA allows (FinalGather, temporal resolves, projected decals, shadow denoise, transmission). These are executed through `bound_split` (`crates/larp-gpu/src/indirect.rs:579-589`), which writes **6 records** (`SPLIT`) of up to 65,535 groups each, covering up to 393,210 groups, enough for a native 5120x2160 FinalGather grid (`crates/larp-gpu/src/indirect.rs:560-570`). Each extra part costs an ExecuteIndirect even when empty (`crates/larp-gpu/src/indirect.rs:565`).
- **`BOUNDED`** (`crates/larp-gpu/src/indirect.rs:691-775`): programs whose record is known to be bounded by how it is written (`Bound::Cpu`, `Writer`, `Screen`); every other non-`OVER` program is `Bound::Unread`. `bounded(hash)` returns `None` for `OVER` programs and `Some(reason)` for everything else, meaning "execute as the game made it, unclamped" (`crates/larp-gpu/src/indirect.rs:829-836`).
- **`GUARDED`** (21 ray-traced lighting programs, `crates/larp-gpu/src/indirect.rs:779-801`): normally unclamped; with `LARP_GUARD_RT_DISPATCH=1` they go through `bound_guarded` (copy and clamp, keeping the game's stride and count) (`crates/larp-gpu/src/indirect.rs:803-827`).
- **Rectangle lists** (`expand_rect_draw`, `crates/larp-gpu/src/indirect.rs:624-646`): the console has a "rectangle list" primitive (topology 19, 3 vertices per rectangle); PCs do not. Without a geometry shader, VODKA draws 2 triangles (6 vertices) per rectangle, so this pass rewrites indirect draw counts and start vertices from 3 to 6 per rectangle (indexed draws become plain 16-byte draws) (`crates/larp-gpu/src/indirect.rs:119-150`, `:612-617`).
- **Diagnostics `record_check`**: in diagnostics builds, one group checks a record that is executed unclamped and notes whether it asked for more than 65,535 groups (`crates/larp-gpu/src/indirect.rs:847-887`).

**(unsure)** The module header says active records are clamped "just before execution" in general (`crates/larp-gpu/src/indirect.rs:1-9`), but in this file the clamp is reached only through `bound_split`, `bound_guarded`, `expand_rect_draw` and `record_check`. Whether ordinary indirect draws are clamped is decided in `crate::draw` (not in this note's scope).

## File by file
- **`crates/larp-gpu/src/indirect.rs`** (1478 lines): the HLSL clamp source, its compilation and root signature, CPU-side layout validation (`records`, `validate_layout`), the per-list budget and split constants, the program hash tables (`OVER`, `BOUNDED`, `GUARDED`), entry points for the split, guarded and rectangle passes, the diagnostics check, and the recording of passes. Tests: `guarded_tests` (sorted tables, buffer validation with aliases, 64-bit range checks, scratch dispatch limits, guarded programs are otherwise unclamped) (`crates/larp-gpu/src/indirect.rs:1012-1095`); `tests` (FinalGather split capacity for many resolutions, constants, an ignored AMD-only hardware readback of the clamp, ignored D3D12 runs checking every split boundary on the card and the water resolve at 4K, rectangle expansion, layout checks for rectangle expansion, and that the HLSL compiles) (`crates/larp-gpu/src/indirect.rs:1097-1478`).

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `SOURCE`, `clamp_source` | `crates/larp-gpu/src/indirect.rs:61`, `:46` | HLSL clamp shader and its constants |
| `clamp`, `make_from` | `crates/larp-gpu/src/indirect.rs:373`, `:403` | Compile once; warn and disable if it fails |
| `own_pipeline` | `crates/larp-gpu/src/indirect.rs:389` | The clamp PSO, used to probe the host's pipeline cache format |
| `records`, `Buffer`, `Records` | `crates/larp-gpu/src/indirect.rs:539`, `:513`, `:530` | CPU-side validation of an ExecuteIndirect |
| `validate_layout` | `crates/larp-gpu/src/indirect.rs:501` | Also requires the clamp's 32-bit offsets and one row of at most 65,535 groups |
| `bound_split` | `crates/larp-gpu/src/indirect.rs:579` | 6-part split of a large dispatch |
| `bound_guarded`, `guard_enabled`, `guarded` | `crates/larp-gpu/src/indirect.rs:815`, `:803`, `:809` | Opt-in clamp for RT lighting dispatches |
| `bounded`, `Bound` | `crates/larp-gpu/src/indirect.rs:831`, `:653` | Whether a program runs unclamped, and why |
| `expand_rect_draw`, `expand_rect_vertices` | `crates/larp-gpu/src/indirect.rs:624`, `:615` | Rectangle-list conversion |
| `clamp_into_at`, `record_clamp_at`, `record_passes` | `crates/larp-gpu/src/indirect.rs:895`, `:919`, `:983` | Record the clamp dispatch and the barrier after it |
| `BUDGET`, `SPLIT`, `PART` | `crates/larp-gpu/src/indirect.rs:558`, `:567`, `:568` | 2^27, 6, 65,535 |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `LARP_GUARD_RT_DISPATCH` | off | `1` clamps the 21 RT lighting dispatches in `GUARDED` | `crates/larp-gpu/src/indirect.rs:805` |
| `BUDGET` (constant) | 2^27 | Per-list work cap for clamped records | `crates/larp-gpu/src/indirect.rs:558` |
| `SPLIT` (constant) | 6 parts | Dispatch split count | `crates/larp-gpu/src/indirect.rs:567` |
| `MOST_DRAW` (HLSL) | 2^23 vertices/instance | Above this a draw record is treated as garbage | `crates/larp-gpu/src/indirect.rs:83` |
| `GROUPS` (HLSL) | 2^20 groups/dispatch | Above this a dispatch record runs empty | `crates/larp-gpu/src/indirect.rs:85` |
| Instance cap (HLSL) | 2^26 vertex instances/record | | `crates/larp-gpu/src/indirect.rs:185` |
| `RECORDS_PER_GROUP` | 64 | Clamp threads per group | `crates/larp-gpu/src/indirect.rs:499` |

## Log messages
- `no argument clamp: indirect execution dropped` (warn): the clamp could not be built; any path that needs it drops its indirect call (`crates/larp-gpu/src/indirect.rs:379`).
- `argument clamp: its shader did not compile: <compiler text>` (warn) (`crates/larp-gpu/src/indirect.rs:431`).

## Performance
- One extra tiny compute dispatch (plus one global barrier) per clamped ExecuteIndirect; on a GPU-limited RTX 2070 each global barrier is a small pipeline drain. Split dispatches issue 6 indirect records even when most are empty (`crates/larp-gpu/src/indirect.rs:565`).
- Validation on the CPU is a handful of integer checks.
- Compilation happens once, lazily, on the first thread that needs it (`D3DCompile` is slow, tens of ms) **(unsure of exact cost)**; it can cause a one-time hitch the first time a split program runs.
- Scratch memory comes from each host list's `indirect_slot` (device-local video memory), small (72 bytes per split record).

## Risks, bugs and oddities
1. **Legitimate work beyond the bounds is cut** (documented shortcut, `crates/larp-gpu/src/indirect.rs:32-35`): draws of 2^23+ vertices per instance, more than 2^26 vertex instances per record, more than 2^20 groups per dispatch, or more work than 2^27 per list run empty. At the owner's sub-1080p resolution these are far away. Confidence: high that the limits exist; low that they bite at 960x544 to 1080p.
2. **Most programs run unclamped** (`bounded` returns `Some` for everything outside `OVER`, `crates/larp-gpu/src/indirect.rs:831-836`). If an unclamped program's argument-writing pass is mistranslated, a GPU hang (TDR) is possible. The `GUARDED` opt-in exists precisely for RT lighting. Confidence: medium.
3. **Clamp compile failure disables the split path** (`crates/larp-gpu/src/indirect.rs:376-381`), dropping the OVER programs' dispatches (FinalGather, temporal resolve): visibly broken lighting. Confidence: high if it fails; unlikely on Windows.
4. Program identification is by hard-coded shader hash; a game patch changing shaders silently moves programs out of `OVER`/`GUARDED` (they would run unclamped/unsplit). Confidence: high. **[maintainability]**

## How it could be improved
1. **Precompile the clamp at device creation** (on a background thread) to avoid a first-use compile hitch. **[stutter]** Impact low, effort small.
2. **Trim `SPLIT` by resolution**: at 1080p or below FinalGather needs at most 1 to 2 parts (a 1920x1088 grid is 65,280 groups by the test's formula: 120 x 68 x 8), so the other 4 empty ExecuteIndirect records are pure overhead. Choose the part count from the render size. **[low-end]** Impact low, effort small to medium.
3. **Default `LARP_GUARD_RT_DISPATCH=1` on lower-end GPUs** if testing shows the clamp cost is negligible: a TDR on an 8 GB card under memory pressure is far worse than a tiny dispatch. **[stability]** Impact medium (crash avoidance), effort small.
4. **Log hash misses** for programs that use ExecuteIndirect dispatches but are in neither table, once each, so a game patch is noticed. **[maintainability]** Impact low, effort small.
5. **Combine the clamp's trailing global barrier** with the game's next barrier where possible. **[low-end]** Impact low, effort medium.

## Related
- [[larp-gpu - list (command lists and their methods)]]
- [[larp-gpu - draw (draw calls, indirect and fixed-function state)]]
- [[larp-gpu - barriers (GPU sync and texture layouts)]]
- [[larp-gpu - host (submission, flights and the relay)]]
