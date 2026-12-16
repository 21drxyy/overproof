---
crate: third-party
files:
  - third-party/libdeflate-1.27 (upstream C library, not read line by line)
  - third-party/opus-1.5.2 (upstream C library, not read line by line)
lines: 0
tags: [audit, audit/third-party, topic/licences, topic/compression, topic/audio]
aliases: [libdeflate, libopus, opus 1.5.2, libdeflate 1.27, third-party, vendored C libraries, licences]
---
# Third-party C libraries: libdeflate 1.27 and Opus 1.5.2

**In one paragraph:** VODKA vendors two upstream C libraries as plain source folders and compiles them during `cargo build` with the `cc` crate: **libdeflate** for zlib decompression (DirectStorage) and **libopus** for Opus audio. They are not modified VODKA code; this note records what they are, their licences and how VODKA builds and calls them.

## At a glance
| | |
|---|---|
| Job | Fast zlib decompression; reference Opus decoding. |
| Runs on | DirectStorage workers (libdeflate); audio processing (libopus). |
| Hot path? | Streaming (libdeflate), continuous audio (libopus). |
| Depends on | A C compiler (MSVC or clang) at build time. |
| Used by | [[larp-deflate - libdeflate zlib decompression]], [[larp-opus - libopus decoder]]. |

## How it works

### libdeflate 1.27
- Version: `LIBDEFLATE_VERSION_STRING "1.27"` (`third-party/libdeflate-1.27/libdeflate.h:17`).
- Licence: MIT, "Copyright 2016 Eric Biggers, Copyright 2024 Google LLC" (`third-party/libdeflate-1.27/COPYING:1-2`).
- Contents: a **trimmed** copy: `libdeflate.h`, `common_defs.h`, `COPYING` and the `lib/` folder (decompressor, zlib wrapper, Adler-32, utils, CPU feature detection for x86/ARM, plus headers). Compressor `.c` files, gzip and the CLI programs are absent.
- Build: `crates/larp-deflate/build.rs:18-32` compiles `utils.c`, `x86/cpu_features.c`, `arm/cpu_features.c`, `deflate_decompress.c`, `zlib_decompress.c`, `adler32.c` as C11, `-O2`, warnings off. Folder overridable with `LARP_DEFLATE_SRC`.
- Calls: `libdeflate_alloc_decompressor`, `libdeflate_zlib_decompress_ex`, `libdeflate_free_decompressor` (`crates/larp-deflate/src/lib.rs:6-18`).

### Opus 1.5.2
- Version: from the folder name and the crate docs (`crates/larp-opus/src/lib.rs:1`); the build does not define `PACKAGE_VERSION`, so the library itself reports "unknown" (`third-party/opus-1.5.2/celt/celt.c:53-54`).
- Licence: BSD-3-Clause style, "Copyright 2001-2023 Xiph.Org, Skype Limited, Octasic, Jean-Marc Valin, Timothy B. Terriberry, CSIRO, Gregory Maxwell, Mark Borgerding, Erik de Castro Lopo, Mozilla, Amazon", plus royalty-free patent licences from Xiph.Org, Microsoft and Broadcom (`third-party/opus-1.5.2/COPYING:1-44`). Authors listed in `AUTHORS`.
- Contents: about 297 files: `celt/`, `silk/`, `src/`, `include/`, `dnn/` (37 files, not compiled), and the `*_sources.mk` lists.
- Build: `crates/larp-opus/build.rs` reads the `.mk` lists, compiles CELT + SILK (float) + Opus sources with run-time CPU detection, SSE/SSE2 presumed, SSE4.1 and AVX2 files in separate libraries with their own flags, `ENABLE_HARDENING`, `-O2`. No DNN features (no deep PLC, DRED, OSCE). Folder overridable with `LARP_OPUS_SRC`.
- Calls: `opus_decoder_create`, `opus_decode_float`, `opus_decoder_ctl(OPUS_RESET_STATE)`, `opus_decoder_destroy` (`crates/larp-opus/src/lib.rs:10-22`).

### Patches
No patch files, `.patch`/`.diff` files or build-time source edits are present; the build scripts only select files and set defines. Whether any upstream file was edited by hand cannot be confirmed without diffing against the official releases **(unsure)**; the folders look like trimmed upstream copies.

## File by file
- **`third-party/libdeflate-1.27`**: upstream libdeflate source subset, MIT.
- **`third-party/opus-1.5.2`**: upstream libopus source, BSD-3-Clause.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `libdeflate_zlib_decompress_ex` | libdeflate | Whole-buffer zlib decode. |
| `opus_decode_float` | libopus | One packet to float PCM. |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `LARP_DEFLATE_SRC` | `third-party/libdeflate-1.27` | Build from another libdeflate folder. | `crates/larp-deflate/build.rs:9` |
| `LARP_OPUS_SRC` | `third-party/opus-1.5.2` | Build from another libopus folder. | `crates/larp-opus/build.rs:47` |
| `LARP_INFLATE` | libdeflate | Run-time: `zlib` uses zlib-rs instead. | `crates/larp-hle/src/modules/dstorage.rs:1720` |
| `LARP_OPUS` | libopus | Run-time: `pure` uses opus-pure instead. | `crates/larp-hle/src/modules/apu.rs:150` |

## Log messages
See the two crate notes (`dstorage: zlib streams inflated with libdeflate 1.27 ...`, `audio decoder: Opus packets decoded with libopus 1.5.2 ...`).

## Performance
Both are mature, SIMD-accelerated libraries; neither is a likely bottleneck on a 6-core Ryzen. On the owner's PC the SATA SSD (about 550 MB/s) limits zlib streaming before libdeflate does.

## Risks, bugs and oddities
- Licence notices for both must ship with binaries (MIT and BSD both require the copyright notice in binary distributions). Check the Overproof release package includes `COPYING` files. Medium (legal hygiene).
- Built with warnings disabled. Low.

## How it could be improved
1. Add a `THIRD_PARTY_NOTICES` file to Overproof releases containing both licences. **[maintainability]** Impact medium (compliance), effort small.
2. Record upstream SHA-256 of each source archive so future upgrades can be verified unmodified. **[maintainability]** Impact low, effort small.

## Related
- [[larp-deflate - libdeflate zlib decompression]]
- [[larp-opus - libopus decoder]]
