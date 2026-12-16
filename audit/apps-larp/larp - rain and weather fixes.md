---
crate: larp
files:
  - apps/larp/src/rain.rs (1283 lines)
  - apps/larp/src/weather.rs (1365 lines)
lines: 2648
tags: [audit, audit/larp, topic/weather, topic/title-hooks, topic/visual]
aliases: [rain fix, missing rain, free-roam rain, LARP_RAIN_FIX, F10 rain toggle, weather fix, LARP_WEATHER_FIX, dynamic weather, season sync, stuck weather, frozen weather, orphaned weather lock, overtime weather, day-0 wraparound, _RESET_WEATHER_OVERRIDES, VirtualQuery cache, MappedCache]
---
# Rain fix and weather fix (community fixes for missing rain and stuck weather)

**In one paragraph:** two community fixes ported into VODKA. The **rain fix** (`rain.rs`) restores falling rain in free roam on game build 1.0.2.1: some wet weather types point at a "preset" that has no rain, so while such weather is active the fix temporarily points them at the matching rainy base preset and drives the game's rain particle override, then puts everything back. It can be toggled live with **F10** and defaults to `LARP_RAIN_FIX`. The **weather fix** (`weather.rs`, opt-in with `LARP_WEATHER_FIX=1`) patches several game weather functions so the dynamic weather cycle does not get stuck after missions or saves, seasons follow story progress, and some date arithmetic bugs are fixed. Neither affects performance noticeably; they are about visuals and correctness.

## At a glance
| | |
|---|---|
| Job | Rain: restore free-roam rain. Weather: un-stick weather locks, fix seasonal lookup, timers and wraparounds |
| Runs on | The game's weather/update thread, right after its dynamic weather update (once per weather tick) |
| Hot path? | Light: a few memory reads per tick; `VirtualQuery` only on cache misses |
| Depends on | [[larp-game - hooks]] (`Weather` table), [[larp-loader - detour]], [[larp-hle - settings]] (F10 rain choice) |
| Used by | `apps/larp/src/run.rs:318-319` (`weather::install`, then `rain::install(..., weather::installed())`) |

## How it works

### Rain fix (`rain.rs`)
1. **Install** (`install`, `rain.rs:733-768`): only for the exact executable hash of 1.0.2.1 (`IMAGE`, `rain.rs:18`; `supported`, `rain.rs:562-567`). Checks that the update function and every fixed global lie in the image and are mapped with the right access (`valid_image`, `rain.rs:569-595`). If the weather fix already hooked the dynamic update, it shares that hook (the weather hook calls `rain::tick`, `weather.rs:956`); otherwise it detours the update itself (`rain.rs:739-755`, `hook_update_dynamic` at `rain.rs:722-729`). Reads `LARP_RAIN_FIX` (`1`/`on`/`true`) as the default and enables the F10 toggle (`rain.rs:756-767`). It is installed even when off so F10 works without restarting.
2. **Tick** (`tick` / `tick_at`, `rain.rs:656-720`), after every dynamic weather update:
   - Enabled = the F10 choice if made, else the default (`rain.rs:658`; `crates/larp-hle/src/settings.rs:158-164`). If disabled and nothing of ours is active, return immediately.
   - Re-reads the weather type table (count must be 18..512, `rain.rs:275-283`) and checks addresses through `MappedCache` (`rain.rs:94-148`): a 16-entry cache of committed memory regions checked with `VirtualQuery`, cleared when the table or the atmosphere manager pointer changes (`rain.rs:675-678`). The comment explains why: `VirtualQuery` takes a process-wide Windows lock that the GPU page-watch and pager also use, so calling it every tick stalled the update thread (`rain.rs:88-93`). This is a **stutter fix**.
   - If a story mission or cutscene owns the weather (mission flag, or the atmosphere manager has active presets), the fix steps back (`mission_or_cutscene_with`, `rain.rs:602-613`). Player/trainer forced weather in free roam still gets rain.
   - Works out the active blend: override index, else forced index, else previous/next type and interpolation (`active_blend`, `rain.rs:623-649`).
   - `Types::plan` (`rain.rs:365-393`) samples both blended types: if a wet kind (rain, heavy rain, shower(s), heavy shower, drizzle, thunderstorm, tropical storm, hurricane, thunder, thunder-lightning; `rainy_base`, `rain.rs:40-55`) has a preset with zero rain, plan to point it at the rainy base type's preset. Only patches if all five rainy base presets really rain (`rain.rs:382-388`). Intensity = blended rain amount, capped at 1.0.
   - `State::update` (`rain.rs:445-542`) restores patches no longer wanted, applies new ones with compare-and-swap (never overwriting a value the game just wrote), rolls back on any conflict, handles a table that shrank temporarily, and writes the rain particle override **only if the game's own value is its "inactive" negative sentinel** (so a game-set value always wins).
   - Logs "rain fix: driving falling rain" or "rain fix: released" with a reason when the state changes (`rain.rs:697-718`).

### Weather fix (`weather.rs`)
1. **Install** (`install`, `weather.rs:1163-1287`): only when `LARP_WEATHER_FIX` is exactly `1` (`parse_enabled`, `weather.rs:1099-1106`) and the build has a weather table. Compares all 11 sites before writing (`weather.rs:1178-1202`), then `install_all_atomic` (`weather.rs:1112-1145`) applies a small byte patch and 10 detours; if any fails, everything already placed is restored byte for byte (`restore_code_bytes`, `weather.rs:1148-1158`) and the fix stays off. `AT` is set only after full success (`weather.rs:1278-1281`).
2. **Fixes** (numbering from the original project):
   - **Fix 1** byte patch: overtime weather "persist after" uses the caller's value instead of always 1 (`weather.rs:1125-1128`).
   - **Fix 2a** `hook_find_weather_in_season` (`weather.rs:508-577`): if the game cannot find a weather type in the current season, search the active subseason's day patterns directly, then through a generic-to-seasonal equivalence map built once from the game's own loaded tables (`ensure_season_map`, `weather.rs:366-422`); keep the day offset non-negative so dates never fall into 1969.
   - **Fix 2b** `hook_handoff_to_dynamic` (`weather.rs:580-598`): if a hand-off back to dynamic weather leaves the forced type stuck, retry with fallback and clear forced weather.
   - **Fix 2c** `hook_clear_weather_persist` (`weather.rs:602-617`): also clear "persist after overtime" mid-transition.
   - **Fix 3a** `hook_update_overtime` (`weather.rs:712-846`): finish the overtime release in the same shifted clock domain (clock + day offset + time offset) as the expiry check; guards a zero/NaN duration.
   - **Fix 3b** in `hook_update_dynamic` (`weather.rs:930-950`): clear a hold timer that has expired or is more than a day ahead.
   - **Fix 3c** `hook_eval_offset_hours` (`weather.rs:702-708`): forecasts include the time offset.
   - **Fix 4** `hook_get_prev_day_pattern` (`weather.rs:658-699`): fixes `(day - 1) % days` unsigned wraparound on day 0.
   - **Fix 5** `hook_reset_weather_overrides` (`weather.rs:620-655`): implements the script command that is an empty stub in this build (clears freeze/force/persist under the script mutex).
   - **Fix 6** season sync (`weather.rs:1019-1040`, `sync_season_on_game_thread` at `weather.rs:894-923`): after a load or when the story advances, move to the story's minimum subseason, never backwards, only in calm free roam.
   - **Fix 7** watchdog (`weather.rs:1042-1087`): a forced or frozen weather in free roam that lasts while the clock runs is released after 15 s following a mission, 30 s following a save, or 120 s otherwise (`weather.rs:26-30`; `release_weather_lock_on_game_thread`, `weather.rs:870-892`).
   - Save/load hooks note save times and request a season sync after a load (`weather.rs:848-868`).

## File by file
- **`apps/larp/src/rain.rs`**: rain fix, mapped-region cache, install. Tests (`rain.rs:770-1283`): interpolation sanitising; every wet kind maps to a rainy base; exact build and checked addresses only; wet blend restored on dry or disable; reloaded tables rechecked, never restoring into another table; shrunk counts keep patches until recovery; transient missing table; game-owned values survive; invalid weather never leaves a partial patch; working rain untouched and intensity capped; missions/cutscenes own weather while forced free-roam stays active; two patches with a shrink; only one `VirtualQuery` call site in the file; ticks probe memory only on warm-up and root changes; cache rechecks write permission and cleared regions.
- **`apps/larp/src/weather.rs`**: weather fix detours, game structure layouts (`DateTime`, `CycleEntry`, `SetEntry`, `DayPattern` with size asserts, `weather.rs:117-190`), helpers, install with rollback. Tests (`weather.rs:1289-1365`): opt-in parsing; a failed fourth detour rolls back every site and leaves `AT` unset.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `rainy_base` | `rain.rs:40-55` | Wet weather kind to rainy base type |
| `MappedCache`, `query_mapped_region` | `rain.rs:94-216` | Cached `VirtualQuery` validity checks |
| `Types`, `Patch`, `Plan`, `Blend` | `rain.rs:260-423` | Weather table view and patch plan |
| `State::update` | `rain.rs:445-542` | Apply/restore patches and FX override |
| `Site`, `active_blend`, `mission_or_cutscene_with` | `rain.rs:545-650` | Fixed globals and ownership |
| `tick`, `tick_at`, `install` (rain) | `rain.rs:656-768` | Per tick and install |
| `RuntimeSeasonMap`, `ensure_season_map` | `weather.rs:60-67`, `weather.rs:366-422` | Season equivalence map |
| `WatchdogState` | `weather.rs:75-111` | Lock watchdog state |
| `hook_*` | `weather.rs:508-868`, `weather.rs:927-1089` | The fixes |
| `install_all_atomic`, `install` (weather) | `weather.rs:1112-1287` | All-or-nothing install |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `LARP_RAIN_FIX` | off | `1`/`on`/`true`: rain fix on by default | `rain.rs:756-757` |
| F10 menu rain choice | follows `LARP_RAIN_FIX` | Live on/off | `rain.rs:658`, `crates/larp-hle/src/settings.rs:158-164` |
| `LARP_WEATHER_FIX` | off | Exactly `1` installs the weather fix | `weather.rs:1099-1106` |
| `MAX_TYPES` | 512 | Max weather types accepted | `rain.rs:35` |
| `POST_MISSION_GRACE_SEC` / `POST_SAVE_GRACE_SEC` / `FREEROAM_TIMEOUT_SEC` | 15 / 30 / 120 s | Watchdog release times | `weather.rs:26-28` |
| `RECENT_WINDOW` / `CLOCK_RUNNING_WINDOW` | 600 s / 5 s | "Recent" mission/save; clock considered running | `weather.rs:29-30` |

## Log messages
- `rain fix: live toggle available` (info, with `enabled`), `rain fix: driving falling rain` (info: prev, next, patched, intensity), `rain fix: released` (info: reason `disabled`, `mission_or_cutscene`, `dry_or_external`), `rain fix: invalid weather image ranges` (warn), `rain fix: weather update hook unavailable: …` (warn).
- `weather: dynamic weather & season fixes installed (11/11 hooks)` (info), `weather: …; weather fix left disabled` (warn), `weather: title+0x… (<name>) is not the shape this table has for this build; the weather fix is left out` (warn), `weather: not installed (LARP_WEATHER_FIX=1 installs the fixes)` and `weather: no hook table for this build` (debug), `weather: released orphaned lock (force=#N, frozen=N) — <reason>` (info), `weather: synced season (a, b) -> (c, d) (DOY n)` (info), `weather: rollback at 0x… failed` (error), plus debug lines for each fix ("matched type", "remapped type", "unmapped handoff", "cleared mid-overtime persist flag", "_RESET_WEATHER_OVERRIDES cleared residual lock/freeze", "day-0 previous-day wraparound prevented", "released unmapped overtime handoff", "synced Stage-2 release", "cleared stale/mismatched hold timer").

## Performance
- Rain: one mutex, a handful of reads and compare-and-swaps per weather tick; `VirtualQuery` only when the cache misses (tested to be zero in steady state, `rain.rs:1161-1254`). This cache exists specifically to avoid update-thread stalls.
- Weather: per tick a few reads, story condition queries (`query_story_min_rank`, one game call per story stage until one matches, `weather.rs:488-501`) and a mutex. Negligible.

## Risks, bugs and oddities
- **Rain fix only works on the exact 1.0.2.1 executable** (`rain.rs:18`, `rain.rs:563-565`). Other builds silently get no rain fix (no log). Confidence high.
- `MappedCache` trusts a cached region until a root pointer changes (`rain.rs:130-147`); memory freed inside a cached region would not be noticed. Game heap regions usually stay committed. Confidence low risk.
- The weather fix reads game tables through raw pointers without the `VirtualQuery` checks the rain fix uses (`weather_tables_ready`, `weather.rs:334-354`; `ensure_season_map`). A bad pointer would crash. Confidence low-medium.
- `ensure_season_map` is built once (`weather.rs:367`) as soon as the active set is ready; if other sets load later, the map stays incomplete for the session. Confidence medium, impact low.
- `while day_off < 0 { day_off += num_days }` (`weather.rs:564-566`) loops once per cycle length; a hugely negative value from the game would spin for a long time. Confidence low.
- `hook_update_overtime` returns 0 without calling the original when no overtime is active (`weather.rs:719-722`); correct only if the original does nothing in that case **(unsure)**.
- Comment says "1 byte patch" (`weather.rs:1108`) but the patch is described as 3 bytes (`weather.rs:1125`). Cosmetic.

## How it could be improved
1. **[visual]** Log once at info when the rain fix is not available for this build (hash mismatch), so users know why rain is missing. Impact low, effort small.
2. **[stability]** Validate weather table pointers in the weather fix with the same `MappedCache` the rain fix uses. Impact medium, effort small.
3. **[visual]** Rebuild the season map when the day-pattern count or table pointers change instead of once. Impact low, effort small.
4. **[maintainability]** Move the rain fix's hard-coded RVAs (`rain.rs:20-26`) into the build hook table so future builds only need table entries. Impact medium, effort medium.
5. **[visual]** Offer the weather fix in the launcher/F10 menu instead of only an environment variable. Impact low, effort small.

## Related
- [[larp-game - hooks]]
- [[larp-hle - settings]]
- [[larp - hooks]]
