---
crate: larp-gpu
files:
  - crates/larp-gpu/src/resource.rs (3627 lines)
  - crates/larp-gpu/src/resource/texture_at_cache.rs (131 lines)
lines: 3758
tags: [audit, audit/larp-gpu, topic/textures, topic/resources, topic/vram, topic/d3d12]
aliases: [resources, heaps, CreateCommittedResource, CreatePlacedResource, create_at_address, device 0x428, device 0x3f8, device 0x230, host copy, HostTexture, lazy host texture, first use, depth twin, colour twin, stand-in format, R9G9B9E5, B5G5R5A1, B4G4R4A4, target_format, placed textures, texture_at, PLACED_TEXTURES, LARP_TEXTURE_AT_CACHE, GetCopyableFootprints, GetResourceAllocationInfo, census, alias_of, cast_at, texture events]
---
# Resources: the game's heaps, buffers and textures, and their copies on the GPU

**In one paragraph:** The game creates "resources" (buffers and textures) and "heaps" through D3D12-like device calls. Because on the console the GPU reads normal memory, this file gives every resource **PC memory at the same address the game sees** (a buffer's GPU address is its CPU address). Textures additionally get a **host copy**: a real D3D12 texture in VRAM, made only on **first use** (the game had created 3,871 textures, 9.2 GB, before the first world frame, `resource.rs:1182-1187`). It also translates formats PC cards cannot render to (16-bit colour, R9G9B9E5), makes colour "twins" for depth textures that shaders also write, answers size queries (footprints, allocation info), and creates textures for views the game placed straight into memory. On an 8 GB card at 96% VRAM, *which host textures exist and for how long* matters most.

## At a glance
| | |
|---|---|
| Job | Implement heap/resource device methods; size calculations; lazy host textures; format stand-ins; depth twins; placed-view textures; Map/Unmap hooks; census for the memory line |
| Runs on | Game threads creating/releasing resources; recording threads (first use makes the host copy); Map/Unmap on game threads |
| Hot path? | `hosted()` on every use is a lock-free `OnceLock` read once made; first use creates a VRAM texture (driver call) on the recording thread |
| Depends on | [[larp-gpu - host (submission and presents)]] (device, `retire`, `name`, `note_texture`), [[larp-gpu - barriers]], [[larp-gpu - texevents]], [[larp-gpu - formatviews]], [[larp-gpu - poolheap]], [[larp-gpu - texheap]], [[larp-gpu - residency]], [[larp-gpu - mips]], [[larp-gpu - shadow]], [[larp-gpu - descriptor]], `larp_formats::texture` (console layouts) |
| Used by | The device object (method tables), [[larp-gpu - descriptor]], [[larp-gpu - list]], [[larp-gpu - draw]], [[larp-gpu - texevents]], [[larp-gpu - copyback (GPU-written data the CPU reads)]], [[larp-gpu - copystat (diagnostic copy and frame statistics)]] (`census`) |

## How it works

### 1. Sizes and layouts
- `element(format)` bytes per element and block width for DXGI formats including console additions 116-120, 189-191 (`resource.rs:146-159`).
- `texture_layout` builds the console layout (swizzle mode from the description's layout field or a default by kind) (`resource.rs:164-196`); `footprint` returns size/alignment from it, or a packed estimate for unknown formats (`resource.rs:202-253`).
- Device methods: `copyable_footprints` (PC rules: rows 256-byte, subresources 512-byte aligned, `resource.rs:762-814`), `allocation_info` and `allocation_info2` (method 0x360) via `place` (`resource.rs:819-921`), `custom_heap_properties` (`resource.rs:3426-3454`).

### 2. Memory for resources
- `Memory` (`resource.rs:924-1021`): committed resources take memory from **the game's own allocator** when the runtime named one (`use_allocator`, `resource.rs:941-943`; attributes guessed, `resource.rs:951-958`), zeroed; else our allocator with `alloc_zeroed`. Allocations of 32 MiB+ are logged.
- `create_heap` (`resource.rs:1030-1063`): a heap is zeroed PC memory.
- `Backing` (`resource.rs:1080-1092`): committed memory, placed in a heap at an offset, an address the game mapped itself, or a mip **handle** (no memory).

### 3. Creating resources
- `create_committed` / `create_committed3` (0x3f8, with castable formats) → `committed` (`resource.rs:2672-2772`).
- `create_placed` checks fit and alignment in the heap (`resource.rs:3303-3355`).
- `create_at_address` (0x428) (`resource.rs:2781-2873`): a mip handle goes to `at_handle` (`resource.rs:2892-2920`); textures in the streaming arena are counted; alias-pool members are registered with [[larp-gpu - poolheap]]; the game's own textures at addresses go into `ADDRESSED`.
- `hand_out_resource` (`resource.rs:2524-2555`): textures enter `TEXTURES`; textures the host writes enter `TARGETS_AT` by address; buffers are registered with [[larp-gpu - shadow]] unless they sit at a piece address.
- `evented_from_creation` (`resource.rs:1288-1323`): textures the game fills itself take content from its texture events ([[larp-gpu - texevents]]).

### 4. Lazy host copies (`hosted`)
`hosted(this, make)` (`resource.rs:1535-1622`): buffers have none; if made, return it (lock-free `OnceLock`); otherwise, under a per-resource mutex, call `host_texture` in the layout the game created it with, make a depth twin if needed, feed it from title memory if evented/locked, and tell [[larp-gpu - descriptor]] that waiting slots can be made. If the host refuses, it is never retried (`refused`).

`host_desc` (`resource.rs:2200-2232`) converts the description: drop console layout/flags; depth+UAV loses UAV; `pc_format`; stand-in target formats; depth formats typeless when shaders read them; sRGB+UAV typeless.

`host_texture` (`resource.rs:2246-2477`):
- Placed-view textures (no `title` list) go into a shared texture heap ([[larp-gpu - texheap]]) (`resource.rs:2297-2310`).
- Alias-pool members are placed or tiled in the pool's heap ([[larp-gpu - poolheap]]) (`resource.rs:2334-2411`).
- Otherwise `CreateCommittedResource3` with enhanced-barrier layout and castable formats (`resource.rs:2412-2428`).
- Read-only textures are created **not resident** and handed to a paging queue so creation does not wait for paging on the game thread ([[larp-gpu - residency]], `LARP_ASYNC_RESIDENT`, `resource.rs:2335-2343`, `2451-2461`). Retries without that flag or without castable formats if refused.

### 5. Format stand-ins
`target_format` (`resource.rs:284-325`): if the card refuses render-target + typed-UAV for B5G5R5A1 (86) or B4G4R4A4 (115), RGBA8 (28) stands in; for R9G9B9E5 (67), RGBA16F (10). NVIDIA refuses these, so on the owner's RTX 2070 these targets take **2x the memory** (2 → 4 bytes, 4 → 8 bytes per pixel). Copies between a stand-in target and a title-filled 16-bit texture are skipped (`resource.rs:281-283`, `stands_in`).

### 6. Depth twins
A depth texture the game also writes as UAV (shadow maps, tiled lighting) gets a **colour twin** in the same typeless family (R16/R32), or for depth+stencil an R8 stencil twin, a depth-plane twin and a copy buffer (`Twin`, `twin_texture`, `resource.rs:369-585`). Twins are committed textures made **with the depth texture**, whether or not anything ever asks for them; the census counts twins never asked for (`resource.rs:1691-1697`, `1818-1821`).

### 7. Views placed in memory (`texture_at`)
The game places views straight into memory without a resource (device 0x230, streamed and interface textures). `texture_at(address, desc)` (`resource.rs:3226-3252`) finds or creates a resource for each (address, description), with padding words cleared from the key (`placed_desc_key`, `resource.rs:3176-3181`). These go into `PLACED_TEXTURES`, **kept for the run** (`resource.rs:3133-3140`). `alias_of` and `cast_at` (`resource.rs:1372-1458`) make a view in another format show the texture the GPU actually wrote at that address (the sky/light probe R9G9B9E5 packing that used to come out black, `resource.rs:1355-1368`). `placed_desc_from`, `placed_bytes_from`, `first_mip` handle streamed textures whose low mips are missing (`resource.rs:3077-3222`).

`texture_at_cache.rs`: with `LARP_TEXTURE_AT_CACHE=1`, a per-thread map (up to 16,384 entries, cleared when full) remembers `texture_at` answers so threads skip the global `PLACED_TEXTURES` mutex (`texture_at_cache.rs:23-57`). Safe because entries are never removed from the table (`texture_at_cache.rs:5-8`).

### 8. Map / Unmap / GPU address
- `map` (`resource.rs:3370-3406`): handle objects return the handle; buffers at a piece address return the PC system copy; textures notify [[larp-gpu - texevents]] and a read lock of a GPU-written texture returns its readback buffer ([[larp-gpu - copyback (GPU-written data the CPU reads)]]).
- `unmap` (`resource.rs:3410-3414`): a texture's Unmap is a content event.
- `gpu_address` returns the memory address (warns once in diagnostics if above 40 bits) (`resource.rs:3456-3478`).

### 9. Release
`Drop for Resource` (`resource.rs:2590-2670`): removes from tables, retires the host copy and twin (a running submission may still read them), forgets descriptors, readback buffers, shadows, mip handles. `HostTexture::drop` calls `host::invalidate_target_views()` each time (`resource.rs:2048-2063`).

### 10. Layout tracking
`HostTexture::layouts`/`stated`/`layout_of` (`resource.rs:1928-1989`) track each subresource's layout after submitted lists, used by barriers.

## File by file
- **`resource.rs`** (3627 lines): interfaces/IIDs and structs (1-137); formats and layouts (138-325); stand-ins, depth twins, families, view formats (327-662); footprints and size methods (664-921); memory and heaps (923-1100); `Resource`, `HostTexture`, `Hosted`, creation kinds, events (1102-1330); tables `TEXTURES`, `TARGETS_AT`, alias/cast lookups (1332-1530); `hosted` and host-copy accessors (1533-2190); `host_desc`, `host_texture` (2198-2477); creation/release methods (2479-2920); `ADDRESSED`, `textures_at`, `object_at`, placed-texture helpers, `texture_at` (2922-3301); `create_placed`, method tables (3303-3520); tests (3522-3627): volume upload detiling into a rebased host texture, retained volume levels match in both streaming directions, explicit full chains and array layers survive rebasing.
- **`resource/texture_at_cache.rs`** (131 lines): the opt-in per-thread cache and tests (opt-in parsing; hits, retries on failure, keys by address and description; nested lookups and the 16,384 bound).

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `hosted` | `resource.rs:1535` | Lazy host copy and twin |
| `host_texture` / `host_desc` | `resource.rs:2246` / `2200` | Make the VRAM texture |
| `target_format` | `resource.rs:284` | Stand-in formats |
| `twin_texture` | `resource.rs:455` | Depth twins |
| `texture_at` / `texture_at_table` | `resource.rs:3226` / `3256` | Resources for placed views |
| `alias_of` / `cast_at` | `resource.rs:1372` / `1431` | Show the written texture through another format |
| `create_committed` / `create_placed` / `create_at_address` | `resource.rs:2672` / `3303` / `2781` | Device creation methods |
| `copyable_footprints` / `allocation_info` | `resource.rs:762` / `819` | Size queries |
| `map` / `unmap` | `resource.rs:3370` / `3410` | Lock hooks |
| `census` | `resource.rs:1710` | Diagnostics texture census |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `LARP_TEXTURE_AT_CACHE` | off | `1`/`on`/`true`: per-thread cache for placed-view lookups | `texture_at_cache.rs:25` |
| `LARP_ASYNC_RESIDENT` | (see [[larp-gpu - residency]]) | Read-only textures created not resident and made resident on a paging queue | referenced `resource.rs:2335-2338` |
| Cache `LIMIT` | 16,384 per thread | Cleared when full | `texture_at_cache.rs:29` |

## Log messages
- `heaps: the title makes one` (debug, `resource.rs:1040-1045`).
- `memory for the title from our allocator (a heap or a descriptor heap)` (debug, 32 MiB+, `resource.rs:1003`).
- `formats: the host does not render to this one: another stands in (28: 8-bit RGBA, 10: 16-bit float RGBA)` (debug, `resource.rs:312-316`): expected on NVIDIA.
- `no colour twin for a depth texture` / `no twin for a depth plane` (warn, `resource.rs:503`, `565`).
- `depth textures: one with unordered access made` (debug, `resource.rs:1590-1595`).
- `a texture of the alias pool could not be placed in the pool's heap: committed instead ...` (warn once, `resource.rs:2401-2407`).
- `format views: the host refused a castable texture; ...` (warn once, `resource.rs:2440-2446`).
- `no host texture` (warn, `resource.rs:2473`): the texture will be missing on screen.
- `no footprint for this resource` / `no size for this resource` / `placed resource does not fit` (warn, `resource.rs:808`, `893`, `2703`, `3329`).
- `a title texture was released while a list not yet reset ... holds its host copy` (debug, diagnostics, `resource.rs:2635-2640`).
- `a GPU address above 40 bits` (warn once, diagnostics, `resource.rs:3474`).

## Performance
- **First use creates a VRAM texture on the recording thread** (`hosted` → `CreateCommittedResource3`): a driver call that can take milliseconds, a likely contributor to hitches when new areas appear. The not-resident path moves paging off this thread.
- `host_bytes` calls `GetResourceAllocationInfo` per texture (`resource.rs:1869-1875`), `shape_of` a `CheckFeatureSupport` (`resource.rs:2067-2091`).
- `host_copy_stated` holds the global `TEXTURES` mutex while it may create a host texture (`resource.rs:1631-1637`), blocking resource releases and census.
- `texture_at_table` holds the global `PLACED_TEXTURES` mutex through resource creation (`resource.rs:3256-3301`); the opt-in cache avoids it on hits.
- Committed memory is zero-filled at creation (`resource.rs:973`): CPU time for big resources.
- **VRAM**: stand-in targets double their bytes; twins are made eagerly; placed-view textures and their host copies live for the run.

## Risks, bugs and oddities
1. **Placed-view textures never released** (medium-high). Entries are never removed from `PLACED_TEXTURES` (only inserted, `resource.rs:3279`), so their `Resource` never drops, and a host copy (`made`) is taken only in `Drop for Resource` (`resource.rs:2622`). Once made, such a VRAM texture stays for the run. The memory line's estimate "host copies of placed textures whose title memory is not mapped any more" measures this (`resource.rs:1758-1768`). On an 8 GB card this may feed the 96% VRAM use (unsure how large it is in practice; check that line in a diagnostics build).
2. **Eager depth twins** (medium). Twins (colour, plane, through buffer) are created with the depth texture (`resource.rs:1585`) even if never used; the census counts unused ones.
3. **Stand-in formats double memory** for 16-bit and R9G9B9E5 targets on NVIDIA (high, by design).
4. **Invalidate target views on every host texture drop** (low-medium, unsure of cost): `HostTexture::drop` calls `host::invalidate_target_views()` for any texture (`resource.rs:2051`).
5. Driver calls under global mutexes (see Performance).
6. `resource_attributes` guesses the console's page size and memory type (`resource.rs:949-950`).

## How it could be improved
1. **Release host copies of placed-view textures whose memory is gone** (no descriptor slot shows them, title memory unmapped): retire the host copy and clear `made` (needs `made` to become resettable, and the cache stays valid since the resource identity stays). **[low-end] [pop-in]** Impact: potentially high VRAM on 8 GB. Effort: medium-large.
2. **Make depth twins lazily** on the first UAV view or UAV barrier. **[low-end]** Impact: medium VRAM (shadow maps are large). Effort: medium.
3. **Pre-create host textures off the recording thread** (a worker that makes host copies for textures the game just created/streamed, before first use). **[stutter] [pop-in]** Impact: medium-high. Effort: medium.
4. **Turn `LARP_TEXTURE_AT_CACHE` on by default** after testing: it removes a global lock from a frequent path. **[stutter]** Impact: low-medium. Effort: small.
5. **Do not hold `TEXTURES` while creating** in `host_copy_stated` (pin the resource with `held_texture`, then create). **[stutter]** Impact: low. Effort: small.
6. **Consider R11G11B10F instead of RGBA16F for R9G9B9E5 targets** where precision allows (4 instead of 8 bytes). **[low-end] [visual]** Impact: low-medium. Effort: small (needs visual check).

## Related
- [[larp-gpu - texevents]]
- [[larp-gpu - texheap]]
- [[larp-gpu - poolheap]]
- [[larp-gpu - residency]]
- [[larp-gpu - formatviews]]
- [[larp-gpu - mips]]
- [[larp-gpu - copyback (GPU-written data the CPU reads)]]
- [[larp-gpu - barriers]]
