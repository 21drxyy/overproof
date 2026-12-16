---
crate: larp-shader
files:
  - crates/larp-shader/src/emit/bitcode/opt.rs lines 6989-8887 (1899 lines)
lines: 1899
tags: [audit, audit/larp-shader, topic/shader-optimizer, topic/cse, topic/dead-code, topic/control-flow]
aliases: [merge, rewrite_values, prune, fuse_same_cond_diamonds, fold_simple_diamonds, merge_linear_blocks, has_effect, simplify_cfg, drop_dead, drop_dead_insts, reassociate_aligned_add_or, material_read, reuse_material_reads, forward_raw_lanes, fold_exec_masks, same_half, CSE, common subexpression elimination, GVN, value numbering, dead code elimination, DCE, jump threading, if-conversion, branch to select, diamond fusion, phi dedup, LARP_EXEC_CLEANUP, LARP_EXEC_EDGES, LARP_MATERIAL_READS, LARP_FORWARD_RAW_LANES, LARP_HALF_INDEX, LARP_LOCAL_LANE_READS, CseScope]
---
# Shader optimizer: merge (CSE), dead-code removal and control-flow cleanup

**In one paragraph:** This is the workhorse of the translated-shader optimiser. `merge` walks the shader once from top to bottom along its "dominator tree" (the order in which code is guaranteed to run before other code) and, for every instruction, asks: can it be folded to a constant, is it implied by a branch already taken, or has the very same value already been computed on every path here? If so, it is replaced by the earlier value. Around it are the cleanup passes that keep the program small and its branches simple: removing branches whose condition is now a constant, deleting instructions whose results nobody uses, gluing straight-line blocks back together, turning tiny if/else into branch-free selects, fusing two if/else blocks that test the same condition, and a few memory-read reuse passes (texture reads with explicit level of detail, overlapping raw buffer reads) and wave-vote folding. Most of the GPU-time wins in the other optimisation notes only happen because this pass runs between them and removes what they make redundant.

## At a glance
| | |
|---|---|
| Job | Value numbering / CSE with path facts, phi dedup, memory-read reuse, dead-code removal, CFG simplification, diamond fusion and if-conversion, wave-vote folding |
| Runs on | Shader-translation worker threads at translate time. `merge` runs up to 6 rounds per `optimise` call plus a few extra times (`opt.rs:2122-2123`, `2191`, `2204`, `2278`) |
| Hot path? | Not per frame. It is the single most-called pass in shader translation, so it is a big share of the optimiser's CPU time (first-time shader stutter) |
| Depends on | `simplify` ([[larp-shader - bitcode opt (simplify peephole rules)]]); `learn`, `fold_with_facts`, `guard_implies`, `dominator_tree`, `Facts` ([[larp-shader - bitcode opt (barriers, guarded selects and branch facts)]]); `simplify_integer`, `fold_idiom`, `low_bits_zero` ([[larp-shader - bitcode opt (integer ranges and idiom folding)]]); `class`, `fixed_read`, `uniform_inst`, `memory_regions`, `raw_srv_key`, `heap_index_kinds`, `split_byte_address`, `raw_read_args` ([[larp-shader - bitcode opt (memory reads, descriptors and raw-load coalescing)]]); `InstSet`, `KeyCtx`, `resolve` ([[larp-shader - bitcode opt (overview and pass pipeline)]]) |
| Used by | `optimise_with_profile_and_branches` (`opt.rs:2107-2327`); `same_half` is also used by the lowering code at `crates/larp-shader/src/emit/lower.rs:14172`; `material_read` by `schedule_read_window` (`opt.rs:9016`) and `opt/guarded.rs:230` |

## How it works

### 1. `merge`: one walk that folds and shares values (`opt.rs:6989-7304`)
Plain words: imagine reading the shader top to bottom with a notebook. Every time you compute something, you write it down. If later code computes the same thing and you are sure your earlier result is still valid there, you reuse it instead. You also write down what each branch taken tells you ("we're in the `x > 0` side"), so later tests of `x > 0` are known.

Technical, in order:
1. **Setup** (`opt.rs:6990-7008`): `heap_index_kinds` (uniform vs non-uniform heap indices, kept apart by `kinds_apart` so AMD's compiler does not crash, `opt.rs:6993-6998`); effect table; dominator tree; `immutable_reads` = (FIXED or IDIOMS) and the shader stores to no buffer (`opt.rs:7001`); cached `fixed_funcs`; memory `regions` only when `DOM_LOADS` is on and the profile's `cfg.dom_loads` is true (`opt.rs:7004-7005`); a replacement table `repl`; and a per-instruction `uniform` flag vector when `IDIOMS` is on.
2. **Single-value joins** (`opt.rs:7009-7044`): with `FOLD`, a phi (a "join" that picks a value depending on which way control came in) whose inputs are all the same value, ignoring itself, is replaced by that value; repeated until nothing changes (one removal can make another trivial).
3. **Dominator-tree walk** with an explicit stack of `Enter`/`Leave` steps (`opt.rs:7057-7083`). Everything learned in a block (known values, dominating loads, branch facts) is recorded in undo logs and rolled back on `Leave`, so a sibling branch never sees the other sibling's values. `known` is an `InstSet` (open-addressing hash set, allocation-free keys; see overview note).
4. **Branch facts** (`opt.rs:7089-7106`): with `FACTS`, if a block has exactly one predecessor that ends in a conditional branch, the branch condition's value on this side is learned (`self.learn(..., 8)`), recursing up to 8 levels through ands/ors/nots. Booleans proved true/false are substituted into every operand (`known_bit`, `opt.rs:7147-7155`) and known comparisons are replaced directly (`opt.rs:7156-7163`).
5. **Duplicate joins** (`opt.rs:7110-7143`): with `REUSE`, two phis in one block with the same (from-block, value) pairs and the same type are one (the type is in the key because "an undefined value of one type is not that of another").
6. **Per instruction** (`opt.rs:7146-7287`), in this order, stopping at the first that applies:
   - `simplify` (FOLD) (`opt.rs:7164-7170`),
   - `fold_with_facts` (FACTS) (`opt.rs:7171-7177`),
   - `simplify_integer` (INT_RANGE) (`opt.rs:7178-7184`),
   - `fold_idiom` (IDIOMS) and then updating the `uniform` flag (`opt.rs:7185-7193`),
   - **CSE**: if the instruction is `Pure` (with REUSE, or a host-table read with FIXED) or a `Reads` that `fixed_read` approves (`opt.rs:7194-7204`), it is looked up in `known` (whole dominator path) or `local_known` (this block only), depending on the profile's `CseScope` (`opt.rs:7213-7248`):
     - `AllCrossBlock` (Standard profile): everything cross-block.
     - `NoFixedCrossBlock`: memory reads and host-table reads/extracts stay block-local.
     - `LocalPressureOps` (Balanced profiles): memory reads and "pressure-local" ops (heap handles, host-table reads, constant cbuffer rows, promoted root SRV loads, constant-operand integer ops, `opt.rs:1830-1858`) stay block-local, so a value is not kept alive in a register across many blocks.
     - `AllBlockLocal` (Aggressive profiles): nothing crosses blocks.
   - **Dominating raw-SRV loads** (DOM_LOADS) (`opt.rs:7249-7260`): a raw SRV read is reused from an earlier identical read in a dominating block if both are in the same "memory region" (no write on any path between them, computed by `memory_regions`).
   - **Block-local reads and wave ops** (LOADS) (`opt.rs:7261-7281`): a memory read or a wave/quad operation equal to an earlier one in the same block since the last write is reused ("the same lanes run the whole block").
   - A `Writes` instruction starts a new memory region and clears the block's read set (`opt.rs:7282-7285`).
7. The block's branch condition is resolved and fact-substituted (`opt.rs:7289-7293`); children are pushed in reverse so they are visited in order (`opt.rs:7294-7297`).
8. If anything changed, `rewrite_values` applies all replacements (`opt.rs:7299-7303`).

`rewrite_values(repl)` (`opt.rs:7306-7321`): removes replaced phis, resolves branch conditions and every operand of every phi and instruction through `resolve` (which follows replacement chains).

### 2. `prune`: branches on constants (`opt.rs:7323-7363`)
Plain words: once folding has turned a branch condition into `true` or `false`, the branch is replaced by a plain jump, and the join blocks forget the side that can no longer happen. Gate: `FOLD` (`opt.rs:2134`), also after `fold_exec_masks` (`opt.rs:2186`).
Technical: `CondBr(k, t, f)` with constant `k` → `Br(taken)`; the not-taken block's phis drop the edge from `b`; then all reached blocks' phis drop edges from unreached blocks. `CondBr(c, t, t)` is left for `simplify_cfg`.

### 3. `fuse_same_cond_diamonds`: two if/else on the same condition become one (`opt.rs:7365-7877`)
Plain words: the console's code often does "if (c) {A} else {B}; a few calculations; if (c) {C} else {D}", because GCN programs switch the active-lane mask on and off around each piece of work. On the PC that is two separate branches, with two reconvergence points. This pass rewrites it into "if (c) {A; C} else {B; D}", moving the few in-between calculations into whichever side uses them. One branch instead of two.

Technical:
- Up to 32 rounds; needs at least 4 blocks (`opt.rs:7367-7370`). Builds `use_sites` for every instruction (`opt.rs:7384-7403`).
- `collect_region(start, entry, join)` (`opt.rs:7405-7453`) collects the blocks of one arm: must be dominated by its start block, which has only `entry` as predecessor and idom; exactly one block of the arm may jump to `join`, and only by an unconditional branch.
- For each `entry` ending in `CondBr(c1, t1, f1)`: find `join1` (a 2-predecessor block, either directly a successor or reached by following up to 16 unconditional jumps) (`opt.rs:7468-7501`); collect both arms (`opt.rs:7502-7517`); `join1` must end in `CondBr(c2, ...)` with `c2 == c1` or `c2 == !c1` (then arms swap) (`opt.rs:7518-7530`); find `join2` likewise and collect the second pair of arms, making sure no block overlaps (`opt.rs:7532-7586`).
- Every instruction in `join1`'s body must be "hoistable pure" (`is_hoistable_pure`) and is placed by where it is used (`opt.rs:7600-7683`): only in the true arm of the second diamond (0), only in the false arm (1), only at/after `join2` (2), or, for an `xor` used only by `join1`'s branch (the `!c1` condition), hoisted into `entry` (3). Any other use pattern aborts. Operands must be placed consistently (`opt.rs:7687-7703`).
- `join1`'s phis are split into (value from true side, value from false side) and substituted into the second diamond's arms; remaining `join1` phis are moved into `join2` with the two new incoming edges (`opt.rs:7705-7859`).
- The branches are rewired: `entry` jumps to (t1 or t2 or join2) and (f1 or f2 or join2); the first arms' exits go straight to the second arms (`opt.rs:7784-7829`); `join2`'s phis are retargeted (`opt.rs:7831-7853`). `join1` is emptied and its terminator removed (`opt.rs:7861-7862`); touched blocks are not reused in the same round.
- Gate: `FOLD | DEAD`, once per `optimise`, followed by `merge_linear_blocks` and another `merge` if it changed anything (`opt.rs:2189-2192`).

### 4. `fold_simple_diamonds`: tiny if/else to select (`opt.rs:7879-8029`)
Plain words: after descriptor hoisting has moved the memory reads out of small branches (the `in_heap` "is this address in the heap view" check is the named example, from shader `73a5cfdb78`), what is left in each arm is one or two trivial instructions. Running both arms and picking the right answer with a `select` is cheaper on a GPU than branching.
Technical: up to 8 rounds. For each reached `CondBr(cond, t, f)` where both arms have exactly one incoming edge, no phis, and jump to the same block `m`; arms together hold at most 4 instructions, all extracts/casts/compares/selects or non-dividing binary ops (no `sdiv/udiv/urem`, which could fault when run speculatively) (`opt.rs:7912-7951`); and at least one arm holds an `extract` or the condition is `x < 0` (the `in_heap` tag test) (`opt.rs:7952-7962`). Each phi in `m` must have values from both arms, and be an int/float/double if the values differ (`opt.rs:7964-7990`). Then both arm bodies are appended to `entry`, each phi becomes `select(cond, vt, vf)` (or is kept with the new edge if `m` has other predecessors), and `entry` jumps to `m` (`opt.rs:7992-8018`). Gate: `FIXED | FOLD | DEAD`, after `place_descriptors` (`opt.rs:2210-2212`).

### 5. `merge_linear_blocks` (`opt.rs:8031-8081`)
Plain words: when block A always jumps to block B and nothing else jumps to B, they are one block. Technical: for each reached block ending in `Br(to)`, while `to` is not the entry, not itself, and has exactly one incoming edge, append `to`'s body, take its terminator, replace its single-input phis by their values, and rename the phi edges in its successors (`opt.rs:8046-8077`). Called after diamond fusion, after `fold_scaled_integer_guards`, and after exec-mask folding (`opt.rs:2187`, `2190`, `2254`).

### 6. `has_effect` (`opt.rs:8083-8090`)
Stores, atomics, compare-exchanges, and calls whose effect is `Writes` must be kept even if unused.

### 7. `simplify_cfg`: branch and jump cleanup (`opt.rs:8092-8479`)
Plain words: removes pointless jumps. A conditional branch whose two targets are the same becomes a plain jump; a block that only jumps on is skipped; a chain of blocks that each have one predecessor is merged.
Technical (loops until a round changes nothing):
1. `CondBr(_, t, t)` → `Br(t)` when every phi in `t` agrees on one value for that edge; duplicate edges removed from phis (`opt.rs:8123-8173`).
2. Single-predecessor fall-through `a → b` is merged into `a`, replacing `b`'s phis with their single incoming value (refusing when that value is another phi of `b` itself, tracked with a generation mark, `opt.rs:8209-8214`) (`opt.rs:8175-8253`).
3. **Jump threading** through empty, phi-free "trampoline" blocks whose target has no phis (`opt.rs:8255-8385`): computes the final destination of each chain with a DFS (`state` 0/1/2); a cycle made only of trampolines (an infinite empty loop) is cut by making a representative branch to itself (`opt.rs:8284-8300`). Unconditional branches are redirected to the final destination; a conditional branch whose two final destinations are equal becomes unconditional; otherwise each arm is threaded only if the chain is single-predecessor all the way (`can_single_thread`, `opt.rs:8317-8334`).
4. Trampolines left with no predecessors are reaped (marked unreached, terminator removed), cascading (`opt.rs:8387-8451`).
5. If any phis were replaced, branch conditions and operands of reached blocks are resolved (`opt.rs:8458-8476`).
Gate: `FOLD` in the main loop, given the `reached` vector from DCE when `DEAD` is on (`opt.rs:2138-2144`). The doc comment references issue `larpcity/larp#3758`.

### 8. Dead-code removal: `drop_dead` / `drop_dead_insts` (`opt.rs:8481-8531`)
Plain words: anything whose result nobody needs, and that has no side effect, is deleted.
Technical: mark-and-sweep. Roots are effectful instructions (`has_effect`) and branch conditions in reached blocks; operands are marked transitively; unmarked phis and instructions are removed; unreached blocks are emptied (not written to the output) (`opt.rs:8491-8531`). `drop_dead` also calls `drop_unused_functions` and `drop_unused_tables` (`opt.rs:8484-8489`, defined in [[larp-shader - bitcode opt (late rewrites, loop hoisting and wave uniformity)]]).

### 9. `reassociate_aligned_add_or` (`opt.rs:8533-8611`)
Plain words: address math like `row + (base | 8)` and `row + (base | 12)` hides that both addresses share `row + base`. Rewriting each to `(row + base) | k` makes the shared part identical so the load coalescers can see that the reads are neighbours, and computes the shared sum once.
Technical: in each block, a 32-bit `add(other, or/add(base, k))` with non-constant `other` and `base`, non-zero constant `k`, and both `other` and `base` having at least `bitlen(k)` low zero bits (`low_bits_zero(..., 6)`) becomes `or(add(other, base), k)`; the new `add` is shared per block through `existing_adds` (`opt.rs:8546-8605`). This is exact: with those low bits zero, `+ k` and `| k` are the same. Gate: `WIDE` pass; inside the main loop only for profiles with `wide_shifted_loads`, and once unconditionally late (`opt.rs:2147-2149`, `2172-2174`, `2260`).

### 10. Texture-read reuse: `material_read` / `reuse_material_reads` (`opt.rs:8613-8690`)
Plain words: the same texture sample (with an explicit mip level, so it does not depend on neighbouring pixels) is sometimes done once before a branch and again right inside it. The second one is replaced by the first. Texture fetches are among the slowest shader instructions, so each removed one matters.
Technical: `material_read` accepts `textureLoad`, `sampleLevel`, `sampleCmpLevelZero` and typed `bufferLoad` on a handle whose resource kind is 1-7, 9 or 10 (textures and typed buffers; excludes UAV/ROV/coherent, raw and structured) (`opt.rs:8615-8639`). `reuse_material_reads` only looks at a block whose single predecessor is its immediate dominator; it records material reads among the parent's last 32 instructions (stopping at a write) and reuses them for identical reads among the child's first 32 instructions (stopping at a write), if the combined distance is under 32 (`opt.rs:8650-8686`). Gate: `LOADS | DEAD` and env `LARP_MATERIAL_READS` (default on) (`opt.rs:2265-2271`).

### 11. `forward_raw_lanes` (`opt.rs:8692-8749`)
Plain words: if a 16-byte (or 8/12-byte) raw read has already brought in some bytes, a later small read of the same bytes from the same buffer just takes them from the earlier result.
Technical: per block, for raw SRV loads with alignment exactly 4 and a dword-aligned constant part, record each lane of multi-lane loads keyed by (function, handle, address terms, byte); a later load lane matching a recorded byte within 48 instructions, with no write between (writes clear the table), is forwarded by rewriting its `extract`s (`opt.rs:8698-8747`). The orphaned load is removed by the following `drop_dead`. Gate: `LOADS | DEAD`, `abi_wide()`, env `LARP_FORWARD_RAW_LANES` (default on) (`opt.rs:2280-2287`).

### 12. `fold_exec_masks`: redundant wave votes (`opt.rs:8751-8843`)
Plain words: GCN code constantly asks "is any lane still active with this condition?" (to skip empty branches). Inside a branch that was entered because the condition was true, the answer is already known. This pass replaces those votes with the known answer, and also removes a doubled select on the same condition.
Technical: for each block with a single conditional predecessor, the branch condition (and the predicate inside a `waveAnyTrue(pred)` condition) gets a known value (`opt.rs:8780-8791`). Each `waveAnyTrue(p)` in the block is replaced by an earlier vote on the same `p` or the known value; with env `LARP_EXEC_EDGES` (default on), also by a value implied through `guard_implies` (depth 4) from the edge condition, or from the outer vote's mask (only a `true` result when the outer was an "any" that held) (`opt.rs:8795-8821`). Also `select(c, select(c, a, _), f)` where the inner select is the immediately previous instruction with one use becomes `select(c, a, f)` (`opt.rs:8822-8835`). The comment warns never to propagate votes through joins or pixel discards. Gate: `FOLD | DEAD`, **not in pixel shaders** (`!self.pixel_stage`), env `LARP_EXEC_CLEANUP` (default on); followed by `prune` and `merge_linear_blocks` (`opt.rs:2180-2188`).

### 13. `same_half` (`opt.rs:8845-8886`)
Plain words: the console runs 64 lanes per wave, the PC (NVIDIA) 32. When a shader reads "the value from lane N", the translator must know whether lane N lives in the same 32-lane half as the reading lane. If it is provably the same half, a cheap in-warp shuffle is enough instead of a trip through shared memory.
Technical: true if `lane == console` (the current console lane), or `lane` is `base & k` with bit 5 of `k` set, or `base | k` / `base ^ k` with `k < 32`, where `base` is recursively in the same half (depth-limited). With env `LARP_HALF_INDEX` (default on) also: a select of two same-half values, and `base + / | / ^ m` where `m` is a constant 0-31 or an `and` with such a constant, and (for `+`) `base` has its low 5 bits zero (`opt.rs:8852-8873`). Used by the lowering of lane reads in `crates/larp-shader/src/emit/lower.rs:14172` (behind `LARP_LOCAL_LANE_READS`, `lower.rs:14165`). Line 8887 is blank.

## File by file
- `crates/larp-shader/src/emit/bitcode/opt.rs` lines 6989-8887: `merge` and `rewrite_values`; the CFG passes `prune`, `fuse_same_cond_diamonds`, `fold_simple_diamonds`, `merge_linear_blocks`, `simplify_cfg`; DCE (`has_effect`, `drop_dead`, `drop_dead_insts`); and the read/vote passes `reassociate_aligned_add_or`, `material_read`, `reuse_material_reads`, `forward_raw_lanes`, `fold_exec_masks`, plus the lane helper `same_half`. Related tests (see [[larp-shader - bitcode opt (tests)]]): `a_value_is_reused_below_its_block_and_not_beside_it`, `a_branch_taken_says_what_its_condition_is`, `a_branch_on_a_constant_goes_one_way`, `a_read_is_reused_within_its_block_until_a_store`, `raw_srv_reuse_requires_dominance_and_an_unbroken_memory_region`, `a_join_of_one_value_and_two_equal_joins`, `linear_block_merging_preserves_store_order_and_loop_phi_edges`, `select_facts_and_or_pairs_collapse_exec_chains`, `profile_wide_loads_coalesces_aligned_add_or_offsets`, `every_pass_leaves_what_random_programs_store` (random-program differential test).

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `merge` | `opt.rs:6989` | Dominator-tree walk: fold, facts, integer ranges, idioms, CSE, memory-read reuse |
| `CseScope` | `opt.rs:200` | How far CSE may share values (cross-block vs block-local) per profile |
| `rewrite_values` | `opt.rs:7306` | Applies a replacement table everywhere |
| `prune` | `opt.rs:7327` | Constant branch → jump; drop dead phi edges |
| `fuse_same_cond_diamonds` | `opt.rs:7365` | Two consecutive if/else on the same condition → one |
| `fold_simple_diamonds` | `opt.rs:7883` | Tiny if/else → select |
| `merge_linear_blocks` | `opt.rs:8034` | Glue single-entry fall-through blocks |
| `has_effect` | `opt.rs:8084` | Must-keep instruction test |
| `simplify_cfg` | `opt.rs:8096` | Same-target branch fold, chain merge, jump threading |
| `drop_dead` / `drop_dead_insts` | `opt.rs:8484`, `8491` | Mark-and-sweep DCE |
| `reassociate_aligned_add_or` | `opt.rs:8535` | `a + (b | k)` → `(a + b) | k` for coalescing |
| `material_read` / `reuse_material_reads` | `opt.rs:8615`, `8641` | Reuse identical explicit-LOD texture reads parent→child |
| `forward_raw_lanes` | `opt.rs:8694` | Forward lanes of an earlier vector raw load |
| `fold_exec_masks` | `opt.rs:8754` | Fold `waveAnyTrue` votes known from the branch edge |
| `same_half` | `opt.rs:8845` | Prove a lane index is in the same 32-lane half |

## Settings and environment variables
All switches below use `env_switch_on` (`crates/larp-shader/src/emit/lower.rs:502-512`): **on unless set to `0`, `off` or `false`**, read once per process (cached in a `OnceLock`).

| Name | Default | Effect | Read at |
|---|---|---|---|
| `LARP_EXEC_CLEANUP` | on | Runs `fold_exec_masks` (non-pixel shaders) | `opt.rs:2183` |
| `LARP_EXEC_EDGES` | on | Lets `fold_exec_masks` use implications (`guard_implies`) | `opt.rs:8773` |
| `LARP_MATERIAL_READS` | on | Runs `reuse_material_reads` | `opt.rs:2268` |
| `LARP_FORWARD_RAW_LANES` | on | Runs `forward_raw_lanes` (when `abi_wide()`) | `opt.rs:2283` |
| `LARP_HALF_INDEX` | on | Extra same-half proofs (selects, small adds/ors) | `opt.rs:8853` |
| `LARP_LOCAL_LANE_READS` | on | Caller of `same_half` in lowering | `lower.rs:14165` |
| Per-shader `OptProfile` | Standard | Picks `CseScope` and `dom_loads` | `opt.rs:1896-2080` |
| Constants | — | merge rounds 6 (`opt.rs:2122`); fact depth 8 (`opt.rs:7096`); diamond fusion 32 rounds, 16-jump join search (`opt.rs:7367`, `7476`); simple diamonds 8 rounds, ≤4 instructions (`opt.rs:7884`, `7946`); material-read window 32 (`opt.rs:8663`, `8680`); raw-lane forward window 48 (`opt.rs:8724`) | as cited |

## Log messages
None.

## Performance
- **CPU (translate time):** `merge` is roughly linear in instructions per round thanks to `InstSet` (no allocation per lookup) and undo logs instead of cloned maps. But `merge` rebuilds `effects()`, the dominator tree, `heap_index_kinds` (a vector the size of all instructions) and possibly `memory_regions` every call, and is called up to ~10 times per shader. `fuse_same_cond_diamonds` rebuilds the dominator tree and a full `use_sites` table (a `Vec<Vec<_>>` per instruction) every round, up to 32 rounds, and uses `Vec::contains` on region lists (`opt.rs:7580`, `7584`): fine for normal shaders, could be slow on very large ones (thousands of blocks). `simplify_cfg` is linear per round. On a 6-core CPU these run on shader worker threads; their cost shows up as longer first-time shader compiles (stutter when a new shader appears), not as lower fps.
- **GPU time on an RTX 2070 (Turing):** the NVIDIA driver runs its own full optimiser (CSE, DCE, jump threading, if-conversion) on the DXIL, so plain CSE/DCE here mostly shrinks DXIL and speeds up the driver's compile. What survives and helps the GPU:
  1. **Reuse of host-table and immutable buffer reads across blocks** (`opt.rs:7194-7204`) and **dominating raw-SRV reuse** (`opt.rs:7249-7260`): the driver cannot know these buffers are unchanged across stores, so it would reload them. **High.**
  2. **`fuse_same_cond_diamonds`**: Turing handles divergent branches with explicit reconvergence (BSSY/BSYNC); halving the number of divergent if/else regions saves instructions and keeps lanes together. The driver rarely fuses diamonds separated by other code. **Medium-high in GCN-translated code.**
  3. **`reuse_material_reads`**: removes duplicate texture fetches the driver may not CSE across blocks. **Medium** (narrow pattern: parent/child, 32-instruction window).
  4. **`fold_exec_masks`**: each removed `waveAnyTrue` is only one warp vote, but it often removes a whole branch afterwards (via `prune`). **Medium** for compute shaders; it does not run on pixel shaders.
  5. **`same_half`**: avoids a shared-memory round-trip and barrier for console lane reads on 32-wide NVIDIA warps. **High where it applies** (wave64 shaders with lane reads).
  6. `fold_simple_diamonds`, `simplify_cfg`, `merge_linear_blocks`, `prune`, DCE: the driver would mostly do the same; **low** direct GPU value, but they let the other passes work.
- **Register pressure:** cross-block CSE extends value lifetimes. On Turing, more live registers means fewer warps per SM, which hurts latency hiding in texture-heavy shaders. The Balanced/Aggressive profiles (`CseScope::LocalPressureOps`/`AllBlockLocal`) exist to trade CSE for occupancy on shaders known (by hash) to suffer.

## Risks, bugs and oddities
- **`fuse_same_cond_diamonds` hoists an `xor` into `entry` without checking its operands are available there** (`opt.rs:7664-7670`, `7728`). If that `xor` (the `!c1` test of `join1`'s branch) read a phi of `join1` or a value defined in an arm, the hoisted instruction would use a value defined later. In practice `c2 = xor(c1, true)` uses `c1`, which dominates `entry`'s branch, so this is fine for the intended pattern. Confidence the bug can trigger: low; impact if it does: invalid DXIL (driver compile failure).
- **`fuse_same_cond_diamonds` leaves `join1` with no terminator** (`opt.rs:7862`) and its phis moved. After rewiring nothing branches to `join1`, and `reached()` (`opt.rs:2934`) walks successors from the entry block, so `join1` counts as unreached and DCE empties it. The leftover empty block stays in the block list until output. Low.
- `let _ = &def_block;` (`opt.rs:7383`): `def_block` is computed and never used — leftover code costing one pass over all blocks per round. Low (performance/maintainability).
- `fold_simple_diamonds` speculates arm instructions, including shifts by possibly out-of-range amounts. In LLVM/DXIL that yields "poison", which is only a problem if used; since the result goes through a select, it is harmless in practice. Low.
- `merge` CSE of wave/quad operations within a block (`opt.rs:7263`) relies on the active lane set not changing inside a basic block. A `discard` is a `Writes` call and clears the read set, so pixel discards are respected. Helper-lane semantics after discard are not modelled explicitly (**unsure**). Low.
- `reuse_material_reads` treats `sampleLevel` reads as identical when all arguments match, which is correct; but it stops scanning at the first `Writes` instruction only, not at `Lanes` ops — fine because explicit-LOD reads do not depend on lanes. Low.
- `simplify_cfg` cycle handling turns an all-trampoline cycle into `Br(rep)` self-loop (`opt.rs:8293`): correct (an infinite loop stays infinite), but a GPU hang if ever reached. Same behaviour as the original. Low.
- `forward_raw_lanes` key clones the `terms` vector per lane (`opt.rs:8722`). Minor CPU cost. Low.

## How it could be improved
1. **Cache analyses across `merge` rounds** (effects, dominator tree, `heap_index_kinds`) and invalidate only when the CFG changes; skip `memory_regions` when no block contains a write. Cuts optimiser CPU time and first-time shader stutter on the 6-core CPU. **[stutter]** Impact medium, effort medium.
2. **Remove the unused `def_block` computation** in `fuse_same_cond_diamonds` (`opt.rs:7374-7383`) and replace `Vec::contains` region checks with the existing `touched`/hash sets. **[stutter] [maintainability]** Impact low, effort small.
3. **Widen `reuse_material_reads`** from "parent and its single-predecessor child, 32-instruction window" to "any dominating identical explicit-LOD read in the same memory region" (reuse the `memory_regions` machinery that already works for raw SRV loads). Duplicate texture fetches are expensive on a bandwidth-limited 8 GB card. **[low-end]** Impact medium, effort medium.
4. **Run `fold_exec_masks` on pixel shaders where no `discard` occurs before the vote** (currently skipped for all pixel shaders, `opt.rs:2182`). Pixel shaders are the bulk of GPU time at 1080p. Needs care with helper lanes. **[low-end]** Impact medium, effort medium.
5. **Extend `fold_simple_diamonds`** beyond the `extract`/`x < 0` trigger (`opt.rs:7960`) to any ≤4-instruction pure diamond, guarded by a cost model; the driver usually if-converts these too, so measure first. **[low-end]** Impact low, effort small.
6. **Add a debug counter per pass** (how many values merged, branches fused, reads reused) logged per shader hash, so the owner can see which passes matter on the title's hottest shaders. **[maintainability]** Impact medium, effort small.

## Related
- [[larp-shader - bitcode opt (overview and pass pipeline)]]
- [[larp-shader - bitcode opt (simplify peephole rules)]]
- [[larp-shader - bitcode opt (memory reads, descriptors and raw-load coalescing)]]
- [[larp-shader - bitcode opt (barriers, guarded selects and branch facts)]]
- [[larp-shader - bitcode opt (integer ranges and idiom folding)]]
- [[larp-shader - bitcode opt (pressure relief, wide loads and stage inputs)]]
- [[larp-shader - bitcode opt (late rewrites, loop hoisting and wave uniformity)]]
- [[larp-shader - bitcode opt (tests)]]
- [[larp-shader - lower]]
