---
crate: larp-formats
files:
  - crates/larp-formats/src/xma.rs (2191 lines)
  - crates/larp-formats/src/xma/tables.rs (410 lines)
lines: 2601
tags: [audit, audit/larp-formats, topic/audio, topic/xma]
aliases: [XMA, XMA2, WMA Pro, xma decoder, audio decode, LARP_XMA_SIMD, PacketCursor, imdct, wmaprodec, sound decoder, music crackle]
---
# XMA2: the console's hardware audio codec, decoded on the CPU

**In one paragraph:** Xbox games store most sound effects and music as **XMA2**, a format the console decodes with a dedicated audio chip so the CPU never pays for it. On PC, VODKA must decode it in software. XMA2 is a cut-down **WMA Pro**: mono or stereo frames of 512 samples, packed in 2048-byte packets. This file is a from-scratch Rust port of the relevant parts of FFmpeg's `wmaprodec.c` (LGPL-2.1-or-later used under GPL-3.0-or-later, `xma.rs:10-12`): it finds frames inside packets, then turns each frame into 16-bit PCM. An optional AVX2/FMA path speeds up the maths while producing bit-identical output.

## At a glance
| | |
|---|---|
| Job | Read XMA2 packets/frames and decode frames to interleaved `i16` PCM. |
| Runs on | The audio voice processing in larp-hle (`crates/larp-hle/src/modules/audio.rs:1181-1213`), one `Decoder` per voice, one frame (512 samples/channel, about 10.7 ms at 48 kHz) per call. |
| Hot path? | Moderately: runs continuously for every playing XMA voice, but each frame is small. Not on the render thread. |
| Depends on | std, `std::arch::x86_64` (AVX2+FMA). Tables in `xma/tables.rs`. |
| Used by | [[larp-hle - audio]] (`audio.rs:438`, `:496-543`, `:833`, `:1185-1202`). |

## How it works

### 1. Packets (`packet`, `xma.rs:56-65`)
Each 2048-byte packet starts with a 32-bit big-endian header: frames that begin in it (6 bits), the bit offset of the first new frame (15 bits), metadata (3), and how many packets of *other* streams follow before this stream's next packet (8 bits, `skip`) (`xma.rs:4-8`).

### 2. Finding a frame (`read_frame_into`, `read_frame_into_with_cursor`, `xma.rs:147-220`)
- A frame starts with its length in bits (15 bits) (`xma.rs:204`); lengths of 15 or less, or the all-ones padding mark 0x7fff, mean "no frame" (`xma.rs:205-207`).
- `Cursor` (`xma.rs:103-143`) reads bits across packet boundaries, skipping each packet's 32-bit header and any interleaved packets of other streams. A fast path reads up to 24 bits at once when they stay inside one packet (`xma.rs:130-140`).
- The frame bits are copied into a caller-provided, reused `Vec` (`xma.rs:202-216`), so no allocation per frame once warmed.
- `next_frame_indexed` (`xma.rs:238-318`) works out where the following frame begins: right after this one, or, if this was the last frame starting in its packet and the rest is padding, at the next packet of this stream that has frames (`xma.rs:287-312`).
- **PacketCursor** (`xma.rs:80-87`): to know "was this the last frame of the packet", the plain reader counts frames from the packet's first frame each time, which is O(frames^2) per packet. The cursor remembers the frame index between sequential calls so it is O(1) (LarpCity #3828). It is invalidated if the buffer pointer/length or expected position changes (a seek or new buffer) (`xma.rs:161-170`), so results are identical to the plain reader.

### 3. Decoding a frame (`Decoder::decode`, `xma.rs:1065-1088`)
1. `Decoder::new(channels, sample_rate)` (`xma.rs:991-1052`) clamps channels to 1..2, snaps the rate to 24/32/44.1/48 kHz, and precomputes the scale-factor band layout for the three subframe sizes (512, 256, 128) from the critical frequencies table (`CRITICAL_FREQ`, `tables.rs:6-11`).
2. `frame` (`xma.rs:1101-1133`): reads the tile header (how the 512 samples are split into subframes per channel, `tile_header`, `xma.rs:1148-1195`), skips unused post-processing, DRC gain and trim fields, then decodes subframes until both channels have 512 samples.
3. `subframe` (`xma.rs:1379-1561`), for each subframe:
   - fill bits, reserved bit, stereo **channel transform** (mid/side per band, `channel_transform`, `xma.rs:1197-1225`);
   - which channels send coefficients, how many "vector coded" coefficients, the **quantisation step** (`xma.rs:1452-1483`);
   - **scale factors** per band, coded fresh or as run-level deltas from the previous ones (`scale_factors`, `xma.rs:1323-1377`);
   - **coefficients**: first vector-coded in groups of 4/2/1 with Huffman tables, then run-level coded (`coefficients`, `xma.rs:1227-1321`);
   - de-quantise per band with a cached table of 10^(x/20) (`quant_table`, `xma.rs:462-467`; use at `xma.rs:1508-1520`);
   - **inverse MDCT** (the frequency-to-time transform; `imdct_half`, `xma.rs:523-552`) computed as a DCT-IV through an n/2-point complex FFT in `f64`, with pre/post rotation tables cached per size (`Rotations`, `xma.rs:642-756`). Sizes 64/128/256 points use stack buffers; others fall back to the heap (`xma.rs:537-551`).
   - **window and overlap-add** with the previous block using sine windows (`windows`, `xma.rs:1587-1590`; `window_overlap`, `xma.rs:1594-1608`).
4. Output: 512 samples per channel converted to `i16` with rounding and clamping (`to_i16`, `xma.rs:1610-1612`), interleaved, appended to `out`; the half-frame overlap is kept for the next call (`xma.rs:1079-1086`).
5. **On any decode error** the frame's output is zeroed so timing is kept: you hear 10 ms of silence instead of noise or a desync (`xma.rs:1073-1078`). larp-hle logs the first two bad frames per voice at debug level ("XMA frame: did not decode", `audio.rs:1204-1211`).
6. `flush` (`xma.rs:1092-1099`) emits the last half frame of overlap and resets; `reset` (`xma.rs:1059-1061`) clears state on seek/new stream.

### 4. Huffman codes (`Vlc`, `xma.rs:369-457`)
Built like FFmpeg's `ff_vlc_init_from_lengths`: canonical codes from (symbol, length) lists, with an 11-bit first-level table (2048 entries, 8 KiB) plus subtables, so every symbol is read in at most two lookups (`xma.rs:443-456`). All seven tables are built once on first use (`codes`, `xma.rs:478-496`) from `xma/tables.rs`.

### 5. SIMD kernels (`mod kernels`, `xma.rs:794-908`)
- Chosen once per process (`Kernels::configured`, `xma.rs:806-809`): AVX2+FMA if the CPU has both and `LARP_XMA_SIMD` is not `0` (`xma.rs:811-818`).
- Accelerates the FFT's later stages (`fft_avx2`, `xma.rs:843-872`) and the window overlap (`window_avx2`, `xma.rs:876-907`). Both deliberately avoid fused multiply-add so results are **bit-identical** to scalar code (`xma.rs:862`, `xma.rs:894`); tests prove it (`xma.rs:1688-1774`).

## File by file
- **`crates/larp-formats/src/xma.rs`** (2191 lines). 1-318: packets, frame reading, PacketCursor. 320-515: in-frame bit reader, Huffman tables, quant table, `large_value`. 517-915: inverse MDCT, FFT, SIMD kernels, sine windows. 917-1612: the decoder (channels, tile header, transforms, coefficients, scale factors, subframe, output). 1614-2191: tests: frame scratch across a skipped packet, IMDCT vs direct DCT-IV formula for all sizes, kernel selection and `LARP_XMA_SIMD` opt-out, scalar vs SIMD bit-equality including NaN/denormal/infinity inputs, a random stream builder checking both frame readers (including seeks and packet crossings), refusal of non-frames, bit reader, Huffman completeness, band layout for six sample rates, two real XMA2 packets (mono and stereo) compared with FFmpeg output (`xma.rs:2092-2152`), silent/broken frame timing, and sample rounding.
- **`crates/larp-formats/src/xma/tables.rs`** (410 lines): constant tables converted from FFmpeg's `wmaprodata.h`: critical band frequencies, scale-factor Huffman (121 codes) and run-level Huffman (120) with run/level arrays, coefficient tables 0 (272 codes) and 1 (244), their run and level arrays, and vector Huffman tables for groups of 4 (127), 2 (137) and 1 (101) coefficients.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `PACKET_BYTES`, `FRAME_SAMPLES`, `SUBFRAME_SAMPLES` | `xma.rs:21-27` | 2048, 512, 128. |
| `packet` | `xma.rs:56` | Parse a packet header. |
| `read_frame_into_with_cursor` | `xma.rs:155` | Sequential frame reader with O(1) packet index. |
| `Decoder::new` / `decode` / `flush` / `reset` | `xma.rs:991`, `:1065`, `:1092`, `:1059` | The frame decoder. |
| `imdct_half` | `xma.rs:523` | Inverse MDCT via FFT. |
| `Kernels` | `xma.rs:800` | Scalar vs AVX2+FMA selection. |
| `Vlc` | `xma.rs:371` | Two-level Huffman reader. |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `LARP_XMA_SIMD` | on when CPU has AVX2+FMA | `0` forces the scalar maths (same output, slower). Read once per process. | `xma.rs:808` |
| `VLC_PRIMARY_BITS` (constant) | 11 | First-level Huffman table size. | `xma.rs:365` |

`LARP_XMA_SIMD` is also listed in larp-gpu's settings manifest (`crates/larp-gpu/src/pipeline/manifest.rs:225`).

## Log messages
None in this crate. Errors are `XMA: <reason>` (`xma.rs:38-42`), for example `XMA: frame overread`, `XMA: subframe length`, `XMA: reserved bit`. larp-hle logs "XMA frame: did not decode" at debug level for the first two per voice (`audio.rs:1210`).

## Performance
- Per frame: a few hundred Huffman reads, up to four small IMDCTs per channel, windowing. Roughly tens of microseconds per frame per voice on a modern core **(unsure: no benchmark in the file)**. With dozens of voices that is still well under 1 ms per 10 ms of audio on the 5600G.
- No allocation per frame after warm-up: stack FFT buffers for real sizes (`xma.rs:537-549`), reused frame buffer, per-voice decoder. `Decoder` is about 8 KB (two channels of float arrays) and is `Clone`.
- FFT runs in `f64` (4 lanes per AVX2 register). An `f32` FFT would be about twice as wide, but would change output bits.
- Irrelevant to the GPU bottleneck; affects CPU only slightly.

## Risks, bugs and oddities
- **Lead-in retained:** VODKA's output keeps the first half-frame of overlap that FFmpeg drops, so its samples are offset by 576 per channel versus FFmpeg in the test (`xma.rs:2143-2150`). larp-hle handles start skips separately (`audio.rs:833`). Low.
- **Overlong frame tolerated:** like FFmpeg it keeps samples when `len != consumed + 2` (`xma.rs:1128-1131`). Low.
- `Decoder::new` silently clamps channel counts above 2 to stereo (`xma.rs:992`, test `xma.rs:2068`); a 5.1 XMA stream would decode only two channels. XMA2 streams on console are mono/stereo per stream, so low.
- The escape path in run-level coding `break`s on a broken escape (`xma.rs:1300-1305`), matching FFmpeg. Fine.

## How it could be improved
1. **Decode XMA voices on a worker pool in parallel** if profiling shows the audio thread near its deadline when many voices play (caller side in larp-hle). **[stutter]** Impact low-medium, effort medium.
2. **Add a micro-benchmark** (frames per second per core) so CPU cost can be tracked. **[maintainability]** Impact low, effort small.
3. **Pre-decode short, frequently used sound effects once** and cache the PCM. **[stutter]** Impact low, effort medium (larp-hle).
4. Optional `f32` FFT path for lower CPU use (would need new reference outputs). **[low-end]** Impact low, effort medium.

## Related
- [[larp-hle - audio]], [[larp-hle - apu]] (Opus path)
- [[larp-opus - libopus decoder]]
- [[larp-formats - crate overview]]
