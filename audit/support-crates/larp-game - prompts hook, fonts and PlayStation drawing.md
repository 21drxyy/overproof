---
crate: larp-game
files:
  - crates/larp-game/src/prompts/hook.rs (1129 lines)
  - crates/larp-game/src/prompts/font.rs (376 lines)
  - crates/larp-game/src/prompts/playstation.rs (1446 lines)
lines: 2951
tags: [audit, audit/larp-game, topic/ui, topic/input-prompts, topic/hooks]
aliases: [prompts hook, movie_address, class_lookup, getDefinition hook, icon movie serve, GDI glyph outlines, Segoe UI, PlayStation symbols, cross circle square triangle, touchpad icon, Options icon, L1 R1 L2 R2]
---
# Prompts: handing the redrawn icon movie to the game, host fonts, and PlayStation shapes

**In one paragraph:** Three helpers for [[larp-game - button prompts (icon movie redraw)]]. `hook.rs` installs two hooks in the game's UI runtime: one on the function that returns a movie's memory address (so that when the icon movie is loaded, a redrawn copy is served instead), and one on `ApplicationDomain.getDefinition` (so icon classes are answered with "live" classes that show the current device's look, and the per-frame "which look?" probe is answered). `font.rs` reads letter outlines from Windows fonts through GDI. `playstation.rs` draws cross, circle, square, triangle, L1/R1/L2/R2/L3/R3 tags, touchpad, Options button and d-pad arrows into the shapes each Xbox icon already has.

## At a glance
| | |
|---|---|
| Job | Serve redrawn icon movies; redirect icon class lookups; provide glyph outlines; draw PlayStation icons |
| Runs on | Any UI thread that loads a movie (`movie_address`); the UI runtime thread for every class lookup (`class_lookup`) |
| Hot path? | `class_lookup` runs for every `getDefinition` call in the UI, including each live icon's per-frame probe; it is cheap (byte compares, one atomic) |
| Depends on | `larp_loader` (image access, `detour`), `larp_formats::gfx`, `windows-sys` GDI, `tracing` |
| Used by | `apps/larp` / `larp-hle` gameinput call `hook::install` (**unsure** exact file) |

## How it works

### hook.rs: install (`crates/larp-game/src/prompts/hook.rs:236-284`)
1. Read the game's movie-address-builder pointer (offset from `KnownBuild.key_prompts`), check it points into the image's code, keep the original function and the string-assign function in `TITLE`.
2. Store the styles to draw and the `Pick` closure (what the current device wants) in `CHOICE`.
3. Overwrite the pointer with `movie_address`.
4. Detour `getDefinition` (entry bytes checked) to `class_lookup`. If that fails: warning "icons on screen change look only when the icon movie loads again".
Safety contract: must run before any game thread runs.

### hook.rs: `movie_address` (`hook.rs:641-669`)
Calls the game's own function first, then reads the request kind and the answer text. Only two kinds matter (`hook.rs:66-83`): **0 = handed over** (the streaming store just read a movie into memory) and **3 = loaded by a movie** (one movie loads another by name). The answer looks like `memory:$<hex address>,<length>,<n>:<tag>` (`InMemory::parse`, `hook.rs:298-309`); movies larger than 256 KiB are ignored (`LARGEST_MOVIE_BYTES`, `hook.rs:35`; the icon movie is 28 KB).
- On kind 0, `keep` copies the movie (the store reuses its buffer), checks the header, redraws it in every configured style (cached per original+style, max 8 distinct; refusals remembered), then builds one combined movie per base look with every look exported (`combined`, max 24 cached) and remembers it under the store's tag (max 64 tags, oldest dropped) (`hook.rs:398-579`).
- On kind 3, `serve` finds the stored copies for that address/tag, picks the one for the current device (falls back to the Xbox one), and assigns the answer `memory:$<our address>,<len>,0:darner:<name>` using the game's string assign (`hook.rs:611-633`). The `darner:` tag matters: with the store's own tag "the title's screen stayed black" (`hook.rs:311-313`).
Redrawn movies are leaked on purpose (`Box::leak`) because the game may read them for the whole run (`hook.rs:191-194`); bounded by the caps above.

### hook.rs: `class_lookup` (`hook.rs:754-772`)
`redirected(name)` (`hook.rs:703-721`): the probe `larp_look.Current` -> marker of the current look; `larp_look.Cap<X>` -> marker from the current `KeyCapLayout` when on keyboard; an icon class `platform_xbsx.input_icons.Main_Button_N` -> `platform_live...N` if any served movie exports it. The redirected name is looked up first; if the answer is not an object with a pointer (`holds_object`, kind 0xC in low 5 bits, pointer at +0x10, `hook.rs:730-748`) it falls back to the game's own name, so movies Overproof did not serve still work.

### font.rs: glyph outlines (`crates/larp-game/src/prompts/font.rs`)
Ported from Darner (GPL-3.0-or-later) (`font.rs:1`). Two faces: letters in **Segoe UI bold** (fallback Tahoma for Wine), signs ↵ ⌫ in **Segoe UI Symbol** (fallbacks DejaVu Sans, MS Gothic) (`font.rs:19-39`). Each face is a GDI font at 1024 px em in a memory DC; `GetTextFaceW` confirms GDI gave the asked face (`font.rs:79-96`). `glyph()` gets the glyph index (refusing missing glyphs), asks `GetGlyphOutlineW(GGO_NATIVE|GGO_UNHINTED)` for the size then the data (max 1 MiB), and parses TrueType polygon records into lines and quadratic curves in ems (`contours`, `font.rs:212-267`), closing each contour. Nothing is drawn.

### playstation.rs: PlayStation icons
`redraw()` picks per control (`playstation.rs:124-143`): A cross, B circle, X square, Y triangle; LB/RB "L1"/"R1" bumper tag; LT/RT "L2"/"R2" trigger tag; L3/R3 stick click in a plain disc; View -> touchpad; Menu -> Options button; d-pad -> four arrows (pressed white, others grey 0x8A); stick directions keep their pictures. Sizes come from measured proportions: letter is 46% of the disc (`LETTER_IN_DISC`), circle 71.5% wide with 10.5% stroke, triangle 75.5% (raised 11%), square 62%/10%, cross 63%/12% (`playstation.rs:34-47`). Holes are drawn by reversing contour direction (`polygon`, `reversed`, `ring`). `tag_fill` picks a fill the letters contrast with (lightness difference >= 96, else white/black) because "filled with the back shape's black, it was a black box with black letters" (`playstation.rs:558-574`, `691-697`). An icon whose shapes are not single-colour, or whose glyphs are missing, keeps its picture. Each redrawn icon is logged once ("prompts: PlayStation icon").

## File by file
- `prompts/hook.rs`: constants, `UiString`/`Location`/`Request`, `TITLE`/`CHOICE`/`KEPT` statics, `install`, `InMemory`, `address_text`, `UiText`, `copy_of`, `redrawn`, `combined`, `keep`, `own_movie`, `served`, `serve`, `movie_address`, `EXPORTED`, `redirected`, `class_lookup`, `holds_object`; 10 tests (address parsing, string reading with flag bits and limits, request kinds, the full serve/redraw/cache cycle across styles and tags, lookup fallback, object detection).
- `prompts/font.rs`: `Face`, `Fonts`, `Font` (GDI DC + font, freed on drop), `contours`; 4 tests (host font outlines every label character within its advance, a line+spline polygon closes, two malformed inputs refused).
- `prompts/playstation.rs`: shape constants, `Symbol`, `Redraw`, geometry helpers (`turning`, `polygon`, `circle`, `triangle_corners`, `inset`, `symbol`, `touchpad`, `reversed`, `ring`, `rounded_box`, `options`, `arrow`, `set`, `lettering`, `tag`, `lightness`, `tag_fill`, `look`), `redrawn`, `playstation`; 22 tests including `title_like()` fixture used by the other modules' tests, symbol sizes and positions, holes stay open, touchpad shape, stick disc, bumper/trigger tags and colours, Options button, d-pad, gradient icons untouched, no-glyph shoulders untouched, closed outlines inside the cell, even triangle inset.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `install` | `hook.rs:236` | Place both hooks |
| `movie_address` | `hook.rs:641` | Keep or serve the icon movie |
| `class_lookup` | `hook.rs:754` | Redirect icon class / probe lookups |
| `Pick` | `hook.rs:98` | Closure: current device's style |
| `Fonts::glyph` | `font.rs:56` | Outline of a character |
| `playstation` | `playstation.rs:734` | Redraw movie with PS symbols |

## Settings and environment variables
None. Constants: `TEXT_BUFFER_BYTES` 512, `LARGEST_MOVIE_BYTES` 256 KiB, `MOST_DRAWN` 8, `MOST_STORED` 64 (`hook.rs:32-45`); `EM_PIXELS` 1024, `LARGEST_OUTLINE_BYTES` 1 MiB (`font.rs:62-68`).

## Log messages
- `prompts: the title loads the icon movie with its Xbox pictures` / `with key caps` / `with PlayStation symbols`: logged when the served look changes.
- `prompts: key caps drawn into the icon movie` / `PlayStation symbols drawn into the icon movie` (with bytes).
- `prompts: the icon movie carries every look, for the prompts to follow the last device used`.
- Warning `prompts: the icon movie keeps its gamepad pictures` with `Unreadable`, `NothingDrawn`, `TooManyMovies` or `NoAlternates`: once each.
- Warning `prompts: icons on screen change look only when the icon movie loads again`: the lookup detour failed.
- `prompts: PlayStation icon` (per icon, once, with colours).

## Performance
`KEPT` mutex is held only for lookups, never across game calls or redraws. Redraw and GDI work happen once per distinct movie (milliseconds, at load). `class_lookup` adds a few byte comparisons per UI class lookup.

## Risks, bugs and oddities
1. **Leaked memory by design** (low): up to about 8 redrawn + 24 combined + 8 own copies of a ~28 KB movie, under 1.5 MB.
2. **Undocumented runtime layouts** (medium): `UiString` flag bits, text at +12, value kind 0xC with pointer at +0x10 were "seen" on 1.0.2.1 (`hook.rs:40-45`, `728-732`). A different build could misread; reads are bounded to 512 bytes.
3. **`UiText::read` reads byte by byte until NUL** from a game pointer (`hook.rs:343-364`) (low): bounded to 512 bytes, trusted because the game just produced it.
4. **Font fallback on non-Windows-standard systems**: if no face has a glyph, those icons keep Xbox pictures (safe).

## How it could be improved
1. **Precompute PlayStation/key-cap movies at first run and store them** [stutter]: impact low, effort small.
2. **Use a bundled font** instead of host GDI fonts [visual] [stability]: impact low, effort medium; makes Wine/Proton output identical.
3. **Expose a "prompt style" setting** (auto / keys / PlayStation / Xbox) if not already in the input settings [visual]: impact low, effort small.

## Related
- [[larp-game - button prompts (icon movie redraw)]]
- [[larp-game - overview (crate, build identity, SGD5)]]
- [[larp-hle - gameinput]]
