---
crate: larp-formats
files:
  - crates/larp-formats/src/bcpack.rs (111 lines)
  - crates/larp-formats/src/bcpack/parity.rs (406 lines)
  - crates/larp-formats/src/bcpack/bcpack-tables.bin (77982 bytes, binary)
  - crates/larp-formats/.gitattributes (3 lines)
lines: 520
tags: [audit, audit/larp-formats, topic/textures, topic/bcpack, topic/directstorage, topic/streaming]
aliases: [BCPack, bcpack decode, fast-bcpack, fast_bcpack, BCPackDecompress, DirectStorage texture decompression, LARP_BCPACK_OLD_BC7, decoded-texture store identity, bcpack tables]
---
# BCPack: unpacking the console's compressed textures

**In one paragraph:** On Xbox Series, game textures on disk are BC1-BC7 compressed blocks (the normal GPU texture compression PC games use too) that have been squeezed a second time with **BCPack**, a lossless packer the console's DirectStorage hardware unpacks for free. A PC has no such hardware, so VODKA unpacks BCPack on the CPU whenever the game streams a texture in. This module is the thin entry point: it hands the work to an external crate, **fast-bcpack 0.2.0** (by Sergey Aksenov, `vodka#470`), adds one compatibility fix, and publishes an "identity" that the decoded-texture disk store uses to know when its cached results are still valid. The old in-tree decoder (`bcpack/bcpack.rs`) is kept frozen as the test oracle; see [[larp-formats - BCPack reference decoder]].

## At a glance
| | |
|---|---|
| Job | Decode a BCPack stream into BC1/3/4/5/6H/7 blocks; parse the format's constant tables; expose the cache identity. |
| Runs on | DirectStorage worker threads in larp-hle (`crates/larp-hle/src/modules/dstorage.rs:1693-1697`), one call per packed request. |
| Hot path? | Yes during texture streaming: every BCPack-compressed read passes through `decode`. Its speed decides how fast textures arrive, which affects pop-in. |
| Depends on | `fast-bcpack = "=0.2.0"` (workspace `Cargo.toml:30`, an external crate not audited here). |
| Used by | [[larp-hle - dstorage]] (`dstorage.rs:34`, `dstorage.rs:1695`), [[larp-hle - dstorage store]] (`crates/larp-hle/src/modules/dstorage/store.rs:271-276` and `:1313-1317` hash `IDENTITY` and `old_bc7_reading()`). |

## How it works

### Decoding (`decode`, `bcpack.rs:53-60`)
1. The caller passes the BC number (1, 3, 4, 5, 6 or 7), the packed bytes, and an output slice whose length says how many blocks to produce. Extra input bytes after the stream are ignored (`bcpack.rs:52`).
2. It calls `fast_bcpack::decode` (`bcpack.rs:54`).
3. If that fails **for BC6H or BC7 only**, and the output is a whole number of 16-byte blocks, it retries through `decode_controls` (`bcpack.rs:55-57`). Reason (`bcpack.rs:62-64`): the original decoder wrote every valid block *before* an undefined "control code" and then reported the error, while fast-bcpack writes nothing on error. To keep output byte-identical with the old decoder (and therefore with the store's cached textures), `decode_controls` (`bcpack.rs:65-108`):
   - re-runs only the entropy (rANS) stage with `rans::decode_slice` (`bcpack.rs:74`); if even that fails, returns the original error;
   - scans lane 15 (which carries the control/mode symbols) for the first block with an invalid control: BC6H mode >= 14, or a BC7 control that the table marks unused (`bcpack.rs:77-83`);
   - if the very first block is bad, returns the error with nothing written (`bcpack.rs:85-87`); otherwise compacts every lane down to the blocks before it (`bcpack.rs:88-95`), assembles those blocks (`bcpack.rs:97-101`), writes them, and still returns the error (`bcpack.rs:102-107`).
   - It is `#[cold]`: only malformed data reaches it.

### Tables (`Tables`, `bcpack.rs:24-50`)
- The format needs constant tables: 128 entropy models, index rank tables, 512 BC7 control words and a 255-entry "dictionary" of reference blocks per format. They ship inside the binary from `bcpack/bcpack-tables.bin` (`bcpack.rs:7`), exactly 77,982 bytes (= `TABLES_SIZE`).
- `Tables::builtin()` parses that file (`bcpack.rs:27-29`). The caller builds it once and shares it.
- **The BC7 dictionary fix.** An older reader skipped one 16-bit word after the two index widths and zero-filled the last index, so dictionary-based BC7 blocks came out one pixel shifted versus the console's own `BCPack.dll` (explained at `bcpack/bcpack.rs:278-284`). The current reading matches the console. `parse_with(bytes, old_bc7=true)` re-creates the old reading by shifting each BC7 entry's 32 index words by one and zeroing the last (`bcpack.rs:39-47`), so an A/B comparison is possible.
- `old_bc7_reading()` (`bcpack.rs:20-22`) returns true only when `LARP_BCPACK_OLD_BC7` is exactly `1`.

### Identity for the decoded-texture store (`IDENTITY`, `bcpack.rs:9-12`)
- `IDENTITY` is the raw bytes of the frozen `bcpack/bcpack.rs` source plus the tables file. The DirectStorage store hashes these (plus the old-BC7 switch) into its validity key (`dstorage/store.rs:271-276`), so any change to the decoder source or tables empties the store instead of serving stale textures.
- Because the *source text* is hashed, line endings matter: `.gitattributes` forces `bcpack.rs` to LF and the tables to binary (`.gitattributes:1-3`). A Windows checkout that converted to CRLF would otherwise silently change the identity.
- Note: the identity hashes the frozen reference source, **not** fast-bcpack. The test `cache_identity_matches_the_reference` pins `fast_bcpack::VERSION == "0.2.0"` (`parity.rs:65`) so a crate upgrade that changes output must be noticed by a failing test, and the comment at `bcpack.rs:9-11` asks whoever changes output to change the identity.

### Parity tests (`bcpack/parity.rs`)
Every test runs the production path (`decode` + fast-bcpack) and the frozen reference side by side on the same input with guard bytes around an unaligned output slice, and requires identical success/failure and identical bytes, including any prefix written before an error (`Pair::check`, `parity.rs:26-53`):
- `cache_identity_matches_the_reference` (`parity.rs:56-67`): FNV-1a hashes of the two identity files are pinned (`0x8a76a2c66aab6db1`, `0x4808703315eae4f0`), both decoders agree on identity and switch, crate version is 0.2.0.
- `empty_misaligned_and_unsupported` (`parity.rs:69-78`): every BC number 0-255 and output sizes 0-33 on empty and zero input.
- `history_boundaries_fragmentation_and_padding` (`parity.rs:80-103`): synthetic streams of 1-33 and boundary block counts (63-65, 127-129, 254-257, 511-513, 4096) around the 256-block history ring, with fragment sizes 1/7/64/1024, truncated by one byte (must fail) and padded with junk (must succeed); repeated with the old BC7 reading.
- `every_cut_and_single_bit_flip_and_random_garbage` (`parity.rs:105-126`): every truncation, every single-bit flip, 512 random inputs.
- `all_control_pairs_including_reserved_bits_and_invalid_prefixes` (`parity.rs:128-170`): all 1024 control codes for BC6H/BC7 in the second of three blocks.
- `large_bc7_exceeds_retained_scratch_then_decodes_a_small_request` (`parity.rs:172-179`): 262,145 BC7 blocks (over the 8 MiB scratch cap) then 7 blocks.
- `gdk_blocks_and_truncated_requests` (`parity.rs:181-200`): 14 fixture streams whose correct output hashes came from the Microsoft GDK's `BCPackDecompress` (credited to Darner's regressions, GPL-3.0-or-later, `parity.rs:218-221`), each also tried at every cut and with trailing junk.

## File by file
- **`crates/larp-formats/src/bcpack.rs`** (111 lines): the production entry point described above: re-exports `Error` and `TABLES_SIZE` from fast-bcpack, `IDENTITY`, `old_bc7_reading`, `Tables` wrapper, `decode` and the cold `decode_controls` retry. Includes the frozen reference as `mod reference` only under `#[cfg(test)]` (`bcpack.rs:14-17`) and `mod parity` for tests (`bcpack.rs:110-111`).
- **`crates/larp-formats/src/bcpack/parity.rs`** (406 lines): the side-by-side tests and 14 GDK fixtures (`parity.rs:221-400`) plus an FNV-1a helper (`parity.rs:402-406`).
- **`crates/larp-formats/src/bcpack/bcpack-tables.bin`** (77,982 bytes, binary, not read line by line): the format constants, layout described at `bcpack/bcpack.rs:150-156`: 128x9 u16 model frequencies, rank tables (256+64+256+64+64 bytes), 512 u16 BC7 control words, then 255 dictionary entries per format.
- **`crates/larp-formats/.gitattributes`** (3 lines): keeps the identity files byte-exact (LF for the source, binary for the tables).

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `decode` | `bcpack.rs:53` | Production BCPack decode (fast-bcpack + BC6H/BC7 prefix retry). |
| `decode_controls` | `bcpack.rs:66` | Cold retry that writes the valid prefix before an undefined control. |
| `Tables::builtin` / `parse` / `parse_with` | `bcpack.rs:27-49` | Load the format tables, optionally with the old BC7 reading. |
| `IDENTITY` | `bcpack.rs:12` | Bytes hashed into the decoded-texture store key. |
| `old_bc7_reading` | `bcpack.rs:20` | Reads `LARP_BCPACK_OLD_BC7`. |
| `TABLES_SIZE`, `Error` | `bcpack.rs:4` | Re-exported from fast-bcpack. |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `LARP_BCPACK_OLD_BC7` | unset (off) | `1` = read the BC7 dictionary the old, wrong way (for A/B only). Also changes the store identity, so it gets its own cache. | `bcpack.rs:21` on every `Tables::parse` and every identity hash call |

## Log messages
None here. A decode failure becomes an `Error` whose text starts `BCPack: ...` (e.g. `BCPack: the stream ends early or is corrupt`, `BCPack: unused BC7 control code`, `BCPack: BC6H mode out of range`; the strings live in the reference at `bcpack/bcpack.rs:356`, `:601`, `:1512`, `:1824`; fast-bcpack's own strings are assumed equivalent **(unsure)**). DirectStorage logs it via `fail(request, INVALID_DATA, ...)` (`dstorage.rs:1697`).

## Performance
- The real speed is fast-bcpack's, which is outside this audit. **(unsure)** whether it uses SIMD or multiple threads per request. The frozen reference's comment gives single-core scalar speeds of roughly 30-60 MB/s for BC1 and 15-20 MB/s for BC7 (`bcpack/bcpack.rs:536-538`), and it has an AVX2 path; fast-bcpack is presumably at least as fast.
- `decode` itself adds nothing on success. The retry path allocates the lane symbols once (`bcpack.rs:74`) but only for corrupt data.
- `old_bc7_reading()` calls `std::env::var_os` each time it is asked (`bcpack.rs:21`); it is called at table parse and identity hashing, not per block. Negligible.
- On the owner's 5600G (AVX2 available), CPU decode of BC7 is likely the slowest format. A 4K BC7 texture is 16 MiB of blocks; at 15-20 MB/s scalar that would be about 1 s on one core; at fast-bcpack's speed it is hopefully a fraction of that **(unsure)**. This directly affects how quickly high-resolution textures appear when driving.

## Risks, bugs and oddities
- **The production decoder is not the code in this repo.** 1,906 lines of in-tree decoder (with its own AVX2 path) are compiled only for tests. Anyone tuning BCPack speed must look in the fast-bcpack crate, not `bcpack/bcpack.rs`. Confidence high (`bcpack.rs:14-17`, `bcpack.rs:54`).
- **Identity does not include fast-bcpack's own code.** If fast-bcpack is upgraded and its output changes, the store keeps serving old decoded textures unless someone also edits the identity. The version pin `=0.2.0` and the test at `parity.rs:65` guard this. Medium.
- `LARP_BCPACK_OLD_BC7` produces visibly wrong BC7 textures by design (`bcpack/bcpack.rs:326-328`). Only for testing. Low.

## How it could be improved
1. **Split large requests across cores.** BCPack lanes are independent once the byte schedule is known; the reference notes this ("run the schedule only to split the input per lane and decode the lanes apart", `bcpack/bcpack.rs:536-538`). For big BC7 textures this could cut latency 2-4x on 6 cores. **[pop-in]** Impact medium-high, effort large (inside fast-bcpack).
2. **Measure fast-bcpack on the owner's CPU** with a small benchmark like the ignored `bcpack_throughput_compare` (`bcpack/tests.rs:849-947`) but calling `crate::bcpack::decode`. Tells whether texture pop-in is decode-bound. **[pop-in]** Impact medium (knowledge), effort small.
3. **Hash fast-bcpack's version string into `IDENTITY`** (or into the store key) so an upgrade automatically invalidates the store. **[stability]** Impact low-medium, effort small.
4. **Prioritise low mips first** in the caller so a blurry version appears immediately and sharp mips follow. That lives in DirectStorage/streaming code, not here. **[pop-in]** Impact medium, effort medium.

## Related
- [[larp-formats - BCPack reference decoder]]
- [[larp-hle - dstorage]], [[larp-hle - dstorage store]]
- [[larp-formats - texture (GPU tiled layouts and detile)]]
- [[larp-deflate - libdeflate zlib decompression]] (the other DirectStorage codec)
