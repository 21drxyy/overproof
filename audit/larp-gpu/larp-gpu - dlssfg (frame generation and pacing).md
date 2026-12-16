---
crate: larp-gpu
files:
  - crates/larp-gpu/src/dlssfg.rs (2698 lines)
lines: 2698
tags: [audit, audit/larp-gpu, topic/frame-generation, topic/frame-pacing, topic/latency]
aliases: [frame generation, DLSS frame generation, DLSS-G, DLSS FG, MFG, multi frame generation, FSR frame generation, frame gen smear, smearing, ghosting, generated frames, frame pacing, larp-frame-pacer, frame_generation, frame_generator, LARP_FRAME_GENERATION, LARP_FRAME_GENERATOR, 2x 3x 4x, stuck DLSS-G, DLSS-G status]
---
# Frame generation: choosing the generator, gathering its inputs, pacing the frames

**In one paragraph:** Frame generation ("FG") makes extra pictures between the game's real frames so the screen shows 2x, 3x or 4x as many pictures. It does not make the game run faster; it guesses in-between pictures from the last two real frames, their depth (how far each pixel is) and their motion vectors (how far each pixel moved). `dlssfg.rs` is the switchboard for this. It picks which generator runs (NVIDIA DLSS-G through Streamline, or AMD FSR), copies each frame's depth and motion vectors the moment the game's upscaler is called, reads the game's camera, and at each present either hands everything to Streamline (which then generates, presents and paces the frames itself) or, for FSR, generates on a list of ours and shows the frames with its own pacing thread. It also feeds the same inputs to Intel XeSS FG ([[larp-gpu - xess and xefg (Intel XeSS upscaling and frame generation)]]), to Neural Rendering and to Reflex 2 Frame Warp ([[larp-gpu - framewarp (Reflex 2 Frame Warp)]]).

## At a glance
| | |
|---|---|
| Job | Pick a generator, capture per-frame inputs (depth, motion vectors, camera), drive DLSS-G (Streamline) or FSR FG at each present, pace FSR's frames |
| Runs on | Render/record thread (input copy at the upscaler dispatch), submit/present thread (`submitted`, `present`), one pacer thread `larp-frame-pacer` (FSR only) |
| Hot path? | Yes: `dispatched` runs once per frame on the recording thread, `present` once per present. Both take mutexes (`PENDING`, `SUBMITTED`, `PRESENTING` / `SL_SIDE`) |
| Depends on | [[larp-gpu - streamline and reflex (DLSS-G plumbing and latency)]], [[larp-gpu - fsrfg (AMD FSR frame generation)]], [[larp-gpu - framewarp (Reflex 2 Frame Warp)]], [[larp-gpu - host (submission and presents)]], [[larp-gpu - dlss]], [[larp-gpu - barriers]], [[larp-gpu - planes]], [[larp-gpu - overlay]] |
| Used by | `host.rs` present path (`host.rs:16412`), `dlss.rs`/`fsr.rs` upscaler answers (`dlss.rs:1949`, `dlss.rs:2152`, `fsr.rs:437`), `queue.rs` (`queue.rs:244`, `queue.rs:299`), settings ([[larp-hle - settings]]) |

## How it works

### 1. What the user asks for (settings and menu)
- `frame_generation` (`off`, `2x`, `3x`, `4x`; env `LARP_FRAME_GENERATION`) calls `ask(count)` where count is generated frames per real frame (0 to 3) (`crates/larp-hle/src/settings.rs:334-336`). `ask` stores `count.min(3)` into `ASKED` (`crates/larp-gpu/src/dlssfg.rs:256-259`).
- `frame_generator` (`dlss` = 1, `fsr` = 2, `xess` = 3; env `LARP_FRAME_GENERATOR`) calls `ask_generator` (`crates/larp-gpu/src/dlssfg.rs:264-272`). Anything else is 0 = "default".
- Both can change at any time from any thread; they are taken at the game's next present (`switch`, `crates/larp-gpu/src/dlssfg.rs:1512`). XeSS is the exception: it is a swap chain made at startup, so XeSS is only picked up at start (`crates/larp-gpu/src/dlssfg.rs:274-282`, `crates/larp-gpu/src/xefg.rs:146-158`).
- Default generator: DLSS where it can generate, else FSR where it can (`chosen`, `crates/larp-gpu/src/dlssfg.rs:227-234`). If XeSS is named, the layer's own generators stay off (`wanted` returns `(Fsr, 0)` at `crates/larp-gpu/src/dlssfg.rs:360-362`).

### 2. What each generator can offer (start of run)
`prepare` (`crates/larp-gpu/src/dlssfg.rs:424-457`) asks each generator once and caches the answer in `OFFERED`:
- **DLSS** (`available_dlss`, `crates/larp-gpu/src/dlssfg.rs:462-475`): needs Streamline set up (`streamline::active()`), and a camera hook for this game build. **If the MFG Unlocker DLL is loaded it always offers 3 (4x)** regardless of what the card says (`crates/larp-gpu/src/dlssfg.rs:469-472`). Otherwise it offers what Streamline's `slDLSSGGetState` says, at least 1.
- **FSR** (`available_fsr`, `crates/larp-gpu/src/dlssfg.rs:479-490`): needs AMD's FidelityFX runtime, a camera hook, and a frame generation version for the card. Always 1 (2x) (`FSR_MOST`, `crates/larp-gpu/src/dlssfg.rs:120`).
- The DLSS maximum can only go **up** later (`raise_most` uses `fetch_max`, `crates/larp-gpu/src/dlssfg.rs:201-203`): a transient "1" from Streamline never lowers a 4x it reported before. The only ceiling is Streamline's explicit step-down (`stepped_down_max`, `crates/larp-gpu/src/dlssfg.rs:207-213`).
- The count actually used is `asked.min(most)` (`wanted`, `crates/larp-gpu/src/dlssfg.rs:359-368`).

### 3. Capturing inputs at the upscaler dispatch (every frame)
The game calls its upscaler (FSR in the original), which the layer answers with DLSS/FSR/XeSS ([[larp-gpu - dlss]]). That call names the frame's depth and motion vector textures. Those textures may be overwritten before the frame is presented, so `dispatched` (`crates/larp-gpu/src/dlssfg.rs:706-791`) copies them right there on the game's own command list:
1. Skip unless someone wants inputs: FG running, XeSS FG, Frame Warp, or Neural Rendering (`wants_inputs`, `crates/larp-gpu/src/dlssfg.rs:683-685`).
2. Find our host copies of the two textures; else record a "miss" (`missed_upscale`, `crates/larp-gpu/src/dlssfg.rs:711-714`).
3. Get a pair of copy textures from a pool of up to `COPY_SLOTS = 12` pairs (`crates/larp-gpu/src/dlssfg.rs:544`). A slot is free when nothing else holds a reference (`Arc::strong_count == 1`) (`copy_slot`, `crates/larp-gpu/src/dlssfg.rs:554-565`). If all 12 are busy the frame is skipped for generation (`input_copies`, `crates/larp-gpu/src/dlssfg.rs:647-681`).
4. Put each subresource of the game's textures into a copy-readable layout (`guide_transitions`, `crates/larp-gpu/src/dlssfg.rs:689-701`), `CopyResource` both into ours, restore layouts (`crates/larp-gpu/src/dlssfg.rs:741-759`). The list holds the copy until it has run (`list.hold`, `crates/larp-gpu/src/dlssfg.rs:760`).
5. Read the camera through the hook set by `apps/larp` (`set_camera_source`, `crates/larp-gpu/src/dlssfg.rs:416-418`; read at `crates/larp-gpu/src/dlssfg.rs:778`) and snapshot Frame Warp's consumed mouse/stick input (`crates/larp-gpu/src/dlssfg.rs:779`).
6. Park the result under the game's command list identity (`pending_input`, `crates/larp-gpu/src/dlssfg.rs:804-818`). A reset (camera cut) or a failed copy is carried forward so continuity breaks exactly once (`carry_reset`, `crates/larp-gpu/src/dlssfg.rs:586-594`).

Why parked by list: the game records frame N+1 while frame N still waits to be presented, and submits from another thread. When the game submits lists, `submitted` (`crates/larp-gpu/src/dlssfg.rs:849-861`) moves the matching entry into `SUBMITTED`, which the next present takes (`take_submitted`, `crates/larp-gpu/src/dlssfg.rs:576-582`). A list that is recorded but thrown away is removed by `discard_recording` (`crates/larp-gpu/src/dlssfg.rs:826-836`).

### 4. The camera check (`View::of`)
Generators need the real camera, so the layer trusts the game's viewport record only if it is clean (`crates/larp-gpu/src/dlssfg.rs:1037-1089`):
- all numbers finite; the three axes unit length and at right angles within 0.02 (`crates/larp-gpu/src/dlssfg.rs:1046-1049`);
- near > 0, far > near, field of view between 0.01 and 3.1 radians, aspect 0.1 to 10 (`crates/larp-gpu/src/dlssfg.rs:1056`);
- near, far and fov must match the upscaler dispatch within 0.1% (`crates/larp-gpu/src/dlssfg.rs:1060-1064`).
If not, the frame is shown without generation (counted as `NO_CAMERA`) and a warning is logged once (`crates/larp-gpu/src/dlssfg.rs:1651-1664`, `crates/larp-gpu/src/dlssfg.rs:1996-1998`). The projection matrix is rebuilt from fov/aspect/near/far, with reversed depth handled (`crates/larp-gpu/src/dlssfg.rs:1080-1087`).

### 5. DLSS path: how DLSS-G frames are generated, paced and presented
This is the path the owner used (DLSS-G + MFG Unlocker on an RTX 20 card).

**Who does what.** The layer does *not* pace DLSS-G frames. The swap chain is Streamline's proxy ([[larp-gpu - streamline and reflex (DLSS-G plumbing and latency)]]). Each present the layer gives Streamline the camera and inputs, then `host.rs` makes its normal `Present` (`dlssfg::present` returns `false` for DLSS at `crates/larp-gpu/src/dlssfg.rs:1598` and `streamline_frame` always ends `false`, `crates/larp-gpu/src/dlssfg.rs:2355`). Streamline turns that one Present into "generated frames, then the real one", each shown at a time Streamline chooses.

Per present, `streamline_frame` (`crates/larp-gpu/src/dlssfg.rs:1941-2356`):
1. If the count changed: off → `streamline_off` (`crates/larp-gpu/src/dlssfg.rs:1878-1890`); on → log "DLSS frame generation: on ..." (`crates/larp-gpu/src/dlssfg.rs:1953-1972`).
2. Take the submitted inputs and the **Reflex frame number** for this present (`reflex::presenting_frame`, `crates/larp-gpu/src/dlssfg.rs:1974-1975`).
3. DLSS-G is paused (set off for this present) when: the frame is read back at once (`plain`), there are no inputs (menus, loading screens), the camera check fails, or **there is no Reflex frame number** (`crates/larp-gpu/src/dlssfg.rs:1992-2007`). Pausing logs "DLSS frame generation: paused for frame" with a reason (`crates/larp-gpu/src/dlssfg.rs:1982-1991`).
4. Window focus: if the game window lost focus and regained it, history is cleared and DLSS-G is re-armed (off this present, on the next) (`crates/larp-gpu/src/dlssfg.rs:2010-2023`, `crates/larp-gpu/src/dlssfg.rs:2210-2227`).
5. Build Streamline's camera constants (`crates/larp-gpu/src/dlssfg.rs:2024-2049`): view-to-clip and inverse, previous-to-current clip transforms (`set_history`, `crates/larp-gpu/src/dlssfg.rs:1098-1105`: on a reset both use the current camera so no false motion), jitter, motion-vector scale normalised so a screen width is 1 (`crates/larp-gpu/src/dlssfg.rs:2034-2037`), camera axes and position, near/far/fov/aspect, `depth_inverted`, `camera_motion_included = 1`, `motion_vectors_jittered` from the game.
6. Copy the game's picture (before the interface planes are drawn over it) into our "HUD-less" texture (`crates/larp-gpu/src/dlssfg.rs:2061-2065`, copy at `crates/larp-gpu/src/dlssfg.rs:2134-2143`). With it, DLSS-G can leave the HUD and the layer's panel out of what it moves, so the HUD should not smear.
7. Optionally warp it with Frame Warp first (see [[larp-gpu - framewarp (Reflex 2 Frame Warp)]]; `crates/larp-gpu/src/dlssfg.rs:2097-2146`).
8. Tag depth, motion vectors, HUD-less colour and optional distortion field for this frame number on a list of ours that runs before the present (`crates/larp-gpu/src/dlssfg.rs:2150-2174`). A tag failure pauses DLSS-G for this present (`crates/larp-gpu/src/dlssfg.rs:2193-2196`).
9. Turn DLSS-G on with the count (`streamline::dlssg(true, count)`, `crates/larp-gpu/src/dlssfg.rs:2228-2231`). If Streamline steps the count down, the active count is updated (`crates/larp-gpu/src/dlssfg.rs:2234-2237`).
10. Read `slDLSSGGetState` (`crates/larp-gpu/src/dlssfg.rs:2247`): status bits, frames actually presented since the last ask, and the max. The F9 panel counts `presented - 1` extra frames (`crates/larp-gpu/src/dlssfg.rs:2256-2265`). A status change is logged as a warning with the bit meanings (1 resolution too low, 2 Reflex not seen, 4 HDR format, 8 constants invalid, 16 GetCurrentBackBufferIndex not called) (`crates/larp-gpu/src/dlssfg.rs:2270-2276`). Every 10 s: "DLSS frame generation: running" (`crates/larp-gpu/src/dlssfg.rs:2277-2288`).

**Stuck-FG watchdog** (`crates/larp-gpu/src/dlssfg.rs:2295-2354`): if DLSS-G is on with 2+ asked but Streamline says it showed only 1 frame per present for `SL_STUCK_AFTER = 90` presents in a row while focused, it re-arms DLSS-G (off then on next present), up to `SL_STUCK_TRIES = 3` times, then waits `SL_RETRY_COOLDOWN = 15 s` and starts over. A failed `slDLSSGGetState` counts as "1 per present" (`crates/larp-gpu/src/dlssfg.rs:2290-2294`). At 15 to 20 real fps, 90 presents is 4.5 to 6 seconds.

**Where the timing comes from with DLSS-G.** There is no pacing code of the layer's on this path. Streamline/the driver decide when each generated frame appears, using Reflex markers (the frame number) and its own queue. The present call itself uses `host::present_params()` (`crates/larp-gpu/src/host.rs:15594-15612`): by default `Present(0, ALLOW_TEARING)` (no vsync, tearing allowed); with `LARP_VSYNC=1` it is `Present(1, 0)`, unless Streamline reported that DLSS-G vsync is unsupported, then `Present(0, 0)`.

### 6. Why DLSS-G smeared at 15 to 20 real fps (owner's case)
Plain explanation, tied to the code:
- **The gap is huge.** At 15 to 20 fps each real frame is 50 to 66 ms apart. DLSS-G guesses the in-between picture from the two real frames' motion vectors and an optical-flow estimate. Everything that moved (the camera turning, cars, people) moved 3 to 4 times further than at 60 fps, and large areas are newly revealed (disocclusion) where there is no real image to use. The guess there is a smear. Nothing in this file adapts to the base frame rate: the count is `asked.min(most)` whatever the fps (`crates/larp-gpu/src/dlssfg.rs:365`). There is no low-fps floor that pauses FG.
- **The MFG Unlocker always allows 4x.** `available_dlss` returns 3 when the Unlocker DLL is loaded (`crates/larp-gpu/src/dlssfg.rs:469-472`), so on an RTX 20 card the menu happily runs 3 generated frames across a 66 ms gap. Each generated frame is a guess; 3 guesses per real frame means 75% of what you see is guessed.
- **RTX 20 cards were never meant to run DLSS-G.** Streamline's own check (`slIsFeatureSupported`) would normally refuse them; the Unlocker is a third-party DLL loaded before Streamline (`crates/larp-gpu/src/streamline.rs:388-416`). How it makes the card generate is outside this code **(unsure)**; quality may be lower than on RTX 40/50.
- **Latency.** DLSS-G must hold the newest real frame back until the generated frames before it are shown, adding roughly one real frame of delay (50 to 66 ms at this fps) on top of the game's. Reflex (forced on with DLSS-G, `crates/larp-gpu/src/reflex.rs:207-211`) only trims the queue before the frame.
- **Video memory at 96%.** DLSS-G needs its own buffers. The layer deliberately keeps DLSS-G running even when Streamline warns "out of video memory" (`crates/larp-gpu/src/streamline.rs:63-73`), and keeps DLSS-G's resources while it is switched off (`RETAIN_RESOURCES_WHEN_OFF`, `crates/larp-gpu/src/streamline.rs:86`, `crates/larp-gpu/src/streamline.rs:1107`). On an 8 GB card that can push other data out of video memory (more stutter and pop-in).
- **Uneven real frames make uneven guesses.** If one real frame takes 40 ms and the next 70 ms, DLSS-G still splits each gap evenly. There is no frame cap in this path (Reflex's `frame_limit_us` is 0, `crates/larp-gpu/src/streamline.rs:956`).
- **Possible periodic resets.** If Streamline keeps reporting 1 frame per present (for example because the Unlocker's extra frames are not counted **(unsure)**), the watchdog re-arms every ~90 presents, and the re-arm path clears history (`*earlier = None`, `crates/larp-gpu/src/dlssfg.rs:2338`), which shows as a brief hitch or a blend reset every few seconds.

Practical advice for the owner's PC: frame generation will look poor below roughly 40 real fps no matter which generator runs (general knowledge, not code-specific). Lowering the real cost (resolution, Ray Reconstruction off, texture detail down) helps far more. If FG is used at all, 2x only, with `LARP_MFG_STREAMLINE_MOST=1` to hold DLSS-G to what Streamline says (`crates/larp-gpu/src/streamline.rs:426-429`).

### 7. FSR path: the layer generates and paces itself
`present` (`crates/larp-gpu/src/dlssfg.rs:1572-1829`), FSR branch:
1. Streamline's DLSS-G goes off first if it was on (`crates/larp-gpu/src/dlssfg.rs:1601-1605`).
2. `switch` turns FSR on: makes a `Presenting` (fence, lists), starts the `larp-frame-pacer` thread once (`crates/larp-gpu/src/dlssfg.rs:1535-1556`).
3. **Catch up**: anything still waiting from the last frame is resolved first. Generated pictures not yet shown are dropped (`DROPPED`), the real picture is shown now (`LATE`) (`catch_up`, `crates/larp-gpu/src/dlssfg.rs:1365-1377`).
4. **Measure frame time**: `step` = time since the last real present. `interval` = average of the old interval and this step clamped to 4..100 ms (`crates/larp-gpu/src/dlssfg.rs:1631-1638`). Starts at 33.3 ms (`crates/larp-gpu/src/dlssfg.rs:1219`).
5. Copy the game's picture into our `kept` texture and the interface planes into ours (`crates/larp-gpu/src/dlssfg.rs:1712-1731`), then run FSR's three calls on the same list (`crates/larp-gpu/src/dlssfg.rs:1732-1767`, details in [[larp-gpu - fsrfg (AMD FSR frame generation)]]). The FSR context is made lazily, and remade when picture size/format, render size or flags change (`Made`, `crates/larp-gpu/src/dlssfg.rs:1138-1144`). A refused context is not retried for the same `Made` (`crates/larp-gpu/src/dlssfg.rs:1688-1690`).
6. **Schedule**: the generated frame is shown **at once**; the real frame is queued for `now + interval / (count + 1)`, which for FSR (count 1) is half the average frame time later (`crates/larp-gpu/src/dlssfg.rs:1818-1828`).
7. The pacer thread (`crates/larp-gpu/src/dlssfg.rs:2385-2409`) sleeps on a condition variable until the next due time, then `show`s it: copies (or stretches) the picture into the swap chain's back buffer, draws the interface planes and the layer's panel over it, and calls `Present` with `host::present_params()` (`crates/larp-gpu/src/dlssfg.rs:1296-1361`).
8. 8 failed generations in a row give FSR up for the run (`FAILURES_TO_GIVE_UP`, `crates/larp-gpu/src/dlssfg.rs:116`, `crates/larp-gpu/src/dlssfg.rs:1802-1805`).

So at 18 real fps with FSR, pictures appear at about 0 ms (generated) and 27 ms (real), then the next real present arrives ~55 ms later. The real frame is always shown half a frame late, which adds latency.

### 8. Off, switch and resize
- Off: the last frame's real picture is shown, state is released after our fence passes, inputs forgotten (`crates/larp-gpu/src/dlssfg.rs:1523-1534`, `drop_finished` `crates/larp-gpu/src/dlssfg.rs:1503-1507`).
- Switching generator: the old one goes off first (`crates/larp-gpu/src/dlssfg.rs:1589-1597`, `crates/larp-gpu/src/dlssfg.rs:1601-1605`).
- Before a swap chain resize: DLSS-G off for the resize (`streamline::resizing`), wait for our lists (2 s bound), drop waiting FSR pictures (`before_resize`, `crates/larp-gpu/src/dlssfg.rs:2360-2382`).

### 9. Inputs shared with other features
- `peek_for_nr` (`crates/larp-gpu/src/dlssfg.rs:909-930`): Neural Rendering reads the inputs first at the present and leaves them for FG/warp when one of those will take them.
- `take_for_xefg` (`crates/larp-gpu/src/dlssfg.rs:952-971`): XeSS FG takes them with view and projection matrices.
- `take_for_framewarp` (`crates/larp-gpu/src/dlssfg.rs:975-986`): Frame Warp without FG.
- `take_streamline_warped` (`crates/larp-gpu/src/dlssfg.rs:993-995`): when Frame Warp warped the HUD-less picture under DLSS-G, `host.rs` copies that same warped picture into the back buffer so DLSS-G's HUD-less tag and the back buffer match (`crates/larp-gpu/src/host.rs:16465`).

## File by file
**`crates/larp-gpu/src/dlssfg.rs`** (2698 lines): the whole frame generation front end. Lines 1-74 module docs; 97-120 constants; 122-145 `Generator`; 147-397 asking, offering, status text; 399-418 camera hook; 420-490 `prepare` and availability; 492-1000 input capture, per-list bookkeeping and sharing with NR/XeSS FG/Frame Warp; 1000-1113 matrix helpers and `View`; 1115-1429 `Presenting` (our lists, fence, pictures, showing and presenting); 1431-1564 FSR context making, give-up and `switch`; 1566-1829 `present` (FSR path); 1831-2356 Streamline/DLSS-G path with the watchdog; 2358-2409 resize and the pacer thread; 2411-2452 diagnostics report; 2454-2698 tests. Tests cover: subresource barrier bracketing for input copies, camera history reset behaviour, NR leaving inputs for later users, warped picture and distortion field pairing, DLSS error text fitting the F10 panel (74 columns), abandoned recordings not replaying old inputs, reset carry-over after a missed copy, miss handling per list, DLSS status text ("recent average"), discarding the reset present's count, and the copy pool using only idle slots.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `Generator` | `crates/larp-gpu/src/dlssfg.rs:124` | DLSS or FSR |
| `ask`, `ask_generator` | `crates/larp-gpu/src/dlssfg.rs:256`, `:264` | Settings entry points |
| `offered`, `status` | `crates/larp-gpu/src/dlssfg.rs:241`, `:296` | What can run, menu text |
| `prepare` | `crates/larp-gpu/src/dlssfg.rs:424` | One-time availability probe and log lines |
| `available_dlss` | `crates/larp-gpu/src/dlssfg.rs:462` | MFG Unlocker forces 4x offer |
| `dispatched` | `crates/larp-gpu/src/dlssfg.rs:706` | Copies depth + motion vectors, reads camera, per frame |
| `submitted` | `crates/larp-gpu/src/dlssfg.rs:849` | Moves inputs from list to "submitted" |
| `View::of` | `crates/larp-gpu/src/dlssfg.rs:1037` | Validates and converts the game camera |
| `Presenting` | `crates/larp-gpu/src/dlssfg.rs:1161` | Our presenting side (FSR) or tagging side (DLSS) |
| `Presenting::show` | `crates/larp-gpu/src/dlssfg.rs:1296` | Puts a picture into the back buffer and presents |
| `switch` | `crates/larp-gpu/src/dlssfg.rs:1512` | Applies on/off/count changes at a present |
| `present` | `crates/larp-gpu/src/dlssfg.rs:1572` | Per-present entry from `host.rs` |
| `streamline_frame` | `crates/larp-gpu/src/dlssfg.rs:1941` | DLSS-G per-present work + watchdog |
| `pacer` | `crates/larp-gpu/src/dlssfg.rs:2385` | FSR pacing thread |
| `before_resize` | `crates/larp-gpu/src/dlssfg.rs:2360` | Clears state before swap chain resize |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `frame_generation` / `LARP_FRAME_GENERATION` | off | 0 to 3 generated frames per real frame | `crates/larp-hle/src/settings.rs:334` -> `crates/larp-gpu/src/dlssfg.rs:256` |
| `frame_generator` / `LARP_FRAME_GENERATOR` | default (DLSS, else FSR) | 1 DLSS, 2 FSR, 3 XeSS | `crates/larp-gpu/src/dlssfg.rs:264` |
| `LARP_VSYNC` | off | `Present(1,0)` for FSR shows and DLSS-G (if supported) | `crates/larp-gpu/src/host.rs:15581` used at `crates/larp-gpu/src/dlssfg.rs:1357` |
| `LARP_MFG_UNLOCKER` | unset | When its DLL loaded, DLSS offers 4x | `crates/larp-gpu/src/dlssfg.rs:470` |
| `LARP_MFG_STREAMLINE_MOST=1` | unset | Hold DLSS to Streamline's own max even with the Unlocker | `crates/larp-gpu/src/streamline.rs:428` |
| `MOST_GENERATED` | 3 | Max generated per real frame | `crates/larp-gpu/src/dlssfg.rs:98` |
| `FSR_MOST` | 1 | FSR max | `crates/larp-gpu/src/dlssfg.rs:120` |
| `FAILURES_TO_GIVE_UP` | 8 | FSR failures in a row before giving up for the run | `crates/larp-gpu/src/dlssfg.rs:116` |
| `COPY_SLOTS` | 12 | Depth+MV copy pairs | `crates/larp-gpu/src/dlssfg.rs:544` |
| FSR interval start / clamp | 33.3 ms / 4..100 ms | Pacing average | `crates/larp-gpu/src/dlssfg.rs:1219`, `:1636` |
| `SL_STUCK_AFTER` / `SL_STUCK_TRIES` / `SL_RETRY_COOLDOWN` | 90 / 3 / 15 s | Stuck DLSS-G watchdog | `crates/larp-gpu/src/dlssfg.rs:2298-2300` |
| `POST_REARM_GRACE` | 5 presents | F9 shows the asked rate briefly after a re-arm | `crates/larp-gpu/src/dlssfg.rs:2199` |
| `Presenting::wait` bound | 2 s, 200 us polls | Wait for our lists | `crates/larp-gpu/src/dlssfg.rs:1381-1387` |

## Log messages
- `frame generation by DLSS available: at most N generated ...` / `... not there: why` (`crates/larp-gpu/src/dlssfg.rs:434-444`): startup probe.
- `frame generation off at the start ...` / `by DLSS at the start, N generated ...` (`crates/larp-gpu/src/dlssfg.rs:448-455`).
- `DLSS frame generation: on, N generated to each frame of the title (Nx); Streamline presents and paces` (`crates/larp-gpu/src/dlssfg.rs:1963-1968`).
- `DLSS frame generation: paused for frame` with `reason` = plain / no_inputs / no_camera / no_reflex / set_constants / presenting_new / tag_failed / dlssg_on_failed (`crates/larp-gpu/src/dlssfg.rs:1987`). Said only on the on-to-off edge.
- `DLSS frame generation: a present without a Reflex frame ...` (`crates/larp-gpu/src/dlssfg.rs:2004`): Reflex not delivering frame numbers, so DLSS-G cannot run.
- `DLSS frame generation: DLSS-G status changed (0 fine; bits: ...)` (`crates/larp-gpu/src/dlssfg.rs:2271-2275`).
- `DLSS frame generation: running` every ~10 s with `presented_each`, `most_generated`, `hudless` (`crates/larp-gpu/src/dlssfg.rs:2281-2287`). `presented_each` 1 while asked 2+ means DLSS-G is not generating.
- `DLSS frame generation: showed one frame per present; DLSS-G re-enable scheduled` (`crates/larp-gpu/src/dlssfg.rs:2321-2327`): watchdog fired.
- `... cooldown elapsed after stuck retries ...` / `... cooldown re-arm failed ...` (`crates/larp-gpu/src/dlssfg.rs:2340-2351`).
- `DLSS frame generation: window focus regained; ...` (`crates/larp-gpu/src/dlssfg.rs:2216-2225`).
- `frame warp: distortion field unavailable, leaving DLSS-G unwarped until resize` (`crates/larp-gpu/src/dlssfg.rs:2189`).
- `frame generation: the title's viewport record is not the camera of its upscaler dispatch ...` (`crates/larp-gpu/src/dlssfg.rs:1658`).
- `frame generation: a texture of ours could not be made (said once)` (`crates/larp-gpu/src/dlssfg.rs:637`): out of video memory likely.
- `FSR frame generation: context made` / `FSR frame generation: <why>; the title's frames are presented as they are` (`crates/larp-gpu/src/dlssfg.rs:1452`, `:1465`).
- `<gen> frame generation is off for the rest of the run: ...` (`crates/larp-gpu/src/dlssfg.rs:1483`).
- Diagnostics builds: `frame generation <mode>: per second ...` (`crates/larp-gpu/src/dlssfg.rs:2424-2451`).

## Performance
- **GPU per frame (DLSS path):** two full texture copies of depth and motion vectors at render size (`crates/larp-gpu/src/dlssfg.rs:752-753`), one full copy of the 1080p picture into the HUD-less texture (`crates/larp-gpu/src/dlssfg.rs:2141`), plus Streamline's own copies of tagged resources (`ONLY_VALID_NOW`) and DLSS-G itself. On a GPU-limited RTX 2070 every extra pass lowers the real fps, which makes interpolation worse.
- **GPU per frame (FSR path):** picture copy, plane copies, FSR prepare+generate on the graphics queue (no async compute, `crates/larp-gpu/src/fsrfg.rs:389`), and one extra back buffer copy + present per shown picture.
- **Video memory:** up to 12 depth+MV copy pairs (`crates/larp-gpu/src/dlssfg.rs:544`), the kept/HUD-less picture, FSR's generated pictures and context, Streamline's DLSS-G buffers (kept while off). All of ours is accounted as `hostmem::Pool::FrameGen` (`crates/larp-gpu/src/dlssfg.rs:628`).
- **CPU / locks:** `PENDING` and `SUBMITTED` mutexes per frame; `PRESENTING` is shared by the present thread and the pacer; the pacer holds it while it calls `Present` (`crates/larp-gpu/src/dlssfg.rs:2398-2403`). One extra thread (`larp-frame-pacer`) only when FSR runs.
- Each DLSS present also calls `GetForegroundWindow` and Streamline's `slDLSSGGetState` (cheap).

## Risks, bugs and oddities
1. **No base-fps floor for frame generation.** FG runs at any real fps, including 15 fps (`crates/larp-gpu/src/dlssfg.rs:359-368`). This is the main reason for the smear the owner saw. Confidence high (design gap).
2. **MFG Unlocker forces a 4x offer** without considering the frame rate or card (`crates/larp-gpu/src/dlssfg.rs:469-472`). Confidence high.
3. **Pacer holds `PRESENTING` across `Present`.** With vsync on (`LARP_VSYNC=1`) a blocking `Present` in the pacer can stall the game's present thread waiting for the lock (`crates/larp-gpu/src/dlssfg.rs:2388-2405`, `crates/larp-gpu/src/dlssfg.rs:1606`). Confidence medium.
4. **FSR pacing uses CPU present timestamps, not GPU completion or display timing.** On a GPU-limited PC the CPU present time can be far from when the frame is ready, so the half-step can land unevenly (`crates/larp-gpu/src/dlssfg.rs:1631-1638`, `:1821-1825`). Confidence medium.
5. **Watchdog can cause periodic resets** if Streamline does not count the Unlocker's frames (`crates/larp-gpu/src/dlssfg.rs:2309-2353`). Confidence low (depends on the Unlocker).
6. **Stale comment:** "If all six are held" while `COPY_SLOTS` is 12 (`crates/larp-gpu/src/dlssfg.rs:646` vs `:544`). Confidence high, harmless.
7. **Stretched paths look unreachable:** `host.rs` passes `size` for both `size` and `window` (`crates/larp-gpu/src/host.rs:16412`), so `sl_stretched` (`crates/larp-gpu/src/dlssfg.rs:1895`), the `!whole` draw in `show` and the `Stretched` warp state never happen. Confidence medium (only one caller found).
8. **`frame_ms` uses the raw last step** while the interval is clamped and averaged (`crates/larp-gpu/src/dlssfg.rs:1701` vs `:1636`). One long hitch gives FSR an odd frame time. Confidence low impact.
9. `XEFG` vs FSR: asking XeSS mid-run makes `wanted` return `(Fsr, 0)` so the layer's FG goes off, but XeSS only starts at the next launch (`crates/larp-gpu/src/dlssfg.rs:360-362`). The menu says so (`crates/larp-gpu/src/dlssfg.rs:313-315`). Confidence high, by design.

## How it could be improved
1. **Base-fps guard** **[visual] [low-end]**: pause FG (or force 2x) when the real frame time stays above e.g. 25 ms for a second, resume below 20 ms (hysteresis). The real frame time is already measured (`p.step`, `crates/larp-gpu/src/dlssfg.rs:1633`; for DLSS the same could be timed in `streamline_frame`). Impact high, effort small.
2. **Cap Unlocker multiplier by fps** **[visual]**: when the Unlocker is loaded, offer 4x only above ~50 real fps, 3x above ~40, else 2x. Impact medium, effort small.
3. **Cap the real frame rate under FG** **[stutter]**: give Reflex/Streamline a `frame_limit_us` (now 0, `crates/larp-gpu/src/streamline.rs:956`) at a rate the PC can hold (e.g. 30 fps on the owner's PC) so DLSS-G interpolates even gaps. Impact medium, effort small.
4. **Do not hold `PRESENTING` across `Present`** in the pacer: pop the item, clone what is needed, release the lock, then present **[stutter]**. Impact medium, effort medium.
5. **Pace FSR frames on GPU completion** (wait on our fence or use `IDXGISwapChain2::GetFrameLatencyWaitableObject` / frame statistics) **[stutter]**. Impact medium, effort medium.
6. **Watchdog by time and by Unlocker** **[stutter]**: count seconds instead of presents, and skip the re-arm (or never reset history) when the Unlocker is loaded and counts look unreliable. Impact medium, effort small.
7. **Skip the HUD-less copy when there are no interface planes** **[low-end]**: tag the game's picture directly when it is already the back buffer content. Impact low, effort medium.
8. **Fix the stale "six" comment and remove or test the stretched path** **[maintainability]**. Impact low, effort small.

## Related
- [[larp-gpu - streamline and reflex (DLSS-G plumbing and latency)]]
- [[larp-gpu - fsrfg (AMD FSR frame generation)]]
- [[larp-gpu - xess and xefg (Intel XeSS upscaling and frame generation)]]
- [[larp-gpu - framewarp (Reflex 2 Frame Warp)]]
- [[larp-gpu - host (submission and presents)]]
- [[larp-gpu - dlss]]
- [[larp-hle - settings]]
