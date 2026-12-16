---
crate: larp-gpu
files:
  - crates/larp-gpu/src/descriptor/host.rs (5848 lines)
lines: 5848
tags: [audit, audit/larp-gpu, topic/descriptors, topic/views, topic/hot-path, topic/video-memory]
aliases: [host heap, HostHeap, host descriptor heap, shader-visible heap, view heap size, 1000000 views, PORTABLE_VIEWS, UNCAPPED_VIEWS, LARP_UNCAPPED_VIEWS, null slot, title_end, dynamic slots, single slots, SINGLES, STAGED, heap view, raw view shifts, slot strides, buffer views left null, neutral texture, gray placeholder, make_from, mirror, buffer_view_ok, typeless as float, twin UAV, depth UAV, sampler heap 2048]
---
# Host view heaps: turning the game's records into real PC descriptors

**In one paragraph:** The game writes small "records" into its fake descriptor heaps (see [[larp-gpu - descriptor (view records and title heaps)]]). A PC GPU needs real Direct3D 12 descriptors in a real "shader-visible heap" (an array of descriptors the GPU's shaders can index directly). This file owns that real heap (`HostHeap`): slot *i* of the host heap shows what the game wrote at slot *i* of its heap, because translated shaders compute indices into the heap themselves. After the game's slots come a null slot, 131,072 "single" slots that command lists borrow, and 262,144 "staged" slots (used by [[larp-gpu - descriptor stage (staged views)]]). The file also contains all the logic that builds a host descriptor from a console view: finding the PC copy of a buffer, converting console buffer views the PC would reject, checking texture mips and formats, depth-texture "twins", gray placeholder textures for textures not uploaded yet, and safe null descriptors. A wrong descriptor here crashes the GPU ("device removed"), so much of the code is about refusing safely.

## At a glance
| | |
|---|---|
| Job | Owns the shader-visible host view and sampler heaps; makes each host slot from its game record; allocates dynamic slots for command lists; builds every kind of host view safely |
| Runs on | Game threads (at view writes, `By::Write`), recording threads (at draws, `By::Draw` / `By::HeapPass`), the submit thread (drain, `By::Drain`) |
| Hot path? | **Yes.** `make_from` runs for table entries at binds; buffer and texture view building runs whenever a view changes or first appears |
| Depends on | [[larp-gpu - descriptor (view records and title heaps)]], [[larp-gpu - descriptor stage (staged views)]], [[larp-gpu - view helpers (nullviews, formatviews, byteviews, halves)]], `crate::shadow` (host copies of buffers), `crate::resource`, `crate::texevents`, `crate::heapfeed`, `crate::renderopt`, `crate::residency`, `crate::mip_bias`, `crate::rt`, `crate::host` |
| Used by | `crate::draw` (table lists, root views, buffer pass), `crate::memory`, `crate::loopreport`, `crate::shows`, descriptor/stage |

## How it works

### 1. Choosing the heap size and the null slot (once, before the first shader)
- `probe_view_limit` (`crates/larp-gpu/src/descriptor/host.rs:538-587`) runs once before any shader is translated, because shaders bake in the heap's last index (the game makes 25 pipelines before its view heap, `:525-531`).
- Unless running under Wine or on AMD (AMD needs `LARP_UNCAPPED_VIEWS=1`), it tries to make a heap of 2,097,152 views (`UNCAPPED_VIEWS`, `:517`; `probe_large_heap`, `:521-523`). If that fails, it uses 1,000,000 (`PORTABLE_VIEWS`, `:510`).
- The comment says **NVIDIA caps view heaps at 1,000,000** (`:532-533`). On the owner's RTX 2070 the heap is therefore expected to be 1,000,000 views **(unsure: check launcher.log for `host view heaps: hold 1000000 views`)**.
- Every computed view index in a shader is clamped to the last slot, which is null (reads zero). Without the clamp NVIDIA hung and an AMD card page-faulted on index 16,777,088 (`:532-537`).
- The layout of a view heap of `size` slots (`title_end`, `:650-652`; `LIST_SLOTS`, `:593`):
  - slots `0 .. title_end` = the game's slots, mirrored one to one;
  - `title_end` = null slot (what a list's "no view" entry points at);
  - next 131,072 = **single slots** (`SINGLES`, `:604`);
  - next 262,144 = **staged views** (`STAGED`, `:608`);
  - last slot = null.
- For 1,000,000 views, `title_end` = **606,782**; for 2,097,152 it is 1,703,934 (test at `:5566-5570`). The comment says the retail game's heap holds "a little over 1,000,000 views" (`:513-514`). So on a 1,000,000-view host, game slots from 606,782 up are **not mirrored** and read as null (`HostHeap::new`, `:754-761`, warning logged). Whether the game actually uses those high slots is not known from this file **(unsure)**; see Risks.

### 2. Making a host heap (`HostHeap::new`, `:665-901`)
- Sampler heaps: always at least 2,048 samplers (`SAMPLERS`, `:662`); extra slots hold a plain linear clamp sampler, because an index past a smaller heap faulted under vkd3d-proton (`:707-739`).
- View heaps: logs video memory right before and after creation (`:675-690`), then also creates a **CPU-only shadow heap** of the same size (`ViewShadow`, `:779-791`, `:3405-3432`). All descriptors are written into the shadow first and then copied into the visible heap (`publish_view_descriptor`, `:3452-3462`), because D3D12 only allows copying *from* CPU-only heaps; bundles of slots are copied from the shadow (`copy_bundle`, `:2395-2440`).
- Two small GPU-readable tables are made per view heap: **slot strides** (bytes per element of the buffer view in each slot, for shaders that pick a buffer by index) and **raw view shifts** (0/4/8/12 bytes, see section 6) (`:801-824`). They live in card-mapped memory if possible, else an upload buffer (`Pool::Bind`).
- Every slot is made null at creation (`fill_null`, `:905-942`): one null descriptor is doubled into a 65,536-slot block and copied over the heap and the shadow. Timing is logged.
- The first view heap gives its staged region to [[larp-gpu - descriptor stage (staged views)]] (`stage::use_region`, `:894`).

### 3. Making a game slot's host slot (`make_from`, `:2579-2949`)
Called through `mirror` / `mirror_by` / `remake` / `mirror_for_heap_pass` with a reason `By` (`:105-116`): `Write` (the game wrote the record), `Draw` (a draw reads it through a table), `HeapPass` (the pass over buffer views that shaders pick by index), `Drain` (a submission's drain).
1. Slots past the host's game slots are refused with a warning that names the highest index seen (`:2592-2605`).
2. **Fast path** (release builds only, `:2609-2621`): for draws, if the record's key equals the slot's published key (`made_ready`), return the view with no lock. It still calls `view_at`, which takes the global `VIEWS` mutex for table-entry records (see [[larp-gpu - descriptor (view records and title heaps)]]).
3. Otherwise take the slot's lock (a striped lock from `crate::renderopt::Made`), read the record again under it, and decide.
4. A slot the game freed while it showed a registry texture keeps showing it until the game's pool gets it back (`texevents::freed_held`, `:2650-2652`). On AMD, a slot held by `slotfree` reports `Held` (`:2653-2655`).
5. No view: make the slot null (`clear_stale`, `:1820-1835`) and tell `texevents`. Diagnostics builds log at length what was let go (`:2659-2733`).
6. Same key as before: nothing to do (`:2747-2752`).
7. Otherwise make it: registry textures may be "held" on their old contents until their new upload has run (`texevents::hold`, `:2763-2782`); textures with no host copy yet **wait** instead of being made (`wait_for`, `:2815-2839`), and buffer views written by the game are left for a draw to make (`later`, `:2840`), so the PC copy of the buffer is made only when something reads it.
8. The descriptor is built by `make_shaped` (section 5), ray-tracing structures by `crate::rt::show` (`:2863-2868`), registry textures by `make_event_found` (`:2869-2889`).
9. If nothing could be made, a **neutral** stand-in is written (`neutral_for`, `:5072-5114`): a shared 1x1 **gray** texel for 2D and 2D-array texture views, because a zero texel decodes as green in YCoCg colour and two-channel normal maps (`:5070-5071`); other kinds get a null of the right dimension.
10. The new host resource is "kept" by the slot (shaders index heaps directly, so a freed host resource still named by a slot would be a GPU page fault, `:55-59`); the old one is handed to `crate::host::retire` after the lock is dropped (`:2935-2941`).
11. The slot's key is published last so the fast path only sees finished slots (`publish_mirror_key`, `:333-351`). A failed upload publishes no key so the next pass retries (`:340-346`).

### 4. Buffer slots shaders pick by index
- `note_buffer` (`:1951-1987`) writes the element stride into the strides table (only when it changes, via the `renderopt::Mirror` RAM copy) and keeps two lock-free bitsets: which game slots hold buffer views (`AtomicSlotSet`, `:136-235`) and which changed since the last buffer pass (`AtomicChangeSet`, a two-level bitset drained without locks, `:245-317`). The buffer pass in `crate::draw` reads them (`buffer_slots`, `buffer_changes`, `:1888-1909`).
- On AMD a constant view gets a special stride marker (`stride_word`, `:468-474`, adapted from larp-amd).

### 5. Building each kind of host view (`make_inner`, `:4538-4745`)
- **Constant buffer view**: finds the host copy of the memory; must be 256-byte aligned on the host or it is refused; size rounded to 256 and capped at 64 KiB (`constant_bytes`, `:4457-4460`).
- **Shader view of a texture object**: the texture's host copy (made now if needed), then `fits` checks permission, depth formats and format family (`:4276-4337`) and `in_texture_desc` checks the mips and slices exist (`:4214-4255`). The texture is made resident first (`residency::settle`, `:4602`).
- **Buffer views** (`buffer_srv`, `buffer_srv_on`, `buffer_uav_inner`, `:3857-4197`): see section 6.
- **Unordered (writable) view of a depth texture**: PC GPUs allow none, so it becomes a view of the texture's colour "twin" in R16_UNORM / R32_FLOAT / R8_UINT (`twin_uav`, `:4397-4451`).
- **Samplers**: the description goes through `crate::mip_bias::adjust` (texture sharpness / LOD bias) before `CreateSampler` (`:4687-4703`).
- **Placed views** (memory with no resource object): registry textures via `make_event`; otherwise `placed_texture_with` turns them into a view of the texture made for that memory, or of a texture the host writes there in another format (`crate::formatviews`, `:4813-4847`). Writable views of placed textures are **not mirrored** and left null (`:4727-4732`).
- Every made slot records its DXIL "shape" byte (1D/2D/3D/cube/array/buffer/raw, `srv_desc_shape`, `:3474-3537`; UAV bit `0x40`, `:3542`) so later code can check a table entry matches what the shader declared.

### 6. Buffer view conversions (why console buffer views are rewritten)
- Translated shaders read every untyped buffer through **raw** views, and D3D12 says a raw read through a structured view is undefined. A raw view must start on 16 bytes; the console's start on any 4 bytes. So structured and raw views are rebuilt as raw views starting at the 16-byte boundary below, and the shader adds the **shift** (0, 4, 8 or 12) stored in the shifts table (`raw_window`, `:3344-3356`; `write_shift`, `:3605-3622`). Shifts are written only when they change, because each store to write-combined memory is flushed at the next lock (`:3360-3367`).
- Typed views of 32-bit typeless formats are made as the float format (bits are identical; `typeless_as_float`, `:3843-3851`).
- Typed views not on an element of their host copy are placed on an aligned alias buffer if one exists (`Shadow::on_element`, `:3990-4019`).
- Typed views get **4,096 bytes of slack** past their last element (`VIEW_SLACK`, `:3694`), which fixed stale fog/cloud tiles in open sky (larp #5522).
- Element counts are cut to what fits inside the host copy (`elements_inside`, `:3704-3710`), and everything the PC would reject (zero elements, past the end, wrong format, stride > 2,048 or not a multiple of 4, unsupported typed formats) is caught by `buffer_view_ok` (`:3641-3685`) and left **null** instead of removing the device. `REFUSED_VIEWS` counts these (`:404`).
- Unordered buffer views need a host copy that shaders may write; what shaders write stays in the host copy only ("shortcut", `:4073-4074`).
- Buffer views are created through `crate::byteviews::srv` so views past 4 GiB use byte offsets where supported.

### 7. Dynamic slots (for command lists)
- `DynamicSlots` (`:1338-1557`) is a bitmap allocator over the 131,072 single slots under one mutex. `take_one` scans words for a free bit; `find_run_in` finds contiguous runs; `too_long` remembers the shortest failed request until something is released so failed searches are not repeated (`:1344-1347`, `:1386-1392`).
- `batch_size` (`:3589-3599`) asks for bigger batches only while more than half the slots are free, to avoid fragmentation.
- `dynamic_batch` (`:1568-1605`) logs a new peak at each eighth above half full (`note_singles_peak`, `:628-643`) and warns once if no run is free. `release` (`:1993-2011`) returns slots and retires any resources they kept.
- The first dynamic slot is the **heap view**: one raw view over the game's whole graphics heap as fed into video memory by `crate::heapfeed`, so lists can name constants by offset with no view per bind (`heap_view`, `:1622-1677`).
- Helpers that lists use on their single slots: `make_held` / `make_held_raw_uav` (`:2070-2108`), `raw_at` / `raw_uav_at` for root views with a size (`:2196-2217`, `:2446-2476`), null views of a given shape (`null_srv_of_shape`, `null_uav_of_shape`, `:2231-2374`), `copy_slot` / `copy_bundle`.

### 8. Diagnostics (`drawstat`, `:974-1325`)
Diagnostics builds count, per thread, binds, entries looked at and made, lock waits, readable asks, finds, staged answers and more, flushed every 256 binds, and print several long debug lines per report. Times are CPU ticks (`rdtsc`). `describe_pick` / `pick_key` (`:3013-3120`) explain what a shader picking a slot reads.

## File by file
- **`descriptor/host.rs`**: everything above. Tests (`:5337-5848`): the CPU shadow is required for view heaps but not samplers; a heap-pass retry after a real failed upload (ignored, needs a GPU); empty described views versus failed creation; failed publications leave no key and requeue; heap-pass change notifications skip only their own; concurrent title writes are not lost; AMD constant stride marker; texture format, mip and slice checks; dynamic-slot allocator behaviour (wrap-around, runs across the cursor, bundles of 48 fill the singles exactly, fragmentation recovery, speculative batch fallback); the 606,782 / 1,703,934 layout; Wine and Radeon use the portable size; lossless bitsets under 8 threads.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `probe_view_limit` | `host.rs:538` | Picks the heap size once and tells the shader translator |
| `title_end` | `host.rs:650` | Where the game's slots end (606,782 for 1M) |
| `HostHeap::new` | `host.rs:665` | Creates visible heap, CPU shadow, stride/shift tables, nulls every slot |
| `HostHeap::make_from` | `host.rs:2579` | Builds/refreshes a game slot's host slot |
| `HostHeap::mirror` / `remake` | `host.rs:2546`, `:2538` | Entry points for the above |
| `HostHeap::dynamic_batch` / `release` | `host.rs:1568`, `:1993` | Single-slot allocation for lists |
| `HostHeap::heap_view` | `host.rs:1622` | Raw view over the fed graphics heap |
| `make_inner` | `host.rs:4538` | Builds a host descriptor for any `View` |
| `buffer_srv_on`, `buffer_uav_inner` | `host.rs:3939`, `:4084` | Buffer view conversion and checks |
| `buffer_view_ok` | `host.rs:3641` | Rejects buffer views the PC runtime would crash on |
| `fits`, `in_texture_desc` | `host.rs:4276`, `:4214` | Texture view permission/format/mip checks |
| `twin_uav` | `host.rs:4397` | Depth texture writes go to a colour twin |
| `neutral_for` / `neutral_texture` | `host.rs:5072`, `:4995` | Gray 1x1 placeholder for textures not ready |
| `write_null`, `null_like`, `null_view`, `null_buffer_view` | `host.rs:5155-5335` | Null descriptors of the right dimension |
| `raw_window` | `host.rs:3344` | 16-byte-aligned raw window and its shift |
| `fed_bytes` | `host.rs:3905` | Whether a placed buffer view can be read straight from the fed heap |
| `TextureUse` / `texture_use` | `host.rs:4863`, `:4932` | What a texture view resolves to (cast, copy, twin, alias) |
| `DynamicSlots` | `host.rs:1338` | Bitmap allocator |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `LARP_UNCAPPED_VIEWS` | unset | `1` lets AMD try the 2,097,152-view heap (Wine never does) | `host.rs:566` (once) |
| `PORTABLE_VIEWS` | 1,000,000 | Heap size when the big one fails (NVIDIA per the comment) | `host.rs:510` |
| `UNCAPPED_VIEWS` | 2,097,152 | Big heap size | `host.rs:517` |
| `SINGLES` | 131,072 | Dynamic single slots per view heap | `host.rs:604` |
| `STAGED` | 262,144 | Staged view slots | `host.rs:608` |
| `SAMPLERS` | 2,048 | Minimum sampler heap / sampler index clamp | `host.rs:662` |
| `VIEW_SLACK` | 4,096 bytes | Extra reach for typed buffer views | `host.rs:3694` |
| `fill_null` `BLOCK` | 65,536 | Block size for nulling a new heap | `host.rs:906` |
| `REMADE_AWAY` | `u32::MAX` | Key for slots kept on an old texture | `host.rs:101` |
| `LARP_DUMP_DRAW_BYTES` | (read elsewhere) | Diagnostics `slot@` uses `describe_pick` | comment `host.rs:2996` |
| `LARP_VIEW_STRIPES` | (read in `renderopt`) | Controls the striped `made` locks | `renderopt.rs:51` |

## Log messages
- `host view heaps: hold N views, view indices are clamped to the null slot at the end from the first shader on` (info): the heap size chosen. Expect 1000000 on NVIDIA.
- `host view heap: title slots past N read a null slot` (warn): the game's heap is bigger than the host can mirror; slots past N read zeros.
- `host view heap: a title slot past its end, not made` (warn, logged each time a new highest index appears): the game actually wrote or read such a slot. **If this appears on the owner's PC, it is a real visual bug** (missing textures/buffers).
- `host descriptor heap: not made` / `host view heap: not made` / `host view heap: CPU shadow unavailable` (warn): heap creation failed; the game will likely render nothing.
- `host descriptor heap: its slots made null` (debug, with `ms`): time spent nulling a new heap.
- `dynamic descriptor slots: new peak, N% of the single slots in use` (info, from 50% on): headroom of the single slots. Near 100% means draws may soon be dropped.
- `dynamic descriptor slots: no free run` (warn once): a list could not get slots; its bind is dropped.
- `heap view: none in a view heap whose first dynamic slot ...` (warn once) and `heap view: a raw view of ...` (debug).
- Once-only warnings when a view is left null or not made: `buffer view: not on an element of its host copy, left null`, `buffer view: the host would refuse it, left null`, `unordered buffer view: shaders cannot write its host copy, left null`, `unordered buffer view: not on an element of its host copy, left null`, `unordered buffer view: the host would refuse it, left null`, `texture view: the host does not allow it for its texture, not made`, `texture view: its format is of another family than its texture's, not made`, `unordered texture view: in a format the host cannot store, its writes are dropped`, `constant view: not on 256 bytes on the host, not made`, `unordered texture view: of a texture the title placed, not mirrored, not made`. Each means some effect reads zeros or its writes are lost.
- `texture view: of a mip or slice its host texture does not have, left null` (warn, first 64).
- `unordered texture view: of a depth texture` (debug, first 512).
- Diagnostics only: `buffer views left null: <reason>` (at each doubling), `bind path check: a staged view kept another texture...`, and the long `views for draws per frame...` report lines.

## Performance
- **Fast path**: a bind of an unchanged game slot costs one record read, one atomic compare and, for table-entry views, the global `VIEWS` lock plus a clone in `view_at` (`:2616`). The lock is the main shared point between recording threads in this file.
- **Making a slot** costs a D3D12 create call into the shadow plus a `CopyDescriptorsSimple` into the visible heap (two driver calls per descriptor), a striped mutex, and for buffers a host-copy lookup in `crate::shadow` (which can trigger an upload).
- Shift and stride table writes go to write-combined memory and are skipped when unchanged.
- **Memory**: a 1,000,000-view heap is about 32 MB of descriptors (NVIDIA uses 32-byte view descriptors, **(unsure)** exact location: driver-managed, usually video memory) plus a 32 MB CPU shadow in RAM; two stride/shift tables of `SLOT_STRIDES_COUNT` dwords each in card-mapped memory (size set in `larp_shader`, **(unsure)**, a few MB). Per-slot bookkeeping (`kept` mutexes, keys, bitsets) is tens of MB of RAM at most.
- Slots **keep references** to the host textures and buffers they show; a texture is not freed while any slot or staged view still names it. With video memory about 96% full on the owner's card, slow release here contributes to pressure.
- `neutral_texture` (`:4995-5068`) is made on first need with its own copy queue and a **blocking** fence wait on that thread (`:5061-5064`). One-time, but it can stall a recording thread for a GPU round trip.
- `fill_null` touches every descriptor of a new heap once (startup cost).

## Risks, bugs and oddities
- **NVIDIA mirrors only 606,782 game slots** (`:510`, `:593`, `:650-652`, `:754-761`, `:2592-2604`). If the game ever indexes slots above that (its heap is about 1,000,000), those reads are zeros: missing textures, black surfaces or missing objects. Confidence medium that the cap applies on the RTX 2070; low-unknown that the game uses those slots. Check launcher.log for the two warnings above.
- **sRGB/UNORM same-family views read without conversion** (`fits`, `:4272-4275`, explicitly a "shortcut"): a view asking for sRGB of a UNORM texture (or the reverse) gets the texture's own format, so colours can come out too dark or too bright. Confidence medium that some surfaces are affected.
- **Writable views of placed textures are never mirrored** (`:4727-4732`): any compute pass writing such a texture writes nothing. Confidence high that it happens if the warning appears.
- **GPU-written buffer data never reaches the CPU side** (`:4073-4074`): fine for GPU-only data; wrong if the game reads it back.
- **A refused byte-offset buffer view leaves the slot's old descriptor** in the shadow, which the caller then publishes (see `byteviews::srv` in [[larp-gpu - view helpers (nullviews, formatviews, byteviews, halves)]]). The old descriptor may point at a resource being retired. Confidence low (refusal is rare and logged).
- **Once-only warnings hide frequency**: most "left null" problems log once per run; release builds do not report how many views are affected (`REFUSED_VIEWS` exists but is not printed here).
- **Diagnostics builds remove the lock-free fast path** (`:2609-2638`), so a diagnostics build's frame timing is not comparable.
- The gray stand-in is good for "not loaded yet" but means not-yet-uploaded textures show as flat gray, one visible part of pop-in.

## How it could be improved
1. **Prove or rule out the NVIDIA slot cap** [visual] [pop-in]. Promote `DEVICE_WRITES` (highest game slot written, currently diagnostics-only, `:657`) to a release-build info line at shutdown or every minute. If the game writes past 606,782 on NVIDIA, shrink `STAGED` or `SINGLES` for 1M-view hosts (both are baked into shaders through `title_end`, so the shader cache key must change). Impact high if affected, effort medium.
2. **Remove the `VIEWS` lock from the fast path** [stutter] [low-end]. Cache the decoded `View` per slot when publishing (`made_ready` already holds the key) or make `view_at` lock-free (see the descriptor note). Impact medium, effort medium.
3. **Count refused and null views in release builds** [visual] [stability]. Print `REFUSED_VIEWS` and per-reason counts in the existing periodic line so the owner can see if an effect is broken. Impact medium, effort small.
4. **Create the neutral gray texture at device start** [stutter]. Avoids a one-time blocking fence wait on a recording thread. Impact low, effort small.
5. **Use castable formats for sRGB/UNORM pairs** [visual]. The relaxed-format-casting path already exists for R9G9B9E5 (`crate::formatviews`); extend it to sRGB pairs so colours are converted. Impact medium, effort medium.
6. **On a refused byte-offset view, write a null** [stability]. Guarantees no stale descriptor is published. Impact low, effort small.
7. **Release staged/kept references faster under video-memory pressure** [low-end] [stutter]. When the host reports low budget, retire neutral or idle slot holds sooner so textures can be evicted. Impact medium on 8 GB cards, effort medium.

## Related
- [[larp-gpu - descriptor (view records and title heaps)]]
- [[larp-gpu - descriptor stage (staged views)]]
- [[larp-gpu - view helpers (nullviews, formatviews, byteviews, halves)]]
- [[larp-gpu - descriptor tables and freed slots (tablefill, slotfree, tableslots)]]
- [[larp-gpu - draw]], [[larp-gpu - shadow]], [[larp-gpu - texevents]], [[larp-gpu - resource]], [[larp-gpu - heapfeed]], [[larp-gpu - renderopt]], [[larp-gpu - mip_bias]]
