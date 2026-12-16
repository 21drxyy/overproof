---
crate: larp-gpu
files:
  - crates/larp-gpu/src/query.rs (865 lines)
lines: 865
tags: [audit, audit/larp-gpu, topic/queries, topic/occlusion, topic/pop-in]
aliases: [query heap, occlusion query, BeginQuery, EndQuery, ResolveQueryData, query segments, old answer, a million samples, query chunks, timestamp query, pipeline statistics]
---
# Query heaps and the game's occlusion queries

**In one paragraph:** Games ask the GPU "how many pixels of this object would be visible?" with **occlusion queries**, then skip drawing things that are hidden (e.g. lights or objects behind buildings). This module implements the console's query heaps and runs the game's occlusion queries as real PC GPU queries. The console lets the game nest queries; PC D3D12 (and Vulkan under Proton) allows only one active occlusion query at a time, so Overproof splits time into **segments**: every Begin or End closes the current host query and opens a new one, and each segment's pixel count is added to every game query that was open during it. Whenever a query cannot be counted, the answer is "1 million samples" (`OLD`) so the object is always treated as visible: safe (no missing objects) but it means hidden things get drawn. Only occlusion queries are answered; timestamp and statistics queries are counted but ignored.

## At a glance
| | |
|---|---|
| Job | Create console query heaps; translate nested occlusion queries into sequential host segments; deliver answers into the game's buffer after the list has run |
| Runs on | Recording threads (Begin/End/draw notifications), submission (close/resolve), completion (landing answers) |
| Hot path? | Moderately: `drawn()` is called per draw but returns after one atomic load when no query is open (`query.rs:536`) |
| Depends on | [[larp-gpu - host (submission and presents)]] (`HostList`, `defer_write`), [[larp-gpu - queue]] (`Written::Own/Add/Answer` landing), [[larp-gpu - hostmem]] (ReadBack pool) |
| Used by | [[larp-gpu - list]] (BeginQuery/EndQuery/ResolveQueryData, cuts), [[larp-gpu - draw]] (`drawn`, `outside` for the layer's own draws), [[larp-gpu - device, DXGI and console objects]] (`create`) |

## How it works
1. **Heap creation** (`create`, `query.rs:100-118`): one `Answers` entry per query, each two atomics: the answer (starts at `OLD` = 1,048,576) and a diagnostics "pending" word (`query.rs:56-68`).
2. **Begin** (`begin`, `query.rs:460-498`): ignores non-occlusion types. Ends the current host segment, removes a duplicate open query (begun twice), refuses more than 64 open queries per list (answer `OLD`), pushes an `Open` record, begins a new segment.
3. **Segments** (`begin_segment` / `end_segment`, `query.rs:333-378`): host query slots come from **chunks** of 512 (an `ID3D12QueryHeap` + a mapped readback buffer of 512 x 8 bytes, `chunk()`, `query.rs:410-457`). Chunks are pooled (max 32 idle, `MAX_POOLED_CHUNKS`, `query.rs:236-284`) and can be pre-warmed at startup (`prewarm`). If no chunk can be made, open queries are marked `lost`.
4. **Draws** (`drawn`, `query.rs:535-558`): each open query counts draws and draws that actually reached the host. A query whose draws were all dropped (e.g. pipeline not compiled yet) gets `OLD` (`finish`, `query.rs:383-407`).
5. **End** (`end`, `query.rs:501-530`): ends the segment, schedules deferred writes: answer := 0, then `+=` each segment's count from the readback memory (`flush`, `query.rs:319-330`). An End without a Begin on this list gets `OLD`.
6. **The layer's own draws** (`outside`, `query.rs:563-570`) are fenced out of segments so they never inflate the game's counts.
7. **List cuts** (`hand_over` / `take_over`, `query.rs:575-599`): when a game list is split where it waits for a memory value, open queries continue in the next part.
8. **Close** (`close`, `query.rs:610-639`): ends the segment, gives still-open queries `OLD`, and records `ResolveQueryData` for every used chunk.
9. **Resolve and landing**: the game's `ResolveQueryData` maps to the answers' addresses (`resolved`, `query.rs:145-157`); after the resolving list runs, `landed` reads the value to store into the game's buffer (`query.rs:162-181`).
10. **Reset** (`reset`, `query.rs:642-652`): slots freed, chunks returned to the pool.

## File by file
- **`query.rs`** - all of the above, diagnostics counters and the report line. Tests: chunk pool reuse only after reset and allocation outside the lock; prewarm bounds; failed warmup retry and dropping excess unlocked; empty reset; draining open queries keeps the vector allocation.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `OLD` | `query.rs:42` | 1,048,576: "visible" fallback answer |
| `create` | `query.rs:100` | Device method: query heap |
| `begin`, `end`, `drawn`, `outside` | `query.rs:460-570` | Query tracking during recording |
| `OnList`, `Queries`, `Open`, `Chunk` | `query.rs:192-304` | Per-list state |
| `hand_over`, `take_over`, `close`, `reset` | `query.rs:575-652` | List lifecycle |
| `resolved`, `landed` | `query.rs:145`, `:162` | Delivering answers |
| `prewarm` | `query.rs:282` | Optional chunk pool warm-up |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `CHUNK` | 512 | Host slots per query heap chunk | `query.rs:184` |
| `OPEN_MOST` | 64 | Max nested open queries per list | `query.rs:188` |
| `MAX_POOLED_CHUNKS` | 32 | Idle chunks kept | `query.rs:236` |
| Prewarm count | set by caller | Chunks made at gameplay start | `query.rs:282` |
No environment variables in this file.

## Log messages
- `query heap: created` (debug, with description).
- `occlusion queries: no host query heap, the title's queries answer a million samples` (warn, once) - occlusion culling effectively disabled; everything drawn.
- Diagnostics: `occlusion queries on the host, per frame: ...` (debug report line, `query.rs:806-843`).

## Performance
- GPU: occlusion queries themselves are cheap on NVIDIA; splitting into many segments adds a few query begin/ends per nesting change.
- The `OLD` fallback means **hidden objects are drawn** whenever a query cannot be counted (no slot, all draws dropped, open at close, ended on another list). On a GPU-limited RTX 2070 that is wasted GPU time; diagnostics builds count how often each case happens.
- Readback chunks are 4 KB each in system memory; negligible.

## Risks, bugs and oddities
1. **Queries that span lists get `OLD`** (`query.rs:510-514`, `query.rs:618-625`): if the game begins in one list and ends in another, the object is always drawn. Correct-but-costly. Medium (frequency unknown in release; diagnostics counts it).
2. **Answers arrive one list late**: results are written when the list has run; the game reads them later anyway (console behaviour is similar). Low.
3. Timestamp and pipeline-statistics queries are ignored (`query.rs:462-464`); if the game times its own GPU passes for dynamic resolution, it gets nothing useful. **(unsure)** whether the game relies on them. Medium.
4. Chunk pool can grow per list without bound while a list is not reset (`query.rs:353-363`), limited by game behaviour. Low.

## How it could be improved
1. **Log a once-per-minute release-build counter of `OLD` answers** (no slot / dropped draws / cross-list), so players can see if occlusion culling is mostly failing. **[low-end] [maintainability]** Impact medium, effort small.
2. **Support cross-list queries** by carrying segment slots in the queue order instead of answering `OLD`, recovering culling savings. **[low-end]** Impact medium, effort medium-large.
3. **Implement timestamp queries** with real host timestamps (and frequency) - also the basis for GPU frame time in the F9 panel. **[low-end]** Impact medium, effort medium.
4. Prewarm a few chunks by default at gameplay start to avoid driver allocations mid-frame (`prewarm` exists). **[stutter]** Impact low, effort small.

## Related
- [[larp-gpu - device, DXGI and console objects]]
- [[larp-gpu - list]]
- [[larp-gpu - draw]]
- [[larp-gpu - overlay perf (F9 performance panel)]]
