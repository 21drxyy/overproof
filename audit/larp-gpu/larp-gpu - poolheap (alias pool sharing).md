---
crate: larp-gpu
files:
  - crates/larp-gpu/src/poolheap.rs (1678 lines)
lines: 1678
tags: [audit, audit/larp-gpu, topic/video-memory, topic/render-targets, topic/visual, topic/low-end]
aliases: [alias pool, render target sharing, aliasing, shared heap, tiled alias pool, reserved resources, UpdateTileMappings, residency priority HIGH, water edge outlines, shoreline artifacts, R11G11B10, LARP_ALIAS_SHARE, LARP_ALIAS_TILED, LARP_ALIAS_OWN, LARP_ALIAS_WHOLE, LARP_ALIAS_SHARE_MIN, LARP_ALIAS_OVERLAP_LIMIT, LARP_RESIDENCY_ALIAS_POOL, LARP_ALIAS_LET_GO]
---
# The alias pool on the PC: render targets sharing memory (poolheap)

**In one paragraph:** The game puts its render targets, the other textures its passes write and its short-lived buffers in one reserved address range, the **alias pool**. On the console, resources whose passes never run at the same time are given the **same physical memory pages**, so 1,739 MiB of addresses fit in about 360 MiB of real memory (`crates/larp-gpu/src/poolheap.rs:8-12`). If VODKA gave each of those resources its own VRAM copy, that would cost 1,072 to 1,645 MiB. This module makes the PC copies share memory **only where the game has them share pages**, which is safe because the game already issues "this memory is now undefined" barriers whenever it reuses shared pages. On NVIDIA under Windows (the owner's case) it uses **tiled (reserved) resources**, mapping each 64 KiB tile to the right heap tile, bringing the cost to about 389 MB (`poolheap.rs:28-42`). It only runs on cards with less than 10 GiB budget (`crate::cardmem::share_pool`), so it is **on for the owner's 8 GB RTX 2070**. Its heap is kept at HIGH residency priority so Windows does not push it to PC RAM.

## At a glance
| | |
|---|---|
| Job | Lay out the alias pool's host copies in one or three heaps so that they overlap only where the title shares pages |
| Runs on | The title's render thread at resource creation (`member`), at the first host copy asked in a reservation (`place` -> `lay_out`, a few times per run: start-up and each frame reset), the submit thread (`send` tile mappings, `reset_views`) |
| Hot path? | No: layouts are made a few times a run; `place` is a lookup under a mutex per host copy creation |
| Depends on | `crate::regions` (pool ranges, pool pages from `larp_hle`), [[larp-gpu - card memory budget (cardmem, hostmem, placeline)]] (`share_pool`, `fresh_figures`), `crate::descriptor` (view keys), `Host::tiles_send`, `geometry_tiles_sent` |
| Used by | `crate::resource` (texture host copies), [[larp-gpu - shadow]] (buffer copies), [[larp-gpu - placed buffer heaps, upload staging and copy slabs (heaps, staging, ownedslab)]] (`hold`), `Host::submit` (`send`, `reset_due`, `reset_views`) |

## How it works
1. **Members.** Each title object created at an address inside the pool is recorded with its host description, end address and castable formats (`member`, `poolheap.rs:230`). Its end removes it (`gone`, `poolheap.rs:239`); with `LARP_ALIAS_LET_GO` (on) the object's descriptor view keys are collected for a later safe reset.
2. **Layout on first use.** `place(address, desc)` (`poolheap.rs:329`) runs when a host copy is first asked for in a reservation. If `share_pool()` is false it returns `None` (each copy gets its own memory). Otherwise old layouts of previous placements or freed reservations are dropped (their heaps live on with whatever is still placed in them), and `lay_out` builds a new one.
3. **`try_layout`** (`poolheap.rs:643`):
   - Gets the title's physical pages under the range (`crate::regions::pool_pages`); if that table is busy, tries later (`Why::Busy`).
   - Checks heap tier (tier 2: one heap for any resource; else three heaps: render targets/depth, other textures, buffers) and tiled-resource tier. **Tiled mode** is used when `LARP_ALIAS_TILED` is on (default), one heap is allowed, tier 2+, **not AMD and not Wine** (`poolheap.rs:682`). So the owner's NVIDIA/Windows PC gets tiles.
   - For each member: its size and alignment (with castable formats via `GetResourceAllocationInfo3`, `castable_info`, `poolheap.rs:1131`; and its tiled size), the pages it sits on, and per-page byte spans.
   - **Who may share** (`AliasPolicy::sharing`, `poolheap.rs:540`): two members may overlap only if they share a page. By default R11G11B10_FLOAT textures (the previous scene colour that water samples) get memory of their own (`LARP_ALIAS_OWN`, default format 26), because even whole-page overlap destroyed it (`poolheap.rs:497-500`). `LARP_ALIAS_WHOLE` and `LARP_ALIAS_SHARE_MIN` can demand full or fractional page overlap.
   - **Known bad pairs** are split: the shoreline RGBA32F UAV and the R11G11B10 RT+UAV (`is_shoreline_float_pair`, `incompatible_float_alias`, `poolheap.rs:1226-1257`; fixes red/blue/purple outlines on water edges, issues #215/#322); in tiled mode, any two HDR float read/write 2D textures of different formats that only partly overlap (`incompatible_tiled_2d_pair`, `poolheap.rs:1262`; fixes bright fringes on foliage and water, #729).
   - **Packing.** Tiled: `tile_layout` (`poolheap.rs:992`) gives one heap tile per title page, puts members that cannot be reserved (depth/stencil, 3D below tier 3) "whole" first, then maps every other member's tiles onto the tiles of its pages, adding new tiles for host copies larger than the console's. Placed (non-tiled): with `LARP_ALIAS_OVERLAP_LIMIT` (on), largest first at the lowest offset where overlaps share a page and stay under the pair's common console bytes scaled to host size (`allowed_overlap`, `poolheap.rs:1295`); without it, `pack` (`poolheap.rs:1104`).
   - **Headroom check** for the automatic R11G11B10 isolation: if the layout's heap bytes do not fit in `target - used - reserve` (`AliasPolicy::fits`, `poolheap.rs:606`), it gives up (`NoHeap`), and `lay_out` retries **without** the isolation, logging "retrying without automatic R11G11B10 isolation" (`poolheap.rs:627-641`).
   - Makes the heap(s) (DEFAULT), counts them in the `AliasPool` pool, names them, and sets **`D3D12_RESIDENCY_PRIORITY_HIGH`** unless `LARP_RESIDENCY_ALIAS_POOL=0` (`poolheap.rs:926-941`). The comment records 25.9 -> 7.7 fps without it and 26.5 -> 18-20 fps with it in the cited test (#4650).
   - Logs one info line: members, MB with own memory each, MB in the heap(s), tiles or placed, the title's pages in MB.
4. **Handing out a place.** `texture` / `buffer_where` (`poolheap.rs:265`, `:275`) return `Where::Placed(heap, offset)` or `Where::Tiled(heap, tiles)`. A member made after the layout (`LATE`) or with a different description (`UNLIKE`) gets its own memory, counted.
5. **Tile mappings.** For `Tiled`, the caller makes a reserved resource and calls `map` (`poolheap.rs:432`), which queues the mapping; `send(host)` (`poolheap.rs:451`) issues `UpdateTileMappings` on the graphics queue ahead of the next submission and signals the tiles fence so the copy queue waits for it.
6. **Holding the heap.** `hold` (`poolheap.rs:291`) attaches the heap to the resource as private data, so the heap lives until its last resource dies.
7. **Reset views.** When a frame reset supersedes a placement, released view keys are kept for 3 frames and until all submissions finished (`ResetViews`, `poolheap.rs:165-185`; `reset_due`, `reset_views`), then returned to the host for cleanup.

## File by file
- **`poolheap.rs`** (1678 lines): members, layouts, `place`, `try_layout`, the sharing policy, bad-pair rules, three packers (`tile_layout`, overlap-limited placed, `pack`), heap creation and residency priority, tile mapping queue and `send`, reset views, counters, the diagnostics `report`, env switches. Tests: water copy disjoint in placed and tiled layouts; policy overrides; fraction thresholds; isolation fitting the streaming reserve on an 8 GiB card; reset-view timing; shoreline and HDR pair rules; detached partner tiles; `allowed_overlap`; tile run ranges; packing correctness; 200 random pools never put non-sharing members on one tile; reserved descriptions.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `member` / `gone` | `poolheap.rs:230`, `:239` | Track title objects in the pool |
| `place`, `texture`, `buffer_where` | `poolheap.rs:329`, `:265`, `:275` | Where a host copy goes |
| `lay_out` / `try_layout` | `poolheap.rs:627`, `:643` | Build a layout and its heaps |
| `AliasPolicy` | `poolheap.rs:502` | Formats kept apart, share thresholds, headroom fit |
| `tile_layout` / `pack` | `poolheap.rs:992`, `:1104` | Packers |
| `map` / `send` | `poolheap.rs:432`, `:451` | Tile mappings ahead of a submission |
| `hold` | `poolheap.rs:291` | Resource keeps its heap alive |
| `reset_due` / `reset_views` | `poolheap.rs:190`, `:197` | Deferred view cleanup after resets |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `LARP_ALIAS_SHARE` | by budget (< 10 GiB: on) | Force sharing on/off | `cardmem.rs:706-720` |
| `LARP_ALIAS_TILED` | on | `0`: placed layout instead of tiles | `poolheap.rs:1188-1198` |
| `LARP_RESIDENCY_ALIAS_POOL` | on | `0`: no HIGH residency priority | `poolheap.rs:1202-1210` |
| `LARP_ALIAS_OVERLAP_LIMIT` | on | `0`: placed overlaps not limited to common bytes | `poolheap.rs:1214-1222` |
| `LARP_ALIAS_OWN` | `26` (R11G11B10_FLOAT) | Formats given own memory; empty string disables | `poolheap.rs:526-535` |
| `LARP_ALIAS_WHOLE` | none | Formats that share only on full page overlap | same |
| `LARP_ALIAS_SHARE_MIN` | 0.0 | Minimum shared-page fraction to allow sharing | same |
| `LARP_ALIAS_LET_GO` | on | Collect view keys of ended members for reset cleanup | `poolheap.rs:246-247` |
| `PAGE` | 64 KiB | Page and tile size | `poolheap.rs:95` |

## Log messages
- "alias pool: 0x...+0x... laid out on the host: N members of M with pages under them, X MB with memory of its own each, Y MB in K heap(s) of tiles/placed resources (the title's pages: Z MB)..." (info): the key figure; Y is what the pool costs in VRAM.
- "alias pool: heaps at HIGH residency priority (LARP_RESIDENCY_ALIAS_POOL)" / "...common-byte overlap limit..." / "...tiled layout disabled...".
- "alias pool: separated partially overlapping HDR textures in the tiled heap" (info, `isolated`).
- "alias pool: isolated layout cannot confirm streaming headroom" then "alias pool: retrying without automatic R11G11B10 isolation" (warn): on a full card the water's scene-colour protection is dropped.
- "alias pool: could not allocate the shared heap" (warn): every member gets its own memory, which costs far more VRAM.
- "alias pool: a resource placed in its heap could not be made to hold the heap: made on its own (said once)".
- Diagnostics: "memory of the alias pool, shared on the host ...".

## Performance
- Saves roughly 0.7-1.2 GB of VRAM compared to a copy per member (`poolheap.rs:8-42`): the single most important VRAM saving for an 8 GB card.
- Layout cost is a few `GetResourceAllocationInfo` calls per member and quadratic sharing matrices (`vec![vec![false; n]; n]`, hundreds of members): milliseconds, a few times per run (at load and frame resets).
- Tile mappings are one `UpdateTileMappings` per resource on the graphics queue at the next submission.

## Risks, bugs and oddities
1. **Water protection dropped on a full card.** With a 7.1 GiB budget, `fits` needs the layout to fit in `target - used - ~454 MiB reserve` (`poolheap.rs:606-610`); at 96% full it fails and the layout is retried without R11G11B10 isolation (`poolheap.rs:630-638`), which the code says can destroy the previous scene colour that water samples. Possible water artifacts after a frame reset on the owner's PC **(unsure; check the log for "retrying without")**. Confidence medium.
2. **Tiled mode excluded on AMD and Wine** (`poolheap.rs:682`) by measurement policy; irrelevant to the owner.
3. **Layouts depend on the page table being free**; `Busy` makes the copy use its own memory for that call (`poolheap.rs:354-357`). Counted. Low.
4. **Quadratic matrices** (`poolheap.rs:548`, `:799`) are fine at hundreds of members. Low.

## How it could be improved
1. **Make the isolation check use the layout's own savings.** The isolated layout costs only the R11G11B10 textures extra; compare that delta to the headroom rather than the whole layout, so the water fix survives on 8 GB cards. **[visual] [low-end]** Impact medium, effort small.
2. **Lay out at load with fresh headroom,** before streaming fills the card, and keep that layout through frame resets when the members are unchanged. **[visual] [stutter]** Impact medium, effort medium.
3. **Apply HIGH residency priority to other required render memory** (texture objects outside the pool, the fed heap) using the same code. **[stutter] [low-end]** Impact medium, effort small.
4. **Log the layout's VRAM in the card memory summary** so its share of the 8 GB is visible next to pools. **[maintainability]** Impact low, effort small.

## Related
- [[larp-gpu - video memory map (start here for VRAM)]]
- [[larp-gpu - card memory budget (cardmem, hostmem, placeline)]]
- [[larp-gpu - placed buffer heaps, upload staging and copy slabs (heaps, staging, ownedslab)]]
- [[larp-gpu - shadow]]
- [[larp-gpu - regions]]
- [[00 Start here]]
