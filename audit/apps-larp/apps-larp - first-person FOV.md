---
crate: larp (apps/larp)
files:
  - apps/larp/src/first_person_fov.rs (354 lines)
lines: 354
tags: [audit, audit/apps-larp, topic/camera, topic/first-person]
aliases: [first person FOV, field of view, FOV slider, first_person_fov, LARP_TRACE_FOV, camera publish hook, before_publish]
---
# First-person field of view

**In one paragraph:** When first-person view is on (F7, the menu or the settings file), this hook changes the game's camera field of view (FOV, how wide the view is) to the horizontal angle the player picked (70 to 120 degrees). It changes the lens right where the game hands the finished camera to the renderer, and only for the plain gameplay camera, so cutscenes, blends and scopes are left alone. Zooms keep their ratio. Only on retail build 1.0.2.1.

## At a glance
| | |
|---|---|
| Job | Apply the player's first-person FOV to the final gameplay camera |
| Runs on | The game's camera thread, once per camera update (per frame) |
| Hot path? | Per frame, but tiny: a handful of memory reads and one `atan`/`tan` |
| Depends on | [[larp-loader - callhook]] (`redirect_call`), [[larp-hle - settings]] (`first_person_fov`), [[larp-hle - firstperson]] (`on`) |
| Used by | `hooks.rs:2633`, only after the first-person camera selector hook succeeded ([[apps-larp - hooks (game code patches placed before start)]]) |

## How it works
1. **Install** (`first_person_fov.rs:200-231`): build must be retail 1.0.2.1 (`first_person_fov.rs:13`, `192-194`). Four code ranges are checked: the `lea rcx,[rsp+1d0h]` before the only call to the camera publisher, the publisher's copy call, the FOV store, and the view-state accessor (`first_person_fov.rs:206-220`). Then the call at `+0xC6CB20` to the publisher `+0xF51CB0` is redirected through `callhook::redirect_call` to `before_publish`, which runs before the publisher with all registers available (`first_person_fov.rs:224`).
2. **Each camera update** (`before_publish`, `first_person_fov.rs:156-190`): stop unless a FOV is set in settings and first person is on (`first_person_fov.rs:157-162`); check the return address and that `rcx` is the caller's stack frame (`first_person_fov.rs:166-172`).
3. **Gameplay camera only** (`gameplay_lens`, `first_person_fov.rs:106-144`; `Selection::gameplay_only`, `first_person_fov.rs:62-69`): exactly one director that is the gameplay director, exactly one camera, and its class is one of the two gameplay classes. Then `lens()` (`first_person_fov.rs:73-100`) checks the director's vtable and state fields, and that the view component's actual mode is **2** (first person), and reads the native lens at `director+0x180+0x50`.
4. **Adjust** (`adjusted`, `first_person_fov.rs:38-46`): treats the game's nominal 54° vertical as the 16:9 reference; scale = tan(h/2)·(9/16)/tan(27°); new vertical = 2·atan(tan(native/2)·scale). A 27° zoom therefore stays exactly half-tangent of 54°. Inputs outside 70..120 (horizontal) or 1..130 (vertical) are refused.
5. **Write only if unchanged** (`apply`, `first_person_fov.rs:146-154`): only when the frame's FOV still equals the native lens, so a later override or an already-adjusted reused frame is never rescaled again.

## File by file
- **`apps/larp/src/first_person_fov.rs`** — constants (RVAs of the publish call, globals, vtables), `adjusted`, `Selection`, `gameplay_lens`, `apply`, `before_publish`, `install`. Tests (`first_person_fov.rs:233-354`): only the single gameplay camera qualifies; mode must be 2 with a matching child; the horizontal reference and zoom ratio are exact for 70..120; a reused frame is never rescaled; invalid lenses and other builds are untouched.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `install` | `first_person_fov.rs:200` | Byte checks and call redirect |
| `before_publish` | `first_person_fov.rs:156` | Per-update hook |
| `gameplay_lens`, `Selection` | `first_person_fov.rs:106`, `49` | Is this the plain gameplay camera, and its lens |
| `adjusted`, `apply` | `first_person_fov.rs:38`, `146` | The FOV maths and the write rule |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| first-person FOV setting (`larp_hle::settings::first_person_fov`) | unset (game's own) | Horizontal FOV 70..120 | `first_person_fov.rs:157` |
| `first_person` option / F7 | off | Must be on | `first_person_fov.rs:160` |
| `LARP_TRACE_FOV` | off | `1` logs selection changes and some frames | `first_person_fov.rs:30-33` |

## Log messages
| Message | Meaning |
|---|---|
| `first-person FOV disabled: unexpected code at title+0x...` | Other build or patched exe |
| `first-person FOV disabled: <error>` | Call redirect failed |
| `first-person FOV: camera handoff at title+0xc6cb20` (debug) | Installed |
| `first-person FOV: directors=.. cameras=.. class=.. gameplay=..` / `frame=.. requested=.. native=.. output=..` | With `LARP_TRACE_FOV=1` |

## Performance
Negligible: a few reads, one accessor call and some trig per camera update. A wider FOV does make the GPU draw more of the world (more objects in view), so on a GPU-limited RTX 2070 a 110-120° FOV can cost frame rate.

## Risks, bugs and oddities
1. Hard-coded retail addresses inside this file (`first_person_fov.rs:14-27`) rather than the game table; any update disables it. Confidence high.
2. The 54° reference is described as approximate (`first_person_fov.rs:35-37`); the result is a nominal, not measured, horizontal FOV. Confidence medium.
3. Only affects mode 2 gameplay camera: vehicles in first person with a separate optical camera are skipped (`first_person_fov.rs:59-61`) — by design.

## How it could be improved
1. **[maintainability]** Move the addresses into `larp-game`'s hooks table. Impact low, effort small.
2. **[low-end]** Show in the menu that a wider FOV costs GPU time. Impact low, effort small.
3. **[visual]** Offer the same FOV for third person (same publish point, different selection). Impact medium for users, effort medium.

## Related
- [[apps-larp - hooks (game code patches placed before start)]] (camera selector, `hooks.rs:2549-2637`)
- [[larp-hle - firstperson]], [[larp-hle - settings]], [[larp-loader - callhook]]
