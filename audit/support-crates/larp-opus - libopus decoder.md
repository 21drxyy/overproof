---
crate: larp-opus
files:
  - crates/larp-opus/build.rs (127 lines)
  - crates/larp-opus/src/lib.rs (144 lines)
  - crates/larp-opus/Cargo.toml (16 lines)
lines: 287
tags: [audit, audit/larp-opus, topic/audio]
aliases: [libopus, Opus, LARP_OPUS, LARP_OPUS_SRC, opus decoder, audio decoder, opus-pure]
---
# larp-opus: the reference Opus audio decoder (libopus 1.5.2)

**In one paragraph:** Some console audio is **Opus**, decoded on Xbox by the audio hardware. VODKA decodes it on the CPU with the official **libopus 1.5.2** (Xiph.Org, BSD-3-Clause), compiled from source by this crate's `build.rs` and wrapped in a small safe `Decoder`. It is the default; `LARP_OPUS=pure` switches larp-hle to the pure-Rust `opus-pure` decoder.

## At a glance
| | |
|---|---|
| Job | Create a decoder for a rate/channel count, decode packets to interleaved `f32`, reset state. |
| Runs on | larp-hle's audio processing unit emulation (`crates/larp-hle/src/modules/apu.rs:139-165`). |
| Hot path? | Moderate: continuous while Opus audio plays; tiny per packet. |
| Depends on | C sources in `third-party/opus-1.5.2`, `cc`. |
| Used by | [[larp-hle - apu]]. |

## How it works
- **Build** (`build.rs:46-127`): source folder from `LARP_OPUS_SRC` or `third-party/opus-1.5.2`; panics without `include/opus.h`. It reads the file lists straight out of libopus's own `celt_sources.mk`, `silk_sources.mk`, `opus_sources.mk` (`listed`, `build.rs:15-44`): the CELT, SILK, Opus and float sources. On x86-64 it adds run-time CPU detection (`OPUS_HAVE_RTCD`, `CPU_INFO_BY_C`), presumes SSE/SSE2, compiles SSE4.1 files (with `-msse4.1` except plain MSVC) and AVX2 files with `/arch:AVX2` or `-mavx2 -mfma -mavx` into separate libraries (`build.rs:67-123`), so one binary runs on any x86-64 CPU and uses AVX2 where present. Defines `OPUS_BUILD`, `USE_ALLOCA`, `HAVE_LRINTF`, `HAVE_LRINT`, `ENABLE_HARDENING`, `-O2`, warnings off (`build.rs:78-91`). The deep-learning parts (deep PLC, DRED, OSCE; the `dnn` folder) are not built (`build.rs:3`).
- **API** (`lib.rs`): `Decoder::new(rate, channels)` (8/12/16/24/48 kHz, 1-2 channels; else `Error(-1)`, `lib.rs:42-54`); `decode(packet, max_frames, pcm)` calls `opus_decode_float` without FEC, returning frames per channel (`lib.rs:62-69`); `reset_state` sends `OPUS_RESET_STATE` (4028) (`lib.rs:71-76`); destroyed on drop. Marked `Send` (`lib.rs:37-38`).
- Selection in larp-hle: `use_libopus()` (`apu.rs:146-157`) defaults on and logs `audio decoder: Opus packets decoded with libopus 1.5.2 (set LARP_OPUS=pure for opus-pure)`.

## File by file
- **`build.rs`** (127): make-file reader and the multi-library C build.
- **`src/lib.rs`** (144): FFI, `Error`, `Decoder`; tests for valid/invalid rates and channel counts, a silent CELT packet at 48 and 16 kHz, too-small output, invalid packets, reset.
- **`Cargo.toml`** (16): `links = "opus"`, `cc`.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `Decoder::new` | `lib.rs:42` | Create. |
| `Decoder::decode` | `lib.rs:62` | Packet -> float PCM. |
| `Decoder::reset_state` | `lib.rs:72` | Clear history (seek/loop). |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `LARP_OPUS` | libopus | `pure`, `opus-pure` or `0` = use opus-pure. Read once. | `apu.rs:150` |
| `LARP_OPUS_SRC` | `third-party/opus-1.5.2` | Build-time source folder. | `build.rs:47` |

## Log messages
`audio decoder: Opus packets decoded with libopus 1.5.2 (set LARP_OPUS=pure for opus-pure)` (larp-hle).

## Performance
Opus decode costs well under 1% of a core per stereo stream with AVX2 **(unsure: general libopus figures, not measured here)**. Irrelevant to the GPU bottleneck.

## Risks, bugs and oddities
- `PACKAGE_VERSION` is not defined, so `opus_get_version_string()` would say "libopus unknown" (`third-party/opus-1.5.2/celt/celt.c:53-54`). Cosmetic. Low.
- The encoder sources are compiled too (they are in `OPUS_SOURCES`/`CELT_SOURCES`), adding build time; the linker should drop them. Low.
- `packet.len() as opus_int32` (`lib.rs:66`) would truncate a packet over 2 GB; impossible in practice. Low.

## How it could be improved
1. Define `PACKAGE_VERSION="1.5.2"` for correct version strings. **[maintainability]** Impact low, effort small.
2. Skip encoder files to cut build time. **[maintainability]** Impact low, effort small.

## Related
- [[third-party - libdeflate and opus]]
- [[larp-hle - apu]], [[larp-formats - xma (XMA2 audio decoder)]]
