---
crate: larp-gpu
files:
  - crates/larp-gpu/src/heapfeed.rs (5324 lines)
  - crates/larp-gpu/src/heapfeed/direct.rs (565 lines)
lines: 5889
tags: [audit, audit/larp-gpu, topic/video-memory, topic/uploads, topic/frame-submission, topic/stutter]
aliases: [fed heap, fed graphics heap, heap feed, graphics heap mirror, title graphics heap, copy queue uploads, heap announcements, LARP_HEAP_GAP, LARP_HEAP_COALESCE, LARP_OPT_FEED_UNLOCKED, LARP_HEAP_CHECK, LARP_HEAP_DIRECT, write in place, GPU upload heap, ReBAR, cards_own, frame heaps 4 and 5]
---
# The fed graphics heap (heapfeed)

**In one paragraph:** On the console the game keeps one big block of graphics memory (its "graphics heap": the transient pool, the per-frame heaps and several pools of constants and records) that both the CPU and the GPU read and write directly. A PC graphics card cannot read the game's normal memory fast, so VODKA keeps **one buffer in the card's memory that mirrors the whole heap** (the "fed heap"). Hooks in the game tell this module every time the game says "this range of the heap is now finished" (an *announcement*). The module immediately copies those bytes into *upload memory* (system RAM the card can read), and queues a GPU copy from there into the card buffer. Just before every GPU submission, all queued copies are sent on the **copy queue**, and the graphics queue is made to wait for them. Nothing is read back from the card and nothing is compared. The ranges the GPU itself writes (the game's frame heaps 4 and 5) are never overwritten by a copy. An optional mode (`LARP_HEAP_DIRECT`, off by default, needs Resizable BAR) writes the bytes straight into card memory the CPU can map, skipping the copy.

## At a glance
| | |
|---|---|
| Job | Keep a card-side copy of the title's graphics heap up to date with the CPU's writes, cheaply and in the right order |
| Runs on | Title job/render threads (every announcement, thousands a frame); the host submit thread (`send`, `cut`, once per host submission); the frame line once a second (`line`) |
| Hot path? | Yes. Announcements are on title threads every frame (comment at `crates/larp-gpu/src/heapfeed.rs:363` measured about 2,000 to 3,100 copies a frame in the city), and `send` runs on every host submission |
| Depends on | [[larp-gpu - placed buffer heaps, upload staging and copy slabs (heaps, staging, ownedslab)]] (upload arenas), [[larp-gpu - host (submission and presents)]] (`Host::copy_send`, `behind_copies`, `finished`, `retire`), [[larp-gpu - shadow]] (the `Shadow` that owns the card buffer), `crate::safecopy`, `crate::fence` |
| Used by | The title-side hooks in `apps/larp` (`heap_events`), [[larp-gpu - shadow]] (`feeding`, `holding`, `layer_wrote`), `Host::submit` (`cut`, `executed`, `send`), [[larp-gpu - cardzones (GPU time zones, LARP_CARD_TIMES)]] (the `lie` statistics) |

## How it works

### 1. Turning on and the first fill
- `hooked()` (`heapfeed.rs:216`) is called once the title-side hooks are installed. Without it the heap is not fed at all (`on()`, `heapfeed.rs:222`).
- When [[larp-gpu - shadow]] asks for a host copy of a buffer inside the graphics heap it calls `feeding(start, len)` (`heapfeed.rs:228`). It refuses (once, with a warning) if the hooks are not all in (`heapfeed.rs:235-243`) or if the runtime's views do not show all the memory (`heapfeed.rs:244-247`). A refusal (`refused`, `heapfeed.rs:253`) means every title buffer in the heap gets its own separate host copy instead (the slower, older path).
- `fill(shadow)` (`heapfeed.rs:2159`) makes the fed heap live:
  - If the card buffer was made in CPU-mapped card memory (GPU_UPLOAD), `mapped_fill` (`heapfeed.rs:2117`) copies the whole title range straight into it without holding the feed lock, remembers how many announcements had arrived (`before_fill`), and drains the write-combining buffers with a fence (`heapfeed.rs:2133`).
  - Under the feed lock, `first_fill` (`heapfeed.rs:2140`) keeps that snapshot only if no announcement arrived in between and no submission is between its cut and execute; otherwise the whole range is queued as one ordinary copy (`heapfeed.rs:2175-2177`).
  - Upload memory is never made while holding the lock: if the queue wants new memory, the lock is let go, memory made (`want.make()`), and the loop retries (`heapfeed.rs:2178-2192`).
  - It then publishes `FED` (the `Shadow`) and the range `RANGE[0..2]`, end last, so lock-free readers that see a non-zero end can trust the start (`heapfeed.rs:2217-2219`, `published_range` at `heapfeed.rs:854`).
  - Log line: "one buffer in the card's memory, fed from title memory..." (`heapfeed.rs:2222`).
- Announcements that arrive before the heap exists are dropped and counted (the first fill will carry their bytes) (`heapfeed.rs:2432-2438`).

### 2. The card's own ranges (frame heaps 4 and 5)
- The hooks call `cards_own(ranges)` at each frame flip (`heapfeed.rs:2535`). The ranges are sorted and merged; if unchanged nothing is locked (`heapfeed.rs:2545-2552`). Otherwise they are stored in an `RwLock` with a generation counter so threads can cache them (`CARDS_OWN`, `CARDS_OWN_GEN`, `cards_own_mine` at `heapfeed.rs:1744`), and copied into the feed.
- Any announced range is cut around these (`outside`, `heapfeed.rs:2362`, stack-first, no heap allocation for up to 4 pieces). The bytes inside are **refused** (counted), because the GPU is the only writer there and a CPU copy would overwrite the GPU's results.
- `touches_cards_own` (`heapfeed.rs:2245`) is conservative: before the first flip, any non-empty read is assumed to touch the card's ranges.

### 3. An announcement: `written(address, len, event)` (`heapfeed.rs:2407`)
`Event` (`heapfeed.rs:164`) only labels the cause for the counters: cache write-back, frame-heap flip, transient page release/kick/retired, material constants, record pool, instance lists, and `Layer` (a write of VODKA's own, via `layer_wrote`, `heapfeed.rs:2525`).

Three paths, chosen in this order:

**a) The sharded path (default).** `written_sharded` (`heapfeed.rs:1762`) is used when `LARP_OPT_FEED_UNLOCKED` is not `0` (`outside_lock`, `heapfeed.rs:1996`), the check is off, and direct mode is not in use.
- There are 8 shards (`SHARDS_MADE`, `heapfeed.rs:1290`), each with its own lock, upload staging, queue and scratch. A thread gets a shard round-robin at its first announcement and keeps it (`my_shard`, `heapfeed.rs:1721`). So title job threads announcing thousands of ranges do not fight over one lock.
- Every piece gets a global sequence number from `SEQ` (`next_seq`, `heapfeed.rs:1268`), padded to its own cache line (`AlignedU64`, `heapfeed.rs:1261`). That number is what keeps "last writer wins" order across shards.
- **Small pieces (4 KiB or less, `SMALL_MAX`)** are copied into the shard's ordinary cached RAM scratch buffer (up to 1 MiB per shard, `SHARD_SCRATCH_CAP`) under the shard lock (`heapfeed.rs:1818-1834`). No write-combined memory is touched here; they are coalesced later in `send`.
- **Larger pieces** get a cut of upload memory under the shard lock and a queued copy, but the actual byte copy happens **after the lock is released** (`Pending::take`, `heapfeed.rs:1988`). A per-shard, per-generation counter (`SHARD_WRITING`) records that a writer is still copying (`heapfeed.rs:1838-1839`).
- If upload memory is needed, the shard lock is dropped, memory is made, and the loop resumes (`heapfeed.rs:1883-1891`).

**b) The single-lock feed path** (`LARP_OPT_FEED_UNLOCKED=0`, or the check, or direct mode). Under the global `FEED` mutex (`heapfeed.rs:785`), each piece outside the card's ranges is either written in place (direct mode) or queued (`Feed::queue`, `heapfeed.rs:1143`):
- Small pieces go to `pending_small` and the cached scratch (up to 4 MiB, `SCRATCH_CAP`), to be coalesced at flush time (`flush_pending`, `heapfeed.rs:992`).
- A large piece first flushes buffered small writes if it overlaps them or lies within a bridgeable gap (`pending_conflicts`, `heapfeed.rs:711`, used at `heapfeed.rs:1173-1184`), so order is kept.
- A large piece may extend the last staged copy in place if it starts inside or right after it and fits the 16-byte padding (`extend_staged`, `heapfeed.rs:330`; `staged_offset`, `heapfeed.rs:323`).
- Contiguous queued copies from the same arena are merged (`can_coalesce_span`, `heapfeed.rs:952`; `merge_if_next`, `heapfeed.rs:1276`, which only merges when no other copy got a sequence number in between).

**c) Direct mode** (`LARP_HEAP_DIRECT`, see section 6).

Reading title memory uses `take` (`heapfeed.rs:915`): a fault-safe copy; on a fault it falls back to the kernel's read, and if that fails too, the bytes become **zeros** (counted as "reads of title memory that faulted").

### 4. Coalescing small writes
`coalesce_spans_into` (`heapfeed.rs:488`) sorts small writes by address (then by capture order) and joins them into blocks:
- Overlapping writes always join (so blocks never overlap and the newest bytes win).
- Touching writes join while the block stays at most 256 KiB (`MAX_SPAN_BYTES`).
- A gap of up to `LARP_HEAP_GAP` bytes (default 2048, `COALESCE_GAP` at `heapfeed.rs:366`) is bridged by reading the current title bytes for the gap, but only if the gap does not touch the card's own ranges, the block stays at most 256 KiB, and the batch's total bridged bytes stay under 1 MiB (`MAX_BRIDGED_GAP_BYTES`), with a quarter of that kept for tiny (64 B or less) gaps.
- Gap bridging is switched off until the first flip has told the card's ranges, and while the check runs (`heapfeed.rs:1013-1016`, `heapfeed.rs:3682`).
- Oversized overlap chains are split into 256 KiB windows (`heapfeed.rs:552-577`).
- `assemble_block_with` (`heapfeed.rs:586`) builds each block's exact bytes: gaps from title memory, then each snapshot replayed oldest to newest.

### 5. Sending: `send(number, send)` (`heapfeed.rs:3612`), once per host submission
1. Return at once if nothing is queued (`QUEUED` flag).
2. Under `FEED`: flush the feed's own small writes; swap out its queue; mark arena pieces as taken by this submission (so the arena is not reused until it finishes).
3. `take_all` (`heapfeed.rs:1901`): lock all 8 shards briefly, bump the generation, move their large-copy queues into the list (sorted by `SEQ` if more than one source) and their small writes into the submit coalescer (`SUBMIT_COALESCE`, its own mutex, so coalescing runs outside the feed and shard locks).
4. Tell direct mode which stripes this submission now carries (`direct::sent`).
5. Small writes that literally overlap a large copy are separated (`partition_overlapping_small_writes`, `heapfeed.rs:1394`) and sent in "epochs" between the conflicting large copies' sequence numbers, with no gap bridging (`heapfeed.rs:3717-3755`). The rest ("clean") are coalesced in one pass with full gap bridging, using the card's ranges plus every large copy as barriers (`build_skip_ranges`, `heapfeed.rs:1344`).
6. `flush_sharded_batch` (`heapfeed.rs:1586`) packs blocks into chunks of at most 256 KiB of upload memory, writing each chunk to write-combined memory in one sequential burst.
7. `writers_done(generation)` (`heapfeed.rs:2057`) waits until every unlocked copy of that generation has finished: 64 spins, then yields until 320, then a proper sleep on the counter (`WaitOnAddress`, `WriterWaiters`, `heapfeed.rs:2020`). If it waited at all, the time is recorded as a hitch (`HITCH_HEAPFEED`), and a wait over 2 ms is said once.
8. The copy list (`CopyUp`, class `Heap`) is built on the stack for up to 128 copies (`heapfeed.rs:3783-3802`) and handed to the host's closure, which puts them on the copy queue.
9. Upload buffers of their own (pieces over 4 MiB) are retired until this submission finishes (`heapfeed.rs:3819-3828`).

### 6. Direct mode: writing in place (`heapfeed/direct.rs`)
- Switch: `LARP_HEAP_DIRECT=1|on|true|auto` (`direct.rs:66-79`). **Default off**: the comment says the sharded path measured better mean and 1%-low fps on 6-core/12-thread CPU-bound runs (`direct.rs:62-65`). Note the module's first line still says "(automatic; ...)" (`direct.rs:1`), which is out of date.
- Needs GPU upload heaps (`mapped_heap_allowed`, `direct.rs:83`): Windows 11 24H2 or later **and** a large BAR (Resizable BAR). On other systems the heap is fed through the copy queue whatever the switch says (`direct.rs:45-47`).
- The heap is split into 64 KiB stripes (`SPAN`, `direct.rs:60`). Each stripe has two marks (`Marks`, `direct.rs:109`): `COPY` (which submission carries the newest queued copy, or `PENDING`) and `DIRECT` (the first submission that can see the newest in-place write). `may_write` (`direct.rs:92`) allows writing in place only if the stripe's last copy has finished on the GPU and no in-flight submission is the first viewer of an earlier in-place write.
- The "cut": `heapfeed::cut(number)` (`heapfeed.rs:95`) is called by `Host::submit` after its last take of queued copies. It advances `CUT`, bumps an epoch, and waits for every in-place write decided before it (`wait_written`, `direct.rs:350`: 2,000 spins, 256 yields, then **1 ms sleeps**). `executed(number)` (`direct.rs:326`) closes the "post-cut" window; while a cut submission has not been handed to the card, writes fall back to queued copies (`post_cut`, `direct.rs:225`).
- In-place byte copies are serialized in decision order by `WRITE_ORDER` (`direct.rs:200`) and followed by an `SFENCE` (`direct.rs:294-304`).
- Line: "the fed graphics heap written in place (LARP_HEAP_DIRECT) per frame: ..." (`direct.rs:376`).

### 7. The diagnostics check (`LARP_HEAP_CHECK=1`, diagnostics builds only)
- The feed keeps a full model in RAM of every byte it queued (`Feed::model`). At each flip `check()` (`heapfeed.rs:2610`) compares title memory with the model over the whole heap except the transient pool, and reports differing bytes, 4 KiB pages, bytes in the card's ranges and by named region.
- At each list's submission, `Reads::check` (`heapfeed.rs:2947`) compares the exact ranges that list's binds read (up to 1 MiB each). Differences are followed (`Follow`, `heapfeed.rs:3107`) for up to 3 flips (`FOLLOW_FLIPS`) to see which later announcement covered them, and settled into outcome counts (`report`, `heapfeed.rs:3364`).
- Turning the check on forces the single-lock path and disables gap bridging, so it changes timing.

### 8. Housekeeping
- `trim_uploads(finished, now)` (`heapfeed.rs:829`) gives back idle upload arenas of the feed, the 8 shards and the submit coalescer (try-lock only, so it never waits).
- `line(frames)` (`heapfeed.rs:3452`) writes per-frame counts by event, refused and dropped bytes, faulted reads, and (diagnostics) microseconds the feed lock was held.
- `lie(queued, chunks)` (`heapfeed.rs:3535`), with `LARP_CARD_TIMES` only, measures how the copies of each send lie in the card buffer (touching, near gaps under 64 B, under 4 KiB, further) to judge how much more coalescing could save.

## File by file
- **`heapfeed.rs`** (5324 lines): everything above except direct mode: the `Feed` (single-lock path), the 8 shards and their unlocked copies, the small-write coalescer and submit coalescer, `fill`, `written`, `send`, `cards_own`, the lock-free lookups (`holds`, `holding`, `copy_holding`, `card_buffer`), the frame line, the `lie` statistics, and the whole diagnostics check (model, `Reads`, `Follow`, `report`). Tests (lines 3833-5324): `staged_tests` (extending a staged copy), `coalesce_tests` (chunk packing, gap bridging around the card's ranges, chronological replay, span and gap budgets, retry after a partial flush, overlap partition matched against a brute-force fixed point over 400 random rounds, borrowed snapshots) and `tests` (card-range reads, mapped first fill, `outside` against a reference over 500 random cases, span merging and piece accounting, a 4-producer/2-consumer `QUEUED` race test, cross-shard sequence ordering, `merge_if_next` order safety, `WriterWaiters` wake-ups, a 6-writer stress test that every copy's bytes are complete once `writers_done` returns, epoch partitioning against a strict replay, `published_range`, `append_taken`, `merge_in_seq`). One manual benchmark is `#[ignore]`.
- **`heapfeed/direct.rs`** (565 lines): `LARP_HEAP_DIRECT`: the switch, the 64 KiB stripes and their two marks, `may_write`, the cut/executed/post-cut window, the write-epoch counters and `wait_written`, the per-frame line. Tests: stripe marks under extension, pending copies, in-flight viewers, the first fill, a 20,000-step randomized submit-ahead simulation, the default-off switch, the no-upload-heap fallback, and the post-cut window plus epoch wait.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `written` | `heapfeed.rs:2407` | An announcement: take the bytes now, queue their copy (or write in place) |
| `written_sharded` | `heapfeed.rs:1762` | The default per-thread-shard path |
| `Feed` / `FEED` | `heapfeed.rs:753`, `:785` | The single-lock state: heap, queue, small-write buffer, staging, card ranges, model |
| `Feed::queue` | `heapfeed.rs:1143` | Single-lock queueing of one piece |
| `Feed::flush_pending` | `heapfeed.rs:992` | Coalesce and stage buffered small writes |
| `coalesce_spans_into` | `heapfeed.rs:488` | Joins small writes into blocks, bridging safe gaps |
| `assemble_block_with` | `heapfeed.rs:586` | Builds a block's bytes, newest write wins |
| `partition_overlapping_small_writes` | `heapfeed.rs:1394` | Splits small writes that overlap large copies |
| `flush_sharded_batch` | `heapfeed.rs:1586` | Packs blocks into 256 KiB upload chunks |
| `take_all` | `heapfeed.rs:1901` | Drains all shards for one submission |
| `writers_done` | `heapfeed.rs:2057` | Waits for unlocked copies to finish before sending |
| `send` | `heapfeed.rs:3612` | Sends all queued heap copies ahead of a submission |
| `fill` / `mapped_fill` / `first_fill` | `heapfeed.rs:2159`, `:2117`, `:2140` | First upload of the whole heap |
| `cards_own` | `heapfeed.rs:2535` | Sets the GPU-only ranges (frame heaps 4 and 5) |
| `holds` / `holding` / `copy_holding` / `card_buffer` | `heapfeed.rs:2238`, `:2233`, `:2271`, `:2281` | Lock-free lookups for other modules |
| `cut` / `executed` / `post_cut` | `heapfeed.rs:95`, `:122`, `:128` | Submission ordering for write-in-place |
| `direct::Marks`, `may_write` | `direct.rs:109`, `:92` | The per-stripe safety rule |
| `direct::wait_written` | `direct.rs:350` | Cut waits for in-place bytes |
| `line` / `lie_line` / `report` | `heapfeed.rs:3452`, `:3569`, `:3364` | Log lines |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `LARP_OPT_FEED_UNLOCKED` | on (unset) | `0/off/false/no` falls back to the single-lock feed, no shards, bytes copied under the lock | `heapfeed.rs:1996-2007` |
| `LARP_HEAP_COALESCE` | on | `0/off/false/no` stops buffering small writes for coalescing | `heapfeed.rs:389-396` |
| `LARP_HEAP_GAP` | 2048 bytes | Largest gap between small writes bridged into one copy | `heapfeed.rs:379-387` |
| `LARP_HEAP_DIRECT` | off | `1/on/true/auto`: write announcements in place into CPU-mapped card memory (needs GPU upload heaps, i.e. Win11 24H2 + Resizable BAR) | `direct.rs:66-79` |
| `LARP_HEAP_CHECK` | off | Diagnostics builds: full model and comparison at flips and submissions (slow) | `heapfeed.rs:819-822` |
| `LARP_CARD_TIMES` | off | Also turns on the `lie` statistics line | `heapfeed.rs:3780` via `cardzones::times` |
| `SMALL_MAX` | 4096 B | Largest write buffered for coalescing | `heapfeed.rs:359` |
| `SCRATCH_CAP` | 4 MiB | Single-lock scratch before forced flush | `heapfeed.rs:368` |
| `SHARD_SCRATCH_CAP` | 1 MiB | Per-shard scratch before falling back to direct staging | `heapfeed.rs:371` |
| `MAX_SPAN_BYTES` / `CHUNK_BUDGET` | 256 KiB | Largest coalesced block and upload chunk | `heapfeed.rs:374-375` |
| `MAX_BRIDGED_GAP_BYTES` | 1 MiB | Gap bytes bridged per batch | `heapfeed.rs:377` |
| `SHARDS_MADE` / `MAX_SHARDS` | 8 / 32 | Shard count | `heapfeed.rs:1290`, `:1694` |
| `LONG_WAIT` | 2 ms | Submission wait for title copiers that is logged | `heapfeed.rs:2090` |
| `STACK_COPIES` | 128 | Copies built on the stack per send | `heapfeed.rs:3783` |
| `SPAN` (direct) | 64 KiB | Stripe size for write-in-place marks | `direct.rs:60` |
| `FOLLOW_FLIPS`, `FOLLOW_MOST`, `reads::WIDEST` | 3, 4096, 1 MiB | Check-only limits | `heapfeed.rs:2978`, `:2981`, `:2848` |

## Log messages
- "the title's graphics heap {start}+{len} is not fed, its buffers have host copies of their own: {why}" (warn, once): feeding refused, slower per-buffer copies used.
- "the title's graphics heap: a title buffer ... outside the fed heap's range has a host copy of its own (said once)".
- "the fed graphics heap: announcements through shards of their own" (info, shards=8).
- "the fed graphics heap: bytes taken under the feed's lock (LARP_OPT_FEED_UNLOCKED=0), no shards".
- "the fed graphics heap: a submission waited for title threads still copying (said once; ...)" (warn): a submit waited 2 ms or more for title threads; a stutter sign.
- "the fed graphics heap: no upload memory; a range did not go up (said once)" (warn): bytes were lost; expect corrupted visuals until rewritten.
- "the title's graphics heap ...: one buffer in the card's memory, fed from title memory at the title's announcements; nothing compared, nothing fetched back, no guards" (info): fill done.
- "the fed graphics heap in card memory the CPU maps (LARP_HEAP_DIRECT)" (info, `mapped_fill=`).
- "the fed graphics heap per frame: copies queued (MB) at cache write-backs ..." (debug): per-frame counts.
- "the fed graphics heap's copies by where they lie (LARP_CARD_TIMES), per frame: ..." (info).
- "the fed graphics heap written in place (LARP_HEAP_DIRECT) per frame: ..." (info).
- "fed graphics heap: released idle upload arenas" (debug).
- Check lines (diagnostics): "the fed graphics heap at the flip: ...", "the fed graphics heap at a list's submission (frame ..., submission ...)..." (warn), "...'s check per frame", "...'s reads at lists' submissions per frame", "...'s differing ranges settled since the last line", "...'s range ... followed to the title's statements".

## Performance
- **Video memory:** one card buffer the size of the title's graphics heap, counted in the `fed graphics heap` pool ([[larp-gpu - card memory budget (cardmem, hostmem, placeline)]]). It is "Required" class, never given up.
- **System RAM:** upload arenas of 16 MiB each per user (feed, 8 shards, submit coalescer: up to 10 users), placed in UPLOAD heaps in PC memory; idle ones are trimmed after 5 s ([[larp-gpu - placed buffer heaps, upload staging and copy slabs (heaps, staging, ownedslab)]]). Plus cached scratch: up to 4 MiB feed + 1 MiB per shard.
- **CPU:** each small announcement is one `memcpy` into cached RAM under an uncontended shard lock. `send` does a sort and coalesce per submission; the sharded design keeps the global lock out of title threads. The real cost on the submit thread is `writers_done` if a title thread was preempted mid-copy: with 12 threads on 6 cores this can happen while the game is busy.
- **GPU:** every host submission that has heap copies makes the graphics queue wait on the copy queue (`Host::behind_copies`). The comment at `heapfeed.rs:363-366` measured the graphics queue standing 0.73 ms behind the copy queue in the city, roughly halved by the 2048-byte gap. On a GPU-limited RTX 2070 this wait is GPU idle time directly. Use `LARP_CARD_TIMES` to see "between lists: a submission sent and not begun, behind a wait for the copy queue".
- **Resizable BAR:** direct mode is the only way to skip the copy queue, and it needs GPU upload heaps. RTX 20-series cards are not, to my knowledge, given Resizable BAR by NVIDIA (it came with the 30 series) **(unsure)**, so on the owner's PC the copy-queue path is what runs regardless of the switch.

## Risks, bugs and oddities
1. **Doc says direct mode is automatic, code says off.** `direct.rs:1` says "(automatic; ...)" but `wanted()` defaults off (`direct.rs:62-79`, test `direct_is_opt_in_by_default`). Confidence high (documentation only).
2. **Lost bytes on upload failure in the sharded send.** `flush_sharded_batch` returns as soon as a chunk cannot be cut (`heapfeed.rs:1616-1619`); the remaining blocks of that epoch are then cleared by `send` (`heapfeed.rs:3756-3757`). The card keeps stale bytes for those ranges until the title writes them again. Only happens when no upload buffer can be made at all (out of memory). Confidence high that it drops; low that it happens on a 64 GB PC.
3. **1 ms sleeps on the submit thread in direct mode.** `direct::wait_written` falls back to `sleep(1 ms)` after spinning and 256 yields (`direct.rs:358-366`), whereas `writers_done` uses a proper address wait. Only with `LARP_HEAP_DIRECT`. Confidence medium.
4. **Submit thread can wait for preempted title threads.** `writers_done` (`heapfeed.rs:2057-2088`) blocks the submission until every unlocked copy is done. Logged once over 2 ms; also recorded as a `HITCH_HEAPFEED` hitch. Confidence high that it can stall; size unknown.
5. **Fault reads become zeros.** `take` fills with zeros when both the safe copy and the kernel read fail (`heapfeed.rs:915-930`). Counted in the frame line. Confidence high; rare.
6. **Identical branches in `cut`.** Both arms call `direct::cut_locked(number)` (`heapfeed.rs:104-109`); the only difference is holding the feed lock. Intended (comment), but reads like a mistake. Low.
7. **Stale comments in tests.** `heapfeed.rs:3980`, `:3986`, `:4074` describe a 512-byte gap; the constant is 2048 (`heapfeed.rs:366`). The tests pass explicit values, so behaviour is fine. Low.
8. **Garbled log text.** The format string at `heapfeed.rs:3575` contains long runs of spaces ("begin          before it") from a lost line continuation. Cosmetic.
9. **Shard count is fixed at 8.** Not tied to the CPU (`heapfeed.rs:1290`); fine for 12 threads. Low.

## How it could be improved
1. **Tune `LARP_HEAP_GAP` on the owner's PC.** Try 4096 and 8192 with `LARP_CARD_TIMES=1`; compare "behind a wait for the copy queue" and the `lie` line. Fewer, larger copies mean less copy-queue time the graphics queue waits for. **[low-end] [stutter]** Impact medium, effort small (env var only).
2. **Wait only when a submission reads changed bytes.** Today every submission with copies waits on the copy queue. Tracking which 64 KiB stripes each list reads (the stripe machinery already exists in `direct.rs`) would let submissions that read nothing new start at once. **[low-end]** Impact medium to high on a GPU-limited card, effort large.
3. **For cards without Resizable BAR, try recording the heap copies at the start of the graphics list instead of the copy queue,** removing the cross-queue fence wait for small per-frame volumes (a few MB). Measure first **(unsure)**. **[low-end] [stutter]** Impact medium, effort medium.
4. **Keep, not drop, writes when upload memory fails** in `flush_sharded_batch`: leave the remaining writes buffered for the next send as the single-lock path does (`heapfeed.rs:3633-3637`). **[stability] [visual]** Impact low, effort small.
5. **Replace the 1 ms sleep in `direct::wait_written`** with the same `WaitOnAddress` scheme as `writers_done`. **[stutter]** Impact low (direct mode only), effort small.
6. **Fix the "automatic" wording** in `direct.rs:1` and the 512-byte test comments. **[maintainability]** Impact low, effort small.

## Related
- [[larp-gpu - video memory map (start here for VRAM)]]
- [[larp-gpu - placed buffer heaps, upload staging and copy slabs (heaps, staging, ownedslab)]]
- [[larp-gpu - card memory budget (cardmem, hostmem, placeline)]]
- [[larp-gpu - cardzones (GPU time zones, LARP_CARD_TIMES)]]
- [[larp-gpu - host (submission and presents)]]
- [[larp-gpu - shadow]]
- [[00 Start here]]
