---
crate: larp-hle
files:
  - crates/larp-hle/src/modules/audio.rs (1861 lines)
lines: 1861
tags: [audio, audit, audit/larp-hle, topic/audio, topic/threads]
aliases: [audio, AcpHal, acphal.dll, APU heap, ApuAlloc, XMA, XMA decoder, larp XMA decoder, SHAPE, audio coprocessor, audio threads, audio thread priorities, LARP_AUDIO_PRIORITY, LARP_AUDIO_BUFFER_MS, LARP_XMA_HOLD_MS, LARP_XMA_REFILL]
---
# Console audio hardware: APU memory, the audio coprocessor and the XMA decoder

**In one paragraph:** The Xbox Series has dedicated audio hardware. Games talk to it through a system DLL called `AcpHal.dll`. This file pretends to be that DLL. It hands out "APU memory" (memory the audio chip can see, addressed by 32-bit "device addresses"), it answers the audio coprocessor's command queue (every command "finishes" instantly), and, most importantly, it **decodes XMA** (Microsoft's compressed console audio format) on two background threads of ours, writing 16-bit PCM into the rings the game reads. Everything else the console's SHAPE audio block does (resampling, EQ, filters, mixing through "flowgraphs") is **not emulated**; voices that need it stay silent. The game mixes the decoded audio itself and sends it to Windows through the normal PC audio path (WASAPI). The middleware (fmod) sets up the coprocessor inside `System_Create` and waits for the first command acknowledgement (`audio.rs:1-15`).

## At a glance
| | |
|---|---|
| Job | Emulate `acphal.dll`: APU heap, SHAPE context arrays, coprocessor command/message queue, XMA decoding |
| Runs on | Title threads (calls), plus **2 XMA decoder threads** (`larp XMA decoder 0/1`) started on the first enabled voice |
| Hot path? | Yes for audio: the game's time-critical mixer thread calls `submit` (command 18 "advance read") many times per second; decoders wake every 2 ms while any voice plays |
| Depends on | [[larp-formats - xma]] (frame parser, decoder), [[larp-hle - placement]] (thread affinity/priority/Pro Audio), [[larp-gpu - host]] (`on_report` diagnostics line) |
| Used by | The title's audio middleware through `acphal.dll` imports; [[larp-hle - apu and dsp (Opus decoder, reverb convolution, audio workers)]] shares `E_INVALIDARG` etc. |

## How it works

### 1. The APU heap (audio memory)
- On the console, audio memory has a 32-bit device address the audio chip uses, plus a normal CPU address. Here each allocation is a normal zeroed host allocation (`std::alloc::alloc_zeroed`, `audio.rs:220`) and a device address is carved out of a free list in a fake 32-bit address space starting at `0x0001_0000` (`APU_BASE`, `audio.rs:136`; first-fit search `Heap::take`, `audio.rs:180-197`; merging on free `give_back`, `audio.rs:199-210`).
- The heap map is one global `RwLock<Heap>` (`audio.rs:128`) holding blocks by host address and by device address. Comment at `audio.rs:125-127`: hold it only briefly, because the mixer (title audio thread) can need it.
- `heap_alloc` takes the write lock twice so the (possibly large) zeroing allocation happens **outside** the lock (`audio.rs:217-221`). Allocations of 32 MB or more are logged (`audio.rs:238-240`).
- Exports: `ApuCreateHeap` (sizes accepted but **not enforced**, `audio.rs:258-272`), `ApuAlloc` (align must be a power of two and at least 4, `audio.rs:297-318`), `ApuFree`, `ApuMapApuAddress` (device to host), `ApuMapVirtualAddress` / `ApuIsVirtualAddressValid` (host to device, `audio.rs:274-331`).
- **Pins and writes.** A decoder reading XMA input packets "pins" the byte range (`Input::pin`, `audio.rs:85-96`), recorded in the block's `inputs` list. Any write into APU memory (ring blocks, notification words) goes through `Heap::with_writable` (`audio.rs:148-165`), which refuses to write over a pinned range. The mixer thread only `try_lock`s (`Writer::Mixer`, `audio.rs:158`) so it never waits. Each `Block` is in an `Arc`, so freeing memory while a decoder is still reading it only drops the map entry; the bytes live until the decoder lets go (`audio.rs:70-76`, test at `audio.rs:1729-1765`).

### 2. SHAPE context arrays
- `AcpHalAllocateShapeContexts` (`audio.rs:350-382`) reads six counts (rate conversion, EQ/compression, filter/volume, DMA, XMA, PCM) and allocates each array from the APU heap at 256-byte alignment, sized `count * CONTEXT_BYTES[i]` (`[32, 256, 256, 16, 64, 256]`, `audio.rs:346`).
- It then builds the XMA state (`Xma::new`, one `Slot` per XMA context, `audio.rs:614-622`) and **pre-allocates scratch buffers for every XMA context** (`BUFFERS`, `audio.rs:380`) so no allocation happens later on the audio path.
- `AcpHalReleaseShapeContexts` resets the XMA state and frees the arrays (`audio.rs:384-395`).

### 3. The audio coprocessor object (`AcpHalCreate`)
- `AcpHalCreate` returns a COM-like object with six methods: connect, disconnect, submit, pop_message, message_count, release (`audio.rs:1389-1413`, `1522-1540`).
- `submit` (`audio.rs:1444-1500`) is where the game sends commands. It logs each new command number once ("audio coprocessor: first command of this kind"). Then:
  - `REGISTER_MESSAGES` (2) / `UNREGISTER_MESSAGES` (3) change the message mask.
  - `LOAD_FLOWGRAPH` (1) immediately posts "flowgraph completed" without doing anything.
  - XMA commands (5 enable, 6 enable many, 7 disable, 8 disable many, 18 advance read) go to `xma_command` (`audio.rs:1303-1322`).
  - Every other command is **acknowledged but ignored** (shortcut, `audio.rs:1477-1480`).
  - If the command has an id, a "command completed" message is posted with the current audio frame number (375 frames of 128 samples per second, `audio.rs:1335`, `1363-1365`).
  - If the command names a notification word, `1` is written into it (`Heap::notify`, `audio.rs:167-177`). A misaligned or pinned-over word is rejected with a warning and `E_INVALIDARG` (`audio.rs:1490-1498`).
- Messages queue in a `VecDeque` capped at the size given to `connect`; overflow increments a "dropped" counter carried in the next message (`State::post`, `audio.rs:1369-1386`).
- The state mutex is **not** held across XMA commands, so the game's message reads never wait behind a decoder (`audio.rs:1461-1464`).

### 4. The XMA decoder (the important part)
An XMA context is 16 words (64 bytes) in the shared context array. The bit layout titles use is documented in the comment at `audio.rs:399-414`: two input buffers of 2 KiB packets, an output ring of 256-byte blocks (16-bit PCM), a read block the game advances by command 18, a write block the hardware advances, a "writable" bit, loop points, sample rate (24/32/44.1/48 kHz) and stereo flag.

**Two locks per context** (`audio.rs:419-436`): `ring` guards only the ring words both sides write; `voice` guards the decoding state. The decoder holds `voice` for one output block at a time and then moves to the next context, so commands from the game's time-critical mixer never wait long, and after a level load every voice gets its first block before any voice gets a second.

Step by step:
1. **Enable** (command 5/6, `Xma::enable`, `audio.rs:817-841`): clears the error field, takes pre-allocated buffers, sets the start skip (subframes to drop), sets the context's bit in `active_mask`, and wakes the decoder that owns this context.
2. **Decoder threads** (`wake_decoder_slot`, `audio.rs:1250-1294`): created lazily on the first enable. Two workers (`XMA_WORKERS = 2`, `audio.rs:1245`); worker 0 owns even context numbers, worker 1 odd ones (`audio.rs:932-937`). If one spawn fails, the surviving worker owns all.
3. **Each pass** (`pump_partition`, `audio.rs:929-977`): collect active contexts from the bitmask, then loop up to 64 rounds; each round calls `step_tuned` on every still-busy voice. A pass that takes 4 ms or more logs "XMA decoding: a slow pass" (`audio.rs:967-970`).
4. **`step_tuned`** (`audio.rs:981-1048`): if the ring is full (not writable), decode up to 2 frames ahead into the voice's PCM queue until it holds `LARP_AUDIO_BUFFER_MS` worth (default 60 ms). If the ring is writable, decode until at least one 128-sample block is ready (giving up after 16 empty steps) and write it (`fill_block`, `audio.rs:1063-1103`), then publish the new write block under the `ring` lock (`publish`, `audio.rs:1106-1111`). When write catches up with read, "writable" is cleared.
5. **`decode`** (`audio.rs:1160-1243`): picks the current valid input buffer, pins its packets, reads one XMA frame (using a packet cursor for O(1) sequential reads, `audio.rs:523-524`), decodes it with [[larp-formats - xma]], handles loop end/start and loop counts (255 = forever), drops start/loop skip samples, and advances the bit position. A frame that fails to decode is counted and the first two are logged ("XMA frame: did not decode").
6. **Running dry** (`input_ready`, `audio.rs:1119-1157`): when both inputs are empty, the context's error field is set to "input invalid" at once (so the game refills), but the voice is kept warm for `LARP_XMA_HOLD_MS` (default 50 ms). After the hold, the decoder is flushed, the voice is marked ended, and the tail is padded out. With `LARP_XMA_REFILL` on (default), new input restarts an ended voice.
7. **Advance read** (command 18, `Xma::advance_read`, `audio.rs:894-923`): runs on the game's mixer thread. Moves the read block, sets "writable", and **opportunistically refills** freed blocks from already-decoded PCM if it can `try_lock` the voice, so the mixer often gets fresh audio without waiting for a decoder wake-up. Always wakes the owning decoder afterwards.
8. **Disable** (command 7/8, `Xma::disable`, `audio.rs:843-891`): clears the mask bit, returns buffers to the pool, logs a trace summary, and (temporary "phone audio" debugging) logs up to 200 voices that had bad frames or were silent.

### 5. Audio threads on a 6-core CPU (all of Overproof's audio, in one place)
This table also covers the threads in [[larp-hle - apu and dsp (Opus decoder, reverb convolution, audio workers)]]. Counts are for the owner's Ryzen 5 5600G (6 cores, 12 threads, no E-cores), using the pool-size test at `crates/larp-hle/src/modules/apu/workers.rs:290` (6 cores with SMT gives 3 Opus workers and 1 DSP worker). If `LARP_CORES` restricts the frame pool, `effective_frame_threads` can be smaller **(unsure)** how it resolves on this exact PC.

| Thread name | Count on 5600G | Priority | Pro Audio (MMCSS) | How it waits | Created |
|---|---|---|---|---|---|
| `larp XMA decoder 0`, `1` | 2 | `THREAD_PRIORITY_TIME_CRITICAL` (15) unless `LARP_AUDIO_PRIORITY=0/off` (`audio.rs:1261-1265`) | yes when `LARP_AUDIO_PRIORITY` is on (same switch) | `park_timeout` 2 ms while any voice is enabled, 20 ms when idle, also woken by every enable/read command (`audio.rs:1278-1279`) | First XMA enable |
| `larp-apu-0..2` (Opus) | 3 = logical/4 clamped 1..4 | `THREAD_PRIORITY_HIGHEST` (2) | only with `LARP_AUDIO_MMCSS=1` | blocks on a channel, no polling | First async Opus command |
| `larp-dsp-0` (reverb) | 1 = physical/8 clamped 1..2 | `THREAD_PRIORITY_HIGHEST` | only with `LARP_AUDIO_MMCSS=1` | blocks on a channel | First async convolution block |
| `larp-audio-timing` | 0 (1 with `LARP_AUDIO_TIMING=1`) | normal | no | channel | First worker pool in timed mode |
| `larp timing probe` | 0 (diagnostics builds with trace logging only) | normal | no | sleeps 1 s | `timing_probe()` (`audio.rs:34-49`) |
| the title's own mixer thread | title's | title asks for time-critical | with `LARP_AUDIO_MMCSS=1` (see [[larp-hle - placement]]) | title code | title |

All of these go through `placement::audio_thread` (`audio.rs:1265`), which sets the console floating-point mode, binds the thread to the "audio cores" (`LARP_AUDIO_CORES`, default `fast` = same cores as the frame pool), disables Windows power throttling for the thread and raises its priority. So on the owner's PC, up to **6 high-priority audio threads** share the same 12 logical CPUs as the game's render and frame threads.

**CPU cost (estimates, unsure):** each XMA decoder thread wakes about 500 times per second while audio plays. Each wake is cheap if nothing is due, but at time-critical priority it **preempts** whatever game thread was on that core. Real decoding cost depends on how many voices are active; the code's own threshold for a "slow pass" is 4 ms. Opus/DSP workers only run when the game submits work.

## File by file
- **`audio.rs`** (1861 lines): everything above. Tests (`audio.rs:1560-1861`) cover: active-mask bookkeeping and the single-worker fallback; a race where an enable arrives between the idle scan and `park`; that ready PCM goes to the ring before decoding ahead; that the mixer defers a busy mapping without losing PCM; that ring writes exclude pins and respect allocation boundaries; that a pin in a later ring block blocks the first write; synchronous notification during frame extraction; that notifications need a whole aligned word; buffer reuse after disable; ring wraparound; the dry-hold behaviour; and heap range overflow checks. A diagnostics-only `count` module (`audio.rs:636-767`) has its own two tests for the "drained ring" classification.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `Heap`, `HEAP` | `audio.rs:114-211` | Device-address free list and block maps, one global `RwLock` |
| `Block`, `Input` | `audio.rs:60-112` | One allocation; a pinned input range (RAII) |
| `heap_alloc` / `heap_free` | `audio.rs:214-253` | Zeroed allocation plus device address |
| `ApuCreateHeap`, `ApuAlloc`, `ApuFree`, `ApuMap*`, `ApuIsVirtualAddressValid` | `audio.rs:260-331` | Exports |
| `AcpHalAllocateShapeContexts` / `Release...` | `audio.rs:350-395` | Context arrays and XMA state |
| `Tuning`, `tuning()` | `audio.rs:452-487` | Reads the four env vars once |
| `Voice`, `Slot`, `Xma`, `XMA` | `audio.rs:517-623`, `770` | Per-context decode state and locks |
| `Context` | `audio.rs:777-809` | Atomic access to the 16 context words |
| `Xma::enable/disable/advance_read/pump_partition` | `audio.rs:817-977` | The command and decoder entry points |
| `step_tuned`, `fill_block`, `publish`, `decode`, `input_ready` | `audio.rs:981-1243` | The decode loop |
| `wake_decoder_slot`, `DECODERS` | `audio.rs:1245-1300` | Thread creation and wake-ups |
| `submit` | `audio.rs:1444-1500` | Coprocessor command handler |
| `count::report` | `audio.rs:695-717` | Diagnostics report line |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `LARP_AUDIO_PRIORITY` | on | Anything but `0`/`off` makes XMA decoders time-critical **and** registers them for Pro Audio (MMCSS) | `audio.rs:481`, used `audio.rs:1263` |
| `LARP_AUDIO_BUFFER_MS` | 60 (max 500, `off` = 0, `1`/`on` = default) | How far ahead each XMA voice decodes; 0 disables decode-ahead and the mixer's opportunistic refill, and removes the 64-round cap | `audio.rs:482`, used `audio.rs:495`, `907`, `951`, `1011-1012` |
| `LARP_XMA_HOLD_MS` | 50 (max 1000) | How long a starved voice stays warm before it is ended | `audio.rs:483`, used `1137-1146` |
| `LARP_XMA_REFILL` | on | Lets an ended voice restart if the game gives it new input | `audio.rs:484`, used `1121` |
| `XMA_WORKERS` (const) | 2 | Decoder thread count | `audio.rs:1245` |
| Park times (const) | 2 ms active / 20 ms idle | Decoder rest between passes | `audio.rs:1278` |
| Rounds per pass (const) | 64 | Bound on decode-ahead per pass | `audio.rs:951` |
| Slow pass threshold (const) | 4 ms | Debug log | `audio.rs:968` |
| `CONTEXT_BYTES` (const) | `[32,256,256,16,64,256]` | Bytes per SHAPE context type | `audio.rs:346` |
| Related, read elsewhere | | `LARP_AUDIO_CORES`, `LARP_AUDIO_MMCSS` (see [[larp-hle - placement]]) | |

## Log messages
| Message | Level | Meaning |
|---|---|---|
| `audio memory: given to the title from our allocator` | debug | An APU allocation of 32 MB or more; counts toward the layer's memory, not the game's |
| `XMA: invalid duration, using the default` | warn | A bad value in `LARP_AUDIO_BUFFER_MS` or `LARP_XMA_HOLD_MS` |
| `XMA voice: enabled` / `XMA voice: disabled` | trace | Per-voice start/stop with statistics |
| `XMA voice: disabled with bad frames or no sound` | debug | Temporary debugging (first 200): a voice that produced only silence or had decode errors |
| `XMA voice: input used up and still enabled 1 s later (expected 0)` | debug | Temporary debugging: the game gave less data than it expects |
| `XMA frame: did not decode` | debug | Corrupt or unsupported XMA frame (first two per voice) |
| `XMA decoding: a slow pass` | debug | One decoder pass took 4 ms or more |
| `XMA decoder: worker failed to spawn` | warn | Thread creation failed; the other worker takes all contexts |
| `audio coprocessor: first command of this kind` | debug | First time a command number is seen |
| `audio coprocessor: message dropped` | trace | Message queue full |
| `audio: rejected invalid or overlapping notification write` | warn | A command's notification address was bad |
| `XMA since the last line: ...` | debug | Diagnostics builds: per-report XMA statistics |
| `Sleep(1): took` | trace | Diagnostics timing probe |

## Performance
- **Threads**: see the table in section 5. The two XMA threads are the highest-priority threads the layer creates. Waking every 2 ms at time-critical priority is the single biggest scheduling footprint of audio on a 6-core CPU.
- **Locks on the game's mixer thread**: `advance_read` takes the context's `ring` mutex with a blocking lock (`lock_for_command`, `audio.rs:901`), but the decoder only holds `ring` for the instant of publishing a block (`audio.rs:1045-1046`). Enable/disable take `voice` with a blocking lock and can wait for one block of decoding (at most two look-ahead frames plus up to 17 decode steps, `audio.rs:1013-1041`).
- **Allocations**: none on the steady path; voice buffers come from a pool created at context allocation (`audio.rs:380`, `505-515`). Memory per XMA context is roughly `2*(lead + 2*(FRAME_SAMPLES+128))` 16-bit samples plus a frame and an encoded-frame buffer (`audio.rs:494-503`); at 60 ms that is about 2,880 samples of lead per channel pair, a few tens of KB per context **(unsure of exact `FRAME_SAMPLES`)**.
- **Video memory**: none.
- **APU heap**: the game's audio memory is ordinary process memory from our allocator. With 64 GB of RAM this is not a concern on the owner's PC.

## Risks, bugs and oddities
1. **Cold decoder per enabled context, overlap buffer ignored** (`audio.rs:415-417`). Titles that chain contexts for one long sound may get audible seams. Confidence: medium (the code itself flags it).
2. **SHAPE units not emulated** (`audio.rs:10-11`, `1477-1480`): sounds that rely on SRC, EQ, filters or flowgraphs are silent. Confidence: high (by design).
3. **Heap sizes not enforced** (`audio.rs:258-259`): a title that relies on running out of APU memory would behave differently. Low.
4. **Time-critical polling**: 2 ms park loop at priority 15 on cores shared with the frame pool (`audio.rs:1278`). Can steal time slices from render/submission threads. Medium (impact on a 6-core CPU is plausible, not measured).
5. **Temporary debug code left in** ("TEMPORARY (phone audio)" at `audio.rs:575-576`, `859-874`, `985-1006`): harmless, but adds per-step checks and log lines. Low.
6. `Input::drop` uses `.unwrap()` on finding its own range (`audio.rs:109`); would panic if bookkeeping ever broke. Low.
7. `LARP_AUDIO_PRIORITY` couples two things (priority and MMCSS registration) for XMA while other audio threads use `LARP_AUDIO_MMCSS` (`audio.rs:1262`). Confusing for tuning. Low.

## How it could be improved
1. **[stutter] [low-end]** Make XMA decoders purely event-driven while rings are full: compute the time until the earliest ring needs a block (blocks last 2.7 ms at 48 kHz mono, `audio.rs:1275`) and park until then, instead of a fixed 2 ms. Fewer time-critical wake-ups competing with frame threads. Impact medium, effort medium.
2. **[stutter]** Offer `LARP_AUDIO_PRIORITY=0` as an experiment on 6-core PCs (keeps affinity, drops time-critical/MMCSS for XMA). Larger `LARP_AUDIO_BUFFER_MS` (for example 100) gives the lower priority more slack. Impact low to medium, effort small (settings only).
3. **[visual] (audio quality)** Keep decoder state between consecutive contexts of one voice using the overlap buffer (word 8) to remove seams. Impact low, effort medium.
4. **[maintainability]** Remove or gate the "TEMPORARY (phone audio)" diagnostics behind the diagnostics feature. Impact low, effort small.
5. **[maintainability]** Split `LARP_AUDIO_PRIORITY` into priority and MMCSS switches consistent with `LARP_AUDIO_MMCSS`. Impact low, effort small.
6. **[low-end]** Pin XMA decoders to the second SMT sibling of a core, or to `LARP_AUDIO_CORES=primary`-style cores away from the render thread, if measurements show contention. Impact unknown, effort small.

## Related
- [[larp-hle - apu and dsp (Opus decoder, reverb convolution, audio workers)]]
- [[larp-hle - placement]]
- [[larp-formats - xma]]
- [[larp-hle - waits]] (title `Sleep` hook)
- [[larp-hle - media and speech]]
