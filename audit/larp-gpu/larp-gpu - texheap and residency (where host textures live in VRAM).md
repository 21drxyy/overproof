---
crate: larp-gpu
files:
  - crates/larp-gpu/src/texheap.rs (539 lines)
  - crates/larp-gpu/src/residency.rs (235 lines)
lines: 774
tags: [audit, audit/larp-gpu, topic/vram, topic/texture-streaming, topic/stutter]
aliases: [texheap, texture heaps, D3D12MA, D3D12 Memory Allocator, placed textures, small textures on 4 KiB, block size, LARP_TEX_BLOCK_MB, LARP_TEXTURE_ALLOC_INFO_CACHE, LARP_TEXHEAP_FAST_SEARCH, residency, async residency, EnqueueMakeResident, CREATE_NOT_RESIDENT, LARP_ASYNC_RESIDENT, paging queue]
---
# Texture heaps and asynchronous residency (where host textures live in video memory)

**In one paragraph:** Every host texture for a streamed texture has to live somewhere in your card's memory. Asking the driver for a brand-new allocation per texture is slow: a capture of one drive had 171,774 such textures in 150 s at 0.31 ms each on the game's render thread, 72% of its long frames (`crates/larp-gpu/src/texheap.rs:4-9`). `texheap.rs` instead cuts textures out of big shared heaps managed by AMD's D3D12 Memory Allocator (D3D12MA, a C++ library wrapped by `d3d12ma/shim.cpp`). It also decides heap size, places small textures with 4 KiB alignment, and offers the pieces compaction needs. `residency.rs` is a separate trick for *committed* (one-allocation-each) read-only textures: create them "not resident" and let a background paging queue load them, so creation does not wait on the game's thread.

## At a glance
| | |
|---|---|
| Job | Place host textures in pooled heaps; report heap use; find sparse heaps and relocate for compaction; page in committed textures asynchronously |
| Runs on | Whichever thread first needs a texture (`larp-mips-textures`, `larp-textures`, burst helpers, the drain, a bind); residency `gate` on every submission |
| Hot path? | Yes: every streamed texture creation; `residency::execute` wraps every `ExecuteCommandLists` (`host.rs` many call sites) |
| Depends on | `d3d12ma/shim.cpp` (built by `build.rs`), [[larp-gpu - cardmem]] (`may_grow`, `figures`), `crate::made`, `crate::perf_flags` |
| Used by | `crate::resource::placed_host_texture` (via [[larp-gpu - texevents (placed textures and texture events)]]), [[larp-gpu - mips (streamed mip handles and kept textures)]], [[larp-gpu - mips maintenance (texture heap compaction)]], `crate::resource` (`residency::texture_heap_flag`/`enqueue` `resource.rs:2337-2456`), `crate::descriptor::host` (`settle`), [[larp-gpu - host (submission and presents)]] (`execute`) |

## How it works

### Pools and block size (texheap.rs)
1. The allocator is made once, at the first texture (`allocator`, `texheap.rs:140-177`). It enumerates the adapter by LUID and calls `larp_d3d12ma_create` with a **block size** and flags.
2. `select_block_size` (`:104-118`): `LARP_TEX_BLOCK_MB` (8-256) wins; otherwise **32 MiB** if the budget is under 10 GiB or there is less than 4 GiB of headroom under the target, **128 MiB** if the budget is over 12 GiB, else **64 MiB**. On your 8 GB RTX 2070 this is 32 MiB. The comment (`:96-99`) explains bigger blocks save driver calls but each pool may keep an empty block, and compaction needs three blocks of slack (#871).
3. Flags (`:75-94`): `LARP_TEXTURE_ALLOC_INFO_CACHE` (cache the driver's size answer per description) and `LARP_TEXHEAP_FAST_SEARCH` (search heaps only where a texture could fit). Both default on.
4. The block is chosen once and lasts the run (`:98`).

### Placing a texture: `texture`
`texture(host, desc, state)` (`:184-232`):
1. Asks `crate::cardmem::may_grow(block)`: may a new heap be made without the card going over its target? (`:192`; module comment `:16-22`).
2. Calls the shim. Results are counted by `how`: placed past the target (`PAST_TARGET`), a heap of its own for a texture bigger than a block (`OWN_HEAP`), placed small on 4 KiB with bytes saved (`PLACED_SMALL`, `PLACED_SMALL_SAVED`) (`:219-228`). **A texture that finds no free space gets a new heap anyway** even if `may_grow` said no (`:20-21`): showing the texture wins over the budget.
3. Small textures (128 KiB or less at 64 KiB alignment) go on 4 KiB alignment in their own pools when that is smaller (`:24-29`).
4. A failure is logged once and returns `None` (the texture is then "unmade": its views read null).
5. The texture's piece is freed when the host destroys the texture (`:12-14`), and the layer only destroys it after the submissions using it finished (`:32-36`).

### Reporting and compaction helpers
- `bytes()` (`:240-246`): heaps' bytes and bytes taken. Note `:236-239`: freeing textures lowers "taken" but not card use until a heap empties.
- `heap_of` (`:251`), `sparse` (`:264`), `relocate` (`:281-304`, places a copy-destination twin in a fuller heap, never a new heap), `compaction_wanted` (`:314-320`: free space at least 3 blocks and (over target or a quarter of the heaps free)), `blocks`/`block_usage` (`:325-339`).

### Asynchronous residency (residency.rs)
1. `texture_heap_flag` (`residency.rs:57-74`): if `LARP_ASYNC_RESIDENT` is on (default) and the device supports `ID3D12Device3`, committed read-only textures are created with `D3D12_HEAP_FLAG_CREATE_NOT_RESIDENT`. Placed textures (the texheap ones) are not affected (`:13`).
2. `enqueue` (`:79-124`): calls `EnqueueMakeResident` with a fence; the resource is kept in `pending` until that fence signals. Fences are recycled (`free`). Refusal: the caller recreates the texture resident.
3. `execute` / `gate` (`:151-190`): before every command-list submission, if anything is pending, the queue is told to **GPU-wait** on each pending fence (once per queue). If the queue cannot wait, the CPU waits (`wait_for` `:216-229`).
4. `settle` (`:195-214`): before a descriptor for a still-paging texture is rewritten in place, the writing thread **waits on the CPU** until it is resident.
5. `async_counts` (`:233`) feeds the `crate::made` line.

## File by file
- **`texheap.rs`**: the D3D12MA wrapper above and tests: every field of a description is in the info-cache key (`:349-387`); compaction waits for stranded space and past the target the slack alone decides (`:390-416`); a failed growth of the shim's own counts returns an error and gives the piece back, on WARP (`:428-493`); block size rules for budget/headroom, the #871 budget drop and explicit override (`:495-538`).
- **`residency.rs`**: the paging-queue path above; no tests.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `select_block_size` | `texheap.rs:104` | heap block size |
| `allocator` | `texheap.rs:140` | one-time D3D12MA creation |
| `texture` | `texheap.rs:184` | place a host texture |
| `bytes` / `block_usage` | `texheap.rs:240`, `:330` | heap figures |
| `sparse` / `relocate` / `compaction_wanted` | `texheap.rs:264-320` | compaction support |
| `texture_heap_flag` / `enqueue` | `residency.rs:57`, `:79` | not-resident creation |
| `execute` / `gate` / `settle` | `residency.rs:151`, `:157`, `:195` | waits before use |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `LARP_TEX_BLOCK_MB` | auto (32/64/128) | heap block size in MiB, 8-256; other values ignored | `texheap.rs:146`, `:104-110` |
| `LARP_TEXTURE_ALLOC_INFO_CACHE` | on | cache allocation info per description | `texheap.rs:81-84` |
| `LARP_TEXHEAP_FAST_SEARCH` | on | narrowed heap search | `texheap.rs:87-90` |
| `LARP_ASYNC_RESIDENT` | on | not-resident creation plus paging queue | `residency.rs:59` via `perf_flags.rs:55-58` |
| `BLOCK` / `BLOCK_COMPACT` / `BLOCK_STREAMING` | 64 / 32 / 128 MiB | constants | `texheap.rs:100-102` |
| `COMPACT_SLACK_BLOCKS` | 3 | compaction slack | `texheap.rs:320` |

## Log messages
- `placed textures: host textures cut from D3D12 Memory Allocator's size-segregated pools (top block N MiB)` (info, once, `texheap.rs:163-167`): shows your block size.
- `placed textures: no allocator for their host textures: none is made` (error, `:171`): every placed texture will be missing.
- `placed textures: a host texture could not be placed in a heap: none is made (said once)` (error, `:211-215`): out of video memory or a driver refusal.
- `perf: placed textures' allocation info asked once (LARP_TEXTURE_ALLOC_INFO_CACHE)` and `perf: placed textures' heap search narrowed (LARP_TEXHEAP_FAST_SEARCH)` (info, from `perf_flags::env_bool`).
- `ID3D12Device3 unavailable, using synchronous texture residency` (info, `residency.rs:65`).
- `residency: EnqueueMakeResident refused; that texture made resident at its creation (said once)` (info, `:110`).
- `residency: a queue could not be told to wait for a texture's residency (said once)` (warn, `:181`).

## Performance
- Pooled placement turns most texture creations into a sub-allocation with no kernel call. On an 8 GB card, 32 MiB blocks keep the "empty block per pool" waste small.
- Placing past the target (`:20-21`) keeps textures visible but pushes the card over budget; Windows then starts demoting memory to system RAM, which slows the GPU (likely contributing to your 96% figure).
- `gate` adds GPU waits before every submission while any committed texture is still paging; `settle` can block a descriptor-writing thread. Under video memory pressure paging is slower, so these waits grow.

## Risks, bugs and oddities
- **Block size is chosen once at the first texture** (`texheap.rs:146-147`). If card figures are not available yet, the default 64 MiB is used even on an 8 GB card. Confidence medium.
- **Over-target placement is silent** apart from a counter (`:20-21`, `:219-220`). Confidence high.
- **`residency::settle` waits synchronously** with a null event (`residency.rs:216-229`), which can stall a game thread for the duration of a page-in under memory pressure. Confidence medium.
- `prune` only runs inside `gate`/`settle`, so finished resources are held until the next submission or settle. Harmless. Confidence high.

## How it could be improved
1. **Test `LARP_ASYNC_RESIDENT=0` on a memory-full 8 GB card**: when paging is slow, GPU waits before each submission may cost more than synchronous creation did. **[stutter] [low-end]** impact unknown-medium, effort small (no code).
2. **Re-pick the block size once card figures arrive** if the first texture came before them. **[low-end]** impact low, effort small.
3. **When placing past the target, ask the game for a coarser band** (`cardmem` already has pressure levels) rather than only counting. **[low-end] [stutter]** impact medium, effort medium.
4. **Log a warning (rate-limited) when textures are placed past the target**, so users can see they are over budget. **[maintainability]** impact low, effort small.

## Related
- [[larp-gpu - streamed textures (overview and pop-in guide)]]
- [[larp-gpu - mips maintenance (texture heap compaction)]]
- [[larp-gpu - mips (streamed mip handles and kept textures)]]
- [[larp-gpu - cardmem]]
- [[larp-gpu - resource]]
