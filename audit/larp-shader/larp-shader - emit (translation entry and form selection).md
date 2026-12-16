---
crate: larp-shader
files:
  - crates/larp-shader/src/emit/mod.rs (2377 lines)
lines: 2377
tags: [audit, audit/larp-shader, topic/shader-translation, topic/dxil, topic/wave64, topic/shader-cache]
aliases: [shader translation entry, translate, emit, HostShader, choose_form, wave64 on wave32, lane pairs selection, widen, kills go on, live quads, LARP_SHADER_OPT, LARP_AMD_FAST_FP, LARP_SHADER_LOOP_LIMIT, LARP_LOOP_REPORT, LARP_NO_LIVE_QUADS, LARP_KILLS_GO_ON, LARP_MESH_EDGE_FLAGS, shader pass mask, fast math]
---
# Shader translation: entry point and choosing a working form

**In one paragraph:** every console shader the game creates (vertex, pixel, compute or mesh program in AMD's GFX10 machine code) has to be turned into **DXIL**, the PC shader format that Direct3D 12 accepts. `emit/mod.rs` is the front door of that step. It decides *which shape* of the translated program to produce. The hard part is that the console runs many compute programs on **64-lane waves** (a "wave" is a group of threads the GPU runs in lock step), while an NVIDIA card like the RTX 2070 only runs **32-lane waves**. A wave64 program whose threads talk to each other (ballots, reductions, "read the first lane") cannot simply be split in two, so this file tries a ladder of alternative forms (lane pairs, wave-wide branches, the program with its early-outs removed, each half on its own...) until one translates. It also owns the description of what the host must bind for each translated shader (`HostShader`), the optimisation-pass mask, and the pixel-kill workarounds for AMD.

## At a glance
| | |
|---|---|
| Job | Parse a console shader container, run the earlier stages (IR, structurisation, resource tracking, I/O), pick a translation form, return DXIL plus binding info (`HostShader`) |
| Runs on | Shader translation worker threads in `larp-gpu` (unsure of exact pool), once per unique shader, at pipeline creation or during cache preparation |
| Hot path? | Not per frame. But it is the CPU cost behind shader-compile stutter when a shader is not yet in the cache. For wave64 compute on a 32-lane host it may run the whole lowering many times |
| Depends on | [[larp-shader - emit bitcode (DXIL module writer)]], [[larp-shader - emit bitcode loops and lane pairs]], [[larp-shader - emit by_hash (per-shader fixes)]], [[larp-shader - emit wave analyses (alike and made)]], [[larp-shader - emit binding planner (abi)]], [[larp-shader - emit container and validator]], [[larp-shader - lower]], [[larp-shader - structure]], [[larp-shader - resource]], [[larp-shader - io]], [[larp-shader - sites]], [[larp-shader - postfx]] |
| Used by | [[larp-gpu - shader cache]], [[larp-gpu - pipeline]] (pipeline creation and cache keys) |

## How it works

### 1. The binding contract (module notes)
`crates/larp-shader/src/emit/mod.rs:1-97` is the written contract between the translator and the D3D12 side:
- **User data** (the console's per-draw constants and table pointers) lives at register `b0, space 0` as root constants (`mod.rs:9-17`). A table's dword holds a byte offset into a raw buffer `t<SLOT_TABLES>` times 8; a sampler table holds descriptor index times 16.
- **Descriptors** are read with Shader Model 6.6 "direct heap indexing" (`ResourceDescriptorHeap[]`), so the root signature needs `CBV_SRV_UAV_HEAP_DIRECTLY_INDEXED` and `SAMPLER_HEAP_DIRECTLY_INDEXED` (`mod.rs:18-37`). A computed view index is clamped to the null slot at `view_title_limit` (`mod.rs:35-37`), a safety net against reading another title's descriptor.
- **Immediate samplers** become static samplers `s<n>` (`mod.rs:38-43`).
- **Vertex fetch**: console vertex programs read vertices themselves with typed loads; the translator converts raw bytes itself, so the host only binds a root SRV (`mod.rs:48-57`).
- **Mesh shaders** are `ms_6_6`, dispatched `DispatchMesh(x,1,1)` (`mod.rs:82-91`). **Rectangle lists** (topology 19) get a geometry shader inserted (`mod.rs:92-97`).

### 2. Entry: `translate`
`translate` (`mod.rs:617-628`) calls `translate_for_host`; on an **AMD** host with 64-lane waves, if the program was `Unsupported`, it tries again forcing the 32-lane forms (`mod.rs:622-626`). On the owner's RTX 2070 this retry never runs (it is NVIDIA).

`translate_for_host` (`mod.rs:632-650`):
1. Parses the DXBC container (`Container::parse`, `mod.rs:634`) and picks the vertex/pixel/compute/mesh program out of the `DXIL` part (`translated_program`, `mod.rs:752-768`).
2. Applies PostFX strips (`postfx::apply`, `mod.rs:639`) – effects the user turned off are removed from the console code first.
3. Builds the IR (`crate::spill::build`, `mod.rs:640`).
4. If [[larp-shader - sites]] has a host ray-query replacement for a hand-written BVH walk, tries that first; on failure logs a note "translated with its walks: …" and falls back (`mod.rs:643-648`).

### 3. Pixel kills: live quads vs. kills that go on (mostly AMD)
`translate_built` (`mod.rs:786-815`). In a pixel shader, a "kill" (discard) on the console keeps the killed pixel running as a *helper* so its 2x2 quad neighbours still get correct texture mip levels. Three forms:
- **Live quads** (the default on NVIDIA): killed lanes go on with their quad. If that fails to translate, falls back to killed lanes leaving at the kill and remembers why in `FELL_BACK` (`mod.rs:808-814`, `mod.rs:1015-1025`).
- **No live quads** (`LARP_NO_LIVE_QUADS`, default on for AMD, `mod.rs:820-826`) because AMD's driver lost the device on the first form (larp #353, #430).
- **Kills go on** (`LARP_KILLS_GO_ON`, `mod.rs:828-1013`): on AMD only, every lane continues to the export so quad partners stay alive (fixes stair-stepped outlines above tree canopies, larp #3027). Values: unset (AMD but not RX 6000 default), `0/off/none/false/no`, `1/on/all/true/yes`, `rdna-exclusions` (skip five hashes in `RDNA_DISCARD_PROGRAMS`, `mod.rs:862-868`), or a comma list of 16-hex hashes (`read_kills_go_on`, `mod.rs:872-913`). A bad entry makes the whole value act as unset and is reported via `kills_go_on_unread` (`mod.rs:985-987`). The chosen value is part of the shader cache key (`kills_go_on_key`, `mod.rs:993-1007`).
- `rdna2_device` (`mod.rs:979-981`) detects RX 6000 cards by PCI id.

On the RTX 2070 none of the AMD switches change anything; `kills_go_on_elsewhere` (`mod.rs:1011-1013`) exists so the log can say so.

### 4. `emit` and `emit_forms`
`translate_structured` (`mod.rs:1071-1079`) runs structurisation, resource tracking and I/O raising, then `emit` (`mod.rs:1082-1115`):
- Optional counting for `LARP_INTERP_HIGH_HALF` / `LARP_F16_NATIVE` diagnostics (`mod.rs:1092-1096`, `mod.rs:1109-1113`).
- Sets per-program flags from [[larp-shader - emit by_hash (per-shader fixes)]]: `stripped_gone` and `loops_open` (`mod.rs:1097-1100`).
- If a descriptor was "only measured" (`lower::ONLY_DATA`), retries once with `with_measured_descriptors` (`mod.rs:1103-1105`).

`emit_forms` (`mod.rs:1118-1146`) clears thread-local leftovers, "enters" the program's by-hash rules, hash and lowering details (RAII guards, `mod.rs:1130-1134`), calls `choose_form`, and then the **lane-pair safety check**: if the winning form has a group barrier inside a loop each lane leaves on its own (`loop_barriers`) or several returning LDS counter atomics (`split_lds_atomics`), it builds the lane-pair form and `paired_or_refused_for` decides (`mod.rs:1189-1212`): on a 32-lane host a hazardous split form is **refused** rather than run, because two 32-lane halves racing there gave wrong results or hangs (LarpCity #6131, #6509). The refusal text is interned once per program with `kept_text` (`mod.rs:1216-1228`).

### 5. `choose_form`: the ladder for wave64 compute on a 32-lane host
`choose_form` (`mod.rs:1248-1540`) is the core. Plain words: "try the cheapest exact way first, get more creative, accept an approximation last".
1. **`Rule::LocalWaves`** programs (by hash): each 32-lane half acts as its own wave if `lower::wave_local` proves the wave-wide code is only the allocation idiom (`mod.rs:1259-1269`).
2. The **original** form (`mod.rs:1270`). If it needs 64 lanes or stops where "not every lane runs", the program is *stuck* (`mod.rs:1277-1281`).
3. If stuck and host is wave32 (`mod.rs:1286`):
   - **`Rule::LanePairs`**: each host thread runs console lanes n and n+32 (`lane_pairs`, `mod.rs:1789-1800`). A data-only refusal is remembered (`mod.rs:1290-1296`).
   - **`Rule::WaveWide`**: per-lane branches around cross-lane code taken by the whole wave (`widen`, `mod.rs:1321-1326`).
   - **`Rule::WaveWideMade`**: same plus first-lane reads of scalar-made values need no exchange (`mod.rs:1332-1337`).
   - The program **without early-outs** and **without skips** (`mod.rs:1338-1346`).
   - Then, exact first then approximate (`mod.rs:1349-1400`): deep skip removal, `Rule::ConsoleBranches`, local waves where they are exact (the idiom), then where they are not.
   - Last approximate: `with_local_waves_any` (every mask per host wave; "a tile-wide result becomes two half-tile ones", `mod.rs:1401-1415`).
   - Last of all: `widen` on the best base, with group barriers inside branches (`mod.rs:1416-1438`). The comment records that this lost the card in four runs for `ptfx_CS_lightAtlas_Sprite`; those programs now get an earlier form.
   - If everything still needs 64 lanes, retry the whole choice once without the "stall guard" (`mod.rs:1439-1455`). A program left at 64 lanes is refused by an NVIDIA driver (E_INVALIDARG), so it would never run.
4. **Lane-mask joins** (`lower::LANE_MASK`): `widen_seeded` reuses the first attempt's analysis (`mod.rs:1461-1490`), else `with_split_joins` (each lane's own descriptor).
5. **Threading**: if still `Unsupported`, duplicate blocks along constant edges (`threading::constant_edges`, `ir::thread_edges`) and retry (`mod.rs:1497-1539`).
6. `settled` (`mod.rs:1241-1246`) makes the lane-pair "only data" refusal win so `emit`'s measured-descriptor retry sees it.

`widen` / `widen_loop` (`mod.rs:1654-1757`): iteratively widen the branches the lowering says it needs (`lower::take_needs`), re-structure, re-lower, until it translates or nothing more can be widened. Refuses a group barrier inside a widened region when the group has several console waves (`BARRIER_IN_WIDE`, `mod.rs:1552-1578`, `mod.rs:1701-1703`), and refuses `with_made` forms whose scalars "escape" (`mod.rs:1726-1734`).

### 6. `emit_program`: one lowering attempt
`emit_program` (`mod.rs:1803-1938`):
- Reads signatures `ISG1`/`OSG1`/`PSG1` (`signature`, `mod.rs:1992-2081`) and maps system values to DXIL kinds; refuses min-precision, other-stream, 64-bit or unknown elements (`mod.rs:2007-2064`).
- Picks interpolation modes from the console's `PSV0` (`psv_interps`, `mod.rs:1942-1989`) or DXC defaults (`mod.rs:1835-1845`); front face is forced constant because AMD's compiler crashed without a mode (`mod.rs:1837-1839`). Conservative depth forces centroid position (`mod.rs:1849-1855`).
- Mesh: drops primitive-id/cull rows (`mod.rs:1859-1863`) and computes the group-id stride (`mod.rs:1869-1880`).
- Calls `lower::lower` (wrapped with the `IDLE_LDS_READS` rule, `mod.rs:1892`) and packs the result into `HostShader`, marking comparison samplers with filter bit 0x80 (`mod.rs:1899-1910`).

### 7. Other entry points
- `link_pixel` / `link_mesh` (`mod.rs:654-688`): re-link a pixel or mesh stage when an oversized mesh stage was cached in a reduced (depth-only) form.
- `translate_quad_masked` / `quad_mask_ps` (`mod.rs:694-748`): pixel variant that kills pixels whose bit in the `USER_QUAD_MASK` dword is clear (used for a "quad mask" pipeline variant; unsure which feature drives it, likely VRS/checkerboard).
- `live_quad_kills`, `lane_reads` (`mod.rs:1037-1068`): statistics for tools/logs.
- `differs_by_diagnostics` (`mod.rs:775-777`): tells the cache when a diagnostics build would translate differently.
- `container_digest` (`mod.rs:412-414`): the D3D12 container hash for externally made (replacement) shaders.

### 8. Optimisation pass mask (`LARP_SHADER_OPT`)
`shader_opt` (`mod.rs:264-280`) returns the bitmask of optional IR passes (documented `mod.rs:236-261`): 1 dead code, 2 constants, 4 CSE, 8 branch facts, 16 block-local load reuse, 32 first-lane read shortcut, 64 read-only buffer reuse, 128 address bounds, 256 host float multiply for legacy multiply, 512 fast-math flags, 1024 native float class, 2048 select elimination, 4096 wide raw loads, 8192 dominated load reuse, 16384 class-cone multiply. Default on NVIDIA: **everything** (`shader_passes`, `mod.rs:309-323`). On AMD (except RX 9070/9060, `rx_9000_device`, `mod.rs:225-227`) the fast-math bits are removed because fast math spread NaN/Inf through indirect lighting on Radeon; `LARP_AMD_FAST_FP=1/0` overrides. The mask is part of the shader cache key.

### 9. Loop limit and loop report
Every translated loop exits after `loop_limit()` iterations per lane (default 2^20, `mod.rs:164-185`) so a broken loop cannot hang the GPU forever. With the `diagnostics` build feature, `LARP_SHADER_LOOP_LIMIT` overrides (`parse_loop_limit`, `mod.rs:396-407`) and `LARP_LOOP_REPORT` makes a lane hitting the limit write the program hash and loop offset to a report buffer (`mod.rs:199-204`).

## File by file
**`mod.rs`** – module notes on the binding scheme; module declarations and re-exports of the whole `emit` tree (`mod.rs:99-162`); settings (`loop_limit`, `loop_report`, `shader_opt`, AMD switches); `HostShader`/`UserData` types and root-signature arithmetic; `translate` and its variants; pixel-kill policy; the form-selection ladder (`choose_form`, `widen*`, `lane_pairs`); `emit_program`; signature and PSV0 parsing. Tests at the end: `fast_legacy_mul_is_on_by_default_and_can_be_disabled`, `fast_fp_is_on_by_default...`, `amd_lighting_masks_only_fast_math...`, `rx_9000_passes_preserve...` (`mod.rs:325-392`); `kills_go_on_tests` (`mod.rs:2083-2238`: parsing, keys, RDNA2 defaults, AMD-only, unread entries, device ids); `paired_retry_tests` (`mod.rs:2240-2377`: that the lane-pair "only data" refusal is kept for the measured retry and that a wave64 host keeps its fallback).

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `HostShader` | `mod.rs:418-509` | Translated DXIL plus everything the host must bind: user data, samplers, root CBV/SRV/UAV, promoted bindings, half views, slot views, LDS meeting counts |
| `UserData` | `mod.rs:604-613` | One root-constant dword and the title root parameter that fills it |
| `stage_root_cap` | `mod.rs:520-526` | Root-signature DWORD cap per stage when promotions are on: CS 64, PS 36, others 28 |
| `root_dwords_of` / `HostShader::root_dwords` | `mod.rs:530-563` | DWORDs a stage's root parameters take |
| `bundle_len`, `promoted_tables_of` | `mod.rs:591-600` | Bundle (several SRVs in one table) bookkeeping |
| `translate` | `mod.rs:617-628` | Public entry |
| `translate_built` | `mod.rs:786-815` | Pixel kill form choice |
| `emit` / `emit_forms` | `mod.rs:1082-1146` | Rule scoping, retries, lane-pair hazard check |
| `choose_form` | `mod.rs:1248-1540` | The wave64-on-wave32 ladder |
| `widen`, `widen_seeded`, `widen_loop` | `mod.rs:1616-1757` | Make per-lane branches wave-wide step by step |
| `lane_pairs` | `mod.rs:1789-1800` | Lane-pair form (see [[larp-shader - emit bitcode loops and lane pairs]]) |
| `emit_program` | `mod.rs:1803-1938` | One lowering attempt |
| `signature`, `psv_interps` | `mod.rs:1942-2081` | Parse console signatures and interpolation |
| `shader_opt`, `shader_passes` | `mod.rs:264-323` | Optimisation pass mask |
| `KillsGoOn` | `mod.rs:843-940` | `LARP_KILLS_GO_ON` policy |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `LARP_SHADER_OPT` | all passes (AMD: minus fast-math bits) | Bitmask of IR optimisation passes; `0` disables all | `mod.rs:269` |
| `LARP_AMD_FAST_FP` | unset | `1/on/true` keeps fast math on AMD, `0/off/false` removes it on RX 9000 too | `mod.rs:270`, `mod.rs:299-305` |
| `LARP_SHADER_LOOP_LIMIT` | 2^20 (1,048,576) | Per-lane loop iteration cap; only with `diagnostics` feature | `mod.rs:180` |
| `LARP_LOOP_REPORT` | off | Report programs whose loops hit the cap; `diagnostics` only | `mod.rs:202` |
| `LARP_NO_LIVE_QUADS` | on for AMD, off otherwise | Killed pixels leave at the kill | `mod.rs:821` |
| `LARP_KILLS_GO_ON` | AMD non-RX6000: all; others: none | Lanes go on past kills (AMD only) | `mod.rs:944` |
| `LARP_MESH_EDGE_FLAGS` | off | `1`: read 9-bit corner index + edge flag in mesh primitive export instead of 10-bit index | `mod.rs:1766` |
| `LARP_INTERP_HIGH_HALF`, `LARP_F16_NATIVE` | off | Diagnostics counters (read in `interphigh`/`f16native`) | referenced `mod.rs:1091-1113` |
| `DEFAULT_LOOP_LIMIT` | 1<<20 | Constant | `mod.rs:165` |
| `ROOT_SIGNATURE_DWORDS` | 64 | D3D12 limit | `mod.rs:516` |
| `FAST_MUL_LEGACY`/`FAST_FP`/`CLASS_CONE_MUL` | 256/512/16384 | Pass bits | `mod.rs:207-219` |
| RX 9000 ids | 0x7550, 0x7590 | Keep full pass mask on those AMD cards | `mod.rs:225-227` |

## Log messages
This file writes nothing to `launcher.log` itself; it returns error texts that callers log (unsure exactly where in `larp-gpu`). Searchable ones:
- `program <hash>: a group barrier in a loop each lane leaves on its own, in a group of one console wave run as two 32-lane host waves; lane pairs refused: <why>` and the same with `multiple returning LDS counter atomics` (`mod.rs:1141-1145`, `mod.rs:1207-1210`) – a compute shader was refused because the only translation would race; the effect it drives will be missing.
- `a group barrier in a wave-wide branch in a thread group of several console waves` (`mod.rs:1552-1555`), `wave-wide branches in a thread group of several console waves` (`mod.rs:1604-1607`), `a scalar written where some lanes run, read where the others run` (`mod.rs:1729-1732`) – intermediate refusals; another form is tried.
- `a minimum-precision signature element`, `a signature element of another stream`, `a system value in the signature`, `a signature element of unknown type`, `a 64-bit signature element` (`mod.rs:2007-2063`).
- `a container without a vertex, pixel, compute or mesh program`, `no DXIL part` (`mod.rs:754-767`).
- `translated with its walks: …` (via `sites::note`, `mod.rs:646`) – the ray-query replacement failed, the original BVH walk is used.

## Performance
- **CPU, one-time per shader:** `choose_form` can run `emit_program` (a full lowering plus bitcode write) many times: original, lane pairs, two stripped forms, deep form, console branches, local waves (exact and approximate per form), `with_local_waves_any` per form, `widen` iterations (each iteration a full re-structure, re-track and re-lower), plus a whole second pass without the stall guard (`mod.rs:1446-1450`) and threading retries. On the owner's NVIDIA card (32-lane waves) every console wave64 compute shader with cross-lane code goes down this ladder. This is pure CPU and can add noticeable time per new shader; on 6 cores it competes with the game. The shader cache hides it after the first run.
- **GPU, every frame:** the chosen form decides GPU cost. Forms that make the two host waves "meet" insert group barriers and LDS round trips (one exchange = barrier + LDS write + barrier + read). The by-hash comments record e.g. tiled sun shadows at 144 group barriers a pass in the stripped form versus 1 with lane pairs ([[larp-shader - emit by_hash (per-shader fixes)]]). Lane pairs halve the thread count but double per-thread work and registers (lower occupancy).
- `kept_text` leaks one string per refused program (bounded, small) (`mod.rs:1216-1228`).
- All settings are `OnceLock` (read once), so no per-shader env lookups.

## Risks, bugs and oddities
- **Combinatorial retries** (`mod.rs:1248-1540`): no budget/time limit; a pathological shader could take a long time to translate. Medium confidence that this is noticeable on first run.
- **Recursive `choose_form`** inside `ir::without_stall_guard` (`mod.rs:1446-1450`) doubles the ladder for programs left at 64 lanes. High confidence it happens; impact only on first translation.
- `quad_mask_ps` builds `HostShader` by hand (`mod.rs:724-747`); every new `HostShader` field must be added in three places (also `emit_program` and the tests). Maintainability, high confidence.
- `KillsGoOn` with an unreadable entry silently falls back to host default (`mod.rs:904-906`); it is reported only if the caller logs `kills_go_on_unread`. Low risk.
- `psv_interps` returns an empty map (not `None`) if there are no elements past the string tables (`mod.rs:1964-1966`), so DXC defaults apply. Fine, but surprising.
- `corner_index_mask` defaults to 10-bit indices (`mod.rs:1764-1771`): primitives with an edge flag set name a vertex past the declared count and get culled. If the title ever sets edge flags this would show as missing triangles. Low confidence it matters (comment implies the title's exports are fine).

## How it could be improved
1. **Remember the winning form per shader hash** (store "form id" in the shader cache next to the DXIL, or a small side table) so later re-translations (driver update, setting change that invalidates DXIL) skip the failed attempts. **[stutter] [low-end]** Impact medium (first-run and cache-invalidation stutter), effort medium.
2. **Time/attempt budget with logging** in `choose_form`: count attempts and log programs that needed more than N lowerings, so the owner can see which shaders are expensive to translate and pre-warm them. **[stutter] [maintainability]** Impact low-medium, effort small.
3. **Prefer GPU-cheap forms when several are exact**: today the order is fixed. Recording `lds_meetings` (already in `HostShader`) per program and adding a `Rule::LanePairs` entry for the worst offenders measured on a 32-lane card would cut barriers per frame. **[low-end]** Impact medium on GPU-limited 2070 (compute-heavy passes like lighting/shadows), effort medium (needs per-program GPU timing).
4. **Parallelise independent attempts**: the stripped forms (`forms[0]`, `forms[1]`, `deep`) are independent; building them on separate worker threads would shorten wall time on a 12-thread CPU when the cache is cold. **[stutter]** Impact low-medium, effort medium (thread-local rule scopes must be re-entered per thread).
5. **One constructor for `HostShader`** (e.g. `HostShader::empty(stage, dxil)`) to stop copy-paste of 22 fields. **[maintainability]** Impact low, effort small.

## Related
- [[larp-shader - emit bitcode (DXIL module writer)]]
- [[larp-shader - emit bitcode loops and lane pairs]]
- [[larp-shader - emit by_hash (per-shader fixes)]]
- [[larp-shader - emit by_hash code replacements (code.rs)]]
- [[larp-shader - emit wave analyses (alike and made)]]
- [[larp-shader - emit binding planner (abi)]]
- [[larp-shader - emit container and validator]]
- [[larp-shader - lower]]
- [[larp-gpu - shader cache]]
