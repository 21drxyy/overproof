---
crate: larp-hle
files:
  - crates/larp-hle/src/modules/media.rs (464 lines)
  - crates/larp-hle/src/modules/speech.rs (121 lines)
lines: 585
tags: [audit, audit/larp-hle, topic/media, topic/privacy]
aliases: [Media Foundation, mfplat.dll, MFCreateSourceResolver, source resolver, video playback, cutscene video, speech synthesis, text to speech, narration, accessibility]
---
# Media Foundation source resolver guard, and silent speech synthesis

**In one paragraph:** Two small pieces. **Media** (`media.rs`): games play videos and some audio through Windows Media Foundation. Overproof lets the real Windows Media Foundation do all the work, except for one function: the "source resolver" that opens a media file from a URL. Windows' own resolver would happily download from `http://` or other network addresses, which would bypass Overproof's offline network rules ([[larp-hle - net and xnetworking (offline network sandbox)]]). So titles get a thin wrapper that only allows local files, translating the console's virtual drive paths (like `G:\movie.bk2`) into real folders on the PC. **Speech** (`speech.rs`): the game's accessibility narration (text-to-speech) is answered with "no voices installed" and every spoken line becomes a valid but empty WAV file, so narration is silent.

## At a glance
| | |
|---|---|
| Job | Media: restrict MF URL opening to local files and map virtual drives. Speech: silent narration |
| Runs on | Whatever title thread calls them; no threads of their own |
| Hot path? | No. Called when a video or media source is opened, or when narration speaks |
| Depends on | [[larp-hle - files]] (`files::translate`, virtual drives), host `mfplat.dll`, [[larp-hle - xgameruntime, xgame and xgameui (runtime entry, title, dialogs)]] (runtime object plumbing) |
| Used by | Title video playback through `mfplat.dll`; the title's accessibility runtime area |

## How it works

### Media Foundation resolver proxy (`media.rs`)
1. The title calls `MFCreateSourceResolver` (the only `mfplat.dll` export overridden, `media.rs:458-464`). Overproof looks up the host's real function once (`media.rs:434-439`), creates the real resolver, and wraps it in a `Resolver` proxy with its own method table (`media.rs:166-233`, `448-455`).
2. **`QueryInterface`** only answers `IUnknown` and `IMFSourceResolver` itself; any other interface is refused so the title can never get the unguarded host object (`media.rs:241-267`).
3. **URL methods** (`CreateObjectFromURL`, `BeginCreateObjectFromURL`, `media.rs:288-344`) first run `checked` (`media.rs:122-147`) which applies `local` (`media.rs:44-92`):
   - Drive paths (`C:\...`), `\\?\C:\...` and relative paths are allowed.
   - UNC paths (`\\server\share`, `//server`) are refused.
   - `file://` URLs are allowed only with an empty host or `localhost`; the path is percent-decoded (`percent_decode`, `media.rs:98-118`) and slashes turned into backslashes.
   - Any other scheme (`http`, `https`, `rtsp`, ...) is refused with `MF_E_UNSUPPORTED_SCHEME` (`0xC00D36C3`), logged once per (scheme, host) pair.
   - Allowed drive paths go through `files::translate` so the title's virtual drives map to host folders (`media.rs:90-91`).
4. **Byte-stream methods** (`CreateObjectFromByteStream`, begin/end) pass straight through: the title already supplies the data, so nothing can reach the network (`media.rs:346-420`). `End...` and `Cancel` pass through too.
5. **Release** frees the proxy and releases the host object when the count reaches zero (`media.rs:274-286`).

### Silent speech synthesis (`speech.rs`)
- The accessibility runtime area is registered as a static object (`speech.rs:17-32`) that [[larp-hle - xgameruntime, xgame and xgameui (runtime entry, title, dialogs)]] hands out from `QueryApiImpl`.
- `enumerate_voices` does nothing (no voices), `create` returns a fixed dummy handle, closing is free (`speech.rs:40-66`).
- `create_stream` (slots 0x68 for plain text and 0xa8 for SSML) logs the text at debug level ("speech: silent") and returns a fixed stream handle (`speech.rs:67-75`).
- `stream_size` / `stream_data` return a 44-byte WAV header (16 kHz mono 16-bit) with an empty data chunk (`speech.rs:34-38`, `76-96`). The title plays it and moves on.
- Closed captions, high contrast and speech-to-text slots are `missing` (they return `E_NOTIMPL` and log, `speech.rs:98-121`). The file explains why real speech is not wired: SAPI/WinRT speech needs COM bindings the crate only has in diagnostics builds (`speech.rs:4-7`).

## File by file
- **`media.rs`** (464 lines): the URL rule, percent decoding, refusal logging, the COM proxy and its 10 methods, and the `mfplat.dll` module registration. No tests.
- **`speech.rs`** (121 lines): the accessibility object, silent WAV constant and the 22-slot method table. No tests.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `local` | `media.rs:44-92` | Decides if a URL is a local file and rewrites virtual-drive paths |
| `checked` | `media.rs:122-147` | Reads the title's wide string and applies `local`, logs refusals once |
| `Resolver`, `METHODS` | `media.rs:166-233` | Proxy object and its vtable |
| `MFCreateSourceResolver` | `media.rs:430-456` | Export: wraps the host resolver |
| `SILENCE` | `speech.rs:37-38` | Empty WAV file bytes |
| `create_stream`, `stream_size`, `stream_data` | `speech.rs:67-96` | Silent narration |
| `VTABLE` | `speech.rs:98-121` | Accessibility slot table |

## Settings and environment variables
None.

## Log messages
| Message | Level | Meaning |
|---|---|---|
| `media: refused a URL that is not a local file` | warn | The title tried to open a network URL (scheme and host shown), once per pair |
| `speech: silent` | debug | The title asked to speak this text; nothing is played |
| `runtime: method not implemented` (area `accessibility`) | warn | Title called a captions/high-contrast/speech-to-text slot (logged by `missing`, every call) |

## Performance
- No threads, no locks on any hot path. The refusal set is a small mutex-protected `HashSet` only touched on refusals.
- Video decoding itself is Windows Media Foundation's (host), so its CPU/GPU cost is the normal PC cost. On the owner's PC, MF may use the GPU's video decoder for supported formats **(unsure which formats this title uses; many games use Bink, which does not go through MF)**.
- Video memory: none of ours.

## Risks, bugs and oddities
1. **Async URL lifetime** (`media.rs:328-343`): the translated URL `Vec<u16>` is freed when `begin_from_url` returns. Media Foundation normally copies the URL during the Begin call, so this is very likely fine. Confidence: low that it is a bug.
2. **Narration text in the log** (`speech.rs:73`): debug logs include whatever the game narrates (could include player-entered names). Low, privacy note only.
3. **Speech is silent**: players who rely on the game's narration accessibility feature get nothing. High (by design).
4. `missing` slots log a warning **every call**, so a title polling captions settings could spam the log (see [[larp-hle - xgameruntime, xgame and xgameui (runtime entry, title, dialogs)]]). Low.

## How it could be improved
1. **[visual] (accessibility)** Implement real narration via WinRT `SpeechSynthesizer` producing a real WAV stream; the title's interface already expects a WAV, so the plumbing is small once COM/WinRT bindings exist. Impact medium for players who need it, effort medium.
2. **[stability]** Keep the translated URL alive until the async `End` call (store it in the proxy keyed by cookie) to remove any doubt in `begin_from_url`. Impact low, effort small.
3. **[maintainability]** Return a closed-captions-off answer instead of `E_NOTIMPL` for the caption slots, if the title queries them. Impact low, effort small.

## Related
- [[larp-hle - net and xnetworking (offline network sandbox)]]
- [[larp-hle - files]]
- [[larp-hle - xgameruntime, xgame and xgameui (runtime entry, title, dialogs)]]
