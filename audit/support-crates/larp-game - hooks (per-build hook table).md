---
crate: larp-game
files:
  - crates/larp-game/src/hooks.rs (2464 lines)
lines: 2464
tags: [audit, audit/larp-game, topic/hooks, topic/patches, topic/game-build]
aliases: [hook table, HOOKS, hooks(), per-build offsets, RVA table, detour signatures, turn_limit, audio_mix_unlock, range allocator fix, constant buffer alignment, write-combined heap size, alias pool pages, back-buffer budget, stream_band, weather fix, population density hooks, first person hook, aim vignette patch, spatial audio fallback]
---
# The per-build hook table (where VODKA reaches into the game)

**In one paragraph:** VODKA runs the console game's own machine code on your PC. To make that work (and to add features), it must intercept ("detour") about a hundred of the game's functions and rewrite a few dozen instructions in place. `hooks.rs` is the map for that: for the one supported build (Series X 1.0.2.1) it lists the offset of every function VODKA hooks, the exact first bytes that must be there before VODKA writes a jump over them (a safety "signature"), the in-place byte patches, and the offsets of the game's globals and struct fields the replacement code reads. Nothing here *runs*; other crates read this table at start and install the hooks. If a byte does not match, that hook is refused instead of corrupting the game.

## At a glance
| | |
|---|---|
| Job | Data: function offsets + entry signatures, in-place patches, globals and struct field offsets, for build b99f876b...e93 |
| Runs on | Read once at start by the installers in `apps/larp`, `larp-gpu`, `larp-hle` |
| Hot path? | No (constants). The *hooks it describes* are often per-frame or per-draw hot paths |
| Depends on | `crate::mips::CallSite`, `crate::subrender::SUBRENDER` |
| Used by | `apps/larp` (hooks.rs, pieces.rs, copyback.rs, heap_events.rs, mips.rs, subrender.rs, weather.rs, rain.rs, run.rs), `larp-gpu` (wcheap, streamed, hostmem, reflex), `larp-hle` (settings, population, firstperson, rainrange, spatial_fallback, native_actions) |

## How it works

### The building blocks
- `Function { rva, entry, rip_relative }` (`crates/larp-game/src/hooks.rs:8-17`): where a function starts, its first whole instructions (at least 5 bytes, the size of a jump), and which bytes inside `entry` are RIP-relative displacements that must be fixed when those instructions are moved into a trampoline.
- `Load { rva, old, new }` (`hooks.rs:71-75`): an in-place rewrite of the same length.
- `CallSite { rva, bytes }` (from `mips.rs`, re-exported at `hooks.rs:447`): a 5-byte `call rel32` whose target is retargeted.
- `Hooks` (`hooks.rs:1172-1282`): one struct per build; nearly every field is `Option`, so a future build can leave a feature out.
- `hooks(hash)` (`hooks.rs:2320-2322`): look up the build by BLAKE3 hash. `HOOKS` has one entry (`hooks.rs:1284-2177`).

### Life of a hook
1. At start, `apps/larp` hashes the game exe and calls `larp_game::hooks(hash)`.
2. For each `Function` it wants, the installer reads `entry.len()` bytes at `base + rva` and compares them to `entry`.
3. If equal, it copies those instructions into a trampoline (fixing `rip_relative` displacements) and writes a jump to its own code. If not, it skips the hook (and usually logs).
4. `Load` patches are only written when `old` matches.

## Every in-place patch in the 1.0.2.1 table

| Patch | RVA | Old -> new | What it does | Consumer | Line |
|---|---|---|---|---|---|
| Constant buffer alignment x6 | 0x4D9F530, 0x4EECCD0, 0x378DD, 0x4C11D, 0x248D6ED, 0x248D79D | `mov r8d, 10h` -> 100h (**unsure** exact new bytes; the doc says 100h) | Constant buffers allocated at 256-byte alignment, which a PC constant buffer view requires (the console needs 16). Deferred, immediate and caller-filled uploads, graphics and compute | apps/larp hooks (**unsure**) | 1266-1278, 1294 |
| Pieces: 13 buffer address loads | 0x33EF9, 0x3433E, 0x9D3995, 0xEF5F6F, 0x14201C5, 0x39DB069, 0x39DB2F6, 0x3A00EFC, 0x43C5937, 0x4B95C27, 0x4E96CBB, 0x4F801C6, 0x325A33B | `mov rdx,[reg+18h]` -> `[reg+38h]` | A buffer's root-view address is read from VODKA's GPU address field (+0x38) instead of the CPU memory pointer (+0x18) | apps/larp pieces.rs, larp-gpu pieces | 1332-1358 |
| Range allocator free-node check | 0xAD52DB | `cmp word [head_a],cx; je +0A` -> `jbe +0A` | Rejects every index at or above the first reserved list head (including 0xFFFF), stopping a stale -1 link from reaching the merge at +0x2626911 that crashed (#344) | apps/larp (**unsure** file) | 1673-1678, test 2428-2438 |
| Audio mixer unlock | 0x5267747 | `je` to 0x5267CFB -> `je` to 0x5267C7F | The mixer's zero-output branch skipped releasing the stream manager's lock; now it exits through the unlocking path (SlyWater, vodka #930, from larpcity/larp #211). Fixes an audio lock leak (hang/silence) | hooks installer | 1994-2001, test 2408-2421 |
| Camera turn limit | 0x8752D4 | `ja +326h` -> 6x NOP | The game clamps how far the previous frame's camera may turn (~330 deg/s x frame time). Motion vectors come from that clamped camera, so fast turns gave too-short motion vectors: DLSS/FG ghosting and character breakup. NOPed so fast mouse turns keep correct motion vectors (from SAS CNF LARP LAUNCHER 1.4.2, GPL-3.0) | hooks installer | 1257-1264, 2008-2009, test 2391-2406 |
| Weather overtime persist | 0x3E95141 | `mov r8b,1` -> `mov r8b,bl` | `SET_WEATHER_TYPE` now honours bPersist=0 on overtime transitions | apps/larp weather.rs | 2011-2016 |
| Aim/speed vignette (option off) | jumps at 0x496AB6 and 0x496B51 | `jne rel8` -> `jmp rel8` | Skips the `SPOTMETER_aiming` and `SPOTMETER_fast` blocks: no dark vignette and no exposure-spot move when aiming or moving fast (from Darner's vi_patch / ZiZc3 VI-Patch) | apps/larp hooks.rs `aim_vignette` | 2137-2144, 2278-2301 |
| Write-combined heap size | Series S u64 at 0x6186268 (0x4FD00000 = 1277 MiB), Series X at 0x61862B8 (0x89700000 = 2199 MiB) | size grown by VODKA | Heap every render target and CPU-kind 0/1 buffer comes from. Allocator offsets are u32: must stay under 4 GiB | apps/larp hooks capacities | 302-311, 1642 |
| Alias pool pages | Series S `mov eax,1290h` at 0x1D488AC (297 MiB), Series X `mov esi,2C60h` at 0x1D488B1 (710 MiB) | count grown | 64 KiB pages for aliased (shared-in-time) targets; the game breaks when one render step needs more | apps/larp hooks capacities | 323-330, 1652 |
| Alias page table moves | lea sites 0x2473FA1, 0x2474079, 0x24740EC, 0x5EB278D | `lea reg,[rip+..]` retargeted | The page-number table (room for 0x4000 entries at 0x75EAEE0) is moved so a bigger pool does not overrun it | apps/larp hooks capacities | 331-338, 1654-1660 |
| Back-buffer budget | Series S `mov eax,5200000h` at 0x247AD45 (82 MiB), Series X `mov ecx,4000000h` at 0x247AD4A (64 MiB) | budget grown | Block the back buffers are carved from; stock Series X fits only a 4K output with no UI plane | apps/larp hooks backbuffer_budget | 339-344, 1653 |
| Subrender (more recording threads) | many | see [[larp-game - mips and subrender tables]] | Lets the game record render phases on more than 5 worker threads | apps/larp subrender.rs | 1640 |
| Denoiser patches | 6 sites | see [[larp-game - overview (crate, build identity, SGD5)]] | Opt-in via LARP_TITLE_DENOISERS | apps/larp run.rs | lib.rs |

## Every detoured function in the 1.0.2.1 table

Grouped by feature. "Entry" is the signature checked before the jump is written.

### Fence wait (`hooks.rs:1146-1151`, `1286-1293`)
| Hook | RVA | Entry |
|---|---|---|
| `wait` (the game's fence wait) | 0x4FB0AD0 | 8 pushes + `sub rsp,58h` |
| `default_compare` (helper, called not hooked) | 0x10A330 | n/a |
Purpose: larpcity/larp #4477 (**unsure** of the exact fix; the type has no further doc).

### Pieces: streamed buffers as slices of VODKA's buffers (`hooks.rs:19-132`, `1295-1391`)
Replaced whole: `create` (`gbuf_create_resource`) 0x6DC20; `lock` (`tex_lock`) 0x5121690; `graphics_root_view` 0x4F80240; `compute_root_view` 0x248FF90 (RIP-relative at byte 3); `bvh_geometry` 0x4EE0430; `uav_alias` 0x6EB570. Plus 13 loads (table above). Title functions called: alloc/free GPU memory 0x2474690/0x1086B0, wants-D3D-resource 0x55AC2B0, check HRESULT 0x4E9B660, view pool alloc 0x6DE60, transient page release 0x4DA9F50, plane layout 0x5121980, bits/element 0x4D9F3C0, `gbuf_new_rw` 0x6EBAA0, alias views make/release 0x6EB6B0/0x1190230, buffer release 0x4FAF600. Globals: device 0x75DF048, device_main 0x8759D00, resource IID 0x63FA690, buffer desc 0x615C080, pager windows A/size/B 0x9E1DAC0/0x9E1DAC8/0x9E1DAD0, placed vtable 0x61E0350, vertex vtable 0x65F6FB0. Context fields: graphics root address +0xDA40, size +0xDA60, dirty +0x24, transient page +0x47A00; compute +0xDAC0, +0xDAE0, +0x1252C.

### Streamed chunks (`hooks.rs:134-172`, `1392-1421`)
`place` (`xmem_pager_writeback_ranges_if_unaliased_q`) 0x50F75C0, the game's "these physical chunks are final" point; `release` 0x4F8EB60; `release_map` 0x4F8EA40; three vertex-copy fills 0x9B1CC0, 0xF833E0, 0x3361680. Used by [[larp-gpu - streamed]] to know when streamed bytes may be uploaded.

### Stream pager (VODKA's allocator replaces the game's) (`hooks.rs:693-763`, `1422-1460`)
`init` 0x1E6C110, `alloc_map` 0x14C640, `free_map` 0x4F8ED40, `span_encode` 0x4FFD920, `readback_dest` 0x9799E0 (+ 8 helper calls). Globals: pager lock 0x71BFAD8 (lock/unlock fns 0x4B40/0x4D9DAB0), pool used 0x98D26D8, budget 0x9C3E060, starved 0x98D26D0, peak 0x75DDB98, 10 category budgets 0x98D26E0, prereserved windows 0x71BF970/0x71BF980. Used by `larp_gpu::pager` (see [[larp-gpu - pager]]).

### Frame structure hooks (`hooks.rs:1179-1197`, `1461-1471`)
- `render_phases_create` 0x1D87EF0: builds every render phase once after the start press; makes the game's second batch of pipelines and waits for them (`shd_pso_jobs_wait_all`). A key place for pipeline (PSO) stutter.
- `ingame_tick` 0x812620: one in-play game frame on the update thread (pads read, game update, wait for render thread, build draws). Loading screens do not pass here.
- `post_frame_token` 0x24844D0 (RIP-relative at 7): render thread posts the frame's token to the submit thread.

### Render phases (`hooks.rs:813-828`, `1472-1525`)
`invoke` 0x43C3890 calls each phase's function on the thread that records it; phase id at +0x1C. 46 named phases, for example 1 lighting, 10 scene, 22 cascade shadows, 35 g-buffer, 46/47 ray-traced local/directional shadows, 62/64 begin/end of draws, 65-82 g-buffer sub-passes. These names show up in diagnostics/profiling.

### Descriptor tables (`hooks.rs:765-811`, `1526-1547`)
- Global tables: binds 0x4D5880 (graphics) and 0x102830 (compute); written-this-frame bytes at 0x7651190; 62 blocks. Comment flags a real race in the game itself: threads can rewrite a global table while another thread records draws that use it (`hooks.rs:765-773`).
- Descriptor table fills: 0x4D9EFD0 (graphics), 0x4EEC8E0 (async compute); table objects at 0x7650D90, 124 of them, made flag 0x765118C. Used by `larp_gpu` tablefill.

### Write-combined heap write windows (`hooks.rs:174-273`, `1548-1628`)
`ring_lock` 0x5121550 (diagnostics only), `unlock` (`tex_unlock`) 0x4E8ABE0, `release` 0x4FAFE10, `ring_fill` 0x24959D0, four "taken rings" makers 0x5D158A0 (shallow-water sim), 0x22C990 (ray-tracing instance rings), 0x15E1170 (uav3 rings), 0xCBC970 (ring 1498FB580); one object-ring maker 0xCBBFE0 (rec64 ring); `buffer_release` 0x4FAFDB0. Watched rings (diagnostic) at 0x7BE0328 and 0xAB56208; thread flags TLS +0x12D8 mask 6; game tick counters 0xABCE29C/0xABCE2A8. Used by [[larp-gpu - wcheap]] to know when CPU writes to GPU-visible memory end, so only those ranges are uploaded.

### Viewports (camera for frame generation) (`hooks.rs:275-296`, `1629-1639`)
Table 0xA94BBB0, record 0x730 bytes, indices 0xA210D10/0xA210D14, thread mask 0x26, camera matrix +0xC0, near/far/fov/aspect +0x6D0. Used by `larp_gpu::dlssfg`.

### Capacities (memory sizes) (`hooks.rs:298-345`, `1641-1661`)
Sizes in the patch table above; plus the heap allocator object 0x71C2808, alloc vfn 0x221A620, free vfn 0x53EA000 (hooked to track heap use).

### Range allocator (crash fix #344) (`hooks.rs:347-369`, `1662-1683`)
`slot_ensure` 0xBC0380 (15-byte entry). Two worker threads could both pass a slot's size check and overwrite a live node; VODKA wraps it in the allocator's own recursive lock (lock object 0x76B8E70, lock/unlock 0x4B40/0x4D9DAB0, the same functions as the pager's lock, a different object). Globals: capacity 0x908F01C, watermark +0x12, heads +0x14/+0x16. Tests check the lock object differs from the pager's and the globals' layout (`hooks.rs:2440-2463`).

### Upscaler mode (`hooks.rs:371-393`, `1684-1706`)
`pick` 0x7E93F0 (`frame_upscaler_pick_mode`: 7 FidelityFX on Series S with caps bit 0x40, else 6 the game's own TAAU); caps 0x7B9846C; `render_size` 0x28EF680 (Series S 0.6667x, else 1.0x); `reset_sizes` 0x26192A0 (frame-reset callback for output/render size); reset request byte 0x75DE420. Used by `larp_gpu::dlss` so DLSS/FSR/XeSS answer the game's upscaler.

### Ray-tracing structure memory (`hooks.rs:1208-1229`, `1707-1712`)
`bvh_alloc` 0x56ABF90, `bvh_free` 0xBFAFB0 (both or neither), arena global 0x8420808, failure counters 0x840DB20. Used by `larp_gpu::bvh`. BVH = bounding volume hierarchy, the search tree ray tracing walks.

### View pool free (`hooks.rs:1230-1235`, `1713-1718`)
`desc_view_pool_free` 0x4FB0580 (RIP-relative at 6).

### Texture streaming band (`hooks.rs:1236-1245`, `1719-1721`)
`stream_band` 0x4F50520: **replaced whole** (`apps/larp` hooks.rs `stream_band`). This leaf picks every streamed texture's detail band (3 finest ... 0) from distance thresholds. It is the single choke point for texture pop-in and VRAM use; the `texture_detail` setting acts here.

### Settings manager (`hooks.rs:654-691`, `1722-1737`)
`apply` 0x1D70C40, `update` 0xCAB420, `needs_update` 0x4F6C90; current block at manager +0x848, pending flag +0x2488, restart flag +0x248B, `set` vtable slot +0x40. How [[larp-game - settings (every player setting)]] values reach the game.

### Copy-back (GPU-written textures the CPU reads) (`hooks.rs:395-541`, `1738-1796`)
Replaced: `view_init` 0x1FE2E30, `views_setup` 0x4F41850, `target_create` 0x2913410, `targets_a_clear` 0x5EBEA10, `copy_from_texture` 0x979650, `free_copy_dest` 0x1F79130, `query_item_create` 0x29260E0; retargeted call `query_read` 0x1491356. Water samplers judged by diagnostics: `region_sample` 0x51DCFF0, `set_b_sample` 0x47640, `set_a_sample` 0x124E100; water set B slot 0x7B99A38 and three kind tables. Purpose: the water simulation reads GPU results back on the CPU (boats, swimming); VODKA makes those reads see correct data.

### Mip counts (texture streaming decisions) (`hooks.rs:574-652`, `1797-1825`)
`add_entry` 0xFCFB0, `eligible` 0xFCF00 (the "adaptive hook" depends on its exact read set; recheck on any new build, `hooks.rs:594-598`), `lower_caps` 0x3E45000, `expire` 0x4E463F0, `release` 0x4E3AF50, `record_init` 0x51AC1F0, `set_band` 0x4DAC230. Globals: slots 0x9C3E108, classes 0x9C3E1D0, job limits 0x9C3E1C0, starved 0x98D26D0, pressure 0x98CC2A6, reserve 0x98CC298, pool used/budget, frame step 0xAB5D020, view 0x7128818, scales 0x7128834, mip bias 0x75B3120, motion 0x98D7800. Feeds the F9 texture counters and adaptive streaming in `larp_gpu` texevents.

### Video planes (`hooks.rs:543-572`, `1826-1838`)
`writeback` 0x532F140 (`tex_bink_writeback_frame_planes`): the Bink video decoder says a frame is complete; VODKA uploads the movie's planes then. 3 sets x 5 planes.

### Heap events (`hooks.rs:830-1127`, `1839-1968`)
Statements that ranges of the game's graphics heap are written, so `larp_gpu` heapfeed uploads exactly those: `writeback` 0x4E4B670, `flip` 0x26784B0, `enqueue_lists` 0x2A42D0, `enqueue_batch` 0x607530, `discard_batch` 0x1F6130, `kick` 0x57300, `kick_async` 0x94460, `end_phase_submit` 0x60780, material writers 0x4F966A0 / 0x4F96890 / 0x12808C0 / 0x4F669B0 / 0x249A790, `material_bind` 0x4DA8BD0 (once per draw: hot), `hit_record` 0x4EE0570 (diagnostics only), `record_rebuild` 0x4F3F640, `drawpacket_build` 0x35A3B80, `view_finish` 0x31890. Plus large layout tables for view items, frame heaps (6 heaps, 3 buffers each), the transient pool, material instances and the record pool. Note the comment that an object missing from the frame's instance map makes the view-finish job spin forever (`hooks.rs:976-981`): a hang risk inside the game.

### Rain height range (`hooks.rs:449-469`, `1969-1977`)
`prepare` 0x200E050; retargeted calls 0x359DEFD and 0x359DF10; range at phase +0xF50. Fixes rain height-map builds reading a range the next tick already rewrote (`larp_hle::rainrange`).

### Speech (TEMPORARY, diagnostics only) (`hooks.rs:1129-1144`, `1978-1983`)
`line_play` 0x1AA9BB0, `prepare_sound` 0x2A9B810, `prepare_with_dsp` 0x2A9C100: logs phone-call lines.

### Spatial audio fallback (`hooks.rs:1153-1168`, `1984-1993`)
`aud_spatial_init_q` 0x1E7F580, force-stereo flag 0x9AEA534. If Windows spatial audio activation fails, the game goes silent; `larp_hle::spatial_fallback` diagnoses and falls back (ported from larpcity/larp v1.3.0, #3179).

### First person (`hooks.rs:2179-2198`, `2002-2007`)
`select` 0x8317A0 (camera selector), view state accessor 0x5073C20, view mode at +0x98. Hook keeps all registers since arguments are unknown. Notes what did not work (camera hash at 0x1DBBD50, phone flags).

### Weather fixes (`hooks.rs:2200-2276`, `2010-2136`)
Detours: `clear_weather_persist` 0x3EB8510, `reset_weather_overrides` 0x3E8FC40, `find_weather_in_season` 0x2370A60, `handoff_to_dynamic` 0x2370C10, `eval_offset_hours` 0x2370E40, `get_prev_day_pattern` 0x2370F00, `update_dynamic` 0x2370F50, `update_overtime` 0x2371B40, clock save/load 0x2880CB0/0x2880D50. 17 helper calls and 30 globals. Five story-stage condition hashes gate the minimum weather cycle/season. From sov87/larp-weather-fix and LarpCity PR #3715 (GPL-3.0-or-later). The test checks the two RIP-relative displacements land on the named globals and the 11 sites are distinct (`hooks.rs:2328-2375`).

### Population density (`hooks.rs:2303-2317`, `2145-2176`)
Hooked to scale their float result: `ped_desired_scale` 0x40580, `ped_density` 0x4ED4F00, `ped_scenario_density` 0xE9F40, `vehicle_density` 0x513F300, `vehicle_parked_density` 0x4F566A0. The `crowd_density` and `traffic_density` settings act here (`larp_hle::population`).

## File by file
- `crates/larp-game/src/hooks.rs`: about 45 struct definitions with heavy doc comments (lines 1-1282), the single `HOOKS` entry (1284-2177), `FirstPerson`, `Weather`, `WeatherCalls`, `WeatherGlobals`, `AimVignette` (with `jumps()`), `Population` (2179-2317), `hooks()` lookup (2320), and 7 tests (2324-2464): weather table consistency, aim-vignette guards end in short `jne`, turn limit is a `ja` turned to NOPs, audio unlock targets, range allocator patch shape, lock object, and globals layout.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `Function` | `hooks.rs:8` | rva + entry signature + RIP-relative fixups |
| `Load` | `hooks.rs:71` | Same-length in-place byte patch |
| `Hooks` | `hooks.rs:1172` | Everything for one build |
| `HOOKS` | `hooks.rs:1284` | The 1.0.2.1 entry |
| `hooks()` | `hooks.rs:2320` | Look up by BLAKE3 hash |
| `AimVignette::jumps` | `hooks.rs:2297` | RVAs of the two `jne` to flip |

## Settings and environment variables
None read here. Constant tunables in the data: stock heap/pool/back-buffer sizes listed above; 62 global blocks; 124 descriptor tables; added recording-thread index bytes 21-25 (see subrender note).

## Log messages
None in this file.

## Performance
The table costs nothing. The hooks it describes are where much of VODKA's per-frame CPU time goes (material bind once per draw, descriptor table fills, heap event tracking, write windows). On a 6-core CPU that is GPU-bound most of the time this is secondary, but every hooked per-draw function adds call overhead in CPU-heavy scenes (driving through dense city).

## Risks, bugs and oddities
1. **Single build** (high): everything is keyed to one hash. A game patch breaks all of it at once (hooks refuse safely rather than crash).
2. **Unknown-argument hooks** (medium): `first_person.select` keeps every register because its arguments are not known (`hooks.rs:2188-2193`): fragile.
3. **Game-side races documented, not fixed here** (medium): global descriptor tables rewritten while another thread records (`hooks.rs:765-773`); view-finish job can spin forever on a missing instance-map key (`hooks.rs:976-981`). Both are possible sources of rare corruption or hangs.
4. **`speech` marked TEMPORARY** (low): diagnostics-only leftovers (`hooks.rs:1129`).
5. **`fence_wait` has no explanation** beyond an issue number (low).
6. **`eligible` hook depends on exact read set** (medium): the doc warns to re-verify for any new build (`hooks.rs:594-598`).

## How it could be improved
1. **Tune `stream_band` for 8 GB cards** [low-end] [pop-in]: impact high, effort medium. This one function decides every texture's detail band. A VRAM-aware bias (finer bands near the camera in the driving direction, coarser behind and far away) would use the 96%-full VRAM better than a flat "1 level down".
2. **Hook `render_phases_create` to prewarm pipelines from the early list** [stutter]: impact high, effort medium. The game builds its second pipeline batch there and waits for all of them; pairing it with [[larp-game - early pipeline list (orphaned)]] could move compiles to the loading screen.
3. **A self-test command that checks every entry signature** [stability] [maintainability]: impact medium, effort small. Print which hooks would refuse on the current exe; useful after any game update.
4. **Document `fence_wait` and the constant-alignment new bytes in code** [maintainability]: impact low, effort small.
5. **Expose the capacity sizes in the F9 overlay** [low-end]: impact medium, effort small. Write-combined heap and alias pool fill levels are good VRAM pressure indicators on an 8 GB card.

## Related
- [[larp-game - overview (crate, build identity, SGD5)]]
- [[larp-game - mips and subrender tables]]
- [[larp-game - settings (every player setting)]]
- [[larp-gpu - wcheap]]
- [[larp-gpu - streamed]]
- [[larp-gpu - pager]]
- [[larp-hle - population]]
- [[larp-ultrawide - patches (in-memory game patches)]] (patches the same capacity sites when not hosted)
