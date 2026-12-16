---
crate: larp-gpu
files:
  - crates/larp-gpu/src/host.rs lines 18917-19951 (of 19951)
  - crates/larp-gpu/src/host/wait_test_support.rs (276 lines)
  - crates/larp-gpu/src/host/cardwait.rs (89 lines)
lines: 1400
tags: [audit, audit/larp-gpu, topic/tests, topic/gpu-crash, topic/stability]
aliases: [host tests, cardwait, LARP_CARD_WAIT, LARP_CARD_WAIT_BOUND_S, card wait watchdog, GPU hang detection, card wait ended, wait_test_support, QueueGate, dedup_buffers_by_key, retire_unique_upload_buffers, in_air_seqlock_tests, borderless_tests, removal_report_tests, lazy_touch_and_submit_tests]
---
# Host tests, the card-wait watchdog and test helpers

**In one paragraph:** The end of `host.rs` is mostly unit tests for the pieces described in the other host notes, plus two small helpers that deduplicate upload buffers before freeing them. `cardwait.rs` is the **card-wait watchdog**: every time the CPU waits for the GPU, it waits in one-second slices so that a crashed or hung GPU is noticed (and reported) instead of the game freezing forever. `wait_test_support.rs` provides tools for hardware tests that deliberately block a GPU queue to check ordering between the copy queue and tile mappings.

## At a glance
| | |
|---|---|
| Job | Tests; buffer dedup before retiring; GPU wait with timeout/removal detection; hardware test helpers |
| Runs on | Tests: `cargo test`. `cardwait::wait`: any thread waiting for the GPU (relay, submitting thread, mip read-back) |
| Hot path? | `cardwait::wait` is on every CPU-waits-for-GPU path but only adds a 1-second timeout loop |
| Depends on | [[larp-gpu - stall]] (`stall::say`), the rest of `host.rs` |
| Used by | `wait_card` and the synchronous path of `Host::submit` (see [[larp-gpu - host (refresh batch, title memory copies and host buffers)]], [[larp-gpu - host (Host methods - submit, queue order and crash data)]]) |

## How it works

### Card-wait watchdog (`cardwait.rs`)
- `mode()` (`cardwait.rs:14-23`): `LARP_CARD_WAIT` = `0`/`off` (plain infinite waits), `report`, or anything else = **watchdog (default)**.
- `bound()` (`cardwait.rs:25-34`): `LARP_CARD_WAIT_BOUND_S`, default **30 seconds**; 0 = no bound.
- `wait(event, what, on_slow)` (`cardwait.rs:38-89`): in watchdog mode waits 1 s at a time (report mode: infinitely, so only the "ended" warning applies). After each timeout: if the device was removed, `fail` with "host GPU device removed while waiting for ..."; if the bound is exceeded, tell the stall reporter and `fail` with "card wait for ... exceeded LARP_CARD_WAIT_BOUND_S after N s, submissions started X, finished Y"; after 5 s call `on_slow` once (diagnostics print unfinished flights). A wait that ends after 1 s or more logs `card wait ended` with its duration. A wait failure (not timeout) is fatal.
- Purpose: the game's own watchdog would otherwise time out with no explanation; this names the hang.

### Buffer dedup helpers (`host.rs:19599-19636`)
`dedup_buffers_by_key` and `retire_unique_upload_buffers`: uploads share arena buffers, and retiring the same buffer twice counted its size twice for the reaper budget and dropped it twice (larpcity/larp#5399).

### Tests in `host.rs` 18917-19951
- `target_views_and_card_before_tests` (`host.rs:18917-19084`): retiring only target-capable resources bumps the view epoch; raw targets are invalidated before the reaper starts or falls back; the view slot cache hits and reuses; never evicts a recently used slot within a draw batch; an epoch clear keeps recent pins; RTV/DSV keys ignore union tail bytes and distinguish fields; `shadow_sets_disjoint`.
- `lazy_touch_and_submit_tests` (`host.rs:19086-19391`): completed leases detach once; a repeated list waits before its first CPU fill; gathered steps match recorded order and blocking across repeated lists (exhaustive over masks and addresses); exact reads stay blocking with an aliased refresh planned; `TouchRanges` joining matches a reference; `ranges_meet` matches probing; range conflicts preserve other flags; dirty masks keep fields until clear; ray-tracing writes are ordered across queues without serialising non-RT work; `push_declared_range` matches a linear reference (with a fuzz loop); lazy `FlightTouch` builds once and caches; `clone_step_shadow` bounds.
- `mod wait_test_support` declared at `host.rs:19393-19394`.
- `in_air_seqlock_tests` (`host.rs:19396-19464`): bounds match and clear; concurrent readers never see a false "written" for a far range while a writer flips state 2,000 times.
- `prelude_sends_tests` (`host.rs:19466-19508`): `prepend_batch` order and group-end shifting.
- `borderless_tests` (`host.rs:19510-19597`): DXGI exclusive check once per event; `fit_aspect` letterbox/pillarbox and 1% sliver rule; composed-flip 1-pixel rule; Wine always covers; startup defaults to borderless; per-monitor DPI scope restores the thread context.
- `mip_texture_tests` (`host.rs:19638-19669`), `mips_retire_batch_tests` (`host.rs:19671-19697`).
- `removal_report_tests` (`host.rs:19699-19951`): breadcrumb op and allocation names; work in flight bounded by enhanced barriers; deferred GPU write ranges keep gaps and reset; card constant pool caps spare VRAM at 32 MiB and releases on reset; private card copies keep but cannot restore twin sync; A-B-A twin copies copy only twice; twin tracker keeps unrelated pairs and extends strips; plane ranges decode. Three tests are `#[ignore]` (need a real device).

### Hardware test helpers (`wait_test_support.rs`)
- `QueueGate` (`wait_test_support.rs:6-42`): blocks a queue on a fence until dropped, with a watchdog thread that releases it after a timeout so a broken test cannot hang the suite.
- `queue_state`, `adapter_name` (`wait_test_support.rs:44-68`).
- Ignored test `sparse_unmap_waits_for_pending_copies` (`wait_test_support.rs:70-110`): a tile unmap must wait for pending copy-queue work; new mappings follow the `tiles_after_copies` policy.
- Ignored test `sparse_idle_geometry_unmap_orders_later_copy` (`wait_test_support.rs:142-256`): run separately with `LARP_TILES_AFTER_COPIES` unset, 0 and 1; checks that a copy into a surviving tile after an unmap is correctly ordered and the data arrives.
- `transfer_word`, `wait_for_marker` (5 s polling) helpers.

## File by file
- **`host.rs` lines 18917-19951**: the test modules above and `dedup_buffers_by_key` / `retire_unique_upload_buffers`.
- **`host/wait_test_support.rs`** (276 lines): test-only queue gate and two ignored hardware tests of tile/copy ordering.
- **`host/cardwait.rs`** (89 lines): the watchdog wait used for every GPU wait.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `cardwait::mode`, `bound`, `wait` | `cardwait.rs:14`, `cardwait.rs:25`, `cardwait.rs:38` | Watchdog GPU wait |
| `dedup_buffers_by_key`, `retire_unique_upload_buffers` | `host.rs:19601`, `host.rs:19624` | Retire each arena buffer once |
| `QueueGate` | `wait_test_support.rs:6` | Block a queue in tests |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `LARP_CARD_WAIT` | watchdog | `0/off`: plain waits; `report`: infinite waits with "ended" warning | `cardwait.rs:17` |
| `LARP_CARD_WAIT_BOUND_S` | 30 | Seconds before a GPU wait is declared hung and the run ends; 0 = never | `cardwait.rs:28` |
| `LARP_TILES_AFTER_COPIES` | (tests) | Run the tile test once per value | `wait_test_support.rs:152` |

## Log messages
- `card wait ended` (warn, with `what` and `ms`): the CPU waited 1 s or more for the GPU. Several of these mean GPU hangs or extreme GPU load.
- Fatal: `host GPU device removed while waiting for <what>`, `card wait for <what> exceeded LARP_CARD_WAIT_BOUND_S after N s, submissions started X, finished Y`, `card wait for <what> failed (0x...)`.

## Performance
- Waking once a second during a GPU wait is negligible.
- On a heavily loaded RTX 2070, a single GPU frame never approaches 30 s, so the bound only triggers on real hangs.

## Risks, bugs and oddities
- In `report` mode the wait slice is infinite (`cardwait.rs:44-48`), so neither removal checks nor the bound apply; the name suggests reporting, but it effectively disables the watchdog except for the "ended" log. Medium confidence that is intended.
- 30 s bound ends the run on a very long but legitimate GPU stall (for example a driver shader recompile storm). Low likelihood.
- Several valuable tests are `#[ignore]` because they need a real GPU; they do not run in normal CI. Low.

## How it could be improved
1. **[stability]** Run the ignored hardware tests on a CI machine with an NVIDIA GPU (the owner's class of card) to catch ordering regressions. Impact medium, effort medium.
2. **[stability]** Make the 30 s bound configurable from the settings UI and log a warning at 10 s, so users see a hang coming. Impact low, effort small.
3. **[maintainability]** Move the large test modules into `host/tests_*.rs` files, as `card_compare_tests.rs` already is, to shrink `host.rs`. Impact low, effort small.

## Related
- [[larp-gpu - host (refresh batch, title memory copies and host buffers)]]
- [[larp-gpu - host (window, display mode and video memory)]]
- [[larp-gpu - stall]]
