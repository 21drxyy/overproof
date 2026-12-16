---
crate: larp-gpu
files: []
lines: 0
tags: [audit, audit/larp-gpu, topic/video-memory, topic/low-end, hub]
aliases: [VRAM, video memory, where does my VRAM go, 8 GB card, RTX 2070 memory, system RAM spill, every memory switch, memory env vars]
---
# Video memory map: where every MB goes (hub)

**In one paragraph:** This hub ties together the notes that decide how VODKA uses the graphics card's memory, with the owner's 8 GB RTX 2070 in mind. It has no code of its own. Read [[larp-gpu - card memory budget (cardmem, hostmem, placeline)]] for the policy and the exact numbers.

## At a glance
| | |
|---|---|
| Job | Index of VRAM-related notes and switches |
| Runs on | n/a |
| Hot path? | n/a |
| Depends on | the notes below |
| Used by | the owner, for searching |

## How it works
### The budget, in one picture (owner's card, 7.1 GiB DXGI budget assumed)
```
0 ............ 5,304 MiB ...... 5,816 MiB .......... 7,043 MiB .... 7,270 MiB
               cap with RR/FG   80% placement cap    target (96.9%) budget
               new copies above these go to PC RAM   far textures    Windows moves
                                                     thinned (lvl 2) memory to RAM
```
### Who holds VRAM (pools, `hostmem.rs:57`)
| Pool | Lives in | Note |
|---|---|---|
| streamed textures | D3D12MA heaps | [[larp-gpu - d3d12ma (D3D12 Memory Allocator and AMD compiler guard)]], [[larp-gpu - texheap]] |
| texture objects | committed / alias pool | [[larp-gpu - poolheap (alias pool sharing)]] |
| alias pool, shared | 1 tiled heap, HIGH residency | [[larp-gpu - poolheap (alias pool sharing)]] |
| title memory copies | committed or 16 MiB slabs, VRAM or PC RAM | [[larp-gpu - placed buffer heaps, upload staging and copy slabs (heaps, staging, ownedslab)]], [[larp-gpu - shadow]] |
| fed graphics heap | one card buffer | [[larp-gpu - heapfeed (fed graphics heap)]] |
| geometry, ray tracing, bind | 64 MiB buffer heaps, 4 MiB RT tile heaps | [[larp-gpu - placed buffer heaps, upload staging and copy slabs (heaps, staging, ownedslab)]] |
| upload, read-back | PC RAM | same |
| frame gen, sharpen, ray reconstruction | committed | other notes |

### What gets moved to system RAM
1. New host copies of title memory past the placement cap (`cardmem::may_place`), brought back only while use is under the cap (`placeline`).
2. Shared copy slabs (custom write-back L0 heaps) by caller choice (`ownedslab`).
3. Upload and read-back memory always lives in PC RAM by design.
4. Anything Windows chooses once total use passes the budget (not controlled by VODKA, except the alias pool's HIGH priority).

### Every memory switch in these notes
`--card-budget`, texture detail setting, `LARP_ALIAS_SHARE`, `LARP_ALIAS_TILED`, `LARP_ALIAS_OWN`, `LARP_ALIAS_WHOLE`, `LARP_ALIAS_SHARE_MIN`, `LARP_ALIAS_OVERLAP_LIMIT`, `LARP_ALIAS_LET_GO`, `LARP_RESIDENCY_ALIAS_POOL`, `LARP_PLACE_MOVE`, `LARP_MEM_LOG`, `LARP_LOG_STREAM_PRESSURE`, `LARP_CARD_HEAP_MB`, `LARP_HEAP_GROW_ONE`, `LARP_UPLOAD_HEAP_RETAIN`, `LARP_UPLOAD_TAILS`, `LARP_COPY_SLAB`, `LARP_SHADOW_SLABS`, `LARP_HEAP_GAP`, `LARP_HEAP_COALESCE`, `LARP_OPT_FEED_UNLOCKED`, `LARP_HEAP_DIRECT`, `LARP_HEAP_CHECK`, `LARP_CARD_TIMES`, `LARP_TEXTURE_ALLOC_INFO_CACHE`, `LARP_TEXHEAP_FAST_SEARCH`. Defaults and effects are in each note's settings table.

## File by file
None: hub note.

## Key types and functions
See linked notes.

## Settings and environment variables
Listed above; details in linked notes.

## Log messages
Best single line for VRAM: "card memory summary" ([[larp-gpu - card memory budget (cardmem, hostmem, placeline)]]). For GPU time: [[larp-gpu - cardzones (GPU time zones, LARP_CARD_TIMES)]].

## Performance
On the owner's PC VODKA aims to sit at about 97% of the DXGI budget by design. The thin 227 MiB margin, frame-counted texture pressure at 15-25 fps, no promotion of spilled copies past 80%, and synchronous heap destruction at target are the main VRAM-related risks found.

## Risks, bugs and oddities
See each note.

## How it could be improved
1. Time-based texture pressure **[pop-in] [low-end]** (cardmem).
2. A user VRAM margin setting **[low-end] [stutter]** (cardmem).
3. Background-only heap destruction **[stutter]** (heaps).
4. Keep the water R11G11B10 isolation on full cards **[visual]** (poolheap).
5. Fewer copy-queue waits for the fed heap **[low-end]** (heapfeed).

## Related
- [[larp-gpu - card memory budget (cardmem, hostmem, placeline)]]
- [[larp-gpu - placed buffer heaps, upload staging and copy slabs (heaps, staging, ownedslab)]]
- [[larp-gpu - poolheap (alias pool sharing)]]
- [[larp-gpu - heapfeed (fed graphics heap)]]
- [[larp-gpu - d3d12ma (D3D12 Memory Allocator and AMD compiler guard)]]
- [[larp-gpu - wcheap (write-combined heap events)]]
- [[larp-gpu - cardzones (GPU time zones, LARP_CARD_TIMES)]]
- [[larp-gpu - allocators (command allocators)]]
- [[00 Start here]]
