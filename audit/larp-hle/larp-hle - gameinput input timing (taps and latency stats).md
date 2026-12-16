---
crate: larp-hle
files:
  - crates/larp-hle/src/modules/gameinput/taps.rs (275 lines)
  - crates/larp-hle/src/modules/gameinput/stats.rs (497 lines)
lines: 772
tags: [audit, audit/larp-hle, topic/input, topic/latency, topic/low-fps]
aliases: [taps, tap retention, lost key presses, input during hitches, input latency, input stats, input over N frames, gamepad readings handed out, poll interval, KEEP, MOST]
---
# Input timing: tap retention across slow frames, and input latency stats

**In one paragraph:** At 15-25 fps the game looks at input only every 40-66 ms, and during a hitch it can go 150-800 ms without looking. `taps.rs` makes sure a quick **keyboard or mouse** press still reaches the game: a press that started and ended between two of the game's reads is held "down" for the next read, then "up", and several quick presses (mashing, wheel notches) are played back one by one. Presses older than 1 second are dropped so nothing leaks into the next scene. `stats.rs` measures the whole input path (how stale readings are, how long from a button change until the game reads it and until the next frame is shown) and writes two debug lines with each periodic report.

## At a glance
| | |
|---|---|
| Job | Keep unread digital KB/M presses until the game reads them; measure input latency |
| Runs on | Gameinput poll thread (`Taps::poll`, stats from the poll); the game's thread (`Taps::read`, stats on each reading call); present callback; report callback |
| Hot path? | Small work on every poll and every reading call |
| Depends on | `larp_gpu::frame::current`, `larp_gpu::on_every_report`, `larp_gpu::queue::on_present` |
| Used by | [[larp-hle - gameinput (input hub, polling and readings)]], [[larp-hle - gameinput mnk (mouse and keyboard bindings)]] (`retain_taps`, focus reset) |

## How it works

### Taps (`taps.rs`)
- 16 tracked bits: the 14 pad buttons plus LT and RT counted as "down" above 0.5 (`bits`, `crates/larp-hle/src/modules/gameinput/taps.rs:32-36`).
- `poll(keys, active, now)` (`crates/larp-hle/src/modules/gameinput/taps.rs:43-84`), every 8 ms with the keyboard/mouse pad:
  - If not active (mnk says do not retain: vehicles, menus, light-trigger modes, F6 unlocked), reset and pass through.
  - Each rising edge adds one unread press for that button (max **8**, `MOST`), and sets its expiry to now + **1 s** (`KEEP`).
  - While a button has unread presses: if the game's last read showed it down, force it **up** this poll (so the next press is a new edge), otherwise force it **down**. Triggers are forced to 1.0 or 0.0 the same way.
- `read(pad)` (`:90-104`) is called from `current_reading` after the game successfully read a pad (`crates/larp-hle/src/modules/gameinput.rs:2121-2123`): a button now seen down that was not before consumes one unread press. If a button is seen down while taps tried to lift it, another device (a real controller) is holding it, so the queued press is dropped instead of firing after that hold ends.
- Result, with examples from the tests: a 16 ms press reaches a 30 fps reader once (`:127-145`); a tap released 8 ms after press **waits out an 800 ms frame** and is read once (`:148-164`); three wheel notches before one read become down/up/down/up/down/up over six reads (`:177-193`); more than 8 queued presses are capped (`:214-229`).

### Stats (`stats.rs`)
Collected always (not only in debug builds) and printed at debug level:
- Per device and call kind (current/next/previous/temporal): calls per frame, most in one frame, "not found", "reference too old" (`Calls`, `crates/larp-hle/src/modules/gameinput/stats.rs:103-126`).
- Gamepad readings handed out: **age** (time since that reading was made), how many newer readings exist, and **time since the poll thread last finished** (`pad_reading`, `:228-250`).
- Poll thread: interval, wait for the source lock, keyboard query time, `XInputGetState` time on a pad and on an empty slot, `XInputSetState` time, rumble calls per frame (`:253-296`).
- **Change to pickup**: each pad change is followed until the game first reads it (ms and frames begun), to the next present, and from the read to the first and second present after it (`changed`, `presented`, `:344-392`). At most 128 unread changes per device are followed.
- **Duplicate pads**: when one host slot reaches the same active state another slot had within 10 s, the delay is recorded ("the same active state reached by another host slot later"), which reveals one controller listed twice with one copy late (`host_pads`, `:314-341`).
- Host packet counters per slot (from `Packets`).

### How to read the stats at low fps
"to the title's first read" is mostly half a frame on average (the game reads once per frame); at 20 fps expect roughly 25 ms median and up to ~50 ms worst, plus hitches. "since the poll thread last read the host" should stay at or below ~8 ms; higher means the poll thread is being starved of CPU.

## File by file
- **`crates/larp-hle/src/modules/gameinput/taps.rs`** (275 lines): the `Taps` tracker (ported from larpcity/larp a5be5808). Tests: 16 ms press at 30 fps, hitch vs long stall, no revival after a poll stall, presses between reads one by one, release before re-press, cap and reset, physical pad hold not hiding a queued release, keyboard tap inside a pad hold not firing after it.
- **`crates/larp-hle/src/modules/gameinput/stats.rs`** (497 lines): `Samples` (count/median/worst with a 16,384-value cap), call counters, change follow-up, trails, and the two report lines. No tests.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `Taps::poll` | `crates/larp-hle/src/modules/gameinput/taps.rs:43` | Inject held/lifted states for unread presses |
| `Taps::read` | `crates/larp-hle/src/modules/gameinput/taps.rs:90` | Consume presses the game saw |
| `Taps::reset` | `crates/larp-hle/src/modules/gameinput/taps.rs:39` | Drop all (focus change) |
| `stats::report` | `crates/larp-hle/src/modules/gameinput/stats.rs:395` | Writes the two debug lines |
| `stats::changed`, `presented`, `pad_reading` | `crates/larp-hle/src/modules/gameinput/stats.rs:344`, `:369`, `:228` | Latency follow-up |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `KEEP` | 1 s | Unread press lifetime | `crates/larp-hle/src/modules/gameinput/taps.rs:14` |
| `MOST` | 8 | Max unread presses per button | `crates/larp-hle/src/modules/gameinput/taps.rs:16` |
| `CAP` | 16384 | Samples kept per measure per report | `crates/larp-hle/src/modules/gameinput/stats.rs:25` |
| `UNREAD` / `KEPT` / `TRAIL_WINDOW_US` | 128 / 128 / 10 s | Follow-up limits | `crates/larp-hle/src/modules/gameinput/stats.rs:29-33` |
No environment variables.

## Log messages
- `host pads since the last line: packet number changes per slot [...], its rise per slot [...] ...; a host pad used since the start: true/false` (debug): a rise larger than the change count means the pad changed more than once between two polls.
- `input over N frames: reading calls; device 0: current X/frame ...; gamepad readings handed out: age ... ms ...; poll thread: interval ... ms ...; rumble: ...; pad changes by device ...; the same active state reached by another host slot later ...; from a change: to the title's first read ... ms (... frames begun), to the next present ...` (debug): the full input latency picture.

## Performance
- Taps: a 16-entry loop per poll. Negligible.
- Stats: one global mutex taken several times per poll and twice per game reading call; `pad_reading` scans up to 128 followed changes per call (`crates/larp-hle/src/modules/gameinput/stats.rs:243-249`); each report sorts up to 16,384 values per measure with `select_nth_unstable`. Small, but always on.

## Risks, bugs and oddities
1. **Only keyboard/mouse presses are retained**; controller presses are not (see the hub note). Confidence: high.
2. Taps are reset whenever mnk says retention is off (`poll(..., false, ...)` resets, `crates/larp-hle/src/modules/gameinput/taps.rs:44-47`), so entering a vehicle drops unread presses. Confidence: high, low impact.
3. Stats run in release builds even though output is debug level. Confidence: high, low impact.

## How it could be improved
1. **A second `Taps` for physical controller buttons** [low-end] [stutter]: same logic on the merged host/HID pad buttons. Impact: medium at 15-25 fps. Effort: medium.
2. **Gate stats behind a flag** [low-end]. Impact: low. Effort: small.
3. **Expose "to the title's first read" in the F9 performance panel** so the owner can see input latency live [maintainability]. Impact: low. Effort: medium.

## Related
- [[larp-hle - gameinput (input hub, polling and readings)]]
- [[larp-hle - gameinput mnk (mouse and keyboard bindings)]]
- [[larp-gpu - overlay]]
