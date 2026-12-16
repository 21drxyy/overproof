---
crate: larp-gpu
files:
  - crates/larp-gpu/src/askwhy.rs (991 lines)
  - crates/larp-gpu/src/constcheck.rs (339 lines)
  - crates/larp-gpu/src/pickwatch.rs (182 lines)
  - crates/larp-gpu/src/shows.rs (312 lines)
  - crates/larp-gpu/src/skinstat.rs (126 lines)
lines: 1950
tags: [audit, audit/larp-gpu, topic/diagnostics]
aliases: [askwhy, LARP_ASK_WHY, why refreshes ask, constcheck, table constants changed, constants read past size, pickwatch, LARP_WATCH_PICKS, shows, descriptors of destroyed objects, stale descriptor, GPU page fault, skinstat, sun-tan texture, Who, Ask]
---
# Diagnostics helpers: askwhy, constcheck, pickwatch, shows, skinstat

**In one paragraph:** Five developer tools that only do real work in **diagnostics builds** (players' release builds compile them away, except two tiny pieces). They answer narrow "why" questions: *askwhy* explains why the layer keeps asking which game memory changed (the copy cost behind "MB/frame"); *constcheck* checks whether shader constants changed between a list's submission and its execution (a source of flicker); *pickwatch* logs which texture slot a chosen shader picks by index (for missing/wrong textures); *shows* tracks which GPU descriptors still point at destroyed textures (a GPU crash cause); *skinstat* watches the characters' sun-tan textures to catch reads before they are written.

## At a glance
| | |
|---|---|
| Job | Diagnose copy-refresh cost, constant races, texture picks, stale descriptors, uninitialized skin textures |
| Runs on | Recording/submission threads, only when enabled |
| Hot path? | No in release (empty or zero-sized). In diagnostics, only when their switch is set (askwhy, pickwatch) or always counting (constcheck, shows, skinstat in diagnostics builds) |
| Depends on | [[larp-gpu - shadow]], [[larp-gpu - watch (title memory write tracking)]], [[larp-gpu - regions]], [[larp-gpu - wcheap]], [[larp-gpu - bufobj]], [[larp-gpu - titleviews]], [[larp-gpu - descriptor]], [[larp-gpu - host (submission and presents)]] |
| Used by | `host` batch updates (askwhy), `draw` (constcheck, pickwatch, skinstat, shows::listed), `descriptor`/`planes`/others (shows::wrote), copystat report |

## How it works

### askwhy.rs (`LARP_ASK_WHY=1`, diagnostics)
- Always compiled: `Who` (17 kinds of who scheduled a refresh: root SRV/CBV/UAV, vertex/index buffer, table views, heap picks, indirect args, copy source/dest, fills, ray-tracing ranges) and `Ask` (who + declared bytes; in release only `who`, which "the placement mover" also uses) (`askwhy.rs:32-142`).
- Diagnostics: per thread, a `Record` of each refresh unit (ranges asked, microseconds, bytes said written/copied whole/busy/final) (`askwhy.rs:175-250`). `end()` classifies the unit by reservation and asker, splits asked bytes into "inside declared / size unknown / beyond declared / between merged steps", classifies by the game's buffer events (write-combined heap buffers never written by CPU, initial data only, locked, final; coherent heap by creation kind), and picks one reason why it asked (`askwhy.rs:557-704`).
- `report()` logs per-frame lines: totals, per (reservation, asker), per reservation, every copy asking about >= 0.1 MB/frame, and groups by creation kind (`askwhy.rs:713-990`). Purpose: find refreshes that could skip asking.

### constcheck.rs (diagnostics)
- Shader constants in the game's graphics heap are read by the GPU from the "fed heap" card buffer when the draw runs, while a CPU fill reads the same bytes at submission; the copy queue that feeds the card buffer does not wait for earlier lists. If the game writes those bytes in between, a draw may see mixed constants (`constcheck.rs:1-19`).
- `Held::note/take/compare` (`constcheck.rs:115-196`): remember each constant range a list reads, snapshot it at submission, compare after the list ran; differences are counted and warned (`table constants: those read in the heap view changed between their list's submission and its run: ...`, max 6 per size, 96 total, `constcheck.rs:202-250`).
- `read_past` (`constcheck.rs:258-299`): flags shaders that read a constant view past its declared size (the console view carries a size; the PC heap view does not, so such reads get the next bytes).
- `line()` prints per-frame counts (`constcheck.rs:302-339`).

### pickwatch.rs (`LARP_WATCH_PICKS`, diagnostics)
- Syntax `<hash>:u<n>:s<slot>+<dword>:<offset>[,...][:s<slot>+<dword>@<byte>]` (`pickwatch.rs:17-30`; example for glass `b37565055f2f7d3b`).
- For each draw of that shader, reads the material's slot indices from game memory and logs when the slot or what it holds changes (`pick_changed`, `say_pick`), and when 4 stipple floats drop below 1 (`floats`) (`pickwatch.rs:132-182`). Max 20,000 lines.

### shows.rs (diagnostics)
- A descriptor holds no reference to its texture; if the texture is destroyed while a descriptor still shows it, a shader reading it causes a **GPU page fault** (device removed). The layer keeps textures alive with separate references; this record checks those references never miss (`shows.rs:1-17`).
- `wrote` (always callable; empty in release) records each descriptor write; `gone` is told by the host when an object is destroyed and logs an **error** listing descriptors still showing it; `listed` logs when a shader's slot list names such a stale descriptor; `line()` reports totals ("must be 0") (`shows.rs:146-311`).

### skinstat.rs (diagnostics)
- The game keeps two 256x256 R10G10B10A2 UAV "sun-tan" textures for peds, cleared by a compute pass before use; reading one before any write shows whatever the host created it with (`skinstat.rs:1-12`).
- Counts reads/writes per texture and frame, logs when reads or writes begin (after a 16-frame gap), and reads before any write (`skinstat.rs:42-126`).

## File by file
- **`askwhy.rs`** - `Who`/`Ask` (always) and the `LARP_ASK_WHY` classifier and report (diagnostics). No tests.
- **`constcheck.rs`** - constant-race checker and read-past-size reporter (module compiled only with `diagnostics`, `lib.rs:70-71`). No tests.
- **`pickwatch.rs`** - `LARP_WATCH_PICKS` parser and change logger (diagnostics module, `lib.rs:129-130`). No tests.
- **`shows.rs`** - stale-descriptor tracker; `wrote` is a no-op in release (`shows.rs:27-32`). No tests.
- **`skinstat.rs`** - sun-tan texture counters (diagnostics module, `lib.rs:125-126`). No tests.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `Who`, `Ask` | `askwhy.rs:35`, `:93` | Who scheduled a refresh |
| `askwhy::begin/asked/said/end/report` | `askwhy.rs:205-990` | Refresh classification |
| `constcheck::Held`, `read_past`, `line` | `constcheck.rs:82`, `:258`, `:302` | Constant race / read-past |
| `pickwatch::wanted`, `pick_changed`, `say_pick`, `floats`, `peek` | `pickwatch.rs:71-182` | Pick watch |
| `shows::wrote`, `gone`, `listed`, `heap`, `line` | `shows.rs:27-311` | Stale descriptors |
| `skinstat::read`, `written`, `line` | `skinstat.rs:64-126` | Sun-tan textures |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `LARP_ASK_WHY` | off | `1` enables refresh classification (diagnostics builds) | `askwhy.rs:161` |
| `LARP_WATCH_PICKS` | unset | Shader hash and slot spec to watch (diagnostics) | `pickwatch.rs:75` |
| Line caps | 6/size, 96 total (constcheck); 20,000 (pickwatch); 600 per kind (shows) | Log volume limits | `constcheck.rs:72-73`, `pickwatch.rs:118`, `shows.rs:98` |

## Log messages
- `why refreshes ask (LARP_ASK_WHY=1): ...` and `ask-why ...` report lines (debug).
- `table constants: those read in the heap view changed between their list's submission and its run: ...` (**warn**) - a real race seen; possible flicker.
- `table constants: a stage reads them in the heap view at offsets that can pass their size: ...` (debug).
- `picks watch: ...`, `LARP_WATCH_PICKS: is <hash>:u<n>:... not watched` (warn on bad syntax).
- `descriptors of destroyed objects: the host destroyed ... while N descriptor(s) showed it: ...` (**error**) and `... a bind of program X reads a list of slots that names N of them` (**error**) - a likely cause of GPU crashes (device removed).
- `sun-tan texture: read begins` / `writes begin` (debug), and per-frame lines.

## Performance
None in release builds (zero-sized `Ask`, empty `wrote`). In diagnostics builds, constcheck copies constant ranges twice per list and shows takes a global mutex per descriptor write; both slow the game noticeably, by design.

## Risks, bugs and oddities
1. `shows` records are diagnostics-only, so a release user hitting a GPU page fault from a stale descriptor gets no hint in the log. Medium.
2. `constcheck` can only compare ranges whose memory is fully mapped at both times (`readable`, `constcheck.rs:95-99`); others are counted "not read". Low.
3. `skinstat`'s detection is by texture shape alone (256x256, one mip, 10:10:10:2, UAV, `skinstat.rs:44-51`); other textures of the same shape would be counted too. Low.

## How it could be improved
1. **Ship a cheap release-build version of `shows`** (just count stale descriptors and log the first one) to explain "device removed" crashes from players. **[stability]** Impact medium, effort medium.
2. Use askwhy's findings to add "never written by CPU since creation" fast paths to refreshes, reducing MB/frame copied. **[low-end] [stutter]** Impact medium, effort medium (data-driven).
3. If constcheck shows races in release-relevant pools, order the feed copies after earlier lists for those ranges. **[visual]** Impact medium, effort medium.

## Related
- [[larp-gpu - capture (frame dump)]]
- [[larp-gpu - watch (title memory write tracking)]]
- [[larp-gpu - shadow]]
- [[larp-gpu - descriptor]]
- [[larp-gpu - crate overview]]
