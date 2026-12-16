---
crate: larp-gpu
files:
  - crates/larp-gpu/src/streamed.rs (337 lines)
  - crates/larp-gpu/src/wcdemand.rs (206 lines)
  - crates/larp-gpu/src/refill.rs (201 lines)
lines: 744
tags: [audit, audit/larp-gpu, topic/memory, topic/texture-streaming]
aliases: [streamed chunks, physical chunks, pager windows, window A, window B, give up pages, DiscardVirtualMemory, LARP_STREAMED_FINAL_CHECK, write-combined heap, wcdemand, commit on demand, Refill, upload heap growth gate, larp-upload-heaps]
---
# Streamed chunks, the write-combined heap on demand, and the upload refill gate

**In one paragraph:** Three small memory helpers. `streamed.rs` hears from the front end each time the game places or releases a streamed resource's memory chunk: it marks the chunk "final" (never rewritten, so its GPU copy never needs refreshing), translates CPU-window addresses to GPU-window ones, and **gives back to Windows the RAM pages that held only loaded textures**, since those bytes are already on the card. `wcdemand.rs` makes the game's write-combined heap use RAM only for what is allocated, instead of committing the console's whole size at start. `refill.rs` is a small gate that lets only one thread at a time grow the upload heaps.

## At a glance
| | |
|---|---|
| Job | Final ranges for streamed chunks, RAM give-back after a place; on-demand commit of the WC heap; single-flight upload heap growth |
| Runs on | The game's streaming thread (place/release detours, `apps/larp/src/hooks.rs:839-906`); the game's WC allocator callers (`hooks.rs:385-392`); upload heap growers (`heaps.rs:288-366`) |
| Hot path? | Place/release: per streamed resource; WC alloc/free: per allocation |
| Depends on | `crate::finals`, [[larp-gpu - mips (streamed mip handles and kept textures)]] (`placed_pages`, `placed_arena_textures`), [[larp-gpu - texevents (placed textures and texture events)]] (`released`), `crate::pieces`, `crate::regions`, `crate::queue` |
| Used by | `apps/larp` hooks, `larp-hle` xmem (`modules/xmem.rs:252`, `:301`), `crate::hostmem` (`wcdemand::figures`, `hostmem.rs:465`), `crate::heaps` (`UPLOAD_GROWTH`) |

## How it works

### streamed.rs
1. **Windows**: the pager has a CPU window A and GPU window B of equal size; `Windows::bound` moves an address from A to B (`crates/larp-gpu/src/streamed.rs:71-87`). The last seen windows are cached (`:91-111`) and `alias` (`:115-119`) maps a layer write in window A to its B address.
2. **`placed(windows, chunks)`** (`:145-160`), called after each place function (`xmem_pager_writeback_ranges_if_unaliased_q`): filters empty chunks (`placement_chunks`, up to 16 without heap allocation, `:57-68`); asks `crate::mips::placed_pages` for the 4 KiB pages holding only loaded textures; checks arena textures; makes each chunk a **final range** with a new generation (`crate::finals::make`); then **gives up** those pages.
3. **`give_up`** (`:169-195`): `DiscardVirtualMemory` (drops the pages from the working set immediately), else `VirtualAlloc(MEM_RESET)`; counts discarded/reset/refused via `crate::mips::given_up`. Comment (`:132-144`) explains why nothing reads those pages again.
4. **`filled`** (`:202-209`): the game finished a vertex-buffer editor copy; its bytes go into the buffer's piece (`crate::pieces::filled`).
5. **`released`** (`:224-240`), called **before** the game's free so the range cannot be reused meanwhile: removes textures placed there from the registry (`crate::texevents::released`) and ends the final range (`Release::Chunk` or `InMap`).
6. **`report`** (`:243-310`, diagnostics): three or four debug lines about final ranges, skipped refreshes and reads.

### wcdemand.rs
1. `arm(allocator)` (`wcdemand.rs:64-66`) before the game runs; `on_demand` (`:70-72`) tells `XMemVirtualAlloc` to only **reserve** the WC heap.
2. `allocated` (`:94-116`): commits the pages of each allocation before the caller gets its address, timing the commit.
3. `freeing` (`:120-145`): before the allocator hears of the free, decommits the pages no live neighbour shares.
4. A vectored exception handler (`install` `:168-206`) commits a page if anything touches the heap outside a live allocation and re-runs the instruction (warns for the first 8).
5. `figures` (`:153-164`): committed bytes now/peak, handler commits, refused commits, and per-frame commits/decommits and their milliseconds, for the memory line.

### refill.rs
`Refill::get_or_grow(limit, take, grow)` (`refill.rs:23-41`): try to take space; if none, become the single "owner" (waiting up to `limit` for another owner), re-check, then grow. Re-entry from the owner thread returns `None` so the caller uses its fallback (`:43-58`). `Permit` releases ownership on drop and wakes one waiter (`:61-68`). Used as `UPLOAD_GROWTH` with a 2 s limit (`heaps.rs:288-289`). Adapted from otormund's VODKA #677 (`:1`).

## File by file
- **`streamed.rs`**: placement/release plumbing above, plus tests that zero chunks are filtered without spilling and large maps keep order (`:312-336`).
- **`wcdemand.rs`**: on-demand commit of the write-combined heap; no tests.
- **`refill.rs`**: the growth gate plus tests: eight simultaneous misses make one heap; a timeout re-checks space and keeps the original owner; re-entry and refusal do not start another growth; a failed growth releases the next request (`:70-200`).

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `Windows` / `bound` / `alias` | `streamed.rs:72-119` | pager window mapping |
| `placed` / `give_up` | `streamed.rs:145`, `:169` | final ranges and RAM give-back |
| `released` / `Release` | `streamed.rs:224`, `:213` | chunk release |
| `filled` | `streamed.rs:202` | vertex editor copy done |
| `arm` / `on_demand` / `reserved` | `wcdemand.rs:64-81` | WC heap setup |
| `allocated` / `freeing` / `figures` | `wcdemand.rs:94`, `:120`, `:153` | commit/decommit |
| `Refill` / `Permit` | `refill.rs:8-68` | single-flight growth |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `LARP_STREAMED_FINAL_CHECK` | off | checksum final ranges to verify they never change (implemented in `crate::finals`) | `streamed.rs:47-48`, `:299` |
| `PAGE` | 4096 | WC commit granularity | `wcdemand.rs:38` |
| upload growth limit | 2 s (set by caller) | wait for another grower | `heaps.rs:289` |

## Log messages
- `streamed chunks: the pager's windows (...)` (debug, when windows change, `streamed.rs:105-110`).
- `  streamed chunks: now N final ranges ...` and related per-frame lines (debug, diagnostics, `:252-309`).
- `write-combined heap: an allocation's pages could not be committed` (error, `wcdemand.rs:111`): out of commit; the game will fault.
- `write-combined heap: an access outside a live allocation, its page committed` (warn, first 8, `:191-196`).

## Performance
- Giving up loaded-texture pages lowers the process's RAM use right after each place (counted in the mips line as "pages given up").
- WC heap: RAM holds only what the game allocated; each alloc/free costs a `VirtualAlloc`/`VirtualFree` under a mutex (timed in the memory line).
- Refill avoids several threads each creating an upload heap at once (driver stalls).

## Risks, bugs and oddities
- **`wcdemand` counter underflow** (`wcdemand.rs:101-115`, `:135`): `allocated` records the allocation in `LIVE` before committing; if the commit fails it returns without adding to `COUNTS[0]`, but `freeing` later subtracts that span, wrapping the "committed now" figure to a huge number. Diagnostic figure only. Confidence high.
- **The exception handler commits without the `LIVE` lock** (`:184-186`), so a racing free may decommit the page right after; it then faults again (stated in the comment). Confidence high, low impact.
- `released` uses `size.max(1)` so a zero-size release still ends one byte (`streamed.rs:227`, `:234`). Fine.

## How it could be improved
1. **Insert into `LIVE` only after a successful commit** in `wcdemand::allocated`. **[stability] [maintainability]** impact low, effort small.
2. **Report the RAM given back per place in release builds** (it is free and helps users on 16 GB machines). **[low-end]** impact low, effort small.

## Related
- [[larp-gpu - mips (streamed mip handles and kept textures)]]
- [[larp-gpu - texevents (placed textures and texture events)]]
- [[larp-gpu - streamed textures (overview and pop-in guide)]]
- [[larp-gpu - finals]]
- [[larp-gpu - heaps]]
- [[larp-gpu - pager]]
