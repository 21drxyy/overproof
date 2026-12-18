# Overproof changelog

What Overproof adds on top of [VODKA](https://github.com/skuza-oss/vodka). VODKA's own changes are in [CHANGELOG.md](CHANGELOG.md).

Measurements come from one PC, the one Overproof is tuned for: Ryzen 5 5600G (6 cores, 12 threads), RTX 2070 8 GB without Resizable BAR, 64 GB DDR4-3200, SATA SSD, 1920x1080, native resolution with DLAA and frame generation off, driving the same city route. Each figure is one run, so treat small differences as noise. Switches marked *opt-in* are off by default until more runs back them.

## 0.1.0 - First release (based on VODKA 0.7.7)

### Performance

- **Send a frame's work to the GPU in parts as it is translated** (`LARP_STREAM_SUBMIT=1`, opt-in). The game submits batches of about 32 command lists; Overproof used to send nothing until every list in a batch was translated, while the GPU sat idle about 10 ms a frame. Finished front parts now go to the GPU while the rest is still being translated, and the batch's front is translated first. Design: [`audit/_meta/Design - send translated lists early.md`](audit/_meta/Design%20-%20send%20translated%20lists%20early.md).
- **Resume a parked translation first.** A translator thread that sets a half-done list aside for urgent work now puts it back at the front of the queue instead of the back, where it waited behind every other list (a 12 ms gap in one trace).
- **Keep the memory allocator's freed pages on PCs with 32 GB or more.** The low-RAM preset returned freed memory to Windows after 200 ms and committed it again page by page; larger PCs now keep it 10 s.
- **Keep address-memo answers that no change touched** (`LARP_MEMO_SELECTIVE=1`, opt-in, with a built-in checker `LARP_MEMO_CHECK=1`). The translators' address cache was emptied whenever anything in the world's memory map changed, about 82 times a frame in the city, keeping only about half its answers. It now drops only the answers whose memory actually changed.
- **Cache report.** Every 5 seconds the log shows how often the translation caches answer and how often they are emptied, so cache work is measured instead of guessed.
- **Texture pressure counted in seconds, not frames.** Far textures thinned under video-memory pressure came back after 450 frames: 7.5 s at 60 fps, but 22 s at 20 fps and up to 3 minutes with back-off. They now come back after 7.5 s whatever the frame rate.

Measured so far, same route (before → after the scheduling and allocator changes, with Windows Memory Integrity and its hypervisor turned off on the test PC):

| | Before | After |
|---|---|---|
| Real fps, average | 18.6 | 19.6 |
| Worst 1% of frames | 72 ms | 53 ms |
| Longest frame | 146 ms | 92 ms |
| Slow frames (stutters) | 468 | 266 |

The average barely moved, but stutters dropped by almost half.

Tested and rejected (kept here so nobody repeats them blind):

- **4 translator threads instead of 6** (`LARP_THIN_THREADS=4`): slow frames waited longer on translation (33 ms vs 26-30 ms) and stutters rose (8.8 vs 5.5 per 5 s). The default 6 stays.
- **Hold my FPS's crowd and traffic steps** barely move the frame rate on this PC: at the deepest step (crowds and traffic at 50%, draw distance 80%) fps did not rise, because lighting, shadows and command translation are the heavy work. A ladder with GPU steps (shadows, render scale) is planned.
- **The selective address memo** works (emptied 2 times a frame instead of 82, no stale answer in the checker), but kept answers only rose from 51% to 57%: most misses come from the memo's size, not from emptying. It stays opt-in.
- **Recording gameplay with Task Manager open** went with about 3 fps fewer and almost three times the stutters in back-to-back night runs (one run each), so benchmarks are taken without them.

### Features

- **Hold my FPS** (`hold_fps`: 30, 40, 45, 50 or 60). When the frame rate stays under the target, Overproof steps down a ladder live: fewer pedestrians, then less traffic, and only on the last two steps a shorter draw distance (never below 80% of yours, since a shorter distance brings pop-in closer). It steps back up when there is room, never above your own settings, and never saves anything. In the launcher (World) and F10, in all 13 languages, with a Hold row on the F9 panel.
- **GPU time on the F9 panel.** With the GPU profiler on (`LARP_CARD_TIMES=1`), F9 shows the GPU's measured work per frame and the five heaviest effects by name, using a names file for 113 of the game's shaders (`shaders/names.tsv`).

### Launcher and packaging

- Overproof's own name, violet theme, logo and update source (Overproof's GitHub releases only).
- An installer with optional desktop and Start menu shortcuts.
- The decoded archive cache can use up to 16 GB on 64 GB PCs.

### Process

- VODKA releases arrive on an `upstream` branch exactly as released, then merge into Overproof, so the diff between them is exactly what upstream changed.
- [`audit/`](audit/) documents every backend source file in about 270 notes (an Obsidian vault).
