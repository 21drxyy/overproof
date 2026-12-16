---
crate: larp-deflate
files:
  - crates/larp-deflate/build.rs (33 lines)
  - crates/larp-deflate/src/lib.rs (101 lines)
  - crates/larp-deflate/Cargo.toml (16 lines)
lines: 150
tags: [audit, audit/larp-deflate, topic/directstorage, topic/compression, topic/streaming]
aliases: [libdeflate, zlib, inflate, LARP_INFLATE, LARP_DEFLATE_SRC, DirectStorage zlib, decompression]
---
# larp-deflate: fast zlib decompression for DirectStorage (libdeflate)

**In one paragraph:** Many game files on Xbox are zlib-compressed, and the console's DirectStorage hardware unpacks them for free. On PC VODKA does it on the CPU. This crate compiles the decompression half of **libdeflate 1.27** (a very fast C library by Eric Biggers, MIT licence) and wraps it in a tiny safe Rust type. It is the default; `LARP_INFLATE=zlib` switches DirectStorage back to the pure-Rust `zlib-rs`.

## At a glance
| | |
|---|---|
| Job | Whole-buffer zlib decompression with Adler-32 check. |
| Runs on | DirectStorage worker threads; one decompressor per thread (`thread_local`, `crates/larp-hle/src/modules/dstorage.rs:1738-1741`). |
| Hot path? | Yes for asset streaming (every zlib-packed read). |
| Depends on | C sources in `third-party/libdeflate-1.27`, `cc` build dependency. |
| Used by | [[larp-hle - dstorage]] (`dstorage.rs:1714-1745`). |

## How it works
- **Build** (`build.rs:8-33`): source folder from `LARP_DEFLATE_SRC` or `third-party/libdeflate-1.27`; panics if `libdeflate.h` is missing. Compiles only `utils.c`, x86 and ARM `cpu_features.c`, `deflate_decompress.c`, `zlib_decompress.c`, `adler32.c` as C11 at `-O2`, warnings off, into `larp_deflate`. No compressor, no gzip, no CRC-32 (`build.rs:1-4`). CPU fast paths (e.g. BMI2/AVX2 Adler) are picked at run time (`build.rs:3`).
- **API** (`lib.rs`): `Decompressor::new()` allocates libdeflate's decompressor (a few KB, `lib.rs:29-33`); `zlib(input, out)` calls `libdeflate_zlib_decompress_ex`, returning bytes written; trailing input after the stream is ignored; `Error(1)` bad data, `Error(3)` output too small (`lib.rs:20-52`). Freed on drop. Not `Send`/`Sync` (raw pointer), so each thread owns one.
- libdeflate needs the **whole** compressed buffer and enough output space up front; DirectStorage knows the uncompressed size, so that fits.
- **Selection** lives in larp-hle: `use_libdeflate()` (`dstorage.rs:1716-1728`) defaults on and logs once `dstorage: zlib streams inflated with libdeflate 1.27 (set LARP_INFLATE=zlib for zlib-rs)`.

## File by file
- **`build.rs`** (33): compiles the C sources as above.
- **`src/lib.rs`** (101): FFI declarations, `Error`, `Decompressor`; test decoding a Python-made zlib stream, trailing bytes, exact-fit output, too-small output, truncation, bad checksum, garbage, and reuse after an error.
- **`Cargo.toml`** (16): `links = "deflate"`, `cc` build dependency.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `Decompressor::new` | `lib.rs:29` | Allocate. |
| `Decompressor::zlib` | `lib.rs:37` | Decompress one zlib stream. |
| `Error` | `lib.rs:23` | libdeflate result code. |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `LARP_INFLATE` | libdeflate | `zlib`, `zlib-rs` or `0` = use zlib-rs instead. Read once. | `dstorage.rs:1720` |
| `LARP_DEFLATE_SRC` | `third-party/libdeflate-1.27` | Build-time source folder. | `build.rs:9` |

## Log messages
`dstorage: zlib streams inflated with libdeflate 1.27 (set LARP_INFLATE=zlib for zlib-rs)` (from larp-hle). Failures are reported by DirectStorage.

## Performance
libdeflate is among the fastest zlib decoders (typically 1-2+ GB/s per core on modern x86 **(unsure for this CPU)**), usually faster than zlib-rs. Per-thread decompressor means no locks. On the owner's SATA SSD (about 550 MB/s), one or two cores of libdeflate outrun the disk, so zlib is unlikely to be the streaming bottleneck; BCPack is the heavier codec.

## Risks, bugs and oddities
- C code built with `.warnings(false)` (`build.rs:30`); upstream warnings would be hidden. Low.
- Only whole-buffer mode; a request with a wrong uncompressed size fails rather than streaming. Low (DirectStorage sizes are known).

## How it could be improved
1. Build at `opt_level(3)` and with LTO-friendly flags, then benchmark. **[low-end]** Impact low, effort small.
2. Add a throughput benchmark so `LARP_INFLATE` choices are data-driven. **[maintainability]** Impact low, effort small.

## Related
- [[third-party - libdeflate and opus]]
- [[larp-hle - dstorage]], [[larp-formats - BCPack (texture unpacking)]]
