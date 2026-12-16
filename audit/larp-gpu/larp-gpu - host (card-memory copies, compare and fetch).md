---
crate: larp-gpu
files:
  - crates/larp-gpu/src/host.rs lines 4122-4818 (of 19951)
  - crates/larp-gpu/src/host/card_compare_tests.rs (140 lines)
lines: 837
tags: [audit, audit/larp-gpu, topic/gpu-memory, topic/copy-back, topic/compute-shaders]
aliases: [CardWork, card copies, copies in the card's memory, card compare, CARD_COMPARE_WIDE, CARD_FETCH, inflight fetch, fetch inside flights, INFLIGHT_FETCH_BYTES, INFLIGHT_SLOT, tickets, CardPlan, CardRange, CardCompares, heap scatter, LARP_HEAP_SCATTER, HEAP_SCATTER_HLSL, root_signature_from_params, card_compare_root_signature, copy back, GPU writes to game memory]
---
# Copies in the card's memory: the compare pass and the in-flight fetch

**In one paragraph:** On the Xbox, the CPU and GPU share one pool of memory, so when a shader writes a buffer the game's CPU code can read the result directly. On a PC the GPU has its own video memory, so Overproof keeps **host copies** of game buffers on the card and must bring back to system RAM whatever the GPU changed. Copying everything back every frame would be far too slow, so this part of `host.rs` does it cleverly: after a submission's shaders run, a small **compute shader hashes each 64 KiB piece** of the declared ranges and compares it with the hash from before; only pieces whose hash changed are copied back. A second shader (**CARD_FETCH**) copies the changed pieces straight into a CPU-visible buffer inside the same submission, so the CPU does not need a separate wait and copy afterwards. There is also an optional "heap scatter" compute shader that uploads the fed descriptor heap with the GPU instead of the copy queue.

## At a glance
| | |
|---|---|
| Job | GPU-side change detection (hash compare) and in-flight read-back of card-memory copies of game buffers; optional heap scatter upload |
| Runs on | Recorded by the submitting thread under the submission lock; read by the relay (landing) thread when a submission finishes |
| Hot path? | Yes: once per submission that declares GPU writes to card copies; one compute dispatch per range |
| Depends on | [[larp-gpu - shadow]] (Shadow, CardSpan, card_merge_relay), [[larp-gpu - host (submission, flights and the relay)]] (`late`, `meet`, `QUEUE_ORDER`), [[larp-gpu - host (host list fields, scratch memory and depth twins)]] (`compile`) |
| Used by | `Host::card_before`, `Host::relay_card_back`, `Host::card_done` (later in `host.rs`) |

## How it works

### `CardWork` and `CardInflight` (`host.rs:4122-4179`)
`CARD_WORK` (a mutex, `host.rs:4179`) holds:
- `sync`: spare lists that, **before** a submission's lists, push what changed on the CPU side of card copies up to the card. Each in-flight submission takes its own and returns it when done, because submissions are sent ahead.
- `check`: spare lists for the compare that runs **after** the submission's lists.
- `fetch`: a list that copies flagged pieces down (the old way).
- `root`, `pso`: compare shader's root signature and pipeline.
- `differs`: a CPU-mapped buffer, one 32-bit word per compared piece, 1 if the piece changed.
- `fetched`: where pieces are copied to in the old way.
- `taken`, `out`: dwords of `differs` taken by plans not yet read; plans not yet done.
- `inflight`: `CardInflight` (`host.rs:4151-4173`): the fetch shader's root and pipeline, a `table` (dword 0 is a ticket counter, then one entry per piece), the `fetched` slots buffer, `landed` (all tickets below it belong to landed flights, so their slots may be reused), and `brought` (pieces already brought the old way, to avoid merging stale slot data over them).

### Root signature helpers (`host.rs:4181-4266`)
`root_param_constants`, `root_param_descriptor`, `root_signature_from_params` build root signatures in code (not embedded in HLSL) because Wine's vkd3d-shader drops `[RootSignature(...)]`. `card_compare_root_signature`: 6 constants, one SRV, two UAVs. `card_fetch_root_signature`: 8 constants, one SRV, three UAVs.

### Optional heap scatter (`LARP_HEAP_SCATTER`, `host.rs:4268-4460`)
An alternative way to upload the "fed graphics heap" (the descriptor heap the layer keeps on the card): instead of many `CopyBufferRegion` calls on the copy queue, a compute shader (`HEAP_SCATTER_HLSL`) reads a table of (source offset, destination offset, length) entries and copies 64 dwords at a time per group.
- Off unless `LARP_HEAP_SCATTER` is `1/on/true/yes` (`host.rs:4358-4364`).
- `HeapScatter::init` (`host.rs:4367-4411`) compiles the shader (cs_5_1), makes root signature, pipeline and a fence. Logs whether it is ready.
- `signal` / `before_heap_copy` (`host.rs:4415-4438`): if a later drain falls back to the copy queue, the copy queue waits for the scatter fence, so the last writer still wins.
- `acquire` (`host.rs:4440-4459`): reuses an entries buffer whose submission has finished and is large enough, otherwise makes one (256 KiB granularity), pruning when there are 8 or more.
- `checked_scatter_range` (`host.rs:4308-4316`) rejects entry ranges whose 32-bit byte offsets would overflow (`MAX_SCATTER_ENTRIES`), falling back to copies.

### The compare shader (`CARD_COMPARE_WIDE`, `host.rs:4462-4552`)
- One group of 64 threads per 64 KiB piece. Each thread hashes every 64th 16-byte step of the piece with a multiply-xor mix; the 64 partial hashes are summed by thread 0 from shared memory.
- Mode 0: store hashes (first time). Mode 1: compare with stored and write 1/0 into `differs`. Mode 2: compare and then store.
- The comment records why it is "wide": one thread per piece made 4,096 sequential loads and a pass took milliseconds regardless of size.
- Known shortcut (`host.rs:4489-4490`): the final mix is not one-to-one, so a change could in theory hash the same (very unlikely; it would mean a changed piece is not copied back).
- If the shader fails to compile, card copies are turned off (`make_card_work`, elsewhere).

### Fetch inside flights (`inflight_fetch`, `CARD_FETCH`, `host.rs:4554-4702`)
- `inflight_fetch()` is simply `late()` (`host.rs:4581-4583`), on unless `LARP_GPU_TIMING` is set.
- Why (`host.rs:4557-4580`): previously the landing thread fetched changed pieces with its own list on the busy graphics queue; on an RTX 3070 Laptop that thread waited 140.9 ms a frame for fetches. With the fetch inside the same list as the compare, an RTX 5090 run merged 1,446 pieces (89 MB) a frame with no separate fetch; relay waits fell from 78.8 ms to 0 and frames from 255-310 ms to 210-232 ms.
- `CARD_FETCH` shader: per piece, thread 0 checks `differs`; if set it takes a **ticket** with `InterlockedAdd` on `table[0]`, writes it to the table, and if `ticket - landed < slots` the group copies the piece into slot `ticket % slots` of `fetched`.
- `INFLIGHT_FETCH_BYTES` = 64 MiB (`host.rs:4588`), `INFLIGHT_SLOT` = 64 KiB + 16 bytes (`host.rs:4593`). `inflight_slots` rounds to a power of two (1,024 slots for 64 MiB) so `ticket % slots` stays continuous when the 32-bit counter wraps (`host.rs:4602-4605`). `inflight_gets_slot` is the same check on the CPU (`host.rs:4629-4631`). `INFLIGHT_NONE` = 0xFFFFFFFF marks "not flagged" (`host.rs:4608`). `inflight_piece_from` (`host.rs:4615-4619`) gives where a piece starts within its slot.
- If a flight's flagged pieces do not get slots, the landing falls back to the old fetch.

### Plans and joined compares (`CardRange`, `CardPlan`, `CardCompare`, `CardCompares`)
- `CardRange` (`host.rs:4710-4719`): one declared range of a card copy in a submission, with its span (first piece, pieces, skew), its dword in `differs`, and whether it is compared (else every piece is fetched).
- `CardPlan` (`host.rs:4722-4741`): all ranges of a submission, the compare list, the copies synced (kept alive), the lists used, the send number (`sent_as`), whether the fetch is inside the flight, and the `landed` value the fetch was told.
- `CardCompare` / `CardCompares` (`host.rs:4746-4814`): joins ranges of the same buffer and skew that touch or overlap into **one dispatch**, so a buffer with thousands of tiny declared writes (e.g. 4,096 writes every 256 bytes in issue larpcity/larp#3392) becomes one compare and one fetch. `add` refuses (returns `None` and the range is fetched whole) if not a "twin" (no compare available), empty, past 65,535 pieces, or if it would overflow the results buffer; it never partially reserves.
- `CARD_PASSES` (`host.rs:4707`): counts hash passes, pieces hashed and compare passes per frame line.

## File by file
- **`host.rs` lines 4122-4818**: `CardWork`, `CardInflight`, root signature helpers, heap scatter (shader, `HeapScatter`, range check and its test module `scatter_range_tests` at `host.rs:4318-4336`), the compare shader, fetch shader and its slot arithmetic, `CardRange`, `CardPlan`, `CardCompare`, `CardCompares`, and the `mod card_compare_tests;` declaration (`host.rs:4816-4817`).
- **`host/card_compare_tests.rs`** (140 lines): tests of `CardCompares::add`: disjoint writes at two densities share one run (`disjoint_writes_share_one_compare_and_fetch_run`); a per-byte reference shows that joined runs flag exactly the right pieces and slot offsets, across skews 0, 1, 15, 16 and 65,535 (`shared_flags_and_slot_offsets_match_individual_byte_declarations`); different buffers, skews or submissions never share flags; a fallback never partially reserves or extends a run; overflow of piece numbers or result addresses falls back without wrapping. It also uses `join_ranges` (defined later in `host.rs`).

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `CardWork`, `CARD_WORK` | `host.rs:4122`, `host.rs:4179` | Shared lists, pipelines and buffers for card copies |
| `CardInflight` | `host.rs:4151` | Ticketed slots for the in-flight fetch |
| `root_signature_from_params` | `host.rs:4216` | Root signature without HLSL attributes (Wine-safe) |
| `HEAP_SCATTER_HLSL`, `HeapScatter` | `host.rs:4268`, `host.rs:4346` | Optional GPU upload of the fed heap |
| `checked_scatter_range` | `host.rs:4308` | Overflow guard |
| `CARD_COMPARE_WIDE` | `host.rs:4492` | Hash-and-compare compute shader |
| `inflight_fetch` | `host.rs:4581` | Whether fetch runs inside flights |
| `CARD_FETCH` | `host.rs:4647` | In-flight fetch compute shader |
| `inflight_slots`, `inflight_gets_slot`, `inflight_piece_from` | `host.rs:4602-4619` | Slot arithmetic |
| `CardRange`, `CardPlan` | `host.rs:4710`, `host.rs:4722` | Per-submission plan |
| `CardCompares::add` | `host.rs:4781` | Join ranges into one dispatch |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `LARP_HEAP_SCATTER` | off | `1/on/true/yes`: upload the fed heap with a compute shader on the graphics queue instead of copy-queue copies | `host.rs:4361` |
| `LARP_GPU_TIMING` | unset | Set: turns off `late()` and so the in-flight fetch | via `late()` |
| `INFLIGHT_FETCH_BYTES` | 64 MiB | System-RAM buffer for in-flight fetched pieces | `host.rs:4588` |
| Piece size | 64 KiB | Compare and fetch granularity | `host.rs:4462-4465` |
| Heap scatter entry buffers | 256 KiB steps, prune at 8 | Upload memory for scatter tables | `host.rs:4447-4451` |

## Log messages
- `heap scatter: compute shader ready (replaces batched CopyBufferRegion for fed heap)` (info).
- `heap scatter: unavailable, falling back to copy queue` (warn).
- Fatal: `heap scatter could not be followed by a signal (...)`, `the copy queue could not wait for heap scatter (...)`.

## Performance
- The compare costs one dispatch of 64 threads per compared 64 KiB piece per submission; on an RTX 2070 this is small but not free when many megabytes are declared each frame. The real win is avoiding copying unchanged memory back over PCIe.
- The in-flight fetch removes a CPU wait per landing, which the comments measured at tens of milliseconds per frame. For the owner's GPU-limited PC this mostly helps by not leaving the GPU idle while the CPU waits.
- 64 MiB of mapped system RAM for slots (plus 64 KiB+16 per slot granularity). Free on a 64 GB PC.
- Heap scatter moves upload work from the copy queue onto the graphics queue; on a GPU-limited card that **adds** graphics work, so leaving it off is probably right for the owner **(unsure; not measured on Turing)**.

## Risks, bugs and oddities
- Hash collisions (`host.rs:4489-4490`): a real change that hashes the same would not be copied back, giving stale data to the game. Extremely unlikely with a 128-bit sum; low.
- Ticket 0xFFFFFFFF equals `INFLIGHT_NONE`; once every 2^32 tickets a flagged piece copies nothing and the landing falls back (documented at `host.rs:5352-5353`). Harmless.
- `CardCompares::new` caps capacity at `u32::MAX/4` dwords; fine.
- `HeapScatter::acquire` prunes only buffers that are finished **and** too small; big finished ones stay forever (at most 8 kept before pruning). Low.

## How it could be improved
1. **[low-end]** Let the compare skip pieces the CPU knows were not in any shader's declared write range more tightly (smaller pieces, e.g. 16 KiB, for sparse writes) so less is hashed and fetched. Impact medium, effort medium.
2. **[low-end]** Make `INFLIGHT_FETCH_BYTES` adapt: log how often slots overflow (`INFLIGHT_STATS[2]`) and grow automatically when they do. Impact low, effort small.
3. **[low-end]** Run the compare on the compute queue when the graphics queue is the bottleneck (the owner's case), so it overlaps with drawing. Needs care with ticket ordering (`meet` already orders compares). Impact medium, effort large.
4. **[maintainability]** Move the HLSL strings to `.hlsl` files compiled at build time; avoids run-time FXC compiles and makes the shaders readable. Impact low, effort small.

## Related
- [[larp-gpu - host (submission, flights and the relay)]]
- [[larp-gpu - shadow]]
- [[larp-gpu - heapfeed]]
