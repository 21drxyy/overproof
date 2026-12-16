---
crate: larp-game
files:
  - crates/larp-game/src/early_pipelines/b99f876b74d4a77f.txt (1981 lines)
lines: 1981
tags: [audit, audit/larp-game, topic/pipelines, topic/stutter]
aliases: [early pipelines, early_pipelines, pipeline prewarm list, PSO warm list, shader stutter seed list, b99f876b74d4a77f.txt]
---
# The early pipeline list (a stutter fix that is not wired up)

**In one paragraph:** This text file lists 1,970 "pipeline keys" for game build 1.0.2.1. A pipeline (a PSO, the bundle of shaders and settings the GPU needs before it can draw something) takes time to compile; compiling one the moment the game first needs it causes a hitch. The file's header says these are the keys both of two cold runs (empty shader cache) asked for, from the loading screen to a few minutes into the first mission, so a first run could start compiling them **while the game is still loading**. However, **no code in the repository reads this file**: the header names a module `larp_game::early_pipelines` that does not exist in `lib.rs`, and a search of the whole repo for the module name or file name finds nothing else. As shipped, it does nothing.

## At a glance
| | |
|---|---|
| Job | Seed list of pipeline keys to prewarm on a first run |
| Runs on | Nothing (not compiled in) |
| Hot path? | No |
| Depends on | Key format from `larp-gpu` `pipeline/make.rs` `Pending::new` (per the header) |
| Used by | Nobody (orphaned) |

## How it works
- Lines 1-11 are `#` comments (`crates/larp-game/src/early_pipelines/b99f876b74d4a77f.txt:1-11`). A key is BLAKE3 of the stage names and the BLAKE3 identities of the shader containers, plus the graphics state the game describes; no byte of the game is in it. Two cold runs asked for 2,118 and 1,995 keys, 1,970 in both. A key that no longer matches (if what makes a key changes) is not used, and once a cache writes its own early list that one is used instead (lines 10-11).
- Lines 12-1981: one key per line, 32 lowercase hex characters (128 bits). Verified by script: 1,970 keys, all 32-hex, all unique, sorted ascending, first `0002de32eb160820dc1658b25b67dd56`, last `ffa38509a02a22eeba3ca760ce27c218`.
- The header's "a cache's own early list" suggests `larp-gpu`'s pipeline cache may keep its own list after a first run (**unsure**: not checked in this audit; see [[larp-gpu - pipeline make]]).

## File by file
- `crates/larp-game/src/early_pipelines/b99f876b74d4a77f.txt`: 11 header lines + 1,970 keys. Named by the first 16 hex digits of the build's BLAKE3.

## Key types and functions
None (data file).

## Settings and environment variables
None.

## Log messages
None.

## Performance
Potentially large for **first-run stutter**: 1,970 pipelines compiled during loading instead of during play. On a 6-core CPU those compiles compete with gameplay threads if done late, so doing them on the loading screen is a clear win. After the first run the cache usually covers them anyway.

## Risks, bugs and oddities
1. **Orphaned** (high confidence): referenced by no `mod`, `include_str!`, build script or path in the repo (grep for `early_pipelines`, the file name, and `early list` across all code). Either the loader was removed in the fork or never merged.
2. **Key format coupling** (medium): any change to how `larp-gpu` builds keys silently invalidates the whole list (by design they are then ignored).
3. **Only covers the first minutes of the first mission** (medium): open-world driving pipelines are not in it.

## How it could be improved
1. **Wire it in** [stutter]: impact high on first runs, effort medium. Add `pub mod early_pipelines` with an `include_str!` of this file keyed by build, and have the pipeline cache queue these keys at low priority during the loading screen (there is a natural point: `render_phases_create` in [[larp-game - hooks (per-build hook table)]]).
2. **Extend the list with an open-world drive** [stutter] [pop-in]: impact medium, effort small. Record keys from a cold run that drives across the city and merge.
3. **Write a per-user early list after every session** [stutter]: impact medium, effort medium, if the cache does not already (unsure).

## Related
- [[larp-game - overview (crate, build identity, SGD5)]]
- [[larp-game - hooks (per-build hook table)]]
- [[larp-gpu - pipeline make]]
