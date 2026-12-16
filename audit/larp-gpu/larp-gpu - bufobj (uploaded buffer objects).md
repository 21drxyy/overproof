---
crate: larp-gpu
files:
  - crates/larp-gpu/src/bufobj.rs (1104 lines)
  - crates/larp-gpu/src/bufobj/rings.rs (300 lines)
  - crates/larp-gpu/src/bufobj/seen.rs (375 lines)
lines: 1779
tags: [audit, audit/larp-gpu, topic/buffers, topic/uploads, topic/memory, topic/diagnostics]
aliases: [buffer objects, uploaded objects, CPU-written GPU-read buffers, write-combined heap buffers, coherent heap buffers, gbuf_create_resource, tex_lock, tex_unlock, write lock close upload, object left the class, miss count, open-lock count, watched rings, LARP_OBJECT_DIRECT, GPU upload heap objects]
---
# Buffer objects the CPU writes and the GPU only reads ("uploaded" objects)

**In one paragraph:** Many of the game's buffers (per-frame constants, vertex data built on the CPU, ring buffers) are written by the CPU and only read by the GPU. Mirroring them the expensive general way (watching memory for writes, comparing after every submission) wastes CPU. This module puts such buffers into a **class**: if a buffer object lives entirely in the write-combined heap or a coherent heap, has no GPU-write binding and is not marked "the CPU reads this", it is registered here. Its card copy is made on first use and re-uploaded **whole** every time the game closes a write lock on it (`tex_unlock`). Nothing else is watched or compared. If the object turns out to be written by the GPU or read back by the CPU, it **leaves** the class and falls back to normal mirroring. The two submodules are diagnostics: `seen.rs` records every creation in those heaps to explain lookups that find nothing, and `rings.rs` studies two ring buffers whose lock stays open across the render frame.

## At a glance
| | |
|---|---|
| Job | Decide which buffer objects are CPU-written/GPU-read, keep a registry, count uploads, track lock opens/closes, move objects out of the class when the premise breaks |
| Runs on | Game threads creating/releasing buffers and locking/unlocking them ([[larp-gpu - wcheap]] hooks); recording threads looking objects up by address; submission threads (open-lock checks) |
| Hot path? | Medium: `holding`/`in_one`/`meets` on lookups (RwLock read, skipped entirely when no object exists, `bufobj.rs:299-301`); one whole-object upload per write-lock close |
| Depends on | [[larp-gpu - regions (title reservations and GPU-owned memory)]] (`in_wc_heap`, `in_coherent`), [[larp-gpu - descriptor]] (`stage::changed`), [[larp-gpu - writers]] (creation chains, diagnostics), [[larp-gpu - host (submission and presents)]] (`read_title`) |
| Used by | [[larp-gpu - wcheap]] (`decide`, `created`, `released`, lock hooks; `wcheap.rs:267-417`), [[larp-gpu - shadow]] (registration, uploads, `sent`, `first_use`), [[larp-gpu - memory (title memory by address for ray-tracing shaders)]] (`directory_declared`), [[larp-gpu - copyback (GPU-written data the CPU reads)]] (`Out::ReadbackObject`) |

## How it works

### 1. Who is in the class (`decide`)
`decide(bind, mem_flags, start, len)` (`bufobj.rs:325-339`), applied at `gbuf_create_resource`:
- bind 0x80, 0x104 or 0x108 (GPU-write bindings) → out (`Out::GpuWrite`).
- `(mem_flags >> 3) & 2` set (the readback mark, "the CPU reads this") → out (`Out::Readback`).
- Entirely in the write-combined heap → `Heap::WcHeap`; entirely in a coherent heap → `Heap::Coherent`; else out (`Out::Elsewhere`).
- Ring members made inside `wcheap::object_rings_making` are judged without their copy-destination bit (`bufobj.rs:8-9`).
- Creations on **borrowed memory** (the caller set the memory field) are candidates too if no API resource was made for them and no registered object already holds a byte of them (`bufobj.rs:12-17`, `created_borrowed`, `bufobj.rs:398-412`).

### 2. The registry
- `OBJECTS: RwLock<BTreeMap<start, Arc<Object>>>`, non-overlapping (`bufobj.rs:285`), and `ANY` so hot paths skip everything until the first object exists (`bufobj.rs:287-301`).
- `Object` (`bufobj.rs:151-181`): range, bind, mem_flags, heap, `left` (0 or the `Leave` reason), `open` (write locks open now), `events` (generation counter), whether registered by the API or at return, whether borrowed, whether used; diagnostics add the creation call chain and a hash.
- `created` (`bufobj.rs:350-372`) replaces any older object over the same bytes (release not seen: counted as `STALE`, expected 0) and returns those so the caller can drop their entries. `allocated_over` (`bufobj.rs:377-386`) does the same for a non-class creation over registered bytes.
- Releases: `released` for owned memory (`gbuf_release_parts`, `bufobj.rs:423-435`), `released_borrowed` for borrowed memory (`gbuf_release`, `bufobj.rs:440-452`).
- Lookups: `at`, `holding`, `in_one`, `meets` (`bufobj.rs:390-474`).

### 3. Uploads and locks
- First use (a bind, view or copy finds it by address): [[larp-gpu - shadow]] makes the card copy (in the card's memory, shaped like GPU-owned memory) and uploads title memory's bytes before the next submission (`bufobj.rs:20-25`); counted via `sent(.., Sent::First, ..)` (`bufobj.rs:579-590`).
- A write lock opens (`tex_lock` returned true, mode not read): `lock_opened` increments the object's `open`, a global `OPENED` counter, and the event generation (`bufobj.rs:516-521`).
- A write lock closes (`tex_unlock` at entry): `lock_closing` (`bufobj.rs:536-543`); the whole object goes up again (`Sent::Close`), or, if it has no copy yet, nothing is sent (`Closed::BeforeUse`, `bufobj.rs:555-566`).
- **Open-lock use**: a list that reads an object while a write lock on it is open is noted (`HostList::note_open_use`), and the object's bytes are uploaded at that list's submission (`sent_at_submission`, `bufobj.rs:607-610`). `opened()` (`bufobj.rs:530-532`) lets [[larp-gpu - draw]] ask a table's entry once per list and again only after any lock opened.
- Title memory stays the truth for the game and the layer's own readers (`bufobj.rs:28-29`).

### 4. Leaving the class (`Leave`)
Reasons (`bufobj.rs:127-138`): a **read lock** (CPU reads GPU output), **shader writes** declared on its copy, a **copy destination** (or bottom-of-pipe write), a **layer write** into its title memory. `leave` is one-way (first reason wins, `bufobj.rs:230-263`) and tells [[larp-gpu - descriptor]] staged views over it to be remade so they find the mirrored copy. `leave_over`, `layer_writes`, `destination` apply it to a range (`bufobj.rs:478-508`). Whatever the triggering operation wrote into the uploaded copy is lost (`bufobj.rs:42-44`).

### 5. Opt-in direct mode
`LARP_OBJECT_DIRECT=1` (`direct_wanted`, `bufobj.rs:72-80`, LarpCity #5707): the copy lives in CPU-mapped card memory (`D3D12_HEAP_TYPE_GPU_UPLOAD`) and is written in place at first use and at lock close where safe (implemented in `crate::shadow::objdirect`). Requires GPU upload heap support (Resizable BAR) (unsure for RTX 2070).

### 6. Diagnostics
- **Miss count** (`bufobj.rs:679-742`): asks inside the two heaps that find no object, by asker (`#[track_caller]` location) and kind (crossing an object's end, or unknown), named by the creation they fall in (`seen::missed`).
- **Open-lock count** (`bufobj.rs:744-786`): lists used under an open lock, and those **submitted** with it still open (expected 0).
- **The check** (`bufobj.rs:788-934`): blake3 hash of each object's title bytes at each event; once a frame up to 16 MiB of objects with no lock open are hashed again (`PER_FRAME`, `bufobj.rs:801`; `sweep`, `bufobj.rs:854-904`). A changed hash = the game wrote without a lock, so uploads missed it.
- `report` (`bufobj.rs:940-1104`).

## File by file
- **`bufobj.rs`** (1104 lines): the class rule, `Object`, registry, lock/upload/leave bookkeeping, counters (`bufobj.rs:631-677`), miss count, open-lock count, the hash check and the frame report. No tests here (the object first-upload tests are in `shadow/first_upload_tests.rs`, `shadow/first_upload_tests.rs:67`).
- **`bufobj/rings.rs`** (300 lines, diagnostics only, `bufobj.rs:65-66`): two rings (`147BE0328`, `14AB56208`) whose write lock stays open while the render side records and submits. At each open and each first use under the open lock it reads the game thread's state the way `gbuf_ring_lock_write` does: the flags byte of the game's TLS block (via `gs:[0x58]`, `rings.rs:95-101`), live and snapshot counters, and the ring's own counter at ring+0x20 (`rings.rs:58-92`). Counts by (ring, thread flags, live == snapshot) and logs the first 4 of each (`SAY`, `rings.rs:152`). Built to find out whether the renderer reads a ring member the game is still writing.
- **`bufobj/seen.rs`** (375 lines, diagnostics only, `bufobj.rs:62-63`): every creation in the two heaps with its verdict (`Verdict`, `seen.rs:24-33`), chain and flags, kept until release (`seen`, `seen.rs:118-136`; `gone`, `seen.rs:212-219`). `holding`/`meeting`/`pieces` find the innermost creation for an address, looking back at most 64 records (`BACK`, `seen.rs:140`). `missed` counts misses inside a creation, or by 64 KiB page and title call chain (capped at 4096 rows, `PAGE_ROWS`, `seen.rs:245`). `report` prints the top 12 (`ROWS`, `seen.rs:299`).

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `decide` | `bufobj.rs:325` | The class rule |
| `Object` / `Object::leave` | `bufobj.rs:151` / `230` | An object; one-way exit from the class |
| `created` / `created_borrowed` | `bufobj.rs:350` / `398` | Register an object |
| `released` / `released_borrowed` | `bufobj.rs:423` / `440` | Unregister |
| `holding` / `in_one` / `meets` | `bufobj.rs:463` / `472` / `390` | Lookups |
| `lock_opened` / `lock_closing` / `opened` | `bufobj.rs:516` / `536` / `530` | Write-lock tracking |
| `sent` / `sent_at_submission` | `bufobj.rs:579` / `607` | Upload counts |
| `check::sweep` | `bufobj.rs:854` | Diagnostics hash re-check |
| `rings::opened` / `rings::used` | `rings.rs:162` / `209` | Watched-ring study |
| `seen::seen` / `seen::missed` | `seen.rs:118` / `254` | Creation records and miss naming |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `LARP_OBJECT_DIRECT` | off | `1`/`on`/`true`: object copies in CPU-mapped card memory, written in place | `bufobj.rs:75` |
| `check::PER_FRAME` | 16 MiB | Bytes re-hashed per frame (diagnostics) | `bufobj.rs:801` |
| `seen::BACK` / `PAGE_ROWS` / `ROWS` | 64 / 4096 / 12 | Diagnostics limits | `seen.rs:140`, `245`, `299` |

## Log messages
- `buffer objects: another buffer was registered over an object of the class, whose copy is not its own (said once; counted)` (warn, every build, `bufobj.rs:311`): two entries answer for the same bytes; expected never.
- Diagnostics: `buffer objects: an object left the class (<reason>), mirrored from now on ...` (`bufobj.rs:257`), `... an ask in the two heaps found no registered object ...` (`bufobj.rs:737`), `... a list that uses an object was submitted while a write lock on it was open ...` (`bufobj.rs:781`), `... an object's title bytes changed with no event of the title's ...` (`bufobj.rs:929`), the report lines starting `buffer objects:` (`bufobj.rs:969-1103`), `buffer objects: a write lock on a watched ring opened ...` (`rings.rs:200`), `... a list uses a watched ring's member under its open write lock ...` (`rings.rs:255`), `buffer objects, creations seen in the two heaps ...` (`seen.rs:320`), `buffer objects, the misses named ...` (`seen.rs:362`, `371`).

## Performance
- Big CPU saving: no write-watch queries, snapshots or compares for these objects (`bufobj.rs:26-27`).
- Cost: the **whole** object is uploaded at every write-lock close (`bufobj.rs:25-27`) even if the game wrote a few bytes. Uploads go over PCIe; the Ryzen 5 5600G runs the GPU slot at PCIe 3.0, so bandwidth is half of PCIe 4.0.
- Lookups take an `RwLock` read on `OBJECTS` and clone an `Arc` (`bufobj.rs:463-469`).
- `leave_over` collects a `Vec` under the read lock (`bufobj.rs:482-483`); cheap and rare.
- Diagnostics builds hash up to 16 MiB/frame with blake3 plus hashes at events.

## Risks, bugs and oddities
1. **Writes without a lock are missed** (medium). The class trusts that the game writes these objects only under a write lock. A write with no lock never reaches the card copy. Only the diagnostics check (`bufobj.rs:906-933`) catches it.
2. **Data lost on leaving** (low-medium). What the triggering operation wrote into the uploaded copy is not carried into the mirrored copy (`bufobj.rs:42-44`).
3. **Lists submitted with a lock still open** read bytes uploaded at submission time, which may be half-written (counted as `SUBMITTED_OPEN`, expected 0, `bufobj.rs:763-786`).
4. `rings.rs` reads raw game memory at fixed offsets (`rings.rs:68-92`) found by reverse engineering; harmless in diagnostics but breaks on a game update.

## How it could be improved
1. **Upload only the changed part at lock close**: hash or compare 4-64 KiB pieces against what was last sent (or use the written range when the game passes one), send only changed pieces. **[stutter] [low-end]** Impact: medium (less PCIe 3.0 traffic). Effort: medium.
2. **Batch close uploads per submission** into one copy list instead of per close (if not already batched in [[larp-gpu - shadow]]; unsure). **[stutter]** Impact: low-medium. Effort: medium.
3. **Lock-free lookup** (seqlock or sharded map) for `holding`, like [[larp-gpu - regions (title reservations and GPU-owned memory)]]'s `OwnedIndex`. **[stutter]** Impact: low. Effort: medium.
4. **Make `LARP_OBJECT_DIRECT` self-disable with a clear log line** when GPU upload heaps are missing (likely on RTX 20-series). **[maintainability]** Impact: low. Effort: small.

## Related
- [[larp-gpu - wcheap]]
- [[larp-gpu - shadow]]
- [[larp-gpu - regions (title reservations and GPU-owned memory)]]
- [[larp-gpu - copyback (GPU-written data the CPU reads)]]
- [[larp-gpu - writers]]
