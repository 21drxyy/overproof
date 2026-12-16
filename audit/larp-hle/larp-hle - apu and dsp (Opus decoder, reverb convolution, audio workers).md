---
crate: larp-hle
files:
  - crates/larp-hle/src/modules/apu.rs (794 lines)
  - crates/larp-hle/src/modules/apu/workers.rs (371 lines)
  - crates/larp-hle/src/modules/apu/workers/producer.rs (161 lines)
  - crates/larp-hle/src/modules/dsp.rs (880 lines)
lines: 2206
tags: [audio, audit, audit/larp-hle, topic/audio, topic/threads]
aliases: [xapu.dll, XApuConnect, Opus decoder, libopus, opus-pure, chad.dll, XDsp, audio DSP, reverb, convolution, impulse response, larp-apu, larp-dsp, audio worker pool, LARP_OPUS, LARP_AUDIO_ASYNC, LARP_AUDIO_LOGICAL_CAP, LARP_AUDIO_TIMING]
---
# Opus audio decoder (xapu.dll), reverb DSP (chad.dll) and the audio worker threads

**In one paragraph:** Besides XMA (see [[larp-hle - audio (APU heap, audio coprocessor and XMA decoder)]]), the console has two more audio helpers that games use through system DLLs. `xapu.dll` decodes **Opus** packets (a modern compressed audio format) into float samples; `chad.dll` is a DSP that runs **convolution reverb** (it mixes a sound with a recorded "impulse response" of a room to make it sound like it is in that room). Overproof emulates both on the CPU. By default the heavy work runs on dedicated high-priority worker threads (`larp-apu-N` and `larp-dsp-N`) so the game's own audio mixer thread is not slowed down. `workers.rs` sizes and runs those pools; `producer.rs` is optional timing instrumentation.

## At a glance
| | |
|---|---|
| Job | Emulate `xapu.dll` (Opus decode) and `chad.dll` (convolution reverb); own the audio worker pools |
| Runs on | Title calls on its audio threads; work on `larp-apu-0..N` (Opus) and `larp-dsp-0..N` (reverb) |
| Hot path? | Yes, audio: one Opus command per packet per stream, one DSP command per 1024-frame block (21.3 ms) per reverb channel |
| Depends on | `larp_opus` (libopus 1.5.2 bindings), `opus_pure`, [[larp-hle - placement]], [[larp-hle - waits]] (title `Sleep` hook for timing) |
| Used by | The title's audio middleware |

## How it works

### Opus decoder (`apu.rs`)
1. **Connect** (`XApuConnect`, `apu.rs:370-448`): the title asks for one "processing kind" with 1 to 500 streams, 1 to 16 queued commands per stream, and a memory size. Only plain Opus decode (kind 1) is implemented; anything else logs "audio decoder: processing kind not implemented" and returns `E_NOTIMPL` (`apu.rs:386-394`). The title's packet/output memory is a zeroed host allocation (`apu.rs:398-405`). If asked, an auto-reset Windows event is created to signal results (`apu.rs:406-411`).
2. **Enqueue** (`XApuEnqueueCommand`, `apu.rs:466-509`): the command is parsed (activate, deactivate, reset, notify, process). `enqueue` (`apu.rs:511-558`) reserves a result slot **in submission order** under the connection lock, refuses with `QUEUE_FULL` if that stream already has `commands_per_stream` outstanding, and dispatches the job while still holding the lock (so a packet cannot overtake its stream's activation, LarpCity #3858, `apu.rs:552-555`).
3. **Dispatch**: if `LARP_AUDIO_ASYNC` is on (default), the job goes to the Opus worker pool, always to queue `stream % workers` so each stream's commands stay in order (`workers.rs:114-133`). If sending fails, or async is off, the job runs inline on the title's thread (`apu.rs:501-507`).
4. **Run** (`run`, `apu.rs:283-306`): executes inside `catch_unwind`; a panic deactivates that stream and returns `E_FAIL` with an error log. The result is written into the slot, `done` is published with release ordering, and the event is set if the command asked for a signal (or if signalled results are still owed, LarpCity #3858).
5. **Execute** (`apu.rs:308-364`): *Activate* reuses a spare decoder with the same channel count if possible (`apu.rs:317-327`) or makes a new one at 48 kHz (1 or 2 channels only). *Deactivate* returns the decoder to the spare list. *Reset* resets decoder state. *Process* decodes one packet.
6. **Process** (`apu.rs:562-630`): decodes into a thread-local float buffer sized for the longest Opus packet (5760 frames = 120 ms, `apu.rs:56`), keeps frames from `first_frame` for at most `frame_count` and what fits in the output, and writes them interleaved, or de-interleaved for stereo if the connection asked (`apu.rs:606-616`). Bad packets return `BAD_PACKET`; packets giving 0 frames are logged.
7. **Dequeue** (`XApuDequeueResult`, `apu.rs:650-672`): results come out **strictly in submission order**; if the oldest is not done yet the title gets `PENDING_RESULTS` and polls again, even if later ones finished (tests at `apu.rs:701-794`). `XApuGetResultCount` counts the finished prefix.
8. **Disconnect** (`apu.rs:450-464`): waits (1 ms sleep loop) until no command is in flight (`dsp::wait_until_none`, `dsp.rs:179-189`, error log after 5 s), closes the event and frees the memory.

**libopus vs opus-pure** (`apu.rs:139-201`): default is the C libopus 1.5.2 (logged once at info). `LARP_OPUS=pure` (or `opus-pure` or `0`) switches to the pure-Rust `opus_pure` decoder.

### Convolution reverb DSP (`dsp.rs`)
1. **Connect** (`XDspConnectWithMaximumStreamLimit`, `dsp.rs:511-544`): validates the title's memory size (64 KiB to 500 MiB), impulse-response seconds (at most 128), streams (at most 256) and channels (at most 2). The title's memory block is not used.
2. **Activate** (`XDspActivate`, `dsp.rs:572-639`): validates the stream shape (`valid`, `dsp.rs:560-570`), counts it against the stream limit, and **only for mono convolution of 1024-frame blocks** builds a `conv::Convolver` from the title's impulse response (copied once, `dsp.rs:606-615`). Every other kind of stream produces silence (shortcut at `dsp.rs:21-23`). The title's actual use (per the file comment, `dsp.rs:12-20`): one wet-only convolution on each channel of two reverb submixes, so **4 mono streams**, each fed one 1024-frame block per command (4 mixer blocks of 256 frames).
3. **Submit** (`XDspSubmitCommand`, `dsp.rs:659-706`): bumps the stream's `submitted` ticket in the status block the title polls. In async mode it reserves one of **2 in-flight slots** for the stream (`MAX_IN_FLIGHT`, `dsp.rs:85`); if both are busy **the title's mixer thread waits** on a condition variable (`Blocks::reserve`, `dsp.rs:106-133`, warns once). The input block is copied into a spare buffer and sent to the DSP pool keyed by stream id.
4. **Run** (`dsp.rs:708-758`): locks the stream's convolver, convolves (inside `catch_unwind`; a panic outputs silence and disables that stream's reverb), writes `result`, a release fence, then `completed = ticket`. The title checks `completed` one block later; a late block counts as an overrun on the title's side (`dsp.rs:7-10`).
5. **Deactivate** waits for in-flight blocks (5 s error log, then waits forever, `dsp.rs:148-172`).

**The convolver** (`conv`, `dsp.rs:211-500`): uniformly partitioned frequency-domain convolution. The impulse response is already stored by the title in the coprocessor's own format: 2048-float partitions of interleaved complex bins, with a trailing marker partition starting with `0xFFFFACE1` (`dsp.rs:218-220`, `370-397`). Each block: zero-pad 1024 input samples to 2048 (replacing NaN/infinity with 0, LarpCity #5132, `dsp.rs:400-404`), forward FFT, store the spectrum in a ring, multiply-accumulate every ring entry with the matching IR partition, mirror to a Hermitian spectrum, inverse FFT, take the second half, apply a linear gain ramp from `gains[0]` to `gains[1]` (`dsp.rs:399-469`). The FFT is a home-made radix-2 split real/imaginary FFT with a precomputed plan (`dsp.rs:225-355`), written to auto-vectorise.

### Worker pools (`apu/workers.rs`)
- **Sizing** (`Pool::count`, `workers.rs:29-38`): Opus workers = logical frame threads / 4, clamped 1 to 4; DSP workers = physical fast cores / 8, clamped 1 to 2. Inputs come from [[larp-hle - placement]] (`effective_frame_threads`, `physical_fast_cores`, `workers.rs:62-63`). On the owner's 6-core/12-thread 5600G: **3 Opus workers, 1 DSP worker** (test `workers.rs:290`).
- `LARP_AUDIO_LOGICAL_CAP=N` caps both counts used for sizing (`workers.rs:47-57`); e.g. `8` gives 2 Opus + 1 DSP.
- **Threads** (`spawn`, `workers.rs:136-158`): named `larp-apu-i` / `larp-dsp-i`, each calls `placement::audio_thread(Some(THREAD_PRIORITY_HIGHEST), name, audio_mmcss())`: affinity to audio cores, power throttling off, priority HIGHEST, Pro Audio only if `LARP_AUDIO_MMCSS=1`. They block on `mpsc::Receiver::recv` (no polling). Spawn failure panics (`expect("audio worker thread")`).
- **Timing mode** (`LARP_AUDIO_TIMING=1`, `workers.rs:14-21`, `84-112`, `160-251`): each job carries its send time; per worker, every 5 s, a stats window (jobs, max queue wait, max work time, count of waits and work of 5 ms or more) is sent to a separate `larp-audio-timing` thread that logs it, at most 60 reports per worker. Logging is kept off the audio threads (`workers.rs:208`).

### Producer sleep timing (`apu/workers/producer.rs`)
Only in timing mode. The title's `Sleep` is hooked ([[larp-hle - waits]], `waits.rs:33-38`). For a `Sleep(1..5 ms)` on a thread that submitted audio work in the last 100 ms (`RECENT`, `producer.rs:10`), the real sleep time is measured; every 5 s the thread's stats (calls, sleeps late by 1 ms or more, sleeps longer than one 256-sample period, worst excess and the title code offset that called it) are logged (`producer.rs:21-46`, `88-113`). This answers "is Windows waking the game's audio producer late?" without pretending to detect underruns (`producer.rs:1-3`).

## File by file
- **`apu.rs`** (794 lines): `xapu.dll` exports, Opus connection/queue/result logic, decoder choice. Two tests: out-of-order worker completion only publishes the ready prefix (`apu.rs:701-743`); result reservation stays exclusive through dispatch and `QUEUE_FULL` on the third command (`apu.rs:745-794`).
- **`apu/workers.rs`** (371 lines): pool sizing, thread spawn with audio scheduling, plain vs timed queues, stats windows, reporter thread. Tests: sizes per logical count and cap; sizes from simulated topologies (including 6 cores with/without SMT and with E-cores); timing opt-in; queue/work separation; bounded reporting; routing by stream and returning unsent jobs.
- **`apu/workers/producer.rs`** (161 lines): per-thread short-sleep statistics for recent producers. Tests: excess vs period accounting and worst-call pairing; only recent producers record.
- **`dsp.rs`** (880 lines): `chad.dll` exports, stream state, in-flight limit, the convolver and FFT, `wait_until_none` helper shared with `apu.rs`. Tests: partition order kept as the ring wraps; a full stream parks until a completion and drains; in-place convolution silences only invalid samples.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `XApuConnect` / `XApuDisconnect` | `apu.rs:370-464` | Open/close an Opus connection |
| `XApuEnqueueCommand`, `enqueue` | `apu.rs:466-558` | Parse, reserve result slot, dispatch |
| `run`, `execute`, `process` | `apu.rs:283-364`, `562-630` | Worker-side decode |
| `XApuDequeueResult`, `XApuGetResultCount` | `apu.rs:650-685` | In-order result retrieval |
| `Decoder` (Lib/Pure) | `apu.rs:139-201` | libopus or opus-pure |
| `asynchronous()` | `apu.rs:265-272` | `LARP_AUDIO_ASYNC` switch (shared with DSP) |
| `Workers<J>`, `Pool`, `Config` | `workers.rs:23-134` | Pool sizing and routing |
| `spawn` | `workers.rs:136-158` | Creates `larp-apu-*` / `larp-dsp-*` threads |
| `Window`, `reporter` | `workers.rs:176-251` | Timing statistics |
| `timed_sleep`, `submitted` | `producer.rs:88-113` | Producer sleep measurement |
| `XDspConnectWithMaximumStreamLimit`, `XDspActivate`, `XDspSubmitCommand`, `XDspDeactivate`, `XDspDisconnect` | `dsp.rs:511-706` | DSP exports |
| `Blocks` | `dsp.rs:89-173` | 2-slot in-flight limit and drain |
| `conv::Convolver::process`, `conv::fft` | `dsp.rs:306-469` | The reverb math |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `LARP_AUDIO_ASYNC` | on (`0` turns off; always off in tests) | Run Opus decode and DSP convolution on worker threads instead of the title's audio thread | `apu.rs:265-272` |
| `LARP_OPUS` | libopus | `pure`, `opus-pure` or `0` switch to the Rust decoder | `apu.rs:146-158` |
| `LARP_AUDIO_LOGICAL_CAP` | none | Caps logical and physical counts used to size the pools | `workers.rs:64` |
| `LARP_AUDIO_TIMING` | off (`1` only) | Queue/work/sleep timing logs, extra reporter thread, hooks title `Sleep` | `workers.rs:18-21` |
| `LARP_AUDIO_MMCSS` | off | Pro Audio registration for these workers (read in [[larp-hle - placement]]) | `workers.rs:149` |
| `LARP_AUDIO_CORES` | `fast` | Which cores audio threads are bound to (read in placement) | via `audio_thread` |
| `MAX_IN_FLIGHT` (const) | 2 | DSP blocks in flight per stream before the title waits | `dsp.rs:85` |
| `MAX_FRAMES` (const) | 5760 | Largest Opus packet (120 ms) | `apu.rs:56` |
| Stream/command limits (const) | 1-500 streams, 1-16 commands/stream | Connect validation | `apu.rs:380-385` |
| `INTERVAL`, `REPORTS_PER_WORKER`, `SLOW`, `RECENT` (const) | 5 s, 60, 5 ms, 100 ms | Timing mode | `workers.rs:160-163`, `producer.rs:10` |

## Log messages
| Message | Level | Meaning |
|---|---|---|
| `audio decoder: Opus packets decoded with libopus 1.5.2 (set LARP_OPUS=pure for opus-pure)` | info | Decoder choice |
| `audio: Opus decode and DSP convolution on dedicated threads (LARP_AUDIO_ASYNC)` | info | `on=true/false` |
| `audio: worker scheduling` | info | (from placement) role, priority, whether raised, MMCSS |
| `audio: worker pool sizing` | info | Only with timing or a cap: computed pool sizes |
| `audio decoder: connected` | debug | Opus connection made |
| `audio decoder: processing kind not implemented` | warn | Title wanted resampling; not supported |
| `audio decoder: a command panicked; stream deactivated` | error | Decoder crash, stream turned off |
| `Opus stream: activation refused` / `packet for a stream not active` / `packet did not decode` / `packet gave no frames` | debug | Temporary "phone audio" diagnostics, first 20 then powers of two |
| `audio: still waiting after 5 s for worker threads to drain` | error | Disconnect stuck |
| `audio DSP: connected` | debug | DSP connection |
| `audio DSP: a block waited for room, 2 of its stream's blocks still in flight (said once)` | warn | The title's mixer thread had to wait for the DSP worker: reverb falling behind |
| `audio DSP: block reserved while previous block still running` | debug | First 5 times a block started before the previous finished |
| `audio DSP: deactivate still waiting after 5 s for worker threads to drain` | error | Teardown stuck |
| `audio DSP: convolution panicked; outputting silence and disabling stream reverb` | error | Reverb disabled for that stream |
| `audio DSP: disconnected with streams still active; keeping connection alive for them` | warn | Intentional leak to stay safe |
| `audio: worker timing since last report` | info | Timing mode stats |
| `audio: short title sleeps on a recent queue producer` | info | Timing mode: title audio thread sleep accuracy |
| `audio: timing reporter unavailable` | warn | Reporter thread failed to start |

## Performance
- **Threads on the owner's PC**: 3 Opus + 1 DSP at `THREAD_PRIORITY_HIGHEST`, plus the 2 XMA decoders at time-critical (see the audio thread table in [[larp-hle - audio (APU heap, audio coprocessor and XMA decoder)]]). The Opus/DSP threads sleep in `recv` when idle, so they cost nothing between jobs.
- **Opus cost**: one libopus decode per packet; libopus is well optimised. A 46 KB thread-local scratch buffer per worker (`apu.rs:279-281`, `581-584`), no per-packet allocation.
- **Convolution cost (estimate, unsure)**: per block, two 2048-point FFTs plus `partitions x 1024` complex multiply-adds. For an impulse response of about 2 s (about 94 partitions) that is on the order of 1 million floating-point operations per block, times 4 streams every 21.3 ms: a few percent of one core. Cost grows linearly with impulse-response length.
- **Copies**: each DSP block copies 4 KB of input (`dsp.rs:672-680`), reusing one spare buffer per stream.
- **Title-thread waits**: the DSP 2-slot limit can block the title's mixer if the single DSP worker falls behind (`dsp.rs:106-116`); Opus never blocks the title on enqueue (it returns `QUEUE_FULL` instead).
- **Video memory**: none.

## Risks, bugs and oddities
1. **Single DSP worker for all reverb streams on a 6-core CPU** (`workers.rs:35`): all 4 streams share one thread. If it is preempted (for example by time-critical XMA threads on the same core), the title's mixer can block in `reserve` (`dsp.rs:108-116`). Medium.
2. **Worker thread spawn panics** on failure (`workers.rs:154`) rather than falling back to inline execution. Low (thread creation rarely fails).
3. **Only mono 1024-frame convolution implemented**; other DSP modes output silence (`dsp.rs:21-23`, `741-745`). High confidence, by design; fine for this title.
4. **Rate conversion (resampling) not implemented** in `xapu` (`apu.rs:386-394`). Low for this title.
5. **`wait_until_none` sleeps in 1 ms steps forever** if a worker is wedged (`dsp.rs:179-189`); disconnect could hang. Low.
6. **Leaked connection** when the title disconnects with active streams (`dsp.rs:552-555`). Intentional; tiny. Low.
7. **Temporary diagnostics** (`odd`, `apu.rs:632-648`) take a global mutex on bad packets. Low.

## How it could be improved
1. **[stutter] [low-end]** On 6-core PCs, try `LARP_AUDIO_LOGICAL_CAP=8` (2 Opus workers instead of 3, still 1 DSP) to reduce high-priority threads competing with the render and driver threads; measure with `LARP_AUDIO_TIMING=1`. Impact low to medium, effort small (setting).
2. **[stutter]** Replace the radix-2 complex FFT with a real-input FFT (half-size complex FFT plus post-processing), roughly halving transform cost, and use explicit SIMD for the multiply-accumulate. Impact low (already cheap), effort medium.
3. **[stability]** Fall back to inline execution if a worker thread cannot be spawned instead of panicking (`workers.rs:154`). Impact low, effort small.
4. **[stutter]** Make the DSP in-flight wait non-blocking (output the previous block or silence and count an overrun) so the game's time-critical mixer never sleeps on our condition variable. Impact low to medium, effort medium.
5. **[maintainability]** Remove the temporary "phone audio" `odd` logging once that investigation is closed. Impact low, effort small.

## Related
- [[larp-hle - audio (APU heap, audio coprocessor and XMA decoder)]] (includes the full audio thread table)
- [[larp-hle - placement]]
- [[larp-hle - waits]]
