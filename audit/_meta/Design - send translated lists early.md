---
tags: [audit/design, topic/cpu, topic/submission]
status: proposed
---
# Design: send a batch's translated lists to the GPU early

**In one paragraph:** when the game submits a batch of command lists, Overproof first waits until **every** list in the batch is translated, then prepares and sends them. On the owner's 6-core PC the GPU therefore sits idle about 10 ms each frame while the CPU finishes the batch. This design sends the front of the batch as soon as it is translated (as its own submission, the same way the game's own separate submissions already go), while the rest keeps translating. Goal: +10-25% real fps when the CPU is the limit. Status: proposed, waiting for the `LARP_THIN_TRACE_MS` measurement below.

## The problem, measured

City driving on VODKA 0.7.6, RTX 2070 + Ryzen 5 5600G, profiler on (2026-12-16):

| | ms a frame |
|---|---|
| Frame | ~50 (21 fps) |
| GPU real work | ~23 |
| GPU idle, "a submission not yet sent" | ~10 |
| Slow frames (avg 76 ms): waiting for translators (`thin_wait`) | ~32 |
| Slow frames: preparing the submission (`prep`) | ~21 |

## How a submission runs today

1. `queue::execute` (`crates/larp-gpu/src/queue.rs:799`) calls `list::thin_submitted`, which is `thin::submitted` (`crates/larp-gpu/src/list/thin.rs:1975`). It marks the batch required, claims the **largest** queued recording to translate on the calling thread (`promote_pending`, `thin.rs:1912`), then loops until **all** recordings are done, sleeping on the largest in-flight one (`thin.rs:2085-2098`).
2. Only then `submit_cut` (`queue.rs:240`) runs, which reaches `sendprep::execute` (`crates/larp-gpu/src/host/sendprep.rs:552`). That prepares each list (`run_deferred` copies of game memory, `crates/larp-gpu/src/host.rs`) and may split the batch into 2 groups (3 on >12 threads) at dependency-closed boundaries, each sent once prepared.

So translation (step 1) and preparation (step 2) of one batch never overlap, and the GPU receives nothing from a batch until both are done.

## The change

Translate a batch **in submission order** and hand each finished, contiguous front part (a *prefix*) to the submit path while the rest is still being translated:

1. `thin::submitted` gains a streaming form: it yields `out[..k]` each time recordings `0..k` are all done (and `k` passed a minimum weight, so a batch is not shredded into many tiny submissions; sendprep's own `min_weight` logic is the model).
2. `queue::execute` submits each yielded prefix through `submit_cut` as if the game had made a separate `ExecuteCommandLists` call, then continues with the remainder. The game already makes many separate submissions a frame, and the layer already orders consecutive calls on a queue (late flights, `Host::title_ordered`), so a split batch is ordered the same way.
3. `promote_pending` stops sorting largest-first in this mode: the front of the batch is what unblocks the GPU, so it is translated first. Workers still take the rest in parallel.

## What must stay true (the risks)

- **A prefix must be safe to run before the rest is prepared.** Today `cut_bounds_with` / `rest_reason` (`sendprep.rs:433-515`) check the later lists' summaries before cutting; streaming cannot see later lists. The early cut is only made where the prefix's own summary has no title writes, setup syncs, read-backs or copies the late flight path can't order (`Summary::run`, `has_setup_sync`). Otherwise the batch waits as today.
- **A later list that reads what an earlier prefix's flight writes** must make the layer wait for that flight, exactly as for two separate game submissions. Verify this path with a test that splits a batch whose second list reads a texture the first writes.
- **Fences and presents** keep their place: a fence signal or present that follows the batch is only issued after the last part.
- **Waits inside lists** (`cut_list`, `queue.rs:252`) still split as they do now.
- Wrong output is the failure to rule out; a slower frame from an extra wait is acceptable.

## Measure first

Before writing code, one session with `LARP_THIN_TRACE_MS=20` (`thin.rs:1228`). Its `deferred lists: submission time on the calling thread` lines split the wait into `inline_us` (the submitting thread translating) and `sleep_us` (waiting on workers), with the last recording to finish. If one huge list dominates (`incomplete` = 1, large `inline_us`), streaming prefixes helps little and splitting a single recording's translation is the work instead.

## How to tell it worked

Same route, same settings, A/B with a switch (`LARP_STREAM_SUBMIT=0/1`): real fps and 1% lows on F9, `thin_wait_ms` and `prep_ms` in hitch lines, and the GPU profiler's "a submission not yet sent" share. Visual check on matched frames: nothing missing or flickering.

Related: [[larp-gpu - list thin (deferred list translators)]], [[larp-gpu - host (sendprep - submission timing)]], [[larp-gpu - host (submission, flights and the relay)]], [[Improvement backlog]].
