---
crate: larp-gpu
files:
  - crates/larp-gpu/src/draw.rs lines 12030-14430 (of 14430)
lines: 2401
tags: [audit, audit/larp-gpu, topic/draw, topic/tests]
aliases: [draw tests, draw.rs tests, picks_tests, lasts_tests, promoted_stage_cache_tests, LARP_PROMOTED_STAGE_CACHE tests, TEST_DIRECT_CBV_CHILD]
---
# Draw module tests (what is checked automatically, and what is not)

**In one paragraph:** The last 2,401 lines of `draw.rs` are automatic tests (unit tests: small programs that call one piece of the draw code with made-up inputs and check the answer). They mostly protect the *caches* that make each draw cheap on the CPU: the promoted-view caches, the "promoted stage cache" that replays a whole shader stage's bindings, the descriptor-table snapshot and "owed work" bookkeeping, the placement slabs that pack descriptor tables into GPU memory, and the "heap picks" index that tracks which descriptors watch which memory. Nearly all of them run without a graphics card. What they do *not* cover is the actual drawing: `bind`, `draw`, `draw_indexed`, `execute_indirect`, `dispatch` and the rectangle and water paths are never run by a test.

## At a glance
| | |
|---|---|
| Job | Regression tests for the CPU-side bookkeeping of [[larp-gpu - draw (overview)]] |
| Runs on | `cargo test` only; never in the shipped game |
| Hot path? | No (test-only code, compiled only under `#[cfg(test)]`) |
| Depends on | `State`, `Built`, `Picks`, `PlaceSlab`, `PromotedStageCache` and friends in `draw.rs`; `crate::descriptor`, `crate::tablefill`, `crate::shadow`, `crate::host` |
| Used by | Developers before changing the draw path |

## How it works

There are four test modules, 75 tests in this range (draw.rs has 78 `#[test]` in total; the other three sit next to the code they test: `array_adaptation_keeps_plane_and_lod_and_bundle_order` near line 326, `every_rebound_stride_table_lives_until_the_list_is_released` at 504, and `descriptor_tails_are_disjoint_and_heap_local` at 1768).

- `mod tests` (`crates/larp-gpu/src/draw.rs:12030-13195`): 40 tests across all features.
- `mod picks_tests` (`crates/larp-gpu/src/draw.rs:13197-13533`): 10 tests of the "heap picks" watch index.
- `mod lasts_tests` (`crates/larp-gpu/src/draw.rs:13535-13725`): 4 tests of the "lasts" (how long a descriptor stays valid) and owed-work bitsets plus the `BuiltPool` memory budget.
- `mod promoted_stage_cache_tests` (`crates/larp-gpu/src/draw.rs:13727-14430`): 21 tests of the promoted stage cache, placeholders and bundles.

Most tests build a `State::default()` (the per-command-list draw state) and poke its caches directly, with fake addresses such as `0x2000` and fake heap keys such as `7`. No device, no COM objects. Exceptions are listed under "Special tests" below.

Words used below:
- **Descriptor**: a small record telling the GPU where a texture or buffer is and how to read it. A **descriptor table** is a run of them; a **heap** is the big array they live in.
- **Promoted view**: a descriptor the title (the game) put in its own table that Overproof copies ("promotes") into a host descriptor slot it controls.
- **Steady**: a binding that cannot change until some epoch (counter) moves, so it is safe to cache and replay.
- **Epoch**: a counter bumped when something happens (a GPU write, a barrier, a table refill); caches remember the epoch they were filled in and empty themselves when it moves.
- **Owed**: a descriptor whose resource still needs work (upload, state change) before the draw may read it.
- **Placeholder / stand-in**: a neutral texture or null view bound while the real texture is still being uploaded.

### Tests in `mod tests` (lines 12030-13195)

| Test | Line | What it checks, in plain words | Protects |
|---|---|---|---|
| `world_draws_track_continuous_frames_and_reset_on_a_light_frame` | 12035 | A frame with 500 or more draws counts as "world" (not menu/loading); the start time is kept while frames stay heavy, and reset by a light frame (< 500 draws) or a counter going back to 0. | `WorldDraws` (`draw.rs:3133-3178`), [[larp-gpu - draw (descriptor walk bookkeeping, counters and heap picks)]] |
| `promoted_texture_write_refreshes_only_texture_readiness_and_keeps_both_slots` | 12054 | A cached promoted buffer slot is reused without re-checking; a cached texture slot re-checks readiness only when the texture-write counter moves; both keep their slot numbers; the cache empties when the refresh key changes. | `PromotedTableSlot::reuse` (`draw.rs:1287`), `prepare_table_srv_cache` (`draw.rs:7909`), [[larp-gpu - draw (promoted stage cache and placement slabs)]] |
| `promoted_table_hits_repeat_unsteady_reads_and_writes_unless_staged` | 12082 | An unsteady cached slot re-runs its readiness check each hit; a refused upload is passed through as an error; an already staged slot skips the check; a steady read slot still re-checks for a UAV (write) use unless declared. | same as above |
| `promoted_piece_read_write_read_replaces_the_cpu_snapshot` | 12103 | A promoted SRV piece is copied once from CPU memory into zero-padded scratch (second read is a hit, no second CPU read); after the indirect epoch moves (a GPU write) the next read takes a new snapshot; a cache prepare with a new epoch drops the old entry but keeps one made in the current epoch. | `cached_srv`, `pad_unwritten_piece`, `cache_srv_snapshot` (`draw.rs:8066-8118`), `prepare_srv_cache` (`draw.rs:7894`), [[larp-gpu - draw (promoted views and bundles)]] |
| `promoted_constants_after_unrelated_barrier_reuse_cpu_scratch` | 12136 | **Windows-only and `#[ignore]`d; needs a real D3D12 device.** A promoted constant buffer (CBV) at an address not 256-aligned is copied and cached; it stays cached after a GPU write that does not overlap its 16 bytes; a null-page address is declined; an overlapping write plus an indirect epoch makes it read from the card copy and get a new address. | `promoted_cbv_gpu`, `promoted_constant_shadow` (`draw.rs:7939-8065`), `promoted_mirror_source` (`draw.rs:1760`) |
| `promoted_shadow_is_optional_only_for_ordered_cpu_fills` | 12173 | Where a promoted copy is read from: CPU source needs no shadow lookup; "Flight" (a GPU write in flight on another list) may have no shadow but must pass on a refused upload; "Card" (same-list GPU write) must have a shadow or it is an error. | `PromotedSource::shadow` (`draw.rs:1731-1743`) |
| `promoted_same_list_write_forces_card_reads_for_padded_srv_and_cbv` | 12182 | After a GPU write on the same list, both the SRV snapshot cache and the CBV cache miss on every epoch tried, and the source is the card copy. | `promoted_source` (`draw.rs:1745`), caches at `draw.rs:7894-7938` |
| `promoted_cpu_fills_exclude_in_flight_writes_to_the_source` | 12206 | Overlap rules: a copy that overlaps an in-flight write is "Flight"; one that only touches the zero padding past the end, or sits just after, is "Cpu"; same-list always wins as "Card". | `promoted_source` (`draw.rs:1745`) |
| `promoted_cbv_scratch_expires_on_indirect_epoch_change` | 12216 | The CBV scratch cache survives a prepare with the same epoch and empties on a new indirect epoch. | `prepare_cbv_cache` (`draw.rs:7927`) |
| `resolved_quad_mask_suppresses_only_empty_draws_without_stage_stores` | 12228 | A draw whose quad mask leaves zero pixels is skipped only if its first shader stage does not also write memory; visible or whole draws are never skipped. | `skip_masked_draw` (`draw.rs:11904`), [[larp-gpu - draw (draw calls, indirect and fixed-function state)]] |
| `indexed_rectangles_request_a_lazy_pipeline_before_classifying_it` | 12236 | For indexed "rectangle list" draws (a console-only primitive), the pipeline is requested first (a missing lazy pipeline means "Unavailable", retried next time); rectangles with no expansion mode are "Unsupported"; the zero-geometry-shader mode expands rectangles to triangles; ordinary triangle lists never expand. | `resolve_indexed` (`draw.rs:11910`) |
| `preparation_failures_separate_steps_and_paths_across_workers` | 12260 | **Only with `--features diagnostics`.** Failure counters for draw preparation are kept per thread shard and per path (direct vs indirect) and per step (pipeline, bind, geometry, setup) and summed correctly. | `DrawCounterShard`, `PrepPath::take` (`draw.rs:3070-3250`) |
| `preparation_failure_drains_only_consume_the_requested_interval_and_path` | 12277 | **Only with `--features diagnostics`.** Draining one path's counters zeroes only that path; the other path's counts stay. | same |
| `graphics_bind_marker_matches_the_dump_layout` | 12294 | The 80-byte `GraphicsBindMarker` (a breadcrumb written for crash dumps) keeps exact field offsets, so external dump tools can read it. | `GraphicsBindMarker` (`draw.rs:4177`), [[larp-gpu - draw (root arguments, state setters and replay)]] |
| `complete_binding_after_a_missing_target_must_refresh_the_gbuffer` | 12313 | When the title binds render targets with one missing (null) and later binds the full set, the two are not treated as "the same targets" (so the G-buffer state is refreshed); reordered or partially null sets also differ. | `same_target_views` (`draw.rs:4161`) |
| `persistent_snapshot_keeps_whole_records_and_out_of_layout_halves_across_rewrites` | 12325 | A snapshot of a persistent descriptor table keeps full 32-byte records and separate "half" records (used for 16-bit format views) even after the title overwrites the table; without a snapshot the live table is read; reads past the table end give zeros; recapture picks up new contents. | `TableSnapshot::capture`, `table_record`, `bind_record` (`draw.rs:1168-1260`) |
| `transient_half_dwords_stays_on_standing_fast_path` | 12353 | A table that was built before ("standing") is reused when it only needs half-dword views. For an R16_UINT view no extra "twin" is needed; for R16_FLOAT exactly one unsigned twin is made even if two halves name it; the standing words are never reallocated. | `Built::reuse_standing`, `Built::placement`, `half_twins` (`draw.rs:11266-11410`) |
| `persistent_byte_view_miss_requires_a_guarded_snapshot` | 12402 | A standing table that reads byte-addressed views can only be reused if the byte view for its exact chunk and offset already exists. | `Built::reuse_standing` (`draw.rs:11372`) |
| `boxed_lists_are_reused_after_reset` | 12418 | After `State::reset`, the boxed `Built` tables for both transient and persistent slots are the same allocations (no free and re-allocate each list). | `built_mut` (`draw.rs:9853`), `State::reset` (`draw.rs:4229`) |
| `standing_snapshot_refreshes_named_and_picked_entries_in_layout_order` | 12429 | Re-capturing a standing snapshot visits only owed entries that the shader names or picks, in table order; a buffer invalidation makes a buffer entry owed again; a stage that newly reads a byte view also re-reads that entry. | `TableSnapshot::capture`, `Counts::dirty_mask` (`draw.rs:1173`, `2287`) |
| `standing_snapshot_limits_guarded_reads_to_owed_and_slot_views` | 12465 | The set of guarded (careful) reads during re-capture is limited by the per-slot read masks; without masks or with a buffer dirty bit, every entry is read; the half view is always read last and a named pick is read once. | same |
| `compact_entry_preserves_every_walk_flag_and_layout_bit` | 12500 | `Option<Entry>` fits in 8 bytes, and packing an entry into one 32-bit word (`walked`) keeps every ownership kind, lasts class, owed flag and layout index. | `Entry`, `Own`, `Lasts` (`draw.rs:2464-2550`), `walked` (`draw.rs:11342`) |
| `table_scratch_survives_a_failed_bind_and_drops_oversized_storage_on_reset` | 12518 | The reusable table scratch buffers are kept after a failed bind (same allocation next time, cleared); `State::clear` frees buffers that grew past `crate::host::KEEP_BYTES`. | `with_table_scratch` (`draw.rs:8978`), `TableScratch` (`draw.rs:1153`) |
| `descriptor_rebuild_updates_the_binding_and_owed_work_with_or_without_snapshots` | 12553 | Writing a table entry updates the host word and owed bit (slot 65 lands in the second 64-bit mask word); a transient rebuild to the same word with no pending work clears the owed bit and keeps a record snapshot; a persistent rebuild drops snapshots. | `Built::write_entry`, `owe`, `owes`, `prepare_snapshots` (`draw.rs:11448-11545`) |
| `forgetting_a_heap_drops_only_that_heaps_picks` | 12586 | When a descriptor heap is destroyed, only its entry in the global `HEAP_PICKS` map is removed. Uses keys near `usize::MAX` so it does not touch other tests. | `forget_heap_at` (`draw.rs:3515`) |
| `standing_byte_views_respect_slot_and_read_masks` | 12606 | Whether a standing table needs byte views depends on both what the shader reads and the per-slot masks; indexes past the masks never count. | `Reads::needs_byte_views` (`draw.rs:2317`) |
| `upload_refusal_leaves_root_uav_vacant_and_an_ordinary_null_cached` | 12622 | If the upload of a root UAV's buffer is refused (out of upload space), no slot is cached so the next draw retries; a genuine "no buffer" result caches a null view; an unset address takes a fresh null. | `root_uav_slot` (`draw.rs:4116`) |
| `upload_refusal_does_not_supply_zero_bias` | 12641 | A refused upload is an error, not a silent "offset 0"; missing copies give 0; an unset root view gives 0 without lookup. | `view_bias` (`draw.rs:3864`) |
| `upload_refusal_only_blocks_stages_that_read_the_missing_slot` | 12650 | A table entry whose upload was refused is marked "deferred"; stages that do not read it can still draw; stages that read or pick it wait. Retaking keeps the owed state; resolving the deferred entry later fixes only that entry. | `Entry::unavailable`, `Entry::keep_deferred`, `Built::ready_for`, `resolve_deferred`, `note_owed` |
| `upload_refusal_discards_partial_retake_and_restores_unused_slots` | 12701 | If building a table fails half way, every descriptor slot taken during the attempt is given back, views made during it are forgotten, and the earlier views stay; a successful attempt keeps them. | `try_stand`, `try_table_slots`, `rollback_table_slots` (`draw.rs:10374-10422`), [[larp-gpu - draw (descriptor table building)]] |
| `refused_single_returns_to_the_batch_it_came_from` | 12747 | A slot taken for a single view and then refused goes back to the singles batch; one taken from the bundle batch goes back there, never to singles. | `finish_held_view` (`draw.rs:10338`), `SingleSlots` |
| `adjacent_batches_never_reissue_a_published_slot_on_refusal` | 12765 | When the singles and bundle batches are adjacent, a refused bundle slot is not handed to the singles batch (which could re-issue an already published slot); slot cursors on a different heap never match. | same |
| `single_slots_are_taken_in_order_from_the_current_heap` | 12787 | Single slots come out in order and only for the heap they belong to. | `SingleSlots::take` (`draw.rs:1789`) |
| `fixed_function_state_equality_checks_exact_bits` | 12798 | Viewports, scissors and blend factors are compared bit for bit: `-0.0` differs from `0.0`, and NaN equals the same NaN, so redundant sets are skipped exactly. | `viewports_eq`, `rects_eq`, `f32_array_eq` (`draw.rs:11972-11994`) |
| `promoted_scratch_addresses_expire_on_table_release_and_state_clear` | 12824 | Both `tables_done` and `clear` empty the CBV scratch and padded SRV caches (their memory is recycled). | `State::tables_done` (`draw.rs:2091`), `State::clear` (`draw.rs:4240`) |
| `state_clear_and_replay_flags_behave_consistently` | 12836 | `mark_replay_needed` forgets what the host list has bound (pipeline, root signatures, heaps, topology) so it is set again, and `clear` keeps the replay flag but resets targets and topology. | `mark_replay_needed` (`draw.rs:5027`), `clear` |
| `convergence_reserves_only_the_space_needed_at_chunk_rollover` | 12862 | When moving tables together into one chunk, the slab asks for exactly the needed space (no extra slab refill that would spill into yet another chunk). | `PlaceSlab::place_with` with `PlaceRequest::Converge` (`draw.rs:1945`) |
| `place_slab_geometric_refills_alignment_isolation_and_oom_fallback` | 12884 | The placement slab rounds to 4 words; the first small table allocates a 256-word slab and later ones carve from it without allocating; a request bigger than half a slab is placed directly; refills grow 256 to 512 to 1024 to 2048 words and stop there; a new heap view forces a fresh allocation; a failed view leaves the slab untouched; out-of-memory falls back to an exact-size allocation; a new list restarts the growth. | `PlaceSlab` (`draw.rs:1800-1995`) |
| `choose_target_chunk_prefers_fitting_slab_then_latest_chunk_and_converges` | 13064 | When a stage's tables are spread over several upload chunks, the target chunk is: the only chunk; else the active slab if viewed and big enough; else the latest chunk; else a chunk holding owned copies; else the one with most words. An end-to-end run converges in one round. | `choose_target_chunk` (`draw.rs:1996`) |
| `set_table_noted_preserves_prior_and_resets_clears_slab_and_views` | 13144 | Re-binding a transient table remembers that a previous build existed ("prior") across redundant and unfilled binds; `has_list_view` never confuses chunk 0 with a real chunk; `tables_done` clears the slab, list views, own-table cache and prior flags. | `set_table_noted` (`draw.rs:4723`), `has_list_view` (`draw.rs:9893`) |

### Tests in `mod picks_tests` (lines 13197-13533)

"Heap picks" are an index from memory ranges to descriptor slots, so that when the title writes some memory, Overproof can find which descriptors watched it (see [[larp-gpu - draw (descriptor walk bookkeeping, counters and heap picks)]], `draw.rs:3303-3800`). Two helpers compare the cached published spans with a fresh recomputation (`snap_sorted` 13203, `expected_from_slots` 13210).

| Test | Line | What it checks |
|---|---|---|
| `joined_reuses_change_storage_and_keeps_gaps` | 13227 | Merging changed ranges sorts and joins overlapping/touching ones, keeps gaps, and reuses the input vector (no allocation). |
| `bucketed_changes_match_a_full_scan_without_duplicate_slots` | 13244 | The bucketed (1 MiB buckets, `WATCH_BUCKET_SHIFT = 20`) lookup returns exactly the same slots as a brute-force scan, for every subset of change intervals over 12 boundary points (2,048 combinations), with no duplicates. |
| `spatial_watches_cover_boundaries_and_keep_shared_ranges_until_the_last_slot` | 13282 | Watches crossing a bucket edge and "large" watches (over 4 MiB) are found; a range shared by two slots stays until the last one leaves; empty structures are freed. |
| `watch_slots_preserve_order_and_release_the_tree_after_sharing` | 13311 | `WatchSlots` switches storage as it grows (up to 7 inline, 8 to 64 shared, more in a tree), keeps sorted order, ignores duplicates, and shrinks back to inline. |
| `changed_watches_match_a_full_scan_while_slots_move_between_ranges` | 13348 | Over five rounds of 80 slots moving between ranges, lookups always match a full scan and all indexes end empty. |
| `held_pick_keeps_its_span_and_skips_the_sweep_until_drain` | 13398 | A "held" pick (resource still in use) keeps its published span and is not re-inspected until it is resolved; then everything about it is removed. |
| `held_pick_replaced_when_slot_reused_before_next_pass` | 13425 | If a held slot is overwritten in the same batch, the new pick fully replaces the old one in every index. |
| `picks_cached_spans_skip_rebuild_on_unchanged_and_interior_updates` | 13441 | The published span list (an `Arc` shared with readers) is not rebuilt when an update leaves the overall span the same or shrinks an inner range, and is rebuilt when a span grows or a pick leaves. |
| `picks_cached_spans_match_recomputation_across_churn` | 13489 | 2,000 pseudo-random updates over 64 slots; the cached spans always match a recomputation. |
| `invalidating_spans_releases_the_cache_reference_but_preserves_active_readers` | 13521 | A reader holding the old span list still sees valid data; once it drops it, the removed copy is freed (no leak through the cache). |

### Tests in `mod lasts_tests` (lines 13535-13725)

| Test | Line | What it checks | Protects |
|---|---|---|---|
| `lasts_and_dirty_mask_separate_buffers_textures_and_openings` | 13542 | Each entry's "lasts" class (until buffers change, until textures change, until the list ends, until a heap "opening") is collected into a mask; a texture-only change does not dirty a table that only depends on buffers and lists. | `Counts::dirty_mask`, `Built::owe` |
| `only_transient_tables_retain_snapshots` | 13567 | Only transient (re-filled per use) tables keep per-entry record snapshots; persistent ones drop them; re-enabling gives zeroed records. | `Built::prepare_snapshots` (`draw.rs:11448`) |
| `built_pool_enforces_aggregate_budget` | 13582 | A recycled `Built` trims its vectors to about `BUILT_KEEP_BYTES` (4 KiB) each, and the pool keeps at most `BUILT_POOL_MOST` (16) boxes and `BUILT_POOL_BUDGET_BYTES` (256 KiB) in total, with exact byte accounting. | `BuiltPool` (`draw.rs:2368-2422`) |
| `incremental_owing_carry_and_dirty_mark_match_full_owe` | 13617 | The fast incremental way of keeping the "owed" bitset (carry unchanged entries, mark dirty classes, note new entries, two entries sharing a slot) always equals a full recomputation, including the case where a standing read cleared a shared bit. | `carry_entry`, `note_owed`, `mark_dirty_owed`, `mark_found` (`draw.rs:11474-11545`) |

### Tests in `mod promoted_stage_cache_tests` (lines 13727-14430)

The **promoted stage cache** remembers, per shader stage and pipeline, the final GPU addresses it bound last time, so an identical next bind is a replay instead of re-resolving every promoted view. It is on by default and turned off with `LARP_PROMOTED_STAGE_CACHE=0/off/false` (`draw.rs:1717-1720`, `opt_flag` at `draw.rs:262`). Helpers: `make_epoch` (13731) builds a fixed epoch; `insert_entry` (13745) inserts one SRV and one CBV; `hit` (13877); `bind` (13923) models one bind in draw order (lookup, else resolve and offer to the cache); `refused_then_published` (13952); `resolve_held` (14007).

| Test | Line | What it checks |
|---|---|---|
| `promoted_stage_cache_mru_replaces_lru_without_swapping` | 13770 | Each set has 2 ways; a third pipeline replaces the least recently used way in place; re-inserting a matching pipeline refreshes its own way. |
| `promoted_stage_cache_hit_ping_pong_and_root_invalidation` | 13804 | Undescribed tables are never cached; a redundant table set keeps the hit; a new fill or a refill of the same address (ring wrap) misses; replacing the root slot with a root view misses; a different pipeline pointer (protection against a reused stage address) or compute flag misses. |
| `transient_fill_through_an_alias_invalidates_the_original_slot` | 13884 | Filling the same table memory through another slot (graphics or compute) invalidates the cached entry. |
| `stage_move_between_stages_rejects_the_previous_binding` | 13897 | When descriptors are moved between staging areas, earlier entries no longer hit. |
| `refused_promoted_view_is_never_replayed_single` | 13988 | A view whose upload was refused (or whose resource is gone) is bound as null once and not cached; once published it is cached; the next bind replays it. |
| `refused_promoted_view_is_never_replayed_bundled` | 13995 | Same as above for a 3-view bundle, with the refusal at each position. |
| `placeholder_reuses_one_slot_per_list` | 14019 | A placeholder (stand-in while a texture loads) uses one descriptor slot per list for repeated binds and is never cached as steady. |
| `placeholder_retries_when_published_or_moved` | 14040 | A placeholder is retried after a publish or a stage move, taking a new slot, and becomes cached once the real texture is ready. |
| `bundle_with_placeholder_hits_bundle_cache` | 14071 | A bundle containing a placeholder reuses its bundle copy (no new slots), keys stay inline. |
| `bundle_keys_keep_eight_views_inline_and_preserve_larger_bundles` | 14102 | Bundle keys hold up to 8 views without heap allocation; 9 spill but still hit. |
| `constant_raw_srv_cache_follows_cbv_key` | 14120 | Raw-SRV copies of constant buffers get a new slot whenever the refresh, indirect epoch or stage sequence changes. |
| `transient_zero_is_not_steady_or_cached` | 14136 | When scratch is exhausted and the zero buffer is bound instead, it is not cached; a retry under the same epochs gets the real snapshot. |
| `same_shape_placeholder_is_replaced_on_the_next_bind` | 14163 | Both kinds of stand-in (neutral texture, shaped null) are replaced once the real view is published, and the real one is then replayed. |
| `described_null_stays_cacheable` | 14197 | A null view the title really asked for is steady and replayed. |
| `promoted_null_mark_only_clears` | 14214 | A described null keeps the steady flag; a missed one clears it; nothing sets it. |
| `pending_stage_keeps_srv_and_cbv_split` | 14228 | SRV/table args and CBV args are counted separately and one unsteady arg makes the stage unsteady. |
| `finish_refuses_changed_texture_writes_or_stage_moves` | 14239 | An entry is not stored if texture writes or stage moves happened during resolution. |
| `first_raw_buffer_bind_skips_stage_cache_but_keeps_the_list_slot` | 14254 | The first raw-buffer bind is not steady (not stage-cached) but its per-list slot is kept and steady from then on. |
| `direct_create_cbv_invalidates_persistent_promoted_entry` | 14275 | Rewriting a persistent table's descriptor with `CreateConstantBufferView` makes the cached entry miss. Runs itself in a child process (see below). |
| `promoted_stage_cache_invalidates_on_write_texture_and_all_epochs_read_write_read` | 14309 | Re-creates a v0.7.3 bug pattern (read, GPU write, read): any GPU write must make the cache miss, and each of the 8 epoch parts (texture writes, refresh, stage seq, stage moved, objects emptied, live serial, heap key, list id) invalidates on its own. |
| `promoted_stage_cache_invalidates_on_tables_done_clear_reset_and_gen_wrap` | 14368 | `tables_done`, `reset`, `clear` and a generation counter wrap past `u32::MAX` all drop the cache plus the placeholder and constant raw-SRV maps. |

### Special tests

- `promoted_constants_after_unrelated_barrier_reuse_cpu_scratch` (`draw.rs:12133-12170`) is `#[cfg(windows)]` and `#[ignore]`: it needs a real D3D12 device from `crate::host::host()` and registers memory in the global shadow registry.
- Two tests (`draw.rs:12258`, `12275`) compile only with the `diagnostics` cargo feature (defined in `crates/larp-gpu/Cargo.toml`).
- `direct_create_cbv_invalidates_persistent_promoted_entry` (`draw.rs:14275-14306`) relaunches the test binary with `--exact <test name>` and env var `TEST_DIRECT_CBV_CHILD=1`, because persistent-table discovery (`crate::tablefill::persistent_tables`) is process-wide and one-shot. It uses the thread name as the test name, which matches the standard test harness.

## File by file
- **`crates/larp-gpu/src/draw.rs` lines 12030-14430**: the four test modules above. `tests` covers counters, promoted caches, snapshots, upload-refusal handling, slot batches, fixed-function equality, replay flags, placement slabs and table binding; `picks_tests` the memory-watch index; `lasts_tests` validity classes, owed bitsets and the `BuiltPool` budget; `promoted_stage_cache_tests` the stage cache, placeholders and bundles.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `make_epoch` | `draw.rs:13731` | Fixed `PromotedStageEpoch` for cache tests |
| `insert_entry` | `draw.rs:13745` | Snapshots table slot and stores one SRV + one CBV in the stage cache |
| `bind` (test helper) | `draw.rs:13923` | Models one bind: replay on hit, else resolve and offer to the cache |
| `refused_then_published` | `draw.rs:13952` | Shared body for the refused-view tests (single and bundled) |
| `resolve_held` | `draw.rs:14007` | Simulates a placeholder bind without a device |
| `snap_sorted`, `expected_from_slots` | `draw.rs:13203`, `13210` | Compare cached spans to a brute-force recomputation |
| `MockArena` | `draw.rs:12891` | Fake GPU upload arena for slab tests |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `TEST_DIRECT_CBV_CHILD` | unset | Test-only: marks the child process of `direct_create_cbv_invalidates_persistent_promoted_entry` | `draw.rs:14278-14284` |
| `LARP_PROMOTED_STAGE_CACHE` | on | Not set by any test; all cache tests call the cache directly, so the off path is untested | `draw.rs:1717-1720` |
| cargo feature `diagnostics` | off | Enables the two preparation-failure counter tests | `draw.rs:12258`, `12275` |

## Log messages
None. Tests write nothing to launcher.log.

## How to run them
From `C:\Users\tyler\Documents\overproof`:
- All draw tests: `cargo test -p larp-gpu --lib draw::`
- One module: `cargo test -p larp-gpu --lib draw::picks_tests`
- One test: `cargo test -p larp-gpu --lib world_draws_track_continuous_frames`
- With the diagnostics-only tests: `cargo test -p larp-gpu --lib --features diagnostics draw::tests::preparation`
- The ignored device test (needs a working D3D12 GPU): `cargo test -p larp-gpu --lib promoted_constants_after_unrelated_barrier -- --ignored`

The crate depends on the `windows` crate and builds a C++ allocator (`d3d12ma`) in `build.rs`; whether it builds or tests off Windows is **(unsure)**; treat these as Windows-only. Whether `direct_create_cbv_invalidates_persistent_promoted_entry` works under `cargo nextest` (different process and thread naming) is **(unsure)**.

## Performance
Not relevant at runtime (test-only). The tests are fast: no device, no files; the biggest are the 2,048-combination bucket test and the 2,000-step churn test.

## Risks, bugs and oddities
- **Shared global state between parallel tests.** `placeholder_retries_when_published_or_moved` (`draw.rs:14053`) and `same_shape_placeholder_is_replaced_on_the_next_bind` (`draw.rs:14189`) call `crate::descriptor::stage::note_published()`, which changes a process-wide counter. Cargo runs tests in parallel threads, so a test that reads `stage::moved()` or the publish counter at the same moment (for example `stage_move_between_stages_rejects_the_previous_binding`, `draw.rs:13903`) could in theory flake. The authors clearly know (comments at 13900 and 14276). Confidence: low to medium.
- `forgetting_a_heap_drops_only_that_heaps_picks` (`draw.rs:12586`) uses the real global `HEAP_PICKS` map; safe only because its keys (`usize::MAX - 1/-2`) cannot be real heap addresses. Confidence: high that it is fine.
- The only test that touches the GPU-memory path for promoted constants is `#[ignore]`d, so it never runs in a normal `cargo test`. Confidence: high.
- Many tests assert exact internal numbers (slot 41, chunk 0x2000, offsets), so harmless refactors break them; that is the price of their precision. Confidence: high.
- `promoted_stage_cache_tests` call the cache methods directly, so they pass even if the cache is disabled or wired wrongly in `bind`. Confidence: high.

## Test gaps (important behaviour with no test)
1. **The draw path itself**: `State::bind` (`draw.rs:5448-6149`), `draw`, `draw_indexed`, `rectangles` (`draw.rs:10511-10777`), `execute_indirect` (`draw.rs:10785-11110`), `dispatch`, `dispatch_mesh` are never exercised. A wrong resource state or missed barrier there is what causes flicker, black frames or device removal.
2. **Water** (`draw/water.rs`), `heap_buffers`/`view_shifts` (`draw.rs:6267-6592`), `input_buffers` (`draw.rs:5298`), `targets_used`/`check_targets` and `flush_replay` have no tests.
3. **Disabled-optimization paths**: nothing runs with `LARP_PROMOTED_STAGE_CACHE=0`, so a user turning it off to work around a bug would run an untested path.
4. No performance or allocation tests: nothing guards the per-draw CPU cost or that hot caches stay allocation-free (except `bundle_keys..._inline` and the `BuiltPool` budget).
5. Capture/diagnostic text builders (`op_text`, `where_text`, `bytes_of`, `draw.rs:6957-7614`) are untested.

## How it could be improved
1. **Add a recorded-frame replay test** that feeds a short captured command stream through `bind`/`draw` against WARP (Microsoft's software D3D12 device) and compares bound descriptors and barriers. **[stability] [stutter]** Impact high, effort large.
2. **Run the cache tests twice, with `LARP_PROMOTED_STAGE_CACHE` on and off**, or add one bind-level test that checks the same addresses come out either way. **[stability]** Impact medium, effort small.
3. **Serialize tests that touch global descriptor counters** (`note_published`, `stage::moved`), for example with a shared test mutex, to remove the flakiness risk. **[maintainability]** Impact low, effort small.
4. **Add a counting-allocator test** that runs a typical warm bind sequence and asserts zero heap allocations, guarding the CPU cost that matters on the 6-core 5600G. **[low-end] [stutter]** Impact medium, effort medium.
5. **Enable the ignored device test in a Windows CI job** with WARP so the promoted-constant upload path runs regularly. **[stability]** Impact medium, effort small to medium.
6. **Add `resolve_indexed`-style pure tests for `water.rs` and the rectangle expansion**, which are console-specific paths where visual bugs would show up. **[visual]** Impact low to medium, effort small.

## Related
- [[larp-gpu - draw (overview)]]
- [[larp-gpu - draw (state, statistics and shadow lookup)]]
- [[larp-gpu - draw (promoted stage cache and placement slabs)]]
- [[larp-gpu - draw (descriptor walk bookkeeping, counters and heap picks)]]
- [[larp-gpu - draw (root arguments, state setters and replay)]]
- [[larp-gpu - draw (bind)]]
- [[larp-gpu - draw (dispatch and capture text)]]
- [[larp-gpu - draw (promoted views and bundles)]]
- [[larp-gpu - draw (descriptor table building)]]
- [[larp-gpu - draw (draw calls, indirect and fixed-function state)]]
