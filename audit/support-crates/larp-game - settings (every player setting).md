---
crate: larp-game
files:
  - crates/larp-game/src/settings.rs (1243 lines)
lines: 1243
tags: [audit, audit/larp-game, topic/settings, topic/f10-menu]
aliases: [settings.ini keys, F10 menu options, player settings, graphics settings table, LARP_RESOLUTION, LARP_UPSCALER, LARP_UPSCALER_SCALE, LARP_RR, LARP_FRAME_GENERATION, LARP_TEXTURE_DETAIL, LARP_DRAW_SCALE, LARP_CROWD_DENSITY, LARP_TRAFFIC_DENSITY, LARP_REFLEX, LARP_SHARPENING, untested settings]
---
# Every player setting (the settings table)

**In one paragraph:** `settings.rs` is the single list of every option the player can change: in `settings.ini`, in the F10 menu drawn over the game, or (for Resolution only) from the launcher. For each option it records the file key, the label shown in F10, a one-line help text, the values offered, **when** a change takes effect (instantly, after a brief "frame reset", or only after a restart), and an environment variable that can force it. About a third of the options are VODKA/Overproof's own (upscaler, frame generation, Reflex, texture detail...), the rest are raw fields of the game's own 0x6F8-byte settings block that VODKA writes for you. 81 of those fields sit on an "Untested" page: the game reads them, but nobody has measured what they do on PC. This file only *describes* settings; the code that applies them lives in `larp_hle::settings` (see [[larp-hle - settings]]).

## At a glance
| | |
|---|---|
| Job | Static table (`SETTINGS`) of every option: key, label, help, target, choices, when it applies, env var |
| Runs on | Nothing runs here; it is constant data read by the settings file loader, the F10 menu and the launcher |
| Hot path? | No. Pure constants, plus three tiny helper functions |
| Depends on | nothing (pure Rust) |
| Used by | [[larp-hle - settings]] (file, F10 menu, FOV page), `apps/larp` (resolution, ultrawide start), [[larp-ultrawide - overview, options and window]] (same UI-plane maths) |

## How it works

### The game's settings block
The game keeps its graphics settings in one 0x6F8-byte block (`BLOCK_SIZE`, `crates/larp-game/src/settings.rs:13`). The game's `frame_settings_mgr_apply` copies a block over the current one and applies it. Inside it: a profile part at +0x10, the system part at +0x450, graphics at +0x460, advanced graphics at +0x4E0, video at +0x628 (`settings.rs:6-10`). Every "title field" option below is an offset into this block (`Target::Field { at, kind }`, `settings.rs:29`), stored as a 1-byte bool, u32, i32 or f32 (`Kind`, `settings.rs:17-23`).

### What an option can target
`Target` (`settings.rs:27-100`) says what an option sets:
- `Field` / `OutputSize` / `DrawScale`: written into the game's block (`in_block()` returns true, `settings.rs:136-138`).
- Everything else is one of the layer's own switches (upscaler, Reflex, frame generation, HDR, overlay size...), `in_block()` false (`settings.rs:139-162`).
- `ScreenEffect(...)` covers five look-changing effects (depth of field, vignette, aim vignette, dark edges, heat haze; `settings.rs:169-182`).

`layer_default()` (`settings.rs:106-131`) gives the text default of each layer option. Title fields and Resolution have no fixed default: they start from whatever the game's own `settings.xml` says. `UpscalerScale` (Upscaler mode) is also `None` because its default depends on the Series S/X profile.

### When a change takes effect
`When` (`settings.rs:250-271`):
- **Live** (`When::Now`): applied while playing, through the game's own settings manager (set, then commit at its next update).
- **Live, frame reset** (`When::Reset`): the game lists the field as "needs restart" in `frame_settings_needs_restart_cmp`, but VODKA lets it apply mid-game: the render thread commits the block, gives back the alias pool, re-runs 48 callbacks that rebuild render targets, pools and passes, and rebuilds the pool (`settings.rs:258-266`). Expect a hitch of a frame or several when you change these (**unsure** how long on your PC).
- **Restart** (`When::Start(reason)`): only at the next launch, with the reason stored as text.

### Pages
`Page::Picture` = measured or read in the game's code, plus all layer options. `Page::Untested` = fields the game reads whose effect on PC is not known (`settings.rs:274-281`). Every untested entry is built by the `untested()` helper (`settings.rs:409-419`), which never sets an env var.

### Resolution helpers
- `size(w,h)` packs a resolution into one number `w*65536+h`, `size_of` unpacks it (`settings.rs:187-195`).
- `TITLE_SIZES` is the game's own mode list: 3840x2160, 2560x1440, 1920x1080, 1664x936, 1280x720 (`settings.rs:200-206`). Any other size (16:10, 3440x1440) needs the ultrawide crate's patches ([[larp-ultrawide - patches (in-memory game patches)]]).
- `ui_plane(w,h)` (`settings.rs:219-235`) returns the size the game's UI plane (its second set of back buffers) reaches: 3840x2160 for listed sizes; otherwise the same "lay out at 4K proportions" factor the ultrawide crate uses (`max(2160/h, 3840/w, 1)`, capped so no side passes 16384), with a 1.01 nudge for non-16:9 sizes at native scale. This must match `larp-ultrawide`'s `hud_k` exactly, and the test checks a few pairs (`settings.rs:1057-1061`, `1075`).
- `output_choice(text)` turns `LARP_RESOLUTION`-style text like `2560x1600` into a size if it is one of the offered choices (`settings.rs:239-247`).

### Other helpers
- `is_default_value` treats "default" (and "auto" for Upscaler mode) as "use the default" (`settings.rs:312-315`).
- `ini_only()` always returns `false` (`settings.rs:319-321`): dead code left from when Frame Warp was hidden.
- `at_launch()` is true only for Resolution (`settings.rs:327-329`), which the launcher passes through `LARP_RESOLUTION` instead of `settings.ini`. A compile-time check forces such options to have an env var (`settings.rs:333-339`).

## The full settings table

Legend. **Applies**: *Live* = takes effect while playing; *Live (reset)* = applies while playing via a frame reset (short hitch); *Restart* = next launch. **Default**: *title* = whatever the game's own settings.xml holds (no fixed default in this code; the game's known default is given when the code says it). **Env var** wins over the file. **Untested**: "yes" = the original project put it on the Untested page. QUALITY = low / medium / high / ultra (stored 0-3). SWITCH = off / on.

| # | Key | Label (F10) | Choices | Default | Applies | Env var | Untested | Line |
|---|---|---|---|---|---|---|---|---|
| 1 | resolution | Resolution | 3840x2400, 3840x2160, 3440x1440, 2560x1600, 2560x1440, 1920x1200, 1920x1080, 1680x1050, 1664x936, 1280x800, 1280x720 | title | Restart (launcher only, not in ini/F10) | LARP_RESOLUTION | no | 431 |
| 2 | display_mode | Window mode | borderless, windowed | borderless | Live (Alt+Enter toggles) | LARP_DISPLAY_MODE | no | 463 |
| 3 | hdr | HDR10 | off, on | off | Restart | LARP_HDR | no | 473 |
| 4 | hdr_peak_brightness | HDR peak brightness | 400-2000 step 100, 2500, 3000, 4000 nits | title (game default 1000) | Live | none | no | 489 |
| 5 | hdr_black_level | HDR black level | 0-100 step 5 | title (game default 50) | Live | none | no | 504 |
| 6 | hdr_brightness | HDR brightness | 0-100 step 5 | title (game default 50) | Live | none | no | 517 |
| 7 | hdr_paper_white | HDR HUD brightness | 80, 100, 120, 150, 180, 203, 250, 300, 400, 500 nits | 150 | Live | LARP_HDR_PAPER_WHITE | no | 530 |
| 8 | frame_rate | Frame-rate cap | 20, 30, 40, 60 | title | Live | LARP_FRAME_RATE | no | 540 |
| 9 | upscaler | Upscaler | off (game TAAU), dlss, fsr, xess | DLSS where the card has it, else FSR | Live (reset) | LARP_UPSCALER | no | 553 |
| 10 | upscaler_mode | Upscaler mode | native 1.0, ultra quality 0.77, quality 0.667, balanced 0.58, performance 0.5, ultra performance 0.333 | profile: Series S = Quality, Series X = Performance ("Auto") | Live (reset) | LARP_UPSCALER_SCALE | no | 563 |
| 11 | upscaler_sharpening | Upscaler sharpening | off, 0.1 ... 1 (step 0.1) | 0.2 | Live | LARP_SHARPENING | no | 580 |
| 12 | upscaler_sharpener | DLSS sharpener | rcas, cas | rcas | Live | LARP_SHARPENER | no | 602 |
| 13 | ray_reconstruction | Ray Reconstruction | off, on | off | Live (help text says the game's filters are set at startup) | LARP_RR | no | 612 |
| 14 | neural_rendering | Neural Rendering (DLSS 5) | off, on | off | Live | none | no | 622 |
| 15 | neural_rendering_scale | Neural Rendering resolution | 100%, 75%, 50%, 25% | 100% | Live | none | no | 632 |
| 16 | frame_generation | Frame generation | off, 2x, 3x, 4x | off | Live | LARP_FRAME_GENERATION | no | 642 |
| 17 | frame_generator | Frame generator | dlss, fsr, xess | DLSS where the card has it, else FSR | Live (help text says XeSS needs restart) | LARP_FRAME_GENERATOR | no | 652 |
| 18 | reflex | NVIDIA Reflex | off, on, boost | on | Live | LARP_REFLEX | no | 662 |
| 19 | frame_warp | Reflex 2 Frame Warp | off, on | off | Live | none | no | 672 |
| 20 | frame_warp_reach | Frame Warp reach | 1.0, 1.5, 1.9, 2.5, 3.0, 4.0 degrees | 1.9 | Live | LARP_FRAME_WARP_MAX_DEG | no | 682 |
| 21 | texture_detail | Texture detail | full, 1 level down, 2 levels down | full | Live | LARP_TEXTURE_DETAIL | no | 692 |
| 22 | depth_of_field | Depth of field | off, on | on | Restart | LARP_DEPTH_OF_FIELD | no (help says Experimental) | 702 |
| 23 | first_person | First-person view | off, on (F7 toggles) | off | Live | LARP_FIRST_PERSON | no | 712 |
| 24 | first_person_fov | First-person FOV | 70-120 step 1 (degrees at 16:9) | game (camera untouched) | Live | none | no | 722 |
| 25 | vignette | Vignette | off, on | on | Restart | LARP_VIGNETTE | no (Experimental) | 738 |
| 26 | aim_vignette | Aim and speed vignette | off, on | on | Restart | LARP_AIM_VIGNETTE | no (Experimental) | 748 |
| 27 | dark_edges | Dark screen edges | off, on | on | Restart | LARP_DARK_EDGES | no (Experimental, partial) | 758 |
| 28 | heat_haze | Heat haze | off, on | on | Restart | LARP_HEAT_HAZE | no (Experimental) | 768 |
| 29 | draw_scale | Draw distance scale | 20%-100% step 10, 125%, 150% | 100% | Live | LARP_DRAW_SCALE | no | 778 |
| 30 | crowd_density | Crowd density | 0, 10, 25, 40, 50, 65, 75, 85, 100, 125, 150 % | 100% | Live | LARP_CROWD_DENSITY | no | 788 |
| 31 | traffic_density | Traffic density | same as crowd | 100% | Live | LARP_TRAFFIC_DENSITY | no | 798 |
| 32 | scaling_mode | Render scale (title's) | 1/1, 1/2, 2/3, 3/4, 4/5, 5/6, 7/8, 9/10, 11/12, 14/15, 29/30 | title | Live (reset) | none | no | 808 |
| 33 | taa | Temporal anti-aliasing | 0, 1, 2 | title (game default 1) | Live (reset) | none | no | 831 |
| 34 | motion_blur | Motion blur | off, on | title | Live (reset) | none | no | 842 |
| 35 | motion_blur_limit | Motion blur limit | 4, 8, 12, 16, 24, 32 | title (game default 16) | Live | none | no | 853 |
| 36 | motion_blur_scale | Motion blur scale | 0.25, 0.5, 0.75, 1, 1.5, 2 | title (game default 1) | Live | none | no | 865 |
| 37 | gamma | Gamma | 0-30 | title (game default 15 = 2.4) | Live | none | no | 875 |
| 38 | sync_interval | Sync interval | 1, 2, 3, 4 | title | Live (reset) | none | no | 894 |
| 39 | rain_fix | Rain Fix override (F10) | off, on | follows launcher (LARP_RAIN_FIX) | Live | none (on purpose, test at 1113) | no | 905 |
| 40 | panel_scale | Performance overlay size | 75%, 100%, 125%, 150%, 200% | 100% | Live | LARP_PANEL_SCALE | no | 915 |
| 41 | perf_alerts | Perf Alerts | auto, always, off | auto | Live | none | no | 925 |
| 42 | desired_fps | Desired frame rate | 30, 40, 60 | title | Live | none | yes (no reader found) | 934 |
| 43 | directional_shadow_quality | Sun shadow quality | QUALITY | title | Live (reset) | none | yes | 935 |
| 44 | global_illumination_quality | Global illumination quality | QUALITY | title | Live (reset) | none | yes | 936 |
| 45 | graphics_quality_preset | Graphics quality preset | 0, 1, 2, 3 | title | Live | none | yes (no reader found) | 937 |
| 46 | lighting_quality | Lighting quality | QUALITY | title | Live | none | yes | 938 |
| 47 | local_shadow_quality | Local shadow quality | QUALITY | title | Live (reset) | none | yes | 939 |
| 48 | mirror_quality | Mirror quality | QUALITY | title | Live (reset) | none | yes | 940 |
| 49 | particle_quality | Particle quality | QUALITY | title | Live | none | yes | 941 |
| 50 | reflection_quality | Reflection quality | QUALITY | title | Restart ("a crash was reported after changing reflections during play") | none | yes | 942 |
| 51 | subsurface_scatter_quality | Subsurface scattering | QUALITY | title | Live (reset) | none | yes | 943 |
| 52 | tessellation | Tessellation | QUALITY | title | Live | none | yes | 944 |
| 53 | texture_quality | Texture quality | QUALITY | title | Live | none | yes (no reader found) | 945 |
| 54 | volumetrics_quality | Volumetrics quality | QUALITY | title | Live | none | yes | 946 |
| 55 | water_quality | Water quality | QUALITY | title | Live | none | yes | 947 |
| 56 | async_compute_enabled | Asynchronous compute | SWITCH | title | Live | none | yes | 948 |
| 57 | alpha_transmission | Light through thin surfaces | QUALITY | title | Live | none | yes | 949 |
| 58 | bvh_quality | Ray-tracing structure quality | QUALITY | title | Live | none | yes | 950 |
| 59 | damage_models_enabled | Damage models | SWITCH | title | Live | none | yes | 951 |
| 60 | decal_quality | Decal quality | QUALITY | title | Live | none | yes | 952 |
| 61 | decoration_resolution_shift | Decoration texture shift | 0, 1, 2, 3 | title | Live (reset) | none | yes | 953 |
| 62 | deepsurface_quality | Deep surface quality | QUALITY | title | Live (reset) | none | yes | 954 |
| 63 | directional_screen_space_shadow_quality | Sun screen-space shadows | 0, 1, 2, 3 (f32) | title | Live | none | yes | 955 |
| 64 | fur_display_quality | Fur display quality | QUALITY | title | Live | none | yes | 956 |
| 65 | grass_lod | Grass detail distance | 0.25, 0.5, 0.75, 1, 1.5, 2, 4 | title | Live | none | yes (also driven by draw_scale) | 957 |
| 66 | hair_gpu_memory_budget | Hair memory budget | QUALITY | title | Live | none | yes | 958 |
| 67 | hair_simulation_quality | Hair simulation quality | QUALITY | title | Live | none | yes | 959 |
| 68 | lod_scale | Object detail distance | 0.25, 0.5, 0.75, 1, 1.5, 2, 4 | title | Live | none | yes (also driven by draw_scale) | 960 |
| 69 | tex_lod_scale_global | Texture distance, all | 0.25 ... 4 | title | Live | none | yes | 961 |
| 70 | tex_lod_scale_mat_high | Texture distance, high mat. | 0.0625, 0.125, 0.1875, 0.25, 0.375, 0.5, 1 | title | Live | none | yes | 962 |
| 71 | tex_lod_scale_mat_med | Texture distance, medium mat. | 0.125, 0.25, 0.375, 0.5, 0.75, 1, 2 | title | Live | none | yes | 963 |
| 72 | tex_lod_scale_mat_low | Texture distance, low mat. | 0.25 ... 4 | title | Live | none | yes | 964 |
| 73 | tex_lod_scale_buildings | Texture distance, buildings | 0.25 ... 4 | title | Live | none | yes | 965 |
| 74 | tex_lod_scale_objects | Texture distance, objects | 0.25 ... 4 | title | Live | none | yes | 966 |
| 75 | tex_lod_scale_hd | Texture distance, HD models | 0.25 ... 4 | title | Live | none | yes | 967 |
| 76 | tex_lod_scale_orphan_hd | Texture distance, lone HD | 0.25 ... 4 | title | Live | none | yes | 968 |
| 77 | tex_lod_scale_lod | Texture distance, distant | 0.5, 1, 1.5, 2, 3, 4, 8 | title | Live | none | yes | 969 |
| 78 | tex_lod_scale_slod1 | Texture distance, far 1 | 1, 2, 3, 4, 6, 8, 16 | title | Live | none | yes | 970 |
| 79 | tex_lod_scale_slod2 | Texture distance, far 2 | 2, 4, 6, 8, 12, 16, 32 | title | Live | none | yes | 971 |
| 80 | tex_lod_scale_slod3 | Texture distance, far 3 | 4, 8, 12, 16, 24, 32, 64 | title | Live | none | yes | 972 |
| 81 | tex_lod_scale_slod4 | Texture distance, far 4 | 8, 16, 24, 32, 48, 64, 128 | title | Live | none | yes | 973 |
| 82 | small_cull_threshold | Small object cull size | 0, 0.5, 1, 2, 4 | title | Live | none | yes (also driven by draw_scale) | 974 |
| 83 | max_tex_upgrades_per_frame | Texture upgrades a frame | 1, 2, 5, 10, 20, 40 | title | Live | none | yes | 975 |
| 84 | texture_streaming_quality | Texture streaming quality | QUALITY | title | Live | none | yes | 976 |
| 85 | lens_flares_screen_res_div_exponent | Lens flare resolution shift | 0-4 | title | Live | none | yes | 977 |
| 86 | ped_max_texture_quality | People texture limit | QUALITY | title | Live | none | yes | 978 |
| 87 | ped_prop_max_texture_quality | People props texture limit | QUALITY | title | Live | none | yes | 979 |
| 88 | pom_quality | Parallax occlusion quality | QUALITY | title | Live | none | yes | 980 |
| 89 | rt_directional_shadows | Ray-traced sun shadows | QUALITY | title | Live | none | yes | 981 |
| 90 | rt_local_shadows | Ray-traced local shadows | QUALITY | title | Live | none | yes | 982 |
| 91 | rt_lod_light_shadows | Ray-traced distant lights | SWITCH | title | Live | none | yes | 983 |
| 92 | rt_dynamic_shadows | Ray-traced moving shadows | SWITCH | title | Live | none | yes | 984 |
| 93 | shadow_alpha_shadow_quality | See-through shadow quality | QUALITY | title | Live | none | yes | 985 |
| 94 | shadow_alpha_tinted_shadows | Tinted see-through shadows | SWITCH | title | Live | none | yes | 986 |
| 95 | shadow_grass_shadows | Grass shadows | QUALITY | title | Live | none | yes | 987 |
| 96 | shadow_long_shadows | Long shadows | SWITCH | title | Live | none | yes | 988 |
| 97 | shadow_particle_shadows | Particle shadows | SWITCH | title | Live | none | yes | 989 |
| 98 | shadow_soft_shadows | Soft shadows | QUALITY | title | Live (reset) | none | yes | 990 |
| 99 | sharpen_intensity | Sharpening strength (adv.) | 0, 0.25, 0.5, 0.75, 1, 1.25, 1.5, 2 | title | Live | none | yes (no reader found) | 991 |
| 100 | ssro_sample_count | Screen-space samples | 1, 2, 4, 8 | title | Live | none | yes | 992 |
| 101 | transfer_queues_enabled | Transfer queues | SWITCH | title | Live | none | yes | 993 |
| 102 | tree_quality | Tree quality | QUALITY | title | Live | none | yes | 994 |
| 103 | tree_tessellation_enabled | Tree tessellation | SWITCH | title | Live | none | yes | 995 |
| 104 | imposter_quality | Imposter quality | QUALITY | title | Live | none | yes | 996 |
| 105 | vehicle_lod_bias | Vehicle detail bias | -1, -0.5, 0, 0.5, 1 | title | Live | none | yes | 997 |
| 106 | vehicle_max_texture_quality | Vehicle texture limit | QUALITY | title | Live | none | yes | 998 |
| 107 | vehicle_hd_count | High-detail vehicles | 0, 1, 2, 3, 4, 6, 8 | title | Live | none | yes | 999 |
| 108 | volumetrics_lighting_quality | Volumetric lighting quality | QUALITY | title | Live (reset) | none | yes | 1000 |
| 109 | volumetrics_raymarch_resolution_unclamped | Volumetric full resolution | SWITCH | title | Live (reset) | none | yes | 1001 |
| 110 | water_lighting_quality | Water lighting quality | QUALITY | title | Live (reset) | none | yes | 1002 |
| 111 | water_reflection_res_x | Water reflection width | 256, 512, 1024, 2048 | title | Live | none | yes | 1003 |
| 112 | water_reflection_res_y | Water reflection height | 128, 256, 512, 1024 | title | Live | none | yes | 1004 |
| 113 | water_reflection_ssr | Water screen-space reflection | SWITCH | title | Live | none | yes | 1005 |
| 114 | water_simulation_quality | Water simulation quality | QUALITY | title | Live (reset) | none | yes | 1006 |
| 115 | water_surface_wave_sim_quality | Water wave simulation | QUALITY | title | Live | none | yes | 1007 |
| 116 | water_tessellation_quality | Water tessellation | QUALITY | title | Live | none | yes | 1008 |
| 117 | weapon_max_texture_quality | Weapon texture limit | QUALITY | title | Live | none | yes | 1009 |
| 118 | world_height_shadow_quality | Height-map shadow quality | 0, 1, 2, 3 (f32) | title | Live | none | yes | 1010 |
| 119 | map_msaa | Map multisampling | SWITCH | title | Live | none | yes | 1011 |
| 120 | vrs_enabled | Variable-rate shading | SWITCH | title | Live | none | yes | 1012 |
| 121 | timecycle_quality | Time-of-day quality | QUALITY | title | Live | none | yes | 1013 |
| 122 | manual_mip_bias | Texture level bias | -2, -1, -0.5, 0, 0.5, 1 | title | Live | none | yes | 1014 |

Block offsets for the title fields are in the source next to each line (for example `frame_rate` is video+0x660, `scaling_mode` advancedGraphics+0x594, `gamma` graphics+0x490).

### What the game reads and why (from the code comments)
- **resolution**: the game builds its window and back buffers at this size once, in `rdev_init`; nothing rebuilds them, so it is launch-only. Unlisted sizes are passed to [[larp-ultrawide - patches (in-memory game patches)]] (`settings.rs:435-445`).
- **frame_rate**: `frame_settings_apply_display_q` turns it into the target frame interval and the game clock's least step at every apply (`settings.rs:544-546`).
- **sync_interval**: only sets the frame rate when the cap is 0 (`settings.rs:897`).
- **HDR fields**: measured on HDR10 captures; peak 400/1000/2000 gave brightest pixel about 450/1050/1950 nits (`settings.rs:493-497`), black level 0/50/100 gave darkest pixel 0.21/0.34/1.1 nits (`508-510`), brightness 0/50/100 gave median 9/55/91 nits (`521-523`).
- **gamma**: `2.4 = 15 x 0.0533 + 1.6` (`settings.rs:878`).
- **Left out on purpose**: adapter, other resolutions, refresh rate, window, triple buffering, HDR on/off (the layer decides), the menu's defaults and the "filmic" switch (no measured effect) (`settings.rs:421-428`).

## Suggested values for the owner's RTX 2070 / 1080p PC
Not code behaviour, just advice from what the table offers (all **unsure** until measured with F9):
- `upscaler = dlss`, `upscaler_mode = quality` or `balanced` (DLSS at 1080p Quality renders 1280x720; Balanced about 1114x626).
- `ray_reconstruction = off`. With RR on, VODKA keeps the game's own reflection denoisers running by default too (see [[larp-game - overview (crate, build identity, SGD5)]]), so you pay for both; your measured 11-17 ms is a big slice of a 40-60 ms frame.
- `frame_generation = off` at 15-25 fps (you saw smearing; FG needs a decent base frame rate).
- `texture_detail = 1 level down` while VRAM sits at 96% (each level takes about 3/4 off the nearest textures' memory, `settings.rs:695`).
- `draw_scale` 80-90% and `crowd_density`/`traffic_density` 65-85% mostly help the CPU, not your GPU limit, but lower pop-in pressure on the streamer.
- Worth testing from the Untested page: `volumetrics_quality`, `water_reflection_res_x/y`, `ssro_sample_count`, `rt_*` shadows, `lens_flares_screen_res_div_exponent`, `max_tex_upgrades_per_frame` (pop-in vs stutter trade-off).

## File by file
- `crates/larp-game/src/settings.rs`: the types (`Kind`, `Target`, `ScreenEffect`, `When`, `Page`, `Choice`, `Setting`), the shared choice lists (`SWITCH`, `QUALITY`, `DRAW_SCALE`, `PANEL_SCALES`, `PERF_ALERTS`, `DENSITY_SCALE`, `HDR_PEAKS`, `HDR_LEVELS`, `HDR_PAPER_WHITES`; `settings.rs:352-403`), the `numbers!` macro that keeps INI text and slider values identical (`346-350`), the `SETTINGS` table (`429-1015`) and 11 tests (`1017-1243`). The tests check: resolution choices are descending, labelled `WxH`, and unlisted ones are 16:10 or 3440x1440 within 640-7680 x 360-4320 (`1039-1065`); ultrawide preset needs the patches (`1068-1076`); Upscaler-mode help fits two 74-column F10 lines (`1079-1095`); Neural Rendering is opt-in (`1098-1104`); rain_fix has no env var so the launcher cannot lock F10 (`1107-1117`); panel scale (`1120-1134`); perf alerts order auto/always/off and next to panel_scale (`1137-1156`); HDR fields are live and ordered after `hdr` (`1159-1185`); Frame Warp help text contents (`1188-1214`); every key and env var unique (`1217-1224`); screen effects default on, need restart and use `LARP_<KEY>` env vars (`1227-1242`).

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `SETTINGS` | `settings.rs:429` | The table of all 122 options |
| `Setting` | `settings.rs:295` | key, page, label, about, target, choices, when, env |
| `Target` | `settings.rs:27` | What an option writes (block field or layer switch) |
| `Target::layer_default` | `settings.rs:106` | Text default of layer options |
| `Target::in_block` | `settings.rs:136` | Whether it writes the game's block |
| `When` | `settings.rs:251` | Now / Reset / Start(reason) |
| `ui_plane` | `settings.rs:219` | UI plane size for the back-buffer budget |
| `output_choice` | `settings.rs:239` | Parse `LARP_RESOLUTION` text |
| `title_lists` | `settings.rs:209` | Is a size in the game's own mode list |
| `size` / `size_of` | `settings.rs:187/192` | Pack / unpack a resolution |

## Settings and environment variables
Every env var is in the table above: LARP_RESOLUTION, LARP_DISPLAY_MODE, LARP_HDR, LARP_HDR_PAPER_WHITE, LARP_FRAME_RATE, LARP_UPSCALER, LARP_UPSCALER_SCALE, LARP_SHARPENING, LARP_SHARPENER, LARP_RR, LARP_FRAME_GENERATION, LARP_FRAME_GENERATOR, LARP_REFLEX, LARP_FRAME_WARP_MAX_DEG, LARP_TEXTURE_DETAIL, LARP_DEPTH_OF_FIELD, LARP_FIRST_PERSON, LARP_VIGNETTE, LARP_AIM_VIGNETTE, LARP_DARK_EDGES, LARP_HEAT_HAZE, LARP_DRAW_SCALE, LARP_CROWD_DENSITY, LARP_TRAFFIC_DENSITY, LARP_PANEL_SCALE. LARP_RAIN_FIX is mentioned as what `rain_fix`'s default follows (`settings.rs:95`) but is read elsewhere. This file reads no env vars itself.

## Log messages
None. This file writes nothing to the log.

## Performance
Zero runtime cost: constants. `output_choice` is a linear scan of 11 strings, called at launch.

## Risks, bugs and oddities
1. **Doc comments out of date with choices** (high): `Target::Upscaler` says "0 the title's own, 1 DLSS, 2 FSR" (`settings.rs:41-43`) but the table also offers `xess` = 3 (`settings.rs:558`). `Target::FrameGenerator` says "1 DLSS, 2 FSR" (`settings.rs:61`) but offers `xess` = 3 (`657`). Harmless now, misleading for whoever adds code.
2. **frame_generator help vs When** (medium): help says XeSS "takes effect on restart" (`settings.rs:655`) while `when` is `When::Now` (`658`). The F10 menu will claim live.
3. **ray_reconstruction live but the game's filters are set at startup** (medium): help text says so (`settings.rs:615`), `when` is Now (`618`). Turning RR off live leaves whatever denoiser patches were applied at start (by default none, see overview note), so likely fine, but the label promises more than it can do.
4. **`ini_only()` is dead** (high): always false (`settings.rs:319-321`).
5. **Duplicated UI maths** (medium): `ui_plane` copies `larp-ultrawide`'s `ui_scale`/`hud_k` logic. If either changes alone, the back-buffer budget and the UI target disagree (crash risk: "a set of targets does not fit"). Only tested on 5 sizes.
6. **Untested page includes known-dangerous field**: `reflection_quality` was reported to crash when changed live; it is marked Restart, good (`settings.rs:942`).
7. **`QUALITY` omits Custom(4) and Special(5)** on purpose (`settings.rs:353-355`).

## How it could be improved
1. **Measure the Untested page on a GPU-limited card** [low-end] [visual]: impact high, effort medium. Use F9 GPU time per change for `volumetrics_quality`, `rt_local_shadows`, `rt_directional_shadows`, `ssro_sample_count`, `water_reflection_res_*`, `lens_flares_screen_res_div_exponent`; promote the ones with a measurable win to the Picture page with real labels.
2. **Add a "Low-end preset" setting** [low-end]: impact high, effort small-medium. One key that writes a bundle (DLSS Balanced, RR off, FG off, texture_detail 1 down, volumetrics/water/RT shadows lower). Today the user has to know 10 keys.
3. **Show the restart/reset kind in F10** [maintainability]: impact low, effort small. The `When` value exists; make sure F10 shows "hitch" for Reset items so users do not change them mid-chase.
4. **Fix the stale comments and the frame_generator `When`** [maintainability]: impact low, effort small.
5. **Derive `ui_plane` from one shared function** [stability]: impact medium, effort small. Expose `larp_ultrawide::ui_size` (it already exists) and use it here, or move the maths into `larp-game` and have the ultrawide crate call it.
6. **A `max_tex_upgrades_per_frame` tuning pass** [pop-in] [stutter]: impact medium, effort small. Higher values pull textures in faster when driving (less pop-in) at the cost of more upload per frame; worth an A/B on a SATA SSD.

## Related
- [[larp-hle - settings]]
- [[larp-game - overview (crate, build identity, SGD5)]]
- [[larp-game - hooks (per-build hook table)]]
- [[larp-ultrawide - patches (in-memory game patches)]]
- [[00 Start here]]
