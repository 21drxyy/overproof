---
crate: larp-formats
files:
  - crates/larp-formats/src/bcpack/bcpack.rs (1906 lines)
  - crates/larp-formats/src/bcpack/tests.rs (1258 lines)
lines: 3164
tags: [audit, audit/larp-formats, topic/bcpack, topic/textures, topic/tests]
aliases: [bcpack.rs reference, frozen BCPack decoder, rANS lanes, BCPack AVX2, lanes_avx2, BC7 dictionary, BC6H layout, bcpack oracle, bcpack tests]
---
# BCPack reference decoder (the frozen v0.7.2 decoder and its tests)

**In one paragraph:** This is VODKA's original, home-written BCPack decoder, kept byte-for-byte as it was in v0.7.2. It is **no longer used to decode game textures** (the external fast-bcpack crate does that, see [[larp-formats - BCPack (texture unpacking)]]). It survives for two reasons: its exact source bytes are part of the decoded-texture store's identity, and it is the "oracle" the production decoder is tested against. It is still the clearest documentation of how BCPack works, so this note explains the format through it.

## At a glance
| | |
|---|---|
| Job | Reference implementation of BCPack decode (scalar + AVX2), and the tests that define correct behaviour. |
| Runs on | Tests only (`#[cfg(test)]` at `crates/larp-formats/src/bcpack.rs:14-17`). Its bytes are read at build time via `include_bytes!` for `IDENTITY`. |
| Hot path? | No (not compiled into the game). |
| Depends on | std; `std::arch::x86_64` intrinsics. |
| Used by | `crates/larp-formats/src/bcpack/parity.rs` (as `reference::`), and as hashed bytes by [[larp-hle - dstorage store]]. |

## How it works (the BCPack format, as this decoder reads it)

### The stream (`bcpack.rs:1-13`)
- No header. The packed data is **12 or 16 interleaved rANS "lanes"** (rANS is a fast entropy coder, a modern cousin of arithmetic coding). Each lane is a run of fragments: header byte, length, payload. Each fragment uses one of 128 fixed probability models.
- A fixed schedule decides which lane receives the next input byte: each round, lanes step in order and take at most 8 bytes between them (`ROUND_BYTES`, `bcpack.rs:36`; `lanes`, `bcpack.rs:539-605`).
- The lanes' decoded symbols form one **record per block**. Each record has two back-references (to one of the previous 256 blocks, or to a per-format "dictionary" of 255 typical blocks that stands in for blocks -1 to -255) and the *residuals* (differences) of the block's endpoints and indices from those references (`bcpack.rs:8-12`).

### Tables (`Tables::parse_with`, `bcpack.rs:163-323`)
- Requires exactly `TABLES_SIZE` = 77,982 bytes (`bcpack.rs:47-54`, `bcpack.rs:164-166`).
- Reads 128 models x 9 bucket frequencies; model `16*g + shape` has `g + 2` buckets and bucket `b > 0` holds 2^(b-1) symbols; every model must sum ("tile") to exactly 65536 (`bcpack.rs:178-196`). Precomputes reciprocals for exact division (`bcpack.rs:190`), a per-256-slot window table to find a slot's bucket fast (`bcpack.rs:197-200`), and AVX2-friendly packed tables (`bcpack.rs:201-218`).
- Then rank tables, 512 BC7 control words, and the 255-entry dictionaries for BC1, BC3, BC4, BC5, BC6H, BC7 (`bcpack.rs:220-298`). The BC7 entry reading has the fix (and the `old_bc7` legacy reading) explained at `bcpack.rs:278-295`.

### Entry point (`decode` / `decode_impl`, `bcpack.rs:342-400`)
1. Block size 8 bytes for BC1/BC4, 16 for BC3/5/6/7; anything else is "unsupported BC format" (`bcpack.rs:353-357`).
2. Output must be a whole, non-zero number of blocks (`bcpack.rs:358-360`).
3. Per-format lane widths and symbols per block (`bcpack.rs:362-369`): BC1/BC4 use 12 lanes x 1 symbol, BC3/BC5 12 lanes x 2, BC6H/BC7 16 lanes x 2.
4. A **thread-local scratch** `RECORDS` (`bcpack.rs:335-337`) holds all records; it is cleared and resized per call, and shrunk back to 8 MiB if a huge request grew it (`MAX_RETAINED_RECORDS`, `bcpack.rs:333`, `bcpack.rs:394-397`).
5. Lane decode: AVX2 if the CPU has it (`lanes_decode`, `bcpack.rs:609-624`), else scalar `lanes`.
6. Block reconstruction per format: `plain` for BC1/3/4/5 (`bcpack.rs:1252-1277`), `bc6` (`bcpack.rs:1801-1903`), `bc7` (`bcpack.rs:1501-1589`).

### One lane step (`Lane::step`, `bcpack.rs:433-516`)
Phases 0-3: header byte (top 2 bits shrink the alphabet, bit 4 = reset state at end, bit 5 = long length, low 4 bits = model shape; `bcpack.rs:440-448`), length byte(s) (`bcpack.rs:449-460`), then payload. In the payload, when the state `x` drops below 2^24 (`LOW`, `bcpack.rs:34`) it pulls one byte; when above, it decodes one symbol: the slot is the low 16 bits, the bucket comes from `bucket_of` (`bcpack.rs:523-530`), and the reciprocal gives the symbol inside the bucket without a division (`bcpack.rs:490-498`). At a fragment end the state must be a legal end value (2^24, 2^16 or 2^8 because the encoder may drop up to two trailing zero bytes, `legal_end`, `bcpack.rs:404-409`).

### The AVX2 lane decoder (`mod simd`, `bcpack.rs:626-1189`)
Runs all 16 lanes at once in two 8-wide AVX2 registers: header/length transitions are handled per lane in a rare slow path (`bcpack.rs:886-952`); the hot rANS step does refills, bucket search (8 parallel 16-bit compares, `bcpack.rs:1014-1061`), gathers of start/frequency/reciprocal (`avx2_decode_half`, `bcpack.rs:785-821`), and the state update for every lane in parallel; the byte schedule is a `vpshufb` scatter of up to 8 input bytes (`bcpack.rs:1129-1151`); symbols are flushed per block row (`flush_row`, `bcpack.rs:725-763`).

### Rebuilding blocks
- **References** (`references`, `bcpack.rs:1194-1202`): the index reference `ix` and endpoint reference = `ix` + zigzag delta. `pick` (`bcpack.rs:1216-1222`) maps 0 to "zero block", `r <= i` to the history ring (last 256 blocks), else into the dictionary.
- **BC1/3/4/5** (`plain`): residual endpoints/indices are added to the reference modulo each field's bit width (`bcpack.rs:1267-1272`) and packed into standard BC bytes (`bc1_color`, `bc4_alpha`, `bcpack.rs:1348-1384`). Index residuals use rank tables: one symbol per 2x2 quad for 2-bit indices (`quads`) or per pixel pair for 3-bit (`pairs`) (`bcpack.rs:1279-1297`).
- **BC7** (`bcpack.rs:1501-1654`): control word from a 9-bit code via `ctrl7` (0 = unused, error at `bcpack.rs:1511-1513`); endpoints rebuilt per subset and channel at the mode's precision (`bc7_precision`, p-bits and rotation, `bcpack.rs:1484-1499`); indices from zigzag nibbles (`nibbles`, `bcpack.rs:1388-1410`) added with width rescaling (`add_index`, `bcpack.rs:1414-1424`); written with the public BC7 bit layout including anchor indices (`bc7_pack`, `bcpack.rs:1591-1654`, anchors `bcpack.rs:1445-1459`).
- **BC6H** (`bcpack.rs:1801-1903`): modes 1-14 (error outside, `bcpack.rs:1822-1825`), endpoints at per-mode bit counts (`BC6_BITS`), and the public BC6H header bit layout per mode (`BC6_LAYOUT`, `bcpack.rs:1714-1791`; modes 13 and 14 write high base bits ascending "what the console's packer does").

## File by file
- **`crates/larp-formats/src/bcpack/bcpack.rs`** (1906 lines): the decoder as above. Must not be edited: its bytes are part of the store identity and `.gitattributes` keeps it LF. Lines 1-331 types and tables; 333-400 entry; 402-624 scalar lanes; 626-1189 AVX2 lanes; 1191-1440 references, plain formats, bit writer; 1442-1654 BC7; 1656-1903 BC6H; 1905-1906 tests module.
- **`crates/larp-formats/src/bcpack/tests.rs`** (1258 lines): tests of the reference, run as `reference::tests`. Covers: GDK single-block fixtures for BC1 and BC4 checked through both decoders and every truncation (`tests.rs:8-35`, `:172-194`); drain/refill/reset edge cases of the lane scheduler (`tests.rs:37-170`); BC7 dictionary alignment between old and new readings (`tests.rs:200-222`); scratch reuse (`tests.rs:224-236`); a test encoder (`encode_fragment`, `interleave_lanes`, `build_stream`, `tests.rs:291-506`) that makes valid streams; scalar vs dispatch vs AVX2 equality on all formats, sizes, tails, truncations, crafted edge cases, custom tables and 120 fuzz cases (`tests.rs:508-847`); argument and table validation (`tests.rs:949-1008`); bucket lookup vs linear search (`tests.rs:1013-1033`); reference/zigzag/index/bit-writer/precision unit tests (`tests.rs:1035-1145`); and whole-stream dictionary/history reconstruction (`tests.rs:1180-1258`). The ignored benchmark `bcpack_throughput_compare` (`tests.rs:849-947`) prints MB/s for scalar and AVX2 lanes and full decodes on realistic and high-entropy data.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `Tables::parse_with` | `bcpack.rs:163` | Parses and validates the 77,982-byte tables. |
| `decode` / `decode_impl` | `bcpack.rs:342`, `:346` | Reference decode with optional SIMD. |
| `Lane::step` | `bcpack.rs:433` | One scalar rANS lane step. |
| `lanes` | `bcpack.rs:539` | Scalar lane scheduler. |
| `simd::lanes_avx2` | `bcpack.rs:824` | 16-lane AVX2 scheduler and decoder. |
| `plain` / `bc7` / `bc6` | `bcpack.rs:1252`, `:1501`, `:1801` | Block reconstruction. |
| `IDENTITY` | `bcpack.rs:44` | Same identity as the production module. |
| `MAX_RETAINED_RECORDS` | `bcpack.rs:333` | 8 MiB cap on kept per-thread scratch. |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `LARP_BCPACK_OLD_BC7` | off | Old BC7 dictionary reading (tests and identity only now). | `bcpack.rs:330` |
| `MAX_RETAINED_RECORDS` | 8 MiB | Scratch kept per thread. | `bcpack.rs:333` |

## Log messages
None (returns `Error("...")`, displayed as `BCPack: ...`, `bcpack.rs:21-25`).

## Performance
Not in the shipped game. Its own comment gives scalar speeds of about 30-60 MB/s (BC1) and 15-20 MB/s (BC7) on one core (`bcpack.rs:536-538`). Run the benchmark with `cargo test -p larp-formats --release -- --ignored bcpack_throughput_compare --nocapture` to see AVX2 numbers on the owner's 5600G.

## Risks, bugs and oddities
- **Dead in production, but load-bearing.** Editing this file (even whitespace) changes `IDENTITY` and wipes every user's decoded-texture store on update. Confidence high (`bcpack.rs:41-44`, `parity.rs:57-63`).
- `Reader::bytes` returns zeros instead of panicking when the table file is short (`bcpack.rs:131-135`), but the size is checked first (`bcpack.rs:164`), so this never triggers. Low.
- `debug_assert`s guard unsafe stores in the AVX2 path (`bcpack.rs:737`, `:749`); in release builds the safety relies on the record buffer having been sized correctly (`bcpack.rs:374`). Fine for tests. Low.

## How it could be improved
1. **Mark the file clearly as frozen** (a header comment cannot be added without changing identity; instead document it in the crate README or `bcpack.rs` wrapper, which is not hashed). **[maintainability]** Impact low, effort small.
2. **Port the "decode lanes apart" idea** (`bcpack.rs:536-538`) to fast-bcpack for parallel decode. **[pop-in]** Impact medium-high, effort large.
3. **Keep the encoder helpers** in `tests.rs` as a reusable test utility for fast-bcpack upgrades. **[maintainability]** Impact low, effort small.

## Related
- [[larp-formats - BCPack (texture unpacking)]]
- [[larp-hle - dstorage store]]
