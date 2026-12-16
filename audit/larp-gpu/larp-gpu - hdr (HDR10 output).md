---
crate: larp-gpu
files:
  - crates/larp-gpu/src/hdr.rs (342 lines)
lines: 342
tags: [audit, audit/larp-gpu, topic/hdr, topic/presentation, topic/swap-chain]
aliases: [HDR, HDR10, PQ, ST 2084, BT.2020, paper white, LARP_HDR, DARNER_HDR, LARP_HDR_PAPER_WHITE, DARNER_HDR_PAPER_WHITE, LARP_HDR_MAX_NITS, DARNER_HDR_MAX_NITS, hdr_paper_white, XDisplayTryEnableHdrMode, SetColorSpace1, HDR metadata]
---
# HDR10 output

**In one paragraph:** if the player asks for HDR (`hdr = on` in settings.ini, or `LARP_HDR=1`) and Windows HDR is on for the display, the swap chain (the set of images shown on the monitor) is switched to HDR10: PQ brightness encoding over BT.2020 colours. This module reads the display's brightness limits from DXGI for the title's HDR query, sets the swap chain's colour space and HDR metadata, and provides the "paper white" brightness (how bright normal white UI is, in nits) plus PQ encoding helpers used by overlays and by neural rendering.

## At a glance
| | |
|---|---|
| Job | Decide HDR10 vs SDR; configure swap chain colour space and metadata; paper white |
| Runs on | `display_info` once (cached); `apply_swap_chain` when the swap chain is made or resized; `paper_white` per use |
| Hot path? | No |
| Depends on | DXGI |
| Used by | [[larp-gpu - host (core state, copy queue and object lifetimes)]] / presenter, title's `XDisplayTryEnableHdrMode` HLE, [[larp-gpu - overlay (panel drawing, F10 menu, themes)]] (`pq_word`), [[larp-gpu - dlss nr (DLSS 5 neural rendering)]] (`hdr_active`, `scene_paper_white`) |

## How it works
1. **Asked**: `hdr_enabled` (`hdr.rs:31-42`) reads `LARP_HDR`, else `DARNER_HDR`, else the settings value set by `ask_hdr` (`hdr.rs:26-28`); cached on first call. "1/on/true/yes" mean on.
2. **Display**: `display_info` (`hdr.rs:184-234`, cached) picks the first output already in HDR colour space, else the first output (`hdr.rs:146-165`). If Windows HDR is off it logs and stays SDR. Uses the display's min/max/max-full-frame nits, with defaults 0.001 / 1000 / max when the values are missing, and `LARP_HDR_MAX_NITS` (200..10 000) overriding the maximum.
3. **Swap chain**: `apply_swap_chain` (`hdr.rs:238-271`) chooses HDR10 only if the display is HDR **and** the back buffer is R10G10B10A2; calls `SetColorSpace1`, sets `HDR_ACTIVE`, and writes HDR10 metadata (BT.2020 primaries, D65 white, mastering and content light levels) (`metadata`, `hdr.rs:167-180`).
4. **Paper white**: `paper_white` (`hdr.rs:68-75`): `LARP_HDR_PAPER_WHITE`, else the F10/settings value, else `DARNER_HDR_PAPER_WHITE`, else 150 nits; held to 80..500. `scene_paper_white` (`hdr.rs:87-90`) ignores the live F10 slider so neural rendering's input does not change mid-run.
5. **PQ helpers**: `pq_encode` (ST 2084 inverse EOTF, `hdr.rs:127-131`) and `pq_word` (an 8-bit sRGB-ish colour to an R10G10B10A2 PQ word at paper white, `hdr.rs:135-143`).

## File by file
- **`hdr.rs`**: all of the above. Tests: PQ end points and monotonic; PQ codes match ST 2084 for 80/100/203/400/1000/10000 nits; white at paper white and black; HDR display picked first; on/off parsing; paper white parsing and clamping.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `hdr_enabled` / `hdr_active` | `hdr.rs:31` / `:49` | Asked / actually presenting HDR10 |
| `display_info` | `hdr.rs:184` | Display luminance |
| `apply_swap_chain` | `hdr.rs:238` | Colour space + metadata |
| `paper_white` / `scene_paper_white` | `hdr.rs:68` / `:87` | UI and model white level |
| `pq_encode` / `pq_word` | `hdr.rs:127` / `:135` | PQ encoding |
| `status` | `hdr.rs:54` | F10 text |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| settings `hdr` / `LARP_HDR` / `DARNER_HDR` | off | HDR10 when Windows HDR is on | `hdr.rs:34-40` |
| settings `hdr_paper_white` / `LARP_HDR_PAPER_WHITE` / `DARNER_HDR_PAPER_WHITE` | 150 nits | UI white, 80..500 | `hdr.rs:68-83` |
| `LARP_HDR_MAX_NITS` / `DARNER_HDR_MAX_NITS` | display's value | Peak override, 200..10 000 | `hdr.rs:208-212` |

## Log messages
- "HDR display output queried via DXGI" (info, with colour space and nits).
- "HDR: could not query DXGI output; falling back to SDR" / "HDR: Windows display is not in HDR mode; falling back to SDR" (warn).
- "swap chain: HDR10 (DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020) active" (info).
- "swap chain: SetColorSpace1(HDR10) failed; presenting SDR" (warn); "swap chain: HDR10 metadata not set" (debug).
- F10: "Active: HDR10 (paper white N nits)." / "Requested, but Windows HDR is off on this display (running SDR)."

## Performance
No per-frame cost here. HDR10 uses a 10-bit back buffer (same size as 8-bit RGBA). Any conversion cost is in the title's or presenter's passes, not here.

## Risks, bugs and oddities
1. **Cached decisions**: `hdr_enabled` and `display_info` are `OnceLock`s (`hdr.rs:32`, `:185`). Turning Windows HDR on/off or changing the setting after the first query needs a restart. Medium usability; the F10 status hints at it.
2. **First HDR output across all adapters** is chosen, not necessarily the monitor the game window is on (`hdr.rs:146-165`). On multi-monitor setups the wrong display's luminance may be used. Low-medium.
3. `MaxContentLightLevel` is set to the display maximum, not the content's (`hdr.rs:177`). Common practice. Low.

## How it could be improved
1. **[visual]** Pick the output that contains the game window (`IDXGISwapChain::GetContainingOutput`) instead of the first HDR one. Impact low-medium, effort small.
2. **[stability]** Re-query on swap-chain resize or display change so toggling Windows HDR works without restart. Impact low, effort medium.

## Related
- [[larp-gpu - dlss nr (DLSS 5 neural rendering)]]
- [[larp-gpu - overlay (panel drawing, F10 menu, themes)]]
