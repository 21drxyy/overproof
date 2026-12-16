---
crate: larp-gpu
files:
  - crates/larp-gpu/src/capture.rs (1669 lines)
lines: 1669
tags: [audit, audit/larp-gpu, topic/diagnostics, topic/screenshots]
aliases: [capture, frame capture, frame dump, screenshots, PNG capture, F7 capture key, LARP_CAPTURE, LARP_CAPTURE_SCENE, LARP_CAPTURE_FULLRES, LARP_CAPTURE_FRAMES, LARP_CAPTURE_WORLD, LARP_CAPTURE_WORLD_EVERY, LARP_DUMP_TARGETS, LARP_DUMP_DRAW_BYTES, ops.txt, cells.txt, bytes.txt, black frame probe]
---
# Capture: saving presented frames and dumping a frame's internals

**In one paragraph:** A debugging tool. With `LARP_CAPTURE=<folder>` set, Overproof saves pictures of presented frames as PNG files (frame 1, 2, 4, 8, 16... at half size) so a developer can see what actually reached the screen. In **diagnostics builds** it can go much further for one frame: write every draw/copy/clear in order to `frame-<n>-ops.txt`, save every render target the frame wrote as a PNG (floats and depth normalized so you can see structure), record which draw changed a grid of pixels (`cells.txt`), and dump the bytes shaders read from buffers both in game memory and in the GPU copy, marking differences (`bytes.txt`). Triggered by a frame list, by F7, or by creating a file called `now` in the folder. Not something a player needs; it costs nothing when the variables are not set.

## At a glance
| | |
|---|---|
| Job | Save presented frames to PNG; in diagnostics builds, dump a frame's operations, targets, pixel changes and buffer bytes |
| Runs on | Present thread (deciding, reading back), recording threads (op lines, cell probes, byte copies, diagnostics only), a short-lived `capture` thread per PNG (compression and writing) |
| Hot path? | No when `LARP_CAPTURE` is unset: `folder()` is a `OnceLock` check. In diagnostics builds `op()` is called per command but returns early unless the frame is captured |
| Depends on | [[larp-gpu - host (submission and presents)]] (`host()`, `new_list`, `execute`, `read_title`), [[larp-gpu - barriers (GPU sync and texture layouts)]] (`bracket`, `read_first`, `wait(Dump)`), [[larp-gpu - resource]] (`host_copy`), [[larp-gpu - queue]] (`presented`), [[larp-gpu - hostmem]] (Diagnostics pool), `zlib-rs` |
| Used by | [[larp-gpu - host (submission and presents)]] (present: `wanted`, `read_back`, `save_read_back`, `frame_drew`, `dump_targets`), [[larp-gpu - draw]] / [[larp-gpu - list]] (op lines, probes, diagnostics), `larp-hle` input (F7 -> `key()`) |

## How it works

### 1. Which frames are saved (`wanted`, `capture.rs:250-267`)
With a folder set, frame `n` is saved if:
- `n` is a power of two (1, 2, 4, 8...: the frames the log reports), or
- `n` is in `LARP_CAPTURE_FRAMES` (comma list), or was asked for on demand (F7 or the `now` file), or
- with `LARP_CAPTURE_WORLD`: every 16th frame before the "world" starts, and in the world every 8th frame (or every `LARP_CAPTURE_WORLD_EVERY`-th). The "world" is the first frame with 500+ draws (`frame_drew`, `capture.rs:233-247`); frames world+2, +6, +30, +80 are also listed (`capture.rs:113-115`).

### 2. Saving a PNG (`save_as`, `capture.rs:278-317`)
- The present path reads the back buffer into a readback buffer (`read_back`, `capture.rs:341-422`, a committed buffer in the Diagnostics pool) and later maps it (`save_read_back`, `capture.rs:425-451`). Only 8-bit RGBA/BGRA back buffers are saved; others log "not 8-bit colour".
- Pixels are subsampled to half size (every second pixel and row) unless `LARP_CAPTURE_FULLRES=1`, converted to RGB rows with a PNG filter byte.
- Compression (zlib level 3) and the file write run on a new thread named `capture`, because doing it on the submitting thread took 18% of its time when every 8th frame was saved (`capture.rs:276-277`). A hand-written PNG chunk writer and CRC32 are used (`capture.rs:319-337`).
- `LARP_CAPTURE_SCENE=1` reads the rendered scene plane instead of the swap-chain buffer (`scene_only`, `capture.rs:24-27`, used by the host).

### 3. On demand (`key`, `capture.rs:62-70`; `now` file, `capture.rs:104-111`)
F7 (diagnostics builds, via larp-hle) marks the frame three presents ahead (`queue::presented() + 3`) because the game records a frame's lists up to a whole present before showing it (93 of 142 lists were recorded before the previous present in one measurement, `capture.rs:56-61`). `LARP_CAPTURE_FRAMES=<n>` together with F7 captures a run of `n` frames from there (`on_demand`, `capture.rs:42-49`).

### 4. Diagnostics-only dumps
- **Ops** (`op`, `capture.rs:125-191`): one line per draw/dispatch/copy/clear for captured frames in `frame-<n>-ops.txt`, up to 3 frame files open at once so late lines from other threads are not lost. Before the world, the last 6,000 lines (max 300 per frame) are kept in a ring and written as `before-world-ops.txt`.
- **Targets** (`note_target`, `dump_targets`, `dump_one`, `capture.rs:461-511`, `capture.rs:1147-1223`): every render target/UAV texture the frame wrote is read back after all submissions and saved as `frame-<n>-<i>-<resource>-<w>x<h>-f<format>.png`. `to_rgba` (`capture.rs:1317-1511`) converts ~40 DXGI formats: 8-bit as is, packed 565/5551/4444, 10-bit, R11G11B10 floats, half/float formats scaled to their max (with a cube-root curve for HDR light so night scenes are visible), single channels and depth as grey; NaN = magenta, infinity = cyan. Logs value ranges, nonzero share and NaN share per target; special stats for R32_UINT packed-light/shadow-mask tables, 24-bit depth values and stencil planes (`stencil_values`, `capture.rs:1229-1285`).
- **Cells** (`probe_cells`, `cells_of_draw`, `dump_cells`, `capture.rs:988-1144`): before and after each draw into an 8-bit target, copies an 8x6 grid of pixels to a readback buffer; `frame-<n>-cells.txt` lists draws that changed a grid pixel. Used to find which draw put something where nothing should be.
- **Bytes** (`LARP_DUMP_DRAW_BYTES`, `capture.rs:513-954`): for draws of named shader hashes, copies the first bytes of each buffer view (and "follows" to indirectly addressed data, with a small expression syntax) from the GPU copy, compares with game memory, and writes `frame-<n>-bytes.txt` marking `DIFFERS`. 8 MiB readback buffer of 4,096 slots x 2 KiB.
- **Black-frame probe** (`probe`, `black`, `recent_levels`, `capture.rs:1524-1644`): reads a 4x4 pixel grid of the presented frame; a frame is "black" if all are under 8/255; the last 12 levels are kept (a fade darkens over frames, a glitch drops at once).

## File by file
- **`capture.rs`** - everything above. Test: `packed_bgr_targets_preserve_color_and_skip_row_padding` checks the 565/5551/4444 conversions and row padding.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `folder` | `capture.rs:15` | `LARP_CAPTURE` folder |
| `wanted`, `listed` | `capture.rs:250`, `:87` | Which frames to save/capture |
| `key` | `capture.rs:62` | F7 on-demand capture |
| `save`, `save_as` | `capture.rs:270`, `:278` | Background PNG writer |
| `read_back`, `save_read_back` | `capture.rs:341`, `:425` | Back-buffer readback |
| `frame_drew` | `capture.rs:233` | Detect first world frame |
| `op`, `last_op`, `keep_last_op` | `capture.rs:125-214` | Ops file (diagnostics) |
| `dump_targets`, `to_rgba` | `capture.rs:495`, `:1317` | Target PNGs (diagnostics; `to_rgba` also in tests) |
| `probe_cells`, `dump_cells` | `capture.rs:988`, `:1099` | Pixel-change attribution |
| `draw_bytes`, `dump_bytes` | `capture.rs:746`, `:830` | Buffer byte comparison |
| `probe`, `black` | `capture.rs:1524`, `:1610` | Black-frame detection |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `LARP_CAPTURE` | unset | Folder to save PNGs into; enables everything here | `capture.rs:18` |
| `LARP_CAPTURE_SCENE` | off | Read the scene plane instead of the swap chain | `capture.rs:26` |
| `LARP_CAPTURE_FULLRES` | off | Save full size instead of half | `capture.rs:31` |
| `LARP_CAPTURE_FRAMES` | none | Comma list of frames to capture; as a single number with F7, run length | `capture.rs:45`, `:91` |
| `LARP_CAPTURE_WORLD` | off | Auto-capture menus and world timeline | `capture.rs:226` |
| `LARP_CAPTURE_WORLD_EVERY` | 8 | World timeline interval | `capture.rs:261` |
| `LARP_DUMP_TARGETS` | off | Diagnostics: dump targets for every captured frame | `capture.rs:475` |
| `LARP_DUMP_DRAW_BYTES` | none | Diagnostics: shader hashes and follows for byte dumps | `capture.rs:579` |
| File `now` in the folder | - | Capture a frame (file is deleted) | `capture.rs:108` |
| Readback sizes | 8 MiB bytes, 512 MiB cells (1M x 512 B) | Diagnostics buffers | `capture.rs:693-696`, `:959-962` |

## Log messages
- `capture key: no capture folder (LARP_CAPTURE; CAPTURE=1 at the launch); nothing captured` (warn) - F7 pressed without a folder (`capture.rs:64`).
- `capture: the first frame of 500 draws or more; frames X and Y are captured` (info) (`capture.rs:239`).
- `capture: picture not saved` (warn, with error and path); `capture: picture not saved; no thread for it`; `capture: picture not saved; not 8-bit colour` (`capture.rs:311-315`, `:435`).
- `LARP_DUMP_DRAW_BYTES: a follow is ...` (warn: bad syntax), `... the readback buffer could not be made/mapped` (`capture.rs:658-666`, `:782`, `:850`).
- Debug: `capture: a target's values`, `a target's texel`, `a target's values as packed light`, `as words`, `a 24-bit depth plane's values`, `a stencil plane's values`, `a target not dumped, for its format`, `draw bytes (LARP_DUMP_DRAW_BYTES): ...`.

## Performance
- Off: nothing. On (release build): one readback copy per saved frame, plus a thread spawn per PNG. Powers of two become rare quickly, so cost is negligible after the first seconds. `LARP_CAPTURE_WORLD` every 8th frame is noticeably more (a readback + PNG every 8 frames).
- Diagnostics dumps stall the game for the dumped frame ("some thousand files, during which the title stands", `capture.rs:54`).
- The cells readback buffer is `SLOT * CELL_SLOTS` = 512 bytes x 1,048,576 = **512 MB of readback memory** when first used (`capture.rs:959-962`, `capture.rs:1006-1008`). Diagnostics only, but large. (Comment says "512 bytes each" so this is intentional, **(unsure)** whether that size was meant.)

## Risks, bugs and oddities
1. **512 MB readback buffer for cell probes** in diagnostics builds (`capture.rs:962` with `SLOT` = 512 at `capture.rs:1519`). On an 8 GB card with 64 GB RAM this is system memory, but large; could fail allocation on smaller PCs. Medium (diagnostics only).
2. **Thread per PNG** (`capture.rs:314`): with `LARP_CAPTURE_WORLD_EVERY=1` at high fps this would spawn many threads. Low.
3. `save_as` indexes rows assuming 4 bytes per pixel and enough rows (`capture.rs:286-288`); callers only pass 8-bit colour. Low.
4. Only 8-bit back buffers are saved; HDR10 (`R10G10B10A2`) or FP16 presents are skipped with a warning (`capture.rs:431-437`). Low.

## How it could be improved
1. **A player-facing screenshot key** (save one full-size PNG of the presented frame, no env var), reusing `read_back`/`save_as`. **[visual]** Impact low-medium, effort small.
2. **Support HDR10 back buffers** in `save_read_back` via `to_rgba` (format 24) with tone mapping, so HDR users can capture. **[maintainability]** Impact low, effort small.
3. Shrink the cell probe buffer (e.g. 64K slots) or grow it on demand. **[stability]** Impact low, effort small.
4. Use one long-lived writer thread with a queue instead of a thread per PNG. **[maintainability]** Impact low, effort small.

## Related
- [[larp-gpu - host (submission and presents)]]
- [[larp-gpu - barriers (GPU sync and texture layouts)]]
- [[larp-gpu - diagnostics helpers (askwhy, constcheck, pickwatch, shows, skinstat)]]
- [[larp-gpu - crate overview]]
