---
crate: larp-gpu
files:
  - crates/larp-gpu/d3d12ma/seh_guard.c (59 lines)
  - crates/larp-gpu/d3d12ma/LICENSE.txt (19 lines)
  - crates/larp-gpu/d3d12ma/NOTICES.txt (52 lines)
lines: 130
tags: [audit, audit/larp-gpu, topic/video-memory, topic/third-party, topic/stability]
aliases: [D3D12MA, D3D12 Memory Allocator, D3D12MemAlloc.h, AMD GPUOpen allocator, seh_guard, amdxc64 crash guard, compiler guard, pipeline creation crash, larp_guard_compute, larp_guard_graphics, larp_guard_stream]
---
# D3D12 Memory Allocator and the AMD shader-compiler crash guard (d3d12ma folder)

**In one paragraph:** The `crates/larp-gpu/d3d12ma/` folder holds C/C++ code compiled into VODKA by `crates/larp-gpu/build.rs`. `D3D12MemAlloc.h` / `.cpp` are AMD's open-source **D3D12 Memory Allocator** (D3D12MA), version **3.3.0 (2026-11-09)** per `D3D12MemAlloc.h:27`, MIT licensed. VODKA uses it, through its own `shim.cpp`, to place the game's **streamed textures** into large shared heaps instead of one kernel allocation per texture ([[larp-gpu - texheap]]). `seh_guard.c` is a tiny, separate C file that wraps D3D12 pipeline creation in a Windows structured exception handler so that a known crash inside **AMD's** shader compiler (`amdxc64.dll`, a near-null read) becomes an error code instead of killing the game. On the owner's NVIDIA card the guard never triggers.

## At a glance
| | |
|---|---|
| Job | D3D12MA: texture heap sub-allocation. seh_guard: catch one AMD compiler fault during pipeline creation |
| Runs on | D3D12MA: whatever thread places a streamed texture (render/streaming threads). seh_guard: pipeline-compile threads |
| Hot path? | D3D12MA yes (tens of thousands of textures streamed; `texheap.rs:4-9` cites 171,774 in 150 s). seh_guard: one SEH frame per pipeline creation, zero cost unless a fault happens |
| Depends on | Windows SDK `d3d12.h`; `cc` crate in `build.rs` |
| Used by | [[larp-gpu - texheap]] (`larp_d3d12ma_*` in `shim.cpp`), [[larp-gpu - mips]] (sparse stats, compaction), `crate::pipeline::compiler_guard` (`larp_guard_*`, `larp_compiler_filter`) |

## How it works

### D3D12 Memory Allocator (not read line by line, by instruction)
- **What it is:** a widely used AMD GPUOpen library that creates big `ID3D12Heap` blocks and places resources inside them, tracking free space with its own algorithms, with budget queries (DXGI) and statistics.
- **Build:** `build.rs:9-27` compiles `D3D12MemAlloc.cpp` and `shim.cpp` as C++17 with `/EHsc` on MSVC (so a guard's destructor runs when the shim catches an exception; LarpCity PR #5691) and `_DISABLE_CONSTEXPR_MUTEX_CONSTRUCTOR` (avoids an MSVC 17.10 mutex ABI crash on older VC++ redistributables). MinGW links `uuid`.
- **How VODKA uses it** (from `texheap.rs:1-100`, owned by another note): `larp_d3d12ma_create` makes the allocator with a block size (64 MiB, `BLOCK`, smaller blocks when `cardmem::tight_budget()` is true, as on the owner's card **(unsure of the exact small size; see [[larp-gpu - texheap]])**) and flags `INFO_CACHE` (`LARP_TEXTURE_ALLOC_INFO_CACHE`) and `NARROW_SEARCH` (`LARP_TEXHEAP_FAST_SEARCH`); `larp_d3d12ma_texture` places a texture (a new block only if `cardmem::may_grow` allows, see [[larp-gpu - card memory budget (cardmem, hostmem, placeline)]]); small textures go on 4 KiB alignment in their own pools (`on_4k`); `larp_d3d12ma_bytes`/`blocks` feed the memory account; `where`/`sparse`/`relocate` support heap compaction in [[larp-gpu - mips]]. The license and notices are in `LICENSE.txt` and `NOTICES.txt` beside it.

### `seh_guard.c` (read in full)
- `LarpCompilerFault` (`seh_guard.c:9-13`): instruction address, module base, read address, returned to Rust for the log.
- `larp_compiler_filter` (`seh_guard.c:18-31`): accepts only an **access violation**, continuable, a **read** (`ExceptionInformation[0] == 0`) of an address below 0x10000 (near-null), whose faulting instruction lies inside the image of `amdxc64.dll` (checked with `VirtualQuery`, `MEM_IMAGE`, allocation base equal to the module). Anything else continues the search (Windows handles it as normal). Exposed for Rust tests with synthetic records.
- `filter` (`seh_guard.c:35-39`): looks up `amdxc64.dll` with `GetModuleHandleW` only when a fault happens (does not load it or change its reference count). On NVIDIA it is not loaded, so the handle is null and the fault is not caught.
- `GUARDED_CREATE` (`seh_guard.c:43-52`) defines three functions wrapping only the COM call in `__try/__except`: `larp_guard_compute` (CreateComputePipelineState), `larp_guard_graphics` (CreateGraphicsPipelineState), `larp_guard_stream` (ID3D12Device2::CreatePipelineState). On a caught fault: `*out = NULL`, return `E_FAIL`. Kept in C because an exception must never unwind through a Rust frame (`seh_guard.c:1-3`).
- Built only for MSVC x86_64 targets (`build.rs:29-33`). Origin: iceboerg00/larp-amd fdfe2bd via VGLALALA/vodka-rdna bbd26617 (GPL-3.0).

## File by file
- **`d3d12ma/seh_guard.c`** (59 lines): the AMD compiler fault filter and three guarded pipeline-creation wrappers. No tests in the file (Rust tests exercise `larp_compiler_filter`, per its comment).
- **`d3d12ma/LICENSE.txt` and `d3d12ma/NOTICES.txt`**: both are the **MIT License** (AMD copyright 2019-2026 in `LICENSE.txt:1`; `NOTICES.txt` adds the MIT notices for AMD's code, Microsoft's DirectX-Graphics-Samples and AMD's Vulkan Memory Allocator), so D3D12MA may be shipped and changed freely as long as these notices stay with it.
- **`d3d12ma/D3D12MemAlloc.h`** (upstream, described not audited): AMD D3D12MA 3.3.0 header. Its `.cpp` and VODKA's `shim.cpp` are outside this note's list.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `LarpCompilerFault` | `seh_guard.c:9` | Fault details for the log |
| `larp_compiler_filter` | `seh_guard.c:18` | Decides whether a fault is the known AMD one |
| `filter` | `seh_guard.c:35` | Resolves amdxc64.dll at fault time |
| `larp_guard_compute/graphics/stream` | `seh_guard.c:54-59` | Guarded pipeline creation |

## Settings and environment variables
None in `seh_guard.c`. D3D12MA-related switches live in `texheap.rs`: `LARP_TEXTURE_ALLOC_INFO_CACHE` (on), `LARP_TEXHEAP_FAST_SEARCH` (on); see [[larp-gpu - texheap]].

## Log messages
None in these files. The Rust caller logs the fault location as `amdxc64.dll+0x...` (`pipeline/compiler_guard.rs:178`).

## Performance
- seh_guard: x64 SEH is table-based, so the `__try` costs nothing when no exception occurs.
- D3D12MA: microseconds per placed texture versus about 0.31 ms per committed texture on the render thread (`texheap.rs:4-9`). Main VRAM consumer on the owner's card (the `streamed textures` pool).

## Risks, bugs and oddities
1. A caught fault "may leave a partially initialized output" (`seh_guard.c:41-42`); the wrapper nulls `*out`, so the caller sees a clean failure. Low.
2. The guard matches only near-null reads in `amdxc64.dll`; any other driver crash still terminates. By design. Low.
3. Mixed licences: D3D12MA MIT, the guard GPL-3.0 adapted code. Note for redistribution. Low.

## How it could be improved
1. **Keep D3D12MA up to date** and check its defragmentation API against VODKA's own compaction in [[larp-gpu - mips]]; less fragmentation means more streamed textures fit in 8 GB. **[low-end] [pop-in]** Impact medium, effort medium.
2. **Report D3D12MA's per-pool fragmentation** in the card memory summary to tune block sizes on 8 GB cards. **[low-end] [maintainability]** Impact low, effort small.

## Related
- [[larp-gpu - texheap]]
- [[larp-gpu - mips]]
- [[larp-gpu - card memory budget (cardmem, hostmem, placeline)]]
- [[larp-gpu - pipeline]]
- [[00 Start here]]
