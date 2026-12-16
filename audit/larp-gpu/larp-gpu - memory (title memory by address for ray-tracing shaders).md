---
crate: larp-gpu
files:
  - crates/larp-gpu/src/memory.rs (701 lines)
lines: 701
tags: [audit, audit/larp-gpu, topic/ray-tracing, topic/memory, topic/shaders]
aliases: [title memory by address, raw address shaders, SLOT_MEMORY, memory directory, fault notes, page faults GPU, numbered copies, BVH walk memory, ray tracing structures memory, IDLE_FRAMES, COPIES 1023, memory::ready, no number left for another copy]
---
# Title memory by address (for shaders that walk the console's ray-tracing structures)

**In one paragraph:** A few of the game's GPU programs do not read their data through normal "views"; they follow raw 40-bit memory addresses, like a CPU following pointers. On the console these are the programs that walk the console's own ray-tracing structures (the tree of boxes used to trace rays), which live in plain game memory. A PC GPU cannot read the game's PC memory at an arbitrary address, so this file builds a **directory**: for every 64 KiB page of the game's address space, which card copy holds that page and where in it. The translated shader looks the page up in the directory before every access. A page not in the directory is a **lost access** (reads give 0, writes are dropped); the shader writes the page number into a **fault list**, and the CPU adds that page next frame. Before every dispatch that uses such a shader, this file also makes sure everything the dispatch obviously names is present, and keeps the card copies up to date. It is mostly relevant with ray-traced lighting on.

## At a glance
| | |
|---|---|
| Job | Map title addresses to card copies for raw-pointer shaders; keep copies numbered, visible in each view heap, refreshed and (if the shader writes) compared back |
| Runs on | The game's recording threads, inside `draw.rs:5207` before each dispatch of such a shader; fault reading once per frame on the first such dispatch |
| Hot path? | Yes when ray tracing is on: every list containing such a shader refreshes every copy named in the last 8 frames, under one global mutex |
| Depends on | [[larp-gpu - shadow]] (the copies: `find`, `refresh`, `gpu_writes`), [[larp-gpu - pieces (streamed buffers on the card)]] (`holds`, `LARGE`), [[larp-gpu - texture]] (`committed`), [[larp-gpu - descriptor]] (`HostHeap` slots), [[larp-gpu - host (submission and presents)]] (`shared_buffer`, `card_mapped_buffer`), `larp_shader::emit::{MEMORY_PAGES, MEMORY_FAULTS}` |
| Used by | [[larp-gpu - draw]] (`draw.rs:5207`), [[larp-gpu - descriptor]] (`forget_heap`), [[larp-gpu - bufobj (uploaded buffer objects)]] (`directory_declared` count), [[larp-gpu - copystat (diagnostic copy and frame statistics)]] (`where_text`) |

## How it works

### 1. The three GPU buffers
Made on first use by `Memory::new` (`memory.rs:161-219`):
- **Directory**: two dwords per 64 KiB page: the copy's number (0 = none) and the page's byte offset in that copy (`memory.rs:12-15`). `MEMORY_PAGES` is 2^21 pages (`crates/larp-shader/src/emit/shader.rs:243`), so the directory is 16 MiB and covers the first 128 GiB of title addresses. It is put **in the card's memory but CPU-mapped** (`D3D12_HEAP_TYPE_GPU_UPLOAD`) when the host supports it, because every pointer step of a tree walk reads it first (`memory.rs:174-187`). Otherwise it is in the PC's memory and every lookup crosses the PCIe bus (`memory.rs:188-193`). `card_mapped_buffer` returns nothing unless `D3D12_OPTIONS16` says GPU upload heaps are supported (`host.rs:17201-17231`), which needs Resizable BAR (unsure whether the owner's RTX 2070 has it; NVIDIA did not officially enable Resizable BAR on 20-series cards).
- **Faults**: 4096 dwords (16 KiB) in PC memory (`memory.rs:200-205`, `MEMORY_FAULTS`, `shader.rs:245`). Shaders write a page number there when they find a page empty.
- A **CPU mirror** of the directory (`entries`, `memory.rs:66-69`) so the CPU never reads the GPU-side buffer back.

### 2. Numbered copies
- The card copies themselves are the ones every other access uses ([[larp-gpu - shadow]]: a title buffer's copy, or a 4 MiB "window" of memory outside buffers) (`memory.rs:7-9`).
- Up to 1023 copies can have a number at once (`COPIES`, `memory.rs:53`). Each view heap gets a run of 1024 slots: slot 0 a null view, slot n a raw unordered access view of copy n (`memory.rs:16-18`, `memory.rs:605-633`).
- A big streamed-buffer copy (pieces' 256 MiB buffers) is numbered per 256 MiB **section** because a raw view reaches at most 2^27 dwords and a directory offset is 32 bits (`SECTION`, `memory.rs:58-61`; `memory.rs:263-267`).
- `map(address)` (`memory.rs:224-324`) gives a page its copy:
  1. Pages past the directory, or not the game's memory, are refused (and refused pages are remembered for the frame, `memory.rs:227-247`). "The game's memory" = a piece's address or committed memory (`memory.rs:244`).
  2. Finds the copy a root view at that address would get, preferring one that holds the whole page (`memory.rs:250-256`). Copies without unordered access cannot be used (`memory.rs:258-261`).
  3. If the copy has no number, takes one (`number`, `memory.rs:368-386`: a freed one, a new one, else the copy named longest ago if that was at least 8 frames ago). If none is free, it warns once and the page stays empty (`memory.rs:272-282`).
  4. Fills directory entries for **every** whole page the copy covers, not just the one asked (structures span more than 64 KiB) (`memory.rs:286-302`).
- Directory writes are ordered: offset first, then number, with a fence, so a shader never sees a number without its offset (`fill`, `memory.rs:337-348`); emptying is the reverse (`empty`, `memory.rs:352-363`).
- `give_back` empties all pages that show a copy, frees the number, and the view heaps show the next owner when next refreshed (`memory.rs:393-405`).

### 3. Before each dispatch: `ready`
`ready(list, heap, addresses, constants, writes)` (`memory.rs:568-701`):
1. Once per frame: clear refused pages and read the fault list, giving every faulted page its copy (`take_faults`, `memory.rs:409-437`). Each faulted page was a lost access last frame (warned up to 50 times).
2. For every root view address of the dispatch: the copy around it and the 4 MiB after it (`name`, `memory.rs:441-444`).
3. Guesses addresses in root constants: a pair `(low dword >= 0x10000, high dword 1..255)` as a 40-bit address, or one dword >= 0x01000000 as an address in 256-byte units (`memory.rs:590-603`). A wrong guess just names memory nothing reads.
4. Makes sure this view heap has its run of 1024 slots and that each slot shows the copy that has that number now (`memory.rs:604-633`).
5. **Per list, once per hand-out of numbers**: for each numbered copy named in the last 8 frames (`IDLE_FRAMES`, `memory.rs:131`):
   - brings it up to date from title memory before the list runs (`refresh(..., Who::RtWhole)`, `memory.rs:682-684`);
   - if the shader can store by address, **declares the whole copy written by the GPU** (`gpu_writes`, `memory.rs:692`), so after the submission the CPU compares the copy with title memory and writes changed bytes back. CPU-written buffer objects are excluded (`memory.rs:685-690`).
   - Copies not named in 8 frames are skipped (`memory.rs:676-681`). Before this rule, one run brought all 1,023 copies up to date per list: over 4 GB a list, most of 31 GB a frame (`memory.rs:648-652`).
6. Keeps the directory and fault buffers alive for the list (`memory.rs:696-699`) and returns where they are and the heap slot base.

## File by file
**`crates/larp-gpu/src/memory.rs`** (701 lines). 1-38: design comment, including the admitted shortcut that every list refreshes all recently named copies and declares them written; a dirty-page mask written by the shader "would bound both" (`memory.rs:32-38`). 40-158: constants, `Memory`, `Numbered`, `HeapRun`, counters, the global `MEMORY` mutex, `Ready`. 160-445: `Memory::new`, `map`, `entry`/`fill`/`empty`, `number`, `give_back`, `take_faults`, `name`. 447-464: helpers, `forget_heap` (drop a heap's slot run when the heap dies). 466-560: diagnostics (`directory_in_pc`, `where_text`, `numbered`, `report`). 562-701: `ready`. No tests in this file.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `ready` | `memory.rs:568` | Before a raw-address dispatch: map, refresh, declare writes |
| `Memory::map` | `memory.rs:224` | Give a page (and its whole copy) a directory entry |
| `Memory::number` / `give_back` | `memory.rs:368` / `393` | Allocate / recycle one of 1023 copy numbers |
| `take_faults` | `memory.rs:409` | Read the GPU's fault list once a frame |
| `fill` / `empty` | `memory.rs:337` / `352` | Ordered directory writes |
| `forget_heap` | `memory.rs:459` | Drop a view heap's slot run |
| `report` / `where_text` | `memory.rs:538` / `487` | Diagnostics |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `COPIES` | 1023 | Copies that can be numbered at once | `memory.rs:53` |
| `IDLE_FRAMES` | 8 | Frames a copy must go unnamed before it is skipped/recycled | `memory.rs:131` |
| `CELL` | 4 MiB | Extra memory named after each address | `memory.rs:55` |
| `PAGE` | 64 KiB | Directory page | `memory.rs:57` |
| `MEMORY_PAGES` / `MEMORY_FAULTS` | 2^21 / 4096 | Directory size (16 MiB) / fault list size | `larp-shader` `shader.rs:243-245` |
No environment variables.

## Log messages
- `title memory by address: a shader reads or writes through raw addresses` (debug, `memory.rs:172`): first such shader.
- `title memory by address: the directory is in the card's memory` (debug, `memory.rs:185`) or `... the host maps no buffer in the card's memory; the directory is in the PC's` (debug, `memory.rs:189-191`): **search this** to know whether your 2070 takes the slow path.
- `title memory by address: no number left for another copy (none given back: every numbered copy was named in the last frames); its pages read zeros` (warn once, `memory.rs:276-280`): too many copies in use; ray tracing reads zeros there.
- `title memory by address: shaders touched pages that had no copy (those accesses read 0 or were dropped); the copies are made now` (warn, first 50, `memory.rs:427-431`): each is a one-frame lost access (possible flicker/noise in ray-traced lighting).
- Diagnostics: `title memory by address: numbered copies X of 1023, ...` (`memory.rs:547-551`).

## Performance
- **One global mutex** (`MEMORY`, `memory.rs:150`) held through the whole of `ready`, including calls into `refresh` and `gpu_writes` for every recently named copy (`memory.rs:671-694`). Recording threads that dispatch such shaders queue on it.
- **CPU copy and compare cost**: with `writes`, every recently named copy (often dozens of 4 MiB windows, `memory.rs:51-52` notes about 50 in a cutscene frame) is declared GPU-written per list, so after the submission the CPU snapshots/compares them. This is CPU-heavy on a 6-core.
- **GPU cost**: each pointer step reads the directory first. If the directory is in PC memory (no GPU upload heap), that read crosses PCIe. The Ryzen 5 5600G only has PCIe 3.0, so it is slower still.
- **Descriptor slots**: 1024 slots per view heap, held for the heap's life (`memory.rs:606-608`).
- **VRAM**: the directory is 16 MiB (only if on the card); copies are shared with [[larp-gpu - shadow]].

## Risks, bugs and oddities
1. **Lost accesses for one frame** (high confidence, by design). A pointer the shader reads from memory cannot be predicted; the first touch of a new page reads 0 (`memory.rs:24-31`). Can show as a one-frame wrong ray hit or noise when new geometry appears.
2. **Directory over PCIe on cards without GPU upload heaps** (medium). On the owner's RTX 2070, likely (unsure) the slow path (`memory.rs:188-193`).
3. **Whole-copy writes declared** (high). Declaring entire copies written (`memory.rs:692`) makes the CPU compare megabytes after each list even if the shader stored a few bytes. The file itself flags it (`memory.rs:36-38`).
4. **Heuristic constants** (low). Constant pairs that only look like addresses name random memory and add copies (`memory.rs:590-603`).
5. **Copies stale when reached only by pointer** (medium, documented shortcut). An idle copy reached only through a pointer read from memory (no root view, no constant, no fault) is read "as it stands", not refreshed (`memory.rs:653-656`).

## How it could be improved
1. **Shader-written dirty-page mask**: have the translated shader set one bit per 64 KiB page it stores to, and compare/write back only those pages. The code's own comment proposes this (`memory.rs:36-38`). **[stutter] [low-end]** Impact: high when ray tracing is on. Effort: large (shader translator + host).
2. **Card-resident directory without Resizable BAR**: keep the directory in a default (VRAM) heap and upload only changed entries with a small copy before each submission (the CPU knows every `fill`/`empty`). Removes a PCIe read from every pointer step on cards like the 2070. **[low-end]** Impact: high for ray-traced lighting cost (unsure how much of the 11-17 ms RT time this is). Effort: medium.
3. **Shrink the lock**: decide the copies to refresh under `MEMORY`, then release it before calling `refresh`/`gpu_writes`. **[stutter]** Impact: medium on 6 cores. Effort: small.
4. **Pre-fault neighbours**: when a page faults, also number the copies of its neighbouring pages next frame, to cut repeat lost accesses while driving. **[visual] [pop-in]** Impact: low-medium. Effort: small.
5. **Log the fault rate per frame in F9** (faulted pages per frame) to link ray-tracing noise to lost accesses. **[maintainability]** Impact: low. Effort: small.

## Related
- [[larp-gpu - shadow]]
- [[larp-gpu - draw]]
- [[larp-gpu - rt]]
- [[larp-gpu - bvh]]
- [[larp-gpu - pieces (streamed buffers on the card)]]
- [[larp-shader - ray query sites (sites.rs)]]
