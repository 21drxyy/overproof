---
crate: larp-gpu
files:
  - crates/larp-gpu/src/cardmem.rs (1145 lines)
  - crates/larp-gpu/src/cardmem/placeline.rs (386 lines)
  - crates/larp-gpu/src/hostmem.rs (489 lines)
lines: 2020
tags: [audit, audit/larp-gpu, topic/video-memory, topic/texture-streaming, topic/pop-in, topic/low-end]
aliases: [VRAM budget, video memory budget, card budget, --card-budget, target, margin, placement cap, four fifths, streaming pressure, texture detail, band drop, pressure level, memory account, pools, LARP_MEM_LOG, LARP_ALIAS_SHARE, LARP_PLACE_MOVE, LARP_LOG_STREAM_PRESSURE, card memory summary, system RAM spill, shadow promotion, 96% VRAM]
---
# The card memory budget, the memory account and shadow promotion

**In one paragraph:** Windows gives every program a *budget* of the graphics card's own memory (VRAM). Windows does not refuse memory past that budget; it silently moves the excess into normal PC memory (RAM), the card then has to fetch it over the PCIe bus, frames take far longer, and eventually the device can be removed (the comment at `crates/larp-gpu/src/cardmem.rs:5-10` cites runs that reached 11.8 and 13.6 GB on a 7.1 GB budget before being removed). The game itself was sized for a console and never looks at the PC card's size, so VODKA has to keep the total under control itself. `hostmem.rs` is the **account**: how many bytes each part of VODKA (each *pool*) holds on the card and in PC memory. `cardmem.rs` is the **policy**: what the budget is, the *target* VODKA aims to stay under, which pools give up memory first, when a copy is put in PC memory instead of VRAM, and the **streaming pressure** that lowers far-away texture detail when the card is full. `placeline.rs` moves read-only copies that had to be put in PC memory back onto the card later, when room appears.

## At a glance
| | |
|---|---|
| Job | Measure VRAM use by pool, set a budget and target, decide VRAM vs PC RAM for copies, thin streamed textures under pressure |
| Runs on | `figures()` refreshed once a frame (or every 50 ms during loads); `pressure_tick` once a frame at frame start; `second()` once a second; `may_place` on whatever thread makes a host copy; `mover()` once a frame on the submit thread |
| Hot path? | Mildly: `band_drop` is called for every texture band the title chooses; `may_place` per copy made; the rest is once a frame or less |
| Depends on | `Host::video_memory` / `video_memory_groups` (DXGI `QueryVideoMemoryInfo`), [[larp-gpu - texheap]], [[larp-gpu - mips]], [[larp-gpu - pager]], [[larp-gpu - shadow]], `crate::rr`, `crate::dlssfg` |
| Used by | [[larp-gpu - shadow]] (`may_place`), [[larp-gpu - texheap]] (`may_grow`, `tight_budget`), [[larp-gpu - poolheap (alias pool sharing)]] (`share_pool`, `fresh_figures`), [[larp-gpu - placed buffer heaps, upload staging and copy slabs (heaps, staging, ownedslab)]] (`figures`, `tight_budget`), the title hooks (`band_drop`, `ask_texture_drop`), the launcher (`ask`), the performance panel (`hostmem::now`, `pressure_level`) |

## The owner's numbers (RTX 2070, 8 GB)
These come straight from the formulas below. The DXGI budget on an 8 GB card is not fixed; the tests use 7.1 GiB as "what the system gives an 8 GB card" (`cardmem.rs:825-826`). Using that value:

| Figure | Formula | Value on 7.1 GiB budget |
|---|---|---|
| Budget | DXGI local budget, or `--card-budget` if lower (`cardmem.rs:211-218`) | about 7,270 MiB |
| Margin | max(budget / 32, 160 MiB) (`cardmem.rs:125-127`) | about 227 MiB |
| **Target** | budget - margin | **about 7,043 MiB (96.9% of the budget)** |
| Reserve (free space kept in streamed-texture heaps) | budget / 16, clamped 256 MiB to 1 GiB (`cardmem.rs:151-153`) | about 454 MiB |
| **Placement cap** (copies may go in VRAM only below this) | budget / 10 x 8 (`cardmem.rs:672-675`) | **about 5,816 MiB** |
| Placement cap with Ray Reconstruction or frame generation on | cap - 512 MiB (card under 10 GiB) | **about 5,304 MiB** |
| Compaction threshold (texture heap compaction starts) | min(target - 256 MiB, placement cap) (`cardmem.rs:691-693`) | 5,816 / 5,304 MiB |
| Pressure floor | used > target: level 2; used > budget: level 4 (`cardmem.rs:137-145`) | above about 7,043 MiB the far and middle texture bands are thinned |
| Alias pool sharing | budget < 10 GiB (`cardmem.rs:706-720`, `SHARE_UNDER`) | **on** |
| "Tight budget" (smaller texture blocks, spare-heap trimming) | budget < 10 GiB (`cardmem.rs:725-731`) | **on** |

What this means for "VRAM about 96% full": the target is deliberately about 97% of the budget, so a card sitting at 96% is VODKA working as designed, right at its target. Once use crosses the target, the streaming pressure floor becomes 2 and far and middle texture bands are dropped a level (see below), and every new host copy of title memory over the 80% placement cap goes to PC RAM. Whether the owner's 96% is measured against the budget or against the full 8 GB is not known **(unsure)**; against 8 GB it would be about 7.9 GB, which is past a 7.1-7.5 GB budget and means Windows is already moving memory to PC RAM.

## How it works

### 1. The account (`hostmem.rs`)
- **Pools** (`Pool`, `hostmem.rs:57`) are purposes: `Streamed` (streamed textures), `Textures` (texture objects and render targets), `Copies` (host copies of title memory), `FedHeap` ([[larp-gpu - heapfeed (fed graphics heap)]]), `Geometry`, `RayTracing`, `Bind` (binding scratch, tables), `FrameGen`, `Sharpen`, `RayReconstruction`, `Upload`, `ReadBack`, `Diagnostics`, `AliasPool`. Names in the log are at `hostmem.rs:125-142`.
- **Place** (`hostmem.rs:148`): `Card` for DEFAULT and GPU_UPLOAD heaps and custom heaps in pool L1; `Pc` for UPLOAD, READBACK and the custom write-back heap (`place_of`, `hostmem.rs:156`). So upload memory is counted as PC memory.
- **How things are counted:** a committed buffer is counted at its width rounded up to 64 KiB, a texture at `GetResourceAllocationInfo` size (`committed`, `hostmem.rs:184`); a heap used whole at its size (`heap`, `hostmem.rs:199`); a piece of a [[larp-gpu - placed buffer heaps, upload staging and copy slabs (heaps, staging, ownedslab)]] heap at its length (`piece`, `hostmem.rs:218`); streamed textures are read from D3D12 Memory Allocator's own counts when the account is read (`now`, `hostmem.rs:334`).
- **How a count ends:** a tiny COM object (`Tag`, `hostmem.rs:251`) is attached to the resource as private data; when Windows destroys the resource, it releases the tag, and the tag's last release subtracts the bytes (`hostmem.rs:293-302`). No release path needs to know about the account. If an object refuses private data, it is not counted, said once (`hostmem.rs:239-244`).
- `Account::total` and `largest` (`hostmem.rs:317-327`) give per-place totals and pools largest first. Free space in VODKA's own heaps counts as VODKA's memory too.
- **The log line** (`second`, `hostmem.rs:392`; `line`, `hostmem.rs:414`): every 30 s at debug level, every 10 s at info level with `LARP_MEM_LOG=1`, and at once when the card's use first passes its budget. It lists pools on the card and in PC memory, free space, DXGI's own figures, "on the card and in no pool" (runtime, driver, DLSS, swap chain, pipelines, descriptor heaps), the title's write-combined heap use read straight from the title's allocator object (offsets 88, 48, 128, `hostmem.rs:371`), and the budget part from `cardmem::line`.

### 2. The figures and the target (`cardmem.rs`)
- `look()` (`cardmem.rs:184`) asks DXGI once per frame (or after 50 ms with no frame, `HELD`, during loads) and holds the result, so every reader in a frame sees the same numbers and title threads do not each call into the system. It also counts how many looks were over the target.
- `ask(budget)` (`cardmem.rs:103`): the launcher's `--card-budget` (bytes). The lower of it and the system's budget is used. Useful for sharing the card with other programs, or for testing a small card on a big one.
- `Figures::target()` (`cardmem.rs:125`): budget less max(budget/32, 160 MiB). From LarpCity PR #5691; the older sixteenth held a 6 GB card well under its budget with textures thinned for no reason (`cardmem.rs:156-160`).

### 3. The classes: who gives up memory first (`cardmem.rs:57-95`)
| Class | Pools | What happens near the target |
|---|---|---|
| Cache | kept mip textures (part of Streamed), free space in VODKA's heaps | Dropped first (`crate::mips` `Store::trim`) |
| Placeable | `Copies`, `Bind` | New ones go to PC RAM instead (`may_place`) |
| Title demand | `Streamed`, `Geometry` | Left to the title's own stream budget; VODKA thins far textures via the pressure |
| Required | everything else (texture objects, fed heap, ray tracing, frame gen, sharpen, RR, upload, read-back, diagnostics, alias pool) | Never refused |

`line()` (`cardmem.rs:767`) prints the bytes by class (what no pool names is added to Required) and the counters since the last line: looks over target, kept textures dropped, textures placed in a heap made past the target, textures given a heap of their own, small textures placed at 4 KiB alignment and the bytes saved.

### 4. What goes to system RAM: `may_place` (`cardmem.rs:644`)
- Called by [[larp-gpu - shadow]] for each host copy of title memory it is about to make. Answers **yes, VRAM** only if `used + copies admitted since the look + this copy` stays under the placement cap (80% of budget, less 512 MiB on cards under 10 GiB when Ray Reconstruction or frame generation is on, `upscaler_on`, `cardmem.rs:679`). Otherwise the copy is made in PC memory and the card reads it over PCIe.
- Why 80%: copies are made as the world loads, before its textures and render targets are on the card; the last fifth is kept for those (`cardmem.rs:637-643`). `UPSCALER_ROOM` (512 MiB) is an estimate for RR's guide textures (about 100 MB at 1440p) and frame generation's input copies (30-45 MB a frame) plus NGX/Streamline's own unreported memory (`cardmem.rs:659-665`).
- With no figures from DXGI, everything is allowed.
- `may_grow(bytes)` (`cardmem.rs:621`): asked by [[larp-gpu - texheap]] before making a new streamed-texture heap: allowed while use + growth since the look + copies admitted + the new heap stays within the **target**. Past it, textures take free space in existing heaps (which `mips` keeps free by dropping kept textures); a texture that still finds no room gets a heap anyway, counted as "placed in a heap made past it".

### 5. Bringing spilled copies back: `placeline.rs`
- Switch: `LARP_PLACE_MOVE` (on unless `0`/`off`, `placeline.rs:15-18`).
- A copy placed in PC memory is marked `SPILLED` (`Mark::spilled`, `placeline.rs:27`) and noted (`note`, `placeline.rs:71`). Each bind that reads it (vertex, index, constant reads; not copies, fills or ray-tracing ranges) stamps it "recently used" two frames ahead (`asked`, `placeline.rs:33`). Any write makes it ineligible for good (`wrote`, `placeline.rs:48`).
- `mover()` (`placeline.rs:80`), once a frame under the submission lock: takes recently-read spilled copies, and moves up to `min(placement room, 64 MiB)` (`PER_FRAME`, `placeline.rs:10`) of them to VRAM through `crate::shadow::place_move`, skipping any with pending writes or in-flight GPU writes.
- Room is the same placement cap as above (`placement_room`, `cardmem.rs:695`). **So once the card is past 80% of its budget, nothing is ever moved back.** On the owner's PC this is very likely the normal state **(unsure, needs a log)**.
- Diagnostics with `LARP_LOG_STREAM_PRESSURE=1`: per-interval counts of candidates, passes, over-headroom, frame-cap skips, pending writes, attempts and bytes promoted ("card memory: shadow placement interval").

### 6. The streaming pressure: thinning far textures (`cardmem.rs:294-499`)
- The title chooses a detail "band" 0 (coarsest, far) to 3 (finest, near) for each streamed texture. `band_drop(band)` (`cardmem.rs:263`) returns how many levels to drop: the larger of the player's **texture detail** setting (0-2, `ask_texture_drop`, `cardmem.rs:239`; reaches the game only when the hook `stream_band` is placed, `texture_drop_placed`) and the pressure's `adaptive_drop(level, band)` (`cardmem.rs:283`):

| level | bands 0-1 (far) | band 2 | band 3 (near) |
|---|---|---|---|
| 0 | 0 | 0 | 0 |
| 1 | 1 | 0 | 0 |
| 2 | 1 | 1 | 0 |
| 3 | 2 | 1 | 1 |
| 4 | 2 | 2 | 2 |

- `pressure_tick(frame)` (`cardmem.rs:461`), once a frame: samples the title's streaming pool from [[larp-gpu - pager]] (`pressure_sample`: refusals by budget and by space, pool use, pool budget), lets the pager grow its *elastic* pool budget if the card has room (`elastic_tick`), and computes `shortage` (`cardmem.rs:453`): if the pool budget grew this frame, only "no space" refusals count; otherwise all refusals count.
- `Pressure::step` (`cardmem.rs:359`): the floor is 4 if there were uncovered refusals, else the card floor (2 past target, 4 past budget). Below the floor for **8 frames in a row** (`RAISE_FRAMES`) raises one level. At or above it, after **450 calm frames** (`LOWER_FRAMES`, pool under 90% of its budget) it lowers one level. A lowering undone within 300 frames (`BOUNCE_FRAMES`) doubles the calm needed next time, up to 3 doublings (x8, 3,600 frames).
- Log: "streaming pressure: far streamed textures thinned to level N of 4 ..." at each change.
- Every 900 frames (`SUMMARY_FRAMES`) a "card memory summary" line gives the pools, process RAM (working set, commit), free PC RAM and page file, card use, budget, target, samples over target and at budget, minimum headroom, refusals, heap and taken bytes, kept textures, compaction counts, pool size, pressure level and pipeline count (`summary`, `cardmem.rs:545`).

**At the owner's 15-25 fps** these frame counts mean: raise after 0.3-0.5 s of pressure; lower only after 18-30 s of calm; after bounces up to 2.4-4 minutes. That is a strong bias towards staying thinned, which may contribute to blurry textures popping to sharp late while driving **(unsure; check the pressure level in the summary line)**.

### 7. Alias pool sharing switch
`share_pool()` (`cardmem.rs:706`): `LARP_ALIAS_SHARE=1/0` forces it; otherwise decided once at the first figures: on when the budget is under 10 GiB. When on, the game's render targets that share memory on the console also share it on the PC ([[larp-gpu - poolheap (alias pool sharing)]]). `tight_budget()` (`cardmem.rs:725`) is the same test without the override, used for smaller streamed-texture blocks and spare-heap trimming.

## File by file
- **`cardmem.rs`** (1145 lines): the budget figures and target, the four classes, `may_grow`, `may_place` and the placement cap, compaction threshold, share/tight decisions, the texture-detail setting, the streaming pressure (`Pressure`, `Sample`, `Refusals`, `shortage`, `BudgetWindow`), the summary line, the budget part of the account line. Tests (lines 820-1145): zero budgets, growth accounting, process memory sampling, the budget window, the 512 MiB upscaler room on an 8 GB card, the target margin, compaction threshold, band thinning order, no thinning with room, elastic growth hiding refusals, refusals counted once, raise fast / lower slow, small-card margins, the card-over-target hold, recovery through the margin (#1905), brief crossings, bounces.
- **`cardmem/placeline.rs`** (386 lines): the spill mark, the list of spilled copies, the once-a-frame mover with a 64 MiB/frame cap, and the diagnostics counters. Tests: zero headroom vs frame-cap skips, the unvisited tail, quiet passes, and that only recent read-only binds make a copy a candidate.
- **`hostmem.rs`** (489 lines): the pools and places, the private-data tag that counts a resource until its destruction, counting of heap pieces, `now()` and the account's log line including the title's write-combined heap use. No tests.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `Figures`, `target`, `reserve`, `pressure_floor` | `cardmem.rs:112-154` | Budget, use and derived thresholds |
| `figures` / `fresh_figures` | `cardmem.rs:222`, `:211` | Per-frame held figures / a fresh sample |
| `ask` | `cardmem.rs:103` | `--card-budget` |
| `class` | `cardmem.rs:80` | Pool to class |
| `may_place` | `cardmem.rs:644` | VRAM or PC RAM for a new host copy |
| `may_grow` | `cardmem.rs:621` | May the streamed-texture heaps grow |
| `placement_cap` | `cardmem.rs:672` | 80% of budget, less 512 MiB with RR/FG under 10 GiB |
| `band_drop`, `adaptive_drop` | `cardmem.rs:263`, `:283` | Levels dropped per band |
| `Pressure::step`, `pressure_tick` | `cardmem.rs:359`, `:461` | Pressure controller |
| `share_pool`, `tight_budget` | `cardmem.rs:706`, `:725` | Small-card decisions |
| `summary`, `line` | `cardmem.rs:545`, `:767` | Log lines |
| `placeline::Mark`, `note`, `mover` | `placeline.rs:20`, `:71`, `:80` | Spill tracking and promotion |
| `hostmem::Pool`, `Place`, `place_of` | `hostmem.rs:57`, `:148`, `:156` | Account categories |
| `hostmem::committed`, `heap`, `piece`, `Tag` | `hostmem.rs:184`, `:199`, `:218`, `:251` | Counting until destruction |
| `hostmem::now`, `second`, `line` | `hostmem.rs:334`, `:392`, `:414` | Reading and logging the account |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `larp run --card-budget` | system's | Lower budget for the layer | `cardmem.rs:103` |
| Texture detail (`settings.rs` `Target::TextureDetail`) | 0 | 0-2 levels below the title's choice for every streamed texture | `cardmem.rs:239` |
| `LARP_ALIAS_SHARE` | by budget (< 10 GiB: on) | `1` force alias sharing, `0` force off | `cardmem.rs:707-712` |
| `LARP_PLACE_MOVE` | on | `0`/`off` stops moving spilled copies back to VRAM | `placeline.rs:15-18` |
| `LARP_LOG_STREAM_PRESSURE` | off | `1`: diagnostics builds log promotion interval counts | `placeline.rs:175-180` |
| `LARP_MEM_LOG` | off | `1`: account line at info level every 10 s | `hostmem.rs:379-382` |
| `MARGIN_LEAST` | 160 MiB | Least margin below budget | `cardmem.rs:161` |
| `RESERVE_LEAST` / `RESERVE_MOST` | 256 MiB / 1 GiB | Reserve bounds | `cardmem.rs:163-164` |
| `HELD` | 50 ms | Figures held with no new frame | `cardmem.rs:167` |
| `MOST_TEXTURE_DROP` | 2 | Max player texture drop | `cardmem.rs:248` |
| `MOST_PRESSURE` / `CARD_OVER_MOST` | 4 / 2 | Pressure ceiling / ceiling past target | `cardmem.rs:339-342` |
| `RAISE_FRAMES` / `LOWER_FRAMES` / `BOUNCE_FRAMES` / `MOST_BOUNCES` | 8 / 450 / 300 / 3 | Pressure hysteresis (in frames) | `cardmem.rs:343-346` |
| `SUMMARY_FRAMES` | 900 | Frames between summary lines | `cardmem.rs:512` |
| `UPSCALER_ROOM` | 512 MiB | Room kept for RR / frame generation | `cardmem.rs:665` |
| `SHARE_UNDER` | 10 GiB | Small-card threshold | `cardmem.rs:737` |
| `PER_FRAME` (placeline) | 64 MiB | Most promoted per frame | `placeline.rs:10` |
| `EVERY` / `EVERY_MEM_LOG` | 30 s / 10 s | Account line period | `hostmem.rs:375-377` |

## Log messages
- "card memory: budget N MB (--card-budget); the lower of it and the system's holds".
- "card memory: streamed textures N levels below the title's choice": the player's texture detail changed.
- "streaming pressure: far streamed textures thinned to level N of 4 (0: as the title chooses); the nearest keep their detail longest" with `pool_mb`, `budget_mb`, `refused`, `shortage`, `card_over`, `card_over_budget`. If `card_over` is true the card itself is past its target.
- "card memory summary" (every 900 frames): the single best line for judging VRAM on the owner's PC. Look at `card_mb`, `budget_mb`, `target_mb`, `over_target_samples`, `min_headroom_mb` (negative means past budget), `level`.
- "the layer's memory on the host device, MB...": the full account (debug, or info with `LARP_MEM_LOG=1`); "as the card's use passes its budget" when triggered by crossing the budget.
- "memory account: a host object takes no private data and is not counted".
- "card memory: promoted read-only shadows" (debug, `mib=`).
- "card memory: shadow placement interval (repeat candidates included)" (diagnostics).

## Performance
- Figures are one DXGI query per frame, held under a small mutex (`LOOK`). `may_place` takes the same mutex per copy, which can be contended during world loads when thousands of copies are made **(unsure about size)**.
- `band_drop` is two atomic loads and a counter increment.
- The account costs two atomic adds per counted object and one COM private-data attach per resource.
- **What matters on an 8 GB card:** the target sits at about 97% of budget, so there is only about 227 MiB of slack for DXGI's budget moving (the comment at `cardmem.rs:21-23` says it moves by hundreds of MB). Any budget drop puts the card over budget, Windows starts moving memory to PC RAM, and frames get much slower. The alias pool heap is protected with HIGH residency priority ([[larp-gpu - poolheap (alias pool sharing)]]); other VRAM is not, here.

## Risks, bugs and oddities
1. **Frame-counted hysteresis at low fps.** All pressure timings are in frames (`cardmem.rs:343-346`); at 15-25 fps, lowering takes 18-30 s and after bounces several minutes. Likely to keep textures thinned longer than intended on slow PCs. Confidence high on the arithmetic, medium on visible effect.
2. **No promotion once past 80%.** `placeline::mover` uses the 80% placement cap as room (`placeline.rs:110`, `cardmem.rs:695-699`), so on a card that lives at 96% nothing spilled is ever moved back, even hot read-only vertex/index data. Confidence high.
3. **Hard-coded title offsets.** `title_wc_heap_use` reads raw offsets 88, 48 and 128 of a title object (`hostmem.rs:371`); a different game build would print nonsense (only a log line). Low.
4. **Thin margin vs a moving budget.** 227 MiB on a 7.1 GiB budget (`cardmem.rs:125-127`). A budget drop of a few hundred MB (Windows, browser, Discord overlay) pushes the card past budget at once. Medium.
5. **`share_pool` and `tight_budget` fixed at first figures.** If the first look happens with an unusual budget, the choice holds for the run (`cardmem.rs:713-719`). By design. Low.
6. **The upscaler room is an estimate,** not measured (`cardmem.rs:659-665`). Low.

## How it could be improved
1. **Make the pressure timers time-based, not frame-based.** Use seconds (e.g. raise after 0.3 s, lower after 15 s) so a 20 fps PC behaves like a 60 fps one. **[low-end] [pop-in] [visual]** Impact medium, effort small.
2. **A user setting for the VRAM safety margin on 8 GB cards** (for example budget/16 or 400 MiB), exposed in the launcher next to `--card-budget`. Trades a little texture detail for staying out of Windows' RAM spill. **[low-end] [stutter]** Impact medium to high, effort small.
3. **Promote hot spilled copies by evicting cache.** When the card is past the cap, drop kept mip textures (a Cache class) to make room for spilled copies that are read every frame, instead of never promoting. **[low-end] [stutter]** Impact medium, effort medium.
4. **Log the pressure level and over-target state in the performance overlay,** so the owner can see when far textures are thinned while driving. **[pop-in] [maintainability]** Impact low, effort small.
5. **Measure the upscaler room** (difference in DXGI use with RR on and off) instead of the 512 MiB guess; on the owner's PC RR costs 11-17 ms anyway, and turning it off frees this room plus RR's own textures. **[low-end]** Impact low to medium, effort small.
6. **Set residency priorities for other required VRAM** (fed heap, texture objects) as is done for the alias pool, so Windows moves streamed textures to PC RAM first when over budget **(unsure whether done elsewhere)**. **[stutter]** Impact medium, effort small.

## Related
- [[larp-gpu - video memory map (start here for VRAM)]]
- [[larp-gpu - placed buffer heaps, upload staging and copy slabs (heaps, staging, ownedslab)]]
- [[larp-gpu - poolheap (alias pool sharing)]]
- [[larp-gpu - heapfeed (fed graphics heap)]]
- [[larp-gpu - texheap]]
- [[larp-gpu - mips]]
- [[larp-gpu - pager]]
- [[larp-gpu - shadow]]
- [[00 Start here]]
