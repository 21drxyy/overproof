---
crate: larp (apps/larp)
files:
  - apps/larp/src/agility.rs (31 lines)
  - apps/larp/src/gi_ultra.rs (96 lines)
lines: 127
tags: [audit, audit/apps-larp, topic/d3d12-runtime, topic/ray-tracing, topic/reflections]
aliases: [Agility SDK, D3D12SDKVersion, D3D12SDKPath, D3D12 folder, D3D12Core.dll, ID3D12Device15, Ultra GI, gi_ultra, reflection ranges, Ultra reflections fix]
---
# Agility SDK exports and the Ultra GI range fix

**In one paragraph:** Two small start-up pieces. `agility.rs` tells Windows' D3D12 loader to use the newer Direct3D 12 runtime shipped in the `D3D12\` folder beside `vodka.exe` (the "Agility SDK") instead of the one built into Windows, because Overproof needs features the Windows 11 24H2 runtime does not have. `gi_ultra.rs` fixes a table in the game's executable (in memory only) where the unused "Ultra" global-illumination/reflection preset ships with ranges of zero length, which would divide by zero.

## At a glance
| | |
|---|---|
| Job | Pick the D3D12 runtime; repair the Ultra GI table |
| Runs on | Agility: read by the D3D12 loader when the device is created. GI fix: main thread once (`run.rs:37-46`) |
| Hot path? | No |
| Depends on | `build.rs` (exports the symbols), [[larp-loader - loader]] (prepared image) |
| Used by | [[larp-gpu - host]] (device creation), [[apps-larp - how vodka.exe starts and runs the game]] |

## How it works
### Agility SDK (`agility.rs`)
- Exports `D3D12SDKVersion = 620` (package `Microsoft.Direct3D.D3D12` 1.620.2) and `D3D12SDKPath = ".\D3D12\"` as data symbols (`agility.rs:16-31`). `build.rs:36-39` adds `/EXPORT:...,DATA` link arguments on MSVC.
- The layer needs it for buffer views by byte offset (`ID3D12Device15`, `agility.rs:7-9`).
- **If the exports exist but the `D3D12\` folder (with `D3D12Core.dll`, `d3d12SDKLayers.dll`) is missing, no D3D12 device is created** (`agility.rs:11-14`). That is the first thing to check when the game fails with a device error. vkd3d-proton (Linux) ignores both exports.

### Ultra GI ranges (`gi_ultra.rs`)
- Only for retail 1.0.2.1 (`gi_ultra.rs:6`); table at RVA `0x06B4D760`, 4 rows of 0x100 bytes (`gi_ultra.rs:7-9`). Each row has three ranges at `+0x80`, `+0x90`, `+0xA0`, four floats each (`gi_ultra.rs:10`).
- Each frame reset the game computes `1 / (end - start)` of each range; the Ultra row (row 3) ships as `[1,1,1,1]`, so the lengths are 0 (`gi_ultra.rs:3-4`, `11-16`).
- `repair` (`gi_ultra.rs:20-39`) checks all twelve entries are exactly the shipped values, then copies row 1's three ranges (`[0.75, 1.0, 0.75, 0.75]`, length 0.25) into row 3. Ultra's resolution and ray count are untouched. The comment calls row 1 the console's "Medium" ranges (row-to-preset mapping **(unsure)**).
- `run.rs` finds the table's file offsets in the *prepared copy* and only changes that (`run.rs:35-46`).

## File by file
- **`apps/larp/src/agility.rs`** — the two exported statics and the `Path` wrapper (raw pointer marked `Sync`). No tests.
- **`apps/larp/src/gi_ultra.rs`** — constants, `repair`. Included as `run::gi_ultra` via `#[path]` (`run.rs:7-8`). Tests (`gi_ultra.rs:41-96`): only the three empty Ultra ranges change and each gets reciprocal 4; a second repair refuses (table no longer matches) and changes nothing; a truncated or altered table is left intact.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `D3D12SDKVersion`, `D3D12SDKPath` | `agility.rs:20`, `31` | Agility SDK selection |
| `gi_ultra::repair` | `gi_ultra.rs:20` | Fix Ultra GI ranges |

## Settings and environment variables
None. (The Agility version is a compile-time constant; the GI fix is automatic on 1.0.2.1.)

## Log messages
| Message | Meaning |
|---|---|
| `reflections: restored finite Ultra GI ranges in the prepared image` | Fix applied |
| `reflections: unrecognized GI table, leaving ranges unchanged` | Table differs; Ultra GI may misbehave |

## Performance
None at run time. Choosing the Ultra GI preset (now usable) costs GPU time; on an RTX 2070 it is not recommended.

## Risks, bugs and oddities
1. A missing or wrong-version `D3D12\` folder means no device at all, with an error far from this file. Confidence high.
2. Ultra now uses Medium's ranges, not "real" Ultra ranges — they were never shipped. Confidence high.

## How it could be improved
1. **[stability]** At start-up, check that `D3D12\D3D12Core.dll` exists beside `vodka.exe` and print a clear message if not. Impact medium (support), effort small.
2. **[low-end]** None needed for the GI fix; just keep GI below Ultra on 8 GB cards.

## Related
- [[apps-larp - build script and replacement shaders]] (exports)
- [[apps-larp - how vodka.exe starts and runs the game]]
- [[larp-gpu - host]]
