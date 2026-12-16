---
crate: larp-game
files:
  - crates/larp-game/src/mips.rs (454 lines)
  - crates/larp-game/src/subrender.rs (331 lines)
  - crates/larp-game/src/subrender_table.rs (98 lines)
lines: 883
tags: [audit, audit/larp-game, topic/texture-streaming, topic/render-threads, topic/hooks]
aliases: [mips table, mip streaming hooks, texture residency, CPU sampler views, subrender, recording threads, render workers, LARP_SUBRENDER_WORKERS, per-thread tables, TABLES, REPLAY, PARTICLE_USES]
---
# Texture mip hooks and the "more recording threads" tables

**In one paragraph:** Two more per-build address tables. `mips.rs` lists the game functions VODKA replaces so that streamed textures (and their mip levels, the smaller copies used at distance) live in VODKA's own GPU memory, plus the handful of places where the game's CPU reads texture pixels directly. `subrender.rs` + `subrender_table.rs` list everything that must be moved or rewritten so the game can record its render work on **more than the five worker threads** it was compiled for (Overproof defaults to 6 on a 6-core/12-thread CPU like yours, up to 8). Both are data only; the code that uses them is `apps/larp/src/mips.rs` and `apps/larp/src/subrender.rs`.

## At a glance
| | |
|---|---|
| Job | `MIPS`: function offsets, entry signatures, helper calls and globals for texture residency; `SUBRENDER`: every per-thread static table, code site and object size the extra recording threads need |
| Runs on | Read once at start by the installers |
| Hot path? | The data, no. The described code: mip residency runs every frame in the streamer; extra recording threads run every frame |
| Depends on | `crate::hooks::Function`, `mips::CallSite` |
| Used by | `apps/larp/src/mips.rs`, `apps/larp/src/subrender.rs`, `larp_loader` `replay`; `hooks::Hooks::subrender` points at `SUBRENDER` (`hooks.rs:1640`) |

## How it works

### mips.rs: texture residency
The game streams texture mip levels in and out. VODKA replaces the functions that touch the memory of those textures, so the bytes go to GPU memory it controls (`crates/larp-game/src/mips.rs:1-7`).

Replaced whole (all for build b99f876b..., `mips.rs:261-286`):
| Function | RVA | Role |
|---|---|---|
| `tex_mip_residency_update_q` | 0x122CE0 | Commits/creates/drops mip levels for a job (and the helpers only it calls) |
| `tex_mip_release_levels_q` | 0x121C70 | Release a texture's levels |
| `tex_mip_release_ready_q` | 0x4FD2620 | Old memory may be released? |
| `tex_mip_drop_ready_q` | 0x4FD26E0 | Levels may be dropped? |
| `tex_mip_swap_in_levels` | 0x43C4BF0 | Swap new levels in |
| `tex_mip_slot_free_memory_q` | 0x516B5D0 | Free a slot's texture memory |
| `tex_get_gpu_address` | 0x4ECC8F0 | Texture's GPU address |
| `desc_write_texture_srv` | 0x501F530 | Write a texture's shader view |
| `desc_rewrite_texture_srv_mip_range` | 0x4ECC510 | Change the first visible mip in a view |
| `tex_hashed_texture_readback_once_q` | 0x123730 | One texture the CPU reads once (name hash 0xC4A9C59F29BB24DD) |
| `tex_init_loaded_q` | 0x325090 | Construct a loaded texture |
| `tex_release` | 0x4FB0460 | Release a texture |
| 8 CPU sampler view fills | 0xB4670, 0xB46E0, 0xB4760, 0x1F2960, 0x2DEC90, 0x2E78200, 0x2E782A0, 0x2E78340 | Textures the CPU samples (rgba8 256x128, heightmap BC7, water system heightmap, and 5 by hash) |
| `tex_bc_readback_sync_level0_q` | 0x56E1990 | Level 0 of a BC texture to a block cache |
| `tex_wind_entry_level_readbacks_create_q` | 0x9782F0 | Wind texture readbacks |
| `tex_rows_u32_read_from_memory_q` | 0x404D770 | Rows of dwords read from a texture |
| Call sites in `tex_colour_ramp_sample_cpu_q` | 0x77A75D, 0x77A876 | Two calls retargeted; the 4.3 KB function itself stays |

`ViewFill` (`mips.rs:74-99`) says where each CPU view finds its texture (a global, or a getter called once or three times) and which of the 20 layout entries it uses (fixed, or by texture height 2112/1056). `Calls` (`mips.rs:104-214`) lists 45 game functions the replacements call (stream pool release, file reads, texture creation, view creation, readback items, pitch helpers...). `Globals` (`mips.rs:218-259`) lists class table 0x9C3E1D0, slots 0x9C3E108, pending/reading job lists, the "tracked" limit 0xA943AB8, readback state, TLS index 0x6E08B2C, vtables, `VirtualFree` import slot 0x6793A70, default (missing-texture) view 0x999E9E0, registered mip files 0x929CF20.

`mips(hash)` returns the table (`mips.rs:452-454`). `CallSite` (`mips.rs:64-67`) is defined here and reused by hooks and subrender.

### subrender.rs: more recording threads
The game records its parallel render phases on **five** threads. Each thread's TLS block has a flag byte (TLS +0x1110, 1 on a recording thread) and an index byte (TLS +0x1294). Per-thread data sits in static arrays indexed "by worker" (5 elements) or "by slot" (index+flag, 6 elements: render thread + 5) (`crates/larp-game/src/subrender.rs:5-12`, `322-323`).

To add threads, VODKA gives each new thread an index byte the game never used, **21 to 25** (`subrender.rs:324-330`), far enough up that its element lies past every array, and moves each array to where there is room. The `apps/larp` side picks 6 total on CPUs with 12 threads or fewer, 7 at 14, 8 at 16+, or what `LARP_SUBRENDER_WORKERS` asks (6-8; 5 = unchanged) (`apps/larp/src/subrender.rs:1-5`, `289-307`). The context-slot mask is one byte, so eight recording threads is a hard ceiling (`subrender.rs:187-191`).

What the table lists:
- **54 static tables** (`subrender_table.rs:3-56`), each with RVA, length, element size, rows, `By` (Slot, Worker, Thread, Rank), how a new element is filled (`Zero`, `Ones` = all 0xFF like the game's -1 initialisers, `Copy` = copy of the last element when the threads first start), how many instructions address it (`sites`, up to 3251 for `slot_dirty`), extra addressing instructions, displacement fields and inner self-pointers to fix after a copy. Named examples: `slot_staging_srvs`, `slot_state_1280b`, worker viewport arrays of 1840 bytes, `worker_objs_e90`, `skel_draw_constants`, `slot_dirty` (3 rows of 6 words), `worker_wait_sems`, `subrender_workers`, `subrender_rank_budget`.
- Special indices into `TABLES`: reset table 47, dirty words 40, wait semaphores 13, staging 0, viewport pointers 3 (`subrender_table.rs:58-66`).
- **98 replay functions** (`REPLAY`, `subrender_table.rs:68-86`): functions that change every slot when called off a recording thread; each with 0 (re-run for each added slot) or the dirty bits to set in the added slots' words (for example 0x800, 0x410, 0x618, 0x100, 0x20).
- **9 particle-array uses** (`PARTICLE_USES`, `subrender_table.rs:88-98`).
- Code sites (`SUBRENDER`, `subrender.rs:232-331`): the `mov [count],5` immediate at 0x43C38DC; the index store in `frame_subrender_worker_main` 0x43C41DB; the waiter tag read 0x37A5D; three `cmp reg,4` rank bounds (0x55CC060, 0x55CC066, 0x4DEB657); the async-compute enable at 0x19F4F78; the context-slot mask `0x1F` at 0x2470CE4; six texture state-record slot accesses (0x4DBD74D...0x4DBE57C); two shadow-map view loads (0x1064B45, 0x1065347); the state-track clear call 0x48D881; the async queue object (size 0x860, alloc 0x24789AC, free 0x248B607, constructor call 0x24789C8, events at +0x830, event create 0x19ECD00); 17 "built" call sites that finish element 4 of viewport arrays (copied to added elements) and one view-pool alloc for slot 5's staging descriptor; slot viewports (create 0x58045B0, refresh 0x2493310, size 0x730); four render-phase objects grown (0x2B90->0xC260, 0x2BE0->0xC2A0, 0x9960->0xC290, 0x73C0->0x11510 bytes) so index byte 25 fits; the reset function 0x511AF0; the particle manager (size 0x2B7B0, constructor 0x58A4210, three arrays at +0x295E8/+0x295FC/+0x29610).
- `semaphore_create` 0x1662430, `run_phases` 0x43C38A0 (its first call makes the threads).

`subrender_table.rs` says it was "Written by a script from its scan of the build" (`subrender_table.rs:1-2`) and is pulled into `subrender.rs` with `include!` (`subrender.rs:230`).

## File by file
- `crates/larp-game/src/mips.rs`: types `Mips`, `CallSite`, `ViewFill`, `ViewTexture`, `ViewLayout`, `Calls`, `Globals`; the one-build `MIPS` table; `mips()` lookup. No tests.
- `crates/larp-game/src/subrender.rs`: types `By`, `Fill`, `Table`, `Site`, `Act`, `Built`, `SlotViewports`, `AsyncQueue`, `Particles`, `Subrender`; the `SUBRENDER` constant. No tests (they live in `apps/larp/src/subrender.rs`).
- `crates/larp-game/src/subrender_table.rs`: generated data: `TABLES` (54), five index constants, `REPLAY` (98), `PARTICLE_USES` (9).

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `MIPS` / `mips()` | `mips.rs:261/452` | Texture residency table for the build |
| `CallSite` | `mips.rs:64` | A 5-byte call to retarget |
| `ViewFill` | `mips.rs:74` | A CPU sampler view's fill |
| `SUBRENDER` | `subrender.rs:232` | Everything for extra recording threads |
| `Table` | `subrender.rs:43` | One per-thread static array |
| `TABLES` | `subrender_table.rs:3` | 54 arrays |
| `REPLAY` | `subrender_table.rs:68` | 98 slot-wide functions |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| LARP_SUBRENDER_WORKERS | 6 on <=12 hardware threads (your 5600G), 7 at 14, 8 at 16+ | Total recording threads 6-8; 5 = game as shipped | `apps/larp/src/subrender.rs` |
| LARP_SUBRENDER_LPT | (see that note) | Phase scheduling mode | `apps/larp/src/subrender.rs:1775` |
| added index bytes | 21-25 | Which TLS indices new threads get | `subrender.rs:330` |
| context slot mask | 0x1F (5 threads) | Byte mask: max 8 threads | `subrender.rs:248` |

## Log messages
None here.

## Performance
- Extra recording threads help only when the **CPU** limits the frame (dense city driving). The owner is mostly GPU-limited; 6 threads on a 6-core is a sensible default and the tests say it is chosen so as not to oversubscribe 6-core CPUs.
- Every per-thread array copy happens once at thread start; no per-frame cost from the tables themselves. `slot_dirty` is addressed by 3251 instructions: patching all of them is a one-time start cost.
- The mip replacement is on the texture streaming path; its efficiency drives pop-in and VRAM use (see [[larp-gpu - streamed]]).

## Risks, bugs and oddities
1. **Generated table from a scan of one build** (high): any game update breaks all 54 tables, 98 replay entries and every site. The installer checks bytes, so it should refuse rather than crash.
2. **`Fill::Copy` snapshot timing** (medium): copies "the build's last element when the recording threads are first started", relying on nothing having addressed that element by itself before then (`subrender.rs:34-38`). A future change that starts threads later could copy live per-thread state.
3. **Hard ceiling of 8 threads** from the byte mask (`subrender.rs:187-191`) while `added` lists five index bytes (enough for 10). Fine because `apps/larp` caps at 8.
4. **`mips.rs` has no tests** in this crate (low): consistency is only exercised at install time.

## How it could be improved
1. **Stay at 6 recording threads on the 5600G** [stutter]: impact low-medium, effort none. More threads than cores fight the game's own job threads and the shader compiler; leave `LARP_SUBRENDER_WORKERS` unset.
2. **Prioritise mip uploads near the camera when driving** [pop-in] [low-end]: impact high, effort large. The residency replacement is where VODKA could order uploads by screen size and motion direction; combine with the `stream_band` hook in [[larp-game - hooks (per-build hook table)]].
3. **Add a table self-check test in this crate** [maintainability]: impact low, effort small. For example check `TABLES` have `len % stride == 0` and rows fit in `len`.

## Related
- [[larp-game - hooks (per-build hook table)]]
- [[larp-gpu - streamed]]
- [[larp - subrender]]
- [[larp - mips]]
