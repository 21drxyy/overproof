---
crate: larp-gpu
files:
  - crates/larp-gpu/src/wcheap.rs (1569 lines)
lines: 1569
tags: [audit, audit/larp-gpu, topic/title-memory, topic/uploads, topic/correctness]
aliases: [write-combined heap, WC heap, tex_lock, tex_unlock, gbuf_create_resource, gbuf_release_parts, gbuf_ring_fill, buffer locks, final ranges, taken buffers, GPU-owned buffers, ring buffers, readback objects, buffer objects, LARP_WCHEAP_FINAL_CHECK]
---
# The title's write-combined heap events (wcheap)

**In one paragraph:** The game keeps many GPU buffers (constants, vertex data, rings) in a special block of memory called the **write-combined heap**. The CPU writes them only inside a "lock ... unlock" window. Hooks on the game's own functions (create buffer, lock, unlock, release) tell this module about each of those moments. From that it decides, per buffer: (a) after an unlock, the locked bytes are **final** until the next lock, so VODKA's host copy does not need to re-check or re-copy them every frame (`crate::finals`); (b) buffers the **GPU writes** (unordered-access or copy-destination binds, not readback rings, some special rings) are "taken": their copy lives only in VRAM and nothing refreshes or compares it, except a whole upload at each write-lock close; (c) other suitable buffers become **buffer objects** of `crate::bufobj` that are uploaded whole at each unlock; (d) readback objects are routed to `crate::copyback`. This saves CPU work every frame and keeps GPU results from being overwritten. Most code here is bookkeeping and diagnostics.

## At a glance
| | |
|---|---|
| Job | Translate the title's buffer create/lock/unlock/release calls into "final", "taken", "object" and "readback" decisions |
| Runs on | Title threads, inside the hooked game functions (every lock/unlock, many per frame) |
| Hot path? | Yes, moderately: every `tex_lock`/`tex_unlock` on the heap goes through `locked`/`unlocking` (a mutex on `OPEN` plus range checks) |
| Depends on | `crate::finals`, `crate::regions` (`in_wc_heap`, `take`, `untake`, `in_taken`), `crate::bufobj`, `crate::copyback::readbacks`, [[larp-gpu - shadow]] (`taken_written`, `object_written`, `let_go_*`) |
| Used by | The front end hooks in `larp_game::hooks` (per game build): `creating`, `create_ended`, `created`, `created_borrowed`, `locked`, `unlocking`, `released`, `buffer_releasing`, `ring_filling`, `taken_rings_making`, `object_rings_making`, `watch_rings`; [[larp-gpu - shadow]] (`registering`) |

## How it works
1. **Creation starts** (`creating`, `wcheap.rs:173`): the hook records bind flags, mem_flags, whether the creation allocates, whether there is initial data, and whether it is inside `gbuf_ring_fill` (a ring member), a "taken rings" function (shallow-water rings, ray-tracing instance rings, `gbuf_ring_create_rw_uav3_q`), or an "object rings" function (the rec64 ring) (thread-local depth counters, `wcheap.rs:125-154`).
2. **Registration** (`registering`, `wcheap.rs:215`), called by [[larp-gpu - shadow]] when it registers the buffer's resource:
   - **Readback object** (GPU-write bind 0x80 + readback mark + allocated, in the WC or coherent heap): taken and handed to `crate::copyback::readbacks` (`wcheap.rs:226-241`).
   - **Taken** (GPU's from creation): allocated, bind 0x80 or 0x104/0x108 (`take_bind`, `wcheap.rs:157`), cpu_kind 0/1, not a texture, in the WC heap, not a non-taken ring member, not a readback ring, and `regions::take` succeeds (no overlap with another taken range) (`wcheap.rs:242-258`). Returns `Registered::Taken(initial_data)`.
   - Otherwise, if `bufobj::decide` accepts it: a **buffer object** (`Registered::Uploaded`). Else **mirrored** (the ordinary copy path).
3. **Creation ends** (`create_ended`, `wcheap.rs:346`): a take inside a failed creation is given back.
4. **Created with memory** (`created`, `wcheap.rs:848`): stale takes over freshly allocated memory are given back with a once-said warning (`stale_takes`, `wcheap.rs:969`). A taken buffer or object gets no final range; a buffer with initial data becomes **final** (`finals::make`), one without has any final range there ended.
5. **Borrowed memory** (`created_borrowed`, `wcheap.rs:400`): a buffer created on memory it did not allocate may become a buffer object if nothing else holds its bytes; only when the release hook is placed (`borrowed_releases_seen`).
6. **Lock** (`locked`, `wcheap.rs:651`): readback object -> copyback; buffer object -> read lock takes it out of the class, write lock noted; read lock on a taken buffer is counted and warned once (it should never happen); a write-capable lock over the heap **ends** the final range and is recorded open in `OPEN` with an opener count.
7. **Unlock** (`unlocking`, `wcheap.rs:750`): read locks are ignored (fix for larp #5466); buffer objects are uploaded whole (`shadow::object_written`); taken buffers are uploaded whole to their VRAM copy ahead of the next submission (`shadow::taken_written`); otherwise, if the lock was seen, it was the last opener, mode 2 (write), not a texture, and the buffer owns that memory, the locked part becomes **final with a new generation**. Each refusal reason is counted (`NotFinal`).
8. **Release** (`released`, `wcheap.rs:914`; `buffer_releasing`, `wcheap.rs:460`): objects and readbacks let go; takes given back; final ranges ended.
9. **Diagnostics builds** keep a registry of every heap buffer (`REGISTRY`, `wcheap.rs:568`; `registry_on` is true only with the `diagnostics` feature), classify refreshes (`refresh`, `wcheap.rs:1062`), and hash taken ring members each frame to detect CPU writes with no lock (`check` module, `wcheap.rs:1459`). `report` writes several "write-combined heap ..." lines.

## File by file
- **`wcheap.rs`** (1569 lines): the creation state machine, registration rules, lock/unlock/release handling, stale-take repair, the diagnostics registry, refresh classification, counters and report lines, and the ring-member hash check. No unit tests in this file.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `Creating` | `wcheap.rs:83` | Per-thread state of a creation in progress |
| `registering` | `wcheap.rs:215` | Taken / object / readback / mirrored decision |
| `created`, `create_ended`, `created_borrowed` | `wcheap.rs:848`, `:346`, `:400` | Creation outcomes |
| `locked`, `unlocking` | `wcheap.rs:651`, `:750` | Lock windows, final ranges |
| `released`, `buffer_releasing` | `wcheap.rs:914`, `:460` | Releases |
| `Resource`, `Lock` | `wcheap.rs:599`, `:626` | Title structures as hooks read them |
| `stale_takes` | `wcheap.rs:969` | Repairs takes whose release was missed |
| `report`, `report_taken`, `check::sweep` | `wcheap.rs:1242`, `:1358`, `:1505` | Diagnostics |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `LARP_WCHEAP_FINAL_CHECK` | off | `1`: `crate::finals` checks final ranges' bytes do not change (diagnostics) | mentioned `wcheap.rs:31-32`, read in `crate::finals` |
| Title addresses (0x14006DC20 etc.) | per build | The hooked functions; documented in the module comment | `wcheap.rs:6-17` |

No other switches in this file.

## Log messages
- "a read lock on a buffer the GPU owns: the title reads GPU output that title memory does not hold (said once; counted)" (warn): should be 0; if seen, something will read stale data.
- "a buffer was created over a buffer the GPU owns whose release was not seen: the old one is given back (said once; counted)" (warn).
- "buffer objects: the resource registered inside a creation is not at the buffer's memory (said once)" (warn).
- "write-combined heap: a ring member the GPU owns changed in title memory with no event of the title's ..." (diagnostics).
- Diagnostics per-frame lines beginning "  write-combined heap ...".

## Performance
- Saves CPU every frame: final ranges are not re-read or re-copied, and taken buffers are never refreshed or compared.
- Costs: one global `OPEN` mutex per write lock and unlock on the heap (`wcheap.rs:642-646`); with many title threads locking buffers per frame this is a possible contention point on 6 cores **(unsure about size)**. In release builds the registry is not kept.
- Taken buffers' VRAM copies are counted in the `Copies` pool.

## Risks, bugs and oddities
1. **Hard-wired title addresses and offsets** (`wcheap.rs:6-17`, `:595-633`): a game update breaks the hooks (handled per build in `larp_game::hooks`). Medium.
2. **Single global lock map** `OPEN` for all write locks. Low to medium.
3. **No unit tests** for the decision rules despite their correctness weight. Medium (maintainability).

## How it could be improved
1. **Shard or lock-free the `OPEN` map** (for example by pointer hash) to avoid title threads contending at lock/unlock. **[stutter]** Impact low to medium, effort small.
2. **Add unit tests for `registering`'s rules** using synthetic `Creating` values. **[maintainability] [stability]** Impact medium, effort small.
3. **Count taken-buffer whole uploads per frame in release builds** (bytes), since a buffer uploaded whole at every lock close may cost PCIe bandwidth. **[low-end]** Impact low, effort small.

## Related
- [[larp-gpu - shadow]]
- [[larp-gpu - finals]]
- [[larp-gpu - bufobj]]
- [[larp-gpu - regions]]
- [[larp-gpu - heapfeed (fed graphics heap)]]
- [[00 Start here]]
