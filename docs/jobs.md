# Cargo jobs: the first loop

`ots jobs --city NAME` lists a city's offers as text. `ots play --job N` takes one: the truck
starts at the source company with a loaded trailer, the route shows on the route advisor and
both maps, and the job ends when the trailer stands in the destination's unloading place and is
uncoupled. There are no menus, no money that carries over and no time limit yet.

Code: `crates/wts-freight` (data, offers, route line, parking check; no window, no GPU),
`crates/wts-app/src/freight.rs` (the two commands and the scripted driver),
`crates/wts-app/src/ui/route.rs` (the line on the maps and the advisor row). `play.rs` holds
eight hooks marked `freight hook`.

## What is read from the install

| Data | File | Fields used |
|---|---|---|
| Cargoes | `/def/cargo.sii` and its includes (`cargo_data`) | `volume`, `mass`, `unit_reward_per_km`, `fragility`, `body_types[]` |
| Trailers | `/def/vehicle/trailer_defs/*.sii` (`trailer_def`) | `volume`, `chassis_mass`, `body_mass`, `gross_trailer_weight_limit`, `body_type`, `chain_type`, `axles` |
| Companies | `/def/company.sii` (`company_permanent`), `/def/company/<token>/out/*.sii` and `in/*.sii` (`cargo_def`) | display name, cargoes sent, cargoes taken |
| Economy | `/def/economy_data.sii` | `fixed_revenue`, `revenue_coef_per_km`, `revenue_per_km_base`, `simulation_avg_speed` |
| Yards | the map's Company items | city, company, the item's node, each place node with its flag word |
| Roads | the lane graph of `wts-nav` | lanes, their links, landmark tables |

Sources: the unit pages of the SCS modding wiki and the comments in `economy_data.sii` itself.
The Company item layout comes from the open map parsers already cited in `rw_scsmap`. A place's
flag word (clean-room spec `trailer-parking.md`): bits 0-1 difficulty (1 easy, 2 medium, 3 hard),
bit 2 load point (else an unloading place), bits 4-7 length (14 m plus the code, 15 any), bits 16-19 trailer type. Nothing here comes
from the game's program.

On the ATS install used here: 302 cargoes, 562 trailer definitions, 220 companies, 2186 yards.
Reading the yards from the map takes about 15 s once per game version. The result is kept beside
the lane graph's cache as `<nav cache>.<map>.sites2`, and later runs load it in well under a second.

## What is ours, not the game's

None of these rules is in a public source, and none was checked against the game.

- **Which offers a yard has.** Eight of the cargoes it sends, picked by a hash of `--seed`, the
  yard and the slot. The first four go to one of the four nearest yards that take the cargo, the
  rest to any yard that takes it. The game's own generator (and its job market timing) is unknown.
- **The trailer.** The owned 53 ft dry van when the cargo's body types allow it, otherwise the
  first single trailer whose body type fits.
- **The load.** Whole units up to the trailer's volume and up to
  `gross_trailer_weight_limit - chassis_mass - body_mass`.
- **Pay.** `fixed_revenue + km x units x unit_reward_per_km x revenue_coef_per_km`, with km the
  road distance times the map scale (20 for ATS, 19 for ETS2). The numbers are the game's; the way
  they are combined is a guess. Distance, urgency, skill and market bonuses are left out. City
  streets are counted at the same scale as highways, so a cross-town job reads as 25 miles.
- **Time shown.** Scaled distance divided by `simulation_avg_speed` (62 km/h).
- **A place's direction.** A trailer in a place points its nose opposite to the way the map node
  faces. This is read off the map: at Barstow the nodes of four of seven pick-up places face
  straight away from the yard's exit lane and none faces it. The node is taken as the middle of
  the trailer's body.
- **Parked.** The middle of the trailer within 1.5 m of the place's axis and 3.0 m of the node
  along it, the trailer within 15 degrees of the axis, the truck slower than 0.3 m/s. Either end
  of the trailer may lead, so a trailer pulled in forward counts. The game very likely wants it
  backed in.
- **Arrived.** Within 80 m of the unloading place.
- **Upper flag bits.** The length (bits 4-7) and trailer type (bits 16-19) are read (`Spot::length_m`, `Spot::group`)
  but no route checks the length yet, and which type number is which trailer is not known.

## The route

- Ends: the lane nearest to a point 20 m in front of the waiting trailer, among lanes that lead to
  the road network; and the lane nearest to a point 34 m along the unloading place's axis (in
  front or behind), among lanes the network leads to. Yard entry and exit lanes count, so the
  route goes through the gate.
- Search: `wts_nav::Graph::route` (A* with landmarks) on a worker of the job system. The frame
  only polls the handle. The search is repeated when the truck is more than 60 m off the line for
  3 s.
- The line is built once per search on the worker (lane points thinned to 0.3 m). Per frame the
  tracker scans a window of segments around the last one, and the maps draw the line from fixed
  buffers: no heap allocation in a frame.
- The route advisor's destination row is the game's own unit 1200 of `/ui/adviser_gps.sii`, with
  the time, the distance left and the company name. It is hidden when no job is running, as before.
- The line's color (red) is ours; no file entry for it was found.

## The scripted run

`ots play --job N --script` drives the job itself and takes five pictures. It only drives
forward, in five legs:

1. Leave: onto the axis of the route's first lane before its start, so the truck is straight
   when it passes the gate (exit lanes run within 2 m of gate posts and signs).
2. Road: the lane follower of `ots play --script`, 30 mph at most.
3. End: the route's last 12 m slowly to its very end. The last lane leads through the gate.
4. Park: towards a point on the unloading place's axis, further ahead the further the truck is
   beside the axis (2.5 times the offset, 9 to 25 m), until the trailer's middle reaches the node.
5. Stop, and uncouple one second after the trailer counts as parked.

It knows nothing about fences, buildings or stacked goods in a yard. It works where the last
lane ends roughly in line with the place and far enough from it for the trailer to straighten
(about 30 m plus the sideways offset). It jams elsewhere, gives up after standing 15 s against
something, and the run then prints PLAY FAIL. It cannot reverse, so it cannot use a dock.

Yards near Barstow, from top views (`ots jobs --city barstow --spots` prints every place with
its nearest lanes in and out):

| Yard | Leaving | Unloading place |
|---|---|---|
| Bitumen `bit_rd_svc` | straight out of the gate; a sign stands 2 m beside the exit lane | one beside the shed, 46 m to the side of the lane; one (`0x60072`) lies outside the fence between house gardens and is not usable |
| American Lines `aml_rail_wrk` | gate 39 m ahead, 4 m to the side | open dirt lot, last lane parallel to the axis and 8.6 m beside it, 51 m out: the one the scripted run uses |
| SellGoods `sg_whs`, Eddy's `ed_mkt` | exit lane ahead | docks, Eddy's one 1 m below the lot: reverse only |
| Elegrid `ele_epw_svc` | lane 9 m beside the place | open lot, but the lane passes 19 m in front at a right angle: too short to straighten |
| Coastline Mining, Chemso | not looked at | not looked at |

## Checked (2026-12-06)

`ots play --job 9 --script --vsync` at Barstow: conc_barr x5 (16,500 lb) from Bitumen to
American Lines, 1.99 km of road (24.7 mi on the map's scale), pay 841.

- Route: 83 lanes, searched on a worker in 3.8 ms, 704 lanes looked at, never searched again.
- Driven 2060 m in 3 min 48 s, top speed 30.5 mph.
- Parked: trailer 0.29 m beside the axis, 0.28 m along it, 2.2 degrees off (allowed 1.5 m,
  3.0 m, 15 degrees). Uncoupled, `delivery complete` printed, PLAY PASS.
- The dry van stood in for the flatbed the cargo calls for.
- Unit tests: `cargo test -p wts-freight` (route line, tracker, fit, stages).

Seen in the pictures and not fixed:

- Mini-map after parking: a short piece of the route (the last lane, behind the truck) is
  still drawn beside the arrow.
- World map: the destination mark stands about 50 m from the line's end. The line ends where
  the last lane ends, the mark is on the unloading place.
- The line's corners at junctions are as sharp as the lane points are sparse.

Not checked: frame-time cost of the line (the run was vsynced on a shared GPU), ETS2, any other
yard pair, a job driven by hand, a route long enough to cross sectors that are not loaded.

## Limits

- Only the dry van is built. An offer on another trailer can still be taken: the dry van stands
  in and carries the cargo's mass, and the run says so.
- Yards hold only the parked trailers and vehicles their prefabs place (hookups); stock adds none on
  unused load nodes either.
- No damage, no fuel cost, no deadline, no experience, no bank account.
- `ots jobs` and `--job` share one seed; there is no clock that renews offers.

## Pass 2

- Trailer files come from the install: the definition's four-part name gives
  `trailer_owned/<brand>.<series>/configurations/<chain>/<bodyset>.sii`; the chassis is the file
  in `<family>/chassis/` whose `trailer_mass` and axle count match and whose name shares the most
  with the chain key. `trailer_for` prefers a drawable single trailer fitting the cargo's body
  types. Job 9 now runs on a flatbed. A chassis with only `wheel_d_*` locators (dropdeck) does not
  load ("0 wheel locators"); those offers still fall back to the dry van.
- Direction of a place: an unloading node is the trailer's tail end and the nose points the way
  the node faces (the SellGoods and Eddy's top views show the node 0.4 to 2 m from the wall,
  facing away). Parked means the tail is within 1.5 m beside, 3.0 m short and 1.5 m past the node,
  nose within 15 degrees of the facing. A trailer pulled in nose first is refused.
- Backing: `wts-freight::backing`, a kinematic law (turn, align, reverse, recover, hold) checked
  by `crates/wts-drive/examples/reverse_test.rs` in five physics scenarios.
- Route line: corners over 8 degrees are rounded; the line is extended to the node; it is hidden
  on arrival (no stub on the mini-map); the world-map mark touches the line's end.
- Route-drawing tests in wts-app (`ui::route`) run and pass.
- Results: job 9 (American Lines) delivers, backed in, PLAY PASS. Job 33 seed 3 (to SellGoods)
  and job 37 seed 2 (Elegrid) do not: the script stands against yard objects near the start and
  gives up. Obstacles are only detected as a stall (then Recover); there is no sensing.

## Pass 3 (second yard delivery)

- `offers::unload_indices` skips secondary unloading spots (`0x40000`) when primary spots exist
  in the yard, so arrival targets a primary spot.
- `wts-freight::yard` (`YardGrid`, `YardDriver`, `arc_clearance`, `pick_stage_point`): samples a
  1 m yard obstacle grid (`collide_view::yard_grid`), prefers a centerline stage point (`v=0.0`,
  `u in [26, 28, 32, 24]`), approaches along cleared lanes, and unsticks (`UNSTICK_DIST_M = 8.0`)
  if blocked.
- `wts-freight::backing`: `set_turn`, `flip_turn`, `try_reverse_early` (`v_tail.abs() < 1.0`),
  `reverse_after_unstick`, `Phase::Align` straightness relaxation (`u_tail > 26.0`), and faster
  `gear_gate` retry (`wait < -0.8`, `throttle = 0.15`) so shifting into reverse does not stall
  at 0 mph.
- Checked (`ots play --city barstow --job 11 --script --hidden --mute --vsync`): `mixtank x1`
  from Bitumen (`bit_rd_svc`) to Coastline Mining (`cm_brx_pln`, second yard, 6.59 km), driven
  6779 m in 8 min 54 s, parked `-0.27 m` beside the axis, `0.69 m` along it, `7.2 deg` off,
  uncoupled, `delivery complete`, `PLAY PASS`, `0` missing in store.
- Defect in `job-parked.png` / `job-delivered.png`: the chase camera sits inside/against the
  Coastline Mining concrete bay wall, and `job-delivered.png` still shows the `Parked: uncouple
  the trailer (H)` banner at capture time.
## Pass 3 (2026-12-06): dropdecks, yards with a second place

- Dropdeck: its chassis model names its wheel places `wheel_d_<n>` (small wheels) and the loader
  took `wheel_r_<n>` only. Both are read now; the wheel parts come from the `d_*` folders of
  `/def/vehicle/trailer_wheel/`. Definition, model and coupling height were not the gap (kingpin
  1.0 m up, as on the flatbed). The lowboy loads the same way.
- The flatbed family's chassis file states a box of z -8.0 to 10.6 m around vertices of -6.4 to
  8.2 m. The trailer's ground points, its collision box and the tail used for "parked" came from
  that box. `TrailerSpec::load` takes the vertices' extent where the header is over a metre off.
  The dry van's box is within 0.8 m and is left as it is.
- A yard's second place: 672 of the 2186 ATS yards have unloading places with a number 1 to 6 in
  bits 16 to 18 of the flag word (`Spot::group`). Its meaning is not in a public source. At
  Barstow those places lie apart from the yard's lot (Bitumen's is behind its fence on another
  street), and `arrive` took whichever place had the nearest lane, so every job to such a yard
  was routed to the wrong place and never parked. `arrive` now takes the places with the lowest
  number, and looks for the lane at the place itself as well as 34 m along its axis either way.
  `ots jobs --city NAME --spots` prints the place a route to each yard ends at.
- Scripted gear presses were lost when the window drew faster than the simulation steps (most
  frames above 60 fps): backing stayed in a forward gear and the run gave up 16.7 m short.
  `play.rs` keeps a press until the simulation takes it.
- `OTS_JOB_MPH` sets the scripted run's road speed (default 30 mph) so an offer over about 4 km
  fits a 10-minute run.
- Results, all `ots play --job N --script`:
  - Dropdeck, seed 1 job 9 (Bitumen to American Lines, 1.99 km): Delivered, tail 0.70 m along the
    axis, 0.13 m beside it, 3.4 degrees off, PLAY PASS (three runs, two builds).
  - Second place, job 11 (Bitumen to Coastline Mining, 6.59 km, dropdeck, `OTS_JOB_MPH=42` and
    `37`): the route ends at the yard's own place and the truck arrives (6542 m, 444 s and
    476 s); backing then stands against a yard object at -98121.7, 9814.5 (overlap 1.34 m) and
    gives up. Not delivered.
  - Second place, jobs 1 and 2 (American Lines to Bitumen) and job 33 (Eddy's to Bitumen): the
    route is right (1.95 km to the 0xa2 place) and none arrives. Jobs 1 and 2 stop at
    -96247, 12107 on the eastbound lane 205096, where the ground steps from 21.9 m to 23.6 m
    between two overlapping road pieces; with `OTS_COLLIDE=0` one run climbed it and arrived, then
    drove up onto something while turning to back in (-95882.6, 13135.8, not upright). Job 33
    stands against something 31 m from Eddy's pick-up place (-96666.7, 11875.8); seed 34 job 45
    (SellGoods to Bitumen) 36 m from SellGoods' (-95656.6, 13141.4); jobs from or to Elegrid stop
    at its gate (-95881, 13390).
- What blocks a second-yard delivery is the yard driving, not the route: the Leave and Back legs
  steer a fixed pattern and do not see obstacles, which the collision world now stops.

## The list on screen (2026-12-06)

`ots play` without `--job` and without `--trailer` (American map) starts with no trailer at the
Barstow start place. Code: `crates/wts-app/src/job_menu.rs`; `play.rs` holds nine hooks marked
`job menu hook`.

- **J** opens the list of Barstow's offers: cargo, from, to, distance, pay, the numbers
  `ots jobs` prints. The selected offer's weight, trailer, estimated time and rate stand in a
  column on the right. Up, Down, PageUp, PageDown move; Enter takes the offer; Esc or J closes.
  The offers are read on a thread of their own at the first J ("Reading the offers ..." until
  they are in).
- **Taking an offer** loads its trailer's model on a thread. The trailer is put uncoupled in the
  pick-up place once the truck is within 400 m and the ground there is solid. The route advisor
  and both maps show the way to the yard (it ends where `offers::arrive` puts a truck bound for
  that yard).
- **The prompt** at the bottom of the window names the next step: drive to the trailer (with the
  distance), back under it and couple (T), drive to the destination, back the trailer into the
  unloading place, uncouple (T).
- **Delivered**: a panel with the cargo, the destination, the distance driven and the pay. It
  takes down the "Parked: uncouple the trailer" notice. J opens the list again; the next offer's
  trailer replaces the delivered one.
- A frame of the menu allocates nothing: each row's numbers are formatted once when the offers
  arrive, the prompt goes into a fixed buffer.

What is shown follows the stock game's job screen (a table of offers and a detail column). It is
drawn with the dashboard's overlay and system font, not with the game's UI files.

`ots play --menu-script N [--seed S]` plays the flow without a person. It sends J, Down, Enter and
H through the same key queue the window's events use, takes offer N, drives it with the scripted
job driver and opens the list again. It ends with PLAY PASS only when the list is open again
after the delivery. One step is not driven: from the start to the pick-up yard the truck is put
6 m in front of the waiting trailer; from there it backs under and couples.

Checked 2026-12-06 (`--spot barstow --menu-script 9 --seed 1 --hidden --mute`, shared GPU): list
up with 52 offers, offer 9 taken (Bitumen to American Lines, dropdeck), coupled with the fifth
wheel 0.12 m from the kingpin, delivered after 1.3 mi, list open again, PLAY PASS in 285 s.

Not done, or wrong:
- Trailer names are the game's tokens made readable ("Dropdeck, single 48 3").
- The list is not the stock screen's layout pixel for pixel: no company logos, no map, no
  filters.
- Money is not kept.
- Only Barstow's offers, wherever the truck is.
- No person has driven the leg from the start to the pick-up yard or the whole job by hand.
- The lamps of a trailer that came from the list have no flares at night (the flare set is made
  at start-up).
- Swapping the trailer takes the truck's chunk out of the renderer and adds it again with the
  trailer. Its cost was not timed apart from the run (the coordinator owns timing runs).

Second pass (2026-12-06):
- Cargo names are the game's own English texts: each `cargo_data` unit's `name` is `@@key@@`,
  and the keys' texts are the `key[]` / `val[]` pairs of `/locale/en_us/local.sii` (with its
  includes) and `local.override.sii`. 302 names load; "Service Truck" and "Moving Containers"
  are only in the override file. A cargo without a text keeps its tidied token.
- The list is sorted nearest delivery first, a delivery under 30 miles carries a SHORT mark,
  and a delivered offer is not listed again in that run. Row numbers are no longer the numbers
  `ots jobs` prints; `--menu-script N` still takes the offer `ots jobs` numbers N.
- While the list is up the route advisor, its mini-map and the key help are not drawn
  (`hud::covered`), and the arrow keys, Enter and Esc do not reach the driving input
  (`job_menu::takes`; the arrows are throttle, brake and steering in the default bindings).
- The panels are opaque (alpha 255; 252 still let bright ground through in linear light) and
  the prompt line is not drawn under the delivered panel.
- `--menu-script N,M` takes offer N, then M from the list that opens after the delivery.
- The scripted run drives the road to the pick-up yard itself (the autopilot on the lanes of
  the way to the trailer). In the yard it searches a way for the truck alone to a place 6 m in
  front of the trailer, facing away from it: `crates/wts-app/src/yard_way.rs`, hybrid A* over
  the yard's obstacle grid with forward and backward arcs, the truck's body from its model
  box, the trailer kept out, and the place's own way out counted as open.

Not done in the second pass:
- The way through the yard is found at Bitumen (4 stretches, 2 backwards, about 50 m, 7 to
  28 ms) but the truck does not get through it: it touches something about 27 m in front of
  the trailer, 15 m outside the gate, and stands. The run then puts the truck 6 m in front of
  the trailer as before, prints `NOT DRIVEN`, and fails only with `OTS_MENU_STRICT` set.
  Not known yet: whether the driving leaves the planned way (the truck's position is the
  middle of its body, the search treats it as the turning point) or the grid misses what it
  touched. Bitumen's gate post stands about 1.4 m beside the trailer place's axis, 12 m in
  front of it.
- At American Lines, coming off a delivery, the search finds no way: the truck starts closer
  to something than the search allows.
- Two whole jobs do not fit in a 10-minute run: in `--menu-script 9,1` the first job was
  delivered at 478 s and the second was taken, coupled and on the road when the run ended at
  565 s.
- The chase camera with a trailer on was not changed. The game's own file
  (`/def/camera/units/behind_rotation_basic.sui`) gives 9 m and 18 degrees for the truck alone,
  10.5 m and 12.5 degrees with a trailer, and a pivot of (0, 1.5, -1.5). Measured from the
  truck, that puts the camera over the trailer's deck, so the pivot is somewhere else when a
  trailer is on. It needs a stock picture or a behavior spec. Ours sits 13 m plus the trailer's
  reach behind the truck.

## Pass 4 (2026-12-06): why the yard jobs stop

Each failing Barstow job was run without a window (`sim_jobs_env` in `wts-app/src/freight_yard.rs`,
about 8 s a job) and, where it stopped, the obstacle triangles around the truck and trailer were
printed in each body's own frame (`OTS_SIM_TOUCH=1`). One window run of job 45 seed 34 gave the same
stops to 0.2 m as the windowless run.

### Causes outside the driver (world build, not changed here)

1. **Straight fences and walls are built bent.** A curve item's flag bit 21 (`0x200000`) marks an item
   that runs straight from node to node whatever way the nodes face. Evidence from the map files alone:
   in 16 sectors, of 29,776 two-node curve items over 5 m, the stored length fits only the straight
   distance for 1,326 and only our bend for 2,819; bit 21 is set on all 1,326 and on none of the 2,819
   (test `curve_lengths`). `wts-world/src/items.rs` reads no item flags and bends every item through
   its nodes' rotations. Where a fence ends on a node that faces along the next fence, the build hooks
   it sideways:
   - the brick wall `0i02y` from -96187.7, 12139.0 to -96254.7, 12116.4 (stored length 70.7 m, the
     straight distance) hooks 7 m north across the eastbound lane at -96247, 12109. Jobs 1 and 2 stop
     there: the truck climbs the wall's top (23.8 m, the road is at 21.9 m);
   - the construction fence at Eddy's exit ends in the lane's right-hand bend at -96663, 11879. Job 33
     stops there 11 m after joining its first lane.
   A patch that runs flagged items straight is in `run/yards/items-straight-curves.patch` (not
   committed: the file has another owner; it needs `BUILDER_VERSION` raised). With it, in a cache of
   its own, jobs 1 and 2 pass the junction and reach Bitumen, and job 33 leaves Eddy's.
2. **A grass strip lies over the eastbound lane at the same junction.** The curve item `86a`
   (`us_grass_stripe_02_curve`, centre `5m_lowpoly`, item flags `0x400004`) from -96254.7, 23.6,
   12116.6 to -96187.8, 23.6, 12139.2 belongs on the raised lot south of the wall. Our build lays its
   5 m width to the north, 1.8 m above the road, over the lane at -96250, 12111. With the patch above
   job 33 still hits it at 29 mph, is thrown off the lane and stops at -96204.7, 12124.3. Whether item
   flag bit 2 mirrors the model is a guess; no check was made.

### Fixed in the driver: leaving a pick-up place

The first lane of a route can start through a gate at a right angle to the pick-up place, round the
end of the fence the trailer stands along (SellGoods: fence end 7 m east of the lane, the trailer 3 m
from the fence; Elegrid the same with a sign beside the gate). Steering straight at the lane took the
truck or the trailer through the fence. Now, the first time the scripted run leaves, it samples the
obstacles within 50 m in half-metre cells (`collide_view::yard_grid_fine`: a cell is marked where a
triangle passes, not everywhere under its box, so a slanted fence stays thin). When the straight line
from the truck's nose or the trailer's tail to the lane is not clear by 2 m, the truck first goes to
a point on the lane's axis before its start (8, 12, 16, 20, 25 or 30 m before; the nearest with a
clear line from the truck and on to the lane; then the same with 1.5 m), and turns up the axis 6 m
from it. Ours, not the game's. `OTS_JOB_DEBUG=1` prints the grid as text; `OTS_YARD_TRACE=1` adds, each time the rig starts backing, the grid in the place's own frame (a row a metre out from the node, a column a metre to the axis's right) with where the truck (T) and the tail (t) went.

| job | before | now |
| --- | --- | --- |
| 45 seed 34 (SellGoods) | stood at -95656.5, 13141.5, 36 m from the pick-up | on its first lane after 51 m with no contact, at Bitumen after 442 m |
| 37 (Elegrid) | stood at -95881.0, 13390.7, 8 m from the pick-up | on its first lane after 48 m with no contact, at Coastline Mining after 6589 m |
| 9 seed 1 | delivered | delivered (1.30 mi in 4 min 17 s, 0.14 m beside the axis) |

### Pick-ups at load points (on by default; `OTS_LOAD_POINTS=0` turns them off)

By the parking spec's load-point section (`trailer-parking.md`, "Load points 2026-12-07"). L1, the node
(`offers::load_point`): a place with the load bit whose length code plus 14 m covers the trailer (code 15:
any length), difficulty ignored; places that name no trailer type first, then any; one drawn per offer.
L2/L4, the trailer (`freight.rs` `from_loaded`), as corrected on 2026-12-07 (`trailer-parking.md`, "Correction
2026-12-07 to A1, A2 and A3"): the node marks the rear end of the trailer, which faces the node's forward and lies
ahead of it. The origin is node + R·(0, 0, -zmax), zmax being the model box's largest z, so the body runs from the
node forward: a lowboy's origin stands 8.2 m ahead of the node, its body 0 to 14.6 m. The truck stands coupled
in line in front. L3 (`Job::start_height`, sim and play): at a load point the rig starts at the node's height,
with no terrain snap. L5: the game sweeps the same box from 5 m above down to that pose against vehicles only
(collision groups 6 to 8: parked hookup trailers and vehicles, traffic), not buildings, and fails the job
start on a hit. `spawn_sweep.rs` does this once when an offer is taken, nothing per frame: it gathers the
parked vehicle bodies (package models under `vehicle/`, wheels left out) of the loaded sectors within
40 m, plus play's traffic bodies, and sweeps the trailer's box against them. On a hit the job menu shows
"Trailer could not be created" (stock `mp_job_trailer_not_created`) and the offer stays listed. Stock
drops the player's current trailer before the spawn, so a failed take there can leave the player without
it; our take needs the truck uncoupled already, so that case does not arise. The job test runs the same
sweep against parked bodies only (it has no traffic): no hit in all 14 rows, with 0 to 6 bodies within
40 m. Stock puts no trailers on unused load nodes ("Answers 2" in the spec). `box_in_static`
(`freight_yard.rs`) still logs how many columns of the trailer's box meet the static world: 0 in all 14
rows since the correction. With the box behind the node, Elegrid's place 2 had 24 of 45.

The rig then faces the node's forward, and at four Barstow yards the way out lies behind it. Before
it heads for the lane, the scripted run turns round (ours, not the game's): of a straight run of 0 to 45 m
then full lock either way, the first that `turn_round_clear` passes. That check moves the rear axles on the
circle at 0.95 of full lock, swings the cab (4.9 m ahead of the truck's position) round them and pulls the
trailer behind as a rod from the axles. Nothing may stand within 1 m of the truck or of the trailer
(`TURN_CLEAR_M`; it was 1.5 m in the turn, but a forward turn does not swing the nose wider than its path,
and that margin put Eddy's bay wall, 3 m to the left, in the way of every plan). Past a 55-degree hitch
angle the wheels go straight, in the check and on the road, because a 15 m trailer behind a 9 m circle
would otherwise fold against the cab. When no plan fits, the rig first swings out the other way, 15 to
45 degrees, and plans the run and turn from there. Bitumen 10:2 needed that once, before `TURN_CLEAR_M`.

The yard grid for the way out now also has the drive ground's steps (`collide_view::ground_steps`, cast
on a worker while the truck stands; load points only, so the switch-off path is as before). A cell is
marked where a neighbour is more than 0.4 m lower, or the cell 2 m away is more than 0.6 m lower. A 30%
grade per cell marked Bitumen's kerbs and broke 10:2. That puts Eddy's posts, its bay wall and the bank
north of it into the grid (about 1,600 cells).

At a load point the way from the turn round on to the lane is the path the driver steers, not a straight
line (`pursuit_path`: the pursuit circle stepped every half metre, the truck's body and the trailer rod
checked against the grid). Bitumen's 10:2 showed why: after the turn the truck swung wide towards its old
heading and ran its cab into two 0.7 m bollards near -95868.6, 13116, about 4 m beside the straight line
the old check drew. The touch log at the stop (`OTS_SIM_TOUCH`) put them 4.8 to 6.7 m ahead of the truck,
0.2 to 1.2 m to its left. The grid had them. The trailer keeps 1.5 m from anything on that path
(`TRAILER_CLEAR_M`, half its 2.6 m width and a little): with 1 m it ground its side along a bollard. The
turn-round plan now also ends where the driver ends it (the truck facing the lane's start within 37
degrees) and only counts when the way on from that pose is clear (`leave_way`, shared with the driver).
That made 34:3 find a forward turn in Eddy's bay (25 m ahead, then right), which the old end test (8 m on
along the first heading) ran into the bank. With the switch off the old checks stay.

Rows with the switch on (2026-12-07, third round): 12 of 14 deliver, 34:1, 34:3 and 10:2 among them. 38:2
still waits on the question below. 35:3 stopped on the road at -102413.9, 15656.2 in this run and
delivered in others (see below). With the switch off all 14 deliver (the Coastline rows since the road
roll landed on main).

Why 35:3 differed between runs: the job test waited for two worker results by polling them each tick,
the route search (`Handle::is_done`) and the drive ground's steps (`JoinHandle::is_finished`). The truck
stood until both were in, so the frame it started on depended on how busy the machine was. Three runs of
35:3 alone matched line for line except that one started 3 ticks (0.75 s) later; with other rows running
beside it, the start moved further. Everything else in the run blocks until it is complete (sector loads,
`view_complete`). The test now sets `Job::set_lockstep`, which joins both results on the frame after
they are asked for; play still polls, so its main thread never waits. With lockstep 35:3 gives the same
log alone, twice in one process and beside three busy rows. It now fails every time. So does 34:1: both
turn round in Eddy's bay (30 m ahead, then right), and as the truck nears its staging point and turns on
to the lane at full lock, the trailer's right side meets a 5.2 m post near -96750, 11917. With lockstep,
11 of 14 deliver with the switch on and all 14 with it off.

The check now follows the driver through the staging point and on to the lane (`leave_way`, strict). The
pursuit aims at the stage until the truck is within 6 m of it, then at the moving lane target, until the
rig stands in line on the axis (truck and tail within 1 m of it, heading within 14 degrees). From there a
straight line to the start must be clear. The trailer turns about its axles, 3 m short of its tail
(`TRAILER_OVERHANG_M`), not about the tail, which cut every corner like a 15 m wheelbase. It keeps half
its width, 1.3 m, from any blocked cell, measured to the cell's square (`blocked_within`); the grid's own
test checks whole squares of cells, which reach 2.5 m on a diagonal. Bitumen's 10:2 finds no strict way:
every staging point swings the trailer within 1.3 m of a 0.64 m bollard at about -95877, 13126. The
driver and the turn-round plan then take the previous check: the stage leg alone, the trailer pulled from
its tail, a 1.5 m square of cells (`TRAILER_LOOSE_M`), and a straight line on from the stage. That picks
the 20 m staging point, and the trailer clears the bollard. With the true-distance test in that fallback
it took the 16 m one and the trailer met the bollard.

Job 9, seed 1 (2026-12-07, sixth round): Elegrid's lot, load node -95894.6, 26.9, 13122.9, a 14.6 m dropdeck.
No turn round fitted, so the run went straight at the lane and fell through a hole in the drive ground east of
the place: 12 by 11 m at about -95875..-95865, 13105..13116, with no collision ground under it. The obstacle
grid showed that stretch as open. Two changes:
- `collide_view::ground_steps` now marks a hole: a cell with no ground under it or its eight neighbours, in a
  stretch without ground that the ground closes round. A stretch that runs to the grid's edge is land outside
  the drive ground and stays open, as before (marking those too blocked 12 262 cells at Eddy's and broke 34:1
  and 35:3).
- A forward turn round may now turn on at full lock past its first pose facing the lane, checking the way on
  every 2 m until the rig faces back the way it came. The driver then keeps turning until it faces the planned
  heading. This search runs only after the old one finds nothing, so the other 14 rows plan as before.

9:1 now plans "a 30 degree swing to the right, 8 m ahead, then round to the left, on to 0.81, 0.58" and
drives out of the lot and down the route. It does not deliver yet: in the Back leg at American Lines (place
-96436.6, 20.1, 11864.2) it stalls forward four times at -96479.5, 11864.6 and gives up. The same happens
with `OTS_LOAD_POINTS=0`, so this predates the change. The other 14 rows deliver.

### 9:1 at American Lines: the Back leg (2026-12-07)

9:1 now delivers: the tail stops 0.06 m beside the axis and 0.71 m along it, 1.4 degrees off. The plan, the
controller and the grid each had a share:

- The grid is right. A logo sign (`american_lines_building_logo.pmd`, -96483.3, 11851.4) and a portable
  construction light (-96480.1, 11844.8) stand either side of the place's axis 45 to 52 m out. The gap between them
  is 4 m wide and its middle lies a metre right of the axis. A rig backing straight down the axis brushes the
  sign with the truck's left side once the trailer is through. That was the last stall.
- The plan picked the wrong turn. For a truck coming 15 degrees off head-on, the staging search checked the turn
  away from the axis, but the backing drives the turn towards it, and that turn's trailer cut through the cone row
  15 m left of the axis. A staging point beside the axis is now checked on the turn towards it.
- The controller started the turn early. The approach handed over within 5 m of the staging point, which shifted
  the whole circle by up to 5 m and ran the cab into a cone that the planned circle clears. It now hands over at
  1.5 m, or where the truck draws level with the point.
- The fix for the gap: when something stands within 1.5 m of the axis between the place and the turn, the yard
  driver looks for the nearest line up to 2 m beside the axis that is clear. The rig backs on that line until the
  truck is 5 m past the nearest obstacle, then moves back onto the axis over 8 m (`Backing::set_gate`). At American
  Lines the line is 1 m right of the axis.

The approach still stalls forward three times in the cone corridor before the rig stages, but it recovers each
time. No matrix row uses the gate. All 14 still deliver.

### Job 3, seeds 1 to 6 (2026-12-07)

3:1 backs in at Coastline Mining (-98087, 9803). Before bd71ba8 it gave up there at 55 and 65 mph and delivered at
45 mph, so a metre of difference in the arrival decided the job. With bd71ba8's handover at the staging point and
its turn-side check, it delivers at 40, 45, 50, 55, 60 and 65 mph. `just land-self` now runs 3:1 too.

3:2 (Bitumen Indio), 3:4, 3:5 and 3:6 deliver. 3:3 does not. Its place is at Angel City Airport
(-104323.8, 17078.4), and three things stop it there:

- The lane follower hands over 38 m out and 7 m beside the axis. A parked AI car stands along the truck's right
  side, and the entrance sign stands 23 m left of the axis, 22 to 24 m out. Neither turn is clear. The yard
  driver now checks both turns on the grid before the backing starts one. When only the other turn is clear, it
  takes that one. When neither is, it drives to the staging point first.
- At the staging point (18 m out, 19.7 m beside the axis) the truck faces away from the axis. Its right turn
  climbs a raised edge about 1.3 m high, 7.7 m out and 20.6 m beside, and stalls there. That edge is drive
  ground, and the yard grid holds obstacles only. The way-out grid at the pick-up gets ground steps through
  `give_ground`, but nothing hands the delivery yard its ground.
- After the left turn instead, the rig straightens 6 to 12 m beside the axis. Then it reverses into a parked car
  that lies across the axis 40 to 43 m out, with a row of parked cars behind it. The gap beside that car is
  2.5 m wide.

Since then (f790be1) the delivery yard takes the drive ground's steps the way the pick-up does: at the route's
end the job samples the yard, stands while `give_ground` casts the steps, and adds them to the grid (975 cells at
the airport). That had a cost: with the raised edges in the grid, every staging point on the truck's side fails its turn check,
so staging falls back to the other side of the axis, short of the first thing on it (24 m out, 14.7 m left).
The rig now reaches the node, but 18 to 31 degrees off. The "parked car across the axis" is two parked cars
from the stock map (an Enclave and a Mustang 41 m out, 3.4 m either side of the axis) in front of a parking row
behind a hedge. That leaves 39 m of axis for a 22 m rig. After the turn the trailer is 120 degrees off, and every
pull-up stops after 12 to 18 m at those cars, with the trailer parallel to the axis but 4 to 14 m beside it.
Backing 4 m sideways and arriving square takes about 25 m. More pull-ups gain about 3 degrees a pass and then
stick at 18.

The short-lot back-in (2026-12-07) gets 3:3 delivering. When the axis is blocked within 40 m past the staging
point and the yard has no gate or lane, the yard driver looks for a line through the place that leans 20, 30, 40
or 50 degrees off the axis, crosses it 18 m out and has 34 m of clear yard beyond the crossing. It then builds the
backing on that leaning line and gives it the true axis as a bend. The backing follows one tail path: the lean
line out to the crossing, a curve into the true axis, then the true axis in. The path's slope 4 m behind the tail
feeds the reverse steering, and every squareness check (Align, PullUp, the stop) measures against the path. At
the airport the line leans 40 degrees to the right, clear of the parked cars. 3:3 delivers at 40, 50, 55, 60 and
65 mph, 0.50 m beside the axis, 0.53 m along it, 1.5 degrees off. At 45 mph it does not: the route hands over at
7.7 mph on full lock, the cab clips something 5 m ahead, and four forward stalls use up the unstick budget before
the turn. The other 19 matrix rows still deliver; none of them meets the bend's condition.

### Barstow Bitumen: the truck falls through the yard (2026-12-07)

The two holes in the collision ground in `id_road_service.pmd` (prefab at -95891.8, 13108) are the insides of two
closed buildings. The first is at -95866 to -95857, 13107 to 13117, with its roof at 7.4 m. The second is at
-95893 to -95878, 13125 to 13133, with its roof at about 3.5 m. Both have walls all round and nothing at floor
level. The ground build drops depot roofs, which is right. The truck gets inside because the prefab has no
`.pmc` and the obstacle build gives it no walls (`A:/dev/wts-re/specs/item-collision-and-curves.md` 1.3: prefabs
are solid only for the eight listed ones). The fix, walls from the depot models' steep triangles in
`crates/wts-world/src/collide.rs`, waits on the coordinator because it goes against that spec's inference.
`ground_tris_env` (`OTS_SIM_GROUND="x,z;..."`) prints the ground map around a point and every triangle over it,
with the reason for each one that was dropped.

Rows after the correction (2026-12-07, fifth round, lockstep): 14 of 14 deliver, and load points are now on
by default (`OTS_LOAD_POINTS=0` turns them off; with it off all 14 deliver too). Elegrid 38:2 delivers: its
trailer stands ahead of the node, clear of the building. The correction moves every rig 8 to 13 m further
along the node's forward, which put Bitumen's 10:2 (a 15.9 m lowboy behind a truck with a 13 m circle)
too near the islands ahead for any turn round: every right turn ended where the way on to the lane was
blocked, every left one met the lot's west side. The plan now tries a straight reverse of 5, 10 or 15 m
first when no turn fits from where the rig stands, if the trailer's line behind its tail is clear by 1 m.
The run shifts into reverse at a standstill (two presses and a little throttle, as the yard driver does),
backs at walking pace with the wheels straight, and shifts into drive again. 10:2 backs 10.1 m, then turns
right with no straight run and delivers.

Rows with the switch on (2026-12-07, fourth round, lockstep): 13 of 14 deliver. 34:1, 34:3 and 35:3 turn
round in Eddy's bay with a forward turn (25 or 30 m ahead, then right), so no row needs a reversing move
now. Elegrid 38:2 waits on the question below. With the switch off all 14 deliver.

Rows with the switch on (2026-12-07, second round, after `fa7839e`; job numbers change with the switch,
because the pick-up changes each route's length and offers are sorted by it): 10 of 14 deliver: 45:34,
1:1, 2:1, 3:1, 10:1, 2:2, 12:2, 26:2, 25:3 and 35:3. Not delivered:
- 34:1: leaves Eddy's and stops in Coastline Mining's backing leg, as on main.
- 34:3: no turn round fits Eddy's bay (a 2.3 m wall 3.5 m left of the truck, posts 16 m to the right, the
  open lot only from 14 to 29 m ahead), so the run goes straight at the lane and stops on the bay wall or
  the bank. It delivered in 2 of 5 runs. A turn there needs a reversing move.
- 10:2: turns round (12 m ahead, then right), then stands against something at -95872.4, 13112.2 as it
  heads for its staging point. Not found yet; it is the same in every run.
- 38:2, Elegrid: the trailer's rear 7 m stands inside a building that starts 0.7 m behind the node (a ray
  from 3 m up meets nothing there: it starts inside the solid). The rig is thrown onto the roof (y 33.2 at
  5 s, the flat yard is 27.0). See the question below.
- 35:3 delivered here; in 3 of 5 other runs it stopped in Page & Price's backing leg or once on the road
  at -102413.8, 15656.6. It delivered in every switch-off run.

Answered by the correction of 2026-12-07 above (the trailer lies ahead of the node; L5 counts vehicles only). The question for reverse engineering was (from Elegrid's load place 2, node -95893.5, 27.0, 13436.3, node forward
0.25, -0.97, a building 0.7 m behind it): the spec puts the trailer box behind the node (L2, sign marked
inferred) and nodes clear of buildings (L5). At this node no trailer fits behind it, so one of these is
wrong: (1) which side of the node the trailer body lies on (node at the trailer's front or its rear), and
(2) whether L5's overlap query counts the static world. If it does, does the game draw another node,
drop the offer, or fail the job? One live read settles (1): a dropdeck at that place, its reported
position against the node.

Rows with the switch on, first round (2026-12-07, 955623a):
- Deliver: 45:34 (turns round 35 m, left), 1:1, 2:1, 3:1, 2:2, 12:2 (Bitumen, turns round 17 m, right),
  26:2, 25:3.
- Coastline Mining backing, as on main: 10:1, 10:2 (both leave Bitumen with a turn round first).
- Eddy's, 34:1, 34:3 and 35:3: the bay is lined with posts 3.5 m to the left and 6.5 m to the right.
  The drive ground has them (2.3 m high: -96751.1, 11865.3 and -96749.8, 11860.9) but the obstacle set
  the yard grid is built from does not, so the planned turn runs a front wheel into one (contacts 0).
  Fix: build the yard grid from the drive ground's steps too.
- Elegrid, 38:2: in the first 4 s the truck rolls 5 m back towards the trailer under forward throttle
  and stands 6 m above the flat yard (27.0 m), then creeps down and stops. The rig blows apart at
  the start. That is likely the trailer box overlapping something, the case L5 rejects. Not checked.

### Still failing: backing in at the far yard

(Superseded by "Pass 5" below: both yards are backed into now.)

No job to Bitumen or Coastline Mining is delivered; all stop in the backing leg (`wts-freight/src/yard.rs`).
- Bitumen, place at -95856.0, 13106.3: a fence crosses the place's axis 11 m in front of it and another
  stands 18 m behind it, so a 21 m truck and trailer has no straight run onto the axis from either
  side. The driver stages, stalls forward four times and ends with the tail 22 m beside the axis.
  Whether those fences are bent ones from cause 1 was not checked.
- Coastline Mining, place at -98037.2, 9790.0: the lot in front of the place is open, but the approach
  turn runs the truck into a fence line 15 to 20 m north-west of it four times (stops at -98052, 9771).

### Window runs of this pass (binary with the straight-curve patch, cache of its own)

| run | result |
| --- | --- |
| job 45 seed 34 | PLAY FAIL: at Bitumen after 442 m (80 s), stood at -95900.5, 13117.3 in the backing leg |
| job 37 at 45 mph | no result line: at Coastline Mining after 6589 m (450 s), three forward stalls in the backing leg, stopped by the 560 s limit at -98045.4, 9780.7 |
| ETS2 Prague `--trailer` | PLAY PASS: coupled, largest yaw 19.1 degrees, kingpin gap 0.000 m, uncoupled for 171 frames and coupled again. The earlier failure did not come back; no cause was found for it |

Defects in the pictures, by position:
- job 45 start (`job-start.png`): the dropdeck is empty (centre); a flat blue strip lies on the sand right of the fence (right third, mid height); no plate on the trailer's rear.
- job 37 start: the dropdeck is empty (centre); no plate on the trailer's rear.
- Prague chase: a flat blue shape lies on the grass right of the traffic lights (right edge, mid height); the trees along the road are bare trunks (centre top); the traffic lights are dark; the key help box covers the top left.

Not done in this pass: cargo on the dropdeck, rear plates, and the "Parked: uncouple the trailer (H)"
notice that stays up after delivery. The notice is a timed queue in `wts-app/src/hud.rs`; it needs a
call that drops the showing notice when "Delivery complete" is queued, and that file was not mine.

## Pass 5 (2026-12-06): backing in at Bitumen and Coastline Mining, the notice, cargo, rear plate

What the real game shows at the two places (`ots parity --spots`, stock pictures, not in the repo):
- Bitumen (-95856.0, 13106.3): a gap 4.4 m wide and 11 m deep between a canopy shed and a building,
  closed by an iron gate at its end. The trailer stands in the gap, tail at the gate, nose west.
- Coastline Mining (-98037.2, 9790.0): a dock door on the building's west wall, nose west. A curved
  barrier crosses the place's axis 53 to 56 m out, and a slanted wing wall leaves 20 to 23 m south of it.

So both places are right as placed and directed (`Spot::axis` is the parked trailer's nose direction;
the "facing" the job line prints is the opposite vector). What failed was our yard driving. All of the
following is ours, not the game's:
- The yard's obstacles are sampled in half-metre cells over 100 m (`yard_grid_fine`; it was 2 m cells
  over 60 m, which closed the 4.4 m gap and every lane beside a fence).
- Staging (`YardDriver::pick_stage_point`): the truck turns round at nearly full lock (radius 10.2 m
  for the W900) before backing. Candidate points lie 18 to 80 m out along the axis, beside it by
  `r (1 - cos angle)` on the side the truck comes from, 0, 2 or 4 m short. One is taken when nothing
  stands within 2.5 m and the swept turn is clear (`YardGrid::turn_clear`: the truck's middle line
  from 6 m behind to 7 m ahead with 1.5 m to spare, and the inside of the circle where the trailer
  cuts the corner). The truck comes to it through a point 10 m before, so it arrives straight.
- A lane beside a blocked axis (`Backing::set_lane`): after the turn the rig needs about 40 m to pull
  straight. Where the axis is not free that far out, it straightens on a line 3 to 15 m beside the axis
  (the first with 3.5 m to spare) and the backing takes out the rest. Coastline Mining: 12 m beside,
  backing starts with the tail 46 m out and 6 m beside the axis.
- Backing starts early when nothing more can be gained ahead (`reverse_out_of_room`: an obstacle 7 m
  ahead, the truck pointing out of the place, the rig not folded). A trailer up to 77 degrees
  (1.35 rad) off the axis may still back (`NOSE_MAX`; it was 57).
- Aligning aims 12 m ahead at a fifth of the offset, and "straight" also needs the tail within
  15 percent of its distance out.

Results. CPU sim (`sim_jobs_env`, 55 mph, cache with the straight-curve patch):

| job | result |
| --- | --- |
| 45 seed 34 (SellGoods to Bitumen) | Delivered at 150 s: 0.63 m beside the axis, 0.71 m along, 2.3 degrees |
| 37 (Elegrid to Coastline Mining) | Delivered at 525 s: 0.13 m, 0.69 m, 4.7 degrees |
| 11 (Bitumen to Coastline Mining) | Delivered at 505 s: 0.13 m, 0.70 m, 4.7 degrees |
| 26 seed 34 and 26 seed 2 (Coastline Mining to Bitumen) | Delivered at 530 s and 537 s: 0.63 m, 0.69 m, 2.0 and 2.2 degrees |
| 9 seed 1 (Bitumen to American Lines) | Delivered at 241 s: 0.04 m, 0.70 m, 0.7 degrees |

Window runs (`ots play --city barstow --job N --script --hidden --mute --vsync`, shared GPU):

| run | result |
| --- | --- |
| job 11 at 55 mph, before merging main | PLAY PASS: Delivered in 8 min 42 s, 0.12 m beside the axis, 0.69 m along, 5.0 degrees |
| job 11 at 55 mph again (build with the cargo) | Delivered, same figures; PLAY FAIL on one check: 6 checked frames had a needed sector not drawn (the GPU was at 98 percent from other queued jobs) |
| job 26 seed 34 at 60 mph, before merging main, twice | Delivered at Bitumen in 9 min 22 s, 0.65 and 0.62 m beside, 1.9 and 2.1 degrees; PLAY FAIL on the same check (6 and 36 frames) |
| job 26 seed 34 at 55 mph, GPU busy (24 frames a second) | out of time on the road at 570 s, 6904 m of 7270 |
| job 26 seed 34 at 60 mph, after merging main | out of time on the road at 570 s, 6986 m of 7270: on main the truck now pulls away more slowly (501 m after 90 s against 895 m before the merge). Not from this branch's files; the 7 km jobs no longer fit one scripted run |
| job 45 seed 34 (SellGoods to Bitumen), after merging main | PLAY PASS: Delivered in 2 min 41 s, 0.70 m beside, 0.68 m along, 2.6 degrees; truss on the deck, rear plate, "Delivery complete" on screen |

Defects in the pictures, by position:
- Coastline Mining, parked and delivered (job 11): the chase camera is inside the building; the top half
  is the underside of its roof, the bottom half its dock doors from inside, and neither truck nor trailer
  is in the picture. The camera is `play.rs`, not this branch's files.
- Bitumen, parked and delivered (jobs 26 and 45): the trailer stands 0.6 to 0.7 m left of the gap's
  middle (centre); the truck is hidden behind the left shed's roof corner; three dark flat shapes hang in
  the sky at the left edge and upper left (light banks without their poles).
- Start pictures: the mix tank and the truss sit on the lower deck with no chains or straps (centre); the
  rear plate is there but 0.32 m wide, its text not readable from the chase camera; at SellGoods a jumble
  of dark parts stands left of centre by the cones, and blue strips lie on the sand at the right.


The uncouple notice: before "Delivery complete" is posted, `hud::clear_notices` (the job-menu worker's)
drops the waiting lines and takes down the one on screen.

Cargo on the deck (`trailer_model::cargo_parts`), read from the game's files: the body states
`cargo_areas[]` (width, length) and its model has the areas' corners as `larea_s_<n>` and
`larea_e_<n>` locators; `/def/vehicle/cargo/<name>/` has `cargo_model_match` units (the model's
`dimensions`, and the `accessory_cargo_data` file that names the model, variant and look). Ours: as
many models as the job counts and fit end to end, the first area first, each row in the middle of its
area; the first match file that fits is taken. Not read: lashing chains and straps
(`cargo_lashing_mounts`, `lashing_method`), `loading_method: custom` loads
(`cargo_custom_loads_path`), the cargo's collision model. Which way round the game puts a model and
where along the area it starts were not compared with the game.

Rear plate: the chassis locator whose hookup is `license.plate_rear` gets the truck's plate quad with
a picture of the state's `trailer` plate type (`plates::texture_kind`; California: "California Perm
Trailer" background, template `3210000`).

### Yard drive, third pass (2026-12-07)

With load points on and the trailer ahead of the load node, the scripted run drives the whole way: road, yard way, a straightening pull-ahead along the trailer's axis (until under 5 degrees and 0.5 m off, or 16 m), backing, coupling at 0.14 m. No placement is used (`NOT DRIVEN` no longer prints on job 9, seed 1). The run then fails in the Leave leg, which is the yards worker's: "the way out lies behind the truck; no clear turn round found, straight at it" and the truck drives off the yard edge (y 26.9 to 24.8, up.y 0.09) at -95869, 13111.

### Collision from coll parts (2026-12-07)

Prefab, building, road, curve and model items collide with their models' `coll` parts (`coll`, `coll_*`,
`collpart1`, `collp*`), placed with the visual's transform (spec item-collision-and-curves.md section 9).
`wts_formats::model::collision_mesh` reads the parts; `collide.rs` places them as kind `Coll` (3), cache
version 9. Two rules come from our data:

- A model with variants can carry one `coll` part per variant. `tx_gate_metal_05` has one for the shut gate
  and for each way it swings. Only the drawn variant's parts are used; joining them all shut Coastline
  Mining's gate (3:1, 10:1).
- A `coll` part holds the drive surface as well as the walls. Our wheels stand on the drawn ground, so
  triangles facing up or down more than 45 degrees stay out of the trimesh, and the planner grids skip them too.

Bitumen's 7.4 m building: a truck driving west along z 13112 from x -95838 stops at x -95852.0 (the game:
-95852.4); driving north from (-95885, 13100) it stops at z 13120.4 at the 3.5 m building. The truck's lowest
point stays at the ground (`OTS_SIM_DRIVE`, `freight_yard.rs`).

Cost at Barstow (`collide_test`, release): contact tick mean 0.016 ms (main 0.017), p99 0.03 ms (0.04), no heap
allocation. Sector -24 3 holds 23,634 obstacle triangles (7,776 before) in 1.29 MiB, built cold in 53 ms
(40 ms) on a worker; 443 placements within 250 m (215).

The way-out grid covers the truck and the lane's start with its staging points: at SellGoods (45:34) the
lane starts 80 m from the truck past a pole, outside the 50 m grid round the truck, so the plan took the way
there for open. The matrix with `coll` parts is in `docs/slice-matrix.md`.

Out of a pick-up, over the route's first 40 m, the truck takes a lane's turn wide when the trailer's axles
would meet something inside it. The axles run inside the line by the off-tracking, R - sqrt(R^2 - L^2), with R
the line's radius and L the truck-to-tail length less 3 m. The truck moves out by that much, at most 2.5 m, and
by less (three quarters, then half) where its own way would be blocked. Elegrid's 38:2 passes the 1.2 m post at
the power network yard's gate this way. A swing on every turn put the truck's side on a bollard outside the
turn at American Lines (1:1).

### The way out planned with the trailer (2026-12-07)

Where the driver's own turn round finds nothing (Bitumen's lot at 9:1 and 10:2, Eddy's bay at 34:1, 34:3 and
35:3), `rig_way.rs` searches a way forwards for the truck and trailer together: hybrid A* over the rear axles'
place, the truck's heading and the hitch angle (1 m, 32 headings, 8 hitch angles to 55 degrees), arcs of 2 m at
five steering angles, the trailer pulled along about its tandem as `pursuit_path` does. The truck's centre line
keeps 1.0 m and the trailer's 1.3 m from any blocked cell of the way-out grid (a distance field built once);
ground within 1.5 m of where the trailer waits does not count. The way ends in line on the lane's axis, 2 to 40 m
before its start, with the line on to the start clear. The driver follows it by pure pursuit of the rear axles,
4 m ahead, at 2 m/s, then goes on as from any pose on the axis. Searches take 30 to 310 ms on a worker thread;
Bitumen's ways are 96 to 138 m long, Eddy's 196 m.

The way-out grid now also holds 35 m ahead of the truck: Eddy's only room to turn round is 25 to 45 m ahead of
the truck, with the lane's start 49 m behind it.

A rig that stands 3 s with the throttle open on its way out backs 4 m straight and plans its way out again from
there, at most 3 times; the 15 s give-up stays.

At a delivery place the same search runs when the yard driver goes round its Recover twice or stands 3 s with
the throttle open (at most 3 times). Its goal is the rig in line on the place's axis heading out, the tail 8 to
60 m out, with the trailer's straight reverse to 2 m out clear. The rig goes into drive at a standstill (two range
presses), follows the way, and a new yard driver backs from where it ends. The search lets the rig move off what
its truck stands against and open out a hitch folded past 55 degrees, but not fold it further. Oxnard's Page &
Price Paper (35:3) delivers this way: a 106 m way after the yard driver left the rig folded 116 degrees off the
axis. American Lines (9:1) and Rail Export (3:4, 3:6) have no forward way to the axis; they need reversing in the
search.

### Hidden-item rule (2026-12-08)
Spec: world-content-2.md 22.1 (the planner never enters roads with item flag bit 25 or 16, prefabs with bit 17 or 5) and
job-offers-answers.md 11.4 (the offer distance search gives secret and not-on-UI-map items infinite cost). The code:
- `wts-nav` `Graph::route` never enters a HIDDEN edge except the route's last one (back on main since a7a9255e). The drive
  route of a job (`route::search`) uses it, so a job whose way out of its yard needs a hidden item does not route.
- `offers.rs` plans its own road metres with `RouteScratch::allowing_hidden` (8263f5ab): an offer starts at a load place
  inside the yard, on the yard's own roads. Without it, 44 of the 155 Barstow offers of seeds 34, 1 and 3 have no road
  (most of sg_whs, cm_brx_pln and ed_mkt, every Oxnard job of ed_mkt). How stock routes from inside a yard is not in the specs.
- `market_km.rs` (the stock generator's km) goes from snap node to snap node (job-offers-answers 11.7 (3)): the map
  nodes whose joined items are all visible roads or prefabs, open to trucks (node flag bits 5 and 28 clear) and on a
  lane that is not hidden (`Graph::snap_nodes`, `edge_snap`, nav FORMAT 10). Each company first moves its point to
  its prefab's nearest "prefab exit" map point (nav flag 0x400, `Graph::exits`, 11.9), or with none (gas depots,
  roadworks, a few warehouses: 165 of 2186 yards) to the prefab's nearest joined node, then snaps to the nearest such
  node in a 200.125 m box around that point; it starts on every open lane leaving that node and ends on any
  lane reaching the target's node. It never drives a HIDDEN or truck-closed lane. Costs follow route-advisor 2.2-2.3
  with the in-city speed column and the roundabout x2 (11.8). Against S1 (6313 pairs): 65 with no road (265 before
  snapping), 4162 exact, 285 off by one; 1750 come out 2+ km shorter than stock (our path leaves the interstate for
  town streets; being traced), 51 longer. `OTS_KM_TRACE="company city company city"` in `km_pairs_env` prints our
  path item by item (tc flags, L, D, cost, crossing events); `OTS_KM_FRESH=1` builds the table without the cache.
  Gillette to Rapid City (stock 302, ours 180) and bn_farm to re_train in Gillette (153 against 134): our path runs
  5.4 and 2.4 km of map on tc-3 town streets (node flags 0x0332.../0x0329..., bit 25 really set) where stock
  leaves room for about 1 km. Test only, not landed as a rule: costing slow-time items x2 gives 5280 exact of 6248
  (351 shorter, 276 longer); x5 overshoots (1791 longer). Question with the spec writer.
  2026-12-08, route-advisor 12.2-12.3 applied: a prefab curve's L is max(chord, stored length) (no change on S1);
  the stop wait comes from `traffic_rules.sii` units with `rule: "stop"` or a stop in `additional_rules`
  (`mode0::stop_rules`: stop, cross_line_s, speed_bump_s and the train and tram stops; +9 exact); the light wait
  needs prefab flag bit 19 (6193 prefabs have it, as the spec's census; only 6170 of the 19920 prefabs with
  semaphore curves keep the wait): -183 exact. Now 3986 exact, 276 off by one, 1944 shorter, 42 longer. The lights
  we counted before were hiding part of the town-street gap; the question stays open.
  Closed later the same day: `mode0::Limits::load` read only `.sii` country files, and the country defs are `.sui`,
  so no limit loaded and every road cost used the 8.33 m/s fallback (town 16.3 and rural 27.2 per map metre, against
  section 13.3's ~11 and 7.4). `mode0::lookup_report` (printed by `stock_save_slots_env`) shows the lookup per road.
  With the limits: 5643 exact, 333 off by one, 80 shorter, 192 longer; the Gillette pairs are exact. Most +50 km
  outliers start in Kennewick (13), then Salt Lake City (7): a link question, not item cost.
- A stock save loads as a market: `StockMarket::from_save` keeps each company's `job_offer[]` slots in save
  order (slot index = the save's, for `GameSave::take_job`), refill minutes from the `economy_event`s, seeds, state
  and road-works flips. S1: Barstow lists 19 of 19 live slots, each the save's own offer. 70 offers use frac_tank
  trailers that `Defs::trailers` does not load. Our cargo trailer lists keep single trailers only (market_input), so
  the generator never draws the doubles stock offers (3.3 step 9 draws from the cargo's full list); `from_save`
  adds a saved double to its cargo's list.
- Job 35:3 (ed_mkt Barstow to Page & Price Paper, Oxnard): its way out of the ed_mkt yard needs a hidden item, so the
  drive does not route on main though the offer exists.
- Job 45:34 (`sg_whs@barstow/truss/bit_rd_svc@barstow`) ends at t=0 with "no route over the road graph to Bitumen" since
  fa74eefd; like 35:3, its way out of the sg_whs yard needs a hidden item. Before that it ended `Ok(Driving)` at the
  PAVEMENT ENDS sign pole (-96615.8, 11822.8), a dynamic Sign in stock (world-content-2 22.3). The gate jobs are 17:34
  and 3:1, named in the justfile.

### Bakersfield offer 9 through `ots play --job 9 --seed 1 --city bakersfield --script` (2026-12-08, first-job drive)
American Lines (aml_rail_str) to HMS Machinery (hms_con_svc), 2.46 km, forklifts on a dropdeck, pay 1506 (offer table, not the stock first-job pick).
- Fixed: the way out was planned before the trailer was read (its tail is 0, 0 until the first frame that has it), so "no way out with the trailer" at the start (-105119.1, 7619.6). The leave leg now stands until the tail is read (`tail_wait`, 300 frames at most). With it the run leaves the yard and drives the whole route (2587 m).
- Open: the Back leg at the unloading place (-104547.7, 6023.4): the rig stands at -104574.3, 10.1, 6016.3, trailer 3.67 m beside the axis, 14.7 m along, 59.8 degrees off; the yard driver reverses away four times and no way with the trailer is found (search ran out after 10 places). Needs the back-in way (yards' lane).
- Open: one run of the same command ended with "memory allocation of 5888000 bytes failed" after the minimap picture (the PC was busy with other builds; not repeated in two later runs).
- The hand driver (`handdrive follow`) stops at -105134.7, 7645.7 against the `wy_rail_supply_depot` prefab (a 2 m high block at -105141.4..-105136.5, 7633.1..7644.0): its pure pursuit cuts the first left turn. A driver limit, not a world fault.

### First job of a new career (`--first-job`, 2026-12-08)
Spec first-job.md 2.1-2.3, 9.3, 9.11 (correction) and P3.1. New career "Done" in `ots menu` starts `ots play --first-job --city <HQ> --seed <clock> --time 10:00`. `Job::setup` runs the stock market (`stock_jobs::stock_offers`, minute 600, one visited city) and takes `market::first_job`: of the HQ city's live offers, the one whose destination company is nearest in a straight line, +1,000,000 m for an offer on a trailer definition with more than one `mass_ratio[]` entry or from a `trs_whs` source. It is driven as a quick job: the company truck and the offer's trailer, coupled at the pickup, paid as pay kind 0 (350 + trunc(units x rate x km x 0.67)).
- `ots play --first-job --city bakersfield --seed 1 --script`: "First job selected from: sc_frm_grg@bakersfield slot 3: plows -> hms_con_svc@bakersfield, 25 km", pay 403. The rig leaves the yard and drives the whole route (3307 m of 2921), then fails in the Back leg at HMS Machinery (-104573.6, 6017.0), the same open back-in as offer 9 above.
- Not done: the truck chosen on the Truck Preference screen (2.3: it replaces the offer's company truck); the stock picker's target-company "kind 2" filter (meaning not traced); "Error generating first job!" quits the game in stock, ours stops `ots play` with that message.

### Backing into the place, planned with the trailer (2026-12-07)

The search can now back the rig. A metre backing costs 2.5 metres forwards, and a change of direction costs 6 m
more. Into a place, the search starts from the parked rig: in line on the place's axis heading out, its tail 0.5 m
short of the node. From there it plans a way out forwards towards the truck, ending at least 20 m from the place
(`rig_way::plan_in`). A second search, which may back, then joins any pose of that way out from where the rig
stands: rear axles within 1.0 m, tail within 1.5 m, heading within 12 degrees. It heads for the end of the way out,
with the heading error times the turning radius added. The rig follows the joining way, then the way out backwards
into the place. The trailer turns about the middle of its axles, taken from the coupling data (fifth wheel, drive
axles, trailer axles, kingpin); before this, a guess 3 m short of its tail.

Backing follows the yard driver's law (`wts_freight::backing`), measured against the planned rig where the tail
is. The tail's offset from the planned tail asks a trailer heading, that heading asks an angle between truck and
trailer, and that angle asks the steering. The plan's own angle and steering at that point are added. A first
follower searched the steering over the planner's motion model 8 m ahead each frame; its tail drifted 5 m off in
30 m of backing.

A rig that stands 3 s with the throttle open on the planned way, or reaches the way's end outside the place,
plans again from where it stands (at most 3 times in all); after that the yard driver takes over.

At 9:1 the yard driver loops twice, then the search plans 28 m forwards and 78 m backing (3 to 5 s on a worker
thread). The tail stays within 1.7 m of its planned line. The rig ends 1.49 m beside the axis; a second way of
20 m forwards and 20 m backing puts it in, 0.13 m beside, 1.44 m along, 3.4 degrees off.

### 9:1 delivers: back-in as the second way (2026-12-08)

The parked back-in search (`rig_way::plan_in`, "Backing into the place, planned with the trailer" above) is merged, and used
as the second way asked for at a delivery place. The first way is the forward way to the place's axis, as before, so the
rows that deliver today are asked the same question as before; 3:5 at Bitumen, which the back-in broke (it plans 12 m of
backing along a low object three times), is back to the yard driver: a rig that stands against something with no plans
left gives the planned way up and the yard driver backs from there. 9:1 at American Lines: the forward search runs out
(600000 places), the second way is 28 m forwards and 80 m backing, and the job ends 0.06 m beside the axis, 1.43 m along
it, 0.1 degrees off (job 9 seed 1, 1500 s, 55 mph, `sim_jobs_env`).

3:4 and 3:6 (Rail Export) do not reach their Back leg on main d00e743: they stop in the Road leg at -100042.1, 19.4, 16338.7
against a road-side reflector post (`ref_post_white_02_orange`, a dynamic road-model unit of mass 100), the regression the
yards lane is fixing with free bodies. They are retried once that lands.

The route planner now leaves out hidden and secret roads and prefabs (spec world-content-2 22.1: road item flag bits 25 and
16, prefab bits 17 and 5; a route may start inside one or end on one). It does not change the starter job's route (2.38 km,
the dirt road to American Lines is not hidden). The avoid penalty (`road_flags` bit 28, prefab `nav_mode` 1) is not built:
its value was not traced.

### After the first delivery: results, Company Branding, garage intro (`--career`, 2026-12-08)
Spec first-job.md 9.7 and 9.8 (section 12). The new career's Done in `ots menu` now adds `--truck <folder> --truck-preset def/vehicle/truck_desktop/<pick>.sii` (the Truck Preference pick drives the first job) and `--career <HQ> --career-profile <dir>`. `career_hook.rs` opens the results screen on the first booked delivery; Continue sets `player.flags` bit 3 and goes to Company Branding (`ui/menu_branding.rs`: 20 characters, the 8 `player_logo` files, none chosen, logo then name checks), which writes `company_name` and `logo: logo_<n>` (a bare token) to the profile; then a loading screen while the world streams at the HQ garage item, then the garage intro (`ui/menu_garage_intro.rs`: 5 texts at 2, 7, 13, 20, 29 s, 3 camera shots with 1 s black fades, looped); its end sets bit 5 and unlocks `screen.garageman` and `screen.driverman`, then bit 6 (the after-intro event; the home screen is not built). Branding starts with the profile name in the name field; saves are refused while the loading screen and the intro are up (firstjob-complete E R29-R41). `--career-auto` clicks through and takes `career-*.png` pictures. Not built: the skills screen on a level-up first delivery, the desktop the intro returns to, bit 6's event, the cutscene music.
