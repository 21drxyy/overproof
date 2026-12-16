---
crate: larp-formats
files:
  - crates/larp-formats/src/lib.rs (12 lines)
  - crates/larp-formats/Cargo.toml (14 lines)
lines: 26
tags: [audit, audit/larp-formats, topic/overview]
aliases: [larp-formats, larp_formats, data formats crate]
---
# larp-formats: the console's data formats (overview)

**In one paragraph:** `larp-formats` is a library of pure "bytes in, bytes out" decoders and layout calculators for formats every Xbox Series title uses: the GPU's tiled texture layouts, BCPack-compressed textures, XMA2 audio, and Scaleform GFx UI movies with their ActionScript 3 bytecode. Nothing in it opens files, talks to the GPU, or logs; the runtime crates (larp-gpu, larp-hle, larp-game) call it.

## At a glance
| | |
|---|---|
| Job | Declare the crate's modules and its one dependency. |
| Runs on | n/a (library). |
| Hot path? | Its `texture` and `bcpack` modules are on the texture streaming path; see their notes. |
| Depends on | `fast-bcpack =0.2.0` only (`Cargo.toml:10-11`, version pinned at workspace `Cargo.toml:30`). |
| Used by | [[larp-gpu - mips]], [[larp-gpu - texture]], [[larp-hle - dstorage]], [[larp-hle - audio]], [[larp-hle - xg]], [[larp-game - prompts]]. |

## How it works
- `lib.rs:8-12` declares five public modules: `abc`, `bcpack`, `gfx`, `texture`, `xma`.
- The crate doc (`lib.rs:1-6`) is out of date: it lists BCPack and audio codecs as "Planned" though both exist, and mentions zlib streams, which actually live in [[larp-deflate - libdeflate zlib decompression]].
- `Cargo.toml` takes version, edition, licence and lints from the workspace (`Cargo.toml:4-8`, `Cargo.toml:13-14`).

## File by file
- **`crates/larp-formats/src/lib.rs`** (12 lines): crate doc and module list.
- **`crates/larp-formats/Cargo.toml`** (14 lines): package metadata, `fast-bcpack` dependency, workspace lints.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `abc` | `lib.rs:8` | AS3 bytecode writer, see [[larp-formats - gfx and abc (Scaleform UI movies and button prompts)]]. |
| `bcpack` | `lib.rs:9` | BCPack decode, see [[larp-formats - BCPack (texture unpacking)]]. |
| `gfx` | `lib.rs:10` | Scaleform movies. |
| `texture` | `lib.rs:11` | Tiled layouts, see [[larp-formats - texture (GPU tiled layouts and detile)]]. |
| `xma` | `lib.rs:12` | XMA2 audio, see [[larp-formats - xma (XMA2 audio decoder)]]. |

## Settings and environment variables
None in these two files. The modules read `LARP_BCPACK_OLD_BC7` and `LARP_XMA_SIMD` (see their notes).

## Log messages
None.

## Performance
Not applicable here.

## Risks, bugs and oddities
- Stale crate documentation (`lib.rs:3-6`). Confidence high, impact low.

## How it could be improved
1. Update the crate doc to list what exists and point to fast-bcpack for real BCPack decoding. **[maintainability]** Impact low, effort small.

## Related
- [[larp-formats - texture (GPU tiled layouts and detile)]]
- [[larp-formats - BCPack (texture unpacking)]]
- [[larp-formats - BCPack reference decoder]]
- [[larp-formats - xma (XMA2 audio decoder)]]
- [[larp-formats - gfx and abc (Scaleform UI movies and button prompts)]]
