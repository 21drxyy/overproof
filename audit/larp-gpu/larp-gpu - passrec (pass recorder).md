---
crate: larp-gpu
files:
  - crates/larp-gpu/src/passrec.rs (2081 lines)
lines: 2081
tags: [audit, audit/larp-gpu, topic/diagnostics, topic/debugging, topic/flicker]
aliases: [pass recorder, LARP_RECORD, record shader, flash detector, flicker detector, F8 continuous recording, record-toggle, record ring, PRB1, packs.txt, index.txt, LARP_RECORD_FLASH, LARP_RECORD_RING_MB, LARP_RECORD_CROP, LARP_RECORD_DEPTH, LARP_RECORD_TOGGLE_GB]
---
# Pass recorder (diagnostics tool for flicker and wrong-picture bugs)

**In one paragraph:** When a specific shader draws something wrong (a flash of a black frame, a flickering puddle), the developers need to see exactly what that shader read and wrote. The pass recorder does that: you name one or more shader programs by hash in `LARP_RECORD`, and for each time they run it copies, **on the GPU**, the textures they read (before) and write (after), plus their constant buffers as the game had them at bind time, at submission time, and as the GPU actually read them. It has two modes: a **ring** in video memory that keeps the last 8 frames and is saved to disk only when a **flash detector** spots a sudden brightness jump in the presented picture (`LARP_RECORD_FLASH=1`), and a **continuous toggle** (F8) that streams every frame to disk. It is compiled only into the `diagnostics` development build (`lib.rs:72-73`), so it costs nothing in normal play.

## At a glance
| | |
|---|---|
| Job | Record inputs/outputs of chosen shader executions on the GPU and save them for offline inspection |
| Runs on | Recording threads (`before`/`after`/`clear`, per watched draw or dispatch), the submit thread (`submitted`), the present path (`presented`, flash detector, ring save), a dedicated writer thread named "pass recorder" |
| Hot path? | Only when `LARP_RECORD` is set, and only in diagnostics builds |
| Depends on | `crate::barriers` (`read_first`, `wait`, `record_textures`), `crate::resource` (host textures, twins), `crate::heapfeed::holding` (card copies of constants), `crate::host` (`read_title`, `started`, `finished`, `new_closed_list_for`, `execute`), `crate::queue::presented`, `crate::capture::folder`, `crate::hostmem` |
| Used by | `draw.rs:6829`, `:6840-6847`, `:7648`, `:10570`, `:10761`, `:11094` (before/after each execution), `list.rs:1892`, `:1941` (clears), `host.rs:14496` (`submitted`), `heapfeed.rs:2586` (`flip`), `queue.rs:1118` (`present_begins`), `queue.rs:1222` (`presented`), `host.rs:16534`, `:16553` (flash rows), `host.rs:16034` (report line), `larp-hle/src/modules/gameinput.rs:504-516` (F8 key) |

## How it works

### 1. Configuration (`passrec.rs:80-191`)
`read_config` (`passrec.rs:108-186`) runs once. `LARP_RECORD` is a comma list of 8- or 16-hex-digit program hash prefixes, each optionally suffixed `:c` for "constants only, no textures" (`passrec.rs:111-120`). Bad entries are skipped with a warning; an empty list turns the recorder off (`passrec.rs:121-124`). The full config is logged once (`passrec.rs:155-184`). `on()` (`passrec.rs:189`) is what other modules check. `watched` (`passrec.rs:195-209`) matches any stage of a pipeline against the prefixes.

### 2. Recording an execution (`before`, `passrec.rs:613-720`)
1. Called by draw/dispatch code just before the GPU command is recorded (`draw.rs:6840-6847`).
2. Each watched program is recorded **in full** for its first `LARP_RECORD_FIRST` (default 4) executions per frame; later ones are only counted (`passrec.rs:625-637`).
3. **Constants:** for every distinct constant buffer view the pipeline's tables name, `constants` (`passrec.rs:975-1002`) keeps up to 4096 bytes (`CONST_MAX`) of the game's memory as of now ("bind"), and `card_constants` (`passrec.rs:1004-1024`) copies the GPU's copy of the same bytes if it is in the fed heap ([[larp-gpu - heapfeed (fed graphics heap)]]), behind a `Wait::Dump` barrier. If any card copy was made, a `Wait::CopyAfter` barrier follows (`passrec.rs:672-675`).
4. **Textures** (unless `:c`): every texture view the tables name is an input; UAV textures, render targets and a written depth target are outputs; a depth target only tested is an input (`passrec.rs:676-705`). Inputs are copied now (`texture`, `passrec.rs:803-970`); outputs after the command (`after`, `passrec.rs:754-769`).
5. The execution is parked in `PENDING` by list id until that list is submitted (`passrec.rs:714-719`).
6. Game clears are recorded as lines too (`clear`, `passrec.rs:727-751`), so a clear between two watched executions is visible.

### 3. Copying a texture (`texture`, `passrec.rs:803-970`)
- Only subresource 0; multisampled textures and buffers are refused (`passrec.rs:837-839`).
- The texture's current state comes from the list's last use (`passrec.rs:840-842`); `barriers::read_first` moves it to copy-source and back around the copy so the game's layouts are not disturbed (`passrec.rs:943-964`).
- An input already copied this frame, or (in toggle mode) an asset texture the game never writes already copied this session, is recorded as "same as" instead of copied again (`passrec.rs:845-864`).
- Depth textures can be left out (`LARP_RECORD_DEPTH=0`, `passrec.rs:869-871`); an optional crop box `LARP_RECORD_CROP=x,y,w,h` (fractions) applies to textures of 64 texels or more per side, aligned to 4 for block-compressed formats (`crop_box`, `passrec.rs:781-797`).
- Per-frame caps: `LARP_RECORD_COPIES` (64) texture copies and `LARP_RECORD_CONSTANTS` (512) constant ranges (`passrec.rs:904-906`, `:978-980`).
- The copy uses the placed-footprint layout (`GetCopyableFootprints`, `passrec.rs:891`) so the bytes match the `PRB1` file format (24-byte header: `PRB1` plus box width, box height, footprint format, row pitch, rows, `passrec.rs:1265-1275`).

### 4. Where copies go (`alloc`, `passrec.rs:483-547`)
- **Ring mode (default):** one video-memory buffer of `LARP_RECORD_RING_MB` (default **2048 MiB**) created on first use (`passrec.rs:529-535`). Copies are appended, wrapping around; one copy may be at most half the ring (`passrec.rs:537-546`). Nothing is read back unless a save is triggered.
- **Toggle mode:** read-back (system memory) chunks of `LARP_RECORD_CHUNK_MB` (128) making a pool of `LARP_RECORD_POOL_MB` (1024) (`toggle_on`, `passrec.rs:1722-1734`). If the writer is more than `LARP_RECORD_BACKLOG_MB` (1536) behind, or no chunk is free, the whole frame's copies are dropped (`passrec.rs:501-521`, `drop_frame` at `passrec.rs:549-560`).
- Per-frame bookkeeping resets on frame change (`frame_turn`, `passrec.rs:444-454`); the current chunk is sealed at each frame (`seal`, `passrec.rs:456-460`).

### 5. At submission (`submitted`, `passrec.rs:1034-1107`)
Called per host list from `host.rs:14496`. Parked executions get their submission number, their position in it and the frame; the constants are read **again** ("submit" bytes) so bind-vs-submit differences show (`passrec.rs:1052-1062`). Toggle chunk entries get their final file name (`passrec.rs:1063-1086`). Executions move into the frame's record; the ring keeps `RING_FRAMES + 1` frames (`passrec.rs:1104-1106`). `flip` (`passrec.rs:1110-1119`) and `present_begins` (`passrec.rs:1125-1129`) add heap-flip and present markers.

### 6. Every present (`presented`, `passrec.rs:1154-1201`)
Records present ordinals, trims the ring, drops executions on lists never submitted after `GIVE_UP` = 120 frames (`passrec.rs:1170-1181`), handles F8 (`passrec.rs:1182-1188`), runs the flash detector, and in toggle mode closes finished frames and stops at the `LARP_RECORD_TOGGLE_GB` (40 GiB) session cap (`passrec.rs:1194-1200`).

### 7. The flash detector (`passrec.rs:1795-2024`)
- In the host's present list, `rows` (`passrec.rs:1833-1911`) copies 36 evenly spaced rows (`FLASH_ROWS`) of the presented picture into one of 4 read-back slots (`SLOTS`). Supported presented formats: RGBA8/BGRA8 (incl. sRGB), R10G10B10A2, RGBA16F (`bytes_per_texel`, `passrec.rs:1822-1828`); other formats switch it off with one warning.
- `rows_sent` (`passrec.rs:1915-1925`) notes which submission carries the copy.
- `flash_poll` (`passrec.rs:1957-2024`) reads finished slots, averages brightness (`luma`, `passrec.rs:1938-1953`) into 9 bands x 32 columns of blocks, and compares the last three consecutive frames: if the outer two agree within 0.02 (`AGREE`) and the middle one differs from both by more than 0.06 (`JUMP`) in at least 1 block (`FLASH_BLOCKS`), the middle frame is a flash.
- `trigger` (`passrec.rs:1203-1221`) allows at most 6 saves per run (`MOST_SAVES`), at least 120 frames apart (`REARM`), and none while the toggle is on.

### 8. Saving the ring (`save`, `passrec.rs:1412-1478`)
Freezes the ring (new copies are refused while saving, `passrec.rs:491-493`), collects every copy still present (`valid`: not yet overwritten, `passrec.rs:1438`), and `read_back` (`passrec.rs:1483-1546`) copies them in batches through a 64 MiB read-back buffer (`STAGING`) on its own list, **executing and waiting for each batch on the calling (present) thread**. Bytes go to the writer as `record-<frame>-<n>/f<frame>-e<id>-<role>-<place>.prb` files plus `index.txt` and a constants pack (`constant_files`, `passrec.rs:1552-1574`). The log line reports how long the game was held.

### 9. The writer thread (`passrec.rs:1235-1395`)
An `mpsc` channel to a thread named "pass recorder" (`writer`, `passrec.rs:1241-1251`) writes or appends files (`write_loop`, `passrec.rs:1301-1325`), then every ~4 ms writes toggle chunks whose copies the GPU has finished (`write_chunks`, `passrec.rs:1335-1395`). Each chunk becomes one `pack-<n>.bin` file and lines in `packs.txt` (name, pack, offset, length, PRB1 words), because writing hundreds of small files per frame was too slow under Proton (`passrec.rs:1331-1334`).

### 10. The index (`index_text`, `passrec.rs:1579-1698`)
A text file with frames (flip/present ordinals), executions sorted by submission, each copy's file or "same-as"/"refused <why>"/"lost"/"dropped", and each constant range's bind/submit/card files. Its header documents the line format (`passrec.rs:1594-1608`).

### 11. Report line (`line`, `passrec.rs:2030-2081`)
One diagnostics line per report with per-frame counts of everything in `mod at` (`passrec.rs:214-243`).

## File by file
- **`passrec.rs`** (2081 lines): the whole recorder: switches, counters, records, ring/pool allocation, recording hooks, submission hooks, keys and triggers, writer, ring save, index text, toggle sessions, flash detector and report. No tests.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `Config`, `read_config`, `on` | `passrec.rs:80`, `:108`, `:189` | Settings from env vars |
| `Exec`, `TexCopy`, `ConstRange`, `Frame` | `passrec.rs:321`, `:280`, `:310`, `:341` | What one recorded execution holds |
| `Alloc`, `alloc`, `Ring`, `Chunk` | `passrec.rs:414`, `:483`, `:385`, `:402` | Card ring and read-back pool |
| `before`, `after`, `clear` | `passrec.rs:613`, `:754`, `:727` | Hooks around each execution and clear |
| `texture`, `crop_box` | `passrec.rs:803`, `:781` | One texture copy |
| `constants`, `card_constants` | `passrec.rs:975`, `:1004` | Constant buffer snapshots |
| `submitted`, `flip`, `present_begins`, `presented` | `passrec.rs:1034`, `:1110`, `:1125`, `:1154` | Submission and frame hooks |
| `key`, `toggle_on`, `toggle_off`, `close_toggle_frames` | `passrec.rs:1141`, `:1715`, `:1753`, `:1773` | F8 continuous recording |
| `trigger`, `save`, `read_back` | `passrec.rs:1203`, `:1412`, `:1483` | Ring save on a flash |
| `writer`, `write_loop`, `write_chunks` | `passrec.rs:1241`, `:1301`, `:1335` | Disk writer thread |
| `rows`, `rows_sent`, `flash_poll`, `luma` | `passrec.rs:1833`, `:1915`, `:1957`, `:1938` | Flash detector |
| `index_text` | `passrec.rs:1579` | The `index.txt` contents |
| `line` | `passrec.rs:2030` | Report line |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `LARP_RECORD` | unset (off) | Comma list of 8/16-hex program hash prefixes, optional `:c` = constants only | `passrec.rs:109` |
| `LARP_RECORD_FIRST` | 4 | Executions per watched program per frame recorded in full | `passrec.rs:141` |
| `LARP_RECORD_COPIES` | 64 | Texture copies per frame | `passrec.rs:142` |
| `LARP_RECORD_CONSTANTS` | 512 | Constant ranges per frame | `passrec.rs:143` |
| `LARP_RECORD_RING_MB` | 2048 | Video-memory ring size | `passrec.rs:144` |
| `LARP_RECORD_FLASH` | off (`1` = on) | Flash detector and ring saves | `passrec.rs:145` |
| `LARP_RECORD_CROP` | none | `x,y,w,h` fractions to crop texture copies | `passrec.rs:125` |
| `LARP_RECORD_DEPTH` | 1 | 0 leaves depth textures out | `passrec.rs:147` |
| `LARP_RECORD_POOL_MB` | 1024 | Toggle read-back pool | `passrec.rs:148` |
| `LARP_RECORD_CHUNK_MB` | 128 | Toggle chunk size | `passrec.rs:149` |
| `LARP_RECORD_BACKLOG_MB` | 1536 | Writer backlog before frames are dropped | `passrec.rs:150` |
| `LARP_RECORD_TOGGLE_GB` | 40 | Disk cap per continuous session | `passrec.rs:151` |
| `LARP_DATA_DIR` | (working folder) | Where records go if there is no capture folder | `passrec.rs:1228` |
| F8 key | - | Starts/stops continuous recording (only taken while the recorder is on) | `gameinput.rs:504-516` |
| Constants | `RING_FRAMES` 8, `CONST_MAX` 4096, `MOST_SAVES` 6, `REARM` 120, `GIVE_UP` 120, `STAGING` 64 MiB, `ALIGN` 512, flash `36x32`, `JUMP` 0.06, `AGREE` 0.02, `FLASH_BLOCKS` 1, `CROP_MIN` 64, `SLOTS` 4 | Tunables | `passrec.rs:41-78`, `:1820` |
| Cargo feature `diagnostics` | off | Module exists only with it | `lib.rs:72` |

## Log messages
- `LARP_RECORD: "<entry>" is not 8 or 16 hex digits with an optional :c; left out` (warn) and `LARP_RECORD: names no program, the pass recorder is off` (`passrec.rs:116`, `:122`).
- `LARP_RECORD_CROP: ... textures are copied whole` (warn) (`passrec.rs:134`).
- `pass recorder (LARP_RECORD): watching ...` (debug): full settings summary (`passrec.rs:156`).
- `pass recorder: no ring of N MiB on the card; nothing is recorded into it` (warn): video memory allocation failed (`passrec.rs:533`). Likely on an 8 GB card with the default 2 GiB ring.
- `pass recorder: <why>; not saved (no saves left, not re-armed, or continuous recording on)` (`passrec.rs:1217`).
- `pass recorder: <why>; nothing in the ring to save`, `no folder for the save`, `no list or read-back buffer for a save` (`passrec.rs:1426`, `:1433`, `:1494`).
- `pass recorder: <why>: saved N frames (a..b) to <folder>: x of y copies read back ... the title held N ms` (`passrec.rs:1466`).
- `pass recorder: no writer thread; nothing is saved`, `pass recorder: a file was not written` (max 8) (`passrec.rs:1247`, `:1286`).
- `pass recorder: continuous recording on from frame N into <folder> ...` / `... off at frame N (<why>) ...`, `no folder for continuous recording`, `no read-back buffers for continuous recording` (`passrec.rs:1746`, `:1761`, `:1719`, `:1736`).
- `pass recorder: the flash detector does not read this presented format; it is off` (`passrec.rs:1846`).
- Report line `pass recorder, per frame: ...` (`passrec.rs:2037`).

## Performance
- **Normal build: zero cost.** Diagnostics build without `LARP_RECORD`: each hook returns after one `OnceLock` check.
- When on, it **changes what it measures**: it inserts extra GPU copies and full waits (`Wait::Dump`, `Wait::CopyAfter`) into the game's lists (`passrec.rs:674`, `:1017`), disables barrier folding and list parking in `host.rs` (`host.rs:11608`, `:12725`), and a ring save stalls the present thread while it reads back up to gigabytes.
- **Video memory:** the default 2 GiB ring is a quarter of the owner's 8 GB card, which is already ~96% full. Expect the ring allocation to fail or heavy eviction. Use `LARP_RECORD_RING_MB=256` or `512` on that PC.
- **Disk:** continuous mode can write hundreds of MB per second; the WD Blue SATA SSD (~550 MB/s) will fall behind and frames will be dropped (`TOGGLE_DROPPED`). Cropping and `:c` help.
- Global `Mutex`es (`PENDING`, `FRAMES`, `ALLOC`, `FIRSTS`) are taken per watched execution only.

## Risks, bugs and oddities
- **Default ring too big for 8 GB cards** (`passrec.rs:144`). High confidence it hurts on the owner's PC; diagnostics only.
- **Ring save blocks the present thread** (`read_back` executes and waits per batch, `passrec.rs:1529`); intentional, logged. Medium.
- **The recorder perturbs timing and synchronisation** (extra waits, no folding), so some race-condition flicker may disappear while recording ("Heisenbug"). Medium.
- **`write_chunks` writes the whole chunk even when most entries were dropped** (`passrec.rs:1381-1382`), wasting disk bandwidth. Low.
- **Flash thresholds assume 0..1 brightness**; for an RGBA16F (HDR scRGB) presented picture values above 1 make `JUMP`/`AGREE` behave differently (`passrec.rs:1947-1950`). Low.
- **Only subresource 0 is copied** (`passrec.rs:799-801`), so bugs in other mips or array slices are invisible. Low.
- **Constants larger than 4096 bytes are cut** (`passrec.rs:989-990`), counted as `CONSTS_CUT`. Low.

## How it could be improved
1. **Size the ring from the free video memory budget** [low-end] [stability]: default to e.g. 10% of the current budget from [[larp-gpu - card memory budget (cardmem, hostmem, placeline)]] instead of 2 GiB. Impact medium (makes the tool usable on 8 GB cards), effort small.
2. **Do ring saves on a worker with a fence** [stutter]: record the read-back copies, signal a fence, and map on the writer thread instead of waiting on the present thread. Impact low (diagnostics only), effort medium.
3. **Write only live entries of a chunk** [maintainability]: skip dropped ranges in `write_chunks`, cutting disk writes on a SATA SSD. Impact low, effort small.
4. **Optional mip/slice selection** [maintainability]: let `LARP_RECORD` choose a subresource for pop-in debugging (wrong mip streamed). Impact low-medium for pop-in investigations, effort small.
5. **Auto-crop by default on low-end PCs** [low-end]: a default crop around the screen centre halves bytes copied. Impact low, effort small.

## Related
- [[larp-gpu - passes (render pass end counter)]]
- [[larp-gpu - capture (frame dump)]]
- [[larp-gpu - draw (dispatch and capture text)]]
- [[larp-gpu - barriers (GPU sync and texture layouts)]]
- [[larp-gpu - heapfeed (fed graphics heap)]]
- [[larp-gpu - draw (overview)]]
