---
crate: larp-gpu
files:
  - crates/larp-gpu/src/texture.rs (695 lines)
  - crates/larp-gpu/src/texlevels.rs (329 lines)
lines: 1024
tags: [audit, audit/larp-gpu, topic/texture-streaming, topic/diagnostics]
aliases: [texture.rs, alias copy, aliased textures, LARP_ALIAS_DIRECT, CopyResource, detile_into, mapped_bytes, QueryWorkingSetEx, host_written, texlevels, textures lacking levels, slots made at once, garbage textures diagnostics]
---
# Texture helpers (alias copies, detiling, page checks) and missing-level diagnostics

**In one paragraph:** `texture.rs` holds small shared pieces used by the texture event code: the copy that keeps a texture view the game placed "in another format" over memory the host GPU wrote in step with that texture (an **alias copy**), the flag for textures the host GPU wrote, the CPU detile loop, and fast checks of whether title memory pages are present. `texlevels.rs` is diagnostics only: it names the textures that were drawn while lacking levels (zeros/black or blurrier than asked) and counts slots switched before their texture's copy ran (the "garbage flash" bug class).

## At a glance
| | |
|---|---|
| Job | Alias copies, host-written tracking, CPU detile of parts, committed/mapped page checks; diagnostic counts of bad binds |
| Runs on | Recording threads (alias), any texture reader (detile, page checks), submission thread (texlevels report) |
| Hot path? | `detile_into` and `mapped_bytes` yes; alias copies per list use; texlevels counts per bind (cheap atomics) |
| Depends on | `crate::resource`, `crate::list`, `crate::host`, `larp_formats` |
| Used by | [[larp-gpu - texevents (placed textures and texture events)]], [[larp-gpu - mips (streamed mip handles and kept textures)]], `crate::draw`, `crate::descriptor` |

## How it works

### Alias copies (`texture.rs:121-393`)
A view the game placed in another format over a texture the host writes cannot share memory on a PC. `alias(list, placed, source)` copies the source into the view's own host texture the first time a list reads the view, and again after the list wrote the source (`:287-297`).
- **Direct** (`LARP_ALIAS_DIRECT`, default on, `:30-42`): if both textures have the same size, levels, samples and the same typeless format family (`dxgi_typeless_family` `:50-119`, `direct_copy_compatible` `:122-133`), one `CopyResource` GPU to GPU (`:300-310`).
- **Through a buffer** otherwise: footprints of both must match byte for byte (`:248-256`); up to 54 parts (`ALIAS_PARTS` `:156`); copies texture -> buffer -> texture with three barriers (`:373-390`). The buffer is a UAV buffer in the textures pool.
- Plans are cached per placed view (`THROUGH` `:164`) and dropped on release (`forget` `:464-473`).

### Host-written textures (`:395-473`)
`host_written` flags a resource the host GPU wrote by copy or resolve (its title memory is stale). Diagnostics map where such memory is, and `placed_in_host_written` logs (first 200) views placed into such memory.

### CPU detile (`detile_into`, `:553-567`)
For each `Part` (level, slice, footprint, rows) the layout library reorders tiled bytes into upload memory at the footprint's offset. One failure is logged once and the whole call returns false.

### Page presence checks (`:569-695`)
- `committed` / `readable` (`:571-632`): uses `QueryWorkingSetEx` for up to 256 pages per call, falling back to a one-byte safe read. The comment (`:579-585`) records that `VirtualQuery` took 8.8 ms per call in the game's 1.1 GB block, 208-264 ms a frame.
- `mapped_bytes` (`:640-695`): how much of a texture's memory has arrived, probing one page per **64 KiB block** (comment `:651-657`: per-page probing cost 90-160 ms a frame for 1,663 half-arrived textures). Used by `LARP_FILLED_LEVELS`.

### Diagnostics in texture.rs
`used` / `unfed_line` (`:478-528`, diagnostics builds): uses of a texture that no event or GPU copy ever fed (its host copy holds zeros), named per description (first 64).

### texlevels.rs
- `bound(kind, clamped, ...)` (`texlevels.rs:94-110`): every stage bind of a registry texture or fed object is counted as "all there", "first copy not drained", "no bytes ever copied", "pages of a viewed level not there", "fed", "fed, pages missing", or "viewed finer than held" (clamped). Lacking or clamped binds are kept per texture.
- `exposed` (`:163-198`): a slot made at once (or held) while a list that may run before the new copy was unfinished, by class; if a list of an unfinished submission had bound it, the first 16 are warned as "a draw read the texture before its bytes".
- `bind` / `reset` / `submitted` / `in_flight` (`:211-248`): track which lists bound which title slots and in which submission.
- `report` (`:251-329`): two debug lines per report, with the 16 most-bound lacking textures.

## File by file
- **`texture.rs`**: alias copies, host-written flags, detile loop, page probes, unfed-use diagnostics. No tests.
- **`texlevels.rs`**: diagnostic counters and report lines described above. No tests.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `alias` | `texture.rs:176` | keep an aliased view up to date |
| `direct_copy_compatible` | `texture.rs:122` | direct copy rule |
| `host_written` / `host_wrote` | `texture.rs:398`, `:459` | host-GPU-written flag |
| `detile_into` / `Part` | `texture.rs:553`, `:542` | CPU detile |
| `committed` / `mapped_bytes` | `texture.rs:571`, `:640` | page presence |
| `texlevels::bound` / `exposed` / `report` | `texlevels.rs:94`, `:163`, `:251` | diagnostics |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `LARP_ALIAS_DIRECT` | on (`0`/`off`/`false` disables) | direct `CopyResource` for same-family aliases | `texture.rs:34-42` |
| `ALIAS_PARTS` | 54 | most levels x layers copied through a buffer | `texture.rs:156` |
| `LARP_FILLED_LEVELS` | on | read by `texlevels` through `NEVER_READ`/`NONE_THERE` (defined in texevents) | `texlevels.rs:37-38` |

## Log messages
- `alias copies: direct texture-to-texture CopyResource (LARP_ALIAS_DIRECT)` (info, once, `texture.rs:39`).
- `alias copies: using direct CopyResource` / `alias copies: a view placed in the memory of a texture the host writes, in another format, is read from that texture by a copy on the host` (debug, per new plan, `:195-203`, `:266-275`).
- `placed textures: a view lies in the memory of a texture the host copied into ... (the first 200)` (debug, `:437-451`).
- `texture of a title event not detiled` (warn, once, `:562`): a layout the detiler rejected.
- `a texture used before any statement of the title's or copy on the card reached it ...` (debug, diagnostics, `:509-515`).
- `texture events: a slot was made at once to show a texture whose copy had not run, and a list of a submission not finished then had bound it` (warn, first 16, `texlevels.rs:191-196`): the garbage-flash case actually happened.
- Report lines `  texture views stages bound lacking levels, per frame ...` and `  texture events per frame, slots made at once ...` (`texlevels.rs:289-328`).

## Performance
- Direct alias copies halve the bandwidth and avoid a staging buffer (`texture.rs:30-33`).
- Page probes are batched to 256 pages per kernel call and 64 KiB granularity, chosen after measured 90-264 ms frames.
- texlevels takes a mutex only for lacking or clamped binds.

## Risks, bugs and oddities
- **Direct copy of depth-family formats**: family 8 groups `D32_FLOAT` with `R32_*` (`texture.rs:85-89`) and family 10 `D16_UNORM` with `R16_*`. `CopyResource` between a depth-stencil resource and a non-depth one may be rejected by D3D12 rules **(unsure)**. Confidence low.
- **Plan cache keyed by pointer** (`THROUGH`, `:164`): if a placed view's object address is reused before `forget`, a stale plan could be used; `forget` is called at release so this should not happen. Confidence low.
- `detile_into` stops at the first failing part (`:561-564`), dropping later parts of the same call. Confidence high.

## How it could be improved
1. **Exclude depth formats from the direct family match** unless both sides are depth. **[stability]** impact low, effort small.
2. **Make texlevels' per-texture table available in release builds behind a switch**, so users without a diagnostics build can see which textures pop in. **[pop-in]** impact medium (diagnosis), effort small.

## Related
- [[larp-gpu - texevents (placed textures and texture events)]]
- [[larp-gpu - mips (streamed mip handles and kept textures)]]
- [[larp-gpu - streamed textures (overview and pop-in guide)]]
- [[larp-gpu - resource]]
