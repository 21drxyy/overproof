---
crate: larp-gpu
files:
  - crates/larp-gpu/src/bvh.rs (647 lines)
  - crates/larp-gpu/src/sparse.rs (756 lines)
lines: 1403
tags: [audit, audit/larp-gpu, topic/ray-tracing, topic/gpu-memory]
aliases: [XboxBvhBuilder, BVH builder hooks, prebuild hook, structure memory, xmem_alloc_wc_256_or_break, xmem_free_bvh, packed indices, format 53, reserved buffers, sparse buffers, tiled resources, UpdateTileMappings, LARP_RT_WHOLE, LARP_WINE_NO_SPARSE, LARP_GPU_TIMING walkers]
---
# Ray-tracing builder hooks and memory-on-demand buffers

**In one paragraph:** `bvh.rs` is the thin "front door" between the game and the Xbox ray-tracing library `XboxBvhBuilder.dll`: the launcher patches the game's imports so that the library's prebuild, build, rehydrate and copy calls, and the game's two structure-memory functions, land here, and each is forwarded to [[larp-gpu - rt (host ray tracing)]]. It also works out how long a console "packed index buffer" is, and (in diagnostics builds) names and times the 13 known game shaders that trace rays. `sparse.rs` gives the layer **reserved buffers**: buffers with a large fixed GPU address range where real video memory is only attached in chunks that are actually in use, and taken away again two seconds after the last user lets go. Ray tracing's structure memory and positions pool, and streamed geometry's buffers, use it so that big address ranges cost VRAM only where used.

## At a glance
| | |
|---|---|
| Job | `bvh.rs`: hook entry points for the BVH builder DLL and the title's structure allocator; packed-index length; RT shader names/timing. `sparse.rs`: reserved buffers mapped chunk by chunk |
| Runs on | `bvh.rs`: game threads calling the builder (every frame). `sparse.rs`: `span()` on whatever thread records work; `send()` on the submission path (`Host::submit`) before every submission |
| Hot path? | Yes for both: build/bind every frame; `send()` is checked every submission (cheap atomic test when idle, `sparse.rs:453-468`) |
| Depends on | `crate::rt`, `crate::safecopy`, `crate::host`, `crate::pieces`, `crate::heaps`, `crate::hostmem`, `crate::descriptor` |
| Used by | `apps/larp` (`bvh_builder`, installs hooks), [[larp-gpu - rt (host ray tracing)]], `crate::pieces` (streamed geometry), `Host::submit` |

## How it works

### bvh.rs: the hooks
1. **Installing.** `apps/larp` detours the two memory functions and rewrites the game's imports, then calls `now_hooked(console_prebuild)` (`crates/larp-gpu/src/bvh.rs:231-238`), which stores the real DLL prebuild and sets `HOOKED`. Before that, nothing is redirected. `arena_at` (`bvh.rs:249`) records where the game's arena global and failure counters are in the image.
2. **Prebuild** (`bvh.rs:170-186`): asks `crate::rt::prebuild`; if the host has no ray tracing it calls the real console prebuild instead.
3. **Build / rehydrate / copy** (`bvh.rs:190-211`): forward to `crate::rt::{built, rehydrated, copied}`. The DLL functions are never called; rehydrate always returns S_OK (`bvh.rs:199-203`). Each has a Tracy zone (profiling marker).
4. **Memory**: `structure_block` and `structure_freed` (`bvh.rs:216-226`) forward to `crate::rt::block`/`freed`.
5. **Arena queries**: `handed_out` and `in_arena` (`bvh.rs:289-304`) call the game's own allocator object through its vtable slots 0x48 (size of a range) and 0xC0 (owns address). The vtable entries are cached per arena object (`arena_entry`, `bvh.rs:257-283`). These take a lock of the game's, so callers in `rt.rs` call them with none of their own locks held.
6. **`structure_view`** (`bvh.rs:159-164`): the address a structure view descriptor names; nothing when not hooked.
7. **`packed_indices`** (`bvh.rs:62-70`): how many bytes of a console packed index buffer (DXGI format 53) to copy to the GPU: 12-byte header, 16-byte block records, a dword per triangle, then 16-bit indices placed by the block records. It reads *all* block records (bug #2282 was an under-sized copy from reading only the first 4096) into a per-thread reusable scratch (`with_records_scratch`, `bvh.rs:99-114`, trimmed back to 256 KB after outliers, `RECORDS_SCRATCH_KEEP`, `bvh.rs:87`). If records cannot be read it assumes the format's maximum (`bvh.rs:147-150`). Reads try a fault-guarded in-place copy first, then the kernel (`read_records_with`, `bvh.rs:125-132`).
8. **Diagnostics**: `walker_bound` counts binds of the game's tree-walking shaders; `WALKERS` (`bvh.rs:359-373`) names the 13 identified ones (for example `RaytraceShadows_Mixed`, `Primary_GatherVBuffer_WithFar`, `ScreenProbes_TraceRays_..._WithFar`, `IrradianceCache_GatherVBuffer_WithFar`, `RTDistantShadowTrace32_Tiled`, `TraceShadowRays_Checkerboard`, `LaserLightShadowRaytracing`). `timing_line` (`bvh.rs:378-412`) prints their GPU milliseconds per frame in a `LARP_GPU_TIMING` run. **This is the best existing tool to see what the game's ray tracing costs on your card.**

### sparse.rs: memory where it is used
1. **Tier check** (`tier`, `sparse.rs:206-257`): reads the device's tiled-resources tier once. Tier 1 is enough for ray tracing's buffers, tier 2 is needed for streamed geometry (`Class::tier`, `sparse.rs:108-113`). An RTX 2070 on Windows has tier 3 (**(unsure)** of exact value, at least 2), so all three classes are reserved. `LARP_WINE_NO_SPARSE` (default on only under Wine with NVIDIA) and `LARP_RT_WHOLE` force whole buffers.
2. **Making a buffer** (`Sparse::new`, `sparse.rs:269-312`): `CreateReservedResource` of the requested size rounded to the chunk size; registered in the global `SPARSE` registry. Failure is said once and the caller makes a normal (whole, fully committed) buffer.
3. **Using bytes** (`Sparse::span`, `sparse.rs:323-366`): every chunk touched gets one more user; a chunk with no memory takes a "tiles" piece from `crate::heaps` immediately (so an out-of-memory is known while the work can still be refused) and is queued to map. If a piece cannot be had, the whole span is refused and counted.
4. **Letting go** (`Span::drop` -> `release`, `sparse.rs:406-437`): a chunk whose last user goes gives its memory back at once if it was never mapped; if mapped it is marked idle with a timestamp.
5. **`send`** (`sparse.rs:452-548`), before every submission: if nothing is urgent and no idle chunk is due, it returns after two atomic loads (`URGENT`, `NEXT_IDLE_US`). Otherwise it collects all chunks to map, all chunks idle for 2 s (`IDLE_US`, `sparse.rs:79`) and all chunks of dead buffers, and issues `UpdateTileMappings` on the graphics queue: unmaps first, then maps (`sparse.rs:535-540`). Runs of adjacent tiles that are also adjacent in the heap are merged into one region (`coalesce_runs`, `sparse.rs:559-579`; `update`, `sparse.rs:583-618`). Unmapped pieces go back to the heaps only after that submission finishes (`retire`, `sparse.rs:545-547`). For geometry buffers the copy queue is made to wait for the mapping (`geometry_tiles_sent`, `sparse.rs:541-543`).
6. **Ending a buffer** (`Drop for Sparse`, `sparse.rs:373-396`): unmapped chunks free now; mapped ones are unmapped at the next `send`, then the buffer is released.

## File by file
**`crates/larp-gpu/src/bvh.rs`** (647 lines): hook entry points (`prebuild`, `build`, `rehydrate`, `copy`, `structure_block`, `structure_freed`, `now_hooked`, `arena_at`), the game's arena vtable calls, `packed_indices` with its per-thread scratch, and diagnostics (`walker_bound`, `report`, `WALKERS`, `timing_line`). Tests (`bvh.rs:414-647`) cover packed-length arithmetic past 4096 records, scratch reuse and trimming, nested use, kernel fallback, discarding partial reads, and a real unreadable-page case using `VirtualAlloc`/`VirtualProtect`.

**`crates/larp-gpu/src/sparse.rs`** (756 lines): `Sparse`, `Span`, the `SPARSE` registry, tier detection with `LARP_WINE_NO_SPARSE` and `LARP_RT_WHOLE`, `send` and `update` (tile mapping), counts for the RT report. Tests: `idle_test` helpers (`sparse.rs:658-719`) drive a two-tile geometry buffer through map and idle-unmap on real hardware (used by a host test elsewhere); `coalesce_contiguous_mapped_and_null_runs` (`sparse.rs:725-755`) checks run merging.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `hooked`, `now_hooked` | `bvh.rs:31`, `231` | Whether the builder calls are redirected |
| `prebuild`, `build`, `rehydrate`, `copy` | `bvh.rs:170`, `190`, `199`, `208` | Hook entry points |
| `structure_block`, `structure_freed` | `bvh.rs:216`, `224` | Game's structure memory functions |
| `handed_out`, `in_arena`, `arena_entry` | `bvh.rs:289`, `299`, `257` | Ask the game's own arena allocator |
| `packed_indices`, `packed_indices_len` | `bvh.rs:62`, `137` | Byte length of a format-53 index buffer |
| `WALKERS`, `timing_line` | `bvh.rs:359`, `378` | Names and GPU time of the game's RT shaders (diagnostics) |
| `Sparse::new`, `Sparse::span` | `sparse.rs:269`, `323` | Make a reserved buffer, reserve memory for a byte range |
| `release` | `sparse.rs:415` | A chunk loses a user |
| `send`, `update`, `coalesce_runs` | `sparse.rs:452`, `583`, `559` | Apply mappings on the GPU queue |
| `Class` | `sparse.rs:84` | Positions / Structures / Geometry |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `LARP_WINE_NO_SPARSE` | on only under Wine with an NVIDIA GPU; any value but `0` turns it on | All reserved buffers become whole (committed) buffers (NVIDIA under vkd3d could run out of GPU address mappings, PR #204) | `sparse.rs:219-227`, once |
| `LARP_RT_WHOLE` | unset | If set (any value), ray tracing's and geometry's reserved buffers are made whole, for frame captures (Nsight hung on reserved buffers) — note it sets the tier to 0 so **streamed geometry** loses reserved buffers too. Costs VRAM (the whole 512 MB positions pool becomes real memory) | `sparse.rs:232-241`, once |
| `IDLE_US` | 2,000,000 µs (2 s) | How long a mapped chunk with no user stays mapped | `sparse.rs:79` |
| `TILE` | 64 KiB | D3D12 tile size | `sparse.rs:76` |
| `RECORDS_SCRATCH_KEEP` | 256 KiB | Per-thread scratch kept for packed-index records | `bvh.rs:87` |
| `LARP_GPU_TIMING` | off | Mentioned at `bvh.rs:375`: enables the timing run that prints the RT shaders' GPU time (read elsewhere) | not read here |

## Log messages
| Message | Meaning |
|---|---|
| `ray-tracing structure builder: the title's calls into it are hooked ...` | Hooks installed (`bvh.rs:234`). |
| `  programs that walk structures, binds for a dispatch per frame` | Diagnostics: how often each RT shader runs (`bvh.rs:347`). |
| `  the card's time (timing run), ray tracing: the programs that walk structures X ms a frame` | Diagnostics timing run: GPU ms per RT shader (`bvh.rs:407`). |
| `LARP_WINE_NO_SPARSE: using whole buffers` | (`sparse.rs:224`). |
| `LARP_RT_WHOLE: ray tracing's structure memory and positions' pool are made whole ...` | (`sparse.rs:233`). |
| `no tiled resources on the host device ...` / `tiled resources on the host device ...` | Which mode was chosen at start (`sparse.rs:244`, `251`). |
| `a reserved buffer could not be made: made whole instead (said once)` | Fallback (`sparse.rs:295`). |
| `no heap memory for a chunk of a reserved buffer: what would use it is refused` | **VRAM exhausted**: an RT structure or geometry piece was refused (`sparse.rs:352`). |

## Performance
- `bvh.rs` itself is cheap; the arena queries are indirect calls into the game, cached vtable entries avoid re-reading memory (`bvh.rs:263-272`).
- `sparse.rs` saves a lot of VRAM: the 512 MB positions pool and every structure block only cost the chunks actually used. On an 8 GB card at 96% use this matters. The cost is `UpdateTileMappings` calls on the graphics queue when chunks map/unmap; the 2-second idle delay prevents thrashing when a structure is freed and another built in its place.
- `send` holds the `SPARSE` lock briefly per submission only when there is work; `span` takes it whenever a structure, pool range or geometry piece is placed (many times a frame during streaming).
- A chunk-map failure is only said once; afterwards refusals are silent except for the diagnostics count.

## Risks, bugs and oddities
1. `LARP_RT_WHOLE` disables reserved buffers for **all** classes, including streamed geometry, by setting the shared tier to 0 (`sparse.rs:232-240`); its log line only mentions ray tracing. Confidence high.
2. `LARP_WINE_NO_SPARSE` set to anything except `0` (even `false`) turns it on (`sparse.rs:221`). Confidence high.
3. Only the first heap-memory refusal is logged (`sparse.rs:350-357`); later VRAM pressure that silently removes RT structures is only visible in diagnostics counts. Confidence high.
4. Unmapping a chunk "invalidates" acceleration-structure contents; the design only unmaps chunks with no user, which relies on every holder taking a `Span` (documented `sparse.rs:31-36`). Confidence medium that it holds everywhere.
5. `packed_indices` falls back to the maximum length (~256 KB beyond the triangles) when records are unreadable (`bvh.rs:147-150`), which can make the host copy larger than needed. Confidence medium.

## How it could be improved
1. **Ship the RT timing line in release builds** (or a launcher toggle): `timing_line` already computes per-shader GPU ms for the 13 RT shaders. Seeing "ScreenProbes 3.1 ms, RaytraceShadows 2.4 ms" on your RTX 2070 tells you exactly which RT feature to turn down in the game's settings. **[low-end] [maintainability]** impact high, effort small.
2. **Log every Nth heap-memory refusal** with the class, so VRAM exhaustion that removes RT geometry is visible without a diagnostics build. **[stability] [visual]** impact medium, effort small.
3. **Make the idle delay adaptive** to VRAM pressure: when VRAM is nearly full, unmap idle chunks sooner than 2 s (`IDLE_US`) so textures get the memory back. **[low-end] [pop-in]** impact low-medium, effort small.
4. **Split `LARP_RT_WHOLE` from geometry** (per-class override) and parse `LARP_WINE_NO_SPARSE` like other boolean switches. **[maintainability]** impact low, effort small.

## Related
- [[larp-gpu - rt (host ray tracing)]]
- [[larp-gpu - shadow (host copies of title memory)]]
- [[larp-gpu - host (submission, flights and the relay)]]
- [[larp-gpu - pieces]]
- [[larp-gpu - placed buffer heaps, upload staging and copy slabs (heaps, staging, ownedslab)]]
