---
crate: larp-shader
files:
  - crates/larp-shader/src/emit/lower.rs lines 3046-3635 (of 19945)
lines: 590
tags: [audit, audit/larp-shader, topic/shader-translation, topic/gpu-vendor, topic/settings]
aliases: [host GPU detection, set_host_nvidia, set_host_amd, set_host_rdna2, set_host_max_wave, host_uses_wave32, LARP_HOST_FLOAT, LARP_PLAIN_INTS, LARP_COHERENT_VIEWS, LARP_BVH_FENCES, LARP_HEAP_FIRST_LANE, LARP_KILLS_GO_ON, USER_ZERO, lane pairs, local waves, quad mask, forced wave32, early depth, earlydepthstencil, packed 16-bit inputs]
---
# Shader lowering, part 3: host GPU switches and per-translation modes

**In one paragraph:** The same console shader is translated differently depending on the PC's GPU (NVIDIA, AMD, AMD RDNA 2, warp width 32 or 64) and on per-shader "modes" that the caller turns on for a retry (for example "run each 32-lane half as its own wave" or "every pixel lane keeps running past discard"). This part holds those global host flags, the environment variables that toggle vendor workarounds, the thread-local mode switches, the 16-bit input/output packing layout rules, and the test for "early depth" (running the depth test before the pixel shader). For an RTX 2070 the relevant facts are: host is NVIDIA, widest wave is 32, so `host_uses_wave32()` is true and every AMD-only switch is off unless forced.

## At a glance
| | |
|---|---|
| Job | Global host facts, env var switches and thread-local modes that steer lowering |
| Runs on | Set once at device creation (host flags); thread-locals set per translation on compile worker threads |
| Hot path? | No. Read during shader translation |
| Depends on | `crate::with_translation_setting` ([[larp-shader - crate overview]]) |
| Used by | Every lowering part; [[larp-shader - emit (translation entry and form selection)]] chooses modes and retries; the host renderer calls `set_host_*` ([[larp-gpu - device]] (unsure of name)) |

## How it works

### Host flags (`lower.rs:3044-3122`, `lower.rs:3188-3208`, `lower.rs:3377-3416`)
Process-wide atomics set once by the renderer:
- `set_host_amd` / `host_is_amd` (`lower.rs:3052-3059`): vendor 0x1002.
- `set_host_rdna2` / `host_is_rdna2` (`lower.rs:3066-3073`): RX 6000 series; some AMD-only forms off by default there.
- `set_host_nvidia` / `host_nvidia` (`lower.rs:3115-3122`).
- `set_host_max_wave` / `host_max_wave` (`lower.rs:3197-3208`): `WaveLaneCountMax`. On an RTX 2070 this is 32.
- `host_uses_wave32()` (`lower.rs:3378-3388`): true when the host's widest wave is 32 or `with_forced_wave32` is active, false in lane-pairs mode (lowered for 64, then rewritten).
- `host_runs_wave64()` (`lower.rs:3396-3398`): true on AMD RDNA (which can run 32 or 64).

### AMD-only switches (`lower.rs:3075-3111`)
`amd_switch(name)` (`lower.rs:3076-3082`): `1` forces on, `0` forces off, otherwise on only for AMD hosts. So on your NVIDIA card they are off unless you set them to 1.
- `LARP_PLAIN_INTS` (`lower.rs:3088-3090`): write bitfield extracts, 24-bit multiply-adds and high products as shifts/masks/64-bit multiplies instead of `Ubfe`/`Ibfe`/`UMad`/`IMad`/`UMul`/`IMul`, because AMD's compiler `amdxc64` crashed on the ray tracing resolve shaders.
- `LARP_COHERENT_VIEWS` (`lower.rs:3095-3097`): make UAVs `globallycoherent` in compute shaders that pass data between threads over barriers (AMD runs a group on two CUs with separate caches).
- `LARP_BVH_FENCES` (`lower.rs:3101-3103`): device memory fence before the BVH builder's atomics.
- `LARP_HEAP_FIRST_LANE` (`lower.rs:3109-3111`): in pixel shaders, read a uniform descriptor index from the first lane before clamping (works around an AMD driver device-lost).

### NVIDIA-only float shortcuts: `LARP_HOST_FLOAT` (`lower.rs:3147-3186`)
`host_float_bits()` returns a 3-bit mask, only on NVIDIA (`resolve_host_float_bits`, `lower.rs:3157-3159`):
- bit 0: use native `FMax`/`FMin` instead of the console-exact NaN-handling max/min (see part 6, `max_min`).
- bit 1: legacy multiply shortcut when one factor is a normal constant (part 1).
- bit 2: `med3` clamp shortcut (part 6).
Values: `0`/`off` = 0, `1`/`on` = all three (0b111), a number = that mask & 7. Default 0 (off) "so existing shader caches and default lowering stay unchanged" (`lower.rs:3161-3163`). Read once per process.

### `USER_ZERO` on NVIDIA (`lower.rs:3124-3145`)
`user_zero_wanted(stage)` is true on NVIDIA for every graphics stage (not compute). User-data rows then add a host "zero" dword loaded at runtime (`super::shader::USER_ZERO`, LarpCity #2811). This is a workaround: adding a runtime zero stops the NVIDIA compiler from folding or reordering something that otherwise breaks (the exact reason is not in this file, **(unsure)**). It costs one constant-buffer load per shader and one add per user-data read.

### Thread-local modes (`lower.rs:3210-3341`, `lower.rs:3390-3416`)
Each is set by `crate::with_translation_setting` for the duration of one translation, and restored afterwards even on panic:
| Mode | Function | Meaning |
|---|---|---|
| `MADE` | `with_made` (`lower.rs:3229`) | First-lane reads of values made only of scalars are recomputed per thread instead of exchanged (exact; per shader via by_hash) |
| `CONSOLE_BRANCHES` | `with_console_branches` (`lower.rs:3243`) | Lower as the console runs: split wave exchanging, with rules limiting exchanges to values that depend on the other half |
| `LOCAL_WAVES` | `with_local_waves` (`lower.rs:3283`) | Each host 32-wave is its own wave: no exchange, no barriers; only for the allocation idiom (see part 2 `wave_local`) |
| `LOCAL_ANY` | `with_local_waves_any` (`lower.rs:3254`) | Last resort: every mask and lane read per host wave, lanes numbered per half. Wrong for programs that treat one wave as the whole group |
| `IDLE_LDS_READS` | `with_idle_lds_reads` (`lower.rs:3263`) | Inactive lanes read LDS dword 0 instead of a garbage address |
| `MEASURED` | `with_measured_descriptors` (`lower.rs:3300`) | Unused 8-dword descriptor loads treated as 2D images whose size is read (PS_PuddleDetect) |
| `KILLS_GO_ON` | `with_kills_going_on` (`lower.rs:3319`) | Pixel lanes keep running past `discard` until export, so quad derivatives stay valid |
| `QUAD_MASK` | `with_quad_mask` (`lower.rs:3329`) | Pixel shader variant that first kills pixels whose bit in a quad-mask dword is clear; disables early depth |
| `LANE_PAIRS` | `with_lane_pairs` (`lower.rs:3338`) | Lower for wave64 then rewrite so each host thread carries console lanes n and n+32 |
| `FORCED_WAVE32` | `with_forced_wave32` (`lower.rs:3402`) | Use 32-lane forms for a program that does not translate for 64 |
| `ONLY_DATA` | const (`lower.rs:3288`) | Refusal text "a descriptor read only as data" |

### Lane read census (`lower.rs:3342-3375`)
`implicit_derivatives(name)` lists the sample instructions that take derivatives from the quad. `quad_swizzle(offset)` decodes whether a `ds_swizzle_b32` stays inside each quad. `lane_reads(p, stage, wave64)` counts: pixel quad reads (swizzles and DPP row ops), compute samples with implicit derivatives, and `ds_bpermute_b32` in wave64 compute. Used by the caller to choose a mode.

### `reads_mask_as_data` (`lower.rs:3418-3441`)
True when an instruction reads a lane mask as a number (scalar op that does not produce a mask, or a vector op other than `v_cndmask_b32` and carry-in ops).

### 16-bit packed inputs and outputs (`lower.rs:3443-3607`)
The console stores 16-bit attributes either one per dword or two per dword (packed). DXIL signatures pack differently. `packed_layout` (`lower.rs:3460-3500`) reproduces the console's rule (documented with the title's pedestrian shaders: TEXCOORD7 and TEXCOORD6 examples, `lower.rs:3452-3457`): a parameter leads with the first element of its first row, then its second row; elements packed behind another in the same register follow in the first parameter with whole dwords left. `packed_half` (`lower.rs:3506-3518`) finds the source of one half. `input_packs` (`lower.rs:3522-3542`), `half_outputs` (`lower.rs:3547-3574`) and `half_input_partners` (`lower.rs:3581-3607`) find partner rows when metadata leaves them out (next free 16-bit row in row order).

### `unsupported` and `early_depth` (`lower.rs:3609-3633`)
`unsupported(offset, what)` wraps a refusal. `early_depth(io, outputs)` (`lower.rs:3621-3633`): true when the console runs depth/stencil before the pixel shader (`DB_SHADER_CONTROL` bit 12) and the shader does not export depth, stencil or coverage. Then DXIL gets `ForceEarlyDepthStencil`. This is a performance win: hidden pixels are rejected before the shader runs, and UAV writes are not done for rejected pixels.

## File by file
- **`crates/larp-shader/src/emit/lower.rs` lines 3046-3635**: host atomics and switches, env var readers, test-only overrides (`TEST_USER_ZERO`, `TEST_HOST_FLOAT_BITS`, `TEST_HOST_WAVE32`), thread-local mode flags and their `with_*` wrappers, lane read census, packed 16-bit layout, early depth test. No tests in this range (the tests that use these are in part 13).

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `host_float_bits` | `lower.rs:3164` | NVIDIA float shortcut mask (`LARP_HOST_FLOAT`) |
| `amd_switch` | `lower.rs:3076` | Env switch defaulting to "is AMD" |
| `user_zero_wanted` | `lower.rs:3134` | NVIDIA graphics stages add a runtime zero |
| `host_uses_wave32` | `lower.rs:3378` | Use 32-lane forms (true on RTX 2070) |
| `with_*` mode setters | `lower.rs:3229-3411` | Per-translation modes |
| `lane_reads` | `lower.rs:3358` | Counts cross-lane reads by kind |
| `packed_layout` | `lower.rs:3460` | Console layout of packed 16-bit attributes |
| `early_depth` | `lower.rs:3621` | Whether to force early depth/stencil |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `LARP_HOST_FLOAT` | 0 | NVIDIA only: bit0 native min/max, bit1 legacy mul shortcut, bit2 med3 clamp. `1`/`on` = all | `lower.rs:3164-3186` (once) |
| `LARP_PLAIN_INTS` | on for AMD, off otherwise | Plain shifts/masks instead of bitfield/mad intrinsics | `lower.rs:3088` (each call, not cached) |
| `LARP_COHERENT_VIEWS` | on for AMD | Globally coherent UAVs in barrier-sharing compute | `lower.rs:3095` |
| `LARP_BVH_FENCES` | on for AMD | Fence before BVH builder atomics | `lower.rs:3101` |
| `LARP_HEAP_FIRST_LANE` | on for AMD | First-lane read of pixel descriptor index | `lower.rs:3109` |
| `LARP_KILLS_GO_ON` | mentioned as off by default on RDNA 2 (`lower.rs:3065`); read elsewhere | Kills go on | not read in this range |
| Host max wave | from device | 32 on NVIDIA | `lower.rs:3197` |

## Log messages
None in this range.

## Performance
- `amd_switch` calls `std::env::var` on every call (`lower.rs:3076-3082`), not cached. These are called during translation, possibly per instruction; a small compile-time cost (Windows env lookup takes a lock and allocates). Low impact.
- On RTX 2070, `host_uses_wave32()` is true, so every console wave64 compute shader goes through the split/local/pairs machinery (part 2, part 7). This is the single most important vendor-dependent cost.
- `USER_ZERO` adds a constant load and an add per user-data read in every NVIDIA graphics shader. Tiny per use but everywhere.
- `early_depth` enables early-Z when the console did; good for a GPU-limited card.

## Risks, bugs and oddities
- `LARP_HOST_FLOAT` defaults off, so NVIDIA users get the slower exact forms (by design for cache stability).
- `user_zero_for` hard-codes "NVIDIA and not compute" (`lower.rs:3143-3145`); the reason is only a ticket number, **(unsure)** whether it is still needed on current drivers.
- `LOCAL_ANY` is documented as possibly wrong for programs that treat one wave as the whole group (`lower.rs:3247-3253`): any such shader could show tiled or half-wrong results on NVIDIA (medium confidence it can happen for some shader; it is a last resort).

## How it could be improved
1. **Cache `amd_switch` results in `OnceLock`s** like the other switches. **[stutter]** impact low, effort small.
2. **Measure `LARP_HOST_FLOAT=7` on the RTX 2070** and, if images match, make it default on NVIDIA (bumping the shader cache version). Saves ALU in min/max, legacy mul and clamp-heavy shaders. **[low-end]** impact low-medium, effort small.
3. **Re-test whether `USER_ZERO` is still needed** on current NVIDIA drivers; if not, drop it to save a load per shader. **[low-end]** impact low, effort small (needs testing).
4. **Record which mode each shader finally used** (local, pairs, exchange, forced wave32) in the translation log, so the owner can see how many shaders pay the exchange cost. **[maintainability]** impact medium, effort small.

## Related
- [[larp-shader - lower 01 (overview, entry and retry loop)]]
- [[larp-shader - lower 02 (lane, wave and LDS analysis)]]
- [[larp-shader - lower 06 (operands and float helpers)]] (uses `host_float_bits`)
- [[larp-shader - emit (translation entry and form selection)]], [[larp-shader - emit by_hash (per-shader fixes)]]
