---
crate: larp-formats
files:
  - crates/larp-formats/src/texture.rs (2507 lines)
lines: 2507
tags: [audit, audit/larp-formats, topic/textures, topic/detile, topic/streaming]
aliases: [detile, tiling, swizzle, texture layout, addrlib, mip tail, Layout, TextureDesc, SW_64KB_S, tiled texture, untile, DETILE_HELPERS, PARALLEL_MIN_BYTES]
---
# Texture layouts: how the console GPU stores textures, and copying them to normal rows

**In one paragraph:** The Xbox Series GPU (AMD RDNA2, "GFX10.3") does not store a texture row by row like a picture file. It stores it *tiled* (also called *swizzled*): the pixels are shuffled into 256-byte, 4 KB or 64 KB blocks so that pixels that are close together on screen are close together in memory. The PC GPU and Direct3D 12 do not understand the console's exact shuffle, so whenever the game hands VODKA a texture in console memory, VODKA has to work out where every mip level and array slice lives and copy the pixels out into ordinary rows ("detile"), or the other way round ("tile"). This file is that maths, ported from AMD's own address library (addrlib, as shipped in Mesa), plus a fast multi-threaded CPU copier. It is pure: bytes in, bytes out, no files or GPU calls.

## At a glance
| | |
|---|---|
| Job | Compute a texture's size, alignment, mip/slice offsets and per-texel address for console swizzle modes; copy between tiled memory and linear rows. |
| Runs on | Whatever thread calls it: texture upload/streaming paths in larp-gpu, the XG module in larp-hle. Large detiles borrow up to 3 extra short-lived threads. |
| Hot path? | Yes for texture streaming: every CPU-side detile of a streamed texture goes through `walk`. `Layout::new` runs per texture creation/lookup. |
| Depends on | std only (no other crate). |
| Used by | [[larp-gpu - texture]] (`detile_into`, `crates/larp-gpu/src/texture.rs:553`), [[larp-gpu - mips]] (`crates/larp-gpu/src/mips.rs`), [[larp-gpu - detile_gpu]] (`crates/larp-gpu/src/detile_gpu.rs:3`, the GPU compute version uses the same `Layout`), [[larp-gpu - texevents]], [[larp-gpu - resource]], [[larp-hle - xg]] (`crates/larp-hle/src/modules/xg.rs:16`, the title's XG texture-size API). |

## How it works

### 1. Words you need
- **Element**: one texel, or for block-compressed formats (BC1-BC7) one 4x4 block of texels. All maths is in elements (`texture.rs:5-8`).
- **Swizzle mode**: which shuffle pattern a texture uses, by AMD's hardware number (`Swizzle`, `texture.rs:36-87`). `_S` = "standard", `_D` = "display", `_Z` = depth, `_R` = render; `_X` / `_T` = pipe/bank XOR modes whose addresses depend on the GPU's memory-channel configuration (`Swizzle::xor`, `texture.rs:84-86`).
- **Block**: the unit of the shuffle: 256 B, 4 KiB or 64 KiB (`block_log2`, `texture.rs:60-68`).
- **Mip tail**: the smallest mips are packed together inside one block, at offset 0 of each slice (`texture.rs:6-8`). Mip 0 (the biggest) is stored **last**.
- **Thick 3D**: 3D textures in `_S`/`_D` modes use 3D blocks spanning several depth slices ("slabs"); each slab repeats the whole mip chain (`texture.rs:486`, `texture.rs:503-505`).

### 2. Describing a texture
- `TextureDesc` (`texture.rs:1433-1447`) is what the console API gives: dimension, width, height, depth-or-array size, mip count (0 = full chain), DXGI format number, samples, swizzle.
- `format(dxgi)` (`texture.rs:1411-1429`) maps a DXGI format number to bytes per element, block size (1 or 4) and whether stencil is a separate plane. 96-bit, 1-bit, packed 4:2:2 and video formats return `None` (marked "shortcut", `texture.rs:1406-1410`).
- `Texture::new` (`texture.rs:1472-1517`) fills the mip count (full chain = log2 of the largest side, `texture.rs:1480-1483`; array size does not count, 3D depth does), builds the depth plane's `Layout`, and for depth-stencil formats a 1-byte stencil plane placed after it at its own alignment (`texture.rs:1500-1508`). Compression metadata planes (HTILE, CMASK, FMASK, DCC) are **not** modelled, so render targets are smaller here than on the console (`texture.rs:1459-1464`).

### 3. Validating and laying out (`Layout::new`, `texture.rs:417-441`)
Refuses (returns `Error::Invalid`) anything outside: 1..16384 texels per side (`MAX_EXTENT`, `texture.rs:409`), 1..16 mips (`MAX_MIPS`, `texture.rs:402`), power-of-two element size up to 16 bytes, block 1 or 4, samples 1/2/4/8 (MSAA only for single-mip 2D), 1D must have height 1, and 3D only with modes 0, 5, 9, 17, 21, 24-27 (`texture.rs:420-432`). Then it branches:

- **Linear** (`Layout::linear`, `texture.rs:445-480`): rows padded to 256 bytes, mips packed smallest first, each 3D depth slice holds its own chain. Alignment 256.
- **Tiled** (`Layout::tiled`, `texture.rs:482-677`):
  1. Block size in elements: thick 3D uses `ComputeThickBlockDimension` from the 1 KiB 3D table (`texture.rs:487-493`, `BLOCK_1K_3D` at `texture.rs:414`); thin uses `ComputeThinBlockDimension`, splitting the block's element count between width and height (`texture.rs:494-500`).
  2. Picks a precomputed swizzle table (only for non-XOR, single-sample layouts, `texture.rs:513-520`).
  3. Single-mip textures: one mip padded to whole blocks (`texture.rs:524-539`).
  4. Mip chains: works out the largest mip that fits the tail (`GetMipTailDim`, `texture.rs:541-551`), how many mips the tail can hold (`GetMaxNumMipsInTail`, 0 for 256 B blocks, `texture.rs:552-563`), applies AMD's "dsMipmapHtileFix" for 8/16-bit depth (`texture.rs:564-570`), and walks mips from largest to smallest until one fits the tail (`texture.rs:571-596`). Offsets are then assigned smallest-first after the tail block (`texture.rs:597-607`). Each tail mip gets its position inside the tail block from the address bits of its tail offset (`texture.rs:614-662`).
  5. Size = slice size x slices; alignment = block size (`texture.rs:664-676`).

### 4. Where is one texel? (`Layout::offset`, `texture.rs:702-724`)
Checks the coordinate is inside the mip; XOR/MSAA layouts return `Error::Unsupported` (`texture.rs:710-716`). Linear: `row * pitch + x`. Tiled: slice base + mip offset + `row()` + `column()`. `row()` and `column()` (`texture.rs:728-746`) look up per-axis byte offsets in the precomputed `axes` tables and add whole-block offsets.

### 5. The swizzle tables (`SwizzleTable`, `texture.rs:204-327`)
- `MICRO` (`texture.rs:340-362`) holds AMD's 256-byte micro-tile bit patterns (thin S, thin D, thick S) per element size, copied from addrlib's RB+ tables. Larger blocks add Y, X (thin) or Y, X, Z (thick) bits alternately (`pattern`, `texture.rs:365-388`).
- `spread` (`texture.rs:391-400`) turns those into a lookup table of byte offsets per coordinate.
- `SwizzleTable::build` (`texture.rs:242-316`) also finds the longest run of consecutive bytes in X (4/8/16/32 bytes, `texture.rs:248-271`) and whether 2 or 4 consecutive rows form one contiguous 32- or 64-byte cache line ("strips": `Rows4x16`, `Rows2x32`, `Rows2x16`, `texture.rs:189-202`, `texture.rs:276-299`).
- All 3 kinds x 5 element sizes x 3 block sizes (45 tables) are built once, lazily, on first use (`SWIZZLE_TABLES`, `texture.rs:319-327`). Building is a one-time cost of a few milliseconds at most **(unsure of exact figure)**.

### 6. Copying (`detile` / `tile` / `walk`, `texture.rs:785-982`)
- `detile` copies one subresource (a mip of one array slice, or all depth slices of a 3D mip) from tiled bytes to linear rows; `tile` is the reverse (`texture.rs:785-808`). Both call `walk::<DETILE>` (`texture.rs:812-982`).
- Validation: mip and slice exist, layout is addressable, row pitch at least one row, depth pitch covers the last active row, buffers big enough (`texture.rs:821-857`). The tiled buffer only needs `bytes_from(mip)` bytes (see below), so a title that streams only the small mips does not need memory for the big ones.
- **Linear** textures: one `copy_from_slice` per row (`texture.rs:858-869`).
- **Mips in the tail**: copied texel by texel using `row()`/`column()` (`texture.rs:871-887`). Slow per byte, but tail mips are tiny.
- **Everything else**: one macro-tile (block) at a time so each block stays in L1/L2 cache (`texture.rs:889-928`). Inside a block, `copy_block` (`texture.rs:1043-1150`) uses the strip fast paths (`copy_strips`, `detile_strip_4x16`, `detile_strip_2`, `texture.rs:1152-1362`) which move a whole 64-byte cache line into 2 or 4 rows at once, then `copy_row_runs` (`texture.rs:1365-1394`) for leftover rows in 4-32 byte chunks, then element-by-element for a ragged right edge (`texture.rs:1133-1149`).

### 7. Multi-threaded detile for big mips (`texture.rs:930-981`)
- Only when **detiling** (not tiling), the mip is at least 16 MiB (`PARALLEL_MIN_BYTES`, `texture.rs:931`) and there are at least 8 rows of macro-tiles.
- Wanted workers = min(CPU threads, 4, total MiB / 2, tile rows) (`texture.rs:936-944`).
- A process-wide budget of **3 helper threads** (`DETILE_HELPERS`, `texture.rs:986`) is shared by all concurrent detiles through an atomic counter (`Helpers::take`, `texture.rs:991-1016`); if helpers are busy, the caller just does the work alone.
- The output buffer is split into row bands and each band is handed to a thread spawned with `std::thread::scope` (`texture.rs:956-979`); the caller does the last band itself.
- On the owner's 6-core/12-thread 5600G, a 4K BC7 mip (16 MiB) gets up to 4 workers (caller + 3 helpers).

### 8. `bytes_from(first)` (`texture.rs:759-778`)
How many bytes from the texture start cover mip `first` and all smaller mips. Because small mips are stored first, a streaming title may allocate only that prefix and put another texture right after. Returns the whole size for arrays, thick/3D, MSAA, or `first == 0`.

## File by file
**`crates/larp-formats/src/texture.rs`** (2507 lines). Lines 1-31: module docs and AMD's MIT notice for the addrlib-derived tables. 33-400: swizzle modes, descriptors, the `Layout` type and swizzle tables. 402-677: `Layout::new`, linear and tiled layout maths. 679-778: addressing and `bytes_from`. 780-1394: the copy engine (walk, helpers budget, block/strip/run copiers). 1396-1517: DXGI formats and `Texture` (planes). 1520-2507: tests: depth-pitch edge cases, round trips (detile -> offset check -> tile -> detile) over every thin swizzle, element size, odd sizes and mips (`texture.rs:1850-1888`), non-minimal pitches, BC exact-prefix buffers, thick 3D slab layouts checked against real GFX10 addresses from bug reports larpcity/larp#3845 and #4123 (`texture.rs:1990-2059`), helper budget under contention (`texture.rs:1674-1733`), strip classification, formats, plane placement, invalid descriptions, XOR modes refused, too-small buffers, and an ignored benchmark `texture_detile_tile_throughput` (`texture.rs:2385-2506`).

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `Swizzle` | `texture.rs:37` | Swizzle mode number with constants and `block_log2`, `xor`. |
| `Desc` / `Layout` | `texture.rs:109`, `texture.rs:165` | One plane's description and its computed layout (mips, slices, size, alignment, tail). |
| `Layout::new` | `texture.rs:417` | Validates and builds a layout. |
| `Layout::offset` | `texture.rs:702` | Byte address of one element. |
| `Layout::bytes_from` | `texture.rs:759` | Size of the smaller-mips prefix. |
| `Layout::detile` / `tile` | `texture.rs:785`, `texture.rs:798` | Copy one subresource out of / into tiled memory. |
| `Layout::addressable` | `texture.rs:686` | False for XOR modes and MSAA (no CPU copy possible). |
| `SWIZZLE_TABLES` | `texture.rs:319` | 45 precomputed offset tables, built once. |
| `Helpers` / `DETILE_HELPERS` | `texture.rs:986-1016` | Process-wide cap of 3 extra detile threads. |
| `format` | `texture.rs:1411` | DXGI format -> element bytes, block, stencil plane. |
| `Texture::new` | `texture.rs:1473` | Full texture: depth plane plus optional stencil plane. |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `DETILE_HELPERS` (constant) | 3 | Max extra threads all concurrent large detiles may use together. | `texture.rs:986` |
| `PARALLEL_MIN_BYTES` (constant) | 16 MiB | Smallest mip that is detiled in parallel. | `texture.rs:931` |
| worker cap (constant) | 4, and 1 per 2 MiB | Max workers for one detile. | `texture.rs:937-941` |
| `MAX_EXTENT` / `MAX_MIPS` | 16384 / 16 | Limits for accepted textures. | `texture.rs:402`, `texture.rs:409` |

No environment variables are read in this file.

## Log messages
None. Errors are returned as `Error::Invalid`, `Error::Unsupported` or `Error::TooSmall` (`texture.rs:97-105`); callers decide what to log.

## Performance
- `Layout::new` allocates a `Vec<Mip>` per call (`texture.rs:521`); the ignored benchmark measures it in ns per call (`texture.rs:2490-2505`). Callers that create layouts per draw should cache them (larp-gpu's `mips.rs` keeps layouts per key, **(unsure)** of exact caching policy).
- The tiled copy path is cache-friendly and branch-light; the comments and benchmark suggest multi-GB/s on one core for 64 KiB `_S` modes **(unsure: no measured figure in the code)**.
- Tail mips are copied one element at a time with two table lookups each (`texture.rs:880-883`). Small, but many tiny textures each pay it.
- Big detiles spawn and join real OS threads each call (`std::thread::scope`, `texture.rs:956`). Thread creation on Windows costs tens of microseconds each; for a 16+ MiB copy that is small, but it is not a pool.
- `tile` (linear -> tiled) is always single-threaded (`texture.rs:936`, `DETILE &&`).
- Memory: only the caller's buffers; no allocation inside the copy loops.
- For the owner's PC (GPU-limited, 6 cores): CPU detile keeps work off the RTX 2070, which is good; the cap of 4 workers and 3 shared helpers leaves cores for the game's own threads.

## Risks, bugs and oddities
- **XOR swizzle modes and MSAA cannot be copied on the CPU** (`texture.rs:680-688`). Titles use them for render targets and depth; if a title ever copies one, VODKA gets `Unsupported`. Confidence high that this is a deliberate gap.
- **Compression metadata planes are not counted** (`texture.rs:1459-1464`). If a title sizes a memory pool from console-reported sizes, VODKA's sizes are smaller; harmless unless the title relies on exact sizes. Medium.
- `format` returns `None` for 96-bit RGB32 formats (`texture.rs:1422`), so such textures cannot be laid out. Low (rare on console).
- `bytes_from` returns the full size for arrays and 3D (`texture.rs:760-768`), so streaming arrays need their full memory. Low.
- In `Layout::tiled` the `sizes` array is fixed at 16 entries (`texture.rs:571`); safe because `MAX_MIPS` is 16. Low.
- The parallel path computes band boundaries with `unit_at` (`texture.rs:933`) assuming slices do not overlap; the pitch checks guarantee it (`texture.rs:935`). Fine.

## How it could be improved
1. **Use a persistent worker pool for large detiles** instead of spawning threads per call (`texture.rs:956-979`). **[stutter]** Impact low-medium (avoids thread-create spikes during heavy streaming), effort small-medium.
2. **Parallelise `tile` too** (`texture.rs:936` limits parallelism to `DETILE`) if titles upload large linear data into tiled memory often. **[stutter]** Impact low, effort small.
3. **Lower `PARALLEL_MIN_BYTES` to 4-8 MiB on 6+ core CPUs** and measure with the ignored benchmark; 2K BC7 mips (4 MiB) would then split. **[pop-in]** Impact low-medium, effort small. Must keep the helper budget so the game's threads are not starved.
4. **Fast path for tail mips**: copy whole micro-tiles instead of per-element (`texture.rs:871-887`). **[stutter]** Impact low, effort medium.
5. **Cache `Layout` objects by descriptor** in callers if any create them per frame. **[low-end]** Impact low, effort small (check larp-gpu first).
6. **Add XOR-mode addressing for Series X** if a title copies render targets on the CPU (needs the console's pipe/bank config). **[stability]** Impact low today, effort large.

## Related
- [[larp-formats - BCPack (texture unpacking)]]
- [[larp-gpu - mips]], [[larp-gpu - texture]], [[larp-gpu - detile_gpu]], [[larp-hle - xg]]
- [[larp-formats - crate overview]]
