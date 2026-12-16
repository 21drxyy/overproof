---
crate: larp-gpu
files:
  - crates/larp-gpu/src/cardzones.rs (1025 lines)
lines: 1025
tags: [audit, audit/larp-gpu, topic/profiling, topic/diagnostics, topic/gpu-time]
aliases: [GPU timing, card times, GPU profiler, timestamps, Tracy GPU zones, LARP_CARD_TIMES, LARP_SHADER_NAMES, between lists, behind a wait for the copy queue, heaviest forty, which shader is slow]
---
# Where the card's time goes (cardzones, LARP_CARD_TIMES)

**In one paragraph:** This is VODKA's built-in GPU profiler. With `LARP_CARD_TIMES` set (or with the Tracy profiler connected in a profiler build), every GPU command list VODKA records gets **GPU timestamps** at its start and wherever the work changes kind (a new set of render targets, a new compute program, a new pipeline, VODKA's own work, the game's next render phase). When the list finishes on the GPU, the times between timestamps are summed by name and queue, and every report prints the **40 heaviest kinds of GPU work in milliseconds per frame**, the **30 heaviest pixel shaders**, and how much time the GPU queues sat idle **between lists**, broken down by why (waiting for the copy queue, for the other queue, not yet sent). On a GPU-limited PC like the owner's, this is the tool to find what eats the frame. Off, it costs nothing.

## At a glance
| | |
|---|---|
| Job | GPU time measurement by kind of work, per queue |
| Runs on | Recording threads (`mark`, `close`), the thread that lands finished flights (`landed`), the frame report (`report`) |
| Hot path? | Only when on: then a timestamp per kind change, up to 4,095 per list |
| Depends on | `crate::host` (`HostList`, `queue_clock`), `larp_tracy`, `crate::pipeline::host` (names), `crate::framewaits`, `crate::tablefill`, `crate::descriptor::stage::ways` (their reports) |
| Used by | `crate::host` list recording and submission; [[larp-gpu - heapfeed (fed graphics heap)]] (`times()` for the `lie` line) |

## How it works
1. **On or off** (`times`, `cardzones.rs:108`): `LARP_CARD_TIMES` set and not `0`. `on()` is also true in Tracy client builds (`larp_tracy::ON`).
2. **Marks** (`mark`, `cardzones.rs:272`): before work of a new kind is recorded, a key (work kind XOR the title's phase name) is compared to the list's last; on change, pending barriers are flushed and `EndQuery(TIMESTAMP)` is recorded (`marked`, `cardzones.rs:291`). Each list gets its own query heap and mapped read-back buffer (`stamps`, `cardzones.rs:235`; counted in the `Diagnostics` pool), sized 255 marks for Tracy or 4,095 with the sums on (`limit`). Marks past the limit are counted as "not taken (list full)".
3. **Close** (`close_on`, `cardzones.rs:332`): one last timestamp and a `ResolveQueryData` into the read-back buffer. One close in 8 (`PROBE_EVERY`) resolves twice with a timestamp between, to measure the read-back's own cost.
4. **VODKA's own lists** (`layer`, `layer_close`, `layers_before`, `layer_prepend`, `layers_sent`, `layers_landed`, `cardzones.rs:408-620`): uploads, texture events, copy-backs, the present copy etc. each become one named zone, ordered by where they run in the submission.
5. **Landing** (`landed_on`, `cardzones.rs:667`): when the GPU has finished, the timestamps are read from the mapped buffer. With sums on, each stretch is added to `SUMS[queue][name]` and the list's span is recorded; with Tracy connected, zones are sent to the GPU rows.
6. **Gaps between lists** (`between`, `cardzones.rs:820`): sorted spans per queue; each idle gap is classed as between lists of one submission, before a submission was sent (the CPU was late), or after it was sent but not begun, split by the waits put on the queue (`behind`: copy queue, other queue, relay fetch, `cardzones.rs:456-472`) and whether the submission was sent less than 1 ms before.
7. **Report** (`report`, `cardzones.rs:873`): per queue ms a frame, the 40 heaviest names (ms a frame, stretches a frame, longest), the gap classes, the read-back cost, on the graphics queue the 3 kinds of work most often followed by "had and not begun" gaps, the 30 heaviest draws by last-stage program, then the frame-waits, table-fill and descriptor-way reports.
8. **Names** (`pipeline`, `program`, `cardzones.rs:990-1025`): a pipeline is named by its shader stages; `LARP_SHADER_NAMES` (a file of `hash<TAB>name` lines) gives human names.
9. The copy queue's lists are never timestamped: under vkd3d-proton on NVIDIA that stopped the GPU at the third frame (`cardzones.rs:45-55`).

## File by file
- **`cardzones.rs`** (1025 lines): the switch, marks and stamps, list close, layer lists, waits and sending, Tracy rows, landing and sums, the gap analysis, the report, and pipeline/program naming. No tests.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `times` / `on` | `cardzones.rs:108`, `:124` | Switches |
| `mark`, `own`, `marked` | `cardzones.rs:272`, `:286`, `:291` | Timestamp on kind change |
| `close`, `close_on` | `cardzones.rs:324`, `:332` | Final timestamp and resolve |
| `layer` ... `layers_landed` | `cardzones.rs:408-620` | VODKA's own lists |
| `behind`, `sending`, `Sending` | `cardzones.rs:468`, `:518`, `:491` | Why a queue waited |
| `landed`, `sum`, `between` | `cardzones.rs:659`, `:730`, `:820` | Reading and summing |
| `report` | `cardzones.rs:873` | The per-frame report |
| `pipeline`, `program` | `cardzones.rs:990`, `:1007` | Names |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `LARP_CARD_TIMES` | off | Any value but empty/`0` turns on timestamps and the report | `cardzones.rs:116-120` |
| `LARP_SHADER_NAMES` | none | Path to a `hash<TAB>name` file for readable names | `cardzones.rs:1007-1019` |
| `limit()` | 255 (Tracy) / 4095 (sums) | Marks per list | `cardzones.rs:136-138` |
| `PROBE_EVERY` | 8 | One close in 8 measures its read-back | `cardzones.rs:361` |
| `SENT_LATE_MS` | 1 ms | "Sent just ahead" threshold | `cardzones.rs:811` |

## Log messages
- "the card's time by what ran (LARP_CARD_TIMES), per frame over N frames: graphics queue X ms in K kinds, compute queue ... the heaviest as ms a frame ...; the draws of all pipelines by their last stage's program ..." (info): the main output. Compare the graphics queue ms with the frame time to confirm GPU-limited.
- "the time submissions stood sent and not begun (LARP_CARD_TIMES), per frame ..., by the waits put on their queue ahead of them: ..." (info): includes "behind a wait for the copy queue", the cost of [[larp-gpu - heapfeed (fed graphics heap)]] uploads.
- "card time zones: none for this queue; its clock could not be read against ours" (warn).

## Performance
- Off: one cached flag check per call.
- On: up to 4,095 timestamps per list and a 64 KiB read-back buffer plus query heap **per list**, and the timestamps are written inside render passes on vkd3d-proton (`cardzones.rs:62-66`). Expect measurable GPU and memory overhead; do not leave it on for normal play on an 8 GB card.

## Risks, bugs and oddities
1. **A stretch includes everything until the next mark** (clears, copies, barriers, VODKA's work), so a name can be blamed for its neighbours' time (`cardzones.rs:65-68`). By design. Low.
2. **Per-list query heaps are never shrunk** when the sums turn on mid-run (they cannot; the switch is read once). Low.
3. **No tests.** Low.

## How it could be improved
1. **A "light" mode** with only per-pass marks (255 per list) and a once-a-second summary, cheap enough to leave on while testing settings. **[maintainability] [low-end]** Impact medium, effort small.
2. **Ship a `LARP_SHADER_NAMES` file** for the common heavy shaders (lighting, DLSS RR inputs, shadows) so the owner can read the report. **[maintainability]** Impact medium, effort medium.
3. **Show the top 5 GPU costs on the performance overlay** when on. **[low-end]** Impact medium, effort medium.

## Related
- [[larp-gpu - heapfeed (fed graphics heap)]]
- [[larp-gpu - host (submission and presents)]]
- [[larp-gpu - allocators (command allocators)]]
- [[00 Start here]]
