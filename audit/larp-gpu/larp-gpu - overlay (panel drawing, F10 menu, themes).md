---
crate: larp-gpu
files:
  - crates/larp-gpu/src/overlay.rs (1547 lines)
  - crates/larp-gpu/src/overlay/font.rs (175 lines)
lines: 1722
tags: [audit, audit/larp-gpu, topic/overlay, topic/ui, topic/hud]
aliases: [in-game overlay, overlay engine, F10 menu drawing, settings menu panel, HUD drawing, overlay theme, LARP_OVERLAY_THEME, panel scale, F9 size, Panel, Band, Tone, pixel font, Scale2x, CopyTextureRegion overlay, alert banner placement, pipeline progress banner]
---
# In-game overlay: how panels of text are drawn on the picture

**In one paragraph:** Every bit of text Overproof draws over the game (the F10 settings menu in the middle, the F9 performance panel in the top-left corner, the shader-compiling progress banner at the top, and the advisor's alert or "Limiter:" bar under it) goes through this one small engine. A panel is a grid of text cells with coloured rows. It is turned into pixels **on the CPU** (no shaders, no fonts from Windows: a hand-drawn 5x9 pixel font smoothed to 10x18), written into a GPU upload buffer only when its content changes, and then on every present it is pasted onto the swap chain's back buffer with one `CopyTextureRegion` per panel. It is opaque (no transparency) and costs one atomic read per present when nothing is shown.

## At a glance
| | |
|---|---|
| Job | Hold up to four panels (menu, corner, top, alert), rasterize them to RGB on the CPU, encode to the back buffer's format, and record a copy into the back buffer each present |
| Runs on | `show`/`hide` from any thread (settings menu, perf worker, pipeline progress, advisor worker); `record` on the present thread once per present (both the normal present and frame generation's own presents) |
| Hot path? | Barely. Hidden: one `AtomicBool` load per present (`overlay.rs:211`). Shown: one `CopyTextureRegion` per panel per present; re-rasterization only when a panel's content, output size, HDR white or room changes |
| Depends on | [[larp-gpu - host (submission and presents)]] (`upload_buffer`, `shown_dpi`), [[larp-gpu - hdr]] (`pq_word`, `paper_white`), [[larp-gpu - hostmem]] (upload pool) |
| Used by | [[larp-gpu - overlay perf (F9 performance panel)]], [[larp-gpu - overlay advisor (Limiter, Perf Alerts, F11)]], [[larp-gpu - pipeline]] (progress banner, `pipeline/make.rs:2378`), [[larp-hle - settings menu]] (`settings/menu.rs:987`, `menu.rs:1127`), [[larp-gpu - dlssfg]] (`dlssfg.rs:1341`) |

## How it works

### 1. The data model: Panel, Row, Band, Span, Tone
- A `Panel` is `columns` characters wide and a list of `Row`s (`overlay.rs:91`). Text past the right edge is cut (`overlay.rs:687`).
- A `Row` has a `Band` (what kind of row, sets height and background) and `Span`s (text at a grid column with a `Tone`) (`overlay.rs:83`, `overlay.rs:76`).
- `Band` kinds (`overlay.rs:46`):
  - `Plain` - normal text row (height `look.row`).
  - `Title` - the panel's title strip, 34 px, elevated background and a bottom line (`overlay.rs:605`).
  - `Selected` - menu cursor row: a tinted band (surface blended 20% toward accent, `overlay.rs:435`) with a 3 px accent stripe on the left (`overlay.rs:609-614`).
  - `Slider { selected, start, end, mark }` - a menu row with an inline track between two grid columns; mark is 0..65535 along it. Drawn as a 4 px track, the filled part in accent, and a 6x16 px knob in the foreground colour (`overlay.rs:656-664`).
  - `Rule` - thin 12 px row with a 1 px line (`overlay.rs:615`).
  - `Bars(Vec<(height, tone)>)` - the F9 frame-time graph: bars 2 px wide with 1 px gap (before scaling), newest at the right, on a baseline; row is two lines tall (`overlay.rs:619-634`).
  - `Head` - double-height row; the first span is drawn at 2x size (used for the big FPS number in F9) and the other spans sit on its baseline (`overlay.rs:665-677`).
  - `Meter { parts, mark, thick }` - thin stacked bar (the F9 VRAM-by-pool bar), parts laid left to right in 65535ths, optional white mark (the DXGI budget) (`overlay.rs:635-653`).
- `Tone` maps to palette colours in `tone()` (`overlay.rs:483`): Heading = fg, Text = fg blended 12% toward muted, Dim = muted, Value = accent, Fixed = warn ("set by environment"), Now = ok, Later = warn, `Rgb` = its own colour.

### 2. The four places and showing/hiding
- `Place` = Middle (F10 menu), Corner (F9), Top (pipeline progress), Alert (advisor) (`overlay.rs:102`). Each has a `Slot`: a `shown` flag and a `Mutex<Option<(number, Panel)>>` (`overlay.rs:115-120`).
- `put()` stores a new panel with a global increasing number and sets the flags (`overlay.rs:128`). `take_away()` clears the place's flag and recomputes the global `SHOWN` under the `CHANGING` lock so two places changing at once cannot leave `SHOWN` wrong (`overlay.rs:142-146`).
- Public entry points: `show`/`hide` (menu), `show_in_corner`/`hide_corner` (F9), `show_at_top`/`hide_top` (progress), `show_alert`/`hide_alert` (advisor) (`overlay.rs:150-203`). `menu_shown()` and `shown()` are the cheap checks (`overlay.rs:206-213`).
- The present path calls `crate::overlay::shown()` first and only then `record(...)` (`host.rs:16522-16526`, `dlssfg.rs:1339-1341`).

### 3. Sizes, scale and "Look"
- Before scaling a character cell is 12 px wide (10 px glyph + 1 px each side), glyph 18 px tall; rows are 26 px (menu) or 22 px (corner/top/alert); title 34; rule 12; margin 20 (menu) or 12 (others) (`overlay.rs:217-223`, `overlay.rs:241-248`).
- **F10 menu** uses a whole-number scale: start at 1 per 1080 output rows (so 2x at 4K), step down until it fits; 0 means it does not fit and is not drawn (`overlay.rs:522-529`). Always centred (`overlay.rs:1207`).
- **Corner/Top/Alert** use a fractional scale from `scale_for()` (`overlay.rs:910-916`): `DPI/96 * 0.75 * (back buffer height / window client height) * panel% `, rounded to 1/8 at 100% or 1/16 otherwise, clamped 0.5..4.0. At 96 DPI 1080p and 100% the F9 panel is drawn at 0.75 (tested at `overlay.rs:1237-1246`). DPI and client height come from `crate::host::shown_dpi()` (defaults 96 DPI).
- **F9 panel size setting** (`panel_scale`): `ask_panel_scale(percent)` clamps to 75..200% (`overlay.rs:175-177`); set from the F10 menu's PanelScale entry (`larp-hle/src/settings.rs:367`). Only the corner panel uses it (`overlay.rs:891`).
- `fit_corner()` (`overlay.rs:935-965`): if the panel plus a 16 px inset fits, done. If not, only F9 (which has a `panel_percent`) may shrink: try 150, 125, 100, 75%, then shrink by 1/16 steps down to 0.5. The Top progress banner has no percent so it is simply not drawn if it does not fit (`overlay.rs:949`).

### 4. Rasterizing (CPU) - `raster()`
`overlay.rs:575-732`:
1. Allocate a `Vec<[u8;3]>` of width x height, filled with the palette background (`overlay.rs:581`).
2. Draw a 1 px border in `border_strong` (`overlay.rs:591-596`).
3. Walk rows top to bottom, filling each band's background/graphics (see Band list above), and collect text to draw afterwards (`overlay.rs:600-679`).
4. Draw a 2 px accent stripe across the top inside the border (`overlay.rs:680-683`) - the "launcher card" look.
5. Draw every glyph with **area-coverage anti-aliasing**: for each output pixel it computes how much of the 10x18 glyph bitmap covers it and blends the colour by that fraction (`overlay.rs:684-726`). At a whole scale this is exact on/off; at fractional scales (0.75, 0.5625) text stays readable. A bug fix keeps the last partial column/row by rounding only the origin (`overlay.rs:698-701`, test `overlay.rs:1491`).

### 5. The font (`overlay/font.rs`)
- 95 hand-drawn glyphs for printable ASCII 0x20..0x7E, 5 px wide, 9 tall (7 above baseline, 2 below), as strings of `#` and `.` (`font.rs:8-104`).
- Anything outside ASCII is drawn as an empty box (`font.rs:114-116`). So accented letters, `°`, `×`, arrows or emoji in panel text show as boxes; that is why panel strings use `x`, `->` and `deg`.
- `glyph()` upscales 2x with the **Scale2x** algorithm (corners take a neighbour's value when the two neighbours agree and the opposite pair disagree), which rounds diagonals (`font.rs:132-175`). The result is 10x18 booleans.

### 6. Encoding to the back buffer's pixel format
`encode_with_white()` (`overlay.rs:772-817`) writes the RGB picture into the mapped upload buffer as:
- `R8G8B8A8_UNORM` / `B8G8R8A8_UNORM` - raw display values.
- `R10G10B10A2_UNORM` - SDR: 8-bit scaled to 10-bit; **HDR10**: each colour converted to a PQ-encoded word via `crate::hdr::pq_word(rgb, paper_white)` with a per-call `HashMap` cache of colours (`overlay.rs:799-808`).
- `R16G16B16A16_FLOAT` - sRGB to linear, then to half floats with a tiny hand-rolled converter that flushes denormals to 0 (`overlay.rs:751-761`, `overlay.rs:809-812`).
- Any other back-buffer format: `texel()` returns `None` and **no overlay is drawn at all** (`overlay.rs:920-928`, `overlay.rs:1088`).

### 7. Upload and copy (the `copy` module)
- `Drawn` per place keeps: the output it was made for, the prepared upload buffer, the panel number, the source panel (to refit without re-cloning), the room (alert only) and the chosen `Look` (`overlay.rs:843-857`).
- `Output` = width, height, format, F9 percent (corner only), PQ white bits (HDR10 only). Any change forces a re-upload, except `only_white_changed` lets the old F9 upload stay visible while the worker redraws at the new HDR brightness (`overlay.rs:874-895`).
- `prepare()` allocates a new upload buffer from the host's Upload pool, row pitch aligned to 256 bytes (`D3D12_TEXTURE_DATA_PITCH_ALIGNMENT`), encodes into it, and returns buffer+footprint (`overlay.rs:1042-1065`). Old buffers are kept alive by the command lists that use them (the caller keeps the returned `Vec<ID3D12Resource>` until the list ran, `overlay.rs:1075-1079`).
- `record()` (`overlay.rs:1080-1119`): reads the HDR paper white once for all panels, then goes through places in order Middle, Corner, Top, Alert. **The Alert place is skipped while the F10 menu shows** (the menu has its own `Limiter:` row, `overlay.rs:1090-1093`). Each drawn panel's rectangle is written into `Room` so the alert can avoid it.
- `record_one()` (`overlay.rs:1122-1148`): for the Corner (F9), when the F9 worker thread exists, it just takes the worker's ready upload (`perf::drawn`), never rasterizing on the present thread. Otherwise `fit_panel()` checks for a new panel number (`changed_panel` clones the panel under the lock, `overlay.rs:821-825`), refits, and rasterizes+uploads only if needed.
- `fit_panel()` caches even "fits nowhere" results, so a too-big panel costs nothing per present until something changes (`overlay.rs:1152-1187`, test `overlay.rs:1433`).
- `record_prepared()` computes the destination and records `CopyTextureRegion` from the placed-footprint buffer into subresource 0 of the back buffer (`overlay.rs:1191-1229`). Positions: Middle centred; Corner at (inset, `corner_y`); Top centred horizontally at the inset; Alert from `alert_at`.

### 8. Where the advisor banner goes (never covers F9 or the progress bar)
- Room = F9's right/bottom edges and the progress banner's bottom (`overlay.rs:864-869`).
- `fit_alert()` starts at the top banner's 100% scale and tries spot **Beside** (centred under the top, pushed right of F9 if F9 reaches that low), then **Under** (below F9); in each spot it shrinks by 1/16 down to 0.5 until it fits (`overlay.rs:999-1016`, `place_alert` at `overlay.rs:1021-1035`).
- `corner_y()` may move F9 up into its own top inset (up to the full inset) so even the smallest three-line alert fits underneath (`overlay.rs:982-994`, test `overlay.rs:1477-1478`).
- An exhaustive test walks 4 resolutions x 3 DPIs x 4 F9 sizes x 101 F9 percentages x progress on/off and checks the alert never overlaps (`overlay.rs:1387-1430`).

### 9. F10 menu slider mouse hit-testing
`menu_slider_column()` converts a normalized cursor position (0..1 of the client area) into a fractional grid column on the menu's Slider row, using the same scale and centring as drawing; while dragging it keeps tracking even off the row (`overlay.rs:534-561`). Used by the FOV slider (`larp-hle/src/settings/menu/fov.rs:147`). Test at `overlay.rs:1505-1532`.

### 10. Themes (`LARP_OVERLAY_THEME`)
- Palettes mirror the launcher's CSS tokens: **Ember** (default, charcoal + orange), Obsidian, Paper, Zinc, Chalk, Ink (`overlay.rs:293-387`).
- Syntax: `preset` or `preset=name`, then `;key=#rrggbb` overrides for `bg, bg-elevated, surface, surface-hover, border, border-strong, fg, fg-muted, fg-subtle, accent, ok, warn, danger` (`overlay.rs:401-433`). Unknown preset falls back to Ember. Read once per process (`OnceLock`, `overlay.rs:444-453`).

## File by file
- **`overlay.rs`** - the whole engine: data model, the four places, themes, layout/scale/fit, CPU rasterizer, pixel-format encoders, the D3D12 upload and copy (`mod copy`), menu slider hit-testing, and tests for scale rounding, invalidation, HDR paper-white keying, fitting down to the glyph floor, exhaustive alert placement, generation caching, partial-glyph columns, slider hit-testing and theme parsing.
- **`overlay/font.rs`** - the 95-glyph 5x9 pixel font as strings and the Scale2x smoother. No tests.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `Panel`, `Row`, `Span`, `Band`, `Tone` | `overlay.rs:28-94` | The text-panel data model used by every overlay |
| `show` / `hide` | `overlay.rs:150`, `:155` | Show/hide the F10 menu panel (called by larp-hle) |
| `show_in_corner`, `show_at_top`, `show_alert` (+ hides) | `overlay.rs:161-203` | The other three places |
| `ask_panel_scale` / `panel_scale` | `overlay.rs:175`, `:180` | F9 size 75-200% |
| `menu_slider_column` | `overlay.rs:534` | Mouse-to-slider column for the F10 menu |
| `raster` | `overlay.rs:575` | CPU rasterizer with coverage anti-aliasing |
| `encode_with_white` | `overlay.rs:772` | RGB to RGBA8/BGRA8/RGB10A2 (SDR or PQ)/RGBA16F |
| `copy::record` | `overlay.rs:1080` | Records the per-present copies; returns buffers to keep alive |
| `scale_for` | `overlay.rs:910` | DPI/stretch/percent to a pixel scale |
| `fit_corner`, `fit_alert`, `place_alert`, `corner_y` | `overlay.rs:935-1040` | Layout and non-overlap logic |
| `font::glyph` | `font.rs:132` | 10x18 smoothed glyph bitmap |
| `OverlayPalette::parse` | `overlay.rs:401` | Theme string parser |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `LARP_OVERLAY_THEME` | Ember | Overlay colours: preset name and/or `key=#rrggbb` overrides separated by `;` | `overlay.rs:447` (once) |
| F10 "panel scale" (`Target::PanelScale`) | 100% | F9 panel size, clamped 75-200% | `overlay.rs:175`, set from `larp-hle/src/settings.rs:367` |
| `CORNER_INSET` | 16 px (before scaling) | Gap between corner/top/alert panels and the screen edge | `overlay.rs:905` |
| Cell/row constants | 12 / 18 / 26 / 34 / 12 / 20 | Character cell width, glyph height, row, title, rule, margin | `overlay.rs:217-223` |
| Scale clamp | 0.5 .. 4.0 | Smallest/largest corner scale | `overlay.rs:915` |

## Log messages
None in these two files (the F9 worker's warnings live in [[larp-gpu - overlay perf (F9 performance panel)]]).

## Performance
- Hidden: one acquire load of `SHOWN` per present. Nothing on recording threads.
- Shown: each present records one `CopyTextureRegion` per visible panel into the back buffer. On an RTX 2070 at 1080p a full F9 panel at 0.75 scale is roughly 300x700 px; copying that is microseconds of GPU time.
- Re-rasterization is CPU work and allocates a fresh `Vec` and a fresh upload buffer each time content changes. The menu redraws on each menu change; the corner (F9) redraws 4 times a second but on its own worker thread (see the perf note); the alert/limiter bar redraws only when its text changes.
- The glyph loop is a per-pixel float coverage integral: O(pixels x glyph pixels touched). Fine at this size, but done in plain scalar code.
- HDR10 encoding uses a `HashMap` created per call (`overlay.rs:774`); fine because panels have few distinct colours.
- Upload buffers are not reused: every redraw asks the host for a new one from the Upload pool (`overlay.rs:1051`). The old one is freed when the list that used it finishes.

## Risks, bugs and oddities
1. **Unsupported back-buffer formats draw nothing at all** (`overlay.rs:920-928`, `:1088`). If the swap chain is ever, say, `R10G10B10A2` with a typeless/sRGB variant or `B8G8R8A8_UNORM_SRGB`, the F9 panel, menu and alerts silently disappear. Confidence: medium (depends on what formats the host uses).
2. **The panel is opaque and pasted with a copy**, not blended: it fully hides the game behind it. A big F9 "Full" panel covers a large part of the top-left at 720p. Confidence: high.
3. **Non-ASCII text becomes boxes** (`font.rs:114`). Any future translated strings or symbols would break. Confidence: high.
4. **Fresh upload buffer per redraw** (`overlay.rs:1051`). Four F9 redraws a second means four small allocations a second from the upload pool. Small, but avoidable churn. Confidence: high.
5. `half()` drops denormals to 0 and does not round (`overlay.rs:751-761`): harmless for 0..1 colours. Low.
6. The theme is read once; changing `LARP_OVERLAY_THEME` needs a restart. Low.
7. `raster` uses `width - one` etc. without saturating in a few border fills (`overlay.rs:593-595`); width/height are at least 1 and `one` at least 1 so a 1 px panel would give 0-width fills, not a panic. Low.

## How it could be improved
1. **Semi-transparent background** (blend the panel at e.g. 70% over the game) like MSI Afterburner/RTSS. Needs a tiny pixel shader or a compute blend instead of `CopyTextureRegion`. **[visual]** Impact medium, effort medium.
2. **Reuse one upload buffer per place** (ring of 2-3) instead of allocating per redraw. **[stutter] [low-end]** Impact low, effort small.
3. **Support sRGB and typeless back-buffer formats** in `texel()` (map `*_UNORM_SRGB` to the same byte layout with linear-to-sRGB handled), and log once when a format is unsupported instead of silently drawing nothing. **[stability]** Impact medium, effort small.
4. **A "compact single line" corner layout** (Afterburner OSD style: `FPS 24 | 1% 17 | GPU 98% | VRAM 7.6/7.8`) as a `Band::Plain` row with several spans; most of the engine already supports this, it only needs a new panel builder (see [[larp-gpu - overlay perf (F9 performance panel)]]). **[low-end] [visual]** Impact high for usability, effort small.
5. **Position choice** for the F9 panel (any corner) via a setting: `record_prepared` already computes positions per place, add a corner enum. **[visual]** Impact medium, effort small.
6. Extend the font to Latin-1 (accents, degree sign, multiplication sign). **[maintainability]** Impact low, effort small.

## Related
- [[larp-gpu - overlay perf (F9 performance panel)]]
- [[larp-gpu - overlay advisor (Limiter, Perf Alerts, F11)]]
- [[larp-gpu - crate overview]]
- [[larp-gpu - host (submission and presents)]]
- [[larp-hle - settings menu]]
- [[larp-gpu - pipeline]]
