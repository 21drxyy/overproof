---
crate: larp-gpu
files:
  - crates/larp-gpu/src/draw/water.rs (246 lines)
lines: 246
tags: [audit, audit/larp-gpu, topic/indirect, topic/water, topic/game-specific-fix]
aliases: [water reflections, water resolve, temporal resolve, full-resolution water, 9a33a94e28209a2f, water_arguments, VODKA 533, larp-nerr water fix]
---
# Full-resolution water reflection resolve (indirect record redirect)

**In one paragraph:** A game-specific fix for the water reflections. One compute program (shader hash `9a33a94e28209a2f`) does the "temporal resolve" of water reflections and is launched with an *indirect dispatch*: the GPU reads how many thread groups to run from a 12-byte record in a buffer. The title always uses the record meant for the half-size reflection buffer, even when the reflections are running at full size and only the full-size record (64 bytes earlier in the same buffer) has been filled in. On the PC that would run the wrong number of groups and leave water reflections wrong or missing. This file spots that case and points the dispatch at the full-size record instead. It was adapted from Nerr's larp-nerr (commit f73e22b) via aqu1nex (VODKA #533) (`draw/water.rs:1-4`). It pairs with tile and coordinate rules in larp-shader's `by_hash/code.rs`, which rewrite the shader itself (see [[larp-shader - by_hash]] (unsure of name)).

## At a glance
| | |
|---|---|
| Job | Redirect the water reflection resolve's indirect dispatch to the full-resolution record when reflections are full resolution; decide whether it needs splitting |
| Runs on | Recording threads, once per indirect dispatch with one record and no count buffer (`draw.rs:10877-10881`), but returns at once unless the shader hash matches |
| Hot path? | Barely: one string compare per qualifying indirect dispatch; the real work runs only for one shader, about once per frame (unsure of exact count) |
| Depends on | [[larp-gpu - draw (draw calls, indirect and fixed-function state)]] (`execute_indirect`), [[larp-gpu - indirect]] (`Records`, `PART`), [[larp-gpu - descriptor]] (`Heap`, `view`, `placed_texture`), [[larp-gpu - resource]] (`host_copy`) |
| Used by | `State::execute_indirect` at `draw.rs:10878` |

## How it works

### 1. Is this the water resolve? (`water_arguments`, `draw/water.rs:72-88`)
- The pipeline's first stage must have hash `RESOLVE = "9a33a94e28209a2f"` (case-insensitive) (`draw/water.rs:8`, `draw/water.rs:79`).
- Compute root parameter 1 must be a descriptor table (`Root::Table`) in a non-sampler heap (`draw/water.rs:82-88`).

### 2. Read the two texture sizes (`extent` closure, `draw/water.rs:89-129`)
For a given dword offset in the table and a kind (SRV = read, UAV = write), it:
1. Checks the translated shader really uses that table slot and offset (`draw/water.rs:90-97`), so a changed shader layout is not misread.
2. Finds the complete descriptor slot with `view_handle` (`draw/water.rs:66-69`): `Heap::index` accepts any byte inside a slot, so it also checks that the slot's start handle equals the computed handle; this rejects reads that would run off the end of the heap (tested at `draw/water.rs:186-200`).
3. Reads the view, resolves a title-placed texture to the real one, and takes the mip level: SRV `MostDetailedMip` (`d[4]`) or UAV `MipSlice` (`d[2]`), only for 2D textures (`draw/water.rs:99-116`).
4. Looks up the host copy of the texture and returns its width and height at that mip, at least 1 (`draw/water.rs:117-128`).

`traced` = SRV at offset 104 (the traced reflection input), `written` = UAV at offset 128 (the resolve output) (`draw/water.rs:130-131`). If either fails, nothing is changed.

### 3. Pick the full record (`full_record`, `draw/water.rs:45-62`)
Only if `traced == written` (the reflections are traced at full output size), both non-zero, and the records cover at least 12 bytes. The record offset inside the host copy must be 4-byte aligned and in range. The redirect target is `records.address - RECORD_DISTANCE` (64 bytes, `draw/water.rs:9`) and must lie inside both the host copy and the *same title buffer* (`records.buffer_start`), because a host copy can span several adjacent title buffers (`draw/water.rs:58-61`).

### 4. Does it need splitting? (`needs_split`, `draw/water.rs:21-24`)
The record counts four 8x8 groups per active 16x16 tile. The code knows the grid size, not how many tiles are active, so it assumes all are: tiles = ceil(w/16) * ceil(h/16). If tiles > `PART/4` (65,535/4 = 16,383) the groups could exceed the PC limit of 65,535 per dimension, so `execute_indirect` sends it through the 6-part split (`draw.rs:10898-10899`). At 1920x1080: 120 x 68 = 8,160 tiles, **no split**. At 3840x2160 it splits (test at `draw/water.rs:164-165`).

### 5. Log each layout once (`first_layout`, `draw/water.rs:31-43`, `draw/water.rs:133-150`)
`SEEN` holds up to 16 distinct `(traced, written, has_full_record)` layouts in `OnceLock`s (safe to read from several recording threads). The first time a layout appears it logs `water reflections: temporal resolve` with the extents, whether the full record was used, whether a split is needed, and two diagnostic extents (ray IDs at offset 48, packed output UAV at offset 144). After 16 layouts (for example many dynamic-resolution sizes) nothing more is logged.

### 6. Result
`Some(FullRecord { address, needs_split })` or `None`. `execute_indirect` then uses `address` as the argument address and clears the "exempt" status if `needs_split` (`draw.rs:10882`, `draw.rs:10898-10899`).

## File by file
**`crates/larp-gpu/src/draw/water.rs` (246 lines).** A submodule of `draw` (`use super::*`). Constants `RESOLVE` and `RECORD_DISTANCE`, `FullRecord`, `needs_split`, `first_layout`, `full_record`, `view_handle`, and `impl State { water_arguments }`. Tests (`draw/water.rs:155-246`):
- `full_resolve_preserves_tile_quarters_across_the_group_limit`: checks the 16,383/16,384 tile threshold and that splitting into `PART`-sized parts covers every tile's four quarter-groups exactly once.
- `water_views_require_complete_slots_in_the_bound_heap`: `view_handle` rejects slots that run past the heap end and the `u64::MAX` overflow case.
- `water_reports_distinct_layouts_and_record_changes_with_a_limit`: one log per new layout, none once the slots are full.
- `water_record_requires_equal_nonzero_extents_and_both_records_in_one_buffer`: redirect only for equal non-zero extents, aligned in-range offsets, 12-byte records, and never into the preceding title buffer.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `RESOLVE` | `draw/water.rs:8` | Shader hash of the water temporal resolve |
| `RECORD_DISTANCE` | `draw/water.rs:9` | Bytes from the half-size record back to the full-size one (64) |
| `FullRecord` | `draw/water.rs:13` | Redirected address and whether to split |
| `needs_split` | `draw/water.rs:21` | Grid could exceed 65,535 groups |
| `first_layout` | `draw/water.rs:31` | Log-once per layout, 16 max |
| `full_record` | `draw/water.rs:45` | Validates and computes the redirect address |
| `view_handle` | `draw/water.rs:66` | Complete-slot check for a table offset |
| `State::water_arguments` | `draw/water.rs:72` | Entry point from `execute_indirect` |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `RESOLVE` | `9a33a94e28209a2f` | Which shader gets the fix | `draw/water.rs:8` |
| `RECORD_DISTANCE` | 64 bytes | Assumed layout of the title's dispatch records | `draw/water.rs:9` |
| `SEEN` size | 16 layouts | Log limit | `draw/water.rs:133` |
| Table offsets | 48, 104, 128, 144 dwords | Ray IDs, traced SRV, written UAV, packed output UAV | `draw/water.rs:130-140` |

No environment variables, settings.ini keys or `opt_flag`s. The fix is always on.

## Log messages
| Message | Level | Meaning |
|---|---|---|
| `water reflections: temporal resolve` (fields `traced`, `written`, `full_record`, `split_grid`, `ray_ids`, `packed_output`) | info, once per layout | A new water reflection layout was seen. `full_record=true` means the redirect is active (reflections at full size); `split_grid=true` means the dispatch is split into parts (only above about 2048x2048) |

## Performance
- For every single-record indirect dispatch without a count buffer, one shader-hash string comparison. Negligible.
- For the water shader: up to 2 (or 4 on a new layout) descriptor lookups, host-copy lookups and `GetDesc` calls per dispatch. Small CPU cost, once or a few times per frame.
- GPU: at full resolution the resolve now runs over the full grid as it should; this is correctness, not extra cost relative to the console. At 1080p no split pass is added. At 4K the split adds a clamp pass and 6 `ExecuteIndirect` calls.

## Risks, bugs and oddities
1. **Hard-coded record layout.** The 64-byte distance and table offsets 104/128 are facts about one build of the game. They are guarded by the shader hash and by the "shader uses this slot" check, so a game patch that changes the shader simply disables the fix; a patch that keeps the shader but moves the records would redirect to the wrong 12 bytes (bounded to the same title buffer). (medium confidence it is safe, low likelihood)
2. **Worst-case split assumption.** `needs_split` assumes every tile is active, so the split happens whenever it *could* be needed (`draw/water.rs:18-24`). Safe but adds work at high resolutions only. (high confidence, low impact at 1080p)
3. **Logging stops after 16 layouts** (`draw/water.rs:133`). With dynamic resolution, later layouts are silent. Intended. (high)
4. If `traced != written` (reflections traced at half size), the title's half-size record is used as made, which is the intended console behaviour. (high)

## How it could be improved
1. **Cache the extents per descriptor table and texture** **[low-end]**: the two `extent` lookups repeat each frame for the same textures; caching by (table, heap generation) would save a few microseconds per frame. Impact low, effort small.
2. **Expose a setting to force half-resolution water reflections** **[low-end] [visual]**: on an RTX 2070 at 1080p, full-size traced reflections are a GPU cost; if the title's own setting can be steered to half-size tracing, `full_record` stays `None` and both tracing and resolve get cheaper. Whether the title exposes such a setting is **(unsure)**. Impact medium, effort medium.
3. **Validate the redirected record's content** **[stability]**: check the 12 bytes at the full record look like a sane dispatch (non-zero, within the grid's group count) before redirecting; fall back to the title's record otherwise. Impact low, effort small.
4. **Count redirects** in the per-window report **[maintainability]**, so a log shows the fix is active every frame and not just once. Impact low, effort small.

## Related
- [[larp-gpu - draw (draw calls, indirect and fixed-function state)]]
- [[larp-gpu - draw (overview)]]
- [[larp-gpu - indirect]]
- [[larp-gpu - draw (tests)]]
