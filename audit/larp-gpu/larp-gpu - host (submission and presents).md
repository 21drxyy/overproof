---
crate: larp-gpu
files: []
lines: 0
tags: [audit, audit/larp-gpu, topic/frame-submission, topic/index]
aliases: [host.rs, host overview, larp-gpu host, Host, host map, submission and presents]
---
# larp-gpu `host.rs`: map of the notes

**In one paragraph:** `crates/larp-gpu/src/host.rs` (19,951 lines) plus its six helper files in `host/` are the part of Overproof that owns your real graphics card: it creates the D3D12 device, turns the game's command lists into PC command lists, uploads changed data, sends work to the GPU **without waiting** (the "relay"), copies GPU results back into game memory, presents frames to the window and logs the frame-rate and hitch lines. This page lists the detailed notes, which together cover every line. It has no `files:` of its own.

## The notes, in file order
| Lines of `host.rs` / file | Note | What you will find |
|---|---|---|
| 1-1448, `copy_stream.rs`, `sweepfree.rs` | [[larp-gpu - host (core state, copy queue and object lifetimes)]] | The `Host` struct, render-target view cache, copy queue batching, safe freeing (`retire`/`bury`), idle sweep, RAM helpers, crash trail |
| 1449-2672 | [[larp-gpu - host (device start-up, card clock and failure)]] | Choosing the GPU, creating the device, feature checks, GPU-idle "card clock", fatal errors, thread hooks, hitch buckets |
| 2673-4121 | [[larp-gpu - host (host list fields, scratch memory and depth twins)]] | `HostList` fields, scratch memory pools, depth twin passes, DRED switches |
| 4122-4818, `card_compare_tests.rs` | [[larp-gpu - host (card-memory copies, compare and fetch)]] | GPU hash compare of card copies, in-flight fetch, heap scatter |
| 4819-7202 | [[larp-gpu - host (submission, flights and the relay)]] | Deferred steps, the relay design, settles, cross-queue order, doing copies on the GPU instead of waiting |
| 7203-8098 | [[larp-gpu - host (relay thread, landing and settling)]] | Relay threads, waiting for flights, copy-back, the per-frame relay log |
| 8099-9670 | [[larp-gpu - host (Host methods - lists and uploads before a submission)]] | Texture/mip uploads (pop-in), buffer uploads, copy queue sends |
| 9671-12615 | [[larp-gpu - host (Host methods - submit, queue order and crash data)]] | `Host::submit` step by step, landing, queue waits, DRED crash report |
| 12616-14699 | [[larp-gpu - host (HostList recording methods)]] | What happens per draw while the game records |
| 14700-15538 | [[larp-gpu - host (refresh batch, title memory copies and host buffers)]] | Parallel refreshes, crash-proof memory copies, GPU waits |
| 15539-17007 | [[larp-gpu - host (presenting, frame meter and hitches)]] | Present, swap chain, VSync/tearing, fps line, hitch line, frame pacing |
| 17008-18916 | [[larp-gpu - host (window, display mode and video memory)]] | VRAM budget, buffer kinds, borderless fullscreen, window |
| 18917-19951, `wait_test_support.rs`, `cardwait.rs` | [[larp-gpu - host (tests and wait test support)]] | Tests, the GPU-wait watchdog |
| `sendprep.rs` | [[larp-gpu - host (sendprep - submission timing)]] | Splitting big submissions so the GPU starts sooner |

## Where to look for common questions
- "Is my PC GPU- or CPU-limited?" Search the log for `the card's clock per frame` ([[larp-gpu - host (device start-up, card clock and failure)]]) and the `fps, ms/frame` line ([[larp-gpu - host (presenting, frame meter and hitches)]]).
- "Why did that frame stutter?" `hitch: frame interval exceeded threshold` and `times between presents` ([[larp-gpu - host (presenting, frame meter and hitches)]]); `settles` in [[larp-gpu - host (relay thread, landing and settling)]].
- "Why do textures pop in?" Texture and mip uploads: [[larp-gpu - host (Host methods - lists and uploads before a submission)]].
- "Is video memory full?" `card memory: the system changed its budget` and `video memory as the system counts it` ([[larp-gpu - host (window, display mode and video memory)]]).
- "The game crashed with device removed." [[larp-gpu - host (Host methods - submit, queue order and crash data)]] and `LARP_D3D12_DRED`.

## Related
- [[larp-gpu - queue]], [[larp-gpu - list]], [[larp-gpu - shadow]], [[larp-gpu - draw]]
