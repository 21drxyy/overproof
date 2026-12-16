---
crate: larp-gpu
files:
  - crates/larp-gpu/src/regions.rs (2430 lines)
lines: 2430
tags: [audit, audit/larp-gpu, topic/memory, topic/reservations, topic/alias-pool, topic/diagnostics]
aliases: [reservations table, XMemVirtualAlloc labels, alias pool, write-combined heap, coherent heap, GPU coherent, GPU execute-read, graphics heap, taken buffers, memory the GPU owns, stale read, window over taken buffer, issue 266, LARP_ALIAS_POOL_DUMP, in_committed_heap, owned, touches_taken, OwnedIndex, RangeSnapshot]
---
# The game's memory reservations, their console labels, and which memory belongs to the GPU

**In one paragraph:** On the console, every block of memory the game reserves carries labels: which processor may touch it (CPU, GPU, both), whether the GPU may read or write it, whether it is write-combined (fast to write, slow to read back) or "coherent". Windows has no such labels, so the runtime drops them. This file keeps them, by address, and answers fast questions the rest of the GPU layer asks thousands of times a frame: "is this address in the write-combined heap?", "in a coherent heap?", "in the graphics heap?", "is this memory the GPU's own, so its bytes on the PC are not the truth?". The most important use is the **alias pool**: memory the game re-uses for many render targets in one frame. Treating it as GPU-only saves about 128 MB of copying per frame (`regions.rs:115-118`). In diagnostics builds it also counts, per reservation, how many bytes the layer copied, compared and wrote back.

## At a glance
| | |
|---|---|
| Job | Remember every `XMemVirtualAlloc` reservation with its console flags; classify memory (alias pool, write-combined heap, coherent heaps, committed heaps, graphics heap, GPU execute-read, "taken" buffers); count copy traffic per reservation (diagnostics) |
| Runs on | `reserved` on the game's allocation threads (rare); the lookups on every recording and submission thread, many times per frame |
| Hot path? | Yes: `owned`, `touches_owned`, `touches_taken`, `in_committed_heap`, `in_execute_read`, `in_graphics_heap` are called from draw recording, list building, shadow copies and `safecopy` (66 call sites across 13 files) |
| Depends on | `larp_hle` (calls `reserved`, gives `MappedPages`); [[larp-gpu - shadow]] (for the pool line); [[larp-gpu - resource (heaps, resources, host textures)]] (texture census) |
| Used by | [[larp-gpu - safecopy (fast reads of title memory)]] (`in_committed_heap`), [[larp-gpu - bufobj (uploaded buffer objects)]] (`in_wc_heap`, `in_coherent`), [[larp-gpu - wcheap]] (`take`, `untake`), [[larp-gpu - shadow]], [[larp-gpu - draw]], [[larp-gpu - list]], [[larp-gpu - host (submission and presents)]], [[larp-gpu - rt]], [[larp-gpu - copystat (diagnostic copy and frame statistics)]] (`log`) |

## How it works

### 1. Recording a reservation
`reserved(base, len, kind, flags, protect, title_placed)` (`regions.rs:1329-1353`) is called by the runtime for each `XMemVirtualAlloc`. It:
1. Counts it (`RESERVED`, `regions.rs:1333`, read by `told()`).
2. `own()` updates the GPU-owned table for the alias pool (section 3).
3. `wc_heap()`, `coherent()`, `committed_heap()` record it in their own lists if it matches (sections 4-5).
4. Adds or updates a `Region { base, len, kind, flags, protect, counts }` in `REGIONS` (`regions.rs:92-103`). Nested reservations (parts of a placeholder the game split) are kept side by side; an address belongs to the **smallest** reservation holding it (`smallest`, `regions.rs:1355-1357`).
5. Re-publishes two lock-free snapshots: GPU execute-read ranges and graphics-heap runs (`regions.rs:1351-1352`).

### 2. The console labels
`words()` (`regions.rs:1732-1762`) spells them out: `flags & 3` = reached by CPU/GPU/both; `protect & 0xff` = CPU access; then bits 0x400 write-combined, 0x800/0x1000/0x2000 GPU none/read-only/read-write, 0x4000/0x8000/0x10000 GPU execute variants, 0x20000 GPU coherent, 0x40000 GPU uncached.

### 3. The alias pool and "memory the GPU owns"
- The game reserves its **alias pool** with one exact argument triple: `(kind 0x2040_2000, flags 0x23, protect 0x2404)` (`POOL`, `regions.rs:135`; reasoning `regions.rs:127-134`). The pool holds render targets and pass-lifetime buffers that share physical pages across passes that do not overlap in time.
- No CPU code of the game reads or writes pool bytes (`regions.rs:113-114`). So a host copy of a range wholly in the pool is a **card-only buffer**: never refreshed from PC memory, shader writes not snapshotted or compared, GPU copies done on the card (`regions.rs:120-125`). Before this, each copy-back into one resource marked every resource sharing those pages as written, costing about 128 MB a frame of re-reads (`regions.rs:115-118`).
- `own()` (`regions.rs:1211-1267`): a new pool reservation replaces all earlier pool ranges ("one pool at a time": the game releases the whole pool before reserving the next, `regions.rs:1222-1234`). Any other reservation that we placed over pool addresses cuts them out (`regions.rs:1243-1262`). The game frees a pool with `VirtualFree`, which this module does not see, so the next reservation is the signal.
- **Taken buffers**: buffers of the write-combined heap that [[larp-gpu - wcheap]] hands to the GPU from creation to release (`Owner::Taken`, `regions.rs:139-145`; `take`/`untake`, `regions.rs:938-962`).
- Both live in one `OwnedIndex` (`regions.rs:335-522`): a `BTreeMap` of disjoint ranges under an `RwLock`, plus a **seqlock summary** (`OwnedFast`, `regions.rs:266-333`) of per-owner counts and bounding boxes. A seqlock is a version counter: the writer bumps it to odd, writes, bumps to even; readers retry or fall back if it changed. The common questions (one pool, zero or one taken buffer, or an address outside both boxes) are answered with no lock at all (`owned`, `regions.rs:357-373`).
- Questions answered: `owned` (all of a range is the GPU's), `touches_owned`, `touches_taken`, `in_taken`, `taken_meeting`, `taken_ranges` and `taken_gap` (for issue #266: a mirror "window" of title memory must not cover a taken buffer, or it shows stale bytes, `regions.rs:442-486`), `pool_ranges`, `pool_range_of` (`regions.rs:892-989`).

### 4. Heaps the game commits at reservation
- **Write-combined heap**: exact triple `(0x2000_3000, 0x283, 0x2404)` (`WC_HEAP`, `regions.rs:592`). Buffers with CPU kind 0/1 come from it. `in_wc_heap`, `meets_wc_heap` (`regions.rs:714-737`) use an `RwLock<Vec>` behind an `ANY_WC_HEAP` flag.
- **Coherent heaps**: any reservation whose protection has bit 0x20000 (`GPU_COHERENT`, `regions.rs:785`); `in_coherent` (`regions.rs:794-804`).
- **Committed heaps** (`regions.rs:820-887`): write-combined or coherent reservations made with `MEM_COMMIT` and read-write protection. These are plain committed memory for the whole run, so [[larp-gpu - safecopy (fast reads of title memory)]] can read them directly with no checks. The first 16 are kept in a lock-free array (`COMMITTED_FAST`, `regions.rs:832-835`); `in_committed_heap` (`regions.rs:841-864`) is a short loop of atomic loads.

### 5. Graphics heap and execute-read
- **Graphics heap**: reservations with XMem flags 0x27 (`GRAPHICS_HEAP`, `regions.rs:1500`): the transient pool and frame heaps the game hands out anew every frame. `in_graphics_heap` and `graphics_heap` use a seqlock snapshot of merged runs (up to 8, `RangeSnapshot`, `regions.rs:607-699`; `publish_graphics_heap`, `regions.rs:1300-1321`), falling back to a scan.
- **GPU execute-read**: protection bit 0x8000 (`regions.rs:1392`); only the transient pool carries it, and the GPU never writes it. `in_execute_read` (`regions.rs:1398-1413`) is exact only when no smaller reservation shadows it; the snapshot marks "overflow" when one does (`publish_exec_read`, `regions.rs:1270-1297`).

### 6. Counting (mostly diagnostics)
Per reservation, 23 counters (`Count`, `regions.rs:27-71`): refreshes and their bytes and time, reads into host copies (and why: first copy, written, not watched, a root view by size, a final range, `Why`, `regions.rs:75-90`), all reads, compares after submissions and bytes written back, plus GPU-owned figures (refreshes skipped, unbacked shader writes, card-side copies, writes into pool memory). Bytes are split at reservation borders (`count`, `regions.rs:1373-1385`). `log()` prints them (`regions.rs:1766-1899`), called only from the diagnostics frame report.

Counted in **every** build and said once each:
- `REFUSED` (`regions.rs:1603-1645`): 9 kinds of things that still went through title memory where the GPU owns it (rectangle lists not drawn, read-backs not made, bottom-of-pipe writes in title memory only, constants read from title memory, title copies not made, windows made over it...).
- `STALE` and `stale_read` (`regions.rs:1676-1721`): a read of title memory inside a taken buffer: the bytes are not what the GPU holds. Error-logged per reader for the first 16, then at each power of two.
- `window_over_taken` (`regions.rs:1654-1670`): a mirror window made partly over a taken buffer (issue #266).

### 7. Alias pool report and dump (diagnostics)
`log_pool` (`regions.rs:1033-1204`) lists what the pool holds: buffer copies, window copies, texture host copies, and with `MappedPages` from `larp_hle` (`regions.rs:999-1015`) how many distinct physical pages the game mapped under the pool and how many of them lie under a host copy. With `LARP_ALIAS_POOL_DUMP=1` it writes one line per pool resource with its physical page numbers, so it can be worked out offline which host copies could share memory (`regions.rs:1027-1032`, `regions.rs:1064`).

## File by file
**`crates/larp-gpu/src/regions.rs`** (2430 lines). 1-105: design comment, counters, `Region`, `REGIONS`. 107-246: the alias pool signature, `Owner`, `OwnedTable`. 248-522: `OwnedFast` seqlock and `OwnedIndex` queries. 524-581: `OWNED`, taken-buffer bookkeeping, `taken_met`, `meeting`. 583-705: write-combined heap signature and `RangeSnapshot`. 707-933: write-combined, coherent and committed heap lists and the public wrappers. 935-1015: `take`/`untake`, pool queries, `MappedPages`. 1017-1204: `log_pool` (diagnostics). 1206-1353: `own`, snapshot publishing, `reserved`. 1355-1598: counting helpers, execute-read, graphics heap, `read_any`, `compared`, `kept`, `unbacked`, `on_card`, `into`. 1600-1729: `REFUSED`, `window_over_taken`, `stale_read`. 1731-1899: `words`, `log`. 1901-2430: tests: owned-index exactness against a reference map through inserts, pool cuts and removals; overlapping ranges force the locked path; a 4-reader concurrent seqlock stress; execute-read and graphics-heap snapshots against the slow path (including shadowing and overflow); `RangeSnapshot` never tears under concurrent publish; issue #266 `taken_ranges`/`taken_gap`; an ignored benchmark of the seqlock vs `RwLock`.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `reserved` | `regions.rs:1329` | Entry point for every game reservation |
| `POOL` / `WC_HEAP` | `regions.rs:135` / `592` | Exact argument triples that identify alias pool and write-combined heap |
| `OwnedIndex` / `OwnedFast` | `regions.rs:335` / `266` | GPU-owned ranges with a seqlock fast path |
| `owned` / `touches_owned` | `regions.rs:892` / `898` | Is (any of) this range the GPU's |
| `touches_taken` / `in_taken` / `taken_gap` | `regions.rs:907` / `913` / `931` | Taken-buffer queries (issue #266) |
| `take` / `untake` | `regions.rs:938` / `954` | A write-combined buffer becomes / stops being the GPU's |
| `in_committed_heap` | `regions.rs:841` | Lock-free check for the safe fast read path |
| `in_wc_heap` / `in_coherent` | `regions.rs:714` / `794` | Heap classification (RwLock) |
| `in_execute_read` / `in_graphics_heap` / `graphics_heap` | `regions.rs:1398` / `1504` / `1528` | Seqlock snapshot lookups |
| `refused` / `stale_read` / `window_over_taken` | `regions.rs:1636` / `1690` / `1654` | Problems counted in every build |
| `log` / `log_pool` | `regions.rs:1766` / `1034` | Diagnostics report lines |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `LARP_ALIAS_POOL_DUMP` | off | `=1`: per-resource physical-page dump of the alias pool (diagnostics builds) | `regions.rs:1064` |
| `HEAP_INLINE` | 8 | Ranges in each lock-free snapshot | `regions.rs:595` |
| `COMMITTED_FAST_CAP` | 16 | Committed heaps checked lock-free | `regions.rs:832` |
| `SAID_EACH` | 16 | Stale-read errors logged one by one before power-of-two only | `regions.rs:572` |

## Log messages
- `write-combined heap: its reservation (its buffers' final ranges)` (debug, `regions.rs:777`).
- `alias pool: its reservation (its memory is the GPU's)` (debug, `regions.rs:1240`). If you never see this, the pool signature did not match and the 128 MB/frame saving is off.
- `alias pool: a reservation of it was given back: the title reserved its next pool` (debug, `regions.rs:1232`) and `... another reservation lies over it` (debug, `regions.rs:1251`).
- `memory the GPU owns: <kind> (said once; diagnostics builds count them with the reservations)` (warn, `regions.rs:1641`): see the 9 kinds at `regions.rs:1605-1615`.
- `memory the GPU owns: a window of title memory outside buffers is made partly over a buffer the GPU owns ...` (error, `regions.rs:1665`).
- `title memory read inside a buffer the GPU owns: the bytes there are not what the GPU holds ...` (error, `regions.rs:1717`): possible wrong data on screen from there on.
- Diagnostics: `the title's reservations: N`, `reservation 0x...+0x... (... MB): allocation type ...`, `title memory by the title's reservations, per frame: ...`, `by reservation ...`, `owned by the GPU: ...`, `memory the GPU owns: N alias pool ranges ...`, `memory of the alias pool: reserved ...`, `alias pool dump: ...` (`regions.rs:1770-1896`, `regions.rs:1039-1203`).

## Performance
- The hot lookups (`owned`, `touches_*`, `in_committed_heap`, `in_execute_read`, `in_graphics_heap`) are lock-free in the common case (seqlocks and atomics). They fall back to an `RwLock` read only for addresses inside a multi-range bounding box, during a concurrent publish, or when ranges overlap.
- `in_wc_heap`, `meets_wc_heap`, `in_coherent` always take an `RwLock` read when the heap exists (`regions.rs:719`, `regions.rs:732`, `regions.rs:799`). An `RwLock` read is cheap but still an atomic read-modify-write on a shared cache line, which recording threads contend on.
- The per-reservation counters (`count`, `counters`) scan **all** reservations for every border crossed (`regions.rs:1361-1369`): O(number of reservations) per call. Fine for diagnostics.
- Memory: tiny (a few hundred reservations at most).
- For the owner's PC, the big effect is indirect: correct alias-pool detection removes about 128 MB/frame of PC-side copying and comparing (CPU time on 6 cores).

## Risks, bugs and oddities
1. **Release builds still call `regions::why` on a hot path** (medium confidence). `shadow.rs:3800` and `shadow.rs:3811` (in `Shadow::take_exact`, a root view read by size) call `crate::regions::why(...)` with no `cfg(feature = "diagnostics")`. `why` takes the `REGIONS` read lock and does the O(n) border scan (`regions.rs:1460-1475`), filling counters that only the diagnostics report reads. Pure waste in normal builds.
2. **Exact-signature detection** (medium). The alias pool and write-combined heap are recognised only by exact argument triples (`regions.rs:135`, `regions.rs:592`). A game patch that changes one flag silently turns off the alias-pool optimisation (back to ~128 MB/frame of extra copying) with only a missing debug line as the clue.
3. **"One pool at a time" assumption** (low). A second pool reservation deletes every earlier pool range (`regions.rs:1225-1234`). If the game ever kept two pools alive, the first would wrongly become CPU memory again.
4. **Pool release is inferred** (low). `VirtualFree` of the pool is not seen; the pool range stays "GPU-owned" until another reservation lands over it (`regions.rs:527-531`).
5. `count()` / `into()` call `owned(at, 1)` per border inside the loop while holding the `REGIONS` read lock (`regions.rs:1587-1597`); fine, but a lock-order note: `TAKEN_FRAME` is locked after `OWNED` (`regions.rs:538`), and `taken_met` takes both (`regions.rs:548-549`).

## How it could be improved
1. **Gate the counting calls in release builds** (`regions::why`, `read`, `refreshed`, `asked`): make the functions empty when `diagnostics` is off, or add the `cfg` at `shadow.rs:3800/3811`. **[low-end] [stutter]** Impact: low-medium (removes a lock + scan per by-size root view). Effort: small.
2. **Seqlock snapshots for `WC_HEAPS` and `COHERENT`**, like `COMMITTED_FAST` (`regions.rs:832`): removes `RwLock` traffic from recording threads. **[stutter]** Impact: low. Effort: small.
3. **Warn at startup when no alias pool or write-combined heap was recognised** after N frames, naming the closest reservation's flags. Protects the 128 MB/frame saving against game updates. **[stability] [maintainability]** Impact: medium (insurance). Effort: small.
4. **Use the alias pool dump to share VRAM**: the pool's resources share physical pages on the console, but on the host each texture host copy is its own memory unless [[larp-gpu - poolheap]] places it. Following the dump's data to alias more host copies would cut VRAM on an 8 GB card that is 96% full. **[low-end] [pop-in]** Impact: potentially high. Effort: large.

## Related
- [[larp-gpu - wcheap]]
- [[larp-gpu - shadow]]
- [[larp-gpu - poolheap]]
- [[larp-gpu - safecopy (fast reads of title memory)]]
- [[larp-gpu - bufobj (uploaded buffer objects)]]
- [[larp-gpu - copystat (diagnostic copy and frame statistics)]]
- [[larp-gpu - pager (streamed memory allocator)]]
