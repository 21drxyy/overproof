# Plan: lower the CPU cost of translating command lists (research rounds, 2026-12-18)

Two read-only research rounds: four code deep-dives (per-draw work, translator off-CPU time, lookup caches, submission prep), then two adversarial reviews that tried to disprove the ideas, plus a feasibility study of two unconventional ideas. Nothing here is measured yet; every saving is an estimate from reading the code.

Starting point on the target PC (RTX 2070 8 GB, Ryzen 5 5600G): slow frames ~76 ms, of which ~26-33 ms waiting on the six list translators and ~15-21 ms submission prep. The address memo keeps ~51% of answers (57% with `LARP_MEMO_SELECTIVE`).

## Corrections found on the way

- The translators' "on-CPU 16-62%" is measured only around `translate()` (`thin.rs:1656`), so the lost time is inside chunk translation: locks, driver calls, page faults or preemption, not parking. The cycle-to-time conversion should use the 5600G's fixed TSC rate (~3.9 GHz), not the boost clock, which understates on-CPU time by ~11%.
- The Tracy build cannot show context switches (`larp-tracy/Cargo.toml:16-26`). Use Windows Performance Recorder (`wpr -start CPU -filemode`) and `wpaexporter` instead; both are installed with the Windows SDK. Recording needs an elevated prompt.
- Memo clears at list reset and `tables_done` are not counted in the cache report, and pieces, buffer objects and windows answer with 1-byte spans, so every new offset misses. The 57% figure has several possible causes; count them before choosing a fix.

## Phase 0: measure (no behaviour change, one build, one test drive)

1. Memo misses by cause: cold after a clear, slot conflict, 1-byte exact answer, `None`, dropped by selective invalidation.
2. Submission prep per stage in the hitch line (`submitzones::to` already marks every stage boundary). Also count refresh flushes, GpuWrite serial refreshes, `Step::Run` steps, snapshot bytes, and snapshot pool misses over 64 MiB.
3. Lock wait time on translator threads: BUFFERS (and how long writers hold it), OWNED_SENDS, VIEWS, CHANGES, SPANS.
4. List skeleton statistics (`LARP_SKELETON_STATS=1`): how many lists and draws repeat last frame's structure and words, and draws per ExecuteIndirect-compatible run. This decides the "translate once, patch" idea.
5. One WPR capture with context switches during slow frames. Ready time versus wait time for the `larp-list-*` threads decides between scheduling and locking fixes.

## Phase 1: fixes, each behind a switch first, ranked

| # | Change | Verdict from review | Expected |
|---|---|---|---|
| 1 | Answer streamed pieces by their whole slot span (`shadow.rs:4936`, `pieces.rs:312`) | Safe with conditions: the whole slot is announced on every change | Possibly the biggest memo gain |
| 2 | Memo 64 sets x 4 ways, 32 ranges (`draw.rs:907-911`) | Safe; 32 ranges is the `Default` derive limit | More hits once carried |
| 3 | Carry the memo across lists on a translator thread, selective invalidation on | Safe with conditions: skip the reset clear, swap out before signalling `moved`, clear when a worker parks (it pins Arcs that `let_go_idle` waits for) | Removes cold starts per list |
| 4 | `input_buffers` kept across descriptor changes that miss its ranges (`draw.rs:6534`) | Missed by round 1, found in review | Fewer re-resolved inputs per draw |
| 5 | Skip `IASet*` when the views equal the last ones set | Safe with conditions: `rectangles()` sets vertex buffers directly (`draw.rs:12295`) and must reset the record | Small |
| 6 | One-entry dedupe before `defer_refresh` / `defer_exact` | Safe with conditions (key on clamped length; cache only after a real insert) | Small |
| 7 | Prep: flush only refreshes that overlap a copy's destination | Safe if the overlap test uses merged spans plus exact ranges | Small to moderate |
| 8 | Prep: record CopyMemoryToMemoryX as a tracked copy (`list.rs:2129`) | Easy; keep `Run` when source and destination overlap | Depends on how often it runs |
| 9 | Prep: keep snapshot buffers over 64 MiB | Safe; rare path | 0 to several ms when it hits |
| 10 | `LARP_THIN_PRIORITY=above` A/B (no code) | Low risk; only after WPR shows translators waiting to run | Unknown |

## Phase 2: the unconventional idea worth keeping

Cross-frame table lists: let standing table lists and the promoted stage cache survive into the next frame, keyed on the descriptor record bytes, with a checking mode that compares against a fresh translation. Possible but hard (2-4 weeks). Pursue only if Phase 0's skeleton stats show more than ~80% of lists with last frame's structure and ~70% of records identical. Estimated ceiling 10-30% of translation time.

## Rejected (kept so nobody repeats them blind)

- **Frame compiler / dead-pass elimination:** lists are translated in chunks while the title still records and submit before later overwrites are seen, so it cannot save CPU time. Reads are also often hidden (heap-indexed shaders, ray tracing on raw memory, CPU readback, next-frame history). A measurement of discarded writes stays possible for GPU time.
- **Full "baked" frames through ExecuteIndirect:** ExecuteIndirect cannot change PSOs, heaps, targets or descriptor tables, and per-list side effects (refreshes, scratch, slots) must be redone anyway.
- **`LARP_TITLE_PRIORITY_MAX=0`:** changes scheduling for the whole game, including the threads that feed the translators.
- **Widening loose-window answers to range spans:** unsafe; the same span can give different answers for different asks (`shadow.rs:6000-6025`).
