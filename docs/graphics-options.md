# Graphics options beyond stock: design

Design only, 2026-12-09. No code, no shader, no GPU run was made for this document. Every cost below is a
**hypothesis** (AGENTS.md: a paper's number is not ours until `docs/research/README.md` says "measured").
Goal list it serves: `docs/goal.md` "Graphics" (global illumination, volumetric lighting, more graphics options).

Rules that shape every option here:
- Default = the stock look. Each option has a value `stock` (or `off`) that runs no new code and changes no
  pixel (the `WTS_SSAO=0` precedent in `ssao.rs`: "no pre-pass, no compute, the shading as before it existed").
- New looks wait until the side-by-side and telemetry checks pass (AGENTS.md "Parity and performance
  before extras"). The "Gate" paragraph of each feature is that check. An option may land off by default long
  before it may become the default.
- A change that makes the benchmark route slower fails unless the owner accepts the trade. No heap
  allocation in a frame; every pass gets a Tracy zone and a `GpuTimes` stamp.
- Source marks: **[opened]** = I fetched the page and read it this session; **[seen]** = the URL came up in a
  search result and I did not read the page (do not quote numbers from it without opening it).

## 0. The renderer today (facts the designs rest on)

Read from `crates/wts-render` on main (56a6560b). File and function names are for the render owner.

- **Forward, GPU-driven, bindless.** One cull compute (`cull.comp`), indirect draws in 3 camera buckets
  (opaque, cut-out, blend) plus 4 shadow buckets, mirror and cube buckets (`common.glsl` bucket constants,
  `lib.rs` `Renderer::record`, about line 2124). Mesh shaders optional (`Options::mesh_shaders`).
- **Pass order in `record`:** upload and cull, optional SSAO pre-pass ("G-buffer": world normal plus view
  distance in `R16G16B16A16_SFLOAT`, `GBUF_FORMAT`, with depth), SSAO compute chain (`ssao.rs`: `ssao_z`,
  `ssao_gtao`, `ssao_blur` with temporal blend and history, optional `ssao_upscale`), sun-shadow cascades,
  mirror views, main color pass (opaque, cut-out, sky, blend, flares, rain, glass drops), readback or present.
- **The main color target is `R8G8B8A8_SRGB` (`COLOR`) and depth is `D32_SFLOAT` (`lib.rs:96`).** Exposure
  and the tone curve run inside `draw.frag` (`common.glsl` `tonemap`, curve built in `tone.rs`). So the picture
  is LDR when it leaves the pass. There is no HDR scene color, no motion-vector target and no post-process
  chain. Anything that needs scene radiance as an input (screen-space GI, TAA on linear color) must first get
  an HDR copy or run inside the fragment shader.
- **No anti-aliasing.** Every `samples(TYPE_1)` in `lib.rs`, `mirrors.rs`, `cube.rs`, `ssao.rs`. The only
  smoothing is supersampling: `Options::supersample` (`lib.rs:184`) renders `width*ss` by `height*ss` and
  box-filters on readback (`lib.rs:2979`); `ots shot` defaults to 2 (`shot.rs:45`), `ots play` takes it from
  the teaser frame (`play.rs:1078`), `ots fly` uses 1. Stock's `r_scale_x` / `r_scale_y` default to 1 / 1 on a fresh home
  (range 0.5 to 2.0 each, per axis), so `ots shot` at ss=2 is not stock: stock-parity captures must use `--ss 1`, or the
  sidecar and report must say the picture is supersampled 2x. The stock game has SMAA and TAA (`r_aa` 0..6: Disabled,
  SMAA Low, Medium, High, Ultra, TAA, SMAA+TAA; `A:/dev/wts-re/specs/options-complete.md` line 71) with TAA
  tuning and sharpening cvars, and its shaders use no MSAA and no alpha-to-coverage
  (`A:/dev/wts-re/specs/effect-mult-alpha.md:32`).
- **Shadows:** 4 sun cascades in a 2x2 atlas of 2048 texels each (`SHADOW_RES`, `lib.rs:107`) plus a far view
  of 4096 texels covering 100 to 2000 m in the right half (`FAR_RES`, `FAR_RANGE`). Splits come from
  `view.rs` `CASCADE_FAR` (or `CASCADE_FAR_CLOSE`); `ViewParams` carry cascade count, far-shadow on/off, tree
  and plant shadow distances and the soft-filter distance. `plan_cascades` (`lib.rs:2763`) fits boxes, moves
  centers in whole texels, and staggers the two far cascades every second frame. Sampling is
  `sun_shadow`/`shadow_tap`/`far_shadow` (`fx_base.glsl:35`, hardware `sampler2DShadow`, binding 11): normal
  offset 1.5 texels, blend into the far view over the last 20% of the last near cascade, up to 4 PCF taps and
  a 3x3 filter for vegetation near the camera.
- **Fog:** analytic. `apply_fog`/`fog_color` (`common.glsl:307-320`): none for `F.fog.w` m, then exponential
  extinction by distance and height, color leaning to a sun-side color. Values per hour from the climate file
  (`daylight.rs`: `fog`, `fog_sun`, `fog_curve`). No in-scatter from lights, no shafts. The stock game has
  `r_sunshafts` (0 or 1; 1 on a fresh home, off only at the Low preset; `options-complete.md` 13.5 and 2.3; `new-game-options-complete.md:127`); we draw none, so our "stock" already lacks
  one stock effect. That is a parity gap, not an extra, and it belongs on the parity list first.
- **Lighting:** sun plus flat sky ambient, a per-pixel loop over up to 64 map and vehicle lamps in `draw.frag`
  (`docs/research/night-lighting-cost.md`: more than 130 M light evaluations per frame in a night frame; the
  proposed tiled light list is not built). SSAO modulates ambient, sun visibility and lamps (`fx_ao.glsl`,
  `AO_APPLY` in `ssao.rs`). Reflections: one live vehicle cube (`cube.rs`) plus the game's static cube.
- **Measured cost to date (`docs/bench-gpu.md`, RTX 4090, GPU alone, p50, five parked spots):** whole GPU
  frame 1.2 to 2.1 ms; shadows 0.125 to 0.25 ms; opaque 0.33 to 1.0 ms; cut-out 0.13 to 0.53 ms; sky about
  0.01 ms; culling 0.14 to 0.21 ms. SSAO's own cost is not in that table and I found no number for it in the
  ledger. That number is needed before any budget below is believed.
- **VRAM (`docs/vram.md`):** render targets 80.9 MiB at 1080p (color, depth, 4096 atlas); total 5.5 to 6.4 GiB
  of 24. Headroom is large on the dev card, but the potato step must still fit smaller cards.

## 1. Options plumbing: where a new option lives

How a graphics choice reaches the renderer today, from the code:
- Process env read inside `wts-render` at renderer creation: `WTS_SSAO`, `WTS_SSAO_QUALITY` (`ssao.rs`),
  `WTS_CASCADES` (`lib.rs:2737`), `WTS_SHADOW_STAGGER`, `WTS_PREPASS`, `WTS_REFLECTION_QUALITY` (`cube.rs`),
  `WTS_VIEW` (`RenderConfig::default`). Used by tests and benches; not a user surface.
- `RenderConfig` (`lib.rs:192`) and `Options` (`lib.rs:179`) passed to `Renderer::with_config`: view step,
  upload budget, texture budget, supersample, LOD pixels.
- CLI: `--view 0..4` in `play.rs:1035` and `fly.rs:1149`, `--ss` in `shot.rs:45`; then
  `Renderer::set_view_distance` / `set_view_params` (`lib.rs:931`, `941`) at run time.
- Menu: `wts-ui` `Graphics { vsync, view_distance, ssao, shadows }` (`wts-ui/src/lib.rs:47`), edited in
  `screens.rs:191`. I found no consumer of `settings.graphics.ssao` or `.shadows` in `wts-app` outside the
  screen itself (grep, 2026-12-09), so the menu may not drive the renderer yet; the render owner should confirm.

**Proposal (one struct, three doors).**
1. One struct, `GfxOptions`, in a new file `crates/wts-render/src/gfx_options.rs`, `Copy`, no heap. Every
   field is an enum whose `Default` is the stock value. Parsing from `key=value` text and printing back live in
   the same file, with unit tests (default round trip; default equals stock).
2. `RenderConfig` gets one field, `gfx: GfxOptions` (a hook of a few lines in `lib.rs`, render-owner
   approved), plus `Renderer::set_gfx(&mut self, GfxOptions)` for run-time changes. Pipelines and images that
   depend on a value are created the first time it leaves `stock` and are kept; going back to `stock` skips
   the passes but frees nothing mid-run (no allocation in a frame, no hitch on toggle).
3. Doors, in this precedence (later wins): defaults, a player settings file in our own home (key names below,
   mirroring the stock cvar names where one exists), env `WTS_GFX_<KEY>`, CLI `--gfx key=value` (repeatable) on
   `play`, `fly`, `shot` and `parity`. The menu writes the same struct; `wts-ui::Graphics` grows to carry
   `GfxOptions` instead of one bool per effect.
4. The `--gfx` text goes into every captured picture's sidecar, so a side-by-side shows which options were on.
   Parity scripts pass nothing, so the stock path is what they exercise.

Stock-backed keys should use the stock cvar names (`r_aa`, `r_ssao`, `r_sunshafts`, `r_sun_shadow_quality`,
`r_far_shadow_disable`) so settings files and parity scripts line up; the short names below are aliases. Defaults are the stock
values on a fresh home (`options-complete.md` 13.5): `r_aa` 0, `r_ssao` 1, `r_sunshafts` 1, `r_sun_shadow_quality` 1 at size 4096,
`r_far_shadow_disable` 0, `r_scale_x` / `r_scale_y` 1. Stock defaults depend on the hardware profile (13.4).

Keys (values, default first): `aa: off|smaa1x|taa|smaa_taa`, `shadow_filter: stock|stable|soft`,
`shadow_fit: stock|depth`, `gi: off|ssgi|probes`, `volfog: off|fog|fog_lamps`, `sunshafts: off|on`.

## 2. Anti-aliasing

**Today.** None in the renderer (section 0). Supersample exists but costs `ss^2` of everything.

**Candidates.**
1. SMAA 1x (morphological, three passes: edge detection, blend weights, neighborhood blend) on the LDR
   image. Jimenez, Echevarria, Sousa, Gutierrez, Eurographics 2012; reference code and the T2x, S2x, 4x
   variants at <https://www.iryoku.com/smaa/> [opened]. Needs no motion vectors and no history; cannot fix
   subpixel shimmer on thin wires, fences and grass (plants here are alpha-tested).
2. TAA: sub-pixel projection jitter, reprojection with motion vectors, neighborhood clamp or clip of the
   history (Karis, SIGGRAPH 2014, "High Quality Temporal Supersampling", cited by secondary papers [seen]).
   Wronski's note, <https://bartwronski.com/2014/03/15/temporal-supersampling-and-antialiasing/> [opened],
   gives the jitter, the reprojection and the failure cases: wrong vectors for procedural motion (our
   wind-moved vegetation), disocclusion, effects with no vectors, jitter off on cuts and pauses. Handles
   subpixel detail and alpha-tested foliage.
3. Supersample / resolution scale (exists as `ss`): exact, cost `ss^2`. MSAA is not a fit: cut-out and
   vegetation are alpha-tested (no stock alpha-to-coverage), the forward fragment shader is heavy, and SSAO
   needs a resolved single-sample normal and depth.

**Pick.** Stage 1, SMAA 1x as `aa=smaa1x`: it fits the current LDR, no-velocity pipeline and is a stock mode
(`r_aa` 1..4). Stage 2, TAA as `aa=taa` / `smaa_taa`, because it is stock's `r_aa` 5 (and 6 with SMAA) and the only thing
that quiets vegetation shimmer. TAA's prerequisites are the real work: (a) a velocity target, written by the
existing SSAO pre-pass shader (it already runs every opaque and cut-out draw once: add a second `RG16F`
output, camera motion from depth for static geometry, previous transforms for movers, traffic and truck,
which `movers.rs` and `dynamic.rs` already upload each frame); (b) a projection jitter that culling and the
shadow fit must not see; (c) a history image pair. Camera-relative rendering helps: the previous frame's
view-projection is a small delta matrix, so reprojection has no large-coordinate error.

**Passes and resources.** SMAA: 3 fullscreen passes (compute is fine), edge texture `RG8`, weights `RGBA8`, and
two lookup textures (area 160x560 `RG8`, search 64x16 `R8`; generated by our own code, not pasted from the
reference). About 12 MiB at 1080p plus 1 MiB. TAA: velocity `RG16F` and history `RGBA8` x2 (about 16 MiB at
1080p) and 1 resolve pass. Hypothesis, 4090 at 1080p: SMAA 0.1 to 0.25 ms, TAA resolve 0.1 to 0.2 ms plus a
few percent on the pre-pass for the velocity output. The ledger has no post-process timing yet. The main pass
must render to an intermediate image, not straight to present, so supersample readback and `present.rs`
change too.

**Option.** `aa = off | smaa1x | taa | smaa_taa`, default `off` (what we render today). Stock's `r_aa` default on a fresh
home is 0 (Disabled); 6 (SMAA+TAA) is only the Ultra preset (Low 0, Medium 1, High 5, Ultra 6), so `off` matches the stock default.
Stock's SMAA has four levels (`r_aa` 1..4: Low, Medium, High, Ultra); `smaa1x` here means level 1 (Low). Which `r_aa` the
parity captures used is not recorded in the repo (open question 1).
Plugs in through `GfxOptions::aa`, `RenderConfig::gfx`, CLI `--gfx aa=taa`, and an "Anti-aliasing" dropdown in
the Graphics tab.

**Gate before default-on.** (1) Side-by-side at the twelve parity spots (`docs/parity-set.md`) against stock
pictures taken with the matching `r_aa`: edge and thin-wire score not worse, no ghost trails behind the truck,
traffic or trees in a 10 s scripted drive (frame difference of a still camera across wind motion shows no
persistent halo). (2) Timing: gate route (49 km at 4x speed), no frame over 33 ms, p50 and p99 with the option
on at most +0.3 ms over off, median of 3 back-to-back runs. (3) `aa=off` is pixel-identical to today (hash of
an `off` shot against a pre-change shot).

**Order and files.** Render owner: `lib.rs` (target formats, jitter, pass hooks), new `post.rs`, new shaders
`smaa_*.comp` and `taa.comp`, a velocity output in `draw.frag` PASS 5, `present.rs`, `mirrors.rs` (mirrors
stay un-AA'd at first). App side: `gfx_options.rs`, arg lines in `play.rs` and `fly.rs`.

## 3. Better shadows

**Today.** Section 0: 4 snapped cascades of 2048 plus a 4096 far view, hardware PCF, normal-offset bias,
far-edge blend, tree and plant distance limits, staggered far cascades. The stock options (`options-complete.md` lines 93 to 94) are a six-entry list of
(`r_sun_shadow_quality`, `r_sun_shadow_texture_size`): Disabled (0, 2048), Very low (1, 2048), Low (1, 4096), Medium (2, 2048),
High (2, 4096), Ultra (3, 4096); sizes are only 2048 or 4096. Fresh-home default: quality 1, size 4096 ("Low"),
`r_fake_shadows` 2, and `r_far_shadow_disable` 0 (far shadows on; the Low, Medium and High presets set 1, Ultra 0).
Our Off/Low/High combo maps onto that list, and our `stock` path (2048 cascades plus the 4096 far view) stands for the fresh-home
entry (1, 4096) with far shadows on. Stock has no cloud-shadow option in the spec. Known cost issue: at night the sun direction ticks each game second and invalidates all cascades
(`night-lighting-cost.md` item B), so any heavier filter makes that worse until it is fixed.

**Candidates.**
1. Fit cascades to the depth actually on screen (Sample Distribution Shadow Maps, Lauritzen). Best write-up I
   opened: Pettineo, <https://therealmjp.github.io/posts/shadow-maps> [opened]: tight fits from a depth min/max
   reduction; CPU readback stalls; a GPU-driven variant avoids readback and in his test lands about 1 ms
   faster than a zero-latency CPU readback.
2. Wider or softer filtering of the map we already have: `GatherCmp` PCF kernels (2x2 to 7x7 about +0.4 ms at
   1080p in the same article), blend between neighboring cascades, contact-hardening (PCSS). VSM, EVSM and MSM
   are rejected: the same article reports light bleeding and EVSM4 about +11.5 ms over 7x7 PCF with 4xMSAA and
   mips, far over our whole frame.
3. Virtual shadow maps (Unreal Engine 5): needs a page cache and cluster rendering. The Epic page returned
   empty in my fetch, so I make no claim from it. Out of scope for now: our shadow geometry goes through the same
   cull compute and buckets, so this would be a second project.

**Pick.** `shadow_filter=stable` first (wider PCF over 5x5 `GatherCmp`, blend across cascade borders, a
receiver-slope bias; no new passes), then `shadow_fit=depth` (a compute min/max reduction of the SSAO pre-pass
depth, one frame late, to tighten the near cascades and raise texel density without a bigger atlas), then
`shadow_filter=soft` (PCSS-style blocker search, nearest cascade and the truck only). Why for our data: shadows
cost 0.125 to 0.25 ms today, so there is room for a 2x filter cost; the cull compute already emits per-cascade
buckets, so a tighter fit shrinks draw counts instead of adding them; depth is already produced for SSAO.

**Passes and resources.** `stable`: none (shader only; 25 comparisons instead of 4; hypothesis +0.1 to 0.3 ms
in dense scenes at 1080p). `fit=depth`: one 16x16 reduction dispatch (hypothesis 0.03 ms) and a 64-byte
storage buffer. `soft`: hypothesis +0.2 to 0.5 ms on near-cascade pixels. VRAM: none.

**Option.** `shadow_filter = stock | stable | soft`, `shadow_fit = stock | depth`, default `stock` for both.
Plugs in as `GfxOptions` fields turned into an `F.flags` bit (the frame struct carries
`flags: [mesh, debug|ab, cascades, mask]`, `lib.rs:2543`), CLI `--gfx shadow_filter=stable`, and an "Enhanced"
row under the existing Shadows combo box, whose Off/Low/High keep their stock meaning.

**Gate.** Side-by-side at the parity spots with a low sun and a high sun against stock pictures: shadow edge
position equal, only softness differs; no new acne or peter-panning on the truck; no seam at the 100 to 200 m
cascade border; no crawl when the camera turns (frame difference over 2 s of yaw). Timing: gate route and the
night route at `--time` 20x, p50 and p99 at most +0.3 ms, with the night cascade-invalidation fix landed first
so the runs are comparable.

**Order and files.** `fx_base.glsl` (`sun_shadow`, `shadow_tap`) and its `draw.frag` call sites; `lib.rs`
`plan_cascades` for the depth fit; new `shadow_fit.comp`; `view.rs` for any change in splits.

## 4. Volumetric lighting and fog

**Today.** Analytic distance fog only (section 0) plus a billboard flare pass for lamps (`flare.*`,
`set_flares`). No light shafts and no fog lit by lamps or headlights. The stock game has `r_sunshafts`; ours
is missing.

**Candidates.**
1. Froxel volume (frustum-aligned 3D texture): inject extinction and in-scattered light per froxel (sun with
   shadow map, ambient, local lights), filter over time, integrate front to back, apply in the surface shader.
   Wronski, "Volumetric Fog: Unified Compute Shader Based Solution to Atmospheric Scattering", SIGGRAPH 2014:
   <https://www.advances.realtimerendering.com/s2014/wronski/bwronski_volumetric_fog_siggraph2014.pdf>
   [seen; my fetch of his blog post failed]. Hillaire, "Physically Based and Unified Volumetric Rendering in
   Frostbite", SIGGRAPH 2015, <https://www.ea.com/frostbite/news/physically-based-unified-volumetric-rendering-in-frostbite>
   [seen; read only as a search summary]: froxels aligned with the 16x16 light tiles, one sample per froxel,
   extinction `RGBA16F` and scattered light RGB, validated against a path tracer.
2. Screen-space radial-blur shafts (GPU Gems 3 chapter 13,
   <https://developer.nvidia.com/gpugems/gpugems3/part-ii-light-and-shadows/chapter-13-volumetric-light-scattering-post-process>
   [opened]): per-pixel march toward the light's screen position; needs the sun on screen, flickers at screen
   edges, no local lights. Cheap. The stock implementation of `r_sunshafts` has not been read here; the stock
   spec must be read before we claim parity.
3. Per-light analytic cone or sphere integration (headlight cones, lamp halos) in the fragment shader: cheap
   for a few lights, wrong with occluders, no sun shafts.

**Pick.** A camera-relative froxel volume, 160x90x64 at 1080p (8x8 px tiles by 64 exponential depth slices out
to the fog distance). It handles the three things the goal names (sun shafts via the existing shadow atlas, fog
lit by street lamps, headlight cones) in one structure, and it applies inside our forward shader where
`apply_fog` sits now: one 3D sample per fragment, no scene copy, so it works with the LDR target. The lamp
list is the one `draw.frag` already loops over (up to 64 map and vehicle lights), so the tiled light list from
`night-lighting-cost.md` fix 1 serves both. Stock parity first: `volfog=fog` must reproduce the analytic
`apply_fog` result (same extinction law, same color lean) from the volume within the check below, so the
lit terms are the only visible change; `fog_lamps` adds them. Screen-space shafts stay as the fallback for
`sunshafts=on` only if the RE spec for stock `r_sunshafts` says that is what stock does.

**Passes and resources.** (a) Injection compute: `RGBA16F` scatter+extinction volume, 160x90x64x8 B = 7.4 MiB,
history copy 7.4 MiB; samples the shadow atlas for the sun term with per-froxel jitter. (b) Integration compute:
a front-to-back scan along z. (c) Fragment side: one trilinear 3D sample in `apply_fog` for opaque, cut-out and
blend passes. About 3 dispatches a frame. Hypothesis: 0.3 to 0.6 ms at 1080p with 64 lights on a 4090 (a
secondhand note [seen] puts Assassin's Creed IV's whole effect at about 1.1 ms on console); it falls with the
tiled light list. The temporal filter needs reprojection: it shares TAA's camera delta matrix, not its velocity
target. Weather: `weather.rs` already scales fog; the volume's density must read the same `WeatherState` so
rain still thickens fog by the stock rule. Mirrors sample the same volume or skip it.

**Option.** `volfog = off | fog | fog_lamps`, `sunshafts = on | off`, defaults `off` and `on`: `sunshafts` default
is stock `r_sunshafts`, 1 on a fresh home. Stock's shaft algorithm is not in the options spec and needs an RE spec, so until that
is read and built, `on` draws nothing and our `stock` path stays a known parity gap, not an extra. `off` runs the existing `apply_fog` path
unchanged. Plugs in as `GfxOptions::volfog`; pipelines built lazily; CLI `--gfx volfog=fog_lamps`; a "Volumetric
fog" dropdown and a "Sun shafts" checkbox in Graphics.

**Gate.** `volfog=fog` against `off`: per-pixel difference of a fixed frame at three times of day and two
weathers within one 8-bit step in the fog-dominated region and under 2% mean elsewhere (a self-consistency
check; the stock-picture check stays `off` against stock). `fog_lamps` and `sunshafts=on`: side-by-side against
stock night and dusk pictures at the existing night spots (`docs/day-night.md`), with a defect list by position
(banding at depth slices, shadow-map swimming in the volume, jitter flicker, leaking through thin walls).
Timing: night route at 20x time, p50 and p99 at most +0.7 ms over `off` with the tiled light list in, after the
tiled list's own saving has been measured separately.

**Order and files.** Render owner: new `volume.rs` (resources, dispatch), new `fog_inject.comp` and
`fog_integrate.comp`; `common.glsl` `apply_fog` (3D sample behind a flag); `lib.rs` pass hook; `daylight.rs`
for the `fog_curve` constants; the clustered light list is shared with `draw.frag`.

## 5. Global illumination

**Today.** Flat sky ambient from the climate keyframe times SSAO (`fx_ao.glsl`), the day sun, up to 64
lamps with no bounce; truck reflections from a live cube (`cube.rs`). No indirect color, no bounce. There is no
HDR color buffer, no probes, no ray tracing and no voxel scene; the world streams as cooked chunks
(`chunks.rs`) with no world-space radiance structure.

**Candidates.**
1. Screen-space indirect light built on the existing GTAO. GTAO is Jimenez, Wu, Pesce, Jarabo, "Practical
   Realtime Strategies for Accurate Indirect Occlusion" (ATVI-TR-16-01; PDF
   <https://www.iryoku.com/downloads/Practical-Realtime-Strategies-for-Accurate-Indirect-Occlusion.pdf>
   [seen; my fetch could not read the PDF text]); per its search summary it adds a multi-bounce approximation,
   a near-field GI term and a spatio-temporal filter. `ssao.rs` already follows this method. The newer
   visibility-bitmask variant, Therrien, Levesque, Gilet, "Screen Space Indirect Lighting with Visibility
   Bitmask", <https://arxiv.org/abs/2301.11376> [opened, abstract only], lets light pass behind thin surfaces,
   uses several cones instead of bent normals and reports low cost and noise. Limit: it can only bounce what is
   on screen, and it needs last frame's lit color as input.
2. World-space irradiance probes with ray-traced updates (DDGI: Majercik, Guertin, Nowrouzezahrai, McGuire,
   JCGT 8(2), 2019, <https://research.nvidia.com/publication/2019-05_dynamic-diffuse-global-illumination-ray-traced-irradiance-fields>
   [seen]): visibility-weighted interpolation stops leaks; a secondary source puts one figure at about 6 ms per
   frame [seen]. Needs rays against scene geometry: we have no BVH and the map streams, so hardware RT through
   `ash` would be a new capability with its own acceleration-structure build per streamed chunk. Rejected for
   this stage.
3. A camera-relative probe clipmap lit by what we already render (sun with shadow atlas, sky, lamps), with
   probe radiance gathered from low-resolution cube captures as `cube.rs` does for one vehicle cube. Same
   representation as DDGI without ray tracing, but the cost scales with probes times faces. Parked until
   measured.

**Pick.** `gi=ssgi`: visibility-bitmask indirect light, one extra dispatch beside the existing AO chain. It
reads a pre-tonemap radiance copy of last frame and writes an indirect-diffuse term that `fx_ao.glsl` blends
into ambient, so the stock ambient stays the base and GI only adds color bleed and lifts dark places under
bridges and trees. It reuses the pre-pass G-buffer (normal, view distance), the 4-level depth chain and the
temporal blur with its history swap already in `ssao.rs`. `gi=probes` (candidate 3) is named as the later
value, because only a world-space structure can light what is off screen, such as street lamps behind the
camera or a lit interior around a corner. It is not scheduled.

**Passes and resources.** (a) The main pass also writes a pre-tonemap copy: a second attachment
`B10G11R11_UFLOAT` (4 B per pixel, 8 MiB at 1080p), or cheaper, a half-resolution downsample feeding `ssao_z`'s
chain. This changes the output list of every pipeline that writes `COLOR` and ties in with the AA target change.
(b) `ssgi.comp`: one slice of N directions per pixel at half resolution, 8 to 12 samples a side, per-pixel and
per-frame noise, writes `RGBA16F` irradiance. (c) Blur and temporal blend: reuse `ssao_blur` with a color
variant (history `RGBA16F` x2, 16 MiB at half resolution). Hypothesis: 0.4 to 0.8 ms at 1080p on a 4090 (a
search summary puts GTAO at about 0.5 ms on a PS4 [seen]; the stock-SSAO chain's own cost on our card is
unmeasured and is the first number to get). Sun and sky terms stay analytic. Known limit: screen-space data
lacks the sun-shadowed sides of off-screen buildings, so the gate must include a corner turn.

**Option.** `gi = off | ssgi | probes`, default `off`. `off` is today's ambient path with no HDR copy and no
dispatch. Plugs in as `GfxOptions::gi`; `Renderer::set_gfx` creates pipelines and images on first use; CLI
`--gfx gi=ssgi`; a "Global illumination" dropdown, disabled while "Ambient occlusion" is off (it reads the same
chain).

**Gate.** (1) `gi=off` pixel-identical to main (hash). (2) With `gi=ssgi` at the twelve parity spots, a defect
list by position (light leaks through walls, sky bleeding into interiors, shimmer in motion, road color on the
truck underside, dark halos at depth edges) against stock pictures: GI may add warm bounce under trees and
canopies, but must not push any stock-matched region brighter than stock by more than the 4% sun/ambient parity
bound used in `docs/day-night.md` unless that region is named as the point of the option. (3) Timing: gate route
and the Los Angeles city center, at most +0.8 ms p50 and +1.5 ms p99, 3 back-to-back runs, SSAO quality 1 (stock `r_ssao` default, Low; 0..3 is Disabled, Low, Medium, High) and again at 2 (Medium).

**Order and files.** After section 2's target change (intermediate color and a post chain): `ssao.rs` (or new
`ssgi.rs`), a new `ssgi.comp`, `fx_ao.glsl`, `lib.rs` (pass hook, attachment list), `gpu_types.rs` (`Frame`
flags).

## 6. Order of work, and who touches what

The render owner owns `lib.rs` and the shaders; the app side is `gfx_options.rs` and arg lines.

1. **Measure first (no feature):** a pass-timing run of today's frame including SSAO (the ledger has no SSAO
   row), and the night-lighting fixes already designed in `night-lighting-cost.md` (cascade-invalidation
   threshold, tiled light list). Shadows, fog and GI all sit on those costs. Files: `timing.rs`, `lib.rs`.
2. **`GfxOptions` plumbing** (section 1). Files: new `gfx_options.rs`, one hook in `lib.rs` `RenderConfig`,
   `play.rs`, `fly.rs`, `shot.rs` arg lines, the `wts-ui` Graphics struct.
3. **Shadows `stable`, then `fit=depth`** (smallest, shader-only first). Files: `fx_base.glsl`, `draw.frag`,
   `lib.rs`.
4. **Post chain and AA:** intermediate color target, SMAA 1x, then velocity output and TAA. Files: `lib.rs`,
   `present.rs`, new `post.rs`, shaders.
5. **Volumetric fog** (needs the tiled light list; shares TAA's delta matrix). Files: new `volume.rs`,
   `common.glsl`.
6. **GI `ssgi`** (needs the HDR copy from step 4). Files: `ssao.rs`, `fx_ao.glsl`.
7. **Probes**, only if SSGI's gate shows off-screen light is the largest defect.
Each step lands behind its option with default `stock`, adds its row to `docs/research/README.md`, and fills
in its gate numbers the day they are measured.

## 7. Open questions for the render owner

1. Which `r_aa`, `r_ssao` and `r_sunshafts` values do the stock parity pictures use, and is the stock-default
   look TAA? The `aa` side-by-side needs the matching stock setting; the repo does not record it.
2. Must stock `r_sunshafts` be built as parity (default 1 on a fresh home) before any extra volumetric work?
   Its stock behavior has not been read; an RE spec is needed.
3. Can the main pass render to an intermediate target instead of straight to the readback/present image
   (needed for SMAA, TAA and GI's HDR copy)? It changes every pipeline's color format and the supersample readback.
4. Is the settings menu meant to drive `ssao` (stock `r_ssao`, 0..3, default 1) and `shadows` already? I found no consumer in `wts-app` outside
   the settings screen; that decides whether `GfxOptions` replaces that struct or extends it.
5. Is a hardware-RT path (ray-traced probes or shadows) acceptable as a high-end option later, given the
   streamed world has no acceleration structure today?

## 8. Stock graphics cvars not covered yet

Source: `A:/dev/wts-re/notes/gfx-vs-options-1210.md` (spec `options-complete.md`). Defaults are fresh-home values. Not in the
spec at all: cloud shadows, fog, view distance.

| Cvar | Default, range | Controls |
|---|---|---|
| `r_ssao` | 1, 0..3 | SSAO quality (Disabled, Low, Medium, High); the menu needs four levels |
| `r_taa_tuning` | 0, 0..2 | TAA: adaptive clarity, soft, sharp (add `taa_tuning` with `aa=taa`) |
| `r_taa_luma_sharpen` | 1.0, 0.0..2.0 | TAA luma sharpening (add `taa_sharpen`) |
| `r_far_shadow_disable` | 0 | far shadows on or off |
| `r_interior_shadow` | 0 (Ultra 1) | shadows inside interiors |
| `r_fake_shadows` | 2 (1 when shadow quality 0) | companion to shadow quality |
| `r_scale_x`, `r_scale_y` | 1 / 1, 0.5..2.0 | render scale per axis (our `ss` is square only) |
| `r_dof` | 1 | depth of field |
| `r_color_correction` | 1 | color correction pass |
| `r_vsync` | 0..2 | vsync off, on, half rate |
| `r_normal_maps` | 1 | normal maps |
| `r_anisotropy_factor` | 0.25 UI, 0..1 | anisotropic filtering |
| `r_texture_detail` | 0, 0..2 | texture resolution tier |
| `r_deferred_mirrors`, `r_mirror_*` | 1 (0..2); view distance 80 | mirror quality, scale and distance |
| `g_reflection`, `g_rain_reflection` | 1 | reflection detail, wet-road reflection |
| `g_veg_detail`, `g_grass_density` | 2 / 2, 0..2 | vegetation and grass density |
| `g_light_distance_factor`, `g_light_span_factor` | 1 / 1, 0..1 | light ranges |
| `r_peak_brightness`, `r_hdr_*`, `r_sdr_*` | pending (RUN OC-4) | brightness and HDR screens |
