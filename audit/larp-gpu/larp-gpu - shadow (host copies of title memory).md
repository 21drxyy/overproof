---
crate: larp-gpu
files:
  - crates/larp-gpu/src/shadow.rs (7530 lines)
  - crates/larp-gpu/src/shadow/cold_skip.rs (391 lines)
  - crates/larp-gpu/src/shadow/first_upload_tests.rs (239 lines)
  - crates/larp-gpu/src/shadow/objdirect.rs (271 lines)
lines: 8431
tags: [audit, audit/larp-gpu, topic/memory-mirroring, topic/gpu-memory, topic/performance, topic/stutter]
aliases: [shadow, host copies, mirror, mirroring, title memory copies, refresh, write watch, copy back, shader writes, snapshots, card copies, windows outside buffers, loose windows, larp-wide threads, cold skip, LARP_COLD_SKIP, LARP_OBJECT_DIRECT, objdirect, buffer objects, taken buffers, fed heap, CARD_LEAST, CARD_MOST, WINDOW_MAPPED_MOST]
---
# Host copies of the game's memory ("shadows")

**In one paragraph:** On the Xbox the CPU and GPU share one memory, so the game simply writes vertex data, constants and command data into memory and the GPU reads it there. On your PC the GPU cannot read the game's (emulated) memory directly. `shadow.rs` keeps a **host copy** ("shadow") of every piece of game memory the GPU uses: when a draw or dispatch needs a range, the copy is brought up to date just before the work is submitted, copying only the 64 KiB (or 4 KiB) pages the game wrote since last time. When the GPU's shaders write into a copy, the changed bytes are found afterwards and merged back into the game's memory, byte by byte, so the game's CPU sees them like on the console. This is the single biggest piece of per-frame CPU bookkeeping in the layer, and where copies live (system RAM vs video memory) strongly affects GPU speed.

## At a glance
| | |
|---|---|
| Job | Make, find, refresh, copy back and let go of host copies of game memory |
| Runs on | Every recording thread (lookups at each bind), the submitting thread (refresh, snapshots, compare), the "relay" copy-back thread, and 2-6 worker threads named `larp-wide-N` |
| Hot path? | **Yes, extremely.** Lookups happen at nearly every draw/dispatch bind; refreshes, snapshots and compares at every submission |
| Depends on | `crate::watch` (write watching, guards, journal), `crate::host`, `crate::regions`, `crate::bufobj`, `crate::wcheap`, `crate::heapfeed`, `crate::pieces`, `crate::finals`, `crate::staging`, `crate::ownedslab`, `crate::poolheap`, `crate::cardmem`, `crate::copyback`, `crate::descriptor` |
| Used by | `draw.rs` (binding), `list.rs`/`host.rs` (submission, relay), [[larp-gpu - rt (host ray tracing)]] (vertex/index/instance buffers and build scratch), descriptors |

## Words used in this note
- **Title memory**: the game's own memory. **Copy / shadow**: the PC-side buffer the GPU actually reads.
- **Refresh**: bring a range of a copy up to date from title memory.
- **Write watch / guards / journal**: ways `crate::watch` learns which 64 KiB pages the game wrote: Windows' `GetWriteWatch`, read-only page guards that fault on first write, and a journal of those findings.
- **Declared range**: a range a command list said its shaders will write (an unordered-access view).
- **Flight**: one submission on its way through the GPU.
- **Card memory**: video memory on your RTX 2070. **PC memory**: system RAM, which the GPU reads across PCIe (slow).

## How it works

### 1. Kinds of copy (where the bytes live)
Each `Shadow` (`crates/larp-gpu/src/shadow.rs:74-173`) is one of these. The diagnostics name (`placement`, `shadow.rs:4050-4068`) is in brackets.
- **Mirrored title buffer in PC memory** [`pcb`]: a CPU-mapped buffer in system RAM (`mirrored`, `shadow.rs:5666`). The CPU fills it, the GPU reads it over PCIe.
- **Card copy** [`card`]: for buffers of 1 MiB or more (`CARD_LEAST`, `shadow.rs:274`) while total card copies stay under 1 GiB (`CARD_MOST`, `shadow.rs:277`) and the VRAM budget allows (`crate::cardmem::may_place`, `card_for`, `shadow.rs:325-350`). Shaders read a copy in video memory; the CPU fills a staging side in RAM and only changed ranges are copied up before each submission (`card_dirty`, `shadow.rs:535`). Shader writes are found by a compute pass on the card that hashes 64 KiB pieces (`card_hash_bytes`, `shadow.rs:317`). The comment records why: "the BVH skinning list went from 50.5 to 4.5 ms on the card" (`shadow.rs:238-240`).
- **Window outside buffers** [`pcw` or `mapped`]: game memory used by the GPU that belongs to no registered buffer gets a 4 MiB aligned "window" copy (`WINDOW`, `shadow.rs:5778`; `loose`, `shadow.rs:5921`). It goes into CPU-visible video memory (`mapped`, up to 4 GiB, `WINDOW_MAPPED_MOST`, `shadow.rs:374`) **only if the GPU upload heap exists**, which needs Resizable BAR (`card_mapped_supported`, `crates/larp-gpu/src/host.rs:17205`). Otherwise it is a placed buffer in RAM with two spare 64 KiB lines for 12-byte-stride views (`heap_window_buffer`, `shadow.rs:6037`; `GRID12_SLACK`, `shadow.rs:6027`).
- **Owned** [`owned`]: memory the GPU owns (render targets, GPU-written buffers, `crate::regions::owned`): a card-only buffer, never refreshed or copied back (`owned_copy`, `shadow.rs:2473`). The game's BVH build scratch must be this kind ([[larp-gpu - rt (host ray tracing)]] `title_scratch`).
- **Taken** [`owned`, `taken`]: write-combined heap buffers the GPU owns from creation; CPU writes (initial data, lock closes) go up as whole uploads (`taken_written`, `shadow.rs:4438`).
- **Uploaded buffer object** [`uploaded`]: a CPU-written, GPU-read object (`crate::bufobj`); uploaded at first use and at each write-lock close (`uploaded_copy`, `shadow.rs:2690`; `object_written`, `shadow.rs:4415`). With `LARP_OBJECT_DIRECT=1` written straight into mapped video memory instead (`objdirect.rs`).
- **Fed heap** [`fed`]: the game's big graphics heap, fed into card memory by `crate::heapfeed` (`fed_copy`, `shadow.rs:2550`); shader writes stay in it.
- **Pieces** [`pieces`]: streamed geometry buffers (`Shadow::pieces`, `shadow.rs:2443`).

### 2. Finding a copy (every bind)
`find`/`try_found`/`try_find_with_span` (`shadow.rs:4848-4963`) answer "which copy holds `[address, address+len)`?":
1. Streamed-geometry addresses go to `crate::pieces` (`shadow.rs:4938-4940`).
2. A per-thread cache of up to 16 answers (`KEPT`, `shadow.rs:4168`) is tried with no lock, valid until the table changes (`OPENED` counter, `shadow.rs:4108`).
3. Otherwise the `BUFFERS` table (`RwLock<BTreeMap>`, `shadow.rs:4090`) is searched for the innermost registered buffer (looking at most 64 entries back, `holding_entry`, `shadow.rs:5072-5087`).
4. If the buffer has no copy yet, `lookup` (`shadow.rs:5383`) decides a `Plan` under the read lock, **makes the GPU buffer with no lock held**, then re-takes the write lock and stores it if nothing changed meanwhile (else retries or uses a copy another thread stored). First uploads of taken buffers/buffer objects are queued in the same locked section (`first_sends`, `shadow.rs:4614`).
5. Addresses in no buffer get a window (`missed` → `loose`, `shadow.rs:5736`, `5921`), except anything in the first 64 KiB, which gets nothing (`NULL_PAGE`, `shadow.rs:4984`); root views there are bound to a zero buffer (`zeros`, `shadow.rs:4998`).
6. `view_extent` (`shadow.rs:5124`) fixes buffer views the game pads to 16 bytes past the buffer's end so they still find their buffer instead of creating a window.

### 3. Refreshing (before every submission)
1. During recording, `refresh`/`refresh_exact` (`shadow.rs:2272`, `2355`) just note the range on the list (`defer_refresh`, `defer_exact`). Owned-type copies are only held (`owned_use`, `shadow.rs:2318`).
2. At submission, `update` (`shadow.rs:3314`) runs for each noted range. Ranges shaders of an in-flight submission are writing are skipped and only the gaps are refreshed (`shadow.rs:3356-3378`). "Final" ranges (streamed chunks) are copied once per generation (`update_final`, `shadow.rs:3389`).
3. `update_free` (`shadow.rs:3531`) first checks a cache of spans known clean (`clean_spans`, cleared whole at 8192 entries, `shadow.rs:3534-3556`, `3579-3581`). Then it asks the watcher which pages changed: guarded views go straight to guards (`shadow.rs:3565-3593`), otherwise the write watch (`shadow.rs:3595-3633`), then guards (`shadow.rs:3636-3662`). If none works, the memory is marked "not watched" and **every refresh copies the whole range** (`shadow.rs:3663-3676`).
4. `copy_stale` / `plan_stale_spans` (`shadow.rs:3684`, `1006`) turn "page X written at asking N" into copy runs: whole 64 KiB pages, or only the dirty 4 KiB sub-pages when known (`LARP_DIRTY_4K`, read in `crate::watch`), and with **cold skip** whole 2 MiB chunks with no new write are passed over in O(1) (`cold_skip.rs`).
5. `copy` (`shadow.rs:3735`) never copies over ranges of taken buffers (issue #266), and for card copies marks the bytes dirty so they go up to video memory (`card_changed`, `shadow.rs:3850`).
6. `take_exact` (`shadow.rs:3783`) copies root-view ranges whole, by the engine's size.

### 4. Shader writes going back to the game
1. `gpu_writes` (`shadow.rs:2739`) declares that a list's shaders write a range. Owned/fed/uploaded copies need nothing (uploaded objects leave their class, `shadow.rs:2753-2757`).
2. At submission, `writing` (`shadow.rs:2813`) counts the range for this flight (`Flights`, `shadow.rs:700-732`), and for PC-memory copies notes the parts that need a **snapshot** (the bytes before the GPU runs). Card copies need no snapshot (`shadow.rs:2847-2851`). `closing` (`shadow.rs:2790`) is the same for ranges written by the layer's own card copies, with no snapshot.
3. `take_snapshots` (`shadow.rs:1533`) copies all noted snapshot parts at once, split into ~1 MiB jobs across the worker threads (`copy_groups`, `wide_for_each`). Snapshot buffers come from a reuse pool (`pooled`/`give_back`, `shadow.rs:875-926`; at most 8 buffers and 64 MiB, `SNAPSHOT_POOL_KEPT`, `shadow.rs:893`).
4. After the GPU ran, `find_all`/`find_pieces` (`shadow.rs:1641`, `1673`) compare copy vs snapshot in 64 KiB pieces on several threads.
5. `copy_back_with` (`shadow.rs:2929`) reads title memory only between the first and last changed byte of each differing piece (`back_piece`, `shadow.rs:1801`), and `merge_piece` + `store_runs` (`shadow.rs:754`, `783`) store **only the bytes the GPU changed**, so concurrent game writes to neighbouring bytes are not undone (a past bug broke a fence list, `shadow.rs:2919-2923`).
6. The **relay** thread does the same for flights still landing (`relay_merge`, `shadow.rs:3020`; card copies: `card_merge`, `card_merge_relay`, `shadow.rs:3925`, `3979`), never writing into the copy because a later flight may be writing it.
7. `merge_under_writes` (`shadow.rs:3190`) handles the game writing pages that the GPU is also writing: only the game's changed bytes are put into the copy and snapshot. If it cannot tell, the caller must "settle" (wait for flights) — counted in `MERGE_SETTLES` (`shadow.rs:236`).
8. `copy_back_done` (`shadow.rs:3081`) releases ranges once the last flight that declared them is done and returns the snapshot to the pool.
9. Anything that could lose shader writes is counted and warned (first 8 of each) via `race` (`shadow.rs:421-431`).

### 5. Uploads of taken buffers and buffer objects
`owned_upload` (`shadow.rs:4631`) cuts a piece of upload memory (`crate::staging`), reads title memory into it and queues an `OwnedSend` (`shadow.rs:4538`); `owned_sends` (`shadow.rs:4765`) hands the queue to the next submission. `trim_uploads` (`shadow.rs:4566`) releases idle upload arenas. With `LARP_OBJECT_DIRECT=1` (`objdirect.rs`), a close may write the bytes straight into write-combined mapped video memory when no queued upload or in-flight submission could see a half-written copy (`Direct::reserve`, `objdirect.rs:63-71`).

### 6. Letting go and moving copies
- `let_go_idle` (`shadow.rs:2050`) runs before each submission: window copies nobody holds (no list, no descriptor) and not used for a RAM-dependent time (10 s normally, 5 s under 4 GiB free, 2 s under 2 GiB, `crates/larp-gpu/src/host.rs:880-892`) **and** 4 frames (`IDLE_FRAMES`) are released. It pre-filters under the read lock so recording threads are not blocked (`shadow.rs:2106-2112`).
- `place_move` (`shadow.rs:6161`) promotes a busy PC-memory copy to a card copy or a mapped window (used by `crate::cardmem::placeline`).
- `near` (`shadow.rs:6211`) names the copy nearest a faulting GPU address for device-removed reports.

### 7. Worker threads
`workers()` (`shadow.rs:1427-1457`) starts `(effective_frame_threads / 4)` clamped to 2-6 threads named `larp-wide-N`. On your 12-thread 5600G that is 3 threads (12/4), unless the frame-thread count is bound lower elsewhere (`crates/larp-gpu/src/host.rs:1886-1893`). The caller also works on its own batch and steals from others (`wide_for_each`, `shadow.rs:1462-1510`); panics in jobs are caught and re-raised on the caller.

## File by file
**`crates/larp-gpu/src/shadow.rs`** (7530 lines): everything above. Tests inside: RAM-floor rules for making mirrors (`shadow.rs:5639-5659`); idle-sweep locking (`idle_sweep_tests`, `6241-6344`); the lock-free card-dirty protocol including an 8-thread stress test and an ignored benchmark (`card_dirty_tests`, `6346-6652`); window clipping around taken buffers, racing window creation, nested-buffer lookup, `outside_ranges`, 12-byte alias lines (`taken_memory_tests`, `6654-6953`); snapshot pool caps (`6955-6981`); worker pool, 4 KiB sub-page planning, cold skip (`wide_pool_tests`, `6983-7279`); worker panics and stress (`wide_chunk_tests`, `7281-7530`).

**`crates/larp-gpu/src/shadow/cold_skip.rs`** (391 lines): `LARP_COLD_SKIP`. The journal keeps, per 2 MiB chunk (32 pages, `CHUNK_PAGES`, `cold_skip.rs:19`), a counter bumped at every write note (`Written::note`, `cold_skip.rs:80-86`); each copy remembers the counter value when a full walk of the chunk found it fresh (`Chunks::walked`, `cold_skip.rs:164-174`), so an unchanged chunk is skipped (`Chunks::unchanged`, `cold_skip.rs:157-160`). Tests include a 20,000-step randomized check that results are identical with and without skipping (`cold_skip.rs:327-368`).

**`crates/larp-gpu/src/shadow/first_upload_tests.rs`** (239 lines): test-only (issue #1441). Hooks `make` (`first_upload_tests.rs:27-36`) to simulate staging-memory refusal and checks that a refused first upload publishes no copy, keeps the pending bytes, honours a competing thread's copy, and that refused close arenas fall back to dedicated uploads in order. Both main tests are `#[ignore]`: they need an isolated process and a D3D12 device.

**`crates/larp-gpu/src/shadow/objdirect.rs`** (271 lines): `LARP_OBJECT_DIRECT=1` (opt-in). Per-copy marks (`Direct`, `objdirect.rs:40-72`) decide when an in-place write is as safe as a queued upload; `begin`/`Write::finish` (`objdirect.rs:109-146`) do it under the right locks and drain write-combined stores before the next submission's cut. Diagnostics `check` re-checks guard conditions without ever reading the card back over PCIe. Tests check the marks logic.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `Shadow` | `shadow.rs:74` | One host copy |
| `Card` | `shadow.rs:193` | The two sides of a card copy |
| `card_for`, `CARD_LEAST`, `CARD_MOST` | `shadow.rs:325`, `274`, `277` | Whether a buffer's copy goes to video memory |
| `window_mapped_for`, `WINDOW_MAPPED_MOST` | `shadow.rs:435`, `374` | Whether a window goes to CPU-mapped video memory |
| `card_dirty`, `take_card_dirty`, `mark_card_dirty` | `shadow.rs:535`, `471`, `507` | Which card copies need uploads this submission (lock-free when idle) |
| `Pending`, `Flights` | `shadow.rs:657`, `700` | Ranges shaders may be writing, per flight |
| `merge_piece`, `store_runs`, `take_stored` | `shadow.rs:754`, `783`, `810` | Put only GPU-changed bytes into game memory |
| `pooled`, `give_back` | `shadow.rs:875`, `899` | Snapshot buffer reuse |
| `plan_stale_spans`, `plan_stale_piece_spans` | `shadow.rs:1006`, `1122` | Which pages to copy |
| `wide_for_each`, `workers` | `shadow.rs:1462`, `1427` | The `larp-wide` thread pool |
| `take_snapshots`, `find_all` | `shadow.rs:1533`, `1641` | Multithreaded snapshot and compare |
| `let_go_idle` | `shadow.rs:2050` | Free idle window copies |
| `refresh`, `gpu_writes`, `writing`, `copy_back_with`, `copy_back_done` | `shadow.rs:2272`, `2739`, `2813`, `2929`, `3081` | The life of a range |
| `update`, `update_free`, `copy_stale`, `copy` | `shadow.rs:3314`, `3531`, `3684`, `3735` | Refresh at submission |
| `merge_under_writes`, `stale_why` | `shadow.rs:3190`, `3143` | Game writes under GPU writes |
| `register`, `unregister`, `insert` | `shadow.rs:4260`, `4822`, `4280` | The table of game buffers |
| `owned_upload`, `owned_sends` | `shadow.rs:4631`, `4765` | Queued uploads for taken buffers/buffer objects |
| `find`, `try_find_with_span`, `lookup` | `shadow.rs:4848`, `4871`, `5383` | Find or make a copy |
| `mirrored`, `window_mirror`, `heap_window_buffer`, `owned_copy`, `uploaded_copy`, `fed_copy` | `shadow.rs:5666`, `6126`, `6037`, `2473`, `2690`, `2550` | Make each kind |
| `loose`, `loose_window`, `WINDOW` | `shadow.rs:5921`, `5858`, `5778` | Windows outside buffers |
| `place_move` | `shadow.rs:6161` | Promote a copy to video memory |
| `cold_skip::Written`, `Chunks` | `cold_skip.rs:42`, `121` | Chunk marks for skipping |
| `objdirect::Direct`, `begin` | `objdirect.rs:40`, `109` | In-place buffer-object writes |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `LARP_COLD_SKIP` | on | `0`/`false`/`off`/`no`: walk every page each refresh. `alt`: switch on/off every 20 s (for A/B timing) and log each switch | `cold_skip.rs:22-32`; `shadow.rs:933-955` |
| `LARP_OBJECT_DIRECT` | off | `1`: buffer objects' copies in CPU-mapped video memory, written in place (needs the GPU upload heap, i.e. Resizable BAR) | read in `crate::bufobj::direct_wanted`; used `shadow.rs:2696`, `objdirect.rs` |
| `LARP_HEAP_DIRECT` | off | Fed heap in CPU-mapped video memory | read in `crate::heapfeed`; used `shadow.rs:2557` |
| `LARP_DIRTY_4K` | (see `crate::watch`) | Copy only dirty 4 KiB sub-pages | named `shadow.rs:3682`; read in `crate::watch` |
| `CARD_LEAST` | 1 MiB | Smallest buffer whose copy goes to video memory | `shadow.rs:274` |
| `CARD_MOST` | 1024 MiB | Most video memory for card copies (their compare data not counted) | `shadow.rs:277` |
| `WINDOW_MAPPED_MOST` | 4096 MiB | Most windows in CPU-mapped video memory | `shadow.rs:374` |
| `WINDOW` | 4 MiB | Window size/grid outside buffers | `shadow.rs:5778` |
| `PIECE` | 64 KiB | Unit for finding shader writes | `shadow.rs:1262` |
| `WIDE_JOB` | 1 MiB | Work size per worker job | `shadow.rs:1525` |
| worker threads | `frame threads / 4`, 2 to 6 | `larp-wide-N` threads | `shadow.rs:1435` |
| `SNAPSHOT_POOL_KEPT` | 64 MiB, 8 buffers | Snapshot reuse pool cap | `shadow.rs:893`, `907` |
| `KEPT` | 16 | Cached lookups per thread | `shadow.rs:4168` |
| `NULL_PAGE` | 64 KiB | No copies below this address | `shadow.rs:4984` |
| `IDLE_FRAMES` | 4 | Frames a window must be idle (plus 2-10 s by free RAM) | `shadow.rs:2051` |
| clean-span cache | 8192 entries | Cleared whole when full | `shadow.rs:3579` |
| `CHUNK_PAGES` | 32 (2 MiB) | Cold-skip chunk | `cold_skip.rs:19` |
| `GRID12_SLACK` | 128 KiB | Spare heap lines for 12-byte views | `shadow.rs:6027` |

## Log messages
| Message | Meaning |
|---|---|
| `shader-written bytes at risk: ...` | Something could lose or spoil GPU-written data (kind 0-7, `RACE`, `shadow.rs:395-431`); first 8 of each. Visual glitches possible. |
| `refreshes pass over chunks with no write since from now (LARP_COLD_SKIP=alt): ON/off` | A/B mode switching (`shadow.rs:943`). |
| `refreshes with LARP_COLD_SKIP per frame: ... pages ... passed over` | Diagnostics: how much cold skip saves (`shadow.rs:969`). |
| `what the card changed, stored into title memory per frame` | Diagnostics (`shadow.rs:1763`). |
| `shader writes looked for on the CPU per frame: X MB compared ...` | Diagnostics: CPU compare cost; large numbers mean copies are in PC memory (`shadow.rs:1778`). |
| `host copy: a buffer's is in the card's memory` / `a large buffer's made` | A copy made (debug) (`shadow.rs:5698`, `5715`). |
| `host copy: no heap for a loose window, a committed buffer as before` (and variants) | Fallback (`shadow.rs:6059-6107`). |
| `fed graphics heap: a buffer of N MB placed at ...` | Alias buffer for typed views (`shadow.rs:2646`). |
| `taken buffer: its bytes could not go up to its copy, no upload buffer` | Upload memory exhausted; GPU sees stale data (`shadow.rs:4672`). |
| `buffer objects: released idle upload arenas` | (`shadow.rs:4572`). |
| `host copy: of title memory asked for in the first 64 KiB ...` (diagnostics) | Null-page asks (`shadow.rs:5036`). |
| `buffer objects written in place at their closes (LARP_OBJECT_DIRECT=1) per frame` | `objdirect.rs:228`. |
| `the fed heap's copy found by address per frame` / `buffer views whose description pads their buffer` | Diagnostics (`shadow.rs:4189`, `5259`). |

## Performance
This is where much of the layer's CPU time per frame goes, and where data placement decides how fast the GPU reads:
- **Your RTX 2070 probably has no GPU upload heap** (no Resizable BAR on Turing; `card_mapped_supported` at `crates/larp-gpu/src/host.rs:17205-17217`), so **windows outside buffers stay in system RAM** and the GPU reads them across PCIe. The comment at `shadow.rs:356-361` measured that this cost the ray-tracing walks 71 ms a frame against 12 ms with the data in video memory (on another PC). `LARP_OBJECT_DIRECT`/`LARP_HEAP_DIRECT` also cannot help without the upload heap. **(unsure)** whether your BIOS/driver exposes it; the start of `launcher.log` should say which buffers were made.
- **Card copies depend on free VRAM.** Big buffers only go to video memory while `crate::cardmem::may_place` allows it (`shadow.rs:336-339`). With video memory ~96% full, they may "spill" (`shadow.place.spilled()`, `shadow.rs:5726-5728`) and stay in RAM: then the GPU reads them over PCIe *and* the CPU has to snapshot and compare them every submission (the comment at `shadow.rs:1268-1273` measured 51 ms of snapshots plus 35 ms of compares per frame on one thread before card copies and multithreading). Freeing VRAM elsewhere (lower texture settings, no frame generation) may therefore also cut CPU time here.
- **Threads**: about 3 `larp-wide` workers plus the submitting thread and the relay share the snapshot/compare work. On a 6-core/12-thread CPU these compete with the game's own threads.
- **Locks**: `BUFFERS` read lock on every lookup miss of the per-thread cache; write lock only when tables change. Making a copy never holds the table lock (`shadow.rs:5368-5381`). `store_runs` holds the guards' lock for all runs of a store, which a game write to any guarded block waits for (`shadow.rs:776-781`) — a possible source of small stalls.
- **Memory**: windows are 4 MiB however little is used (a run had 803 windows holding 3.3 GB, `shadow.rs:5769-5772`); with 64 GB RAM this is fine for you. Snapshots reuse up to 64 MiB.
- **Cold skip** saves walking unchanged 2 MiB chunks of big copies every submission (on by default).

## Risks, bugs and oddities
1. Shader writes outside declared ranges are not copied back until a later declared range covers their piece (`shadow.rs:263-266`). Documented assumption. Confidence high.
2. The clean-span cache is cleared entirely when it reaches 8192 entries (`shadow.rs:3579-3581`, `3620-3623`, `3649-3652`), so every span then has to be re-asked at once: a possible periodic CPU spike. Confidence medium.
3. Buffers spilled to RAM when VRAM is short lose the card-side compare and fall back to CPU snapshots; the snapshot pool refuses buffers over 64 MiB (`shadow.rs:900`), so a big spilled copy allocates a fresh snapshot buffer each submission (the comment at `shadow.rs:2810-2812` warns fresh snapshots cost ~2.3 million page faults per world frame). Confidence medium that this happens on an 8 GB card.
4. Lookup looks at most 64 (or 256) entries back (`shadow.rs:5049`, `5079`, `4277`, `4299`); deeper nesting would miss the holder and create a window. Confidence low.
5. A view in the first 64 KiB line of a non-heap copy off its element grid is left null (`shadow.rs:2616-2622`): something may not draw. Confidence low.
6. `first_upload_tests` are ignored by default, so the staging-refusal paths (#1441) are not exercised in normal test runs. Confidence high.
7. `LARP_COLD_SKIP=alt` toggles every 20 seconds using wall-clock time (`shadow.rs:939-941`), meant only for testing. Confidence high.

## How it could be improved
1. **Show placement in release logs.** One line every few seconds: MB of copies in RAM vs video memory, spilled count, windows in RAM, CPU ms spent in refresh/snapshot/compare. This tells you whether VRAM pressure is costing CPU and GPU time. **[low-end] [maintainability]** impact high, effort small.
2. **Without Resizable BAR, put hot windows on the card with a staging side** like big buffers (`Card`), instead of leaving them in RAM where every GPU read crosses PCIe (`window_mirror`, `shadow.rs:6126-6140`). `place_move` already supports promotion; extend it to windows when `card_mapped_supported()` is false. **[low-end]** impact potentially high for RT shaders that read through windows, effort medium.
3. **Reserve VRAM for card copies before textures fill it.** Card copies of hot buffers save both CPU and GPU time; a fixed reservation (e.g. 300-500 MB on 8 GB cards) taken from the texture budget may be a better trade than spilling. **[low-end] [stutter]** impact medium-high, effort medium (touches `crate::cardmem`).
4. **Keep one large snapshot buffer** for the biggest spilled copy instead of refusing >64 MiB in the pool (`give_back`, `shadow.rs:899-926`); you have 64 GB of RAM. **[stutter]** impact medium when spilling, effort small.
5. **Replace the clear-all of `clean_spans` with LRU eviction** (`shadow.rs:3579`). **[stutter]** impact low-medium, effort small.
6. **Size the worker pool to physical cores** and lower its priority relative to the game's render thread on CPUs without E-cores; let the user override it. **[low-end]** impact low-medium, effort small.
7. **GPU-side dirty mask for shader writes** (the code's own "shortcut" note, `shadow.rs:2735-2737`) would remove CPU snapshots and compares for PC-memory copies entirely. **[low-end]** impact medium-high, effort large.
8. **Smaller windows for sized asks**: 4 MiB windows copy up to 4 MiB for an unsized root view (`shadow.rs:5763-5777`); learn each window's used span and copy only that. **[low-end]** impact medium, effort medium.

## Related
- [[larp-gpu - rt (host ray tracing)]]
- [[larp-gpu - bvh and sparse (builder hooks and reserved buffers)]]
- [[larp-gpu - host (submission, flights and the relay)]]
- [[larp-gpu - watch (title memory write tracking)]]
- [[larp-gpu - bufobj]]
- [[larp-gpu - heapfeed (fed graphics heap)]]
- [[larp-gpu - card memory budget (cardmem, hostmem, placeline)]]
- [[larp-gpu - draw (bind)]]
