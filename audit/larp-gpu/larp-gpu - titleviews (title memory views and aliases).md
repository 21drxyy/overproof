---
crate: larp-gpu
files:
  - crates/larp-gpu/src/titleviews.rs (856 lines)
lines: 856
tags: [audit, audit/larp-gpu, topic/memory, topic/write-guards]
aliases: [title memory views, xmem views, physical page views, memory aliases, aliases_of_block, aliases_of_range, shown, title_memory_view, views_gone, ShownCache, seqlock, Bink video planes, write guards]
---
# Title memory views: which addresses show the same physical memory

**In one paragraph:** The console lets a game map the same physical memory pages at more than one virtual address (for example video frames from the Bink player). Overproof's memory runtime (`larp_hle` xmem) does the same with Windows sections, and tells this file every mapping. This file answers two questions fast: "is this address range mapped right now?" (`shown`, used to read game memory in place safely) and "which other addresses show the same bytes as this block?" (`aliases_of_block` / `aliases_of_range`, used by the write guards in `crate::watch` so a write through one address marks the other addresses as changed too). Adapted from larpcity/larp#1260.

## At a glance
| | |
|---|---|
| Job | Index the runtime's memory mappings by address and by section; answer coverage and alias queries |
| Runs on | Whatever thread maps memory (writes); copy and guard code on any thread (reads) |
| Hot path? | `shown` yes (every in-place read check) and lock-free in the common case; alias queries at guard time |
| Depends on | `crate::watch` (write guards) |
| Used by | `larp_hle` xmem via `title_memory_view`, `crate::title_memory_remapped` -> `views_gone`, `crate::safecopy::read` -> `shown`, `crate::watch` -> aliases |

## How it works
- **Data** (`Views`, `crates/larp-gpu/src/titleviews.rs:219-229`): views by address (length, section handle, offset), coalesced mapped spans, and per section a `SectionIndex` of block-aligned views (block = 64 KiB, `ALIAS_BLOCK`, `:18`) bucketed by power-of-two size class (`:42-140`). Views not aligned to 64 KiB are only counted (`unindexed`).
- **Mapping** (`title_memory_view`, `:473-489`): inserts or replaces the view (`insert_view`, `:303-320`), joins adjacent spans (`add_span`, `:275-285`), republishes the span cache, and if the section now has overlapping or unaligned views tells `crate::watch::views_mapped` (outside the lock).
- **Unmapping** (`views_gone`, `:494-503`): removes every view touching the range, even one that starts before it (`remove_views`, `:323-341`), splitting spans (`retire`, `:288-300`).
- **Coverage check** (`shown`, `:509-516`): first a lock-free seqlock cache of up to 64 spans (`ShownCache`, `:154-217`; binary search, retry on a concurrent write); if more than 64 spans exist or a writer is active, falls back to the RwLock.
- **Aliases** (`aliases_of_block`, `:350-368`; `aliases_of_range`, `:370-440`): find the view holding the block, convert to a section block, and list other views of the same section block. Sections with no overlap and no unaligned views answer nothing immediately. A range is answered with one look at the views, `fewer_than` limits results per block.
- `HAS_VIEWS` (`:233`) short-circuits everything when nothing is mapped.

## File by file
- **`titleviews.rs`**: the index, the span cache and the public functions. Tests: a range gives what its blocks give; no aliases where no view; a randomized-style grid of cuts, joins and address reuse against a brute-force model; a timing test of 28,000 views (ignored); overlapping size classes, duplicates and retirement; partial views keep guard notifications; fragmented snapshots fall back then recover; concurrent publications never bridge a gap.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `title_memory_view` | `titleviews.rs:473` | Runtime mapped a range of a section |
| `views_gone` | `titleviews.rs:494` | A mapped range went away |
| `shown` | `titleviews.rs:509` | Is every byte of a range mapped now |
| `aliases_of_block` / `aliases_of_range` | `titleviews.rs:445`, `:456` | Other addresses showing the same bytes |
| `SectionIndex` | `titleviews.rs:44` | Per-section block index by size class |
| `ShownCache` | `titleviews.rs:155` | Lock-free span snapshot |

## Settings and environment variables
None. Constants: `ALIAS_BLOCK` 64 KiB (`:18`), `SHOWN_INLINE` 64 spans (`:22`).

## Log messages
None.

## Performance
- `shown` is lock-free while there are at most 64 contiguous mapped spans; the comment notes hundreds of 4 MiB views across 6.1 GiB coalesce into a handful (`:144-147`). Beyond 64 spans every check takes the read lock.
- Mapping changes take the write lock and republish the cache; in game, about 28,000 views were measured at a frame reset (`:685-687`), so a reset does real CPU work but only at resets.
- Alias queries are skipped entirely for sections without overlapping views.

## Risks, bugs and oddities
- `retire` uses `unwrap()` on the views and spans maps (`:289`, `:292`); an inconsistent state would panic. The tests suggest the maps stay consistent. Confidence low.
- `shown` is only valid while the caller blocks mapping changes (`:506-508`); misuse could read unmapped memory. Confidence low (documented contract).
- Partial cuts drop whole views until the runtime re-announces the surviving pieces (test comment `:614-615`), so for a moment parts of memory read as "not shown" and take the slower copy path.

## How it could be improved
1. **Raise `SHOWN_INLINE` or fall back per lookup** [stutter]: if the span count goes above 64 during play, every in-place read takes the RwLock; a larger inline array (for example 256) keeps it lock-free. Impact low, effort small.
2. **Replace `unwrap()` in `retire` with a logged recovery** [stability]. Impact low, effort small.

## Related
- [[larp-gpu - watch]] (write guards), [[larp-gpu - safecopy]], [[larp-hle - xmem]]
