---
crate: larp-gpu
files:
  - crates/larp-gpu/src/passes.rs (792 lines)
lines: 792
tags: [audit, audit/larp-gpu, topic/diagnostics, topic/render-passes, topic/barriers]
aliases: [render passes, render pass counter, what ends render passes, vkd3d-proton render pass, passes ended, passes suspended, method table hook, vtable patch, draws per pass, noop barrier, direct compute dispatches by groups, title submissions by queue]
---
# Render pass end counter (diagnostics)

**In one paragraph:** On Linux/Steam Deck, Windows D3D12 games run through **vkd3d-proton**, which translates D3D12 to Vulkan. Vulkan draws inside "render passes", and every time a pass has to be closed and reopened (because of a barrier, a compute dispatch, a copy, a change of targets...) tiled GPUs and some drivers lose time. This file is a **measuring tool only**: it secretly wraps the PC command list's methods, re-creates vkd3d-proton's rules for when a pass ends, and prints per frame how many passes there were, how many draws each had, and what ended them. It exists so the developers can see which of *their own* barriers and waits break passes. It is compiled only into the `diagnostics` development build (`lib.rs:40-42`), so it costs nothing in the normal build the owner plays.

## At a glance
| | |
|---|---|
| Job | Count, per frame, render passes on the host and the calls that end or suspend them; count direct compute dispatch sizes and the game's submissions per queue |
| Runs on | Every recording thread, on every wrapped command list call (per draw, per barrier...). Report on the diagnostics report thread |
| Hot path? | Yes in diagnostics builds (a `Mutex` per call), absent in normal builds |
| Depends on | `crate::barriers::stats` site ids, `crate::list::{RECORDING_SHARDS, recording_shard}`, `crate::host::FastMap`, Windows `VirtualProtect` |
| Used by | `host.rs:8272` (`watch` when a host list is made), `barriers.rs:1400`, `:1581`, `:1606`, `:1991`, `:2045` (`by`), `draw.rs:11257` (`signature`), `queue.rs:812` (`submitted`), `copystat.rs:1422` (`report`) |

## How it works

### The rules it models (`passes.rs:1-30`)
Read from vkd3d-proton's `command.c`:
- **Ended:** `Barrier` (unless every entry's SyncBefore is NONE and there is no texture group), `ResourceBarrier`, `OMSetRenderTargets` with different targets, every compute and ray dispatch, `CopyResource`, `ResolveSubresource`, a clear of a bound target, a UAV clear, `Close`.
- **Suspended** (ended and restarted without layout changes): `CopyBufferRegion`, `CopyTextureRegion`, `BeginQuery`/`EndQuery`, `ResolveQueryData`, `WriteBufferImmediate`, acceleration structure builds.
- **Not modelled:** a pipeline with a different depth layout ending the pass; targets compared by handle instead of by the views behind them; clears through another descriptor of a bound image.

### Installing the hook (`watch`, `passes.rs:607-676`)
1. Called each time a host list is created (`host.rs:8272`). The first time, it reads the list's method table address (`passes.rs:610`).
2. Only one method table is ever watched; a list with a different table is logged once and not counted (`passes.rs:616-622`).
3. It checks the newest interface (`ID3D12GraphicsCommandList7`) is the same object, so the table really has all the methods (`passes.rs:625-629`).
4. It copies the original table into leaked memory (`ORIGINAL`, `passes.rs:630-637`), makes the real table writable with `VirtualProtect` (`passes.rs:639`), replaces 24 entries with the `counted!` wrappers (`passes.rs:644-671`), and restores protection (`passes.rs:672`). Every list sharing that table (all of them under vkd3d-proton, and the native runtime's too) is now counted, including calls made by anyone else (DLSS, overlays).
5. Each wrapper (`counted!` macro, `passes.rs:343-351`) runs its counting block, then calls the original method.

### Per-list pass state
- `Pass` (`passes.rs:151-163`): open, suspended, draws in the open pass, `said` (draws / dispatches / other calls since reset) and the 9 bound target handles (8 colour + depth).
- Stored per list address in 16 sharded `RwLock` maps of leaked `PassState`s (`passes.rs:166-196`), fronted by a 32-entry thread-local cache hashed by address (`passes.rs:176-211`). Each call then locks the list's own `Mutex` (`passes.rs:210`).
- `draw` (`passes.rs:213-228`) opens a pass or resumes a suspended one; `end_of` (`passes.rs:230-247`) counts the cause, or counts it as "idle" if no pass was open, and buckets the ended pass by draws (1, 2-3, 4-15, 16-63, 64+); `suspend` (`passes.rs:257-265`).
- `close` ends the pass but keeps `said` until reset, because the submission reads it (`passes.rs:353-359`); `reset` forgets everything (`passes.rs:360-362`, `forget` at `passes.rs:560-562`).

### Telling our barriers from the game's
Before the layer records a barrier, `barriers.rs` calls `by(site)` (`passes.rs:274-286`), which stores the cause in a thread-local `BY`; the next `ResourceBarrier`/`Barrier` wrapper takes it (`passes.rs:410`, `:439`). Causes: the game's barrier groups, the game's 0x420 wait, our waits after a clamp / before, between, after a copy / for a dump, and "Barrier calls of no site" (`passes.rs:67-86`).
- Uncategorised `ResourceBarrier`s are also grouped by their first entry (type, before/after states, buffer or texture) (`passes.rs:416-435`); note this calls `GetDesc` on the resource each time.
- `Barrier` calls that vkd3d-proton treats as no-ops are detected by `no_op` (`passes.rs:569-601`) and counted separately (`passes.rs:441-442`).

### Indirect executions
`signature(signature, kind)` (`passes.rs:297-304`) is called when the layer creates a PC command signature (`draw.rs:11257`). The `execute_indirect` wrapper looks up the kind (thread-local 16-slot cache, `passes.rs:306-317`): dispatch ends the pass, ray dispatch ends it, any draw kind counts as a draw, unknown signatures are counted (`passes.rs:373-387`).

### Targets and clears
`set_targets` (`passes.rs:447-474`) collects up to 8 colour handles plus depth and ends the pass only if they differ from the bound ones; same targets are counted as "no end". `clear` (`passes.rs:519-526`) ends the pass only for a bound target.

### Submissions by queue
`submitted(queue, kind, lists)` (`passes.rs:536-557`, from `queue.rs:812`) sums per game queue: submissions, host lists, lists with nothing counted, lists with no draw or dispatch, draws, dispatches.

### The report (`passes.rs:683-792`)
Called from `copystat.rs:1422` each diagnostics report. Drains every shard and prints passes, draws per pass, histogram, resumes, same-target sets, no-op barriers, unknown signatures; ended passes by cause; suspensions by call; the 16 most common uncategorised `ResourceBarrier` transitions; the 16 most common direct compute dispatch sizes; and per-queue submission totals.

## File by file
- **`passes.rs`** (792 lines): everything above. No tests.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `CAUSE`, `SUSPENSION` | `passes.rs:67`, `:96` | Names of the causes in the report |
| `Counters`, `COUNTERS` | `passes.rs:112`, `:129` | Per-recording-shard atomic counters |
| `Pass`, `PassState`, `PASSES` | `passes.rs:152`, `:166`, `:174` | Per-list modelled pass state |
| `with` | `passes.rs:198` | Finds and locks a list's pass state |
| `draw`, `end_of`, `end`, `suspend` | `passes.rs:213-265` | Pass state transitions |
| `by` | `passes.rs:274` | Labels the next barrier call with its site |
| `signature`, `signature_kind` | `passes.rs:297`, `:306` | Command signature kinds for indirect calls |
| `counted!` | `passes.rs:343` | Generates a wrapper that counts then forwards |
| `no_op` | `passes.rs:569` | vkd3d-proton's "barrier is a no-op" test |
| `watch` | `passes.rs:607` | Patches the host list method table |
| `submitted` | `passes.rs:536` | Per-queue submission totals |
| `report` | `passes.rs:683` | The diagnostics report lines |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| Cargo feature `diagnostics` | off (normal builds) | The whole module exists only with it (`lib.rs:41`) | build time |
| `PASS_SHARDS` | 16 | Lock shards for per-list state | `passes.rs:169` |
| `PASS_CACHE_LEN` | 32 | Thread-local per-list cache slots | `passes.rs:170` |
No environment variables.

## Log messages
- `render passes: the host lists' calls are counted for the passes they end (method table 0x...)` (debug): the hook is in (`passes.rs:675`).
- `render passes: a host list with another method table, its calls are not counted` (debug, once) (`passes.rs:619`).
- `render passes: the host list's newest interface is another object, they are not counted` (debug) (`passes.rs:626`).
- `render passes: the host list's method table cannot be written, they are not counted` (debug) (`passes.rs:640`).
- Report lines: `render passes on the host (vkd3d-proton's rules, ...)`, `passes ended a frame, by the call that ended them ...`, `passes suspended a frame, by the call ...`, `the ResourceBarrier calls of ours a frame, by their first entry ...`, `direct compute dispatches a frame, by their groups ...`, `the title's submissions a frame, by its queue ...` (`passes.rs:689-790`).

## Performance
- **Normal build: zero cost** (module not compiled).
- Diagnostics build: every wrapped call takes a per-list `Mutex`; every direct `Dispatch` also takes a per-shard `Mutex` and hashes the group size (`passes.rs:370`); uncategorised `ResourceBarrier`s take a `Mutex` and call `GetDesc` (`passes.rs:425`, `:431`). With thousands of draws a frame this adds measurable CPU time to recording threads, so timings from a diagnostics build are slightly pessimistic.
- Memory: one leaked `PassState` per distinct command list address (small, bounded by list count) and one leaked copy of the method table.
- Relevance to the owner: on native Windows D3D12 (the owner's PC) the driver has no vkd3d-proton render passes, so the "passes ended" numbers describe what *would* happen under Proton. They are still a good proxy for how fragmented the command stream is (barriers between small groups of draws also cost on native drivers).

## Risks, bugs and oddities
- **Single-range render targets are computed wrongly** (`passes.rs:458`): with `RTsSingleHandleToDescriptorRange`, the i-th handle is `ptr + i * descriptor_increment`, but the code uses `ptr + i`. Equality between identical calls still works, but `clear` of targets 1..7 bound this way will not be seen as "a clear of a bound target" (`passes.rs:522`). Confidence: high that the arithmetic is wrong; low impact (diagnostics only).
- **Patching a shared method table in place** (`passes.rs:635-673`) changes behaviour for every user of that table, including third-party DLLs, and the second `VirtualProtect` result is ignored (`passes.rs:672`). Diagnostics only. Medium.
- **Signature kind cache can go stale** if a command signature is freed and another of a different kind gets the same address (`passes.rs:306-317`, entries are never removed from `SIGNATURES`). Low.
- **Draws counted by `ExecuteIndirect` count once per call**, not per indirect draw (`passes.rs:381`). By design, but "draws per pass" undercounts indirect-heavy passes. Low.
- **Depth-layout changes are not modelled** (stated in `passes.rs:26-30`). Low.

## How it could be improved
1. **Fix the single-range handle arithmetic** [maintainability]: multiply by the RTV descriptor increment (or compare only the first handle and the count). Impact low, effort small.
2. **Lighter counting** [maintainability]: replace the per-list `Mutex` with a per-thread `RefCell` keyed by list (a list is recorded by one thread at a time), so diagnostics builds perturb timing less. Impact low-medium (more trustworthy diagnostic timings), effort medium.
3. **Use the report to merge our own barriers** [low-end] [stutter]: the "our wait before/between/after a copy" causes point at barriers the layer adds itself. Batching copies so one wait covers many would reduce barrier count on native D3D12 as well (fewer GPU idle bubbles on a GPU-bound RTX 2070). Impact medium, effort medium (in `barriers.rs`/`host.rs`).
4. **Model a native-driver view** [maintainability]: on Windows, count "barrier groups between draws" rather than vkd3d passes, which matches what costs time on NVIDIA. Impact low, effort medium.

## Related
- [[larp-gpu - barriers (GPU sync and texture layouts)]]
- [[larp-gpu - passrec (pass recorder)]]
- [[larp-gpu - queue and queues (command queues, submission routing)]]
- [[larp-gpu - draw (draw calls, indirect and fixed-function state)]]
- [[larp-gpu - draw (overview)]]
