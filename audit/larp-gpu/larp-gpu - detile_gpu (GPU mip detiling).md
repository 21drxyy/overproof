---
crate: larp-gpu
files:
  - crates/larp-gpu/src/detile_gpu.rs (1205 lines)
lines: 1205
tags: [audit, audit/larp-gpu, topic/texture-streaming, topic/vram, topic/gpu-cost]
aliases: [GPU detile, compute detile, detile shader, scratch arenas, LARP_GPU_DETILE, VODKA_BATCH_DETILE, detile batching]
---
# GPU detiling of streamed mip levels

**In one paragraph:** Console textures are stored with their pixels "tiled" (scrambled into a GPU-friendly order). Before a PC GPU can use them, they must be reordered. Normally the CPU does it. This file lets the **GPU** do it for big block-compressed 2D mip levels with a small compute shader: the raw tiled bytes are copied into upload memory, a shader writes the reordered bytes into a scratch buffer on the card, and a copy moves them into the texture. It saves CPU time at the cost of a little GPU time and up to 48 MiB of video memory on your card.

## At a glance
| | |
|---|---|
| Job | Decide which mips may be GPU-detiled, reserve scratch output, record batched dispatches and copies |
| Runs on | `prepare`: the storage worker that lands a mip read; `record_wave`: the submission thread inside `Host::mips_send` (`host.rs:9203`); `trim_idle`: once a second from `heaps::second` (`heaps.rs:389`); `prewarm` at gameplay start (`host.rs:2077`) |
| Hot path? | Yes while driving (each eligible streamed mip) |
| Depends on | `larp_formats::texture::Layout`, [[larp-gpu - cardmem]], `crate::heaps` (Card kind), `crate::texevents::upload_memory` |
| Used by | [[larp-gpu - mips (streamed mip handles and kept textures)]] (`detile`, `Op::GpuUpload`), [[larp-gpu - host (submission and presents)]] |

## How it works
1. **Eligibility** `supports` (`crates/larp-gpu/src/detile_gpu.rs:555-572`): 2D, depth 1, not thick, one sample, 4x4 block-compressed with 8 or 16 bytes per block (BC1-BC7), not linear, not XOR-swizzled, addressable, not in the mip tail, and at least 64 KiB both by visible size and by pitch. Smaller and other mips stay on the CPU.
2. **Shader** (`:12-38`): one thread per block; the source offset is the block's macro position plus OR-ed bit offsets for each of 8 x-bits and 8 y-bits (`parameters` `:360-387` precomputes them from the layout). Compiled with FXC `cs_5_1` once (`pass` `:235-271`); if that fails, warns and uses the CPU.
3. **Prepare** (`:325-358`): checks the shader's last store fits the reserved output; reserves output in a scratch arena (`output_buffer`); copies the tiled source into upload memory. Returns `None` (CPU fallback) on any failure.
4. **Scratch arenas** (`:47-188`): 16 MiB default-heap buffers placed in `heaps::Kind::Card` (`make_scratch` `:282-293`). `output_buffer_in` tries, in order: pack into an arena already used this frame; reuse a fully retired arena; grow up to the limit (driver call outside the lock); share an older in-flight arena only if it is under half full. Mips over 16 MiB (beyond 4096x4096 BC7) go to the CPU.
5. **Arena limit** `arena_limit_for` (`:83-98`): 1 when over budget; past the target 1 (tight budget) or 2; past the compaction threshold on a tight budget 2; else 3 (tight, budget under 10 GiB: your card) or 4.
6. **Trim** `trim_idle` (`:192-233`): once a second; keeps 1 warm idle arena (0 when over budget), drops arenas above the limit and ones idle for 10 s.
7. **Record** `record_wave` / `schedule_wave` (`:399-533`): in a batch (`VODKA_BATCH_DETILE` on), all arenas move to UAV once, bind the pass once, run all dispatches, move to copy-source once, emit **every** copy in original order, move back to common: 3 barrier groups instead of 3 per mip (test `:663-682`). If two reservations in one arena overlap, it falls back to per-op order (`:438-453`, `:455-472`).
8. **Dispatch** (`:536-551`): root constants, raw SRV and UAV addresses, `Dispatch(width/64, height, 1)`.

## File by file
- **`detile_gpu.rs`**: the above plus tests: batch switch parsing; batching keeps mixed copy order; 32 uploads reduce to 3 transitions; overlapping reservations serialize; the scratch pool bounds bursts, avoids re-pinning nearly-full arenas, trims idle arenas under VRAM pressure, allocates without the lock; `supports` rules; `prepare` declines without a device for ineligible mips; shader addressing equals the layout library for six swizzles, two block sizes and all mips (`:858-899`); and an ignored hardware test that the GPU output matches the CPU detile byte for byte with the debug layer clean (`:901-1204`).

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `SHADER` | `detile_gpu.rs:12` | the compute shader |
| `Scratch`, `ScratchPool`, `output_buffer_in` | `:50-188` | scratch arenas |
| `arena_limit_for` / `trim_idle` / `prewarm` | `:83`, `:192`, `:297` | VRAM-aware pool size |
| `enabled` | `:277` | `LARP_GPU_DETILE` |
| `Prepared` / `prepare` | `:306`, `:325` | one GPU-detiled mip |
| `schedule_wave` / `record_wave` | `:408`, `:481` | batched recording |
| `supports` | `:555` | eligibility |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `LARP_GPU_DETILE` | on (`0`/`off` disables) | GPU detiling of eligible mips | `detile_gpu.rs:277-280` |
| `VODKA_BATCH_DETILE` | on (`0`/`off`/`false`/`no` disable) | batch barriers per wave | `:390-397` |
| `SCRATCH_BYTES` | 16 MiB | arena size and largest GPU-detiled mip | `:49` |
| `SCRATCH_ARENAS_MAX` / `SCRATCH_ARENAS_TIGHT` | 4 / 3 | arena caps | `:63-64` |
| `SCRATCH_IDLE_MS` | 10 s | idle arena lifetime | `:65` |

## Log messages
- `GPU mip detile unavailable; using CPU detile` (warn, `:239`): the shader or pipeline could not be made.

## Performance
- **Video memory**: up to 3 x 16 MiB = 48 MiB of scratch on your card (fewer under pressure), plus a warm one kept.
- **GPU time**: one small dispatch per mip plus a copy; cheap, but on a GPU-limited card it is on the same graphics queue ahead of the game's frame.
- **CPU time saved**: the CPU no longer reorders large mips on the storage workers; it only memcpy's the raw bytes into upload memory.
- Creating a new arena is a driver call, made without the pool lock.

## Risks, bugs and oddities
- **The pass is created lazily on first `prepare`** (`:332`), which compiles a shader with FXC on a storage worker the first time. One-time hitch. Confidence medium.
- `record_wave` takes `PASS.get()` and `expect`s it when binding (`:519`); safe because only `prepare` creates GPU ops and it initialises the pass first. Confidence high.
- When pressure shrinks the limit, step 4 of `output_buffer_in` still shares in-flight arenas, so more mips fall back to the CPU exactly when video memory is tight (by design). Confidence high.

## How it could be improved
1. **Try `LARP_GPU_DETILE=0` on GPU-limited 8 GB cards** to free up to 48 MiB and remove dispatches; the 6-core CPU has headroom at 15-25 fps. Compare pop-in and frame time. **[low-end] [pop-in]** impact medium, effort small (no code).
2. **Compile the shader at startup** (`prewarm` already exists, `:297`; also force `pass()` there even when over budget). **[stutter]** impact low, effort small.
3. **Choose GPU or CPU per mip from measured load** (GPU frame time vs storage worker backlog). **[low-end]** impact medium, effort medium.

## Related
- [[larp-gpu - mips (streamed mip handles and kept textures)]]
- [[larp-gpu - streamed textures (overview and pop-in guide)]]
- [[larp-gpu - cardmem]]
- [[larp-gpu - heaps]]
