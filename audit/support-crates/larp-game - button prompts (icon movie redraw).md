---
crate: larp-game
files:
  - crates/larp-game/src/prompts.rs (1905 lines)
lines: 1905
tags: [audit, audit/larp-game, topic/ui, topic/input-prompts]
aliases: [button prompts, key caps, keyboard prompts, PlayStation prompts, icon movie, input icons, KeyCapLayout, Main_Button_, platform_keys, platform_ps5x, platform_live, live icons, mouse prompts]
---
# Button prompts: redrawing the game's Xbox icons as key caps or PlayStation symbols

**In one paragraph:** The game only has Xbox button pictures. When you play with keyboard and mouse or a PlayStation pad, Overproof redraws the game's "icon movie" (a Scaleform/Flash-style UI file holding every button picture) so each Xbox icon becomes either a white key cap with the bound key's name ("Space", "F", "LMB", "M↑") or a PlayStation symbol. The redrawn movie also carries *every* look at once plus small generated ActionScript classes ("live icons") that switch look each frame, so prompts already on screen change when you switch device. This note covers the drawing and movie-building logic in `prompts.rs`; how the movie is handed to the game, the fonts and the PlayStation shapes are in [[larp-game - prompts hook, fonts and PlayStation drawing]].

## At a glance
| | |
|---|---|
| Job | Recognise the icon movie, draw key caps, export every look under alternate class names, build "live" classes that pick the current look |
| Runs on | The game's UI loading thread, when the icon movie loads (once per distinct movie and style); live icons run a tiny per-frame handler in the UI runtime |
| Hot path? | Redraw: no (load time, cached). Live icon frame handler: yes but tiny (one class lookup and compare per visible icon per frame) |
| Depends on | `larp_core::pad` (controls, virtual keys, fallback keys), `larp_formats::gfx` (movie parse, shapes, sprite copies), `larp_formats::abc` (ActionScript bytecode) |
| Used by | [[larp-game - prompts hook, fonts and PlayStation drawing]]; `larp-hle` gameinput (`mnk.rs`, `native_actions.rs`) calls `use_printed_letters`, `use_bound_keys`, `use_driving_keys`, `KeyCapLayout::show` |

## How it works

### 1. Which icon is which
`ICONS` maps the game's icon numbers (the number at the end of class names like `platform_xbsx.input_icons.Main_Button_30`) to pad controls (`crates/larp-game/src/prompts.rs:86-141`): 4-11 d-pad, 12-20 left stick, 21-29 right stick, 30 A, 31 B, 32 X, 33 Y, 34 LB, 35 LT, 36 RB, 37 RT, 38 Menu, 39 View, 58/59 both sticks.

### 2. Recognising the icon movie (`read_icons`, `prompts.rs:621-663`)
Parse the movie; read its class table; collect sprites whose class ends in a known number. Refuse as "not the icon movie" unless at least 20 known numbers (`FEWEST_ICONS`, `prompts.rs:144`), all four face buttons, and at least 20 icons made of two or more still shapes. Refuse as `Unreadable` if the movie defines buttons or any placement cannot be read. Keep only icons whose every shape is defined once and used once in the whole movie (so redrawing it cannot change some other picture). `still_shapes` accepts a sprite only if it is one frame of plain placements, no masks, no duplicate depths (`prompts.rs:550-569`).

### 3. Key labels (`key_label`, `labels_for`, `prompts.rs:181-442`)
- `key_label(vk)` names a Windows virtual key: LMB/RMB/MMB/M4/M5, ⌫ (Backspace), Tab, ↵ (Enter), Shift/Ctrl/Alt, Caps, Esc, Space, PgUp/PgDn, End, Home, arrows, Ins, Del, Num0-9, F1-F12, digits, letters. Letters follow the player's printed layout if `use_printed_letters` was called (AZERTY shows Z for forward) (`prompts.rs:229-247`).
- `labels_for(bound, controls)`: with KBM bindings (`use_bound_keys`, from F1's MOUSE AND KEYBOARD `bindings.ini`), each control shows its first bound key that has a label; if the control is a right-stick direction with no key (the mouse drives it), it shows `M↑`/`M↓`/`M←`/`M→` or `Mouse` (`prompts.rs:394-442`). Without bindings, it uses the stand-in pad's fallback key. A control with no nameable key keeps its gamepad picture.

### 4. Drawing a key cap (`draw_key_caps`, `prompts.rs:678-725`)
For each usable icon: back shape becomes a white rounded square (`cap()`: 1280-twip cell, 50-twip margin, 220-twip corner radius, `prompts.rs:445-466`), next shape becomes the black label, any further shapes become empty. `label()` lays out one row, or two rows of two for four keys, scales to fit 780 twips (cell minus 250-twip margins) and at most 640 twips per row (half the cell), and centres it (`prompts.rs:470-537`). Each character's glyph is asked from the font once. Fill style 0 is used because with style 1 "the first screen stayed black in one run" (`prompts.rs:713-715`).

### 5. Gameplay key caps that follow your remapping (`KeyCapLayout`, `prompts.rs:262-383`)
The game caches icons, so instead of changing an icon class, Overproof swaps which child of a live icon is visible. `KEY_CAPS` is one `u64` with a 4-bit code per physical pad source (16 sources, `PAD_ICONS` order, `prompts.rs:269`). `foot()` and `driving()` invert the input path's routing: for each original action source (9 on-foot sources `FOOT_SOURCES`, 6 driving sources `DRIVE_SOURCES`: exit, horn, handbrake, brake, fire, accelerate) it marks which button now triggers it. Collisions fall back to the original label. `driving_with_literals` lets a button show its own key when nothing else claims it; a spare "literal A" slot reuses Y's driving sprite while A holds the handbrake (`prompts.rs:276-279`). `marker()` avoids showing the jump key on two buttons in a partial layout (#1147, #1171, `prompts.rs:356-364`). `show()` stores the layout atomically.

### 6. One movie with every look (`with_alternates`, `prompts.rs:985-1084`)
Given the base movie and each look's redrawn movie, it copies every redrawable icon sprite under a new class prefix: `platform_xbox` (original Xbox), `platform_keys` (key caps), `platform_ps5x` (PlayStation) (`prompts.rs:733-739`), and selected driving caps under `platform_drive` (icons 16, 30-32, 33, 35-37). Then it generates ActionScript (`live_classes`, `live_base`, `prompts.rs:800-948`):
- 18 empty marker classes `larp_look.L0` ... `L17` (`prompts.rs:753-758`).
- A base class `larp_live.LiveIcon` (3 looks) and `larp_live.GameplayIcon` (all 18 looks for remappable buttons). Its constructor makes one child per look and registers a weak `enterFrame` listener. Each frame `larpFrame` calls `ApplicationDomain.currentDomain.getDefinition(probe)`; if the answer is the same marker as last frame it returns immediately (hand-written `iffalse +1` jump, `prompts.rs:896-900`), else it sets each child's `visible`.
- One live class per icon number, `platform_live.input_icons.Main_Button_N`, with probe `larp_look.Current` (3-look) or `larp_look.Cap<A-P>` (per-button gameplay probe, `prompts.rs:760-774`).
The hook then answers the probe lookup with the marker for the current device (see the hook note).

## File by file
- `crates/larp-game/src/prompts.rs`: module root with `Style`, `HookOffsets`, `ICONS`, key labels and layout statics, `KeyCapLayout`, `labels_for`, `cap`, `label`, `read_icons`, `key_caps`/`draw_key_caps`, look/class naming, `live_classes`/`live_base`, `add_gameplay_caps`, `with_alternates`; a `fixtures` test module that builds fake GFX movies (`prompts.rs:1087-1218`); and 27 tests (`prompts.rs:1220-1905`) covering: remapped gameplay caps, partial layouts, NPC dialogue icons, stock look prompts (`I`, `J`, `H`), white caps under black labels, the refusals (too few icons, single-shape icons, buttons, missing face buttons, no glyphs), speed with 60,000 classes (< 2 s), shared/missing/duplicated/masked/animated shapes keep their picture, depth-based back shape, unreadable placements, Enter/Backspace labels, each character asked once (27 glyphs), every stand-in key labelled, bound-key and mouse labels, label geometry (one char 640 twips, four keys in two rows), icon number parsing, literal A vs handbrake, and the served movie exporting every look.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `Style` | `prompts.rs:35` | KeyCaps or PlayStation |
| `ICONS` | `prompts.rs:86` | Icon number -> pad controls |
| `key_label` | `prompts.rs:181` | Virtual key -> cap text |
| `use_printed_letters` / `use_bound_keys` / `use_driving_keys` | `prompts.rs:245/258/286` | Set once by input code |
| `KeyCapLayout` | `prompts.rs:291` | 4-bit-per-button remap state |
| `read_icons` | `prompts.rs:621` | Recognise the icon movie |
| `key_caps` | `prompts.rs:671` | Redraw as key caps |
| `with_alternates` | `prompts.rs:985` | One movie with every look + live classes |

## Settings and environment variables
None read here. Constants: `FEWEST_ICONS` 20, `CELL_TWIPS` 1280, `CAP_MARGIN_TWIPS` 50, `CAP_RADIUS_TWIPS` 220, `LABEL_MARGIN_TWIPS` 250, `TALLEST_ROW_TWIPS` 640, `ROW_EMS` 1.05 (`prompts.rs:144-160`). Bindings come from `bindings.ini` via larp-hle.

## Log messages
None in this file (the hook logs; see the other prompts note).

## Performance
Redraw is load-time only and cached. The live icon handler costs one `getDefinition` (through Overproof's hook) and one compare per visible icon per frame; negligible.

## Risks, bugs and oddities
1. **Icon numbers are from Series 1.0.2.1** (high): a game update that renumbers icons silently leaves prompts as Xbox pictures (safe failure).
2. **Prompts do not follow rebinding live** except the gameplay caps (`prompts.rs:10-12`): menu prompts change only on the next icon-movie load.
3. **Hand-written AVM2 jump bytes** (`prompts.rs:899`) (low): works, but brittle if the `Code` builder changes instruction sizes.
4. **Animated prompts keep their own pictures** (by design, `prompts.rs:11-12`).

## How it could be improved
1. **Cache the redrawn movies on disk** [stutter]: impact low, effort small. Saves GDI glyph work and parsing at first load (only milliseconds, though).
2. **Show a fallback text label for unnamed controls** [visual]: impact low, effort small (for example mouse wheel bindings currently keep the gamepad picture).
3. **Regenerate menu prompts on rebinding** [visual]: impact low, effort medium.

## Related
- [[larp-game - prompts hook, fonts and PlayStation drawing]]
- [[larp-hle - gameinput]]
- [[larp-game - overview (crate, build identity, SGD5)]]
