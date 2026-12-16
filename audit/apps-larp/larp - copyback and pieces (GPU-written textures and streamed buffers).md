---
crate: larp
files:
  - apps/larp/src/copyback.rs (590 lines)
  - apps/larp/src/pieces.rs (534 lines)
lines: 1124
tags: [audit, audit/larp, topic/title-hooks, topic/readback, topic/buffers, topic/water]
aliases: [copies back, copyback, readback buffers, water readback, ocean region map, water query, tex_cpu_address_of_q, pieces, streamed buffers, gbuf_create_resource, tex_lock, root SRV, set_root_srv, rootsize, bvh geometry, uav alias, write-combined heap, wcheap, streaming arena]
---
# Copies back and pieces: getting GPU-written textures to the CPU, and streamed buffers to the GPU

**In one paragraph:** two small groups of replaced game functions that fix the same basic problem as [[larp - mips (mip streaming replacements)]]: on the console the CPU and GPU share memory, on a PC they do not. **Copies back** (`copyback.rs`) covers textures the **GPU writes and the CPU later reads**, mainly the water and ocean simulation (the game asks "where is this texture's memory?" and reads it a few frames later). VODKA answers with a CPU readback buffer that is filled by a GPU copy after each write. **Pieces** (`pieces.rs`) covers the opposite: **buffers the CPU writes and the GPU reads** whose memory lies in the streaming arena; the GPU reads them through a "piece" of VODKA's GPU buffers, so the game's buffer creation, locking and root-view setters are replaced to hand the GPU the piece's address instead of the console address.

## At a glance
| | |
|---|---|
| Job | Copyback: give CPU readers a readback buffer for GPU-written textures. Pieces: give the GPU a piece address for arena buffers |
| Runs on | Game threads that create textures/buffers, record command lists (root views per draw/dispatch), and the water query step |
| Hot path? | Pieces' root-view setters: **yes**, per draw/dispatch that sets a root SRV. Buffer creation/lock: per resource. Copyback: per water query and readback item |
| Depends on | [[larp-gpu - copyback]] (`buffers`, `check`), [[larp-gpu - pieces]], [[larp-gpu - rootsize]], [[larp-gpu - wcheap]], [[larp-game - hooks]], [[larp - hooks]] |
| Used by | `apps/larp/src/run.rs:291` (`pieces::install`), `run.rs:320` (`copyback::install`); `apps/larp/src/hooks.rs:1139-1155` (readback item blocks), `hooks.rs:1833-1839` (`wcheap_hooked`) |

## How it works

### Copies back (`copyback.rs`)
Installation (`install`, `copyback.rs:516-590`): requires the build's `CopyBack` table; compares all 7 functions and one call site before writing; any mismatch or missing table is an error that **stops the run** (`copyback.rs:517-550`). Then retargets the water query step's call and replaces the 7 functions; a failure after comparing panics (`copyback.rs:554-572`). Diagnostics builds also detour three water samplers to check what they read (`copyback.rs:574-588`).

Replaced functions:
- `view_init` (`tex_rtgt_cpu_view_init_q`, `copyback.rs:141-160`): an ocean region map's CPU view gets the texture's readback buffer as its address, plus bytes per texel and the level's size.
- `views_setup` (`tex_water_query_cpu_views_setup_q`, `copyback.rs:169-232`): fills three CPU sampler views (through the replaced fills in [[larp - mips (mip streaming replacements)]]), then for each of the query's three region maps the current and previous views; a view with no address takes its texture's readback buffer.
- `target_create` (`tex_water_uav_target_create_cpu_view_q`, `copyback.rs:240-263`): water set A/B targets get the readback buffer as their CPU pointer.
- `targets_a_clear` (`copyback.rs:269-271`): does nothing; a new readback buffer is already zeros.
- `query_item_create` (`tex_water_query_item_create`, `copyback.rs:281-300`): creates each of the 32 query items as the game does, and **creates the readback buffer right away**, so every GPU dispatch into the target is followed by its copy (made later, the first read would see zeros).
- `query_target` (call site in `tex_water_query_readback_step_q`, `copyback.rs:305-310`): returns the query target's buffer.
- `copy_from_texture` (`gctx_copy_from_texture_memory_q`, `copyback.rs:320-347`): if the readback item's destination is a VODKA block, records VODKA's copy (`buffers::item_copy`) into the game's command list; otherwise the game's own memory-to-memory copy.
- `free_copy_dest` (`tex_readback_item_free_copy_dest_q`, `copyback.rs:353-367`): gives a VODKA block back, or frees through the game's allocator.
- `card_written` / `item_block` (`copyback.rs:374-435`): called from `hooks.rs` when the game makes a readback item over a GPU-written texture: allocates a VODKA block of the item's level at the item's row pitch, sets it as both copy destination and CPU source; warns once if the game's layout row distance differs from the pitch.
- `thread_id` (`copyback.rs:110-123`) reproduces the game's lazily initialised thread id in its thread-local block.
- If VODKA cannot create a buffer or block, `stop` logs and **aborts the process** (`copyback.rs:75-78`, `copyback.rs:129-134`): there is no game memory behind these addresses to fall back on.

### Pieces (`pieces.rs`)
Installation (`install`, `pieces.rs:491-534`): requires the `Pieces` table; compares 6 functions and every load site to rewrite; error stops the run (`pieces.rs:492-510`). Registers the buffer vtables with the layer, rewrites the 13 loads of the buffer's `+0x18` (CPU memory) that feed root-view setters so they read `+0x38` (GPU address) instead (`pieces.rs:512-521`; module comment `pieces.rs:22-25`), replaces the 6 functions and tells `rootsize` it is hooked.

Replaced functions:
- `create` / `create_buffer` (`gbuf_create_resource`, `pieces.rs:117-245`): the game's buffer creation transcribed. Builds the 64-byte resource description, allocates memory with the game's allocator if needed, then: if the memory is already a piece, GPU address = piece and CPU copy = the piece's system copy; otherwise `larp_hle::pieces::make` may create a piece for memory in the streaming arena (`pieces.rs:188-194`). Creates the D3D resource at the GPU address (device method +0x428), and for constant buffers (bind & 4) allocates and writes a constant-view record (`pieces.rs:223-242`). Tells the write-combined heap tracker about creations when hooked (`pieces.rs:118-141`).
- `graphics_root_view` / `compute_root_view` (`gctx_set_root_srv` / `cctx_set_root_srv`, `pieces.rs:250-284`): store the address as given (no console CPU-to-GPU window move), the size, mark the view dirty, and report the address+size to `rootsize` (so the layer knows how large a root view is). The graphics one also releases the context's transient page reference first, as the game does.
- `bvh_geometry` (`xmem_bvh_title_geometry_from_drawable_q`, `pieces.rs:292-327`): builds the ray tracing geometry description from the vertex/index buffers' `+0x38` GPU addresses.
- `uav_alias` (`gbuf_uav_alias_slot_create_q`, `pieces.rs:334-385`): an unordered-access alias buffer over the source buffer's piece (`pieces::alias_source`) instead of its CPU memory.
- `lock` / `lock_resource` (`tex_lock`, `pieces.rs:391-485`): the game's four lock paths (texture subresource map, format-44 buffer, buffer without resource object pointed at `+0x18`, buffer with one mapped whole). Tells the write-combined heap about successful locks.
- `wcheap_hooked` (`pieces.rs:63-66`): set by `hooks.rs` once the write-combined heap detours are placed.

## File by file
- **`apps/larp/src/copyback.rs`**: water/ocean CPU readers of GPU-written textures, readback item blocks, diagnostics read checks, installer. No tests.
- **`apps/larp/src/pieces.rs`**: buffer creation, locks, root views, BVH geometry and UAV aliases using pieces; load-site rewrites; installer. No tests.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `At` (copyback) | `copyback.rs:48-124` | Table, base, game calls, thread id |
| `stop` | `copyback.rs:75-78` | Log and abort |
| `buffer_of` | `copyback.rs:129-134` | Texture's readback buffer or abort |
| `view_init`, `views_setup`, `target_create`, `targets_a_clear`, `query_item_create`, `query_target` | `copyback.rs:141-310` | Water/ocean replacements |
| `copy_from_texture`, `free_copy_dest` | `copyback.rs:320-367` | Readback item copy and free |
| `card_written`, `item_block` | `copyback.rs:374-435` | Readback blocks for `hooks.rs` |
| `region_sampled`, `set_b_sampled`, `set_a_sampled` | `copyback.rs:447-507` | Diagnostics read checks |
| `install` (copyback) | `copyback.rs:516-590` | Installer |
| `At` (pieces) | `pieces.rs:45-108` | Table, base, console windows, HRESULT check |
| `create`, `create_buffer` | `pieces.rs:117-245` | Buffer creation |
| `graphics_root_view`, `compute_root_view` | `pieces.rs:250-284` | Root SRV setters |
| `bvh_geometry` | `pieces.rs:292-327` | Ray tracing geometry |
| `uav_alias` | `pieces.rs:334-385` | Alias UAV buffer |
| `lock`, `lock_resource` | `pieces.rs:391-485` | `tex_lock` |
| `install` (pieces) | `pieces.rs:491-534` | Installer and load rewrites |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| none | | Both files read no environment variables or settings. Diagnostics-only checks need a `diagnostics` build | |

## Log messages
- `copies back: <what>: <why>; stopping` (error) then **crash to desktop**: a readback buffer or block could not be made.
- `copies back: a readback item's plain layout has rows X bytes apart, its pitch is Y; its reader finds texels where the block does not hold them` (warn once): possible wrong water/texture readings.
- `copies back: the first readback item of a texture the card writes: WxH format … level …, pitch …, … bytes, in a block of the layer's` (debug once).
- Run-stopping install errors: "no table of the copies back's functions for this build (copies back): …", "<name> at title+0x… is not the code the table names (copies back)…", "the water query step's call of tex_cpu_address_of_q at title+0x… is not the code the table names (copies back)", "no table of the pieces' functions for this build (pieces): streamed buffers cannot be bound", "<name> at title+0x… is not the code the table names (pieces)", "the load at title+0x… is not the code the table names (pieces)".
- `hook: … replaced (copies back)`, `hook: … replaced (pieces)`, `hook: N loads of a buffer's memory as a root view's address read +0x38 (pieces)` (debug).

## Performance
- Root SRV setters run for every draw or dispatch that binds a root view; they do a few stores and call `rootsize::learned` (cost in [[larp-gpu - rootsize]]). Graphics setter may call the game's page release.
- Buffer creation may create a piece (GPU memory in the streaming arena) per buffer; that is video memory use on an 8 GB card.
- `lock_resource` uses a 1,744-byte stack array for the plane layout per texture lock (`pieces.rs:427`); cheap.
- Copyback adds a GPU-to-CPU copy after each write of the water query targets and region maps: small textures (query targets are 64x64, `copyback.rs:294`), but every copy is extra GPU work and the CPU reads data a few frames old, as on the console.

## Risks, bugs and oddities
- **Aborts instead of degrading** when a readback buffer cannot be made (`copyback.rs:75-78`). Memory pressure could turn into a crash. Confidence high on behaviour.
- **Both modules require an exact build table**; a game update stops the run until tables are updated (`copyback.rs:517-550`, `pieces.rs:492-510`). Confidence high.
- `query_item_create` creates the readback buffer eagerly for all 32 items (`copyback.rs:297`), even if a query is never used. Small memory cost. Low.
- `uav_alias` falls back to the source's `+0x18` CPU memory when no piece is found (`pieces.rs:344`): if that memory is arena memory without a piece, the GPU would get a CPU-only address **(unsure whether reachable)**. Confidence low.
- `create_buffer` returns false when the device fails, after freeing memory and unmaking the piece (`pieces.rs:205-217`), matching the game. Fine.

## How it could be improved
1. **[stability]** In `copyback::stop`, try freeing caches or retrying once before aborting, and include free video memory in the message. Impact medium, effort small.
2. **[low-end]** Create water query readback buffers lazily but issue their first copy at creation, avoiding the zeros problem without allocating for unused items. Impact low, effort medium.
3. **[low-end]** Measure the per-frame count of copy-back copies and skip copying targets whose CPU reader has not read since the last copy. Impact low to medium (GPU copy work), effort medium.
4. **[maintainability]** Add unit tests with synthetic structures for `lock_resource` subresource math and `bvh_geometry` field packing. Impact low, effort medium.

## Related
- [[larp-gpu - copyback]]
- [[larp-gpu - pieces]]
- [[larp-gpu - rootsize]]
- [[larp-gpu - wcheap]]
- [[larp - hooks]]
- [[larp - mips (mip streaming replacements)]]
