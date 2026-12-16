---
crate: larp-shader
files:
  - crates/larp-shader/src/emit/bitcode/opt.rs lines 5983-6988 (1006 lines)
lines: 1006
tags: [audit, audit/larp-shader, topic/shader-optimizer, topic/memory-loads, topic/descriptors]
aliases: [class, stores_to_buffers, fixed_funcs, call_args, singleton_binding, host_table_slot, raw_srv_load, is_host_table_read, memory_regions, raw_srv_key, op_of, host_table_dword, is_heap_view_offset, is_promoted_root_srv_load, is_table_entry, userdata_row, fixed_table_offset, undef_value, fixed_read, uniform_value, uniform_inst, key_of, descriptor_op, place_descriptors, split_byte_address, raw_read_args, raw_read, coalesce_raw_reads, widen_raw_reads, heap_index_kinds, descriptor hoisting, host tables, SLOT_TABLES, SLOT_SHIFTS, SLOT_STRIDES, SLOT_MEMORY, raw buffer load merge, vector load, load coalescing, DescMode, value numbering key]
---
# Shader optimizer: memory reads, descriptor placement and raw-load coalescing

**In one paragraph:** A translated console shader reads memory in two very different ways. Some reads come from tables the Overproof host itself fills (where each of the title's resources lives, how far to shift an address, how wide a record is). The shader never writes those tables, so a read from them gives the same answer every time, which means it can be shared, moved out of loops or out of branches like plain arithmetic. Other reads come from the title's own buffers, which a shader may write, so they must stay in order relative to stores. This part of the optimiser contains (a) the rules that classify every instruction as pure / reads memory / depends on lanes / writes, (b) the recognisers for the host's own tables, (c) `place_descriptors`, which computes each "which texture/buffer is this" descriptor once, as early as possible, instead of in every branch or every loop iteration, and (d) `coalesce_raw_reads`, which joins neighbouring 4-byte reads from the same buffer into one 8/12/16-byte vector read. Fewer, wider memory reads and fewer per-iteration descriptor lookups are among the few optimisations here that clearly reduce GPU time.

## At a glance
| | |
|---|---|
| Job | Classify instruction side effects; recognise host-owned tables; hoist draw-invariant descriptor computations; merge adjacent raw buffer loads; build value-numbering keys |
| Runs on | Shader-translation worker threads, at translate time (not per frame) |
| Hot path? | No CPU frame cost. The GPU runs the result every frame, and these passes change the number of memory instructions |
| Depends on | `dominator_tree`, `Tree::common`, `Tree::loop_preheaders` ([[larp-shader - bitcode opt (barriers, guarded selects and branch facts)]] / [[larp-shader - bitcode opt (overview and pass pipeline)]]); range helpers `unsigned_max`, `umin_limit`, `nonwrapping_max_sum`, `add_cannot_wrap`, `low_bits_zero` ([[larp-shader - bitcode opt (integer ranges and idiom folding)]]); slot constants in [[larp-shader - shader]] (`crates/larp-shader/src/emit/shader.rs`) |
| Used by | `merge` ([[larp-shader - bitcode opt (merge, CSE and control-flow cleanup)]]), `optimise_with_profile_and_branches` (`opt.rs:2207-2208`, `2263-2264`), register-pressure code (`opt.rs:1844`), integer range code (`opt.rs:4475`) |

## How it works

### Background: the host tables
The translator gives each shader a few read-only buffers bound in a special root space (`ROOT_CBV_SPACE`):
- `SLOT_TABLES` = 252 (per-draw descriptor tables), `SLOT_SHIFTS` = 253, `SLOT_MEMORY` = 254, `SLOT_STRIDES` = 255, with `SLOT_STRIDES_COUNT` = 2^21 dwords (`crates/larp-shader/src/emit/shader.rs:54-116`, `239`).
- "Promoted" root SRVs live at slots `PROMOTED_SRV_BASE` (128, `shader.rs:34`) up to `SLOT_RTAS`.
The shaders only read these, and no view of the title's own memory aliases them, so the optimiser treats reads from them like arithmetic ("pure").

### 1. Classifying instructions (`class`, `opt.rs:5983-6018`)
Plain words: before it can share or move anything, the optimiser must know whether an instruction has a side effect.
- Arithmetic, casts, compares, selects, extracts and address computations (GEP) are `Pure` (`opt.rs:5985-5990`).
- A `load` from a global with an initialiser (a constant table baked into the shader) is `Pure`; any other load is `Reads` (`opt.rs:5991-6004`).
- Stores and atomics are `Writes`; phis (join values) are `Lanes` so they are never merged as plain values (`opt.rs:6005-6006`).
- Calls: host-table reads are `Pure`; otherwise the per-function effect table, falling back to `effect()` (`opt.rs:6007-6016`). `effect()` (`opt.rs:869-886`) maps `readnone` to Pure, `cbufferLoadLegacy`/`getDimensions` to Pure, wave ops to Lanes, other readonly to Reads, everything else to Writes.

### 2. Does this shader write any buffer? (`stores_to_buffers`, `opt.rs:6020-6039`)
Looks for any `bufferStore*`, `rawBufferStore*` or `atomic*` call. Texture stores do not count (the comment says "texture stores change no buffer"). If the answer is no, then every buffer read in the shader is immutable and can be shared freely across blocks (`merge` uses this at `opt.rs:7001`).

### 3. Function index cache (`fixed_funcs`, `opt.rs:6041-6060`)
Builds a per-module table: which function indices are buffer loads, and the indices of `annotateHandle` and `createHandleFromBinding`. Saves string comparisons in the hot loop of `merge`.

### 4. Recognising handles and host tables
- `call_args(v, name)` (`opt.rs:6062-6068`): if `v` is a call to `name`, its arguments.
- `singleton_binding(handle)` (`opt.rs:6073-6094`): for `annotateHandle(createHandleFromBinding({lo, hi, space, class}, index, nonuniform=false))` with `lo == hi == index`, returns `(register, space, class)`. A single-register binding with a literal index "cannot alias a different binding".
- `host_table_slot(handle)` (`opt.rs:6096-6103`): the register number if it is one of the four host slots in `ROOT_CBV_SPACE`, class 0 (SRV).
- `raw_srv_load(i)` (`opt.rs:6107-6136`): matches `dx.op.rawBufferLoad.*` on an annotated handle whose resource-properties word is 11 (raw buffer SRV with no UAV/coherent/ROV flags). Returns function, args and the un-annotated source handle.
- `is_host_table_read(i)` (`opt.rs:6141-6173`): a raw SRV load whose source binding is exactly one of the four host slots. This is what makes such reads `Pure` in `class`.
- `is_promoted_root_srv_load(i)` (`opt.rs:6258-6288`): same shape, but slot in `[PROMOTED_SRV_BASE, SLOT_RTAS)`. Used by pressure code (`opt.rs:1844`, `1849`).
- `host_table_dword(v)` (`opt.rs:6216-6233`): `v` (optionally through a bitcast) is lane 0..3 of a raw load from a host table whose mask enables that lane and whose element-offset argument is undef. Returns the slot.
- `is_table_entry(v, depth)` (`opt.rs:6290-6313`): `v` is a dword read from `SLOT_TABLES`, or a non-negative 32-bit constant, or a select/phi of such values (up to `depth`).
- `is_heap_view_offset(condition, offset)` (`opt.rs:6238-6256`): recognises the `lower::in_heap` pattern: the tag test (`word < 0` or `(word >> 31) != 0`) paired with `offset = word << 4`, where `word` is a table entry. The comment explains the host only sets the tag for bytes inside its heap view, capped at `CONSTANTS_REACH`. Used by the integer-range code (`opt.rs:4475`) to bound the address.
- `userdata_row(v)` (`opt.rs:6315-6319`): `cbufferLoadLegacy.i32` at a literal row from binding `(register 0, USER_DATA_SPACE, class 2 = CBV)`, i.e. the console "user data" registers.
- `fixed_table_offset(at)` (`opt.rs:6325-6367`): proves a table address is a literal slot of a table whose start came from user data: forms `((userdata >> 5) << 2) + 4*k` and `((userdata + 32*k) >> 5) << 2`, optionally behind a `umin` that cannot clamp. The doc comment explains that the host fills these slots for the draw even when only one side of a branch uses them, so reading them speculatively (earlier than the branch) is safe.
- `undef_value(v)` (`opt.rs:6369-6371`).

### 5. Immutable reads and uniform values (feeds `merge`)
- `fixed_read(i, every, ff)` (`opt.rs:6377-6421`): the `FIXED` pass's test: is instruction `i` a buffer load the program cannot change? If the shader writes no buffer (`every`), every buffer load qualifies; otherwise only reads of the host's own four tables (re-implements `singleton_binding` with the cached function indices).
- `uniform_value` / `uniform_inst` (`opt.rs:6423-6474`): a forward "is this the same value no matter which path the lanes took" test used by `merge`. Constants (not undef) are uniform; arithmetic, compares, selects, casts, extracts of uniform operands are uniform; for calls, only an allow-list of classes is accepted (unary ops 6-7 and 12-29, i.e. excluding derivatives which read neighbour lanes, `binary`, `tertiary`, `unaryBits`, `isSpecialFloat`, `legacyF16ToF32`, `legacyF32ToF16`, `groupId`, handle creation, `cbufferLoadLegacy`, and fixed buffer reads where the raw load's undef element offset is allowed) (`opt.rs:6444-6469`). Phis, inputs and lane-dependent calls are not uniform.

### 6. Value-numbering keys (`key_of`, `opt.rs:6476-6518`)
Plain words: to spot "this instruction computes exactly what an earlier one did", each instruction is turned into a key. Two instructions with the same key are the same value.
- Integer `add mul and or xor` are commutative, so operands are sorted; floats too when `fast_fp` is on (`opt.rs:6481-6489`).
- Integer `IMax/IMin/UMax/UMin` (37-40) and `IMad/UMad` (48-49) commute their first two value operands; float `FMax/FMin` (35-36) and `FMad` (46) only with `fast_fp` (`opt.rs:6499-6511`).
- Casts include the target type; GEPs, loads, compares, selects, extracts are keyed structurally. Phis, stores, atomics have no key (`opt.rs:6516`).
The hashed, allocation-free version used in the hot path is `InstSet` / `inst_key_hash` at the top of the file ([[larp-shader - bitcode opt (overview and pass pipeline)]]); `key_of` is the reference that `place_descriptors` still uses.

### 7. Descriptor placement (`descriptor_op` + `place_descriptors`, `opt.rs:6520-6752`)
Plain words: GCN shaders compute "which texture/buffer" from user-data registers and the host tables; the translation repeats that computation wherever the original code did, often inside loops and in both arms of branches. This pass computes each such descriptor once, in the earliest block that dominates (comes before) every use, and outside any loop. On the GPU that removes repeated table loads and repeated `createHandleFromHeap` work per loop iteration.

Technical:
- `descriptor_op(i)` (`opt.rs:6523-6588`) decides whether `i` may take part, returning `(is_target, unused_operand)`:
  - helpers (may move only to feed a target): integer arithmetic, constant shifts, casts, compares, selects, extracts, user-data cbuffer rows, `createHandleFromBinding` with literal index and uniform flag, integer min/max.
  - targets (worth moving on their own): raw loads from host tables (only with a proven-safe address: for `SLOT_TABLES` a 1-4 lane mask and a `fixed_table_offset`; for the shift/stride tables, an address whose maximum keeps the read inside the `SLOT_STRIDES_COUNT` dwords, `opt.rs:6549-6561`), `createHandleFromHeap` with the uniform flag (`opt.rs:6574-6578`), and `annotateHandle` of a heap handle.
- `place_descriptors(mode)` (`opt.rs:6594-6752`):
  1. Walks blocks in dominator order. For each candidate whose operands are constants or already-numbered values, builds a canonical copy with operands replaced by their canonical instruction and keys it with `key_of` (`opt.rs:6612-6632`). Equal keys get one value number; `common` becomes the nearest common dominator of all occurrences (`opt.rs:6633-6647`).
  2. A target is scheduled to move if it appears in more than one block (only in `Full` mode) or anywhere inside a loop (`opt.rs:6651-6653`).
  3. In `CappedLoop4_2` mode (used by the "Balanced" profiles, see `opt.rs:1922`), at most 4 heap handles and 2 shift/stride table loads are moved, picking those with the most in-loop uses; `SLOT_TABLES` loads are never moved; an `annotateHandle` stays if its heap handle stays (`opt.rs:6657-6702`). This limits register pressure: every hoisted value occupies a register for the whole loop.
  4. Users are visited before operands, so every operand is moved to a block that dominates its user's new place, then lifted out of all loops by following preheaders (`opt.rs:6704-6721`).
  5. Moved instructions are emitted at the start of their destination block in value-number order; duplicates are replaced by the canonical one via `rewrite_values` (`opt.rs:6729-6751`).
- Modes (`DescMode`, `opt.rs:215-220`): `Full` (hoist across blocks and out of loops), `LoopOnly` (only out of loops), `CappedLoop4_2` (loops, capped), `None`. Which profile uses which is in `opt_config_of` (`opt.rs:1896-2080`). The default/`Standard` profile uses `Full`.
- Gate: runs once per `optimise` call when the `FIXED` pass bit is on (`opt.rs:2207-2208`).

### 8. Raw-load coalescing (`split_byte_address`, `raw_read_args`, `raw_read`, `coalesce_raw_reads`, `widen_raw_reads`, `opt.rs:6754-6954`)
Plain words: the console reads memory one 32-bit word at a time in many places (`buffer_load_dword`), even when it reads four words in a row. On the PC GPU one 128-bit load is far cheaper than four 32-bit loads (one memory request, one cache lookup, fewer instructions waiting). This pass finds runs of reads from the same buffer at addresses `base+0, base+4, base+8, ...` within a block, and turns the first into a wider read (mask 0b11, 0b111 or 0b1111), pointing the later uses at its extra lanes.

Technical:
- `split_byte_address(at, depth, terms, offset)` (`opt.rs:6757-6801`) splits an address into a sorted list of dynamic terms plus a constant byte offset. It only looks through: a `umin` that cannot clamp, a "nonwrapping max sum", an overflow-checked `select(sum < base, _, sum)` whose add cannot wrap, a plain add proven not to wrap, and an `or` with a constant whose bits are known zero in the base. This guarantees `base+4` really is the next dword and not a wrapped-around address.
- `raw_read_args(v)` (`opt.rs:6803-6834`): a byte-addressed `rawBufferLoad.i32/f32` (element offset undef, address not undef, alignment ≥ 4) with mask 1/3/7/15 → width 1-4.
- `raw_read(i)` (`opt.rs:6836-6860`): builds a `RawRead` (`opt.rs:638-646`) for loads narrower than 4 lanes; a read with no dynamic terms must have a dword-aligned constant offset.
- `coalesce_raw_reads` (`opt.rs:6865-6936`):
  - Marks loads "unmergeable" if anything other than an in-range `extract` uses them (the comment: status belongs to the whole vector access) (`opt.rs:6867-6884`).
  - Scans each block in order, keeping a pending run. A load joins the run if it has the same function, handle, alignment and terms, starts exactly 4×(current width) bytes after the first, and the total stays ≤ 4 lanes (`opt.rs:6892-6899`). Otherwise the run is flushed. Any `Writes` instruction (store, atomic, barrier) flushes the run, because "even an SRV may alias a writable view" (`opt.rs:6912-6917`). Runs never cross blocks (`opt.rs:6919`).
  - Then deletes the absorbed loads and rewrites their extracts to read the first load at shifted lanes (`opt.rs:6925-6935`).
- `widen_raw_reads` (`opt.rs:6938-6954`): for a run of ≥2 reads, records each later read's (first, lane offset) and sets the first load's mask to `(1 << width) - 1`.
- Gate: `LOADS` pass bit, once near the end of `optimise` (`opt.rs:2263-2264`). A more aggressive cross-block, cross-hole version (`coalesce_raw_loads` / `widen_regions`) is in [[larp-shader - bitcode opt (pressure relief, wide loads and stage inputs)]].

### 9. Heap index kinds (`heap_index_kinds`, `opt.rs:6956-6986`)
For every `createHandleFromHeap`, records whether its index value is used as a uniform index (1), a non-uniform index (2), or both. `merge` uses it to avoid merging a uniform-index computation with a non-uniform-index one. The doc comment says this keeps AMD's driver compiler (`amdxc64`) from crashing (LarpCity issue #1723). Not relevant to NVIDIA, harmless there.

### 10. Line 6988
The doc comment for `merge` ("One walk over the dominator tree") — `merge` itself is documented in [[larp-shader - bitcode opt (merge, CSE and control-flow cleanup)]].

## File by file
- `crates/larp-shader/src/emit/bitcode/opt.rs` lines 5983-6988: effect classification, host-table recognisers, the immutable-read and uniform-value tests used by `merge`, value-numbering keys, the descriptor placement pass, the in-block raw-load coalescer, and the heap-index-kind map. Tests covering this code: `hoists_shared_table_reads_and_uniform_heap_handles_out_of_a_loop`, `coalesces_two_three_and_four_raw_dwords_with_original_extracts`, `raw_coalescing_respects_stores_atomics_barriers_and_status`, `a_constant_read_from_a_heap_slot_stays_in_its_branch_of_a_loop`, `fixed_reuses_reads_across_blocks_only_without_buffer_stores`, `post_shift_fixed_table_offset_hoists_duplicate_t252_loads` (see [[larp-shader - bitcode opt (tests)]]).

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `class` | `opt.rs:5983` | Pure / Reads / Lanes / Writes for one instruction |
| `stores_to_buffers` | `opt.rs:6022` | True if the shader has a buffer store or atomic |
| `fixed_funcs` / `FixedFuncs` | `opt.rs:6041`, `560` | Cached function indices for buffer loads and handle calls |
| `singleton_binding` | `opt.rs:6073` | Decodes a literal single-register bound handle |
| `host_table_slot` | `opt.rs:6096` | Which host table (252-255) a handle is |
| `raw_srv_load` | `opt.rs:6107` | Matches a raw-buffer SRV load |
| `is_host_table_read` | `opt.rs:6141` | Read of a host-owned table (treated as pure) |
| `memory_regions` | `opt.rs:6180` | Per-block id of the last write that reaches it (for safe read reuse) |
| `raw_srv_key` | `opt.rs:6203` | Value-number key for a raw SRV read inside a memory region |
| `is_heap_view_offset` | `opt.rs:6238` | Recognises `lower::in_heap` tagged offsets |
| `fixed_table_offset` | `opt.rs:6325` | Proves a literal per-draw table slot address |
| `fixed_read` | `opt.rs:6377` | `FIXED` pass: read of unchangeable memory |
| `uniform_inst` | `opt.rs:6433` | Path-independent value test |
| `key_of` / `Key` | `opt.rs:6476`, `266` | Structural value-numbering key (commutative ops sorted) |
| `descriptor_op` | `opt.rs:6523` | Can this take part in descriptor hoisting |
| `place_descriptors` / `DescMode` | `opt.rs:6594`, `215` | Hoists draw-invariant descriptor math |
| `split_byte_address` | `opt.rs:6757` | Address → dynamic terms + constant offset, only through non-wrapping ops |
| `coalesce_raw_reads` / `widen_raw_reads` / `RawRead` | `opt.rs:6865`, `6938`, `638` | Joins adjacent raw dword loads into one vector load |
| `heap_index_kinds` | `opt.rs:6962` | Uniform vs non-uniform heap index uses (AMD crash workaround) |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `OptProfile` (per-shader by hash) | `Auto` = `Standard` | Chooses `DescMode` (Full / LoopOnly / CappedLoop4_2 / None) | `opt.rs:1896-2080`, profile from `crate::emit::by_hash::current_opt_profile()` (`opt.rs:2084`) |
| `MAX_TOTAL_LOOP_HANDLES` | 4 | Cap on heap handles hoisted out of loops in `CappedLoop4_2` | `opt.rs:6658` |
| `MAX_TOTAL_LOOP_SHIFTS` | 2 | Cap on shift/stride table loads hoisted in `CappedLoop4_2` | `opt.rs:6659` |
| Pass bits `FIXED`, `LOADS` | on in `ALL` | Gate `place_descriptors` and `coalesce_raw_reads` | `opt.rs:2207`, `2263` |

No environment variables are read inside this line range. (`LARP_MATERIAL_READS`, which gates the neighbouring `reuse_material_reads`, is read at `opt.rs:2268`.)

## Log messages
None.

## Performance
- **CPU (translate time):** `place_descriptors` clones each candidate instruction and allocates a `Vec`-backed key per candidate (`opt.rs:6617`, `6632`); with `HashMap<Key, usize>`. Fine for typical shaders (hundreds to a few thousand instructions). `coalesce_raw_reads` is linear in instructions. `memory_regions` is linear in blocks but calls `class` on each instruction in reverse until it finds a write.
- **GPU time on an RTX 2070:**
  - `coalesce_raw_reads` is valuable: NVIDIA's driver compiler can vectorise adjacent loads itself only when it can prove contiguity and alignment; the console address math (masks, umins, overflow selects) usually hides that. Turning 4 scalar `ByteAddressBuffer` loads into one `Load4` reduces load instructions and L1 transactions. **High value for memory-bound shaders.**
  - `place_descriptors` removes repeated table loads and handle creation from loops and branches. NVIDIA descriptor fetches from a heap are relatively cheap when uniform, but each table read here is a real memory load that the driver cannot hoist because it does not know the table is read-only. **Medium-high value.**
  - The `Pure` classification of host-table reads is what lets CSE and loop hoisting (other notes) remove duplicate loads at all. **Indirectly high value.**
- **Register pressure trade-off:** every hoisted descriptor lives in a register across the loop. On Turing, more registers per thread means fewer warps in flight (lower occupancy), which can make a shader slower even with fewer instructions. The `CappedLoop4_2` mode exists for exactly this.

## Risks, bugs and oddities
- `class` treats every phi as `Lanes` (`opt.rs:6006`). That is intentional (phis are not value-numbered here) but the enum name is misleading. Low.
- `fixed_read` duplicates the logic of `singleton_binding` + `host_table_slot` (`opt.rs:6395-6419` vs `6073-6103`); if one is changed and not the other, `FIXED` reuse and descriptor placement would disagree about which reads are host tables. Maintainability, medium.
- `is_host_table_read` and `is_promoted_root_srv_load` are near copies (`opt.rs:6141-6173`, `6258-6288`). Maintainability, medium.
- `fixed_table_offset` accepts any constant add `< 0x10_0000` that is a multiple of 4 (`opt.rs:6334-6346`): it relies on the host populating every slot of the table "for the draw". If the host ever sized a table smaller than the largest literal slot a shader can name, the speculative hoisted read could fetch past the end (robust buffer access would return 0 on D3D12, so a wrong-but-safe value). Low.
- `place_descriptors` uses `.expect("descriptor expression key")` and `.expect("invariant operand")` (`opt.rs:6632`, `6716`): panics if invariants break. The first is safe because `descriptor_op` only accepts keyable ops; the second depends on every operand having been numbered, which the `invariant` check guarantees. Low.
- `coalesce_raw_reads` stops at block boundaries and at any write, including writes to unrelated UAVs (`opt.rs:6912-6917`). Conservative; loses some merges. Low (performance only).
- `heap_index_kinds` only looks at `args.get(1)` being an instruction; constant indices are ignored (fine) (`opt.rs:6974`).

## How it could be improved
1. **Use a cheap alias rule in `coalesce_raw_reads`**: a store to a UAV handle from a different binding than an SRV read cannot alias in practice for the host tables; letting runs continue across texture stores and stores to other bindings (as the `LARP_ABI_WIDE_LOADS` path does) would merge more loads. **[low-end]** Impact medium, effort small.
2. **Pressure-aware descriptor hoisting for all profiles**: instead of a fixed 4/2 cap only in Balanced profiles, estimate live registers at the loop header (the code already has `peak_live_scalars`, `opt.rs:1753`) and stop hoisting when it would cross an occupancy step on Turing (for example 64 → 72 registers halves resident warps from 8 to 7 per scheduler). **[low-end]** Impact medium-high, effort medium.
3. **Merge `fixed_read`, `singleton_binding` and `is_host_table_read`** into one helper returning the slot. **[maintainability] [stability]** Impact low, effort small.
4. **Allow `coalesce_raw_reads` to start a run at a non-first lane** (e.g. reads at +4,+8,+12 after an unmergeable +0): currently an unmergeable read flushes the run. **[low-end]** Impact low, effort small.
5. **Log a per-shader count of hoisted descriptors and merged loads** at debug level so the effect on hot shaders can be measured. **[maintainability]** Impact low, effort small.

## Related
- [[larp-shader - bitcode opt (overview and pass pipeline)]]
- [[larp-shader - bitcode opt (merge, CSE and control-flow cleanup)]]
- [[larp-shader - bitcode opt (pressure relief, wide loads and stage inputs)]]
- [[larp-shader - bitcode opt (late rewrites, loop hoisting and wave uniformity)]]
- [[larp-shader - bitcode opt (sinking, rematerialization and register pressure)]]
- [[larp-shader - bitcode opt (tests)]]
