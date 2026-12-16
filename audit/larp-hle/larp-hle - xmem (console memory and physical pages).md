---
crate: larp-hle
files:
  - crates/larp-hle/src/modules/xmem.rs (2246 lines)
  - crates/larp-hle/src/modules/xmem/placeholder_tests/wine_sentinel.rs (268 lines)
lines: 2514
tags: [audit, audit/larp-hle, topic/memory, topic/streaming, topic/stutter, topic/stability]
aliases: [xmem.dll, XMemAlloc, XMemVirtualAlloc, physical pages, XMemMapPhysicalPages, XMemMapPhysicalPagesScatter, placeholders, alias pool, low 4 GB cushion, commit limit, page file, working set statistics, title memory budget, XMemGetWorkingSetStatistics, write watch]
---
# Console memory (`xmem.dll`): allocations, physical pages and the memory report

**In one paragraph:** The Xbox gives a game direct control over memory: it can allocate "physical pages" (64 KiB chunks) and map them at whatever addresses it likes, even at two addresses at once, and its streaming system constantly maps and unmaps pages as the world loads. This module fakes all of that on Windows: ordinary allocations become `VirtualAlloc2` with address limits; physical pages become slices of page-file-backed sections, mapped as "views" over reserved address ranges ("placeholders"). It also answers the game's "how much memory am I using?" question, and today it answers with the *whole process's* memory, which is far over the game's budget. Mapping speed matters for streaming stutter; the memory report may matter for how much the game dares to stream.

## At a glance
| | |
|---|---|
| Job | `XMemAlloc`/`Free`, `XMemVirtualAlloc`/`Query`, physical page allocate/free/map/scatter-map, working-set statistics, memory transfer |
| Runs on | Any game thread that allocates or maps; the streaming pager's thread maps pages constantly while driving |
| Hot path? | Yes for mapping during streaming (`XMemMapPhysicalPagesScatter`); allocations are frequent but cheap |
| Depends on | Windows placeholder APIs (`VirtualAlloc2`, `MapViewOfFile3`, `UnmapViewOfFile2`), `larp_gpu` (regions, write-combined heap, title-memory guards, remapping fault handler, diagnostics) |
| Used by | The game; `d3d12x` gives `XMemAlloc`/`XMemFree` to the GPU device (`d3d12x.rs:20`); `apps/larp` calls `reserve_low4g_cushion` (`run.rs:139`) and `alias_pool_pages` (`hooks.rs:549`) |

## How it works

### Address rules (`address_range`, `xmem.rs:102`)
- Memory flagged 32-bit goes into the low 4 GiB.
- Everything else goes between 4 GiB and 2^40 (1 TiB) by default, or a lower limit if the flags ask. The console keeps game memory there and the game's ray-tracing (BVH) builder refuses addresses above it (Decision 0001).

### Low 4 GB cushion (`reserve_low4g_cushion`, `xmem.rs:117`)
Before the GPU device is created, 512 MiB (or 384, or 256) of low address space is reserved with no memory behind it, so driver mappings cannot fragment the low 4 GiB before the game's 185 MiB 32-bit graphics heap is made (LarpCity #736). If a later 32-bit allocation fails with out-of-memory, the cushion is released and the allocation retried once (`allocate_with_cushion`, `xmem.rs:185`).

### `XMemVirtualAlloc` (`xmem.rs:218`)
- Translates console flags: 2 MiB pages become 2 MiB alignment; console GPU/cache bits are dropped (`HOST_PROTECTION`, `xmem.rs:84`).
- A reservation of **64 KiB pages** without commit becomes a Windows **placeholder** (`MEM_RESERVE_PLACEHOLDER`), the only Windows memory that can later take mapped views (`xmem.rs:240-258`), and is remembered in `reservations` (`xmem.rs:305-307`).
- The **write-combined heap** may be committed on demand (`larp_gpu::wcdemand`, `xmem.rs:252`).
- Every address-chosen non-placeholder reservation gets `MEM_WRITE_WATCH` (`xmem.rs:266-268`): Windows tracks which pages were written, so the GPU side copies only changed pages (Decision 0007).
- Every region is reported to `larp_gpu::regions::reserved` (`xmem.rs:299`).
- Log: `XMemVirtualAlloc: failed` (warn) with size, flags and Windows error.

### `XMemAlloc` / `XMemAllocDefault` (`xmem.rs:398-496`)
- `XMemAlloc` calls the game's own allocator hooks if the game exports `__XMemAllocationHooks__` (it does), else the default.
- The default uses Rust's heap with a header and a **sharded registry** (32 mutex shards, `xmem.rs:44`) of every live block, so a free is checked against the trusted record, not the header (which the game could overwrite). Unknown frees log `xmem: ignoring free of unknown block` and do nothing.
- 32-bit requests become a whole `XMemVirtualAlloc`.

### Physical pages
- `XMemAllocatePhysicalPages` (`xmem.rs:798`) makes one **page-file-backed section** per call. Normally committed whole (`SEC_COMMIT`). The game asks for about 6.1 GiB at once; if Windows refuses (errors 1450, 1455), the section is made reserved instead and each page is committed when first mapped (`xmem.rs:830-841`). Page numbers are counted in 4 KiB frames (`FRAMES`, `xmem.rs:872`), starting at 0x100000.
- **Alias pool** (`alias_pool_pages`, `xmem.rs:532`): the allocation whose page count equals the configured alias-pool size is made reserved and **never committed**: its targets live only on the GPU. A vectored exception handler commits a page if anything touches it anyway, with warning `alias pool: the title accessed its memory, the page committed` (logged for the first 8 and then each power of two).
- Each page gets a fixed place in its section the first time it is mapped, chosen from the address it is mapped at, so pages consecutive in the game's address space are consecutive in the section (`Physical::slice`, `xmem.rs:757`; `wanted`, `xmem.rs:779`). This is what allows long views.

### Mapping (`XMemMapPhysicalPages`, `xmem.rs:889`)
1. Takes the single global `PHYSICAL` mutex (`xmem.rs:785`).
2. If every page is already shown there, does nothing (`shown_already`, `xmem.rs:1042`).
3. Computes the affected range and tells the GPU side a remap is happening (`larp_gpu::title_memory_remapping`), which may **wait for any in-place reader of those bytes** while holding the table lock (`xmem.rs:912-932`). A game thread touching the range meanwhile faults, waits and continues.
4. `unmap` (`xmem.rs:1547`) takes away every view overlapping the range and remaps the parts outside it.
5. Maps one view per run of consecutive slices (`xmem.rs:945-977`), joining with neighbouring views of the same section up to `VIEW_MOST` = 64 pages = 4 MiB (`map_joined`, `xmem.rs:1164`). Fewer views keeps Windows (and especially Wine) fast: the comment measured 0.3-0.4 ms per call with 50,000 views under Wine.
6. `map` (`xmem.rs:1348`) replaces the placeholder with `MapViewOfFile3`, splitting or joining placeholders as needed, with a page-by-page fallback. Known placeholder shapes are tracked (`Placeholders`, `xmem.rs:688`) to skip unnecessary split calls.
7. New contents are committed (`commit`, `xmem.rs:1464`) and announced (`title_memory_remapped`, `title_memory_view`).
8. If a join fails, `map_lifted` (`xmem.rs:1208`) restores the neighbours that were lifted (from PR #1393).

`XMemMapPhysicalPagesScatter` (`xmem.rs:1061`) is what the streaming pager uses: it groups consecutive addresses into runs and calls the above once per run, skipping pages already shown.

### Commit limit crash message (`xmem.rs:1484-1491`, `commit_limit_message`)
If committing pages hits `ERROR_COMMITMENT_LIMIT`, a crash-log message is written: `larp: Windows commit limit reached while committing N bytes of physical pages ... System commit: X MiB of Y MiB in use. Close other applications or increase the Windows paging file size, then retry.`

### The memory report (`XMemGetWorkingSetStatistics`, `xmem.rs:1638`)
- `title_limit` = the console's GPU-optimal plus standard title memory, minus what the game transferred to the system.
- `title_used` = the **whole process's committed memory** (`PagefileUsage`, `xmem.rs:1651`): game memory *plus* Overproof's own memory (GPU copies, caches, the 16 GB zlib cache, shader caches) and driver memory.
- The comment records 27 GB "used" against a 13.5 GB limit in one run, and warns that a game budgeting streaming from these figures "believes it is far over its limit".
- Logged at the first call and every 1,024th: `title memory: the title asked how much it uses limit_mb=... used_mb=...` (debug). If this line appears often, the game is reading it.

### Other
- `XMemVirtualQuery` (`xmem.rs:325`): every committed page claims "graphics memory".
- `XMemTransferMemory` (`xmem.rs:1681`): bookkeeping only, rounded to 2 MiB.
- `XMemIsToolsMemAvailable`: always no (retail console).

## File by file
- `xmem.rs`: all of the above, plus tests: low-4 GB cushion retries (`xmem.rs:1723-1799`), neighbour recovery after a failed join (`xmem.rs:1801-1914`), real placeholder split/join behaviour on Windows (`xmem.rs:1916-2152`), and the default allocator's registry and frees (`xmem.rs:2154-2246`).
- `xmem/placeholder_tests/wine_sentinel.rs`: an ignored-by-default stress test (adapted from larpcity #6330) that maps 16 pages, runs two reader threads and one writer thread on them with raw `mov` instructions, and remaps the last page 4,000 times, checking that no retained page's contents change or move while views are cut and joined. It runs in a child process with a 30-second timeout so a crash cannot take down the test suite. A second test proves the checker detects swapped pages.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `address_range` | `xmem.rs:102` | Address window per flags |
| `reserve_low4g_cushion`, `allocate_with_cushion` | `xmem.rs:117-216` | Keep low 4 GiB free for the game |
| `host_alloc` | `xmem.rs:142` | `VirtualAlloc2` with address limits |
| `XMemVirtualAlloc` | `xmem.rs:218` | Console virtual allocation |
| `XMemAlloc`, `XMemFree`, `XMemAllocDefault`, `XMemFreeDefault` | `xmem.rs:398-496` | General allocator |
| `alias_pool_pages` | `xmem.rs:532` | Uncommitted GPU-only pool and its fault handler |
| `Section`, `Places`, `Slice`, `Page`, `Physical`, `Placeholders` | `xmem.rs:516-783` | Physical page bookkeeping |
| `XMemAllocatePhysicalPages`, `XMemFreePhysicalPages` | `xmem.rs:798-885` | Sections |
| `XMemMapPhysicalPages`, `XMemMapPhysicalPagesScatter` | `xmem.rs:889-1145` | Mapping |
| `map_joined`, `map_lifted`, `joins`, `lift`, `join`, `join_split`, `map`, `commit`, `reach`, `unmap` | `xmem.rs:1164-1612` | View management |
| `mapped_pages`, `shown_already` | `xmem.rs:1017-1057` | Queries |
| `XMemGetWorkingSetStatistics` | `xmem.rs:1638` | Memory report to the game |
| `XMemTransferMemory` | `xmem.rs:1681` | Memory transfer bookkeeping |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| (no env vars in this module) | | | |
| `VIEW_MOST` | 64 pages (4 MiB) | Largest joined view | `xmem.rs:1151` |
| `PAGE` | 64 KiB | Physical page size | `xmem.rs:508` |
| Cushion sizes | 512, 384, 256 MiB | Low address reservation | `xmem.rs:122` |
| Registry shards | 32 | Default allocator lock shards | `xmem.rs:44` |
| Default address ceiling | 2^40 | Non-32-bit memory | `xmem.rs:104` |
| `VODKA_TEST_XMEM_REMAP_CHILD` | test only | Child-process switch for the sentinel test | `wine_sentinel.rs:109` |
| Alias pool page count | from `apps/larp/src/hooks.rs:549` | Which allocation is the pool | `xmem.rs:533` |

## Log messages
- `xmem: reserved low address space for 32-bit title allocations` (info) / `xmem: could not reserve low address space before device creation` (warn).
- `xmem: released low address space and retried 32-bit allocation recovered=...` (info).
- `XMemVirtualAlloc: failed` (warn), `XMemVirtualAlloc: reserved 32-bit title placeholder` (info), `XMemVirtualAlloc: placed by the host` (debug).
- `xmem allocation hooks: looked up found=...` (debug).
- `xmem: ignoring free of unknown block` (warn).
- `physical pages: a section could not be committed whole, made reserved with its pages committed as they are mapped` (warn): Windows was short of commit at that moment; mapping will be slower (commit per page).
- `XMemAllocatePhysicalPages: allocated` (debug) / `XMemAllocatePhysicalPages: failed` (warn).
- `XMemMapPhysicalPages: unknown page` (warn).
- `physical pages: mapping failed` (warn), `physical pages: committing failed` (warn), `physical pages: could not fully restore lifted neighbour` (error).
- Crash log: `larp: Windows commit limit reached while committing ...` (see above).
- `alias pool: the title accessed its memory, the page committed` (warn).
- `title memory: the title asked how much it uses` (debug).
- `XMemTransferMemory: called` (debug).

## Performance
- **One global lock for all mapping** (`PHYSICAL`). While a remap waits for in-place GPU-side readers, every other mapping call waits too (comment `xmem.rs:918-929`, which also describes how to fix it). Diagnostics builds report this as "ms of them waiting for reads in place" on the mapping line of the GPU report.
- Each changed page of a joined view takes the whole view (up to 4 MiB) away and maps it back; a game thread touching it then faults and waits. Larger views mean fewer system views but larger gaps.
- Page-file-backed sections committed whole charge ~6 GiB of commit up front; with 64 GB RAM the owner should have a page file of a reasonable size (system-managed is fine) so commit never runs out, especially with the 16 GB zlib cache on top.
- `MEM_WRITE_WATCH` costs a little on every first write to a page but saves large GPU copies.

## Risks, bugs and oddities
- **The memory report counts everything as the game's.** `title_used` = process commit (`xmem.rs:1651`), which on the owner's PC includes up to 16 GB of zlib cache and all GPU-side copies. If the game throttles streaming when "used" exceeds "limit", this could directly cause pop-in. Whether it does is not known. Confidence high that the number is inflated; **unsure** about the effect.
- The global mapping lock held across a reader wait (`xmem.rs:918-932`) can stall the streaming pager's other maps. Confidence: high (documented in code), impact unmeasured.
- `Section::take` gives the last place again if all are taken (`xmem.rs:629`), which would alias two pages. The comment says there is one place per page, and pages are never given back, so it should not happen. Confidence: medium.
- `XMemFreePhysicalPages` only forgets page numbers; sections stay alive while views exist and are never shrunk. Confidence: high (intended).
- `XMemVirtualQuery` reports every committed page as graphics memory (`xmem.rs:338-342`), a documented shortcut. Confidence: high.

## How it could be improved
1. **Report only the game's own memory in `XMemGetWorkingSetStatistics`** **[pop-in]**: sum the game's own reservations and mapped pages (the code's own shortcut note at `xmem.rs:1659-1661` suggests it), or at least subtract layer caches; then check whether pop-in improves. Impact possibly high, effort medium.
2. **Release layer caches on commit failure** **[stability]**: before logging the commit-limit crash in `commit` (`xmem.rs:1484`), drop the zlib RAM cache and retry once. Impact medium, effort small.
3. **Do the reader wait outside the table lock** **[stutter] [pop-in]**: the steps are already written in the comment at `xmem.rs:923-929`. Impact medium, effort medium.
4. **Tune `VIEW_MOST`** **[stutter]**: smaller views mean shorter fault windows when one page changes; measure fault waits vs view count on Windows (the 0.3-0.4 ms per call figure is Wine). Impact low-medium, effort small.
5. **Warn the user at start if commit headroom is small** **[stability] [low-end]**: read `K32GetPerformanceInfo` at launch and log a clear "increase your page file" message before the game runs. Impact medium on 16 GB PCs, effort small.

## Related
- [[larp-hle - dstorage decoded zlib cache (inflate_cache, scratch, stats)]]
- [[larp-hle - dstorage (DirectStorage scheduler and workers)]]
- [[larp-hle - d3d12x and display]]
- [[larp-hle - world streaming and pop-in (overview)]]
- [[larp-gpu - regions]] and [[larp-gpu - pager]] (other agents)
