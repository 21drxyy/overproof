---
crate: larp-formats
files:
  - crates/larp-formats/src/gfx.rs (1412 lines)
  - crates/larp-formats/src/abc.rs (578 lines)
lines: 1990
tags: [audit, audit/larp-formats, topic/ui, topic/button-prompts]
aliases: [GFx, Scaleform, SWF, UI movie, button icons, key caps, PlayStation prompts, ActionScript 3, AS3 bytecode, ABC, DoABC, DefineShape3, SpriteAsset, prompt icons]
---
# GFx and ABC: editing the game's Scaleform UI movies (keyboard and PlayStation button prompts)

**In one paragraph:** The title draws its menus and HUD with **Scaleform GFx**, which is Adobe Flash (SWF) inside a `GFX` wrapper. Its button prompts ("press A") are vector pictures inside one UI movie, and it only has Xbox pictures. Overproof/VODKA replaces them with keyboard key caps or PlayStation symbols. These two modules are the tools for that: `gfx.rs` reads a movie's tag list, shapes, sprites and class names, writes new solid-colour vector shapes, and builds a copy of the movie with shapes replaced or sprites duplicated; `abc.rs` writes the tiny bit of ActionScript 3 bytecode (ABC) the copied sprites need so the game's scripts can create them by class name. The logic that decides *what* to draw lives in larp-game's prompts module.

## At a glance
| | |
|---|---|
| Job | Parse uncompressed GFx movies; write `DefineShape3` shapes; rebuild movies with replaced shapes or added sprite copies; emit AS3 bytecode for `SpriteAsset` subclasses. |
| Runs on | Whatever thread loads the icon movie (a file-read hook in larp-game). Once per load of the icon movie, not per frame. |
| Hot path? | No. Runs when the UI movie is loaded (and again after a device change, per `crates/larp-game/src/prompts.rs:10-12`). |
| Depends on | std only. |
| Used by | [[larp-game - prompts]] (`crates/larp-game/src/prompts.rs:22-25`, `prompts/font.rs:14`, `prompts/hook.rs:22`, `prompts/playstation.rs:21`). |

## How it works

### GFx movies (`gfx.rs`)
- **Header:** `GFX`, a version byte, and the movie's total length (`HEADER_BYTES = 8`, `gfx.rs:46-47`). `names_movie` accepts only uncompressed `GFX` (not `CFX`) whose length field equals the file length (`gfx.rs:275-281`).
- **Frame rectangle:** a 5-bit field width then four fields; the first tag starts after it plus 4 bytes of frame rate/count (`Movie::parse`, `gfx.rs:298-318`).
- **Tags** (`tags`, `gfx.rs:201-230`): each tag header is 16 bits: code in the top 10, length in the low 6; length 0x3F means a 32-bit length follows (`LONG_TAG`, `gfx.rs:36`). Every tag must fit inside the range; the walk stops at the End tag but the whole range is still checked (`gfx.rs:202-205`, credited to bug #1397).
- **Placements** (`placements`, `gfx.rs:234-272`): turns `PlaceObject`, `PlaceObject2`, `RemoveObject(2)` into `Change::Place/Mask/Replace/Modify/Remove`, frame by frame; `PlaceObject3` is recorded as `Unread` (`gfx.rs:259`).
- **Read API on `Movie`:** `shape_counts` (how many `DefineShape3` define each id), `shape_look` (bounds and first solid fill colour of a shape defined once, `gfx.rs:337-345`, `look`, `gfx.rs:579-613`), `defines_buttons` (`gfx.rs:350-354`), `timeline`, `sprites` (`gfx.rs:367-377`), `classes` from `SymbolClass` (`gfx.rs:382-388`).
- **Writing shapes** (`shape`, `gfx.rs:659-746`): turns closed contours of lines and quadratic curves (in twips, 1/20 pixel) into a `DefineShape3` body with one solid RGBA fill. Bounds and coordinates are packed MSB-first at the minimum bit width (`Bits`, `field_bits`, `gfx.rs:616-648`). Refuses open contours and coordinates or edges that do not fit (31-bit fields, 17-bit edge deltas: `WIDEST_FIELD_BITS`, `WIDEST_EDGE_BITS`, `gfx.rs:49-51`). Holes are contours drawn the other way round.
- **Replacing shapes** (`Movie::replace_shapes`, `gfx.rs:394-420`): copies every tag, swapping in a new body for each named shape id (each id must be defined exactly once and replaced once), then fixes the header length.
- **Copying sprites** (`Movie::with_sprite_copies`, `gfx.rs:466-540`): for each requested sprite, copies it and every shape it places under fresh character ids above the highest id in use, including ids only named by import/export tables (`highest_character`, `gfx.rs:432-454`). Refuses sprites that place anything but once-defined shapes, use `PlaceObject3`, or buttons. Adds `ExportAssets`, `DoABC` (the bytecode from `abc.rs`) and `SymbolClass` tags before the first `ShowFrame` (or End), and fixes the length.

### AS3 bytecode (`abc.rs`)
- `put_u30` (`abc.rs:14-24`): ABC's variable-length integer.
- `Code` (`abc.rs:28-160`): a builder for the handful of AVM2 opcodes needed (getlocal, pushscope, constructsuper, newclass, getlex, ...), using short forms where they exist.
- `Abc` (`abc.rs:195-415`): pools strings, namespaces and QNames (each deduplicated, index 0 implied, `index_of`, `abc.rs:203-213`); `class` defines a sealed class with constructor, slots and methods, at scope depths that match how the title's own movies were compiled (`abc.rs:253-292`, module doc `abc.rs:5-11`); `do_abc` writes the whole `DoABC` tag body: version 46.16, constant pools, method signatures, instances, classes, one script per class, and method bodies (`abc.rs:297-414`).
- `sprite_asset` (`abc.rs:442-453`) defines `package.Name` as an empty subclass of Flex's `mx.core.SpriteAsset` with the 7-class ancestry `SPRITE_ASSET_ANCESTRY` (`abc.rs:418-426`), exactly like the title's icon movie defines its own icon classes.

## File by file
- **`crates/larp-formats/src/gfx.rs`** (1412 lines). 1-52: tag codes and constants. 53-176: point/edge/contour/placement types. 178-272: tag and placement parsing. 274-541: `Movie` (parse, read API, replace, copy). 543-613: `SpriteCopy`, `tag_bytes`, `ShapeLook`, `look`. 615-746: bit writer and `shape`. 748-1412: tests for short/long tags, out-of-range and truncated tags, refusing non-movies, shape replacement, shape looks (solid, gradient, long fill count), placements per frame, sprite copies (ids, refusals, imports/exports reserving ids), class tables, exact bytes of written triangles and curves, contour flags, buttons, empty shapes, too-long edges and open contours.
- **`crates/larp-formats/src/abc.rs`** (578 lines). 1-160: `put_u30`, `Code`. 162-415: `Abc` builder and `do_abc` writer. 417-454: `SpriteAsset` ancestry and `sprite_asset`. 456-578: tests checking exact bytes against the title's compiled form (stack, locals, scope depths) and a full class with slot and method.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `Movie::parse` | `gfx.rs:298` | Lists a movie's top-level tags. |
| `Movie::shape_look` | `gfx.rs:337` | Bounds and solid colour of a shape. |
| `Movie::sprites` / `timeline` / `classes` | `gfx.rs:359-388` | Read sprites, placements, class names. |
| `Movie::replace_shapes` | `gfx.rs:394` | New movie with some shapes redrawn. |
| `Movie::with_sprite_copies` | `gfx.rs:466` | New movie with duplicated sprites under new class names. |
| `shape` | `gfx.rs:659` | Writes a solid-fill `DefineShape3`. |
| `Abc::sprite_asset` / `do_abc` | `abc.rs:442`, `:297` | AS3 classes for the copies. |

## Settings and environment variables
None.

## Log messages
None. Every failure returns `None`; larp-game decides what to log.

## Performance
Linear passes over a UI movie of at most a few megabytes, with small `Vec`/`HashMap` allocations. Microseconds to low milliseconds once per movie load. No effect on frame rate. `abc.rs`'s pool lookup (`index_of`) is a linear search (`abc.rs:204`), fine for the handful of names used.

## Risks, bugs and oddities
- **Compressed `CFX` movies are not supported** (`gfx.rs:5-6`, `gfx.rs:277`). If a title update ships the icon movie compressed, prompts silently stay Xbox. Medium for future updates.
- `PlaceObject3` placements are not decoded (`Change::Unread`, `gfx.rs:146-147`, `gfx.rs:259`); sprites using them cannot be copied (`gfx.rs:487`). Low.
- `look` reads only the first fill style; gradient fills report no colour (`gfx.rs:601-604`). Low.
- Placement matrices and colour transforms are ignored (`gfx.rs:5-6`). Low.

## How it could be improved
1. **Support `CFX` (zlib-compressed) movies** by inflating with [[larp-deflate - libdeflate zlib decompression]] before parsing. **[stability]** Impact low-medium (future-proofing), effort small.
2. **Cache the rebuilt movie** keyed by the original movie's hash in the user cache ([[larp-pipeline - content-addressed cache]]) so it is not rebuilt each load. **[stutter]** Impact low, effort small.
3. **Follow key rebinding** (prompts do not, per `prompts.rs:10-11`) once [[larp-core - config, policy, switches and keyboard pad]] supports remapping. **[visual]** Impact medium for keyboard players, effort medium.

## Related
- [[larp-game - prompts]]
- [[larp-core - config, policy, switches and keyboard pad]] (the keyboard pad keys drawn on the caps)
- [[larp-formats - crate overview]]
