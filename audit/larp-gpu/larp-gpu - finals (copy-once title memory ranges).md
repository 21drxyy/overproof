---
crate: larp-gpu
files:
  - crates/larp-gpu/src/finals.rs (1641 lines)
lines: 1641
tags: [audit, audit/larp-gpu, topic/title-memory, topic/host-copies, topic/streaming, topic/cpu-cost]
aliases: [larp-gpu - finals, finals, final ranges, copy once ranges, Held, finals refresh, LARP_STREAMED_FINAL_CHECK, LARP_WCHEAP_FINAL_CHECK, FinalsIndex, seqlock bounds]
---
# Final ranges: title memory that is copied once and then trusted

**In one paragraph:** The game (the "title") keeps lots of data in its own memory that the GPU needs, so VODKA keeps **host copies** of it (see [[larp-gpu - shadow (host copies of title memory)]]). Normally, before every submission VODKA has to ask "did the game write here since last time?" through the **write watch** (Windows keeps a dirty bit per 4 KiB page) and **guards** (pages made read-only so a write traps), which costs CPU time. Some memory, though, the game itself *promises* not to touch: a streamed texture chunk after the game placed it, or a buffer of the write-combined heap after the game closed its write lock. `finals.rs` keeps a list of these promised-untouched address ranges, called **final ranges**. A host copy takes a final range's bytes **once per generation** (each time it becomes final it gets a new number) and afterwards skips it entirely: no write-watch question, no guard, no re-copy. When the promise ends (the game releases, re-locks or re-allocates the memory, or VODKA itself writes there) the range stops being final and normal tracking takes over again. Diagnostics builds can also verify the promise with checksums.

## At a glance
| | |
|---|---|
| Job | Keep a thread-safe table of address ranges the game said it will not write, let host copies take them once and then skip them |
| Runs on | `make`/`end`/`end_origin`: the game's threads, inside the front end's detours (streamed placement and release, write-combined lock/unlock/create/release). `touches`/`refresh`: whatever thread refreshes host copies at submission (`shadow.rs:3351`, `:3400`, `:3803`). `written`: any thread where VODKA writes title memory (`watch.rs:2506`, `:2660`, `:2699`) |
| Hot path? | Yes. `touches` is checked on every host-copy refresh and every write of ours; it is lock-free (`finals.rs:433-437`). `refresh` runs per buffer per submission when a final range lies in it |
| Depends on | `crate::streamed` (window A/B alias, `finals.rs:587`), `crate::host::read_into` (check), `crate::writers` (caller chains, diagnostics), `crate::frame::current`, `crate::wcheap::ended_by_us`, `blake3` (check) |
| Used by | [[larp-gpu - streamed chunks, write-combined heap and upload refill]] (`streamed.rs:157`, `:232`), [[larp-gpu - wcheap (write-combined heap events)]] (`wcheap.rs:694`, `:832`, `:895-906`, `:955`), [[larp-gpu - shadow (host copies of title memory)]] (`Held`, `refresh`), [[larp-gpu - watch (title memory write tracking)]] (`written`, `remapped`), [[larp-gpu - mips (streamed mip handles and kept textures)]] (`in_class`, `mips.rs:3466`), [[larp-gpu - regions (title reservations and GPU-owned memory)]] (`reading`/`read`, diagnostics), [[larp-gpu - copystat (diagnostic copy and frame statistics)]] (`report`), `draw.rs:3891` (`view_bound`, diagnostics) |

## How it works

### 1. The two classes of final range
`Class` (`finals.rs:43-51`) has two kinds:
- **`Streamed`**: a streamed resource's physical chunk, from its placement until its release. Made final by `streamed.rs:157` ("a placement"). The range is the address the GPU is given; the `origin` is the chunk's address in the pager's **window A** (`finals.rs:64-67`). The streaming pager maps the same pages at two addresses (window A and window B), see [[larp-gpu - pager (streamed memory allocator)]].
- **`WcHeap`**: a buffer of the game's **write-combined heap** (CPU memory the GPU reads, optimised for streaming writes) from the end of a write lock, or from its creation with initial data, until the next lock, its release, or a fresh allocation over it (`finals.rs:11-14`; callers `wcheap.rs:832`, `:899`). The `origin` is the buffer's allocation start, which a release names.

Each `Final` (`finals.rs:58-77`) stores `[start, end)`, a unique `generation`, the class, the origin and, in diagnostics builds, which event made it final (`how`), the game's call stack (`chain`) and check state.

### 2. The table and its lock-free fast check
- All final ranges live in one `BTreeMap` keyed by start; they **never overlap** (`finals.rs:94-99`). It sits in a `RwLock` inside the global `FINALS` (`finals.rs:305-308`, `:426`). Generations come from a global counter starting at 1 (`finals.rs:427`, `:549`).
- For each class the table also keeps a **count and `[min, max)` bounds** of its live ranges (`ClassBounds`, `finals.rs:79-92`). Inserts widen them in O(1) (`finals.rs:195-200`). Removals use `note_removed` (`finals.rs:124-172`): only if a removed range was the class's lowest or highest does it search the map from that point for the next range of the same class. Because ranges do not overlap, starts and ends rise together, so the search never has to scan the whole map.
- Those bounds are copied into `FinalsFast` (`finals.rs:229-238`), a 64-byte aligned block of atomics protected by a **seqlock** (a sequence number that is odd while a writer is updating; readers read the values and check that the number did not change). Writers call `begin_publish` before touching the table and `end_publish` after (`finals.rs:257-275`), always while holding the table's write lock. Readers call `snapshot` (`finals.rs:278-302`); if a write is in progress it returns `None`.
- `may_meet(from, to)` (`finals.rs:327-336`) answers "could `[from, to)` touch any final range?" from the snapshot alone. If a writer is busy it answers "maybe" (true), which is always safe. Because the two classes live in separate parts of the address space, a query that falls in the gap between them (graphics heap, coherent heap, alias pool) is rejected **without taking any lock** (`finals.rs:223-228`). The public `touches` is this check (`finals.rs:433-437`).
- `in_class(class, at)` (`finals.rs:359-370`, public `:454-458`): fast check, then a read lock and one map lookup. Used by `mips.rs:3466`.

### 3. Making a range final: `make`
`make(class, start, end, origin, how)` (`finals.rs:548-572`) takes a new generation, builds the entry (recording the game's call chain only if the class's check is on, `finals.rs:551`) and inserts it with `insert_replacing` (`finals.rs:187-202`, `:372-378`), which first removes every final range it overlaps. Those removed ranges are counted as `Ended::Replaced` (`finals.rs:568`). Returns the generation.

### 4. Ending final ranges
- `end(from, to, why)` (`finals.rs:516-536`): lock-free check, then a read-locked overlap test, and only if something overlaps does it take the write lock and remove (`finals.rs:380-389`). For `Ended::LockOpened` in diagnostics builds, it first re-checksums the ranges, because this is "the last moment the range's bytes are as its event left them" (`finals.rs:524-534`).
- `end_origin(class, origin, why)` (`finals.rs:541-543`, `:391-422`): ends all ranges of one write-combined buffer. It relies on an invariant spelled out at `finals.rs:395-399`: every buffer owns a disjoint chunk starting at its origin, so its ranges are contiguous in the map from the first key at or above `origin`. It checks under the read lock, then re-checks under the write lock, and removes with `take_while` (`finals.rs:205-220`).
- Reasons (`Ended`, `finals.rs:472-495`): `Replaced`, `Released` (`xmem_stream_free_single_chunk_q`), `ReleasedInMap` (`xmem_resource_map_release_q`), `CopiedBack` (VODKA puts what shaders wrote back into title memory), `Written` (any other VODKA write: a storage read, a title copy done in title memory), `LockOpened` (`tex_lock`), `BufferReleased` (`gbuf_release_parts`), `Allocated` (`gbuf_create_resource` without data).

### 5. VODKA's own writes: `written`
The game's promise covers only *its* CPU. VODKA also writes title memory. Before such a write, `written(at, len, copy_back)` (`finals.rs:580-590`) ends any final range there, so the write watch and guards cover the write as usual. It also ends the range at the **window-B alias** of the address, if `crate::streamed::alias` returns one (`finals.rs:587-589`), so a write through either window is caught.

`remapped(at, len)` (`finals.rs:597-606`) is called when the runtime remaps title memory (`watch.rs:3051`). It changes nothing: the pager unmaps a chunk only after release, and re-mapping maps the same pages back. It only counts (diagnostics).

### 6. Taking a final range once: `Held` and `refresh`
- Each host copy (`Shadow`) owns a `Held` (`finals.rs:611-645`; field at `shadow.rs:169`): a mutex-protected map from a final range's start to `(generation, list of byte intervals already copied)`.
- `refresh(held, from, to, path, copy)` (`finals.rs:731-820`) is called by `Shadow::update_final` (`shadow.rs:3389-3407`) and the by-size root-view path (`shadow.rs:3803`):
  1. Lock-free `touches`; if no final range overlaps, returns `None` and the caller does its normal work (`finals.rs:738-744`).
  2. Under the `Held` lock, it drops entries inside `[from, to)` whose range is no longer final at the same generation (`finals.rs:754-757`).
  3. For each overlapping final range, it records the gap before it as a **plain** piece (to be handled as before, with the write watch), resets the entry if the generation changed, and lists the parts not yet copied with `missing` (`finals.rs:759-789`).
  4. Outside the lock, it copies each missing part with the caller's `copy` closure and marks it held (`finals.rs:791-800`). `Held::mark` refuses to mark if another generation took the entry meanwhile (`finals.rs:620-629`), so a race just causes one more copy later, not stale data.
  5. Returns the plain pieces and the bytes copied (`finals.rs:819`).
- `merge_interval` (`finals.rs:648-657`) keeps the copied intervals sorted and merged using binary searches; `missing` (`finals.rs:660-678`) walks the gaps.

### 7. Diagnostics-only parts
All behind the `diagnostics` Cargo feature:
- `meeting` (`finals.rs:463-469`): lists overlapping ranges for the write-combined heap's classification (`wcheap.rs:1043`, `:1072`).
- `view_bound` (`finals.rs:825-839`): counts root views bound "by the engine's size" as inside one streamed chunk, partly inside, or outside.
- `Reader`, `reading`, `read` (`finals.rs:844-890`): a thread-local tag says who is about to read title memory (`regions.rs:1462-1465`, `bufobj.rs:821`); `read` (called from `regions.rs:1550`) counts bytes read inside final ranges per reader. This shows whether anything still reads final ranges more than once.
- `counts` (`finals.rs:893-990`): per class, per frame counters (made, ended by reason, remaps, skips and uploads per path, view placement, reads per reader, checks) plus "now" totals and three "ever" totals (ranges ended by copy-back, ranges whose bytes changed, ranges unreadable for a checksum). The streamed and write-combined modules print them in their frame lines; `report` just calls both (`finals.rs:1141-1145`).
- `check` (`finals.rs:995-1138`): with `LARP_STREAMED_FINAL_CHECK=1` or `LARP_WCHEAP_FINAL_CHECK=1` (`finals.rs:1002-1024`), a final range's bytes are hashed with BLAKE3 (first 8 bytes kept) at its first copy (`taken`, `:1062-1074`), again at most once per frame when a copy skips it (`passed`, `:1078-1087`), and when a game lock opens over it (`end`, `:527-534`). `again` (`finals.rs:1091-1137`) ignores a difference if the range ended while being read (`:1102-1107`); otherwise it warns once per range.

## File by file
- **`crates/larp-gpu/src/finals.rs`** (1641 lines): the whole mechanism. Lines 1-37 module docs; 39-470 the table (`FinalsTable`, `FinalsFast` seqlock, `FinalsIndex`, overlap helpers); 471-606 the public events (`Ended`, `end`, `end_origin`, `make`, `written`, `remapped`); 608-678 `Held`, `merge_interval`, `missing`; 680-710 test `held_ranges_merge_adjacent_parts_and_keep_gaps`; 712-820 `Path` and `refresh`; 822-1145 diagnostics (`view_bound`, readers, `counts`, `check`, `report`); 1147-1641 tests. Tests: a model-based test comparing the published seqlock bounds with a full recompute after scripted and 1,000 random inserts/removals (`:1167-1319`); exact per-class bounds and gap rejection (`:1321-1414`); `merge_interval` against a sort-and-merge reference (`:1416-1450`); a 4-reader/1-writer seqlock stress test checking no false "no overlap" answers (`:1452-1532`); `remove_origin` with adjacent origins and classes (`:1534-1570`); an ignored benchmark of per-class bounds versus the older single span (`:1572-1640`).

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `Class` | `finals.rs:43` | Streamed chunk or write-combined buffer |
| `Final` | `finals.rs:58` | One final range with its generation and origin |
| `FinalsTable` | `finals.rs:96` | Non-overlapping ranges by start plus per-class bounds |
| `FinalsFast` | `finals.rs:230` | Seqlock copy of the bounds for lock-free checks |
| `FinalsIndex` / `FINALS` | `finals.rs:305`, `:426` | The global table with its fast check |
| `touches` | `finals.rs:435` | Lock-free "might overlap a final range?" |
| `in_class` | `finals.rs:456` | Is this byte in a final range of this class? |
| `make` | `finals.rs:548` | Makes a range final with a new generation |
| `end` / `end_origin` | `finals.rs:516`, `:541` | Ends final ranges by address or by buffer |
| `written` | `finals.rs:580` | Ends final ranges before a write of VODKA's own (both windows) |
| `remapped` | `finals.rs:597` | Counts remaps over final ranges (no effect) |
| `Held` | `finals.rs:612` | Per host copy: what of each final range it holds, per generation |
| `refresh` | `finals.rs:731` | Copies missing parts of final ranges once; returns the rest for normal handling |
| `Ended` | `finals.rs:474` | Why a range stopped being final |
| `check::on` / `again` | `finals.rs:1002`, `:1091` | Diagnostics verification of the game's promise |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `LARP_STREAMED_FINAL_CHECK` | off (only `1` turns it on) | Diagnostics builds: checksum streamed final ranges and warn if their bytes change | `finals.rs:1007`, `:1018` |
| `LARP_WCHEAP_FINAL_CHECK` | off (only `1` turns it on) | Diagnostics builds: same for write-combined heap buffers | `finals.rs:1012`, `:1018` |
| `diagnostics` Cargo feature | build-time | Enables counts, checks and logs; release builds have none of it | throughout |

There is no switch to turn final ranges off; they are always on.

## Log messages
- `streamed chunks checked (LARP_STREAMED_FINAL_CHECK=1): ...` (debug, `finals.rs:1008`) and `write-combined heap checked (LARP_WCHEAP_FINAL_CHECK=1): ...` (debug, `finals.rs:1013`): the check is on.
- `streamed chunks: a final range's title bytes changed after its placement (LARP_STREAMED_FINAL_CHECK; said once per range)` (warn, `finals.rs:1114-1122`): something wrote a streamed chunk after the game placed it. Host copies of it may now be stale. Gives `address`, `title_address`, `size`, `generation`, `ranges_so_far`.
- `write-combined heap: a final range's title bytes changed with no lock of the title's open on it (...)` (warn, `finals.rs:1123-1134`): the game wrote a buffer without locking it. Adds `made_final_by`, `its_callers` and `found_at`.
- The per-frame counts appear in the streamed and write-combined frame lines (see their notes), not here.

## Performance
- **What it saves:** the reason this file exists is CPU time at submission. Without it every refresh of a host copy over a streamed chunk or write-combined buffer asks the write watch (`GetWriteWatch` system calls) and guards and may copy the bytes again. With it, those bytes are copied once and then skipped with nothing asked. On a 6-core CPU this helps the submission thread and reduces CPU-side hitches, though the owner's PC is mostly GPU-limited so frame rate gains will be small.
- **Fast check:** `touches` is about 8 atomic loads, no lock, no allocation (`finals.rs:278-302`, `:327-336`). Queries outside both classes' bounds cost almost nothing. The ignored benchmark (`finals.rs:1572-1640`) measures this against the older single-span design.
- **When inside the bounds:** a read lock on the `RwLock` plus a `BTreeMap` range walk. `overlapping` clones `Arc`s into a new `Vec` (`finals.rs:446-452`), and `refresh` allocates two more `Vec`s (`finals.rs:745-746`) and takes the host copy's `Held` mutex twice per part (lock in `refresh`, then again in `mark`). Since streamed chunks fill the streaming arena, almost every query inside the arena takes this slower path.
- **Writers:** `make`/`end` take the write lock; with many readers on the read lock, game threads in streaming detours can briefly wait. Std `RwLock` on Windows is an SRW lock (cheap, but not fair) **(unsure how contended it is in practice)**.
- **Memory:** one `Arc<Final>` per final range (~64 bytes release, more in diagnostics) plus one `Held` entry per range per host copy. No video memory.
- **Diagnostics check:** hashes whole ranges once per frame per skipped range; expensive, only for debugging.

## Risks, bugs and oddities
1. **Correctness rests on the game keeping its promise.** If anything writes a final range without going through an event VODKA sees, host copies stay stale, which could look like flickering or wrong geometry or textures. Only diagnostics builds can detect it (`finals.rs:995-1138`); release builds have no check and no off switch. By design, medium risk. Confidence medium.
2. **`Held` entries are pruned only inside the window being refreshed** (`finals.rs:754-757`). An entry for a range that ended outside any later refresh window of that host copy stays forever. Small slow memory growth if host copies cover changing windows **(unsure how often that happens)**. Confidence low.
3. **`end_origin` depends on an unchecked invariant** (`finals.rs:395-399`, `:205-211`): all of a buffer's ranges must be contiguous from its origin. If another range ever sat between them, `take_while` would stop early and leave some of the buffer's ranges final after release, which is a stale-data risk. Nothing enforces it at runtime. Confidence low (invariant looks sound today).
4. **Zero-length ranges** would never be found by `overlapping` (`range(..to)` with `to == start`) and would force a full `recompute_bounds` on re-insert (`finals.rs:192-194`). Callers appear to filter empty chunks (see the streamed note), so harmless today. Confidence low.
5. `may_have_origin_at_or_after` tests `origin <= c.max` (`finals.rs:356`), slightly looser than needed. Harmless (it only decides whether to look). Confidence high.
6. Naming: the module says "final" for "copy once, trust until told otherwise", which is easy to confuse with Rust or C++ `final`. Maintainability only.

## How it could be improved
1. **Add a runtime switch and a cheap sampled check in release builds** (for example `LARP_FINALS=0` to disable, and a 1-in-N range checksum with automatic fallback for a class if a change is seen). Gives a quick way to rule this out when users report corrupted textures. **[stability] [visual]** Impact medium, effort small to medium.
2. **Cut allocations in `refresh`**: use small inline vectors for `finals`, `plain` and `upload`, and walk the map under the read lock instead of cloning `Arc`s. Lowers per-submission CPU work and allocator churn on the 6-core CPU. **[stutter] [low-end]** Impact low to medium, effort small.
3. **Use finer bounds within the streaming arena** (for example a per-64 MiB bitmap of "has final ranges") so queries over arena areas with no final ranges skip the lock too. **[stutter]** Impact low, effort medium.
4. **Extend the idea to other memory the game promises not to touch** (for example vertex or index buffers that are written once and then only read) if the front end can see such events. Fewer write-watch queries means a lighter submission thread. **[stutter] [low-end]** Impact medium, effort large **(unsure which events exist)**.
5. **Prune `Held` entries when a range ends**, for example with a global "ended generations" counter that host copies sweep occasionally. **[stability]** Impact low, effort small.

## Related
- [[larp-gpu - shadow (host copies of title memory)]]
- [[larp-gpu - watch (title memory write tracking)]]
- [[larp-gpu - streamed chunks, write-combined heap and upload refill]]
- [[larp-gpu - wcheap (write-combined heap events)]]
- [[larp-gpu - pager (streamed memory allocator)]]
- [[larp-gpu - streamed textures (overview and pop-in guide)]]
- [[larp-gpu - regions (title reservations and GPU-owned memory)]]
- [[larp-gpu - mips (streamed mip handles and kept textures)]]
- [[larp-gpu - copystat (diagnostic copy and frame statistics)]]
- [[larp-gpu - host (refresh batch, title memory copies and host buffers)]]
- [[larp-gpu - diagnostics helpers (fillclose, vmcalls, writers, made)]]
- [[larp-gpu - crate overview]]
