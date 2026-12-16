---
crate: larp-gpu
files: []
lines: 0
tags: [audit, audit/larp-gpu, topic/texture-streaming, topic/pop-in, topic/vram, overview]
aliases: [texture streaming overview, pop-in, mip streaming, streamed textures, how textures reach the GPU, texture pipeline, why textures are blurry, objects popping in while driving, VRAM full]
---
# Streamed textures: from the title to the GPU (overview and pop-in guide)

**In one paragraph:** This is a map note. It ties together the eight files that move the game's streamed textures onto your graphics card: what the game asks for, which threads do the work, where the bytes are kept on the way, what limits how fast and how much, and every switch you can flip. It owns no source file itself (every file is in exactly one of the notes linked below). Read this first if you are chasing **pop-in while driving** or **video memory at 96%**.

## At a glance
| | |
|---|---|
| Job | Explain the whole streamed-texture path and point to the detailed notes |
| Runs on | See "Threads" below |
| Hot path? | Yes: textures stream by the thousand a second while driving |
| Depends on | [[larp-gpu - mips (streamed mip handles and kept textures)]], [[larp-gpu - texevents (placed textures and texture events)]], [[larp-gpu - texheap and residency (where host textures live in VRAM)]], [[larp-gpu - detile_gpu (GPU mip detiling)]], [[larp-gpu - mips maintenance (texture heap compaction)]], [[larp-gpu - texture helpers and texlevels (alias copies, detiling, missing-level diagnostics)]], [[larp-gpu - streamed chunks, write-combined heap and upload refill]] |
| Used by | You, when tuning or debugging |

## Words used in these notes
- **Mip / mip level / level**: a texture is stored at several sizes. Level 0 is the full-size image; each next level is half as wide and tall. "Finer" = closer to level 0 (sharper); "coarser" = smaller (blurrier). Pop-in is a texture jumping from coarse to fine.
- **Tiled / detile**: the console stores texture pixels in a scrambled ("swizzled", tiled) order that its GPU reads fast. A PC GPU wants them in another order. **Detiling** is reordering the bytes; it is done on the CPU or (for some textures) by a small compute shader on the GPU.
- **Host texture**: the real Direct3D 12 texture on your card that stands in for the game's texture.
- **Upload memory**: CPU-writable memory the GPU can read; bytes are written there, then a GPU copy moves them into the host texture.
- **Drain / submission**: every time the layer sends the game's GPU work ("a submission"), it first *drains* the queues of pending texture copies and puts them on the GPU queue ahead of the game's work (`Host::texture_send` `crates/larp-gpu/src/host.rs:8934`, `Host::mips_send` `crates/larp-gpu/src/host.rs:9078`).
- **Descriptor slot**: a small record the GPU reads to find a texture. The game writes its own slots; the layer writes the matching host slots.
- **Handle**: instead of a memory address, Overproof gives each streamed mip range a number with bit 62 set (`crates/larp-gpu/src/mips.rs:248`). The game's code stores it where it used to store an address.

## The three kinds of streamed texture

1. **Mip-streamed textures** (the big world textures whose detail goes up and down as you move): the game's mip streamer is replaced in the front end (`apps/larp` `mips.rs`) and calls `crate::mips` (`crates/larp-gpu/src/mips.rs:1-23`). Each texture gets a **mip handle**; each time the game wants more or fewer levels it opens a **change**. See [[larp-gpu - mips (streamed mip handles and kept textures)]].
2. **Loaded textures** (those that arrive with a streamed resource, `tex_init_loaded_q`): their bytes are already in memory when the game places them, so they get a **loaded handle** and are uploaded whole, once (`crates/larp-gpu/src/mips.rs:180-217`, `hand_out_loaded` `:3079`).
3. **Placed views** (any other texture the game places at an address and views with device method 0x230): handled by the **registry** in `crate::texevents`, keyed by address (`crates/larp-gpu/src/texevents.rs:6-30`). See [[larp-gpu - texevents (placed textures and texture events)]].

## Step by step: a finer mip level while you drive

1. **The game decides** it wants more levels for a texture (its own streamer: bands, distance, speed, job limits). Overproof does not choose which textures stream; the diagnostics build only watches the game's decisions (`crates/larp-gpu/src/texevents.rs:5252-6083`, lines "mip slots", "mip job limits", "mip stream memory").
2. **A change is opened** on the game's stream-tick thread under the game's `g_tex_mip_lock`: `set_levels` (`crates/larp-gpu/src/mips.rs:913`) or `hand_out` for the first time (`:795`). `open_change` (`:738`) first asks the **kept-texture store** whether this exact content (file path hash, texture index, first level) is already on the card (`Store::find` `:2493`). If it is, no disk read happens at all.
3. **If not found**, the host texture for the new level set is described and immediately handed to the `larp-mips-textures` workers to be **created early** while the disk read runs (`made_ahead` `:1497`, `make_early` `:1508`), so the submission thread does not wait for the driver.
4. **The disk read**: the front end asks `read_into` (`:949`) for a destination; the bytes land in a private CPU buffer (pooled, `LARP_MIPS_READ_POOL`, `:455-604`), not in game memory. DirectStorage-style storage workers write pieces and call `landed` (`:1220`) as each request ends.
5. **Detile**: on the storage worker that lands the last byte, `detile` (`:1938`) cuts the buffer into (level, slice) pieces. Large block-compressed 2D levels are queued for **GPU detiling** (`crate::detile_gpu::prepare`, `:2031`); everything else is detiled on the CPU into upload memory (`:2050-2092`).
6. **Queue**: the uploads go onto one ordered op list (`OPS`, `:689`). When every read of the change has landed and the host texture exists, the change **completes** (`complete` `:2266`): levels it keeps are card-copied from the old texture, and an `Op::Shows` exchange is queued (`exchange` `:2383`).
7. **Drain**: at the next submission, `Host::mips_send` takes all ops (`crates/larp-gpu/src/host.rs:9083`), may spread texture creation over up to three `larp-mips-burst` helpers (`prepare_burst` `crates/larp-gpu/src/mips.rs:1386`), records barriers, GPU detile dispatches (`crate::detile_gpu::record_wave`, `host.rs:9203`) and copies, and sends them on the graphics queue before the game's lists.
8. **Publish**: only after that drain sends the new texture does it become the handle's entry in the registry (`handles_sent` `crates/larp-gpu/src/texevents.rs:3247`). Slots showing the handle are rewritten, but each is **held on the old texture** until every list that might read it is ordered after the copy (`hold` `crates/larp-gpu/src/texevents.rs:2642`, `due` `:2862`). Only then do you see the finer level.

## Threads (on your 12-thread Ryzen 5 5600G)
| Thread name | Count on your PC | Job | Where |
|---|---|---|---|
| Game stream-tick thread | 1 (game's) | opens changes, asks read destinations | `mips.rs:21-23` |
| Storage workers (larp-hle dstorage) | (not in these files) | land bytes; **CPU detile runs here** for mip reads | `mips.rs:1214-1379` |
| `larp-mips-textures-0/1` | 2 (`pool_workers(12)=2`, `mips.rs:1555`) | create host textures early; confirm allocations for drops | `mips.rs:1468-1542` |
| `larp-detile-0/1` | 2 | detile loaded textures from a snapshot | `mips.rs:3233-3258` |
| `larp-mips-burst` | 3 (`burst_workers(12)=3`, `mips.rs:1431`) | make textures for bursts of 64+ at the drain | `mips.rs:1386-1429` |
| `larp-mip-compaction` | 1, below-normal priority | heap compaction placement | `mips/maintenance.rs:55-118` |
| `larp-textures-0/1` | 2 (`LARP_TEXEVENT_THREADS`) | read + detile placed-view textures | `texevents.rs:1331-1366` |
| `larp-upload-arenas` | 1 | make the next 32 MiB upload arena ahead of need | `texevents.rs:1627-1660` |
| `larp-upload-heaps` | 1 (in `heaps.rs`) | grows upload heaps behind the `Refill` gate | `refill.rs`, `heaps.rs:346-366` |
| Submission thread | 1 | drains, records copies, may read late textures itself | `host.rs:8934`, `host.rs:9078` |

That is about 12 streaming helper threads plus the game's own, on 6 physical cores. Most sleep most of the time, but during a fast drive they all wake together.

## What limits how fast and how much
| Limit | Value on an 8 GB card | Where |
|---|---|---|
| Game's own job limits (fresh loads, entries, pages) and its stream pool budget | game values (watched only) | `texevents.rs:5631-5694`, `:5931` |
| Kept-texture cache ceiling | about 290-300 MB (target / 24, clamped 128-512 MB) unless `LARP_KEPT_MIPS_MB` | `mips.rs:2651-2664` |
| Kept cache emptied further when card use + reserve > target | yes at 96% use | `mips.rs:2587-2597` |
| Texture heap block size | 32 MiB (budget under 10 GiB) | `texheap.rs:100-118` |
| New heaps only while use stays under target ("may grow") | past it, textures squeeze into free space; if none, a heap is made anyway and counted | `texheap.rs:16-22`, `:192` |
| Textures made early and not yet drained | 512 | `mips.rs:1544`, `:1527` |
| GPU detile scratch | 16 MiB arenas, 3 max (tight), 2 past compaction threshold, 1 past target | `detile_gpu.rs:49-98` |
| Placed-view upload bytes waiting | 256 MiB, then the drain reads the rest itself | `texevents.rs:107`, `:1226` |
| Upload arenas | 32 MiB each, 2 spares | `texevents.rs:110`, `:1477` |
| Read-buffer pool (CPU RAM) | 128 MiB | `mips.rs:477` |
| Loaded-texture snapshots (CPU RAM) | 1/8 of free RAM, at most 256 MiB | `mips.rs:3188-3197` |
| Compaction per look | 32 MiB / 48 textures under pressure, 8 MiB / 12 calm | `mips.rs:2746-2751` |
| Slot hold before a new texture shows | until its copy's submission is behind every list | `texevents.rs:917-920` |

## Why you see pop-in while driving (from this code)
1. **The game's streamer is the first gate.** If it is refusing jobs for pages or entries, or its pool is "starved", nothing below can help. A diagnostics build logs this every report (lines "mip job limits", "mip job frames", "mip stream memory"; `texevents.rs:5845-5952`).
2. **The kept-texture cache is small and empties under pressure.** At 96% video memory, `Store::trim` drops kept textures until the heaps have `used + reserve - target` free (`mips.rs:2587-2597`), and compaction drops kept textures that sit in sparse heaps (`mips/maintenance.rs:225-246`). Turning back to an area you just drove through then re-reads from the SATA SSD.
3. **A finer texture is shown one or more submissions late on purpose** (the hold), to avoid showing garbage (`texevents.rs:2573-2602`). At 15-25 fps each submission is 40-65 ms.
4. **A new texture waits behind the handle until a drain sends it** (`texevents.rs:3175-3204`).
5. **Partial reads never replace a complete texture** for arrays/volumes (`mips.rs:2351-2356`): a failed slice keeps the coarse texture.
6. **`LARP_FILLED_LEVELS`** deliberately shows a coarser level of a placed texture while the finer pages are missing, instead of black (`texevents.rs:1768-1794`).
7. **Video memory full**: textures placed past the target push the driver to evict or demote memory, which slows everything (`texheap.rs:16-22`).

## Every switch in this pipeline
| Name | Default | Effect | Note |
|---|---|---|---|
| `LARP_MIPS_READ_POOL` | on | reuse read buffers | [[larp-gpu - mips (streamed mip handles and kept textures)]] |
| `LARP_KEPT_MIPS_MB` | unset (target/24) | kept-texture cache ceiling in MiB; 0 disables keeping | same |
| `LARP_KEPT_CHECK` | off (diagnostics builds only) | re-read found textures and compare hashes | same |
| `LARP_COMPACT_TEXTURES` | `worker` | `0`/`off`, `1`/`sync`, `always`, `worker` | [[larp-gpu - mips maintenance (texture heap compaction)]] |
| `LARP_COMPACT_TIMING` | off (replay builds) | log compaction timings | same |
| `LARP_GPU_DETILE` | on | `0`/`off` keeps all detiling on the CPU | [[larp-gpu - detile_gpu (GPU mip detiling)]] |
| `VODKA_BATCH_DETILE` | on | `0`/`off`/`false`/`no` records each GPU detile with its own barriers | same |
| `LARP_TEX_BLOCK_MB` | auto (32/64/128) | texture heap block size, 8-256 | [[larp-gpu - texheap and residency (where host textures live in VRAM)]] |
| `LARP_TEXTURE_ALLOC_INFO_CACHE` | on | cache the driver's size answers per description | same |
| `LARP_TEXHEAP_FAST_SEARCH` | on | narrow the heap free-space search | same |
| `LARP_ASYNC_RESIDENT` | on | create read-only committed textures not resident and page them in on a paging queue | same |
| `LARP_TEXEVENT_THREADS` | 2 on your PC (1-8) | placed-view reader threads | [[larp-gpu - texevents (placed textures and texture events)]] |
| `LARP_FILLED_LEVELS` | on | show a coarser level while finer pages are missing | same |
| `LARP_UPLOAD_ARENA_SHARED` | on | threads share upload arenas | same |
| `LARP_UPLOAD_ARENA_AHEAD` | on | make the next arena in the background | same |
| `LARP_ALIAS_DIRECT` | on | direct GPU copy for same-family aliased textures | [[larp-gpu - texture helpers and texlevels (alias copies, detiling, missing-level diagnostics)]] |
| `LARP_STREAMED_FINAL_CHECK` | off | check that streamed chunks are never rewritten (in `crate::finals`) | [[larp-gpu - streamed chunks, write-combined heap and upload refill]] |

## How it could be improved (top ideas across the pipeline)
1. **Try `LARP_GPU_DETILE=0` on a GPU-limited card.** It frees up to 48 MiB of video memory for scratch and removes compute dispatches from a GPU that is already the bottleneck; the CPU (which has spare time at 15-25 fps) detiles instead. Measure pop-in and frame time. **[low-end] [pop-in]** impact medium, effort small (no code).
2. **Stop compaction from dropping kept textures and copying under constant pressure.** At 96% use the card is always "under pressure", so compaction runs at its large slice (32 MiB of GPU copies per look) and throws away cached textures in sparse heaps. A "pressure but GPU-bound" mode with calm limits would cut GPU work and keep the cache. **[low-end] [pop-in] [stutter]** impact medium, effort small.
3. **One shared streaming pool sized to physical cores.** Today three pools of 2, three burst helpers, a compaction thread and two arena/heap threads can all wake at once on 6 cores. **[stutter] [low-end]** impact medium, effort medium.
4. **Shorten the time between "detiled" and "visible".** Write new textures into a fresh descriptor slot instead of holding the old one, so a finer level can show one submission earlier. **[pop-in]** impact high, effort large.
5. **Turn on a diagnostics build for one drive** and read the "mip job limits" and "mip stream memory" lines to learn whether the game's own streamer (not the layer) is the bottleneck before changing anything. **[pop-in]** impact high (for diagnosis), effort small.

## Related
- [[larp-gpu - mips (streamed mip handles and kept textures)]]
- [[larp-gpu - mips maintenance (texture heap compaction)]]
- [[larp-gpu - texevents (placed textures and texture events)]]
- [[larp-gpu - texheap and residency (where host textures live in VRAM)]]
- [[larp-gpu - detile_gpu (GPU mip detiling)]]
- [[larp-gpu - texture helpers and texlevels (alias copies, detiling, missing-level diagnostics)]]
- [[larp-gpu - streamed chunks, write-combined heap and upload refill]]
- [[larp-gpu - cardmem]] (video memory budget, target, reserve, pressure level)
- [[larp-gpu - host (submission and presents)]]
