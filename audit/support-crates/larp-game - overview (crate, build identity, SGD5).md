---
crate: larp-game
files:
  - crates/larp-game/Cargo.toml (23 lines)
  - crates/larp-game/src/lib.rs (109 lines)
  - crates/larp-game/src/sgd5.rs (195 lines)
lines: 327
tags: [audit, audit/larp-game, topic/build-identity, topic/denoisers, topic/shader-files]
aliases: [larp-game, KNOWN_BUILDS, identify, CodePatch, denoiser patches, LARP_TITLE_DENOISERS, SGD5, shader file reader, game build 1.0.2.1, BLAKE3 build hash]
---
# larp-game: build identity, denoiser patches and the SGD5 shader file reader

**In one paragraph:** `larp-game` is the crate that holds everything specific to the one game build Overproof supports (Series X 1.0.2.1). It is almost entirely *data*: where functions and globals sit inside the game's executable, what their first bytes must be, and what to write over them. This note covers the crate's root: how the game build is recognised (by the BLAKE3 hash of its executable), the small list of optional "denoiser" byte patches, and a reader for the game's `SGD5` shader archive. The big tables live in their own notes: [[larp-game - hooks (per-build hook table)]], [[larp-game - settings (every player setting)]], [[larp-game - mips and subrender tables]], the button prompts ([[larp-game - button prompts (icon movie redraw)]], [[larp-game - prompts hook, fonts and PlayStation drawing]]) and [[larp-game - early pipeline list (orphaned)]].

## At a glance
| | |
|---|---|
| Job | Recognise the game build; list the optional reflection/GI denoiser patches; find and unpack shader containers in SGD5 files |
| Runs on | `identify` once at start; SGD5 decoding on whatever thread scans shader files (shader preparation) |
| Hot path? | No for identity. SGD5 `unpacked` runs while shaders are prepared (load time) |
| Depends on | `memchr`, `zlib-rs`, `larp-core`, `larp-formats`; Windows only: `thiserror`, `tracing`, `larp-loader`, `windows-sys` (GDI) |
| Used by | `apps/larp/src/run.rs` (denoiser patches), shader discovery in `apps/larp` (**unsure** exact SGD5 caller), every module that looks up the hook tables |

## How it works

### 1. Crate setup
`Cargo.toml` describes the crate as "Everything specific to the title: its containers, build identities, patches" (`crates/larp-game/Cargo.toml:3`). On Windows it also pulls `larp-loader` (detours, image access) and `windows-sys` with the GDI feature, needed only by the key-cap font reader (`Cargo.toml:16-20`). Modules: `hooks`, `mips`, `prompts`, `settings`, `sgd5`, `subrender` (`crates/larp-game/src/lib.rs:5-10`). Note there is **no `early_pipelines` module** even though a data file for it exists (see [[larp-game - early pipeline list (orphaned)]]).

### 2. Recognising the game build
`KnownBuild` (`lib.rs:23-34`) holds a label, the BLAKE3 hex hash of the original executable, the offsets the button-prompt hook needs, and two lists of `CodePatch`. A `CodePatch` (`lib.rs:14-19`) is a name, an RVA (offset in the loaded image), the bytes expected there and the same number of bytes to write.

`KNOWN_BUILDS` has exactly one entry: label "Series X 1.0.2.1", BLAKE3 `b99f876b74d4a77f03af5f878223b27bd647b5c35a79d5decd9f716504239e93` (`lib.rs:37-39`). `identify(hash)` finds it, case-insensitively (`lib.rs:90-94`).

Prompt hook offsets for this build (`lib.rs:40-46`): movie address builder pointer at 0x62F3388, string assign at 0xEBBA60, `ApplicationDomain.getDefinition` at 0x58F2B90 whose entry must be `push rsi; push rdi; push rbx; sub rsp,0x60`.

### 3. The denoiser patches (all opt-in)
These change how the game cleans up noisy ray-traced reflections and global illumination (GI). "Denoiser" = a filter that blurs and averages a noisy ray-traced image over space (spatial) and over previous frames (temporal/history).

| List | Name | RVA | Expect | Write | Effect |
|---|---|---|---|---|---|
| filters | reflections: spatial filter off | 0x15EB674 | `0F 97 05 dd 28 56 05` (seta [rip+..]) | `C6 05 dd 28 56 05 00` (mov byte [rip+..],0) | Forces the reflection spatial-filter flag to 0 (`lib.rs:48-53`) |
| filters | reflections: blur count 0 | 0x1EED726 | `8B 8D 38 01 00 00` (mov ecx,[rbp+138h]) | `31 C9` + 4-byte nop | Blur pass count becomes 0 (`lib.rs:54-59`) |
| histories | reflections: history length 1 | 0x358E470 | `8B 0D ...` (mov ecx,[rip+..]) | `B9 01 00 00 00 90` (mov ecx,1) | Temporal history of reflections = 1 frame (`lib.rs:63-67`) |
| histories | reflections: history length 1 (second) | 0x358E486 | `8B 35 ...` | `BE 01 00 00 00 90` (mov esi,1) | Same, second read (`lib.rs:68-73`) |
| histories | reflections: camera cut each frame | 0x22AF09 | `0F 84 03 01 00 00` (je) | 6-byte nop | Treats every frame as a camera cut, so history is thrown away (`lib.rs:74-79`) |
| histories | GI: camera cut each frame | 0x22A3E9 | `0F 44 D1` (cmove) | 3-byte nop | Same for GI history (`lib.rs:80-85`) |

They are **not applied by default**. `apps/larp/src/run.rs:466-497` (`apply_denoiser_patches`) reads `LARP_TITLE_DENOISERS`: `0` applies both lists, `reflections` applies only the filter list, anything else applies none. The comment there says disabling the reflection spatial filters caused red/salmon car-window reflection artifacts and 16-34% GPU regressions in reflective scenes (PR #930 A/B). So **with Ray Reconstruction on, the game's own denoisers still run as well**, and RR's cost is added on top.

The test `denoiser_patches_match_lengths` checks every patch writes something and expect/write lengths match (`lib.rs:100-108`).

### 4. SGD5: the game's shader file
`SGD5` is the engine's shader archive. Each record holds one shader container compressed with raw deflate (`crates/larp-game/src/sgd5.rs:1-8`). The header tables are not decoded, so records are found by scanning for the 4-byte marker `E7 DC 0D 00` and cross-checking sizes.

Record layout (`sgd5.rs:5-7`): name length byte, name, NUL, kind byte, u32 `n`, marker, u32 `n` again, u32 unpacked size, `n-12` bytes of deflate.

- `is_sgd5(file)`: true if the bytes `SGD5` appear anywhere (`sgd5.rs:90-92`).
- `records(file)`: every marker, kept if the header checks pass (`sgd5.rs:95-97`). `header` requires both copies of `n` to match, `n >= 12`, the marker at offset >= 6, and unpacked size <= 64 MiB (`MAX_UNPACKED`, `sgd5.rs:13`, `120-131`).
- `Record.name`: the printable name before the NUL, for example `PS_<name>_<hash>_Wrapped` (`sgd5.rs:19-21`, `146-155`); handles names of 32+ characters whose length byte is itself printable.
- `Record.kind`: unknown meaning; seen 0x32 most shaders, 0x41 mesh shaders and some materials, 0x3C compute, 0x40, 0x42 (`sgd5.rs:22-24`).
- `unpack()` inflates with zlib-rs. It grows the output buffer carefully (first guess `min(unpacked, packed*4 or 4096)`, then doubling but never past the declared size), because "the preparation queue charges capacity, not length" (`sgd5.rs:52-63`). It only accepts a stream that ends exactly at the declared size (`sgd5.rs:39-50`, `74-77`).
- `unpacked(file)`: decodes all records in order, reusing one decoder allocation but resetting it between records so a corrupt stream cannot leak its dictionary into the next (`sgd5.rs:99-109`).
- `record_headers(file)`: just (offset, size) pairs, for scanning a window whose bodies may run past its end (`sgd5.rs:111-118`).

The test builds a fake file with good, corrupt, truncated, empty and preset-dictionary records and checks only the three valid ones decode, and that the first buffer's capacity stays under 16 KiB (`sgd5.rs:171-194`).

## File by file
- `crates/larp-game/Cargo.toml`: crate metadata and dependencies; GDI feature is for prompt fonts.
- `crates/larp-game/src/lib.rs`: module list, `CodePatch`, `KnownBuild`, `KNOWN_BUILDS` (one build), `identify`, one length test.
- `crates/larp-game/src/sgd5.rs`: SGD5 record finder and deflate unpacker with one test.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `CodePatch` | `lib.rs:14` | name, rva, expect, write |
| `KnownBuild` | `lib.rs:23` | Build label, hash, prompt offsets, denoiser patches |
| `KNOWN_BUILDS` | `lib.rs:37` | The one supported build (1.0.2.1) |
| `identify` | `lib.rs:90` | Build by BLAKE3 hash |
| `sgd5::records` | `sgd5.rs:95` | Find records by marker |
| `sgd5::unpacked` | `sgd5.rs:101` | Decode every valid record |
| `Record::unpack` | `sgd5.rs:31` | Inflate one container |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| LARP_TITLE_DENOISERS | unset (no patches) | `0` = all 6 patches; `reflections` = only the 2 filter patches | `apps/larp/src/run.rs:470` (data from `lib.rs:47-86`) |
| MAX_UNPACKED | 64 MiB | Largest shader container accepted | `sgd5.rs:13` |

## Log messages
None in these files. The denoiser caller prints `dlss ... patched N title denoiser site(s)` and warns `denoiser patch skipped` (`apps/larp/src/run.rs:490-495`).

## Performance
- SGD5 scanning is `memchr`-accelerated (`memmem::find_iter`) and decoding reuses one inflate state, so load-time cost is mostly the inflate itself. Peak memory per record is bounded by its declared size.
- The denoiser patches matter for the GPU: with RR on and no patches, the owner pays for the game's reflection/GI denoisers **and** DLSS RR.

## Risks, bugs and oddities
1. **Doc comment says "reflection and shadow denoisers"** (`lib.rs:30`) but both filter patches are reflection-only; no shadow denoiser is touched (high).
2. **Only one build** (high): any game update makes `identify` return `None` and every per-build table in this crate unusable. That is by design but it is the main fragility.
3. **SGD5 marker scan can, in theory, hit a false marker inside compressed data** (low): the double `n` check and the full inflate-to-exact-size check make a false positive extremely unlikely.
4. **`is_sgd5` searches the whole file** for "SGD5" (low): on a big non-SGD5 file that is a full scan, but it is fast.

## How it could be improved
1. **Make "RR on" imply a cheaper game denoiser on low-end cards** [low-end] [visual]: impact high, effort medium. Today RR stacks on top of the game's filters. Measure `LARP_TITLE_DENOISERS=reflections` with RR on at 1080p on an RTX 2070; if the salmon-window artifact can be fixed (or limited to one patch), you could save several ms. If not, recommend RR off on 20-series cards.
2. **GI history patch as a test toggle for grainy lighting** [visual]: impact medium, effort small. The grain while turning is a temporal-history problem; the GI "camera cut each frame" patch makes it worse, never better. Do not enable `LARP_TITLE_DENOISERS=0` on the owner's PC.
3. **Wire up the early pipeline list** [stutter]: impact high, effort medium. See [[larp-game - early pipeline list (orphaned)]].
4. **Fix the doc comment** [maintainability]: impact low, effort small.

## Related
- [[larp-game - hooks (per-build hook table)]]
- [[larp-game - settings (every player setting)]]
- [[larp-game - mips and subrender tables]]
- [[larp-game - early pipeline list (orphaned)]]
- [[larp-gpu - dlss]]
