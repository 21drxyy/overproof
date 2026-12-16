---
crate: larp
files:
  - apps/larp/src/mips.rs (2759 lines)
lines: 2759
tags: [audit, audit/larp, topic/texture-streaming, topic/pop-in, topic/title-hooks, topic/vram]
aliases: [mip streaming, texture streaming, mips, mip handles, residency update, tex_mip_residency_update_q, loaded textures, tex_init_loaded_q, tex_release, CPU sampler views, colour ramp, wind readback, readback_once, plain image, PlainLayout, small range count, in-place texture, whole range, texture pop-in, stream pool]
---
# Mip streaming replacements (how texture detail levels are given memory)

**In one paragraph:** the game streams texture detail levels ("mips": the same texture at full, half, quarter... size) in and out as you move. On the console it did this by giving each texture a range of shared memory, reading the level data from disk straight into it, and pointing the GPU at that address. On a PC that address means nothing to the graphics card. This file **replaces 23 of the game's texture functions completely** with Rust transcriptions of the game's own code, changing only the lines that handled memory: where the game allocated a range, VODKA hands out a **handle** (`larp_gpu::mips`), disk reads go into VODKA's buffer for that handle, and views are VODKA's views. It also handles "loaded" textures (textures that come with a resource, not streamed) and the few places where the game's CPU reads texture pixels (wind, colour ramps, height maps). This is the code path that decides when higher-detail textures arrive, so it is directly related to texture **pop-in**.

## At a glance
| | |
|---|---|
| Job | Replace the game's memory-naming mip streaming and texture functions so levels live under VODKA handles on the GPU |
| Runs on | The game's stream tick thread under `g_tex_mip_lock` (residency, release, swap, drop); any thread that creates or views a texture (view writers, address getter, `tex_init_loaded_q`, `tex_release`); CPU reader threads (wind, colour ramp, CPU views) |
| Hot path? | Medium. Per streaming change and per texture creation/view, not per draw. CPU readers may wait for the GPU |
| Depends on | [[larp-gpu - mips]] (as `larp_hle::mips`: `hand_out`, `read_into`, `wants_reads`, `issued`, `release`, `level_image`, `cpu_image`, `memory_start`...), [[larp-game - mips]] (the build's table), [[larp-loader - replace]], [[larp - hooks]] (`title_tls_block`) |
| Used by | `apps/larp/src/run.rs:293` (`mips::install`, required: failure stops the run) |

## How it works

### Words used
- **Handle**: a fake address VODKA gives the game instead of real memory. Three kinds: **Whole** (a contiguous set of the coarsest levels, reloaded whole), **InPlace** (the full texture where levels are mapped and unmapped individually) and **Loaded** (a resource's texture placed once) (`mips.rs:513-550`, `layer::Kind`).
- **`cur`, `w`, `n`, `E`** (module comment `mips.rs:61-65`): levels an entry holds now, levels it wants, how many levels the class reloads whole, and the class's level entries. A count of `k` levels starts at entry `E - k` (`Class::first`, `mips.rs:331-334`).
- The game's structures are read with small wrappers: `Class` (56-byte class table entry, `mips.rs:302-359`), `Slot` (16-byte mip slot, `mips.rs:361-406`), `Entry` (16-byte job entry, `mips.rs:408-434`), the texture's memory field at +0x18 (`mips.rs:436-445`). `Block<N>` is a 16-byte aligned zeroed buffer passed to game functions (`mips.rs:103-149`). `At` calls game functions by RVA (`mips.rs:151-300`).

### Installation (`install`, `mips.rs:2631-2703`)
1. Finds the table for this build; none = error that **stops the run** ("the layer serves mip levels only under handles") (`mips.rs:2632-2636`).
2. Lists 15 function replacements plus 8 CPU view fills (`mips.rs:2637-2656`) and compares every function's first bytes with the table **before writing anything** (`mips.rs:2658-2667`). Also compares the colour ramp's two call sites (`mips.rs:2668-2681`).
3. Rewrites the two ramp call sites to call VODKA (`mips.rs:2683-2690`), then replaces all functions (`mips.rs:2691-2701`). A failure after the comparison panics, because a half-replaced set would hand a handle to game code that treats it as an address (`mips.rs:2696-2699`).

### The streaming cycle
1. **Residency update** (`residency_update`, in place of `tex_mip_residency_update_q`, `mips.rs:612-732`), once per streaming job on the stream thread:
   - First pass over the job's ring: for entries that drop levels (`cur > w`) to none or within an in-place set, `drop_levels` (`mips.rs:627-641`, `mips.rs:862-915`).
   - Gives back the pool count for pages going out (`mips.rs:643-647`).
   - Second pass, per entry:
     - drop to a coarser whole set: new Whole handle, **one disk read** of the set into it (or none if VODKA already has it on the GPU), slot's requested count updated (`mips.rs:658-672`);
     - first residency, whole: `fresh_range` makes a Whole handle and the game texture placed at it (`mips.rs:675-678`, `mips.rs:740-747`);
     - first residency, in place: an InPlace handle and texture (`mips.rs:679-688`);
     - whole to whole, whole to in place: new handle (`mips.rs:693-703`);
     - then `commit_levels` issues the reads (`mips.rs:705`).
   - Updates the pool count, moves the job to the "reading" list and stamps it with the reader's issued sequence number, exactly as the game did (`mips.rs:716-730`).
2. **Commit levels** (`commit_levels`, `mips.rs:770-856`): a whole set = one read into the Whole handle. In place = grows the handle's level set (`layer::set_levels`) and reads each new level per array slice, or all new levels in one read when there is a single slice. Before reading it asks `layer::wants_reads(handle)`: if VODKA already has this level set on the GPU (a "kept" texture, matched by content: file path hash + texinfo index, `At::content` at `mips.rs:284-295`), **no disk read is made** and only counted (`At::read_for`, `mips.rs:226-232`). Finally `layer::issued(handle)`.
3. **Reads** (`At::read`, `mips.rs:209-220`) call the game's own `xmem_stream_read_to_address_q` with the destination from `layer::read_into(handle, offset, size)`: the disk data lands in VODKA's buffer for the handle's open change.
4. **Ready checks**: `release_ready` and `drop_ready` (`mips.rs:986-1032`) answer "has every read landed?" with `!layer::reads_pending(handle)`, where the game asked whether pages were still pinned for I/O.
5. **Swap in** (`swap_in` / `swap_levels`, `mips.rs:1039-1097`): the slot texture takes the job's new handle; the job keeps the old one for release; the shown mip range is updated (`set_min_mip`).
6. **Release levels** (`release_levels`, `mips.rs:931-981`): the old handle is released and the pool count given back.
7. **Drop levels** (`drop_levels`, `mips.rs:862-915`) and **free texture VA** (`free_texture_va`, `mips.rs:920-926`): give handles back; shrink an in-place handle's level set.
8. **Slot free** (`slot_free_memory`, `mips.rs:1103-1142`): when a slot is freed, its handle is released and the slot pushed back on the free list.

### The pool count quirk ("small" ranges)
The console counted memory in 64 KiB buckets. A range whose rounded size is not a multiple of 64 KiB is "small" (`small`, `mips.rs:507-509`). For those VODKA counts the exact size into the residency counter when handed out and remembers it (`SMALL` map, `mips.rs:500`, `hand_out_whole` at `mips.rs:554-561`), and takes the same amount back at release (`release_whole`, `mips.rs:566-586`). This keeps the game's streaming budget arithmetic consistent (module comment `mips.rs:24-31`).

### Views and addresses
- `write_view` (in place of `desc_write_texture_srv`, `mips.rs:1214-1378`): the game's choice of view kind, format plane and range, transcribed; if the texture's address is a handle, the view is made by `layer::view` instead of the device (`placed_view`, `mips.rs:1183-1195`).
- `rewrite_view` (in place of `desc_rewrite_texture_srv_mip_range`, `mips.rs:1386-1461`): called whenever the visible mip range changes. For a cube texture whose memory is a handle it keeps the full description and names the first level, where the game shifted the description (`mips.rs:1416-1424`).
- `gpu_address` (in place of `tex_get_gpu_address`, `mips.rs:1167-1175`) returns handles as they are and warns once if asked for a mip handle.
- `hand_out` flags cubes that the game's view would shift (`shifted`, `mips.rs:518-532`) and marks the one texture the game reads back on the CPU (`cpu_read`, `mips.rs:516`, `CPU_READ` set at `mips.rs:503`).

### Loaded textures
- `init_loaded` (in place of `tex_init_loaded_q`, `mips.rs:1637-1745`): the game's lines in order; where it passed the texture's memory to `tex_create_d3d_resource`, VODKA hands out a Loaded handle with the bytes at that memory (`layer::hand_out_loaded`), and afterwards tells the layer whether the texture's memory field still names it (`layer::field_names`). Also saves the first rows needed by `rows_from_memory` (`row_prefix_len`, `mips.rs:1685-1692`).
- `release` (in place of `tex_release`, for every texture, `mips.rs:1751-1817`): the game's release lines, then tells the layer the field no longer names a loaded handle and drops cached ramp images and row warnings.

### CPU readers of texture pixels
- **CPU sampler views** (8 `tex_cpu_view_fill_*_q` functions: an RGBA 256x128 texture, a BC7 height map, the water system height map and five more, `FILLS` at `mips.rs:2444-2453`): `fill` (`mips.rs:2078-2135`) gives the view a plain (untiled) image of the level from `layer::level_image`, laid out by a VODKA layout object (`loaded_view`, `mips.rs:2144-2183`). Images are kept for the process's life (`VIEW_IMAGES`, `mips.rs:2069`).
- **Plain layout objects** (`PlainLayout`, `LayoutVtable`, `plain_layout`, `mips.rs:1880-2064`): 72-byte objects shaped like the game's XG layout object with an 8-entry vtable answering for a plain image (offset of texel, linear offset, copy in/out, sizes). Leaked deliberately (`Box::leak`, `mips.rs:2063`).
- **Colour ramp** (`ramp_address`, `ramp_layout`, `mips.rs:2201-2242`): the ramp sampler's call of `tex_cpu_address_of_q` returns a cached plain image of level 0 (`RAMP_IMAGES`, until the texture's release); its layout call returns a plain layout.
- **Readback once** (`readback_once`, `mips.rs:1491-1613`): the one hashed texture the game reads into a table of 16-byte texels. Until VODKA has a plain image of it, it returns and the game calls again (counted, `NO_IMAGE`); then it points the game's readback item at the image and lets the game's own texel reader fill the table.
- **Wind** (`bc_level0`, `wind_levels`, `mips.rs:2528-2622`): readback items made without a GPU copy and given VODKA's image of each level (`give_image`, `mips.rs:2473-2521`) in the game's own allocation.
- **Rows** (`rows_from_memory`, `mips.rs:2263-2390`): rows of dwords an archetype extension reads linearly from a texture's memory. For a Loaded handle the bytes come from the saved prefix or are rebuilt (`rows_memory`, `mips.rs:2395-2408`); if neither is possible the object gets no rows (warned once per handle).

### When a premise is wrong
- `warn` (`mips.rs:485-489`) prints each of 11 kinds once (`Warn`, `mips.rs:449-481`).
- `unreached` (`mips.rs:494-497`) logs an error and **aborts the process** when a branch of the game function that was not transcribed is reached (e.g. `tex_create` returning no texture, `tex_create_d3d_resource` failing, a mip texture used by the rows reader).

## File by file
- **`apps/larp/src/mips.rs`**: all replacements, structure wrappers, layouts, CPU readers and the installer. Tests (`mod row_tests`, `mips.rs:2705-2759`): rows survive after the placement memory is cleared (saved prefix); a short placement supplies only its original words (ROW_END stops early); a missing readback beyond the saved prefix does not disable later row reads.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `At`, `AT` | `mips.rs:74-300` | Build table, image base, game function calls |
| `Block<N>` | `mips.rs:103-149` | Aligned scratch block passed to game code |
| `Class`, `Slot`, `Entry` | `mips.rs:302-434` | Views of the game's class, slot and job entry |
| `Warn`, `warn`, `unreached` | `mips.rs:447-497` | Once-only warnings; abort on untranscribed branch |
| `SMALL`, `small`, `hand_out_whole`, `release_whole` | `mips.rs:499-586` | Small range counting |
| `hand_out`, `release_in_place`, `set_levels` | `mips.rs:513-605` | Handle management |
| `residency_update` | `mips.rs:612-732` | Main streaming job |
| `fresh_range`, `slot_takes`, `commit_levels`, `drop_levels`, `free_texture_va` | `mips.rs:740-926` | Streaming helpers |
| `release_levels`, `release_ready`, `drop_ready`, `swap_in`, `slot_free_memory` | `mips.rs:931-1142` | Release, readiness, swap |
| `texture_address`, `gpu_address`, `placed_view`, `view_words`, `write_view`, `rewrite_view` | `mips.rs:1147-1461` | Addresses and views |
| `tls_ready`, `readback_once`, `finish_readback` | `mips.rs:1466-1627` | The one CPU-read texture |
| `init_loaded`, `release`, `loaded_handle` | `mips.rs:1637-1827` | Loaded textures |
| `Measures`, `lay_out`, `PlainLayout`, `LayoutVtable`, `plain_layout` | `mips.rs:1840-2064` | Plain images and layouts |
| `fill`, `loaded_view`, `FILLS` | `mips.rs:2078-2183`, `mips.rs:2410-2453` | CPU sampler views |
| `ramp_address`, `ramp_layout` | `mips.rs:2201-2242` | Colour ramp |
| `rows_from_memory`, `rows_memory` | `mips.rs:2263-2408` | Archetype rows |
| `readback_item`, `give_image`, `bc_level0`, `wind_levels` | `mips.rs:2457-2622` | Wind readbacks |
| `install` | `mips.rs:2631-2703` | Installer |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| none in this file | | Streaming budgets (`--stream-budget`, `--card-budget`) and kept-texture policy live in [[larp-gpu - mips]] and the run command | |
| `TEXINFO` | mask | Job entry texinfo bits | `mips.rs:87` |
| `RAMP_FORMAT` | 0x1C | Format the colour ramp reads | `mips.rs:2191` |
| `ROW_END` | 0xFFFFBBFF | Row terminator in archetype rows | `mips.rs:2245` |

## Log messages
- `mips: <message>` (warn, each kind once): e.g. "a whole range given back is no handle", "a small handle given back at … bytes was counted at …", "tex_get_gpu_address asked of texture …, whose memory is a handle", "an alias-format view of texture …", "the CPU reader's texture's memory is no handle", "the CPU reader's image … does not fit its item …", "loaded texture … placed with memory …: no handle is handed out for it", "…: the level's image has rows of …", "readback item … of loaded handle … has a GPU copy destination", "the view filled at … has no layout of the title's", "the colour ramp's texture … has no loaded handle". Any of these means an assumption about the game is wrong for this build.
- `mips: the title's branch at 0x… was reached (…), which is not transcribed; stopping` (error) followed by a **crash to desktop** (abort).
- `mips: the CPU reader's texture has no plain image yet; it is asked again at the next call` (debug, once) and `mips: the CPU reader's texture read (WxH) after N calls with no image` (debug).
- `mips: cannot read N bytes of loaded handle … at 0x14404d956 (…), leaving the object with no rows (said once per handle)` (warn).
- Install errors that stop the run: "no table of mip streaming's functions for this build (mips): …", "<name> at title+0x… is not the code the table names (mips): …", "the colour ramp's call of … is not the code the table names (mips)".
- `hook: <name> at title+0x… replaced (mips)` (debug).

## Performance
- **Streaming thread:** each change calls a few game functions (description, name hash, size rounding) and one `layer::hand_out`; small mutexes `SMALL` and `CPU_READ` per hand-out/release (`mips.rs:500-503`). The real cost (disk I/O, upload to video memory) is in [[larp-gpu - mips]].
- **Skipped disk reads:** `wants_reads` lets VODKA skip reading levels it already holds on the GPU (`mips.rs:226-232`, `mips.rs:669`, `mips.rs:798`, `mips.rs:816`). This saves SATA SSD bandwidth and helps textures come back faster after being dropped (less pop-in), at the price of keeping those textures in video memory, which on an 8 GB card at 96% use is tight.
- **CPU readers:** `level_image` "waits for the card if it must" (module comment `mips.rs:49-50`). A wind or ramp readback on a game thread can therefore wait for the GPU, which on a GPU-limited PC may mean waiting most of a frame **(unsure how often this happens in play)**.
- **Memory:** CPU view images (`VIEW_IMAGES`) and plain layouts are kept for the process's life; ramp images until texture release. All small in count.

## Risks, bugs and oddities
- **Abort on any untranscribed branch** (`unreached`, `mips.rs:494-497`; call sites e.g. `mips.rs:690`, `mips.rs:880`, `mips.rs:1704`, `mips.rs:1741`, `mips.rs:2175`, `mips.rs:2323`, `mips.rs:2499`). A different game patch, or a rare path, crashes the game instead of degrading. Confidence high on behaviour; frequency unknown.
- **Whole-module dependence on the exact build**: no table, or any mismatching function, stops the run (`mips.rs:2632-2667`). A game update means no play until a new table is made. Confidence high.
- `fill` computes the reported function address as `0x1_4000_0000 + rva` (`mips.rs:2083`), assuming the image's preferred base. Only used in messages. Low.
- `loaded_view` makes and leaks a new `PlainLayout` on every fill (`mips.rs:2161`). Fills happen once per view (`mips.rs:2086-2088`), so leaks are tiny. Low.
- `readback_once` fills the table column by column (`for x { for y }`, `mips.rs:1597-1604`) through a game function per texel. Once per session. Low.
- `release_ready`/`drop_ready` return "ready" when a value is not a handle (`mips.rs:998-1001`, `mips.rs:1027-1030`), after a warning: a wrong premise could release memory early. Confidence low.

## How it could be improved
1. **[stability]** Replace process aborts in `unreached` with a logged fallback where one is safe (e.g. skip the level change and retry next tick), and print the game build hash in the message. Impact medium, effort medium.
2. **[pop-in] [low-end]** Expose counters for "reads skipped because kept on GPU" (`layer::not_read`) and "reads issued" per second in the overlay or log, so kept-texture policy can be tuned for 8 GB cards: more kept = less pop-in but more VRAM pressure. Impact medium, effort small.
3. **[stutter]** Make CPU readers (`level_image` for wind/ramp/views) never block the game thread: return "not ready" like `readback_once` already does, and let the game retry next frame. Impact medium, effort medium.
4. **[pop-in]** Prioritise reads for levels of textures near the camera / currently visible when the layer queues them (in [[larp-gpu - mips]]), since this file preserves the game's order. Impact high, effort large.
5. **[maintainability]** Generate the `Warn` array size from the enum (it is hard-coded to 11, `mips.rs:483`). Impact low, effort small.

## Related
- [[larp-gpu - mips]]
- [[larp-game - mips]]
- [[larp - hooks]]
- [[larp - copyback and pieces (GPU-written textures and streamed buffers)]]
- [[larp - heap_events (graphics heap write announcements)]]
