---
crate: larp-gpu
files:
  - crates/larp-gpu/src/nullviews.rs (441 lines)
  - crates/larp-gpu/src/formatviews.rs (194 lines)
  - crates/larp-gpu/src/byteviews.rs (152 lines)
  - crates/larp-gpu/src/halves.rs (189 lines)
lines: 976
tags: [audit, audit/larp-gpu, topic/descriptors, topic/views, topic/diagnostics, topic/formats]
aliases: [null views, why a view reads nothing, nullviews, format views, castable formats, R9G9B9E5, relaxed format casting, ID3D12Device10, byte offset views, ID3D12Device15, TryCreateShaderResourceView, D3D12_OPTIONS22, 4 GiB buffer view, halves, 16-bit halves, R16 UINT twin, unsigned twin]
---
# View helpers: null-view diagnostics, format casts, byte-offset buffer views, 16-bit halves

**In one paragraph:** Four small helpers used when [[larp-gpu - descriptor host (host view heaps)]] builds PC descriptors. `nullviews.rs` is a diagnostics counter that explains *why* a view ended up "null" (reads zeros), grouped by shader. `formatviews.rs` lets a texture the game writes as `R32_UINT` be read as packed light `R9G9B9E5` through the same memory, by making the PC texture "castable" between formats. `byteviews.rs` creates buffer views by byte offset on new Windows runtimes, because Microsoft's runtime crashes the device for a normal buffer view that ends past 4 GiB. `halves.rs` swaps 16-bit float or signed buffer views for unsigned ones when a translated shader moves raw 16-bit values through them.

## At a glance
| | |
|---|---|
| Job | Explain null views; cast-format texture views; safe buffer views by byte offset; unsigned twins for 16-bit buffers |
| Runs on | Recording threads and game threads, wherever views are made |
| Hot path? | `byteviews::srv` yes (every buffer view made); `halves::looked` per half place at binds; `nullviews` and `formatviews` counters are cheap, their reports are diagnostics |
| Depends on | `crate::host` (device, `format_casting`), `crate::resource`, `crate::descriptor`, `larp_shader::emit` |
| Used by | [[larp-gpu - descriptor host (host view heaps)]], [[larp-gpu - descriptor stage (staged views)]], `crate::draw`, `crate::resource`, `crate::texture` |

## How it works

### nullviews.rs (diagnostics)
- Reason codes for a **placed texture view** reading nothing: no registry entry, another description, address 0, refused by host, not yet copied, at an object's memory with no resource / no host texture / refused, a mip handle before its texture (`crates/larp-gpu/src/nullviews.rs:34-42`). Buffer reasons 10-20 come from `descriptor::host::buffer_null` (`:43-75`).
- Paths that made the view: title slot as written, title slot for a draw, a list's view, a root view (`:82-92`).
- Thread-local state: the last reason (`MADE`), and per stage bind the null entries seen (`STAGE`, `BUFFER_STAGE`, `MISMATCH_STAGE`) (`:96-107`).
- `begin`/`note`/`end` bracket each stage bind (`:161-330`); `end` adds counts per program ("stage hash") and logs the first 64 placed-texture nulls in full (3 per program).
- `line` (`:333-441`) prints per-frame counts by reason and the top 16 programs, buffer views by how they were made (structured-as-raw by shift, typed, etc., `BUFFER_HOW`, `:228-249`), and root views made null.

### formatviews.rs (castable textures)
- The game packs light as `R9G9B9E5` into `R32_UINT` textures with compute shaders and reads them through views placed at the same address (`crates/larp-gpu/src/formatviews.rs:1-10`). The only pair is (42, 67) = R32_UINT written, R9G9B9E5 read (`CASTS`, `:22`).
- `casting()` (`:27-41`) asks the host once for `ID3D12Device10` plus relaxed format casting and logs the answer.
- `casts_for` (`:54-68`) gives the extra formats a host texture is made castable to: the pair table for writable, non-depth, single-sample textures, plus the game's own castable list.
- Without host support the view gets a texture of its own, **copied into** from the written one (`crate::texture::alias`), which costs a copy per use (`:8-10`; counted as `N::Copies`).
- Counters (`N`, `:72-104`) and a diagnostics report (`:154-194`).

### byteviews.rs (buffer views past 4 GiB)
- Measured: on D3D12Core 10.0.26100.9278 and Agility SDK 1.620.2, a buffer SRV ending past the first 4 GiB of a buffer **removes the device**, even without the debug layer; a raw view ending at 0xFFFFFFC0 is accepted, at 0xFFFFFFF0 refused (`crates/larp-gpu/src/byteviews.rs:3-12`).
- `by_offset` (`:65-102`) asks once for `D3D12_OPTIONS22.CreateByteOffsetViewsSupported` and `ID3D12Device15`, logs the result, and finds `TryCreateShaderResourceView` by its vtable position (after `ID3D12Device14`'s methods plus 2, `:92-98`).
- `srv` (`:109-152`): if available, makes the view with dimension `BUFFER_BYTE_OFFSET` (byte offset and size); a refusal returns an error instead of removing the device, logged once and **the slot is left as it was**. Otherwise the normal by-element call is used (also on vkd3d-proton).

### halves.rs (16-bit values moved as integers)
- Some translated shaders move 16-bit halves through buffer views as unsigned integers (`larp_shader` `half_views`) (`crates/larp-gpu/src/halves.rs:1-9`).
- `twin` (`:54-63`) rewrites a 16-bit float or signed typed buffer view (formats 10/14, 34/38, 54/59) as the unsigned format of the same layout (12, 36, 57), made in a single slot of the stage's list; the game's own slot is unchanged.
- `looked` (`:69-92`) is called per half place: unsigned views are used as they are, others get a twin, anything else warns once that values move unconverted.
- `translated` (`:111-126`) logs each program that uses half places.

## File by file
- **`nullviews.rs`**: reason codes, per-bind collection and the periodic report for null placed-texture and buffer views. No tests.
- **`formatviews.rs`**: the format pair table, host capability check, castable list, counters and report. No tests.
- **`byteviews.rs`**: byte-offset buffer SRV creation through `ID3D12Device15`, with fallback. No tests.
- **`halves.rs`**: unsigned twins for 16-bit buffer views and their counters. No tests.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `nullviews::made` / `made_null` / `last` | `nullviews.rs:119`, `:126`, `:144` | Record and read why the last view is null |
| `nullviews::note` / `end` / `line` | `nullviews.rs:174`, `:268`, `:333` | Per-bind counting and report |
| `formatviews::casting` | `formatviews.rs:27` | Host device for castable textures |
| `formatviews::casts_for` / `pair` | `formatviews.rs:54`, `:44` | Which formats to make castable |
| `byteviews::srv` | `byteviews.rs:109` | Buffer SRV by byte offset or by element |
| `halves::twin` / `looked` | `halves.rs:54`, `:69` | Unsigned twin of a 16-bit view |

## Settings and environment variables
None read directly. Constants: `CASTS = [(42, 67)]` (`formatviews.rs:22`); half format map (`halves.rs:35-45`); nullviews logs at most 64 placed-texture lines, 3 per program (`nullviews.rs:295-296`).

## Log messages
- `format views: a texture shaders write in a format the pair table casts is made castable...` (info, once): whether the PC supports relaxed casting (`relaxed_format_casting`, `device10`). If false, packed-light textures are copied each use.
- `buffer views by byte offset (ID3D12Device15, D3D12_OPTIONS22): ...` (info, once): `supported=false` means views past 4 GiB rely on buffers being smaller.
- `buffer view by byte offset: refused, its slot is left as it was` (warn once).
- `16-bit halves: a program moves them as unsigned integers through a view that is no 16-bit float, signed or unsigned buffer view...` (warn once): values may be wrong where the console converts.
- `16-bit halves: the shader moves them through table views as unsigned integers` (debug, per program).
- Diagnostics only: `placed texture view: a draw reads one made null` (warn, first 64), and the report lines `placed texture views draws read as null...`, `buffer views stages read as null...`, `buffer views made per frame, by how...`, `format views: ...`, `halves through 16-bit views: ...`.

## Performance
- `byteviews::srv` adds one cached lookup and an indirect call per buffer view; negligible.
- Without relaxed format casting, every use of the packed-light view needs a GPU texture copy (`crate::texture::alias`): extra GPU time on a GPU-limited card. The RTX 2070 with a current driver and Agility SDK likely supports relaxed casting **(unsure)**; the info line tells.
- `nullviews` uses thread-locals and short global mutexes at each stage bind end only when entries were null; release builds call it only through `cfg(feature = "diagnostics")` paths in other files **(unsure for every call site)**.

## Risks, bugs and oddities
- **Refused byte-offset view leaves a stale descriptor** (`byteviews.rs:138-151`): the caller then publishes and treats the slot as made, possibly pointing at a resource being retired. Confidence low-medium; rare.
- **Vtable index computed from struct size** (`byteviews.rs:95`): correct only if the `windows` crate's `ID3D12Device14_Vtbl` matches the SDK; a crate update with a different layout would call the wrong method. Confidence low.
- **Only one cast pair** (`formatviews.rs:22`): other packed formats the game might use are copied, not cast.
- **Halves fallback moves bits unconverted** (`halves.rs:94-107`): where the console would convert, results can differ visually.

## How it could be improved
1. **Write a null view when the byte-offset view is refused** [stability]. Impact low, effort small.
2. **Check the vtable index at runtime** [stability]: compare against a known method or use the `windows` crate's `ID3D12Device15` binding when available. Impact low, effort small.
3. **Report alias copies per frame in release builds** [low-end]: if relaxed casting is missing on a PC, the owner would see the extra GPU copies. Impact low-medium, effort small.
4. **Extend `CASTS` from data** [visual]: log every placed-view format pair that falls back to a copy so more pairs can be added. Impact low, effort small.

## Related
- [[larp-gpu - descriptor host (host view heaps)]]
- [[larp-gpu - descriptor stage (staged views)]]
- [[larp-gpu - resource]], [[larp-gpu - texture]], [[larp-gpu - draw]]
