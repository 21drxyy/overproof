---
crate: larp-gpu
files: []
lines: 0
tags: [audit, audit/larp-gpu, topic/draw, topic/hub]
aliases: [draw.rs, draw overview, how a draw works, per-draw work, bind, draw call path, draw module map]
---
# How a draw works: map of the draw.rs notes

**In one paragraph:** `crates/larp-gpu/src/draw.rs` (14,430 lines) is the heart of the per-draw work. The console game records draws into its own command lists; for every draw or compute dispatch, this module brings the PC (host) command list up to date: the PC pipeline (the bundle of shaders and settings the GPU needs, called a PSO) and root signature, the "user data" words the translated shaders read, up-to-date PC copies of the buffers and descriptors (small records that describe a texture or buffer to the GPU) the shaders read, and the states of the textures involved. Then it issues the PC draw. Because this runs thousands of times per frame on the game's recording threads, almost everything in it is about **caching and skipping work**. This hub note owns no lines itself; the file is split into the notes below, which together cover every line.

## The notes, in the order a draw goes through them
| Lines of draw.rs | Note | What it covers |
|---|---|---|
| 1-1133 | [[larp-gpu - draw (state, statistics and shadow lookup)]] | The per-list draw `State` (what the game set vs what the PC list was last given), quad-mask and promoted-view statistics, `Memo` (per-list cache mapping GPU addresses to PC copies: 16 recent spans plus 64 exact slots, wiped when the global descriptor counter or the frame changes), the `array_view` fix, the hard-coded decoration-bake shader hashes |
| 1134-2463 | [[larp-gpu - draw (promoted stage cache and placement slabs)]] | The promoted stage cache (64 sets x 2 ways; replays a shader stage's resolved root arguments while nothing it depends on changed, `LARP_PROMOTED_STAGE_CACHE`), `PlaceSlab` (lock-free scratch allocator for table lists, slabs of 1 to 8 KiB), `Built`/`BuiltPool`, `State::tables_done` (returns slots and clears caches after a submission ran) |
| 2464-3916 | [[larp-gpu - draw (descriptor walk bookkeeping, counters and heap picks)]] | Packed per-entry flags (owner, "copy still owed", how long readiness lasts), `Seen` readiness bitsets, `table_constants` (cheapest valid source for a table's constant buffer), sharded draw/dispatch/dropped counters, `WorldDraws` (a present with 500+ draws counts as a "world" frame), heap picks (incremental index for shaders that index the whole heap), root views (`root_view`, `view_bias`) |
| 3917-5447 | [[larp-gpu - draw (root arguments, state setters and replay)]] | `Sent`/`Had` root-argument de-duplication (skip re-sending identical values, send only changed constant spans), every `State` setter (tables, views, constants, vertex/index buffers, targets, viewports, scissors, blend, stencil, depth bounds, topology, quad mask), lazy replay after a list is split or after DLSS records into it, user-data words, per-draw preparation (a draw is **dropped while its PSO is still being built**) |
| 5448-6737 | [[larp-gpu - draw (bind)]] | `State::bind`, run for every draw and dispatch: heaps, root signature, pipeline, then every root argument per stage (table lists, promoted SRV/CBV/UAV with the stage cache, samplers, user data, root views, memory directory, ray-tracing structures, stride/shift tables, faults buffer). If anything cannot be supplied, the command is dropped. Also `heap_buffers`, the "heap pass" (at most once per frame refreshes every buffer view in the heap for shaders that pick buffers by computed index) |
| 6738-7938 | [[larp-gpu - draw (dispatch and capture text)]] | `dispatch` (splits >65,535 groups), `dispatch_mesh` (cuts >65,535), sampler table copies, promoted-cache invalidation, feeding two hard-coded game shaders' inputs to DLSS Ray Reconstruction, crash-report / timing-run / dump text |
| 7939-9005 | [[larp-gpu - draw (promoted views and bundles)]] | Finding the GPU address or host slot of each "promoted" read (root CBVs 256-byte aligned, root SRVs 16-byte aligned plus bias with zero padding because root SRVs have no bounds check, 1-DWORD "space2" table views, bundles, promoted sampler runs), each marked "steady" or not for the stage cache |
| 9006-10510 | [[larp-gpu - draw (descriptor table building)]] | Non-promoted reads: `stage_lists`/`stand` build per-table lists of host descriptor slot numbers in per-list upload memory, keep them "standing" and redo only owed work; single slots taken 16 at a time, bundle slots 64 at a time, rolled back together when an upload is refused |
| 10511-12029 | [[larp-gpu - draw (draw calls, indirect and fixed-function state)]] | `draw`, `draw_indexed` (skip quad-masked draws, prepare/bind, issue, count drops), console rectangle primitives (zero-GS shader, geometry shader, or CPU expansion via [[larp-gpu - root signature and samplers]]; indexed rectangles with no GPU path are dropped), `execute_indirect` (GPU rectangle expansion pass, 6-part split for huge dispatches, optional RT lighting guard `LARP_GUARD_RT_DISPATCH`, the water redirect, cached PC command signatures), `readable` (residency and state of each read view), bit-exact fixed-function setters |
| 12030-14430 | [[larp-gpu - draw (tests)]] | 75 tests in four modules (78 in the whole file): promoted caches, stage cache, table snapshots and owed bitsets, placement slabs, heap picks, refused-upload retries. None exercises the real `bind`/`draw`/`execute_indirect` path |
| `draw/water.rs` | [[larp-gpu - draw water (full-resolution water reflection resolve)]] | Fix for the water-reflection temporal resolve (shader `9a33a94e28209a2f`): points the indirect dispatch at the full-size record the game actually filled; logs "water reflections: temporal resolve" once per layout |

## Switches found across draw.rs
| Name | Default | Effect | Note |
|---|---|---|---|
| `LARP_PROMOTED_STAGE_CACHE` | on | Replays a stage's resolved promoted arguments | [[larp-gpu - draw (promoted stage cache and placement slabs)]], [[larp-gpu - draw (bind)]] |
| `LARP_BUNDLE_RUNS`, `LARP_BUNDLE_SUBRANGES`, `LARP_ARRAY_VIEWS` | on (`off`/`0`/`false` disables, via `opt_flag` at `draw.rs:262`) | Bundled promoted views and Texture2D-to-array view fix | [[larp-gpu - draw (promoted views and bundles)]] |
| `LARP_DROP_UNBUILT_RT` | drop on AMD, run on others | Ray-tracing shaders whose structures are not built | [[larp-gpu - draw (bind)]] |
| `LARP_TWIN_VERSIONING` | on | Depth/colour twin versioning | [[larp-gpu - draw (bind)]] |
| `LARP_GUARD_RT_DISPATCH` | off (`1` = on) | Guard on the RT lighting indirect dispatch (read at `indirect.rs:805`) | [[larp-gpu - draw (draw calls, indirect and fixed-function state)]] |
| `LARP_CARD_TIMES` | off | Per-pipeline GPU timing and promoted-path counters | several |
| `LARP_SHADOW_PAD_ELIDE` | - | Read through `host::shadow_pad_elide`; its check at `draw.rs:8314` can never be true | [[larp-gpu - draw (promoted views and bundles)]] |
| `LARP_RECORD`, `LARP_DUMP_DRAW_BYTES`, `LARP_WATCH_PICKS` | off | Debugging (diagnostics builds) | [[larp-gpu - draw (dispatch and capture text)]], [[larp-gpu - passrec (pass recorder)]] |

## What matters most for a GPU-limited RTX 2070 / 6-core PC
These are the strongest ideas from the sub-notes, ranked:
1. **PSO-build drops cause pop-in** [pop-in]: draws are dropped while their pipeline is still compiling (`draw.rs:5224-5240`). Prioritising PSOs whose draws were dropped this frame, or drawing with a fallback, attacks pop-in while driving. See [[larp-gpu - draw (root arguments, state setters and replay)]] and [[larp-gpu - pipeline make (compile queue, workers and memory limits)]].
2. **Heap pass lock and over-refresh** [stutter] [low-end]: a second recording thread waits on the heap pass lock (`draw.rs:6345`) and then does nothing; the pass also uploads from the lowest to the highest possibly-picked view (`draw.rs:6544-6554`). `try_lock` plus per-view ranges cut CPU stalls and PCIe/GPU copy work. See [[larp-gpu - draw (bind)]].
3. **Narrower cache wiping** [stutter]: `Memo`, the promoted stage cache and the vertex/index re-bind key are cleared by any descriptor change anywhere (`descriptor::stage::seq`) and every frame (`draw.rs:5301-5303`). Per-entry stamps would keep caches warm while the open world streams.
4. **Fewer GPU-side copies** [low-end]: reuse on-card constant copies within a list instead of copying at every bind (`draw.rs:8004`, `:8052`, `:8689`, `:8153`); cap unaligned root CBV copies at the engine's size instead of 64 KiB (`draw.rs:3833`).
5. **Batch indirect rectangle expansion and pre-create command signatures** [stutter]: per-draw compute passes and mid-frame driver calls under a lock. See [[larp-gpu - draw (draw calls, indirect and fixed-function state)]].
6. **Count drops by reason** [visual] [pop-in]: several failure paths drop draws and warn only the first time, so later drops are invisible in `launcher.log`.

## Related
- [[larp-gpu - root signature and samplers]]
- [[larp-gpu - list (command lists and their methods)]]
- [[larp-gpu - host (submission, flights and the relay)]]
- [[larp-gpu - pipeline host (host PSO building and root signatures)]]
- [[larp-gpu - descriptor host (host view heaps)]]
- [[larp-gpu - shadow (host copies of title memory)]]
- [[larp-gpu - passes (render pass end counter)]]
- [[larp-gpu - passrec (pass recorder)]]
