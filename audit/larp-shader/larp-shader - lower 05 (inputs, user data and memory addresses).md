---
crate: larp-shader
files:
  - crates/larp-shader/src/emit/lower.rs lines 5115-6037 (of 19945)
lines: 923
tags: [audit, audit/larp-shader, topic/shader-translation, topic/memory, topic/user-data]
aliases: [shader inputs, user data, root constants, cbufferLoadLegacy, USER_ZERO, host_word, SV_Barycentrics, barycentrics, SV_VertexID, group id, USER_GROUP_BASE, title memory, memory directory, SLOT_MEMORY, SLOT_FAULTS, memory faults, global_load by address, global atomics, float atomic min max, s_load by address, lane mask ballot, waveActiveBallot]
---
# Shader lowering, part 5: inputs, user data and title memory addresses

**In one paragraph:** A console shader gets its starting values in registers: some come from the vertex or pixel being processed (position, interpolated attributes, thread number), others are "user data" the game wrote for this draw (addresses of tables, constants). On the PC, the first kind become DXIL input loads; the second kind become reads from a small constant buffer the host fills per draw. Some console shaders also read memory by raw 64-bit address, which a PC shader cannot do; Overproof keeps a "memory directory" (a table that maps 64 KB pages of console address space to copies on the PC) and translates each such access into a directory lookup plus a read from the right copy. This part also builds "ballots" (one bit per lane) when a shader reads a lane mask as a number.

## At a glance
| | |
|---|---|
| Job | Give every input register a DXIL value; read user data; translate address-based memory access |
| Runs on | Compile worker threads during lowering |
| Hot path? | Not per frame. The generated memory-directory code runs on the GPU per access and is costly |
| Depends on | [[larp-shader - shader module builder (shader.rs)]] (`user_data_handle`, `root_srv_handle`, `heap_handle`, `MEMORY_*`, `USER_*` constants), [[larp-shader - io]], [[larp-shader - native]], [[larp-shader - spill]] |
| Used by | Every translator through `get`/`i32_of`; `smem`/`buffer` call `memory`, `view_address` |

## How it works

### Exports bookkeeping (`lower.rs:5115-5122`)
`exported_out(b)` is true if block `b` lies behind a final colour/position export, or contains one (`has_done_export`). Used to know when a pixel is "done" (part 12).

### Program inputs (`lower.rs:5124-5162`)
For each input register:
- Scalar registers that are user-data parameters are loaded on first use (`lower.rs:5129`).
- Barycentric VGPRs are loaded lazily, because most programs only use them inside interpolation instructions (`lower.rs:5130-5134`).
- Scalar registers above the ones hardware initialises read 0 (they hold leftovers on the console, so nothing depends on them) (`lower.rs:5137-5144`). "Parked" scalars (spilled into VGPR lanes by `ir::unspill`) read 0 too (`lower.rs:5145-5148`). Otherwise `Missing("a hardware SGPR input")`.
- SCC on entry is missing. VGPRs nobody set read 0 (`lower.rs:5151-5157`).

### `input` (`lower.rs:5164-5252`)
Maps each kind of input:
| Console input | PC form |
|---|---|
| Vertex id / instance id | `SV_VertexID` / `SV_InstanceID`, added after the other rows if the console signature lacks them (`lower.rs:5225-5249`) |
| Position | `SV_Position` channel |
| Attribute | signature row/channel (`find_input`); missing if not declared |
| Barycentric | `SV_Barycentrics` (see below) |
| Primitive id, group info, other pixel system inputs | Missing |
| Front face | `SV_IsFrontFace` (kind 13) |
| Thread id in group | `thread_id` (part 7) |
| Group id | `groupId` (DXIL op 94); for one-dimensional dispatches plus a host word `USER_GROUP_BASE` (`lower.rs:5181-5189`) |
| Mesh group | group id times `mesh_stride` |
| Merged wave info | wave index in bits 24-27 only (`lower.rs:5198-5206`) |

`one_dimensional` (`lower.rs:5258-5263`): a compute shader that reads only group x, uses at most 20 user-data words (`MOST`), and is not spilled. The group base lets the host split one large dispatch into several and still give the right group numbers (**(unsure)** of the exact host use; the add itself is at `lower.rs:5187-5188`).

`load_input` refuses 16-bit vertex inputs (`lower.rs:5284-5288`). `load_any_input` (`lower.rs:5293-5334`) marks the column used and emits `loadInput` (DXIL op 4) in the entry block, then bitcasts floats to `i32`.

### `get` and `i32_of` (`lower.rs:5336-5367`, `lower.rs:5443-5449`)
`get(v)` is the lookup every translator uses. Order: "free" values (scalar-made recomputations), mask dwords when allowed, already-lowered values, user-data parameters (loaded on first use), lazy barycentrics, else `Err("a value defined after its use")`. `i32_of` zero-extends 1-bit values.

### Barycentrics (`lower.rs:5384-5441`)
GFX10 interpolates `P0 + i*(P1-P0) + j*(P2-P0)`. On the PC, `SV_Barycentrics` gives weights (x, y, z) for vertices 0, 1, 2, vertex 0 being the provoking vertex, so console i = y and j = z. At most two interpolation modes (DXIL allows two `SV_Barycentrics` elements). Triangles only (shortcut, `lower.rs:5392-5393`). Sets the `BARYCENTRICS` flag. Used only when the shader does its own interpolation maths; normal interpolation uses DXIL's built-in interpolation (part 11).

### User data (`lower.rs:5451-5562`)
- `user(param, dword)` (`lower.rs:5452-5470`): a root parameter's dword. Heap parameters read 0; constants and tables are read from the user-data constant buffer; root descriptors are missing.
- `user_first` (`lower.rs:5478-5484`): 16 when the program has a spilled user-data table (keeps the root signature under 64 dwords).
- `host_word` (`lower.rs:5489-5522`): extra dwords the host computes at bind time (for example `USER_VIEW_ADDRESS`, `USER_MEMORY_BASE`, `USER_GROUP_BASE`, `USER_ZERO`, `USER_QUAD_MASK`), placed after the layout's own dwords.
- `user_at` (`lower.rs:5525-5562`): emits `cbufferLoadLegacy` (DXIL op 59) of row `index / 4` in the entry block and extracts the dword. On NVIDIA graphics stages the row index has the runtime `USER_ZERO` dword added (`lower.rs:5537-5552`).

### View addresses and counted views (`lower.rs:5573-5627`)
`view_address(site)`: when a scalar load reads the first two dwords of a 4-dword buffer descriptor from a table (the code wants the buffer's raw address), the host supplies the title address as two host words (`USER_VIEW_ADDRESS`, `+1`). `counted_view`: for shaders flagged `COUNTED_VIEWS` by hash, finds the strided SRV whose descriptor is read.

### Title memory by address (`lower.rs:5629-5723`)
`address_plus` adds an offset to a 64-bit (lo, hi) pair with carry/borrow.

`memory(lo, hi, guard)` is how a raw console address is read on the PC:
1. Page number = address bits 16-39 (64 KB pages), clamped with `UMin` to `MEMORY_PAGES - 1` (`lower.rs:5661-5670`).
2. Reads two dwords from the memory directory (root SRV `SLOT_MEMORY`): which PC copy holds the page, and the byte where the page starts in it (`lower.rs:5673-5684`).
3. If the page has no copy, active lanes write the page number to a fault list UAV (`SLOT_FAULTS`) at `1 + page % (MEMORY_FAULTS-1)` so the host can mirror that page later; the read then goes to the null view and returns zeros (`lower.rs:5685-5713`). The comment notes that storing for every access (not only missing pages) was a write over the PCIe bus per BVH node read, now avoided.
4. Builds a descriptor-heap handle at `USER_MEMORY_BASE + copy` and the byte `start + (lo & 0xFFFF)` (`lower.rs:5716-5722`).

### `memory_flat` (`lower.rs:5728-5911`)
`global_load_*`, `global_store_*`, `global_atomic_*` with a per-lane 64-bit address in VGPRs. Loads use one `rawBufferLoad` with a mask for up to 4 dwords; stores one `rawBufferStore` guarded by EXEC; atomics map to `atomicBinOp` codes (add, sub as add of negation, and, or, xor, smin, smax, umin, umax, swap). Float `fmin`/`fmax` atomics have no DXIL form: a compare-exchange loop (`lower.rs:5853-5904`) that retries until no other thread got in, capped at 65,536 passes. With `glc` the old value is returned.

### `memory_smem` (`lower.rs:5915-5972`)
`s_load_dword[x2..x16]` by address: adds the offset register with carry, then reads in groups of 4 dwords through `memory`.

### `mask_dword`: lane mask as a number (`lower.rs:5974-6034`)
When code reads a lane mask as data (count bits, find first), the translator makes a `waveActiveBallot` (DXIL op 116) of the lane's boolean in the block where the mask was written (`lower.rs:5993-6014`). Refused if the mask holds lanes outside EXEC there (`MASK_ELSEWHERE`), if it depends on its own value (recursion guard), or in a split wave where not every lane runs (`need()` + refuse). In a split wave the two halves exchange their 32-bit ballots so each has the full 64-bit console mask (`lower.rs:6015-6028`). Results are cached per mask.

## File by file
- **`crates/larp-shader/src/emit/lower.rs` lines 5115-6037**: export bookkeeping, program inputs, input loads, value lookup, barycentrics, user data and host words, view address, counted view, address arithmetic, the memory directory, address-based global and scalar memory, and mask ballots. No tests in this range.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `inputs` | `lower.rs:5125` | Values for every input register |
| `input` | `lower.rs:5164` | One system value or attribute |
| `get` | `lower.rs:5337` | Look up the DXIL form of an IR value |
| `barycentric` | `lower.rs:5394` | Console i/j from `SV_Barycentrics` |
| `user` / `user_at` | `lower.rs:5452` / `lower.rs:5525` | User-data dwords from the constant buffer |
| `host_word` | `lower.rs:5489` | Extra host-computed dwords |
| `view_address` | `lower.rs:5579` | Raw address of a bound buffer view |
| `memory` | `lower.rs:5655` | Console address to PC copy and byte |
| `memory_flat` | `lower.rs:5728` | Address-based loads, stores, atomics |
| `memory_smem` | `lower.rs:5915` | Address-based scalar loads |
| `mask_dword` | `lower.rs:5976` | Ballot of a lane mask |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `MOST` (constant) | 20 user-data words | Limit for adding a `USER_GROUP_BASE` word | `lower.rs:5259` |
| Spilled user offset | 16 | User data starts at 16 for spilled programs | `lower.rs:5479-5483` |
| Float atomic loop cap | 65,536 passes | Stops a broken card from hanging | `lower.rs:5895` |
| `MEMORY_PAGES`, `MEMORY_FAULTS`, `SLOT_MEMORY`, `SLOT_FAULTS`, `USER_MEMORY_BASE` | from `shader.rs` | Memory directory geometry | `lower.rs:5656` |
No environment variables are read in this range.

## Log messages
None written. Refusals include "a hardware SGPR input", "SCC on entry", "a vertex input the signature lacks", "the primitive id", "a pixel system input", "a 16-bit input", "pull-model barycentrics", "barycentrics of a third interpolation mode", "a value defined after its use", "a root descriptor", "a global address with a scalar base", "a lane mask read as data in a half-wave", "a lane mask exchanged where not every lane runs", "a lane mask whose lanes depend on its own value".

## Performance
- **Memory directory accesses are expensive on the GPU**: each `memory()` call is a directory load (dependent memory read), an integer remainder, a guarded fault store (a branch), and then a descriptor-heap handle built from a per-lane index, followed by the real load. On NVIDIA, a handle from a value that differs between lanes must be non-uniform, and the driver serialises over distinct handles within a warp. These accesses are used for ray tracing structure walks and other address-based reads. This is a likely contributor to the cost of the ray-traced passes on the RTX 2070 (medium confidence; depends on how often such shaders run).
- The fault store only happens for missing pages (`lower.rs:5685-5690`), so normal frames do not write over PCIe.
- Float atomic min/max become compare-exchange loops: under contention each lane may loop several times. Turing has no native float atomic min/max in DXIL SM6.x either.
- `user_at` loads are in the entry block, once per dword per invocation: cheap. On NVIDIA the added `USER_ZERO` makes the constant-buffer row index dynamic, which likely changes a direct constant operand into an indexed constant load **(unsure)**; small cost, but in every graphics shader.
- `mask_dword` in split mode adds an exchange (two barriers) per mask read as a number.

## Risks, bugs and oddities
- Barycentrics assume triangles (`lower.rs:5392-5393`); lines or points that do manual interpolation could be wrong (low).
- Uninitialised SGPRs and VGPRs read as zero (`lower.rs:5137-5157`): matches the validator, may hide a decoding bug (low).
- `memory()` clamps the page into the directory for every lane, including lanes that do not run (`lower.rs:5665-5670`): safe.
- The CAS loop compares raw bits (`lower.rs:5894`): with `-0.0` vs `+0.0` or NaNs it can loop until another thread writes (low, capped).
- `MergedWaveInfo` sets only the wave index (`lower.rs:5199-5200`); lane-count bits are assumed unread (low).

## How it could be improved
1. **Cache the directory lookup per 64 KB page within a shader invocation** (for example when consecutive loads use the same `hi` and nearby `lo`), avoiding repeated directory loads in BVH walks. **[low-end]** impact medium, effort medium.
2. **Tell the compiler when the memory handle is wave-uniform** (for scalar `s_load` by address, `memory_smem` always has uniform addresses) so it is not treated as non-uniform. **[low-end]** impact medium, effort small-medium (needs checking what `heap_handle(..., true, ...)` marks).
3. **Use native `InterlockedMin/Max` on the integer bit pattern** for non-negative floats where the shader's data is known non-negative (common for depth/distance), avoiding CAS loops. **[low-end]** impact low-medium, effort medium.
4. **Fold `USER_ZERO` into a single dynamic offset** rather than adding it to each row, or drop it if no longer needed on current NVIDIA drivers. **[low-end]** impact low, effort small.

## Related
- [[larp-shader - lower 04 (setup, sections and the run loop)]]
- [[larp-shader - lower 07 (cross-lane, guards and LDS)]] (`exchange_halves`, `begin_guarded`)
- [[larp-shader - lower 09 (descriptors, constant buffers and binding promotion)]] (`smem`, `handle`)
- [[larp-shader - lower 11 (interpolation, images and buffers)]]
- [[larp-shader - shader module builder (shader.rs)]], [[larp-gpu - memory directory]] (host side, name **(unsure)**)
