---
crate: larp-gpu
files:
  - crates/larp-gpu/src/pieces.rs (1517 lines)
lines: 1517
tags: [audit, audit/larp-gpu, topic/streaming, topic/buffers, topic/vram, topic/geometry]
aliases: [pieces, streamed buffers, streamed geometry, large buffers, reserved buffers, sparse geometry buffer, piece address range, system copy, gbuf_create_resource replacement, vertex copy fills, alias_source, compute graph constants, pieces upload memory, MOST 256 MB wait, tiled resources geometry]
---
# Pieces: streamed buffers living on the card

**In one paragraph:** Streamed buffers (vertex and index data, meshlet descriptors, map instance lists loaded from disk) sit in the streaming arena of [[larp-gpu - pager (streamed memory allocator)]], which is plain PC memory. On the console the GPU reads them there directly. Here each such buffer gets a **piece**: a slice of one of the layer's own big GPU buffers (256 MiB each), named by a fake address in a reserved range that no memory backs. The game's buffer object is patched so the GPU-address field (+0x38) holds the piece's address while the CPU field (+0x18) still points at the PC copy. Bytes are uploaded once when the piece is made (and again when the game refills a vertex copy). The big buffers are **reserved (tiled) resources**, so VRAM is only spent on the 4 MiB chunks pieces actually occupy. This is how streamed geometry gets into VRAM efficiently on an 8 GB card.

## At a glance
| | |
|---|---|
| Job | Give streamed buffers a card copy at a fake address; upload bytes; release with the object or the arena memory; answer binds and the layer's own reads |
| Runs on | Game streaming threads (`make`, via `apps/larp/src/pieces.rs:192`), submission thread (`take`, `host.rs:8901`), recording threads (`answer`, via `shadow.rs:4877`, `4939`), the pager's free path (`released`) |
| Hot path? | `answer` on every bind of a piece address (an `RwLock` read); `make` per streamed buffer creation |
| Depends on | [[larp-gpu - sparse]] (reserved buffers, `Span`), [[larp-gpu - shadow]] (`Shadow::pieces`), [[larp-gpu - host (submission and presents)]] (`upload_buffer`, `uav_buffer`, `submissions`, `CopyUp`), [[larp-gpu - pager (streamed memory allocator)]] (`in_arena`), [[larp-gpu - descriptor]] (`stage`) |
| Used by | Front end (`make`, `unmade`, `ended`, `alias_source`, `open`, `classes`), [[larp-gpu - pager (streamed memory allocator)]] (`released`), [[larp-gpu - streamed]] (`filled`), [[larp-gpu - shadow]] (`answer`), [[larp-gpu - memory (title memory by address for ray-tracing shaders)]] (`holds`, `LARGE`), [[larp-gpu - resource (heaps, resources, host textures)]] (`holds`, `readable`), [[larp-gpu - draw]], [[larp-gpu - rt]], [[larp-gpu - bvh]] |

## How it works
1. **Address range**: the front end reserves a range beside the arena and never backs it (`open`, `pieces.rs:151-162`). Each 256 MiB (`LARGE`, `pieces.rs:122`) is a slot. `holds(at)` is one subtraction and compare (`pieces.rs:174-178`). A CPU access through a piece address faults at once (`pieces.rs:24-27`).
2. **Making a piece** (`make`, `pieces.rs:647-734`), when the game creates a buffer object over arena memory:
   - Not in the arena → none (and an old piece of the same object is released) (`pieces.rs:651-661`).
   - Release finished resting spaces (`settle`, `pieces.rs:338-369`) and any older piece of the same object (`REMADE`).
   - Count overlaps with live pieces (several objects over the same bytes each get their own piece, `pieces.rs:78-90`).
   - `room(len)` (`pieces.rs:453-492`): length rounded to 256 (`UNIT`). Over 128 MiB (`OWN`) → a committed buffer of its own. Otherwise first fit in an existing large buffer's free list (`take_units`, `pieces.rs:607-614`), or a new large buffer (`new_buffer`, `pieces.rs:385-448`). Large buffers are reserved (sparse) resources in 4 MiB chunks (`CHUNK`, `pieces.rs:136`) where the card supports tiled resources, else committed whole. Each piece holds a `Span` of chunks so they stay mapped.
   - Index by address, by 64 KiB of system memory (`REACH`, `pieces.rs:144`) and by object.
   - `go_up` (`pieces.rs:768-801`): wait if more than 256 MiB (`MOST`) of uploads are already waiting (up to 1 second, `wait_for_room`, `pieces.rs:805-821`), cut upload memory from a 32 MiB upload buffer (own buffer above 8 MiB) made **without** the lock (`upload`/`cut`/`make_upload`, `pieces.rs:524-604`), read the PC bytes into it (`host::read_title`), queue a `CopyUp`.
3. **Sending**: at each submission `take()` hands the queued copies to the copy queue ahead of the lists (`pieces.rs:831-843`) and wakes waiting makers.
4. **Refill**: `filled(system, len)` re-uploads the parts of pieces over a refilled vertex copy (`pieces.rs:848-880`).
5. **Release**: `ended` (the game's `gbuf_release`, `pieces.rs:749-763`), `released` (the pager took the memory back, `pieces.rs:884-894`), `unmade` (`pieces.rs:738-743`). Space rests until submissions started before the release have finished (`release`, `pieces.rs:498-516`), so lists already recorded can still read it, as on the console.
6. **Binds**: [[larp-gpu - shadow]] asks `answer(address)` first; it returns the slot's shared `Shadow` (`pieces.rs:900-916`). `gpu_written` marks a piece the GPU's when shaders write it (`pieces.rs:1004-1025`).
7. **Layer reads at a piece address** go to the system copy (`readable`, `readable_unwritten`, `pieces.rs:965-998`); layer writes there are refused (`refused`, `pieces.rs:1043-1054`). `system()` maps a piece address back (`pieces.rs:932-939`). `alias_source` gives the compute graph's constant buffers their source piece (`pieces.rs:1085-1099`).

## File by file
**`crates/larp-gpu/src/pieces.rs`** (1517 lines): design comment (1-111); constants (121-144); range, classes, `Piece`, `Buffer`, `Rest`, `Upload`, `State` (146-317); `State` methods: `at`, `meeting`, `settle`, `free_slots`, `new_buffer`, `room`, `release`, `cut` (319-546); upload memory (548-604); free list helpers (606-630); public API `make`, `unmade`, `ended`, `go_up`, `wait_for_room`, `take`, `filled`, `released`, `answer`, `system`, `readable`, `gpu_written`, `refused`, `ours`, `alias_source`, `header` (640-1118); counters (diagnostics-only `add`, `pieces.rs:1174-1180`) and the report (1120-1517). No tests.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `make` | `pieces.rs:647` | Piece for a new streamed buffer object |
| `room` / `new_buffer` | `pieces.rs:453` / `385` | Find space; make a 256 MiB reserved buffer |
| `go_up` / `wait_for_room` | `pieces.rs:768` / `805` | Queue upload; bound pending uploads |
| `take` | `pieces.rs:831` | Hand copies to the submission |
| `ended` / `released` / `unmade` | `pieces.rs:749` / `884` / `738` | Releases |
| `answer` | `pieces.rs:900` | Bind lookup |
| `readable` / `system` | `pieces.rs:965` / `932` | Layer reads go to the PC copy |
| `alias_source` | `pieces.rs:1085` | Compute graph source piece |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `LARGE` | 256 MiB | Large buffer and address slot size | `pieces.rs:122` |
| `TAIL` | 1 MiB | Unused end of every buffer (safe over-reads) | `pieces.rs:124` |
| `UNIT` | 256 B | Piece alignment | `pieces.rs:126` |
| `OWN` | 128 MiB | Pieces above get their own buffer | `pieces.rs:130` |
| `CHUNK` | 4 MiB | VRAM mapping granularity of large buffers | `pieces.rs:136` |
| `UPLOAD` / `OWN_UPLOAD` | 32 MiB / 8 MiB | Upload buffer size / own-buffer threshold | `pieces.rs:139-140` |
| `MOST` | 256 MiB | Pending upload bytes before a maker waits (max 1 s) | `pieces.rs:142` |
No environment variables.

## Log messages
- `pieces: buffers of streamed memory are named by addresses in this range` (debug, `pieces.rs:156`).
- `pieces: their address range could not be reserved; streamed buffers are served from title memory` (warn, `pieces.rs:166-169`): pieces off, slow path.
- `pieces: their address range is full; ...` / `pieces: no buffer on the card for more pieces; ...` / `pieces: no upload memory; ...` (warn once, `pieces.rs:391`, `420`, `776`).
- `pieces: a write of the layer's own at a piece's address is refused (...)` (warn once per kind, `pieces.rs:1047-1052`).
- Diagnostics: `pieces per frame: made ...` (includes "waits for upload memory X (Y gave up after 1 s)"), `pieces, the large buffers as reserved buffers ... the live pieces lie on X MB in steps of 64 KiB, ... of 4 MiB`, `pieces per frame, lookups ...`, `... shader writes declared ...`, `... the layer's reads ...`, `... the title's premises ...`, `pieces, buffer objects made over bytes of a live piece ...` (`pieces.rs:1364-1515`).

## Performance
- **VRAM**: pieces only cost the 4 MiB chunks they touch (a Series S drive: 611 MB of pieces in 1,024 MB of large buffers, `pieces.rs:42-44`). Duplicate pieces for objects over the same bytes cost extra VRAM (counted as "over bytes").
- **Stalls**: `wait_for_room` can block a streaming thread up to 1 s when 256 MiB of uploads are waiting (`pieces.rs:805-821`), e.g. if submissions slow down at 15-25 fps while driving fast. Creating a new 256 MiB buffer (`new_buffer`) and reserving its chunks (`sparse.span`) happen **while holding `STATE`** (`pieces.rs:668-725`, `pieces.rs:478-490`), which `take()` on the submission thread also needs.
- **CPU**: the PC bytes are copied into write-combined upload memory on the making thread (`pieces.rs:782`).
- Tile mapping operations run on the graphics queue and the copy queue waits for them (`pieces.rs:133-135`, `copies_waited`).

## Risks, bugs and oddities
1. **Driver calls under the state lock** (medium): `new_buffer` and `sparse.span` inside `make`'s locked block can stall submissions.
2. **One-second wait cap** (medium): after 1 s it gives up waiting and adds bytes anyway (`pieces.rs:813-816`); counts as `WAIT_TIMEOUTS`.
3. **Duplicate pieces** (low-medium, by design `pieces.rs:85-90`): VRAM duplicated for objects over the same bytes.
4. **Freed memory read by late lists** (by design, `pieces.rs:73-77`): a list recorded before a release and sent after reads whatever the space holds by then.
5. A vertex+index buffer that also has the constant bit has a view record at +0x38, which root-view loads take as an address (counted `VERTEX_CONSTANT`, warn once, `pieces.rs:1319-1329`).

## How it could be improved
1. **Make new large buffers and map chunks outside `STATE`** (same make-then-install pattern already used for upload memory). **[stutter]** Impact: medium. Effort: medium.
2. **Share one piece for identical (system range, length) when neither is GPU-written**. **[low-end]** Impact: low-medium VRAM. Effort: medium.
3. **Smaller `CHUNK` on 8 GB cards** if the report's "lie on X MB in steps of 1 MiB" is much below 4 MiB steps (`pieces.rs:1405-1422` computes exactly this). **[low-end]** Impact: low-medium VRAM. Effort: small (one constant, more tile mappings).
4. **Make `MOST` adaptive** (lower on slow frames, or spread uploads across submissions) to avoid 1 s stalls. **[stutter] [pop-in]** Impact: medium. Effort: small.

## Related
- [[larp-gpu - pager (streamed memory allocator)]]
- [[larp-gpu - sparse]]
- [[larp-gpu - shadow]]
- [[larp-gpu - streamed]]
- [[larp-gpu - memory (title memory by address for ray-tracing shaders)]]
