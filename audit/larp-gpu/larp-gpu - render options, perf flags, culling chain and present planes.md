---
crate: larp-gpu
files:
  - crates/larp-gpu/src/renderopt.rs (304 lines)
  - crates/larp-gpu/src/perf_flags.rs (93 lines)
  - crates/larp-gpu/src/cullfirst.rs (112 lines)
  - crates/larp-gpu/src/planes.rs (301 lines)
lines: 810
tags: [audit, audit/larp-gpu, topic/performance-switches, topic/culling, topic/present, topic/pop-in]
aliases: [render options, perf flags, LARP_OPT_RELEASE_HELD, LARP_VIEW_STRIPES, LARP_OPT_VIEW_MIRROR, larp-reaper, resource reaper, LARP_UPLOAD_ARENA_SHARED, LARP_HEAP_GROW_ONE, LARP_ASYNC_RESIDENT, LARP_UPLOAD_ARENA_AHEAD, LARP_UPLOAD_HEAP_RETAIN, LARP_CULL_FIRST, culling chain, depth pyramid, trees flicker, display planes, UI plane, HUD plane, Series S UI plane]
---
# Render options, performance flags, the culling chain, and display planes

**In one paragraph:** Four small files that each switch or add one behaviour. `perf_flags.rs` holds five **CPU-overhead optimizations that are on by default** (shared texture upload arenas, one heap creation at a time, asynchronous residency, background arena refill, bounded upload reserve), each with an env var to turn it off for A/B testing. `renderopt.rs` holds per-slot locking for descriptor heaps (on by default), two opt-in experiments, and (with the opt-in `LARP_OPT_RELEASE_HELD`) a background **"reaper" thread** that releases finished GPU resources so the submission thread does not pay for driver frees. `cullfirst.rs` makes sure the game's **GPU culling shaders** (depth pyramid and meshlet culling) are never skipped while compiling, because skipping them makes trees and objects flicker. `planes.rs` draws the game's second **display plane** (its UI/HUD at its own resolution, used by the Series S preset) over the scene when presenting.

## At a glance
| | |
|---|---|
| Job | Feature switches; slot-striped locks; off-thread resource release; never-skip culling pipelines; composite UI plane over scene |
| Runs on | Various: switches read once; reaper is its own thread; planes runs on the present thread |
| Hot path? | `Made::lock` (descriptor slot writes) is hot; others are read-once flags or per-present |
| Depends on | [[larp-gpu - host (submission and presents)]] (`compile`, `rtv`, `references`), [[larp-gpu - hdr]], [[larp-gpu - shows]] (diagnostics) |
| Used by | [[larp-gpu - descriptor]] (`Made`, `Mirror`), [[larp-gpu - texevents]] / [[larp-gpu - heaps]] / [[larp-gpu - residency]] (flags), [[larp-gpu - pipeline]] (`cullfirst`), host present (`planes::record`, reaper) |

## How it works

### perf_flags.rs (default ON, `=0`/`=off` disables)
`env_bool` reads once and logs `perf: <label> (<VAR>)` with `on=` (`perf_flags.rs:8-14`). Values are trimmed so `set X=0 ` in a .cmd file still works (`perf_flags.rs:16-24`).
| Flag | What it does when on |
|---|---|
| `LARP_UPLOAD_ARENA_SHARED` | One thread makes the next texture upload arena while others wait; spares kept; next made in background (`perf_flags.rs:26-35`) |
| `LARP_HEAP_GROW_ONE` | One heap creation per kind at a time; upload heaps made ahead (`perf_flags.rs:37-49`) |
| `LARP_ASYNC_RESIDENT` | New read-only textures made resident by a paging queue instead of blocking (`perf_flags.rs:51-58`) |
| `LARP_UPLOAD_ARENA_AHEAD` | Refill spare arenas when a quarter is used (`perf_flags.rs:60-65`) |
| `LARP_UPLOAD_HEAP_RETAIN` | Keep bounded upload capacity across bursts, subject to memory pressure (`perf_flags.rs:67-72`) |

### renderopt.rs
- **Slot-striped locks** (`Made`, `renderopt.rs:31-104`): a descriptor heap's per-slot record keys are protected by 4,096 cache-line-padded mutexes (slot index mod 4096) instead of one heap-wide mutex, because zooming rewrites thousands of texture views while the submission thread drains earlier writes. `LARP_VIEW_STRIPES=0/off/false` restores the single lock (`renderopt.rs:46-54`).
- **`LARP_OPT_RELEASE_HELD`** (opt-in, `1`/`on`/`true`, `renderopt.rs:12-15`): read by `host.rs:1253` and `host.rs:1295` (retired host objects are handed to the reaper below) and by `queue.rs:432` / `queue.rs:785` (a different "release held" pass for queues that do not wait on another). **Without this flag the reaper is not used at all.** Exact queue-side behaviour is outside these files **(unsure)**.
- **`LARP_OPT_VIEW_MIRROR`** (opt-in): a `Mirror` of per-slot strides and "is a buffer" bits so unchanged descriptor words are not rewritten (`renderopt.rs:157-200`).
- **Reaper** (`reap`, `reaper`, `renderopt.rs:202-304`; only with `LARP_OPT_RELEASE_HELD`, `host.rs:1295`): resources whose GPU work has finished are pushed to a `larp-reaper` thread (below-normal priority) that drops them in slices of 256; backlog capped at 16,384 objects or 64 MB (estimated: buffers by width, textures by texels x 4 bytes x 4/3 for mips); overflow is dropped on the caller. This moves expensive driver `Release` calls off the submission thread.

### cullfirst.rs (`LARP_CULL_FIRST`, default on)
- Ported from DILIH's `DILIH_CULL_FIRST` (`cullfirst.rs:1-3`).
- The game builds a depth pyramid, resets counters and culls meshlets each frame; indirect mesh draws then read those counts. If any of these compute/pixel programs is skipped because its pipeline is still compiling, the draws use another frame's counts and **trees and objects flicker** (`cullfirst.rs:5-16`).
- `program_name` reads the `group:Name_hash_Wrapped` name embedded in a shader container (`cullfirst.rs:22-30`); `in_chain` matches names containing DepthPyramid, DownsampleMinDepth, HiZ, BatchCull, CullMeshlets, CulledMeshlet, BatchCSCull, BatchNoCull, CullMaskPass, or exactly `CS_Visibility` (`cullfirst.rs:43-57`). Such pipelines are always waited for and are exempt from `LARP_SKIP_PIPELINES`.

### planes.rs (display planes)
- The game hands the display one or two full-screen planes per present: the scene and, when its video settings use a separate UI plane (its Series S preset does), a UI plane at its own size (`planes.rs:1-21`).
- A tiny built-in shader (`SOURCE`, `planes.rs:30-69`) draws a full-screen triangle sampling the plane with linear filtering, blended with premultiplied alpha (`ONE, INV_SRC_ALPHA`), so a 4K UI scales onto a 1080p scene. When HDR output is active and the plane blends, it converts the SDR UI to PQ (Rec.709 to Rec.2020, scaled by paper white) (`planes.rs:53-66`, flags at `planes.rs:283-286`).
- One root signature, a 64-entry shader-visible descriptor ring, and a pipeline per back-buffer format and blend mode are created lazily (`Pass`, `planes.rs:78-242`); failure logs a warning and only the first plane is shown.

## File by file
- **`renderopt.rs`** - opt-in switches, striped slot locks, view mirror, reaper. Tests: unrelated slots progress independently; single-lock mode still serializes.
- **`perf_flags.rs`** - five default-on CPU-overhead flags. Tests: unset/other values leave on; `0`/`off` with whitespace turn off.
- **`cullfirst.rs`** - culling-chain detection by program name. Tests: names read from container; chain membership.
- **`planes.rs`** - UI plane compositing shader and pass. No tests.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `env_bool`, `flag_on` | `perf_flags.rs:8`, `:19` | Read-once default-on flags |
| `Made`, `MadeSlot` | `renderopt.rs:31-104` | Per-slot striped locks |
| `Mirror` | `renderopt.rs:157` | Descriptor write mirror (opt-in) |
| `reap`, `Reaped` | `renderopt.rs:274`, `:206` | Off-thread resource release |
| `cullfirst::on`, `of_container`, `in_chain` | `cullfirst.rs:66`, `:61`, `:43` | Culling chain |
| `planes::record` | `planes.rs:250` | Draw a plane over the back buffer |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `LARP_UPLOAD_ARENA_SHARED` | on | Shared upload arenas | `perf_flags.rs:34` |
| `LARP_HEAP_GROW_ONE` | on | One heap creation per kind; upload heaps ahead | `perf_flags.rs:46` |
| `LARP_ASYNC_RESIDENT` | on | Async residency for new read-only textures | `perf_flags.rs:57` |
| `LARP_UPLOAD_ARENA_AHEAD` | on | Background arena refill | `perf_flags.rs:64` |
| `LARP_UPLOAD_HEAP_RETAIN` | on | Bounded upload reserve | `perf_flags.rs:71` |
| `LARP_VIEW_STRIPES` | on | Striped descriptor slot locks (`0`/`off`/`false` disables) | `renderopt.rs:51` |
| `LARP_OPT_RELEASE_HELD` | off | Opt-in (`1`/`on`/`true`) | `renderopt.rs:14` |
| `LARP_OPT_VIEW_MIRROR` | off | Opt-in descriptor mirror | `renderopt.rs:166` |
| `LARP_CULL_FIRST` | on | Never skip/never defer culling-chain pipelines | `cullfirst.rs:69` |
| Reaper limits | 16,384 objects / 64 MB / slices of 256 | Backlog bounds | `renderopt.rs:202-204` |
| Plane view ring | 64 | Descriptors for plane draws | `planes.rs:73` |

## Log messages
- `perf: shared texture upload arenas (LARP_UPLOAD_ARENA_SHARED)` and the other four `perf: ...` lines (info, `on=true/false`) - one each at first use; check these to confirm switches.
- `culling: the title's culling chain waits for its pipelines and is never skipped (LARP_CULL_FIRST)` (info, `on=`).
- `could not start the D3D12 resource reaper` (warn) - frees then happen on the caller.
- `present planes: nothing to draw them with, only the first is shown, if it has the window's size` (warn); `present planes: no pipeline to draw one, it is not shown` (warn).

## Performance
- Default-on flags all reduce CPU stalls on recording/submission threads; good for a 6-core CPU.
- Striped locks remove a heap-wide serialization point during heavy texture streaming (driving, zooming). Memory: 4,096 x 64 bytes = 256 KB per heap at most.
- Reaper: driver resource destruction can take hundreds of microseconds; moving it off the frame threads helps frame-time spikes. Below-normal priority keeps it from competing with the game.
- Culling chain: waiting for these pipelines can cause a one-time hitch when one first compiles, but prevents flicker; without culling, the GPU would draw far more (bad for a GPU-limited card).
- Planes: one full-screen draw per extra plane per present, sub-millisecond at 1080p.

## Risks, bugs and oddities
1. Reaper's byte estimate is rough (textures as 4 bytes per texel, `renderopt.rs:233-234`); a few large BC-compressed textures overestimate, many small ones underestimate. Only affects when overflow falls back to the caller. Low.
2. If the reaper thread cannot start, `reap` returns and the items drop on the caller (`renderopt.rs:276-286`): correct, just slower. Low.
3. The plane shader's SDR-to-PQ path uses a pure 2.2 gamma (`planes.rs:58`), not the sRGB curve; slight mismatch in dark UI tones under HDR. Low.
4. `cullfirst::in_chain` matches by substring (`cullfirst.rs:45-56`); a future unrelated shader containing e.g. "HiZ" would also be forced to wait. Low.
5. `LARP_OPT_*` use a different on/off syntax (`1`/`on`/`true` only) than the default-on flags (anything but `0`/`off`) - confusing for users. Low.

## How it could be improved
1. **Log all switches at once** in one start-up line (a table of every `LARP_*` value in effect). **[maintainability]** Impact medium, effort small.
2. **Prefetch culling-chain pipelines** during the startup shader preparation so the "wait for them" never happens in-world. **[stutter] [pop-in]** Impact medium, effort small-medium.
3. **Test `LARP_OPT_RELEASE_HELD=1` on the owner's PC** (it enables the off-thread reaper) and, if stable, make it default; also raise the reaper's byte backlog (e.g. 256 MB) since the owner has 64 GB RAM, so streaming bursts never free on the submission thread. **[stutter]** Impact low-medium, effort small.
4. Use the exact sRGB curve in the plane shader's HDR path. **[visual]** Impact low, effort small.

## Related
- [[larp-gpu - crate overview]]
- [[larp-gpu - pipeline]]
- [[larp-gpu - descriptor]]
- [[larp-gpu - texevents]]
- [[larp-gpu - host (submission and presents)]]
