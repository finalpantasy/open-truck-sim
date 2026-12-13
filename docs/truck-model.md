# The truck model in `ots play`

`ots play` draws the game's own truck, read from the player's install at start-up. `--boxes`
brings back the stand-in boxes. The code is `crates/wts-app/src/truck_model.rs` (assembly and
cooking), `crates/wts-app/src/play.rs` (per-frame poses) and `crates/wts-formats/src/locator.rs`
(attachment points). `ots probe model PATH.pmd [LOOK]` prints the parts, variants, looks,
materials and locators of one model.

Numbers below are for the Kenworth W900 on the 6x4 mid chassis, ATS 1.5x install, 2026-12-05.

## What is read, and from where

| File | What is taken from it |
| --- | --- |
| `def/vehicle/truck/<truck>/data.sii` (`accessory_truck_data`) | `defaults[]` and `fallback[]` (which unit fills each slot), `interior_camera` |
| `chassis/<name>.sii` (`accessory_chassis_data`) | `model`, `variant`, `look`, `defaults[]` |
| `cabin/<name>.sii` (`accessory_cabin_data`) | `model`, `variant`, `look`, `defaults[]`; `wiper_model` and `windows_model` are noted and skipped |
| `interior/<name>.sii` (`accessory_interior_data`) | `model`, `variant`, `look` (driver's seat), `ext_model`, `ext_variant`, `ext_look` (the cab's inside seen from outside); `animated_model` (needles, lamps, sticks, column) is drawn in the seat view, see Cab instruments |
| `paint_job/<name>.sii` (`accessory_paint_job_data`) | `base_color`; `paint_job_mask` with `mask_r/g/b_color`, `airbrush`, `alternate_uvset` is drawn (colormask or airbrush, `draw.frag`, spec paint-and-lift-axle 1); `flipflake` jobs keep the flip look, flake not decoded. Flip applies only when a paint job with a mask says so. `OTS_PAINT_JOB=<file>` dresses the truck in one |
| `accessory/<type>/<name>.sii` (`accessory_addon_data`) | `exterior_model`, `interior_model`, `variant`, `look`, `defaults[]` |
| `def/vehicle/{f,r}_{tire,disc,hub,nuts}/<name>.sii` (`accessory_wheel_data`, `accessory_rim_data`) | `model`, `look` |
| `def/camera/units/interior_<truck>.sui` | `head_offset`, `camera_fov`, `mouse_up_down_default` |
| Each model's `.pmd` and `.pmg` | pieces, parts, variants, looks, materials, locators |
| Each material's `.mat` and its `.tobj` files | effect, diffuse and specular color, class, base texture, `texture_mask` or `texture_oclu`, `env_factor`, `fresnel`, glass tint |

How the set is put together:

1. One unit per slot. The slot of a unit is its folder (`chassis`, `cabin`, `interior`,
   `accessory/<type>`, `f_tire`, and so on). The first unit taken for a slot wins.
2. Order: the chosen chassis, then each unit's `defaults[]` depth first, then the truck's
   `defaults[]`, then the truck's `fallback[]`.
3. Chassis and cabin models are in the truck's frame. Every other model is placed at the locator
   named after its slot on a model already placed. Wheel models go to the chassis locators
   `wheel_f_*` and `wheel_r_*`, with the `left` or `right` variant by side.
4. The driver's head is the cabin's `interior` locator plus the camera unit's `head_offset`.

Sources: the SCS modding wiki (units and accessory data), ConverterPIX `pmg_0x15.h` (locator and
part records).

## What is drawn

- 44 parts from 40 definition files: 44 models, 86 materials, 63 textures (11 MiB), 59 instances,
  197 draws. Triangles: 69,894 always, 46,874 more from outside, 104,071 more from the seat.
- One moving object in the renderer. Each frame rewrites its instance poses; nothing is allocated.
- Body: follows the `wts-drive` truck pose.
- Wheels: at the chassis wheel locators; they spin with `wheel_speed`, the front pair turns with
  `steer_angle`, and each moves up and down with `suspension` (relative to the rest compression,
  limited to 0.25 m either way).
- Chase view: chassis, cabin, exterior addons, the cab's inside as seen through the windows.
- Interior view: the interior model and interior addons in place of the cabin shell, camera at
  the driver's head. The steering wheel turns with the steering input.
- Materials: the same reading as world models (`wts_render::scene::material_info`), plus the
  paint, glass, reflection and lamp handling in "Looks" below.
- Loading: read and cooked in memory on the job system in 0.12 to 0.19 s. Nothing is written to
  the cook cache and its version is unchanged.

## Looks: paint, glass, reflections, lamps

Formulas are in `docs/materials.md` (3.4, 4.7, 4.17, 4.18, 4.19), written from the SCS Blender
Tools shader graphs. The GLSL is `crates/wts-render/shaders/draw.frag`; the sky it reflects is
`env_radiance` in `common.glsl`.

- Vertex extras: the truck's vertices now carry vertex color and the second and third UV sets,
  as world chunks do. `SharedChunk::draw_extras` records where they sit.
- Paint (`truckpaint`): base texture times the paint job's `base_color`, the material's own
  specular, and a reflection with the material's `env_factor` and `fresnel`.
- Default paint (2026-12-06, `truck_paint.rs`): with no `--paint` and no preset, the color is the
  paint job of the dealer's offer on the same chassis (`def/vehicle/truck_dealer/<brand>/*.sii`).
  The W900 on `6x4_mid` is `color4`, graphite black (`base_color` 0.0033). The truck's own
  `fallback[]` paint job (`color3`, white) is what a truck with no paint unit gets, and no truck
  the player can buy uses it. Offers whose paint unit sets its own colors (special editions) are
  taken only when no plain offer matches.
- Glass (`eut2.glass`): drawn in the blend pass after the opaque pass and the sky. Since
  2026-12-06 vehicle glass is one-sided (a pane has an outer and an inner sheet; drawing both
  darkened the view twice) and its tint multiplies what is behind it: a gray tint of 0.6 lets
  60% through and adds no color of its own. `glass_tint_opacity` is the share of the pane drawn
  in the lit tint color. The reflection is added on top with the material's `fresnel`. The
  game's own blend is not public; this rule is ours. World glass keeps the Blender Tools rule.
- Reflections (`add.env` effects): since 2026-12-06 vehicle materials look up `env_vehicle`
  (`common.glsl`): the procedural sky, a dark band of far scenery up to 5 degrees over the
  horizon, and a road-gray ground (albedo 0.07) below it. A material that names a blurred cube
  (`fuzzy_reflection`, `soft_reflection`, `brushed_reflection`) gets no cloud shapes and a wide
  change from sky to ground. The old lookup showed pale haze at the horizon and a ground as
  bright as the sky, so flat chrome came out white. Strength is `env_factor` times
  specular times base alpha times Fresnel; `weight` variants scale by vertex color alpha, `oclu`
  variants by the occlusion map's red channel.
- Lamps (`eut2.lamp`): base color times the mask at the second UV set is added on top of the lit
  surface. The UV tile picks the corner of the truck and the mask channel picks the lamp (4.7).
  `Renderer::set_lamps` sets four states: parking, low beam, brake, reverse. In `ots play` the
  brake pedal lights the brake lamps, reverse gear the reverse lamps, and key L (or the
  `OTS_LIGHTS` variable) the parking and low-beam faces. No light is cast on the road.
- Texture sharpness: the moving object's textures were streamed by the distance to sector (0,0),
  so they stayed at the coarsest mip and the mudflap lettering was a smear. They now load at full
  size.
- Debug views: `WTS_DEBUG=13` shows the lit diffuse part alone and `14` the highlight and
  reflection alone; `WTS_DEBUG=11` paints lamp surfaces with the UV tile (red), mask green and mask
  alpha; `WTS_DEBUG=12` paints the mask color.

The scripted run saves a third picture, `chase-brake.png`, 6 s before the end while the driver
brakes.

## Compared with the stock game (2026-12-05)

Stock pictures: `A:/dev/wts-parity/set/barstow.game.png` (chase view) and the interior shot from
the M0 runs. The stock truck is red and is not a W900: it is the game's preview truck, a
Peterbilt (found 2026-12-06, see "Third pass"). Color and cab shape are not comparable.
Differences by position, worst first:

Chase view, from behind:
1. Sleeper back wall: stock shows a glossy clear coat with streaked reflections of the scene;
   ours is an even pale gray with no visible reflection.
2. Exhaust stacks, both sides of the cab: stock chrome is dark and mirror-like; ours is pale and
   close to matte, because the sunlit diffuse term is as bright as the reflection.
3. Center of the sleeper back: stock has the red and blue trailer air lines; ours has none.
4. Ground under the truck: stock has a dark contact shadow; ours has none.
5. Brake lamps, outer pair above the mudflaps: ours light as a small bright spot with a dim
   ring and no glow around it. No stock picture with the brakes on was taken, so brightness and
   shape are unjudged.
6. Frame, fuel tanks and fifth wheel: stock shows surface relief from normal maps; ours is
   smooth.

Interior view:
1. Left mirror, upper left: stock shows a live mirror picture; ours was a black rectangle (live since 2026-12-06, `docs/mirrors.md`).
2. Air cleaner, lower left outside the door: stock is mirror chrome; ours is light gray with the
   perforation pattern and little reflection.
3. Hood, center: stock paint is glossy with highlights; ours is near white with no detail.
4. Gauges: needles and lamps are drawn since 2026-12-05 (see Cab instruments); faces are not
   lit. The dashboard screen and GPS are dark.
5. Door window, left: stock has glass in a frame; ours has no door glass (`windows_model`, not
   drawn).
6. Whole cab: ours is brighter and flatter than stock; stock has darker shading under the
   roof console and around the windshield.

## Cab instruments (2026-12-05)

The interior's `animated_model` is read and drawn in the seat view (`crates/wts-app/src/cab_anim.rs`;
readers in `wts-formats`: `model::skeleton`, the skin streams of each piece, and `anim::Clip` for
`.pma`). Layouts come from ConverterPIX (`pmg_0x15.h`, `pma_0x03.h` to `pma_0x05.h`,
`animation.cpp`). `crates/wts-formats/tests/skin_anim.rs` checks them on the W900 of the local
install: 60 bones whose bind matrices equal the chained parent poses, 5,423 vertices with weights
that sum to 255, and 47 clips that write back byte for byte.

How it is drawn: the engine has no skinning stage, so the model is cut into one rigid mesh per
bone (a triangle goes to the heaviest bone of its first vertex). 5,320 of 5,423 vertices sit on
one bone; 174 of 4,953 triangles have a blended vertex and are drawn rigid. Each bone mesh is an
instance of the truck's moving chunk, placed each frame from the clip pose. The update costs
2.5 us a frame (mean of 540 frames, `OTS_CAB_TEST=log`) and allocates nothing.

A gauge clip runs from the dial's lowest value (first frame) to its highest (last frame), and
`<clip>_min` / `<clip>_max` in `animations.sui` give those values, so the needle position is
`(value - min) / (max - min)` along the clip. A lamp clip moves the lamp 0.1 m away in its first
frame (off) and puts it in place in its last (on).

| Instrument | Source |
| --- | --- |
| Speedometer | sim speed (0 to 137 km/h, the dial's 85 mph) |
| Tachometer | sim engine speed (0 to 3,000) |
| Brake application gauge | brake pedal |
| Parking brake button, stick and lamp | parking brake |
| Light switch | lights on or off (`OTS_LIGHTS`, key L) |
| Fuel, AdBlue | placeholder: full (the sim has no fuel level) |
| Air pressure | placeholder: 8.3 bar (about 120 psi) |
| Water temperature | placeholder: 85 C |
| Oil temperature, oil pressure | placeholder: 95 C, 3.1 bar |
| Battery | placeholder: 14 V |
| Differential temperature | placeholder: 60 C |
| Turn signals, high beam, wipers, door windows, other switches | not driven; they stay in their rest pose |

Steering: the W900 has no steering clip. The wheel is a separate static model on the
`steering_w` bone and turns as before (900 degrees lock to lock, still an assumption); the
column of the animated model sits at the default tilt and reach (`wheel_updown_anim_default`,
`wheel_frontback_anim_default`). Turn signals are not wired because the blinker state
lives inside the sound session and is not exposed to the play loop.

Dash screens: the "DASHBOARD" and "GPS" words were not unbound textures. They are the game's own
placeholder pictures (`/vehicle/truck/share/dashboard.tobj`, `gps.tobj`) that the game replaces
with its UI at run time. They were drawn black at first; both are live now (see "Dash screens and license plates" and
"GPS screen").

How a needle was checked: `OTS_CAB_TEST` (words `speed=MPH`, `rpm=`, `view`, `shot=SECS`, `log`,
`cam=x:y:z:fov:pitch`, `parking`) forces a reading and puts a camera square on a dial. At forced
5, 25, 45, 65 and 85 mph and 500, 1,000, 1,500, 2,000 and 3,000 rpm each needle sat on the
printed tick of that value. In scripted drives the logged sim value at the moment of the picture
matched the needle: 0 mph and 650 rpm at standstill, 9.4 mph and 1,145 rpm, 42.5 mph (just under
the 45 tick) and 1,364 rpm, 56.5 mph (just over 55) and 1,327 rpm. `ots probe cab` lists bones,
clips and what drives them.

Against stock from the seat (stock: red W900 of another cab, engine off, other camera height, so
positions are approximate):
1. Gauge faces, center and right of the wheel: stock faces are black with white numerals and
   thin bezels; ours have bright chrome bezels that reflect flat sky blue and tan.
2. Needles: stock (engine off) rest at the low stop; ours show running values. Not comparable in
   this pair; a stock picture with the engine running is owed.
3. Steering wheel, lower center: ours is nearly black with no shading and covers the speedometer
   and tachometer from the default seat position; in the stock picture both dials show over the rim.
4. Screen right of the gauges: dark in both. 
5. Dial faces have no backlight in ours; no night picture of the cab was taken.
6. Left mirror: was black in ours, live since 2026-12-06 (`docs/mirrors.md`); live in stock.
7. On-screen overlay: ours covers the lower left and right corners of the dash.

Only the W900 was run. Other trucks use the same clip names and go through the same code, untested.

## Third pass (2026-12-06): steering wheel, cab at night, what black paint does

Stock pictures for this pass were taken new through `rw-runner` at the Barstow parity spot
(`wts-baseline shots`, which now takes `--press NAME` and `--also CAM[:STEER]` for more pictures
per spot). Ours are stills of the truck parked at the same pose (`ots play --stand ... --cam ...
--cam seat`; `--cam seat` is new and gives the driver's view). All of them are in
`A:/dev/wts-parity/trucklook3/`.

The stock truck in every compare picture is a Peterbilt, not a W900: its steering wheel carries
the Peterbilt badge. `rw-runner --preview` always gives the game's preview truck, and
`ots play --truck peterbilt.389` stops with "no wheel locator set with 3 axles". So the two sides
show different trucks, and ours was painted red (`--paint 0.5,0.02,0.02`) to compare paint with
paint. The stock paint's own color is not known.

### Faults, causes, what changed

| Fault | Cause | Now |
| --- | --- | --- |
| Steering wheel lay flat, face to the floor (seat view) | The wheel model was hung on the interior model's `steering_w` locator and turned about that locator's Z. The wheel's disc lies across its own Y, and the locator's Y points down and back, so the face looked at the floor and the turn tumbled it. The animated model has a `steering_w` bone with no triangles on it, whose Y points up the column at the driver | The wheel rides that bone (`Cab::steering_wheel`), after the column's tilt and reach clips, and turns about the bone's Y. `OTS_CAB_TEST=steer=X` holds it at an input for pictures |
| Speedometer and tachometer missing from the night seat picture | The flat wheel covered them | Both show |
| Cab black from the seat at night | Street-lamp light was cut to nothing within 2.6 m of the camera, because the lamps cast no shadows and would light the cab through its roof. The stock cab under a lamp is lit evenly and warm | The lamps' `ambient_color` reaches the cab, (the 0.3 no-direction fill `CAB_FILL` was removed 2026-12-12, RD3-S1b: it was fitted to a stock picture) |
| Gauges dark with the lights off | The backlight followed the light switch. The W900's interior says `backlight_with_lights: false` | Material bit 512 (`MAT_GLOW_ON`): the gauges glow whenever the truck runs. By day they add their `luminance_output` (2,000 nits) on a scale of our own |
| Tractor not seen at night in the scripted chase picture | Three things. The trailer stands between the chase camera and the tractor at that moment of the turn. Graphite black returns 0.3% of the light that falls on it, so lamps do not show on the paint. Reflections saw only moonlight and sky, so chrome and paint mirrored a black ground | Vehicle reflections add the road as the street lamps light it at that point. The paint itself stays black: see below |
| Sleeper back flat near-black by day | The game's own numbers. The paint job's `base_color` is 0.0033 and the paint's reflection at this angle is 2.5% (Blender Tools `get_fresnel_truckpaint`: 0.025 unless the material's fresnel scale is -1) of a road-gray ground | Unchanged in level. The part of the stock wall that is not red reads sRGB 13, 11 by day; our black wall reads 14, 14, 16. What stock has and we lack is the picture inside the reflection |

Night exposure is the same for the truck and the world: one shader, one exposure. At this spot
our lamp-lit road is about half as bright as stock (sRGB 37, 30, 16 against 69, 57, 32) and the
chrome tank is darker by the same share (33, 27, 13 against 67, 51, 33). That is the lamp
falloff of `docs/day-night.md`, not a truck fault.

### Pictures and defects by position

Each side-by-side is stock on the left.

Day chase (`side-day-chase.jpg`: stock, ours red, ours default black):
1. Sleeper back, center: stock is a dark red with pale horizontal streaks of the reflected road.
   Ours is one even bright red (sRGB 177, 41, 42 against 69, 13, 11) with no streaks and no
   darkening toward the edges. Our wall takes grazing sun (sun 78 degrees up, 13 degrees off the
   wall's plane); the stock wall reads as shaded.
2. Default black, same wall: an even black with a thin blue line of sky along the roof edge.
3. Fuel tanks, below the sleeper: stock tanks are mirror chrome with dark and bright bands.
   Ours are an even light gray.
4. Between the tanks: stock has a tread-plate deck and the red and blue air lines. Ours has
   bare frame rails.
5. Exhaust stacks, both sides of the roof: stock is dark chrome, ours pale gray.
6. Rear plate, under the frame end: none in ours (the stock picture's frame end is out of view).

Night chase, 10:00 pm (`side-night-chase.jpg`: stock lights off, ours red lights off, ours black
lights on):
1. Whole picture: our road and gravel are about half as bright as stock.
2. Sleeper back: red wall 63, 5, 2 against stock 69, 19, 18. Stock has a gray part that ours
   lacks (a reflection or a highlight).
3. Black truck with lights on: the tractor is a black outline against the lit road. Stacks,
   tanks, wall studs and the frame show; the paint does not.
4. Tanks: half as bright as stock, as the road is.

Cab at night (`side-night-cab.jpg`: stock, ours now, ours before):
1. Dashboard top and left pillar: within 4 delta E of stock (21, 19, 15 against 14, 13, 10;
   39, 36, 29 against 32, 28, 23). Before, both were black.
2. Screen between the gauges and the screen at right: stock shows amber trip figures and a map.
   Ours are black.
3. Small displays inside the speedometer and tachometer: stock has amber digits. Ours has none.
4. Gauge numerals: ours glow white, brighter than the stock truck's. Different truck, so not
   judged.
5. Steering wheel: ours is near black with no shading on the rim; stock's rim is a lit gray.
6. Road through the windshield: half as bright as stock.

Cab by day, wheel straight and at full right lock (`side-day-cab-wheel.jpg`):
1. Wheel: faces the driver in both, and turns about the column in both. Before
   (`before-day-cab-flat-wheel.png`) it lay flat.
2. Hood: ours is a pale pink with no highlights; stock is a deep glossy red.
3. Left mirror: black here (these stills are from the build before the mirror pass was merged).
4. Screens: dark in both; the stock engine was off in this pair.

### Not done, with what was found

- Dash computer main screen and license plates: done (2026-12-06), see "Dash screens and license
  plates" below. The GPS map screen is drawn since
  2026-12-06 ("GPS screen" below). The cruise icon and the warning group are not drawn.
- Stock pictures with lights on. The bridge has no input for the light switch (its buttons are
  `engine`, `parkingbrake`, the cameras, the blinkers and a few more), so stock low beams, the
  lit dashboard and vehicle flares are still unjudged.
- A stock W900, or our Peterbilt 389.

### Frame time

`play --spot barstow --script`, 60 s. All four runs print PLAY PASS for main and for this branch.
The GPU was shared with up to seven other jobs, so these numbers do not compare the two builds:

| Run | Build | Mean ms | Median | 99th percentile |
| --- | --- | --- | --- | --- |
| Day | main | 10.02 | 9.65 | 14.55 |
| Day | branch | 14.07 | 7.65 | 68.38 |
| Night, lights, trailer | main | 109.90 | 109.05 | 140.94 |
| Night, lights, trailer | branch | 5.72 | 5.69 | 8.83 |
| Night, second pair | main | 59.03 | 40.56 | 150.44 |
| Night, second pair | branch | 74.36 | 66.81 | 185.21 |

The one quiet run (branch, night, 5.72 ms) is under the 9.91 ms that main measured before the
mirror pass. A paired timing with the GPU free is owed; the owner's GPU limit on 2026-12-06
postponed it. The shader change adds one accumulator and one multiply per lamp in the lamp
loop and one term to the vehicle reflection.

## Dash screens and license plates (2026-12-06)

Code: `crates/wts-app/src/cpu_ui.rs` (CPU painter), `dash.rs`, `plates.rs`; hooks in `truck_model.rs`
and `play.rs`. Off switches: `OTS_DASH=0`, `OTS_PLATES=0`.

- Dash: the interior's `dashboard_path` (`/ui/dashboard/kenworth_w900.sii`, 400 by 230, y up) and
  `dashboard_drawable_size` (256 by 128) are read at run time, templates from
  `/ui/template/dashboard_text.kenworth_w900.sii`. The game's MSDF fonts are decoded on the CPU
  (median of r, g, b, edge at 0.5), painted 2x and reduced, then swapped into the screen material's
  texture with the new `Renderer::replace_texture` (the streaming swap path; at most 4 small
  uploads a second, only when a shown value changes). Page 7 (clock) is shown; `OTS_DASH_PAGE=1..7`.
- Live: gear, compass, clock (13:00 when there is no day clock), odometer and trip meter (distance
  since start). Fixed: outside temperature 70 F, engine hours 0. Not drawn: cruise icon, warning
  group. Which widget shows which quantity is guessed from widget names (the files do not say).
- Plates: model `/vehicle/truck/share/lp_proxy.pmd` (0.32 by 0.16 m quad, placeholder picture) at
  `f_lp` and the rear locator. Text from `/def/country/california/license_plates.sii` type `truck`
  (fixed seed, "FP51151"), background from `/material/ui/lp/california/`, font
  `/font/license_plate/california.font`. Text placement (centered, 46 percent character height) is a
  guess. The plate stands 2 cm off its locator.
- Rear plate gotcha: the chassis `r_lp` locator lies inside the rear bumper accessory, which hid the
  plate. The bumper model carries its own `r_lp`; the truck model registers it as `r_bumper:r_lp`
  and the plate prefers it, then `lp`, `r_lp`, `r_plate_l`.
- UI pictures are V-flipped: the screen mesh and the plate quad run V bottom up, so the painted
  pictures are flipped before upload.
- Not checked: night look of the screen, other states, trailer plates, other trucks,
  side-by-side with stock.

## GPS screen (2026-12-06)

The black block on the dash was the GPS screen. Its material binds the placeholder
`/vehicle/truck/share/gps.tobj`, which the game replaces at run time.

What the game's files ask for:

- The interior's `computers.sui` names the layout: `gps_path: "/ui/gps.sii"`.
- `/ui/gps.sii` is a 256 by 256 window with two groups.
  - Group 100, three layers: a background (`white.mat`, color `ff191919`); a picture over the
    whole window, `/material/ui/dashboard/bare_map.mat`, which is the game's live map (the
    file's own texture is a white placeholder); and the speed limit sign at left 7, right 47,
    top 148, bottom 108, with `look_template: txt.db_navi_spd`.
  - Group 200: one black picture that covers the screen.
- The sign's template is in `/ui/template/text.ats.sii`: `limit_sign.mat` stretched over the
  rectangle with the number in `/font/big.font` at 1.3, black, centered.

What is drawn (`crates/wts-app/src/gps.rs`, off with `OTS_GPS=0`):

- 2026-12-13: the map layer is on again (`gps::map_layer_on`) with the level-1 tilted camera (gps-map-draw.md G6).
  Not drawn: the job's route band (its width is unmeasured) and the amber of driven roads.

- Group 100 by layer. The map is painted on the CPU from the same road strips the route
  advisor's map uses: roads in the map style's road color, the job's route in the advisor's
  route color, `/material/ui/map/player.mat` in the middle, the truck's direction up. The
  camera is the advisor's level-1 tilted view (zoom uplift 220, pitch 40, road size factor 1.0), measured from a stock capture.
- The sign shows the limit of the last road under the truck (junction curves carry none), in
  mph for ATS and km/h for ETS2. Its picture is a distance field (`ui.sdf.rfx`), which the CPU
  painter now turns into a plain picture the way the overlay's shader shows it.
- The picture is painted again only when the truck has moved 1.5 m, turned, or the limit or
  route segment changed, and at most four times a second.
- Cost: 5.8 to 22.7 ms per repaint on the main thread (most 6 to 10), measured at Barstow with
  4,375 strips held and other sessions' jobs running. That breaks the rule that nothing blocks the main
  thread. The dash paint has the same fault and worker `ots-firstframe` is moving it to a job;
  the GPS paint should move with it.

Pictures: stock `A:/dev/wts-parity/look2-cab/barstow.game.png`, ours
`A:/dev/wts-parity/look2-cab/ours/interior.png` and `gps.png` (the screen alone); side by side
`A:/dev/wts-parity/look2-previews/cab-stock-ours.jpg` and `gps-stock-ours.jpg`.

Differences from stock, by position on the screen:

1. Whole screen: the tilt now matches stock (measured). Roads are solid in stock; ours draws some as dashes.
2. Arrow: stock has it about three quarters of the way down, so more road ahead shows. Ours
   is in the middle.
3. Middle: stock paints the junction ahead of the truck yellow. Ours draws a route line only
   while a job has a route; the scripted drive has none, so the line is unchecked in a picture.
3. Top right of the stock screen: small icons (a camera, the job's destination). Ours draws no
   icons.
4. Roads: stock draws roads grey and the ones driven amber; ours draws grey only. Width is within 3% of stock.
5. Group 200 (the black cover) is never shown. When the game shows it is not in the files;
   stock with the engine on shows the map.
6. The two cab pictures are different trucks at different places in the junction, so the
   dashboards around the screen cannot be compared pixel for pixel.

## Assumptions not yet checked against the game

- `camera_fov 70` is taken as the horizontal angle of a 4:3 picture, which gives 55.4 degrees
  vertical. The chase camera's 70 matched the game the same way.
- The steering wheel turns 900 degrees lock to lock, about the Y of the `steering_w` bone. The
  range has not been measured against the game; at full lock the stock wheel has turned about as
  far in the pair of pictures.
- The paint color is applied as a plain multiply.
- Reflections use the engine's sky in place of the game's `vehicle_reflection` cube map, so
  their color and brightness are ours.
- Lamp brightness (20 over the exposure) is picked by eye; the game's value is not known.
- Parking and low-beam lamps with key L were not checked in a picture from the front.

## Still missing

| What | Why |
| --- | --- |
| Paint job mask, flake, clear coat | `paint_job_mask` is not applied: mask textures are pieces of a larger sheet (`pjm_at_0x6144_size_2048x2048`) and the three mask colors do not fit the material record. Metallic paint (`flipflake`, `flip_color`, `flake_*`; the Scania showroom paint) has no public shader graph, so only its base color is drawn |
| License plates | not a short path: the plate text comes from templates in `def/country/<name>/license_plates.sii` and is drawn by the game's font renderer onto a background; only the `f_lp` and `r_lp` locators are read |
| Mirror-like chrome | reflections come from `env_vehicle`, not from a picture of the scene around the truck, and no normal maps (`tsnmap`) are applied: chrome shows sky over gray ground with no buildings, trees or the truck's own parts in it |
| Door windows, wipers | `windows_model` and `wiper_model` are animated models; not drawn |
| Lights | no headlight beam or light on the road, no glow or flare around a lit lamp, no turn signals; marker lamps on accessories light only where their material is `eut2.lamp` |
| Contact shadow | the truck casts no shadow on the ground |
| Mirrors | drawn since 2026-12-06 (`docs/mirrors.md`); the picture angle is set by eye, no stock picture at the same spot yet |
| Dashboard screen, GPS | drawn from the game's UI files; the GPS map is tilted like stock, with no amber driven roads, icons or destination mark |
| Gauge values | fuel, air, temperatures, oil and battery are fixed placeholders; turn signal and high-beam lamps are not driven; faces are not backlit |
| Trailer cables | the model looks for a `trlr_cables` locator; the chassis has `trlr_cables1` |
| Cabin suspension, `tire_shift`, fake shadow | not read |
| Driver, plates, the player's own accessories | the default set of the chassis is always used |

## Normal map UV set
The normal map of `tsnmapuv` effects reads the UV set named by mask nibble 6 (`Piece::uv_nmap`); `nmap_uv.rs` moves it into vertex UV1 (or UV2 when the paint mask uses `alternate_uvset`). No v flip.
