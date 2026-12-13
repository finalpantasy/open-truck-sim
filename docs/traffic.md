# Traffic lights and AI traffic

Status 2026-12-06: second pass (section "Second pass" below: the player as an obstacle, straight
stops at signals, frame time). Status 2026-12-05: first version. Traffic lights run their cycles and show the lit lamp. A pool of
the game's own AI cars and trucks follows lanes near the player. Nothing here has been measured
against the stock game yet; the section "No stock comparison" lists what that leaves open.

Code: `crates/wts-traffic` (data and simulation, no drawing), `crates/wts-app/src/traffic.rs`
(models, drawing, pictures), `crates/wts-render/src/movers.rs` (a second set of moving instances),
seven marked hook lines in `crates/wts-app/src/play.rs`.

## How to run

```
ots play --spot barstow --script --hidden --mute --traffic --shots DIR
ots play --at -95835.5,22.2,12294.6 --script --hidden --mute --traffic --trailer --traffic-park 0 --seconds 150 --shots DIR
                                              the truck stands in a lane before the Barstow signal; fails if no queue forms or a vehicle drives into it
wts-traffic run --at X,Y,Z --heading DEG [--held 1]   a standing tractor and trailer; --held lists vehicles standing at red and how much the lane turns under them
wts-traffic lane EDGE                         one lane of the graph: points and neighbours
wts-traffic signals --at X,Z [--radius M]     signals near a spot: program, head model, lenses, guarded lanes
wts-traffic vehicles                          the AI vehicle definitions
wts-traffic run --at X,Y,Z [--seconds S]      (without --heading the standing player snaps onto the nearest main lane and blocks it; vs-stock passes --heading 0) the simulation without a picture: counts and time per step
```

Visible interactive play enables traffic by default, including career play. Use `--no-traffic` to
turn it off, or `--traffic` to turn it on explicitly. Scripted and hidden runs leave it off unless
`--traffic` is given, so tests, benchmarks, captures and diagnostics stay repeatable. The two
switches cannot be used together. `--traffic-park` requires both `--script` and active traffic.

When traffic is enabled by default, a traffic-only setup error is reported and play continues
without AI vehicles or lit signals. Explicit `--traffic` returns the setup error instead.

A scripted run with `--traffic` saves four more pictures when it finds vehicles standing in a row at
a red light: `traffic-red.png`, `traffic-red-head.png`, and the same two views once the row drives
(`traffic-green.png`, `traffic-green-head.png`). They use their own camera for three frames; the
truck's camera and streaming are not touched.

## What is read from the game

All of it is read from the player's install at run time. Format sources: SCS modding wiki (map
format, prefab descriptor, unit files), ConverterPIX and ts-map for the descriptor layout.

| Data | File | Used for |
|---|---|---|
| Signal positions, ids, four intervals, cycle delay, profile token | prefab descriptor (`.ppd`), semaphore records | where the heads are, fallback timing |
| Signal programs | `def/world/semaphore_profile*.sii` (`tr_semaphore_profile`: `interval[]`, `cycle[]`, `model[]`, `type[]`, `inherited`) | green, yellow, red, red-yellow seconds and the cycle offset |
| Which lane a signal guards | lane graph (`wts-nav`), `Edge::semaphore` | stop points |
| Head model and its lamp piece | `/model/sign/traffic_light/*.pmd`, material effect containing `lamp` | lens positions, direction and size |
| AI vehicles | `def/vehicle/traffic_storage_car.sii`, `traffic_storage_truck.*.sii`, the accessory files they name | chassis and wheel models, variant, look, paint colours, `max_speed` |
| `stop` rule | `def/world/traffic_rules.sii` | seconds to stand and standing speed at stop lines |
| Speed limits | lane graph (`speed_kph`, `truck_kph`) | cruise speed |

Two findings that correct earlier notes:

- The number a prefab lane carries for its signal is the signal's **id**, not its index in the
  descriptor's semaphore table. A lane at the Barstow T-junction names 9 in a table of 8.
- The sii reader drops array indices, so a count line such as `cycle: 20` shows up as an extra first
  value. `signals.rs` skips it; `WorldDefs::semaphore_pmd` does not (see follow-ups).

## Signals

- A signal's program is the profile's four intervals. If the profile gives none, the descriptor
  record's intervals are used.
- Phase: `(t + cycle) mod total`, with every junction starting at world time 0. This is the only sign
  for which the crossing directions of profile `base_left3` (Barstow, 68 s cycle) are never green
  together.
- The lit lamp is a disc in a glowing material (`MAT_LAMP`: drawn in its colour as it is, with no
  sun, shadow, fog or tone curve), placed 2 cm in front of the foremost point of the head's own lens.
- Lenses are found from the head model: connected groups of the lamp piece, taken as columns of
  three, coloured red, yellow, green from the top. Groups that are not a column of three are left
  dark and counted (`odd_groups`).
- Signals are read 2,500 m around the player. A background job reads a new set once the player is
  1,500 m from the centre of the current one.

## Vehicles

- Pool of 32 slots; 24 are kept on the road. A slot has one fixed model and paint colour: 8 car
  models spread over the car list, and every fifth slot one of 2 trucks (tractor only).
- Spawn on a lane of the drivable network 150 to 450 m from the player (40 m during the first two
  seconds so a run starts populated), never within 25 m of another vehicle. Taken out beyond 500 m,
  at a dead end, or after standing 150 s.
- Each vehicle plans eight lane segments ahead and takes a random continuation at junctions. No lane
  changes, no overtaking, no reaction to a collision.
- Speed: the lane's limit (truck limit for trucks), the vehicle's `max_speed`, and a bend limit of
  2.0 m/s² sideways.
- Following: the Intelligent Driver Model with a 2.5 m standing gap, 1.5 s headway, 2.5 m/s²
  comfortable braking and 8 m/s² at most. The obstacle ahead is the nearest of: a vehicle on the
  planned path, a vehicle about to merge into it, the player's truck and trailer (see "Second pass"), a
  signal showing red or yellow (stop point 1 m before the guarded curve starts), a `stop` rule not
  yet served, and a dead end.
- Height comes from the lane's centre line, not from the ground mesh.

## Second pass (2026-12-06)

### The player's truck and trailer

- The player is two rectangles on the ground, tractor and trailer (2.6 m wide), each with its own
  position and direction, so a jackknifed or uncoupled trailer is still in the way. The first
  version used three points on the tractor's axis and did not know the trailer.
- A lane is blocked where its centre line enters a rectangle widened by the vehicle's half width
  plus 0.3 m. Within 30 m the vehicle's own rectangle is also laid along its lane every 1.5 m and
  tested against the player's, because in a bend the corners swing wider than the centre line.
- The vehicle then follows the player as it follows any vehicle (2.5 m standing gap). Vehicles
  that stand behind a vehicle held by the player count as queued too.
- New vehicles never appear faster than comfortable braking stops them 15 m short of the player or
  of the nearest vehicle. Before this a vehicle could appear at speed 20 m behind a standing queue
  and overlap its last car (-0.15 m in one run).
- Contact is measured on its own, not taken from the following rule: every step each vehicle's
  rectangle is tested against the player's two. `drove into the parked player` counts new overlaps
  after the player has stood for 2 s; a scripted run fails on the first one.
- The trailer's ends are taken from the first frame (tail from `TrailerDraw::reach`, nose 2.2 m
  ahead of the tractor's last axle), because the trailer's own box is not handed to `traffic.rs`.

### Straight stops at signals

- Cause of the car standing at an angle: the stop point was the start of the guarded curve, and in
  some prefabs a short lane piece before it already bends (lanes fan out inside the junction). At
  the Barstow junctions these pieces turn up to 13 degrees under a stopped car.
- Now the vehicle stops at the latest lane start of that prefab behind which the lane runs straight
  for its own length (no piece turned more than 2.5 degrees). A vehicle already past that point
  has entered the junction and drives on.
- The body lies along the line through two points of its path 2.8 m apart, not along the lane's
  direction at one point.
- Left: the ramp lane 227160 into the junction at -95880, 12286 is itself a bend (7 degrees over
  4.8 m); vehicles stand along it, which is the road's own shape.

### Measured (2026-12-06)

| What | Value |
|---|---|
| Parked run (command above, 150 s) | `PLAY PASS`: 2 vehicles stood behind the trailer, 0 overlaps with the player |
| Headless, truck parked at three spots, 1,200 s each | 8, 6 and 11 vehicles queued at most; 0 drove into it; smallest gap between vehicles 2.25 m |
| Vehicles standing at red on a bending lane piece, headless 600 s | before 2 lane pieces (10 and 13 degrees); after none (only the ramp bend above) |
| `just drive-check "--traffic"` | `PLAY PASS`, smallest gap 2.30 m |
| Step time | 17 us headless, 64 us in the app (workers at low priority) |

Frame time, 60 s Barstow run with `--exclusive-gpu` (other chats' builds still load the CPU):

| Build | Without `--traffic` | With `--traffic` |
|---|---|---|
| Before (main 6d2c240) | mean 4.81 ms (208 fps), 99.9th 12.65, worst 17.36 ms | mean 5.63 ms (178 fps), 99.9th 19.94, worst 36.66 ms |
| After (this branch, main merged) | mean 5.38 ms (186 fps), 99.9th 13.63, worst 44.81 ms | mean 3.76 ms (266 fps), 99.9th 7.84, worst 16.63 ms |

- The reported 242 ms worst frame and 93 fps were GPU sharing, not traffic. The same build on the
  shared queue gave worst frames of 296 ms with traffic and 350 ms without, and 5 to 119 fps
  depending on what else ran.
- Run to run the mean moves by more than traffic costs (the "after" run with traffic is faster
  than the one without), so the cost of 24 vehicles is under what these runs can resolve.
- `traffic.rs` now lists the frames over 30 ms at the end of a run and marks the ones taken with
  the traffic pictures' camera: 0 such frames in the exclusive run.
- The step already ran as a job. Nothing in the step or the frame allocates; what is left is the
  boxed closure `wts-jobs` makes for every job (30 per second), which is that crate's design.

### Defects in the pictures of the parked run

`traffic-queue.png`, `traffic-queue-top.png`:

1. Centre: a red SUV stands in the free lane beside the queued truck. The trailer's side is about
   0.5 m from where the SUV's side would pass (narrow ramp lanes, trailer straight on a bend), and
   the 0.3 m room plus the 0.2 m margin of the swept test block it. A stock car would probably pass.
2. Centre: the queued AI truck is a tractor without a trailer.
3. Right: a sign panel is plain green (world, not traffic).
4. Top view, lower left: a pale blue wedge where ground is missing (world).

`traffic-red.png` (junction at -95812, 12539): the three standing vehicles are straight in their
lanes. The first one's nose is on the painted stop line and a black SUV in the left lane stands
about 3 m past it: stop points still come from the lane data, not from the painted line.

## Threads and memory

- The step runs as one job at a time (`traffic step`, frame-critical class), 30 steps per second,
  at most four steps per job. The frame hands the player's state over and reads the two latest
  pose sets under one short lock, then draws between them.
- No allocation per step or per frame in our code. Starting a job boxes its closure, as every job
  in `wts-jobs` does (30 per second).
- Tracy zones: `traffic job`, `traffic step`, `traffic candidates`, `traffic frame`, `traffic signals build`.

## Measured (Barstow, 60 s scripted run, 2026-12-05)

| What | Value |
|---|---|
| Result | `PLAY PASS` with and without `--traffic` |
| Vehicles | 24 at once (pool 32); 64 spawned, 40 taken out as far, 0 stuck |
| Most standing at a signal | 7 |
| Smallest bumper gap | 2.43 m; 0.21 m in a later run at 14 fps under load (no overlap; which pair it was is not known) |
| Step time | 1,799 steps, 39 µs mean per step; slowest job 231 µs (1,310 µs in an earlier run under load) |
| Headless, 180 s | 5,400 steps, 14.8 µs mean, 86.9 µs worst |
| Signals | 137 with 357 lenses in 2,500 m, read in 0.02 s |
| Start-up | 10 vehicle models, 22 meshes, 84 materials, 41 textures (12 MiB), read and cooked in 0.09 s |
| Truck without `--traffic` | same as before: top speed 21.7 mph, 169 m from the start |

Frame time with traffic was not measured. Two runs minutes apart gave 12.1 ms (no traffic) and
2.7 ms (traffic) because other workers were using the GPU; it needs a pair of runs with the GPU free.

## Visible defects (pictures of the 60 s run)

`traffic-red.png` and `traffic-green.png` (view along the queue):

1. Lower left and middle distance: large flat light-blue areas where ground is missing. They are in
   the world without traffic too.
2. Centre: the stopped truck and the left car stand with their noses on or just past the stop line.
   The stop point is taken from where the junction's curve starts, not from the painted line.
3. Centre right: a white Jeep stands across the nose of the blue truck while it turns right. Bodies
   are points on a path, so a turning car's tail swings through the lane behind it.
4. Centre: only two lanes with two vehicles each; a "row" is short because 24 vehicles are spread
   over 450 m.
5. The blue truck is a tractor without a trailer.
6. Far heads, centre and right: the lit lamps are a few pixels wide at 60 m and have no halo.

`traffic-red-head.png` and `traffic-green-head.png` (head close-up): the lit lamp is a flat,
evenly coloured disc; the stock lamp has a lens pattern and a bloom.

`chase.png`:

7. Left of the truck: the silver car's windows are flat black, with no see-through and no reflection.
8. Lower left corner: a beige car is cut by the camera; it drives through the space behind the
   player's truck with no reaction (no collisions).
9. Upper left head (left-turn signal): the red disc covers part of the arrow-shaped lens; arrow
   lenses are lit as full discs.
10. The player's truck crosses on red: the autopilot does not read signals.

Not seen in these pictures but known: vehicles appear and vanish in view (no fade, no check of the
camera's direction), wheels do not steer, no brake or turn lamps, no shadows were checked at night.

## No stock comparison

None of these has a stock measurement; all are our own choices:

- signal phase (which sign the `cycle` offset takes) and the common start time of all junctions;
- lens colour by position in the head (top red, bottom green), and arrow heads;
- the stop point at a signal and at a stop line;
- acceleration, braking, headway and standing gap of AI vehicles (IDM numbers above);
- bend speed;
- spawn and despawn distances, density, the mix of models and the choice of colour;
- route choice at junctions (uniform random here);
- right of way where no signal guards a lane (not modelled: only "do not merge into a vehicle");
- behaviour toward the player (follows it as any vehicle, never honks or steers around).

How to measure them: `rw-runner` with the stock game at the Barstow T-junction, telemetry of the
player parked beside the junction, and a video of one full cycle for the signal timing.

## Follow-ups

- `WorldDefs::semaphore_pmd` picks `model[id]` and is off by one for profiles that carry a
  `model: N` count line. Fixing it changes cooked sectors, so the sector cache must be dropped.
- Profile `model_offset[]` is ignored.
- AI vehicles use the plain material reading. The glass, paint and lamp shading that the truck-looks
  work added lives inside `truck_model.rs`; move it to a shared function and use it here.
- AI trucks need trailers; cars need see-through glass and lamps (the truck-looks work has both for
  the player's truck).
- Stop at the painted stop line; give way at unsignalled junctions.
- The new signal set after 1,500 m of driving was not exercised by the 60 s run (the truck moves
  170 m); check it on a longer drive.

## Night run (2026-12-05, after the day/night merge)

`just drive-check "--traffic --trailer --time 23:00 --headlights"` prints `PLAY PASS`: 24 vehicles,
25.7 µs per step, smallest gap 2.48 m. The lit lamps show at night because `MAT_LAMP` (bit 64) skips
the sun, fog and tone curve. `MAT_GLOW` (16) and `MAT_LIGHT` (32) belong to the day/night work.

Defects in the night pictures:

1. `traffic-green-head.png`, centre: the green disc is flat and full bright with no halo, and it
   throws no light on the head's housing, which is black around it.
2. `traffic-red.png`, centre distance: the two red lamps are 4 pixels wide with no bloom; the stock
   game shows a glow many times the lens size at night.
3. `traffic-red.png`, centre: the standing AI vehicles have no head or tail lamps and are close to
   invisible; the player's truck is a dark box too.
4. `traffic-red.png`, upper left mast: the heads seen from behind are black on a black sky.

## Third pass: free-lane clearance and curved-start trailer alignment (2026-12-06)

Branch `gemini/traffic-lane`.

### Cause of the car stopped in the free lane beside the Barstow trailer

At the parked Barstow spot (`-95835.5, 22.2, 12294.6`), two issues combined to block vehicles in the adjacent free lane (`edge 227027 -> 227160`, `lane 1`):

1. **Curved-start trailer encroachment**: `lane_pose` snaps the tractor onto curved ramp `edge 227159` (`lane 0`, forward chord `-0.862, -0.507`), while straight approach `edge 227026` (`lane 0`) behind it runs `-0.789, -0.614` (~7.5 deg angle). `Hitch::start` previously attached the 18.3 m trailer strictly inline behind the tractor, swinging its rear centerline to within `2.336 m` of `lane 1`'s centerline — leaving negative clearance against wide vehicles (`1.30` m trailer half-width + `1.03..1.08` m car mesh half-width / `1.40` m truck half-width).
2. **Coarse swept test and wide `SIDE_ROOM`**: `crates/wts-traffic/src/sim.rs` used `SIDE_ROOM = 0.3` m on both `part.enters` and a `1.5 m` stepped `sweep` (`+0.2` m lateral margin) and took `enters.min(swept)`, so the coarser centerline `enters` check could also trigger even when the vehicle's oriented rectangle cleared on gentle curves.

### Changes

- `crates/wts-app/src/trailer_model.rs` (`lane_start_orientation`, `Hitch::with_initial_orientation`, hook in `play.rs`): road starts walk backward along the tractor's lane and predecessor `CONTINUE` edges (`fifth_wheel_z + 10.5 m`) and spawn the trailer aligned with its lane (`9.0 deg` articulation at `-95835.5, 22.2, 12294.6`, clamped at `25 deg`). Yard job starts keep `None`.
- `crates/wts-app/src/traffic.rs`: compute `trailer_ends` relative to the fifth-wheel vector so articulated start poses track front/back accurately.
- `crates/wts-traffic/src/sim.rs`: reduced `SIDE_ROOM` to `0.05` m, refined `SWEEP_STEP = 0.5` m up to `SWEEP = 35.0` m in `sweep_part`, and made `player_along` trust the oriented-box `sweep_part` check within `SWEEP` (keeping `enters` only for early braking beyond `SWEEP - 2.0` m). Added unit tests (`free_adjacent_lane_passes_beside_trailer`, `blocked_lane_stops_behind_trailer_without_overlap`, `encroaching_curve_stops_before_corner_clip`).
- `crates/wts-traffic/src/main.rs`: added `--snap`, `--real`, and `--queued` diagnostic flags matching `ots play`'s model bounds and curved-start trailer alignment.

### Measured (2026-12-06, GPU `SPIRA_GPU_SLOTS=1`, `--vsync`)

Note: `spira-tool` terminates any single command at `600 s` wall time (`exceeded 600s` during a `--seconds 600 --route-follow` attempt that also struck the Barstow fence at `route lane 1`), so the continuous `--vsync` drives ran for `570 s` (`~570.8 s` wall time).

| Run | Result | Traffic counts | Player interaction |
|---|---|---|---|
| Headless `-95835.5,22.2,12294.6 --snap --real` (`45 s`) | Clear | `spawned 44`, `stuck 0`, `min_gap 2.25 m` | `slot 19` (`hw=1.40` truck on free `lane 1`) passed at `8.74 m/s`; `lane 0` queued `2` |
| Parked Barstow `--traffic --trailer --traffic-park 0` (`150 s`, `--vsync`) | `PLAY PASS` | `spawned 86`, `far 62`, `end 0`, `stuck 0`, `min_gap 2.25 m`, `0` missing assets | `most behind 2`, `smallest room 2.50 m`, `touches 0`, `drove_into_player 0` |
| Barstow drive `--traffic --trailer` (`570 s`, `6,756 m`, `--vsync`) | `PLAY FAIL` (`kingpin 0.168 m` on `t 48.2 s` I-15 ramp kerb) | `spawned 372`, `far 343`, `end 5`, `stuck 0`, `min_gap 2.25 m`, `4` signal reloads | `most behind 3`, `smallest room 2.50 m`, `touches 1` (moving), `drove_into_player 0` |
| Barstow drive `--traffic` (`570 s`, `6,769 m`, `--vsync`) | `PLAY PASS` (`0` models/textures missing, `2` materials in outer desert sectors) | `spawned 372`, `far 342`, `end 6`, `stuck 0`, `min_gap 0.26 m`, `4` signal reloads | `most behind 2`, `smallest room 2.50 m`, `touches 1` (moving), `drove_into_player 0` |

### Visible defects (pictures under `A:/dev/wts-parity/gemini-traffic-lane/`)

1. `parked-traffic-queue-1280.jpg`, left foreground: utility pole directly blocks the left ~25% of the queue camera view.
2. `parked-traffic-queue-top-1280.jpg`, center & `run570s-chase-1280.jpg`, middle-left: `lane 0` queues behind the trailer (`2` vehicles) while the adjacent free `lane 1` is unobstructed and vehicles pass cleanly alongside on I-15; minor blue road-edge slivers remain on the desert shoulder (`parked-traffic-queue-top-1280.jpg` center-left, `run570s-chase-1280.jpg` center-right).
3. `parked-traffic-queue-side-1280.jpg`, foreground left-center: heavy pixel-aliased dark desert shrub silhouette obscures the lower road edge.
4. `run570s-chase-1280.jpg`, top-left: lines 2-4 of the help strip have low contrast over bright sky.
5. `run10m-traffic-red-1280.jpg` / `run570s-traffic-red-1280.jpg`, center-upper: distant red signal lenses lack bloom; near overhead signal housings read black from behind.

## Overlaps and right-of-way deadlocks (traffic-c2, 2026-12-12)
Reads in `A:/dev/wts-re/specs/traffic-complete.md` 22.12. The 300 s `ots play --traffic` overlap was a new vehicle created inside one that had just crossed into the next lane (stock 6.6 searches the only next lane; stock 9.3 removes a vehicle younger than 0.5 s that touches another); the junction wait query decides each pair once, so a tied pair no longer holds both (118 s hold, stuck removals before); a vehicle already on the next lane while inside a slot stays a participant; empty `color[]` takes `def/car_colors.sii` (TQ-5). A `traffic overlap:` line names both vehicles when two vehicles of 0.5 s or more overlap.

Reads in `A:/dev/wts-re/specs/traffic-complete.md` 22.13 (traffic-c3): a pair is decided with the participant of the earlier lane group as A (not the lower vehicle id; group list order unread, curve order stands in); stock has no clause for a stopped winner beyond 22.5 step 4 (already implemented); car paint index is round((n - 1) r) with the vehicle's own r (`vehicles::paint_index`; still one fixed paint per pool slot).

## Stand times at the Barstow junctions (traffic-c4, 2026-12-12)
Spec `traffic-complete.md` 22.14. Near both junctions (40 m) stock and ours show no stand of 1 s or more; the signals 80 to 135 m west hold vehicles 5 to 58 s in both. The old "longest wait at a hold 8 to 12 s" counted any stand with a slot ahead; it now counts only holds where the slot is the nearest obstacle. Measure: `wts-traffic run --at X,Y,Z --heading 0 --hour 12 --real --seconds 300 --stops "X,Z,R;..."` or `OTS_TRAFFIC_STOPS="X,Z,R;..." ots play ... --traffic --traffic-park 0 --time 12:00`; `OTS_TRAFFIC_ROW_TRACE=1` prints who a vehicle waits for after 3 s.

## Lane ends and lane changes (traffic-c5, 2026-12-12)
Spec `traffic-complete.md` 22.15. A vehicle on a lane with no next lane no longer brakes for the lane end and is removed on reaching it (9.5a); before, it stopped 3 m short and stood there when something else stopped it first (36.7 s hold of the slot at -95888,13383). Lane changes: stock 0.19 to 0.51 per km on multilane roads at Barstow (`run/traffic-c3-stock`, three runs); see "AI lane changes wired (traffic-c6)" below.

## AI lane changes wired (traffic-c6, 2026-12-12)
Spec `traffic-complete.md` 23, 24.2 to 24.14. `crates/wts-traffic/src/lane_wire.rs` runs 24.3 every vehicle tick (`Sim::lane_changes`, on by default; `OTS_TRAFFIC_LANE_CHANGES=0` turns it off): direction function, route task (patience, follower time-to-close wait), child task (score against the safety bar), then the vehicle moves to the neighbor lane edge with a cosine lateral blend over `max(v x 2.5 s, 10 m)` (24.6). Pure rules in `lane_change.rs`, now with the neighbor-lane lookup by dir (24.11, `neighbor`, bit 24 treated as clear), the lane-usable test (24.12, `lane_usable`) and the class test (24.13, `class_ok`); fixed: the start gate fails a missing lane in both directions, and junction step J6 with bit 46 clears bits 20 and 40.
Wired trigger: the route split (24.4 c): the planned next lane is a road lane with another index. Not wired, no data in our lane graph: plan-word bits (lane join 39/40, junction pairs 43/45, overtake, blocked, road block, yield), keep right (the lane-preference nibbles are unread), the 24.8/24.9 rule checks, the oncoming view lane (looked up, never entered), trains. Class test proxy: a density rule of the vehicle's type names the lane's type. The edge switches when the blend starts (stock: when the reference point crosses).
Measured (headless 300 s, 10 player positions, and the app, 300 s): lane changes per km on multilane lanes, ours 0 over 86 to 118 km each run; the planned next road lane never has another index in our graph (0 ticks), because our paths pick successors of the lane the vehicle is on, while stock plans the route by road and then needs the lane that leads on. Stock 0.19 / 0.39 / 0.51. Not a tuned number. The machinery is tested on a synthetic split (`a_vehicle_whose_planned_lane_has_another_index_changes_lanes_with_a_blend_24_3`).
`stops.rs` prints `stand trace` (waits-for chain, up to six links) when a vehicle has stood over 10 s inside a stop circle; the 68.6 s hold at (-95835,13378) did not appear in 10 headless runs (the circle at -95888,13383 saw 0 passes with the player at z 12150).

## Route extend and forced lane change (traffic-c7, 2026-12-12)
Spec `traffic-complete.md` 6.11, 6.11a, 24.4, 24.5 (oracle pass ocv-lc2 item 4). `crates/wts-traffic/src/route.rs` replaces the old planner (uniform random among the lane's successors, a random filter for low-probability curves). Differences found, all fixed unless listed under "stubs":
1. No score: now the 6.11a score per candidate next lane (highest unsigned wins): class test, "reports next lanes but none allowed" = 0, not the current lane (0x100000), occupancy (15 - n) x 0x1000, low-probability dice test (`h mod 100 < 20` on route seed and item, not a random filter), 250 m dead-end look-ahead (0x8000000), always 0x10000000.
2. Ties: a multiply-with-carry draw (30903 / 18017) from the route seed and item, not the vehicle's running random state. Per-vehicle `route_seed` is the spawn seed.
3. No forced lane change: now, on entering a lane (`plan`), a lane whose chain ends within 250 m with a sibling (same road item, same direction, up to 4 lanes away, right first) whose chain does not sets `route_sib`; `lc_route_next` returns it, so 24.4 c steps toward its index inside 400 m.
4. Gate with a route-next lane (oracle dirRN: only the score and the restriction bit decide; the lane-usable and route tests are asked only without one): `GateIn::route_next`. Before, the usable test (24.12) blocked every forced change of a vehicle on the rightmost lane.
Stubs, reader questions: nav 0x80, 0x8000, info bit 60, nav 0x100, 0x200, 0x400, 0x800, the size rule (nav 0x20 / 0x40: which curve flag bits they are), the context-lane flag, the item lane-link table (every candidate counts as continuing), the tie generator's state seeding, whether the 250 m look-ahead or the 160 m route extend depth is the "path the current lane does not have" (6.11), and whether 6.11 chooses among the sibling lanes' successors as well (a road-level route). The class test (24.13 and the route score) stays the density-rule proxy: the access mask (info word bits by vehicle class) is not in our lane data (`Edge` has the lane type name only); reader question: read the lane type and prefab curve access rules into an `access` word per edge. In the route score a lane no density rule names is not refused.
Not changed: 6.12 is the speed planner at vehicle init (rounds of obstacle passes), not route planning; ours keeps `start_state` and the 0.9 v_lead cap (spawn_check.rs). 24.4 oracle tables (`lc-dir1/2/3.tsv`) are not in the repo's oracle tests and their restriction word is not a column, so they were not run; `direction()` has unit tests only.
Measured (headless 300 s, 10 player positions near Barstow, `wts-traffic run --at X,30,Z --seconds 300`, 17.6 to 168.3 km on multilane lanes each): lane changes 0 in all ten (stock 0.19 / 0.39 / 0.51 per km). Lanes entered whose chain ends within 250 m: 10 to 114 per run; of those a sibling continues in 13 across the ten runs (3, 4, 6), all on 14 to 60 m lane pieces (stubs and junction pieces, cars at speed 0 or spawned on them), tasks 4, none completed (the lane ends first). So the stock changes are not the dead-end rule in our graph: the real highway lanes here never end. Not tuned.

## Keep right, overtake start, lane join (traffic-c9, 2026-12-12)
Spec `traffic-complete.md` 27.4, 27.5, 27.8 (traffic.md 9, 12.2, 18.14.1). `lane_wire.rs` over `lane_change.rs`:
1. Keep right (27.4): P != Q, no route record on the own road item (the next piece's lane is not a record, 24.4 c), 20 km/h, age 2.5 s, gate +1. The follower search into the lane before the target lane (24.2) had a bound that found nobody; it now takes the nearest follower over every lane before.
2. Overtake start (27.5): the held-up timer (refill to lerp(1, 4, p), drain by f: vehicle 1 or 0 while it is held up, player 1, junction slot 0.3) opens a type-3 task with a vehicle ahead on the own lane chain; wait for a 3 s close, signal 5 s (10 s at 3 m/s or less), pull out left at check(left) x clamp(0.2 (v_desired - v_lead), 0, 1) >= s, pass up to 10 s until the rear is 2 m past, forced return right. Same-direction left lanes only. Stubs: timer start value (full), every step instead of the 0.1 s update, the player's held-up mark and turn signals (f = 1), the check's p5/p6 (2, 2 as the child task).
3. Lane join (27.8): bit 40 (P = Q) or 39 (P = 1) from a `lane_join` rule on the own or planned lanes within the step's look-ahead max(8 v, 60) m (RT-JOIN-WIN stub); bit 41 when the first slot ahead belongs to a mode 4/5 object with two slots that have a participant vehicle (RT-JOIN-ACT stub); the word feeds the direction function, gate and lane-usable test.
Measure: `OTS_TRAFFIC_LC_TRACE=1 wts-traffic run --at X,30,Z --heading 0 --seconds 300` at ten spots (-95850,12440) (-95700,12500) (-95300,12190) (-96250,12100) (-95670,12985) (-95500,12760) (-95950,12300) (-95100,12170) (-96000,12600) (-95400,13050): 494 changes over 913.6 km = 0.54 per km (stock 0.19 / 0.39 / 0.51). Not tuned.
Open: on the 3-lane on-ramp piece (x -95960 to -95790) ours moves 56 vehicles right into P3 (the lane that joins) by keep right and 9 left; stock shows 16 moves 3 -> 2 and no 2 -> 3 (27.1). Which rule keeps stock vehicles off the joining lane is not read. Route record (27.2/27.3 sibling search) and removal of the traffic-c7 250 m sibling trigger: not done.

Spawn free space looks back through the previous lanes (traffic-complete 6.6, 22.12 item 5): with nothing behind the requested spot on the lane, the query goes on into the lane's only previous lane (then its only previous lane, while range is left), starting at that lane's length. A stopped car whose front still overhangs the lane start now sets the follower bound (test `a_stopped_vehicle_overhanging_from_the_previous_lane_blocks_the_spawn_6_6`). The next-lane search now counts only continue links (a lane-change neighbor was taken as the only next lane). Measured: app `play --at -95700,22,12150 --traffic --seconds 300` 3 runs, rectangles overlapped 0; headless 300 s at 10 spots, smallest bumper gap 0.27 m or more.

Route extend per traffic-complete 27.2 and 27.3 (traffic-c10, 2026-12-12): `route::extend` searches depth-first from the start lane and then from each sibling lane against the same best score and seeded tie value (path score = lowest entry score; the stock top bits have no counterpart in ours). A sibling that wins writes the route record unless both paths end on the same road item (stand-in for the end node, RT-NODE); the record is forced only when the own path is empty, otherwise the direction function reaches it within 400 m. The traffic-c7 trigger "chain ends within 250 m, a sibling continues" is gone. Measure (same ten spots and method as traffic-c9, 300 s each): 557 changes over 833.1 km = 0.67 per km (stock 0.19 / 0.39 / 0.51); not tuned.

Lane flag bit 20 = urban (traffic-c14, 2026-12-12, traffic-complete 27.13): `Sim::lane_urban(edge)` is true when a Traffic Area (docs/formats/map-sectors.md, rule token and node polygon) whose rule expands to `urban_area` covers the lane start; read once per edge, cached in an atomic per-edge byte (reset when areas or density change). `lc_gate` passes it to lane_usable (own and target lane) and `lc_direction` to `route_lane_applies`. Stand-in: stock tests the lane position against the zone, ours tests the lane start only (rural lane words not yet read). Measure (headless 300 s, three spots as traffic-c12): -95700,12500 12 changes 0.15/km; -96250,12100 11, 0.13/km; -95500,12760 (freeway) 20, 0.26/km (stock 0.19-0.51); keep right 4/0/4, join 7/6/8, route 0, overtake 1/5/8.

Route record rate (traffic-c16 RT-RECORD-CHECK, 2026-12-12): `route::walk` ended every path through a prefab at the prefab's own item, so all exits looked alike and no sibling path ever differed before a junction or ramp split (records 1.8 / 9.3 / 1.8 % of vehicle-ticks). It now ends a prefab leaf at the road item beyond the exit (27.3 item 4, "same node"). Share after: 9.7 / 16.0 / 6.2 % at (-95700,12500) / (-96250,12100) / (-95500,12760) (stock 4.4 / 18.3 / 9.0). Route-rule moves stay 0: the records east of x -95460 sit on lanes our polygon test marks urban (bit 20), where stock reads bit 20 clear east of x -95560 (27.16 item 4; stock tests a position+radius zone, the Barstow zone shape is unread). `wts-traffic run` prints the share.
