---
crate: larp-gpu
files:
  - crates/larp-gpu/src/framewarp/field.rs (296 lines)
  - crates/larp-gpu/src/framewarp/field/tests.rs (243 lines)
  - crates/larp-gpu/src/framewarp/margin.rs (576 lines)
  - crates/larp-gpu/src/framewarp/margin/tests.rs (161 lines)
lines: 1276
tags: [audit, audit/larp-gpu, topic/frame-warp, topic/frame-generation]
aliases: [distortion field, DLSS-G distortion field, bidirectional distortion field, mirrored margin, edge pad, LARP_FRAME_WARP_EDGE_PAD, LARP_FRAME_WARP_FG_FIELD, warp edges, edge smear]
---
# Frame Warp helpers: DLSS-G distortion field and mirrored edge margin

**In one paragraph:** Two add-ons for [[larp-gpu - framewarp (Reflex 2 Frame Warp)]]. The **distortion field** (`field.rs`) is a small texture that tells DLSS-G how a warped picture was rotated, so DLSS-G's generated frames move consistently with the warp instead of pairing a warped picture with unwarped motion vectors. The **mirrored margin** (`margin.rs`) pads the picture and depth with a mirror image of their own edges (96 px by default) before warping, so when the warp turns the view, the newly exposed border shows reflected texture rather than one stretched line of pixels.

## At a glance
| | |
|---|---|
| Job | Compute the field (rotation only) for DLSS-G; mirror-pad, warp and crop for Latewarp |
| Runs on | Present thread, recorded on the layer's lists |
| Hot path? | Yes when Frame Warp is on (one compute dispatch each) |
| Depends on | `host::compile`, `host::root_signature_from_params`, NGX via `NgxLatewarpState` |
| Used by | `dlssfg::streamline_frame` (field, `crates/larp-gpu/src/dlssfg.rs:2119-2132`), `framewarp::record_warp` (margin, `crates/larp-gpu/src/framewarp.rs:2051-2056`) |

## How it works

### Distortion field (`field.rs`)
- Texture RGBA16F at **half the window size** (`field_size`, `crates/larp-gpu/src/framewarp/field.rs:109-114`), checked for typed UAV store support (`crates/larp-gpu/src/framewarp/field.rs:143-166`). Its own descriptor heap, root signature and compute pipeline compiled at creation (`crates/larp-gpu/src/framewarp/field.rs:168-201`). Made again only when the window size changes (`Field::ensure`, `crates/larp-gpu/src/framewarp/field.rs:129-140`).
- Shader (`crates/larp-gpu/src/framewarp/field.rs:22-49`): per texel, offsets in UV space for target-to-rendered (RG) and rendered-to-target (BA), following Streamline's DLSS-G guide; zero everywhere when the camera did not turn ("identity").
- Only valid for a pure rotation: same position and projection (`constants`, `crates/larp-gpu/src/framewarp/field.rs:87-107`); the projection must stay finite with positive w at all four corners and within FP16 range (`projection`, `crates/larp-gpu/src/framewarp/field.rs:62-85`). That is why the DLSS-G "RotationField" path uses orbit radius 0 (`crates/larp-gpu/src/framewarp.rs:364-366`).
- `record` returns false and records nothing on invalid input; only then is the field not tagged (`crates/larp-gpu/src/framewarp/field.rs:268-292`). A failure makes `dlssfg` mark the field refused until the next resize (`crates/larp-gpu/src/dlssfg.rs:2186-2190`). After the first warp, still frames get an explicit zero field so an old rotation is never reused (`crates/larp-gpu/src/dlssfg.rs:2117-2119`).
- Whether Streamline also applies `mvecScale` to this input is an open question noted in the code (`crates/larp-gpu/src/framewarp/field.rs:18-21`) **(unsure)**.

### Mirrored margin (`margin.rs`)
- `Layout::new` (`crates/larp-gpu/src/framewarp/margin.rs:58-150`) accepts only plain 2D, single-sample, single-mip textures, picture formats RGBA8/BGRA8/RGB10A2/RGBA16F (sRGB rejected so values are not decoded), depth R32/R16/R24G8/R32G8X24 typeless, pad 1..256, and total size under 256 MB. Depth padding is scaled to the render size (e.g. 96 px at 1080p becomes 64/63 depth texels at 1279x713).
- `Pass` (`crates/larp-gpu/src/framewarp/margin.rs:192-314`): one compute shader mirrors colour and depth into wide textures (`mirrorPixel`, `crates/larp-gpu/src/framewarp/margin.rs:33-35`). 8 descriptor slots, each leased via an `Arc` until the list that used it finishes.
- `Targets` (`crates/larp-gpu/src/framewarp/margin.rs:316-435`): wide colour, wide depth, wide output, **and its own NGX Latewarp feature**. At most two target sets are kept (old and new size across a resize) (`crates/larp-gpu/src/framewarp/margin.rs:447-485`). Accounted as `hostmem::Pool::FrameGen` (`crates/larp-gpu/src/framewarp/margin.rs:393`).
- `record` (`crates/larp-gpu/src/framewarp/margin.rs:490-572`): mirror, NGX evaluate on the wide images with the projection widened so the crop maps back exactly (`Layout::camera`, `crates/larp-gpu/src/framewarp/margin.rs:178-189`), then copy the centre back into the output (`crop`, `crates/larp-gpu/src/framewarp/margin.rs:404-434`). Any failure disables the margin for the session and the plain warp is used next frame (`disable`, `crates/larp-gpu/src/framewarp/margin.rs:470-475`). The returned `Hold` keeps every resource alive until the list's fence.

## File by file
**`crates/larp-gpu/src/framewarp/field.rs`** (296 lines): the field texture, shader, constants and recording.

**`crates/larp-gpu/src/framewarp/field/tests.rs`** (243 lines): rotation maps both ways in UV against an independent ray reference and round-trips; translation, projection change, invalid scale and singular views are rejected; field size and root constant layout (36 words); shader compiles; an ignored GPU test (needs an NVIDIA card) that runs the shader and compares FP16 output to the reference.

**`crates/larp-gpu/src/framewarp/margin.rs`** (576 lines): layout validation, mirror pass, wide targets with their own NGX feature, slot leasing, record/crop.

**`crates/larp-gpu/src/framewarp/margin/tests.rs`** (161 lines): mirror shader compiles; crop and mirror indices match a reference; widened projection crops back exactly; typed views for each depth/colour format; invalid or oversized layouts fall back; outstanding guards block descriptor reuse and target eviction.

## Key types and functions
| Name | Where | What it does |
|---|---|---|
| `Field::ensure` / `record` | `crates/larp-gpu/src/framewarp/field.rs:129`, `:268` | Make / write the field |
| `constants`, `projection` | `crates/larp-gpu/src/framewarp/field.rs:87`, `:62` | Rotation-only checks |
| `Layout::new` | `crates/larp-gpu/src/framewarp/margin.rs:58` | Validates the margin plan |
| `Margin::record` | `crates/larp-gpu/src/framewarp/margin.rs:490` | Mirror + warp + crop |
| `Hold` | `crates/larp-gpu/src/framewarp/margin.rs:440` | Keeps resources until the fence |

## Settings and environment variables
| Name | Default | Effect | Read at |
|---|---|---|---|
| `LARP_FRAME_WARP_FG_FIELD` | on | Use the field under DLSS-G | `crates/larp-gpu/src/framewarp.rs:381` |
| `LARP_FRAME_WARP_EDGE_PAD` | 96 | Margin pixels (0 disables) | `crates/larp-gpu/src/framewarp.rs:400` |
| `SLOTS` / `VIEWS` | 8 / 4 | Descriptor slots for the mirror pass | `crates/larp-gpu/src/framewarp/margin.rs:18-19` |
| Margin size cap | 256 MB | Refuse larger plans | `crates/larp-gpu/src/framewarp/margin.rs:149` |

## Log messages
- `frame warp: could not create the DLSS-G distortion field` (`crates/larp-gpu/src/dlssfg.rs:2128`).
- `frame warp: mirrored edge shader unavailable, using original warp` (`crates/larp-gpu/src/framewarp/margin.rs:517`).
- `frame warp: mirrored edge targets unavailable, using original warp` / `... created` (`crates/larp-gpu/src/framewarp/margin.rs:533-540`).

## Performance
- Field: one compute dispatch at quarter resolution (half width, half height), cheap. Not counted in `hostmem` (`crates/larp-gpu/src/framewarp/field.rs:224-234`).
- Margin at 1080p with 96 px: three wide textures (about 2112x1272: roughly 10 to 11 MB each for 8-bit colour) plus wide depth, a second NGX feature, a mirror pass and a crop copy per warped frame. On an 8 GB card at 96% this is real memory (accounted).

## Risks, bugs and oddities
1. **Margin creates a second NGX feature** per target set (`crates/larp-gpu/src/framewarp/margin.rs:397`), up to two sets: extra video memory. Medium.
2. **Any margin failure disables it for the session** (`crates/larp-gpu/src/framewarp/margin.rs:568-570`). Low.
3. **Field scale semantics unclear** with Streamline (`crates/larp-gpu/src/framewarp/field.rs:18-21`). Low.

## How it could be improved
1. **Smaller default margin on low-VRAM cards** (e.g. 48 px or off at 8 GB and >90% used) **[low-end]**. Impact medium, effort small.
2. **Account the field texture** in `hostmem` **[maintainability]**. Impact low, effort small.

## Related
- [[larp-gpu - framewarp (Reflex 2 Frame Warp)]]
- [[larp-gpu - dlssfg (frame generation and pacing)]]
