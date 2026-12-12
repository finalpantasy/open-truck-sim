# Time of day, night glow and headlights

First build and the map-light pass, both 2026-12-05; flares, vehicle lamp lights and the dashboard's own backlight strength, 2026-12-06 (section "Second pass"). `ots play` and `ots fly` take a clock. Without `--time` the picture is
the fixed 1:00 pm frame, unchanged from before this work.

## How to use it

```
ots play --spot barstow --time 23:00 --headlights
ots fly  --spot barstow --time 19:30
```

| Switch or key | What it does |
|---|---|
| `--time HH:MM` | Start the clock at that hour. The clock stands still until Y is pressed. |
| `--time-rate X` | Game hours per real second while the clock runs. Default 0.1. |
| `--headlights` | Start with the low beams on (`play` only). |
| T / G | Clock forward / back 30 minutes (`play`). The first press starts from 1:00 pm. |
| Y | Clock runs or stops (`play`). |
| L | Lights on or off (`play`): the lamp lenses (truck looks work) and the two beams together. |

`fly` takes `--time` only; it has no keys for the clock yet.

Code: `crates/wts-render/src/daylight.rs` (clock, sun, light per hour), `crates/wts-app/src/daynight.rs`
(switches, keys, beams), `crates/wts-app/src/maplights.rs` (map lights), `crates/wts-app/src/flares.rs` with `flare.vert` and `flare.frag` (flares, vehicle lamp lights), `draw.frag` and `sky.frag` (beams, glow, night sky). A dump tool prints
the light through a day: `cargo run --release -p wts-render --example climate -- day 60`.

## What is read from the game's files

All of it is read from the player's install at run time. Nothing is copied into the repo.

| Thing | File | Keys |
|---|---|---|
| Sun and ambient color, fog colors, fog start and density, sun disc color | `def/climate/default/nice.sii`, 34 `sun_profile` units by sun elevation, rising and setting apart | `diffuse`, `specular`, `ambient`, `fog_color`, `fog_color2`, `fog_offset`, `fog_density`, `fog_vgradient`, `sun_color` |
| Daytime exposure bounds | same | `min_scale`, `max_scale`, `target_gray` |
| Sun elevation where lamps switch on (5 degrees) | `def/env_data.sii` | `lamps_on_elevation` |
| Low beams: color, range 80 m, beam angle 65 degrees, aspect 2, reflector positions, turn of each beam | `def/vehicle/truck/<truck>/head_light/standard.sii` (halogen; the first file by name when a truck has no `standard.sii`) | `low_beam_color`, `low_beam_color_specular`, `low_beam_range`, `low_beam_angle`, `low_beam_aspect`, `reflectors_offset`, `reflectors_distance`, `low_beam_left_rot`, `low_beam_right_rot` |
| Map lights: color, range, cut range, cone angles | `unit/hookup/**.sii`, `light_source` units. A model names its lights in the hookup string of its `.pmg` locators (field layout from ConverterPIX `pmg_locator_t`) | `setup`, `diffuse_color`, `ambient_color`, `range`, `cut_range`, `inner_angle`, `outer_angle`, `type` |
| Flares: where, which model, size, facing, reach | same folder: `flare_lamp`, `flare_traffic_light` (the `flare.traffic.red*` ones), `flare_vehicle`, and `light_source` units that name a `model` | `model`, `dir_type`, `flare_inner_angle`, `flare_outer_angle`, `default_scale`, `scale_factor`, `scaling_start_distance`, `scaling_end_distance`, `visual_offset`, `fade_distance`, `fade_span`, `light_type` |
| Flare pictures | `model/flare/*.pmd` and their material | one or two flat rectangles, each with a texture rectangle and a vertex color; `luminance_night` |
| Vehicle lamp lights (tail, brake, marker, reverse) | the light a `flare_vehicle` unit includes | `setup` (candela, hue, saturation), `diffuse_color`, `range`, `inner_angle`, `outer_angle` |
| Dashboard backlight strength | the truck's `.lum` materials | `luminance_night` |

Check against the stock frames in the behavior spec: at 1:00 pm the sun and ambient colors are
within 4% of the measured ones, and at 11:00 pm the ambient color matches.

## What is approximated

1. **Sun path.** One fixed day: latitude 34.6, summer solstice, solar noon at 12:47. It is
   fitted so 1:00 pm gives the measured sun direction. The game's own sun path, the map's
   latitude and the date are not read. Sunset lands near 19:55; 19:30 has the sun 5 degrees up.
2. **Weather variant.** Each key holds 13 values, one per weather variant. We always take
   entry 5, the closest single fit to the measured 1:00 pm frame. The game blends variants
   over time.
3a. **Night sky (2026-12-12, render-d2):** the fitted night boost of the sky dome is removed (the stock sky shader has no night term; render-frame.md 9.8 N1); stock lamp falloff is inverse-square with a window (9.8 L1), not yet used by `fx_lamps.glsl` because the lumen-to-colour rule is unread (RQ-RD2-1). **Night exposure (2026-12-12).** The stock exposure rows put the night exposure near 38 (23:00 at Barstow, `run/render-d-night`), so every lamp stand-in fitted at 1.0 (map and vehicle lamp pools, beams, lamp fill) is now divided by the exposure used while it is dark (`daylight::night_unit`; no change by day or at dusk). Still open, no rule read: how a lamp file's lumens, range and cut range become the stock light record (falloff curve), the moon's position and phase (render-frame.md SH-4, sky-weather-complete M1), the 25 degree floor between -7 and 0 degrees (branch dusk-lum made dawn and dusk worse), the shader's per-pixel shadow of lamp light on leaves.
3. **Exposure.** The game adapts exposure to the picture with a histogram. By day we start
   from the value a scene lit by that hour's sun and sky would settle at and a light meter
   moves it inside the file's bounds with the picture (2026-12-06, `meter.rs`; two fitted
   numbers, see docs/parity-set.md "Exposure pass"); once dark, one fitted value (1.0), set so the lamp-lit road at the Barstow junction measures
   the same as the stock 11:00 pm picture.
   Dusk between the two is an interpolation with no stock picture behind it.
4. **Night light direction.** The directional light comes from the point opposite the sun,
   never lower than 8 degrees. The night diffuse color is the file's value over 4.5 (measured).
   There is no moon in the sky.
5. **Night sky.** Zenith tint and stars are our own: a hash star field and the file's sky color
   scaled to a fixed screen brightness. The game's sky and star textures are not used. Clouds
   are our noise layer and go black at night.
6. **Map lights.** Every `light_source` hookup on a model in the 3x3 sectors round the truck
   becomes a light; the nearest 64 to the truck reach the shader, the last fifth of them faded
   so the 65th does not pop. Ours, not the game's: full strength out to the cut range, then a
   smooth fade to zero at the range; a smooth cone edge between the outer and inner angle; the
   cone points down the locator's -Z axis; `#height:;target:` templates scale range and cut
   range together. Lumens and lux turn into scene units through one fitted factor (0.06). With
   it the lit road measures sRGB (51, 43, 24) against stock (53, 42, 18). No light casts a
   shadow, so lamps light the far side of walls and the inside of tree crowns. Model variants
   are ignored, so a light on a hidden part still shines. The directed part of lamp light is
   faded out within 8.5 ft of the camera to keep hard light off the cab interior. Since
   2026-12-06 the lamp's `ambient_color` is not faded; the 0.3 no-direction fill (`CAB_FILL`, fitted to a stock picture) was removed 2026-12-12 (RD3-S1b). Formerly: 0.3 of the light reached
   surfaces that near with no direction (`CAB_FILL` in `draw.frag`, fitted to the stock
   10:00 pm seat picture: dashboard top sRGB 21, 19, 15 against stock 14, 13, 10). A lamp head still glows in the surfaces
   within 1 ft to 3 ft of the light, at about a quarter of the first strength now that the flare is drawn over it. A small flat warm fill
   (stock lamp color times 0.015) stays in the ambient light. `fly` has no map lights.
7. **Glow.** Materials whose effect has `.lum`, or starts with `eut2.building`, add their own
   texture color where the texture alpha says so. `light.tex` and `lightmap.night` quads are
   drawn at night only, blended by brightness. Both strengths are 1.0, a guess; the file value
   that sets them (`aux[5]`) is not mapped to light units. `window.night` and lamp masks on world models are not done. On the truck and trailer, `.lum` materials follow the light
   switch, not the hour, which gives the dashboard its backlight. Its strength is the material's `luminance_night` times a fitted 0.35 (3.5 for the W900's gauges; it was a flat 1.0).
8. **Beams.** Two spot lights with an elliptical cone. The beam mask texture is not used; a
   smooth edge and a cut above the beam axis stand in for it. Falloff is `(1 - d/range)^2`.
   A quarter of the light reaches a surface at any angle, since plain cosine shading left the
   road near black. The three rotation numbers are taken as pitch, yaw, roll, which is a guess.
   Beam color is the file's times 0.6, fitted so beam-lit concrete does not clip. No shadows
   from the beams and no high beams.
9. **Night tone curve.** The stock night frame uses slightly different curve numbers and a
   low-light desaturation of 0.7. We keep the day curve.
10. **Flares.** A flare is drawn as its model's rectangles, turned to the camera, added to the
    finished picture after everything else, hidden by anything in front of it. Ours, not the
    game's: brightness is the vertex color times `luminance_night` times 0.18 at night and 0.05
    by day, in display units (fitted by eye to the stock 11:00 pm picture; the file's
    `luminance_output` is not used). Size is `default_scale` up close, growing to
    `default_scale` times `scale_factor` at the scaling end distance; a unit without scaling
    distances is `scale_factor` times its model. `dir_type: angle` uses the two flare angles as
    full angles; `wide` is taken as the front half-space and `narrow` as 70 degrees off the
    axis. The flare faces down its locator's -Z, as the lights do (checked on the W900: tail
    lamps face back, head lamps forward). At most 256 rectangles a frame, nearest first.
    Turn signals and high beams are drawn from `truck_lights.rs` (the arrows flash; hazards light both sides; `OTS_SIGNALS=hazard,high,steady` holds them for a picture). Blinking units and beacons are left out. Every signal shows its
    red flare, day and night; there are no phases.
11. **Vehicle lamp lights.** Each lit tail, brake, marker and reverse lamp of the truck and
    trailer is a light: the unit's candela, hue and saturation, cone angles and range. Ours:
    candela to scene units by the map lights' factor (0.06), inverse-square falloff capped
    inside 0.25 m, a fade to zero over the last 40% of the range. The 16 strongest at the
    camera are used and take lamp slots ahead of the map's lights. They are on by day too. No
    shadows; `state_change_duration` (the lamp's fade in and out) is not used.

## Pictures

Kept outside the repo in `A:/dev/wts-parity/daynight/` (they show game content):

| File | What |
|---|---|
| `ours-1200-chase.png` | Barstow junction, 12:00 |
| `ours-1930-chase.png` | 19:30, sun 5 degrees up |
| `ours-2300-headlights-chase.png`, `ours-2300-headlights-interior.png` | 23:00, low beams on |
| `ours-2300-lamps-chase.png`, `ours-2300-lamps-chase-brake.png`, `ours-2300-lamps-interior.png` | 23:00 after the map-light pass, low beams on, trailer coupled in the chase shots |
| `triptych-2300-lights-off.png`, `triptych-2300-lights-on.png` | Before the map-light pass, after it, stock; interior camera at the junction. Stock has its lights off in both. |
| `ours-2200-pass2-before-*.png`, `ours-2200-pass2-after-*.png` (`chase`, `interior`, `chase-brake`) | Second pass, 22:00, low beams on, trailer coupled: the build before it and after it, same scripted drive, same moments |
| `pass2-signals-before-after.jpg`, `pass2-dash-before-after.jpg` | Crops of the interior pair: the junction's signals and lamps, the dashboard (before on top) |
| `ours-1300-pass2-chase-brake.png` | Second pass by day, braking |
| `stock-2300-interior.png` | Stock game, same junction, 11:00 pm, interior camera, lights off, 1280x720 with the HUD. Taken earlier today for the frame capture. |

A fresh stock capture with the low beams on could not be taken: `rw-run` exited after 2.5 s
with code 53 twice, and Steam was not running on the PC. So no stock picture shows a beam.

### Our pictures, defects by position

- 12:00: right-hand tree (x 0.75 to 0.9, upper half) has blocky black holes in its crown. Sky is
  a flat blue with our noise clouds. Both were there before this work.
- 19:30: the sky stays a mid blue with pale yellow clouds; there is no orange band at the
  horizon and no sun glow in view. The road is very dark against bright buildings (center
  right), so the exposure is probably too low for the ground or too high for the walls.
  Long shadows cross the road from the left; their far ends are soft blobs.
- 23:00 chase, after the map-light pass: the drive-in restaurant (x 0.47 to 0.58, y 0.34 to
  0.42) is close to white, far brighter than anything in the stock picture. The trailer's tail
  and marker lamps are red dots a few pixels wide (x 0.29 to 0.36, y 0.72); stock draws a flare
  round each. The left half of the junction (x 0 to 0.3, y 0.45 to 0.7) is near black between
  two pools. Signal heads show all red lamps lit and each lights its own housing red; the right-hand
  signal (x 0.89 to 1.0, y 0.33) throws a red streak along its mast arm.
- 23:00 chase, braking: the trailer is a black shape standing on brightly lit concrete (x 0.18
  to 0.52, y 0.45 to 0.7); the lamp behind it lights the ground and not the trailer side facing
  the camera, and nothing casts a shadow. Brake lamps are two red dots (x 0.5, y 0.56). A
  building at x 0.57 to 0.78, y 0.41 to 0.5 is a flat black box. The concrete is pale gray
  where stock lamp light is orange.
- 23:00 interior: the hood (x 0.45 to 0.62, y 0.57 to 0.62) is lit cream by the lamp above and
  by the beams; the stock hood stays dim. Trees and fence at right (x 0.72 to 1.0, y 0.3 to
  0.65) are lit green from inside their crowns. The gauges are readable but dim; the two
  placeholder panels (dashboard, GPS) glow with them. The mini-map clock reads a morning hour
  at 23:00 (another work stream).

### Night against stock, differences by position

Lights off in both (`triptych-2300-lights-off.png`). Different truck (stock: red hood) and the
stock camera sits a little lower. Measured with `ots regions` on matching surfaces:

| Surface | Stock sRGB | Ours sRGB | Delta E |
|---|---|---|---|
| Lamp-lit road, near | 53, 42, 18 | 51, 43, 24 | 4.0 |
| Gravel, left | 51, 33, 13 | 78, 59, 36 | 12.0 |
| Far side of the junction | 5, 4, 2 | 8, 7, 3 | 1.3 |
| Trees, right | 6, 5, 3 | 21, 23, 17 | 7.0 |
| Sky | 2, 2, 2 | 1, 1, 0 | 0.4 |

1. Road, lower center: both now show warm pools with lane lines and arrows readable to the
   junction. Ours is less orange (blue 24 against 18).
2. Left roadside (x 0.05 to 0.25, y 0.5 to 0.65): our gravel is about twice as bright as stock
   and paler. Stock shows a lit flowering bush there; ours shows none.
3. Hood (x 0.45 to 0.62, y 0.58): ours is lit cream by the lamp overhead; the stock hood is a
   dim dark red. Different paint, but ours is also far brighter.
4. Trees and fence, right (x 0.72 to 1.0, y 0.3 to 0.65): ours are green and three to four
   times brighter than stock, where they are near black. No shadows, so the lamp lights every leaf.
5. Far side of the junction (x 0.5 to 0.6, y 0.46): stock shows a row of bright yellow chevron
   boards. Ours shows none.
6. Left of center (x 0.38 to 0.42, y 0.33 and 0.46): stock has parked vehicles with lights on.
   Ours has none. Our lamp heads there are small glows without a flare.
7. Signal heads, center (x 0.52 to 0.57, y 0.38): both show red. Stock lamps are small points;
   ours also tint the housing and the mast arm red.
8. Signs, right (x 0.67 to 0.85, y 0.3 to 0.4): the stock round sign is a dim dark red and the
   tall pylon is bright. Our round sign and the green one under it glow whiter than stock.
9. Buildings, right (x 0.63 to 0.8, y 0.4 to 0.5): stock walls are near black with small warm
   lit patches. Ours are lit evenly brown by the nearest lamp.
10. Sky: both near black. The stock mirror shows a navy band near the horizon; ours has none.
11. Cab: both are dark silhouettes with lights off. With lights on ours shows dim gauges; there
    is no stock picture of a lit dashboard to compare.

Frame time, 20 s scripted run, GPU to itself, mean: day 1.29 ms before and 1.31 ms after; night
with beams and trailer 1.42 ms before and 1.77 ms after (GPU 1.22 to 1.55 ms). The 64 lights
cost about 0.35 ms at night at 1920x1080 and nothing by day.

## Second pass (2026-12-06): flares, lamp lights, dashboard

What changed, against the six faults of the first pass:

| Fault | Now |
|---|---|
| Trailer tail lamps were dots | Each tail, brake and marker lamp has its flare and throws its own light. Braking lays a red patch on the road behind the trailer. |
| Red signal glow smeared along the mast arms | The made-up red light at each signal is gone. A signal shows its red flare, and only to a camera in front of it. |
| Signal lamps flat discs, dark by day | The flare is drawn by day too (weaker). The lens itself is unchanged: its texture, lit by the scene. |
| Street lamps cast no light on the road | They did (first pass); the lamp head now carries the game's flare instead of a hard bright block. |
| Dash backlight faint | 3.5 times stronger, from `luminance_night`. |
| Tractor nearly unlit | Its marker and tail lamps now show and light the body within their 2 to 3 m range. The body is otherwise lit by street lamps and ambient only, as before. |

### Second-pass pictures, defects by position

- Chase, after (`ours-2200-pass2-after-chase.png`): the two signal heads on the right mast (x
  0.64 to 0.71, y 0.32) are flat dark-red squares with next to no flare, since they face
  across the camera. The heads on the left mast (x 0.36 to 0.43, y 0.32) are near black. The
  tail lamps (x 0.29 to 0.36, y 0.72) are small glows about one lamp wide; the top marker row (x
  0.31 to 0.37, y 0.57) the same. The trailer casts no shadow under the lamp at x 0.45, y 0.24.
  The restaurant (x 0.47 to 0.58, y 0.34 to 0.42) is still close to white. The tractor (x 0.50
  to 0.52, y 0.56) is hidden behind the trailer and dark where it shows.
- Interior, after (`ours-2200-pass2-after-interior.png`): the center of the dashboard (x 0.38
  to 0.60, y 0.73 to 0.90) is black; no speedometer or tachometer face shows there in either
  picture of the pair, while a run on a straight road showed them (cause not looked into; the
  cab instruments are another work stream). The right-hand gauges (x 0.63 to 0.74, y 0.78 to
  0.87) are bright white, perhaps brighter than stock; no stock picture of a lit dashboard
  exists. The lamp flares up the road (x 0.38 to 0.64, y 0.36 to 0.44) are round warm glows of
  much the same size whatever the distance. The hood is still lit cream.
- Braking (`ours-2200-pass2-after-chase-brake.png`): the brake flares are two bright points
  with a small glow; the red patch on the road is strongest right under the bumper. The
  trailer side is still a black shape.
- Day, braking (`ours-1300-pass2-chase-brake.png`): the brake flares show as a pale red glow
  on the truck's rear frame (x 0.50, y 0.60); no signal head is near enough in this shot to
  judge the day flare of a signal.

### Against stock

The only stock night picture is still `stock-2300-interior.png` (lights off, 11:00 pm). No
new picture was taken at its camera, so this is by eye across two cameras: stock signals are
small red points with a faint glow, and so are ours now; stock lamp heads are small glows, ours
are of that order and a little larger. There is no stock picture with lights on, so flare
size and brightness of vehicle lamps, the brake patch on the road and the dashboard are
unchecked against the game.

### Frame time

`play --spot barstow --script --time 22:00 --headlights --trailer`, 60 s, GPU to itself (other
workers' builds were running on the CPU), 1920x1080:

| Build | Mean | Median | 99th | GPU mean | Result |
|---|---|---|---|---|---|
| Before the pass | 10.40 ms | 9.50 | 18.52 | 5.26 ms | PLAY PASS |
| After | 9.04 ms | 8.92 | 18.45 | 4.58 ms | PLAY PASS |
| After, main merged | 8.84 ms | 7.97 | 14.88 | 5.89 ms | PLAY PASS |

The spread between runs of one build is larger than any cost of the pass, so the pass shows no
measurable cost here. With the GPU shared the same check ran at 6 fps and failed ("the truck
moved only 99 m"): the scripted drive needs a frame rate.

## Next

- A stock capture at night with low beams on, at the compare camera, and ours at the same
  camera: flare size and brightness, the brake patch and the dashboard all wait on it.
- Signal phases: flares and lenses that follow the traffic module's signal state (with
  `--traffic` a green lens can sit under a red flare today).
- Blinking flares, beacons, turn signals, high beams; the lamp's fade in and out.
- Flare size with distance: lamp flares far up the road read as large as near ones.
- Shadows or at least a facing test from the lamp for the 2 or 3 nearest lights, to stop light
  inside tree crowns and behind walls.
- Lamp masks on world models (chevron boards) and `window.night`.
- Model variants on map models, so lights and flares of hidden parts stay off (vehicle lamps
  already follow the variant).
- Exposure by night and at dusk from the picture (the day meter is in; night keeps its fitted
  value and dusk its interpolation).
- Map lights and flares in `fly`.
