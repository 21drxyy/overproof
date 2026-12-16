---
crate: larp-gpu
files:
  - crates/larp-gpu/src/mips/maintenance.rs (748 lines)
  - crates/larp-gpu/src/mips/maintenance/tests.rs (293 lines)
lines: 1041
tags: [audit, audit/larp-gpu, topic/vram, topic/texture-streaming, topic/stutter]
aliases: [heap compaction, texture compaction, defragmentation, LARP_COMPACT_TEXTURES, LARP_COMPACT_TIMING, larp-mip-compaction, sparse heaps, relocate textures, kept trim]
---
# Texture heap compaction (mips maintenance)

**In one paragraph:** Host textures are cut from big shared memory blocks ("heaps", 32 MiB each on your card). A heap only goes back to the driver when it is completely empty, and streamed textures come and go a few megabytes at a time, so after a while many heaps hold only a few textures each: video memory that is reserved but mostly unused. This code finds those sparse heaps, moves their textures into the free space of fuller heaps by a copy on the GPU, and points every handle that showed them at the new copy, so the empty heaps can be returned. It also runs the once-a-frame trim of the kept-texture cache. It is adapted from MrHumanRebel's VODKA #947 / LarpCity #5698 (`crates/larp-gpu/src/mips/maintenance.rs:1-4`).

## At a glance
| | |
|---|---|
| Job | Once per frame: trim the kept cache; under memory pressure find sparse heaps, place replacement textures, publish the moves with one GPU copy each |
| Runs on | `larp-mip-compaction` (one thread, below-normal priority, default) or the submission thread (`sync` mode); publication always on the submission thread |
| Hot path? | Once per frame; GPU copies up to 32 MiB per look under pressure |
| Depends on | [[larp-gpu - mips (streamed mip handles and kept textures)]] (store, records, `exchange`), [[larp-gpu - texheap and residency (where host textures live in VRAM)]] (`sparse`, `relocate`), [[larp-gpu - cardmem]] (pressure) |
| Used by | `crate::mips::submission` called from `Host::mips_send` (`crates/larp-gpu/src/host.rs:9082`) |

## How it works

### Once per frame: `submit`
`submit(frame)` (`crates/larp-gpu/src/mips/maintenance.rs:55-118`):
1. Runs at most once per frame (`LAST_REQUEST`, `:57`).
2. **Off mode**: only trims the kept cache (`try_trim`) and returns (`:61-66`).
3. Publishes any ready batch of moves (`publish_ready`, `:67`). If a storage worker holds the lock, it returns and tries again on the next split submission.
4. **Worker mode** (default): wakes `larp-mip-compaction` (`:70-111`). The worker lowers its own priority to below normal once (`:72-83`), trims the kept cache if anything is kept (blocking on the lock is fine there), then runs `prepare(Caller::Worker)`.
5. **Sync / UnderPressure / Always mode**, or if the worker thread could not start: trim and `prepare(Caller::Submission)` inline, then publish (`:112-117`).

### Finding what to move: `prepare` and `candidates`
- `prepare` (`:128-181`) returns early if a batch is still waiting. `sparse_heaps()` (in `mips.rs:2846-2872`) decides if there is pressure (use above `cardmem::compaction_threshold`) and asks the allocator for up to 64 heaps that are at most half full (`SPARSE_MILLI = 500`).
- `candidates` (`:222-290`):
  1. If any **kept** texture sits in a sparse heap, all of them are **dropped** from the cache (`drop_where`, `:225-246`, counted in `COMPACTED[2]`).
  2. Every handle whose shown texture lies in a sparse heap is grouped by texture (a texture may be shown by several handles). A group is blocked if any member is not `movable` (`:205-211`: no open change, first copy settled, loaded handle with no resource object, no pending detile, readback already on the card) or if the store's user count differs from the group (`users_all_shown`, `:213-220`).
  3. Groups are sorted by heap rank so the walk is stable.

### Placing: `Refusals::place_limited` and `place_limited`
- `Limits::for_pass` (`:352-373`): under pressure (over target, at budget, or `pressure_level > 0`) up to **48 textures / 32 MiB** per look; calm: **12 / 8 MiB**. On the submission thread a wall-clock deadline of **3 ms** (pressure) or **1 ms** (calm) applies (`:332-333`).
- `place_limited` (`:451-495`): walks groups, skips one bigger than what is left of the byte budget, stops after 4 refusals (`COMPACT_MOST_REFUSED`) or the deadline.
- The relocate closure (`:148-165`) calls `crate::texheap::relocate`, which places a copy-destination texture in a fuller heap **without making a new heap**. Multi-plane formats are skipped (`single_plane_subresources`).
- `Refusals` (`:317-444`) remembers refused textures per heap revision: retry after 16 frames for "no fit", 8 for "rejected", never cached for a driver error (`:307-315`). A cursor per allocator page lets the next pass resume after a run of refusals so a long blocked prefix cannot starve the tail. Any change of pressure clears the history.
- No lock of the handles and no ready-batch lock is held during driver calls (`:143-146`, test `blocked_driver_does_not_hold_handles...`).

### Publishing: `publish_ready` and `publish`
- `publish_ready` (`:515-559`) uses `try_lock` on both the batch and the handles; if either is busy it leaves the batch for the next submission. Each placement is re-validated (`still_movable`, `:497-510`: same generation, same change count, same row epoch, same shown texture, still movable).
- `publish` (`:563-595`) queues **one** `Op::Copy` of all subresources from old to new, then calls `exchange` for every handle in the group (only the first carries the copy), and switches the store entry to the new texture. The old texture is retired like any other a handle stops showing.

## File by file
- **`mips/maintenance.rs`**: the per-frame entry `submit`, lock helpers for worker vs submission (`Caller`, `:12-48`), candidate scan, refusal memory, per-pass limits, publication, and refusal tests (`refusal_tests`, `:597-745`): an expired deadline stops after one failed relocation; four stuck heaps do not hide the next texture; allocator pages reach the only movable heap after a blocked prefix; heads cannot starve a long tail; refusal expiry is per texture and driver errors are never cached; pool changes reopen only affected refusals and a pressure change reopens all.
- **`mips/maintenance/tests.rs`**: a texture shown by three handles gets one copy and all handles plus the store switch together; a stale group (any alias or store user changed) is abandoned; loaded handles reject transient objects, unfinished uploads and old readback sources; a blocked driver call does not hold the handles lock and a busy batch is retried; the worker completes its scan after contention while the submission caller skips; calm slices and the submission deadline bound work and allow concurrent readers; per-look limits count abandoned placements but not skipped formats.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `submit` | `maintenance.rs:55` | per-frame entry |
| `Caller` | `maintenance.rs:12-48` | worker blocks on locks, submission only tries |
| `prepare` | `maintenance.rs:128` | find and place a batch |
| `candidates` | `maintenance.rs:222` | group shown textures in sparse heaps; drop kept ones there |
| `movable` / `users_all_shown` / `still_movable` | `maintenance.rs:205`, `:213`, `:497` | safety checks |
| `Refusal` / `Refusals` | `maintenance.rs:300-444` | retry memory and cursors |
| `Limits::for_pass` | `maintenance.rs:352` | per-pass size and deadline |
| `publish_ready` / `publish` | `maintenance.rs:515`, `:563` | swap handles to the moved textures |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `LARP_COMPACT_TEXTURES` | `worker` | `0`/`off`: no compaction (kept trim only); `1`/`sync`: run on the submission thread only under pressure; `always`: scan even without pressure; `worker` or anything else: background thread under pressure | `mips.rs:2771-2812` |
| `LARP_COMPACT_TIMING` | off; replay builds only, `=1` | log `mip relocation prepared` / `released` timings | `maintenance.rs:122-126` |
| `COMPACT_MOST_BYTES` / `COMPACT_MOST_TEXTURES` | 32 MiB / 48 | per look under pressure | `mips.rs:2746-2747` |
| `COMPACT_CALM_BYTES` / `COMPACT_CALM_TEXTURES` | 8 MiB / 12 | per look when calm | `mips.rs:2750-2751` |
| `COMPACT_HEAPS` / `SPARSE_MILLI` | 64 / 500 | sparse heaps per page; "sparse" = at most half full | `mips.rs:2754-2755` |
| `COMPACT_MOST_REFUSED` | 4 | refusals per look | `mips.rs:2757` |
| `COMPACT_SYNC_CALM_US` / `COMPACT_SYNC_PRESSURE_US` | 1 ms / 3 ms | submission-thread deadline | `maintenance.rs:332-333` |
| retry frames | 16 no fit, 8 rejected, 0 driver | `maintenance.rs:308-314` |

## Log messages
- `mip relocation prepared` (info, replay builds with `LARP_COMPACT_TIMING=1`, `maintenance.rs:170-176`): caller, how many prepared, microseconds.
- `mip relocation released` (`:550-556`): moved, rejected, bytes, microseconds.
- Totals appear in the card budget line via `crate::mips::compacted()` (textures moved, bytes, kept dropped from sparse heaps, moves refused) (`mips.rs:2887`).

## Performance
- **GPU cost**: each moved texture is one full copy on the graphics queue ahead of the next submission. Under pressure up to 32 MiB per frame. On a GPU-limited RTX 2070 this competes with the game's own frame.
- **CPU cost**: allocator calls run on a below-normal-priority thread by default, outside every handle lock.
- **Video memory**: the goal is to give back empty heaps; moved textures exist twice until the old slots stop using them.
- **Cache cost**: kept textures in sparse heaps are thrown away rather than moved (`:225-246`).

## Risks, bugs and oddities
- **At 96% video memory compaction is always "under pressure"**, so it uses the large 48 / 32 MiB slice every frame it finds sparse heaps (`maintenance.rs:353-358`). That is extra GPU copy work and descriptor remakes on a card that is already the bottleneck. Confidence medium.
- **Kept textures are dropped, not moved** when they sit in a sparse heap (`:225-246`), which shrinks the cache that prevents re-streaming. Confidence high.
- **Comment drift**: `mips.rs:2740-2743` says submit places by default; this file's own comment (`maintenance.rs:51-54`) and the code say the worker is the default. Confidence high.
- `publish_ready` returning `false` in `submit` (`:67-69`) means a busy batch also skips this frame's kept trim in worker mode until the next submission; harmless because `Store::release` enforces the ceiling on every insert (`mips.rs:2686-2689`). Confidence medium.

## How it could be improved
1. **Use the calm slice when the GPU is the bottleneck**, even under memory pressure (or scale the slice by measured GPU frame time). **[low-end] [stutter]** impact medium, effort small.
2. **Move kept textures instead of dropping them** when there is room in fuller heaps, or only drop the oldest. **[pop-in]** impact medium, effort small-medium.
3. **Do compaction copies on the copy queue** (or spread them over several frames) rather than the graphics queue ahead of the game's work. **[stutter] [low-end]** impact medium, effort medium.
4. **Expose the slice sizes as environment variables** so low-end users can try `LARP_COMPACT_TEXTURES=0` versus small slices. **[low-end]** impact low, effort small.

## Related
- [[larp-gpu - mips (streamed mip handles and kept textures)]]
- [[larp-gpu - texheap and residency (where host textures live in VRAM)]]
- [[larp-gpu - streamed textures (overview and pop-in guide)]]
- [[larp-gpu - cardmem]]
