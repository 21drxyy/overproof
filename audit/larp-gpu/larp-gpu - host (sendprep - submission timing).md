---
crate: larp-gpu
files:
  - crates/larp-gpu/src/host/sendprep.rs (908 lines)
lines: 908
tags: [audit, audit/larp-gpu, topic/frame-submission, topic/cpu-gpu-overlap, topic/low-end]
aliases: [send as prepared, sendprep, split submissions, LARP_SEND_AS_PREPARED, LARP_SEND_AS_PREPARED_PARTS, LARP_SEND_AS_PREPARED_MIN_WEIGHT, submission splitting, cut bounds, groups per frame, ms gained per frame]
---
# Send as prepared: splitting a big game submission so the GPU starts sooner

**In one paragraph:** When the game submits many command lists in one call, Overproof normally prepares all of them on the CPU (copies, refreshes, uploads) and only then sends them to the GPU. While that preparation runs, the GPU may have nothing to do. "Send as prepared" cuts such a big call into two or three **groups** at safe points, and sends each group as soon as it is prepared, so the GPU can start on the first group while the CPU prepares the next. It only cuts where it can prove a later group's preparation does not change what an earlier group reads and does not read what an earlier group's GPU work will write.

## At a glance
| | |
|---|---|
| Job | Decide whether and where to split a multi-list game submission; send groups through the normal relay path; count and log results |
| Runs on | The game thread that calls the queue's submit (`crate::queue`'s `submit_cut`), under the game queue lock and the host submission lock |
| Hot path? | Yes, called for every multi-list submission; a cheap pre-check (`quick_weight`) skips most calls |
| Depends on | [[larp-gpu - host (submission, flights and the relay)]] (`line`, `touches_other`, `join_ranges`, `Step`), [[larp-gpu - host (Host methods - submit, queue order and crash data)]] (`execute_late_group`), [[larp-gpu - list]], [[larp-gpu - copyback]] |
| Used by | `crate::queue` (`submit_cut`), hooks called from `Host::submit` (`begin`, `prepared`, `blocked`, `sent`) |

## How it works
1. **Mode** (`mode`, `sendprep.rs:47-71`): `LARP_SEND_AS_PREPARED` unset or anything else = live (on); `0`/`off` = off; `report` = plan and time cuts but submit once. Logged once (`send as prepared: ...`).
2. **Entry** (`execute`, `sendprep.rs:531-629`): returns `false` (caller submits normally) when off, fewer than 2 lists, or `quick_weight` below the minimum. Weight = number of steps + one per 64 KiB copied (`quick_weight`, `sendprep.rs:342-366`), with early exit.
3. **Minimum weight** (`min_weight`, `sendprep.rs:30-41`): 512 on CPUs with 16 or fewer logical threads (so on the owner's 12-thread 5600G), 256 otherwise; `LARP_SEND_AS_PREPARED_MIN_WEIGHT` overrides. Comment: avoids over-splitting into 10-12 submits a frame when CPU-bound.
4. **Parts** (`parts`, `sendprep.rs:84-98`): 2 groups on 12 or fewer threads (the owner's case), 3 above; `LARP_SEND_AS_PREPARED_PARTS` (clamped 2-3). Targets: half/half, or a quarter, a quarter and a half.
5. **Planning** (`plan_with` / `plan_in`, `sendprep.rs:374-422`), with the submission lock held: refuse if a list appears twice (`CUT_TWICE`); summarise each game list's host lists (`summary`, `sendprep.rs:187-247`: weight, whether any `Run` step, what it reads by kind, what it writes, title memory its buffer copies write, textures written); setup syncs count as `run` so they stay in the first group.
6. **Cut choice** (`cut_bounds_with`, `sendprep.rs:433-494`): walk boundaries; at each target weight check the rest is "closed" against the prefix (`rest_reason`, `sendprep.rs:277-304`): no `Run`, no later title write over an earlier read, no later refresh/fill/host read/copy meeting an earlier write. Up to `MAX_TRIES` = 4 failed boundaries, then the rest is one group. If no cut was found: fallback. If a texture read-back will be copied (`copyback::buffers::will_copy`), keep the call whole but still submit it here under the lock (`Cuts::Whole`), because the game reads exposure targets without waiting (issue CUWF #1048).
7. **Send**: each group is detached and sent with `execute_late_group`, keeping the submission lock across groups so other queues cannot slip work between them (`sendprep.rs:609-617`).
8. **Hooks in `Host::submit`**: `begin` (`sendprep.rs:632`), `prepared` per list (`sendprep.rs:645`), `blocked` counts when a later group still had to wait for flights (`sendprep.rs:661-672`), `sent` checks group order (fence values must rise) and, in diagnostics, re-checks the cut against the actual writes including card copies (`check_sent`, `sendprep.rs:731-756`).
9. **Log** every 5 s (`line_due` / `say`, `sendprep.rs:759-819`).

## File by file
- **`host/sendprep.rs`** (908 lines): everything above plus tests (`sendprep.rs:821-907`): only heavy batches split at list boundaries; a read-back cancels cuts only for splittable calls; the read-back veto keeps the submission instead of returning it; a delayed cut consumes all reached targets; duplicate lists keep one submission; planner storage is reused without carrying state; cuts with a dependency in either direction are rejected.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `mode`, `min_weight`, `parts` | `sendprep.rs:47`, `sendprep.rs:30`, `sendprep.rs:84` | Settings |
| `Summary`, `summary` | `sendprep.rs:165`, `sendprep.rs:187` | What a list reads/writes at submission |
| `Prefix`, `rest_reason` | `sendprep.rs:251`, `sendprep.rs:277` | Is a cut safe |
| `Cuts`, `cut_bounds_with` | `sendprep.rs:307`, `sendprep.rs:433` | Choose cuts |
| `quick_weight`, `plan_in` | `sendprep.rs:342`, `sendprep.rs:385` | Cheap pre-check; full plan |
| `execute` | `sendprep.rs:531` | Entry point |
| `begin`, `prepared`, `blocked`, `sent` | `sendprep.rs:632-727` | Hooks from `Host::submit` |
| `line_due`, `say` | `sendprep.rs:759`, `sendprep.rs:780` | 5-second log |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `LARP_SEND_AS_PREPARED` | live (on) | `0`/`off` disables; `report` only measures | `sendprep.rs:50` |
| `LARP_SEND_AS_PREPARED_PARTS` | 2 on 12 threads or fewer, else 3 | Max groups (2-3) | `sendprep.rs:92` |
| `LARP_SEND_AS_PREPARED_MIN_WEIGHT` | 512 on 16 threads or fewer, else 256 | Minimum weight to split | `sendprep.rs:33` |
| `MAX_TRIES` | 4 | Failed boundaries before giving up | `sendprep.rs:44` |

## Log messages
- `send as prepared: each group of a submission goes to the queue once prepared` / `... groups planned and timed, behaviour unchanged` (info, once).
- **`send as prepared (LARP_SEND_AS_PREPARED=1) last N s: frames= calls= split_calls= ... ms_gained_per_frame= ... must be zero: order_violations= sent_with_unsent_dependency=`** (info, every 5 s). `ms_gained_per_frame` is how far ahead early groups reached the queue. The two "must be zero" counters should stay 0; non-zero means a bug.
- `send as prepared (...): order_violations: ...` / `sent_with_unsent_dependency: ...` (warn, first 40).

## Performance
- Helps most when the GPU would otherwise idle during long CPU preparation. On the owner's GPU-limited PC the GPU is usually busy anyway, so the gain is smaller, but splitting still reduces latency of the first work.
- Each extra group is an extra `ExecuteCommandLists` and fence signal; the 2-group default on 12-thread CPUs limits that.
- Planning locks each list's deferred mutex and the line once; `quick_weight` avoids this for most small calls.

## Risks, bugs and oddities
- Correctness rests on `rest_reason` covering every way a later preparation can interfere; diagnostics builds re-check (`check_sent`), release builds only count `order_violations`. Medium risk if steps gain new kinds.
- `Cuts::Whole` submits under the planning lock even though no split happens; intended to avoid lock release races (`sendprep.rs:553-558`).
- `min_weight`/`parts` read `effective_frame_threads()` once; if `larp-hle` sets frame threads after the first call, the defaults use `available_parallelism` instead **(unsure of call order)**.

## How it could be improved
1. **[low-end]** Use the card clock's "card idle behind us" figure to enable splitting only when the GPU actually idles during preparation; on GPU-bound frames, skip it to save submission overhead. Impact low-medium, effort small.
2. **[stutter]** Show `ms_gained_per_frame` and `later_groups_waited_for_flights` in the overlay's advanced view. Impact low, effort small.
3. **[maintainability]** Add a unit test per `Step` kind asserting `summary` records it, so a new step kind cannot silently bypass `rest_reason`. Impact medium (safety), effort small.

## Related
- [[larp-gpu - host (Host methods - submit, queue order and crash data)]]
- [[larp-gpu - host (submission, flights and the relay)]]
- [[larp-gpu - queue]]
