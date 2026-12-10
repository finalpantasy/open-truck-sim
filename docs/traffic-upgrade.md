# AI traffic upgrade: beyond stock (draft 2026-12-10)

Stock AI traffic is the most common complaint about the game's driving world. This plan says what players
complain about, which stock rule causes each complaint, what modding cannot reach, and how Open Truck Sim gets
past it. Parity comes first (AGENTS.md): the stock model stays the default and the upgrade is an option,
`traffic_model = stock | real`, built after the stock model passes its side-by-side and telemetry checks.

Sources: player posts (SCS forum, Steam discussions, mod pages), our clean-room specs (`traffic.md` T,
`traffic-complete.md` TC in the RE workspace), traffic-engineering literature and open trajectory datasets
(links at the end). Complaint counts are distinct threads seen, not a survey.

## 1. What players complain about

Ranked by threads found (n) and their reply counts; about 25 threads from 2013 to 2026, mostly Steam and the
SCS forum (Reddit could not be read). A 2026 SCS forum poll on traffic common sense: 32 votes, 91 % agree.

| # | Complaint | n | What players see |
|---|---|---|---|
| 1 | Merges and on-ramps | 8 | AI merges as if the truck were not there, hits its side, or stops dead at the ramp end; it yields only when the cab is already ahead |
| 2 | Brake checks and sudden stops | 8 | A car passes, moves in front, then slows well below the truck's speed; hard stops at greens, yellows and limit changes; one heavy-haul driver counts 2-3 per 500-800 miles |
| 3 | Right of way | 7 | Cars turn left across the truck on green; AI drives into the truck at junctions where the truck has priority; a red light run on a ramp |
| 4 | Unfair fines | 5 | The game assigns no fault, so the player pays for crashes the AI caused |
| 5 | Gridlock and stuck AI | 8 | Two AI trucks block a highway for over an hour; a bus sideways across both lanes; AI frozen until it despawns or the player reloads |
| 6 | Cutting in | 6 | AI pulls out in front from fuel stations and toll gates, or changes into the truck's lane after passing |
| 7 | Thin city traffic | 4 | Fewer cars in cities since 1.57; raising mod spawn values does nothing |
| 8 | Speed | 5 | Too slow or too strict to the limit (real US freeway traffic runs 3-15 mph over); trucks accelerate like cars |
| 9 | Overtaking | 4 | No passing of slow traffic; trucks block middle and left lanes |
| 10 | Roundabouts | 3 | Inner-lane exits without checking the outer lane |
| 11 | Escorts | 4 | Special-transport escorts stop suddenly; AI hits the rear escort |
| 12 | Pop-in | 2 | Cars appear close ahead and in the mirrors |

Some players defend the AI as predictable and blame player driving; they appear in most threads. SCS patch
notes since 1.50 list map-specific AI fixes only, no change to merging, yielding or braking.

## 2. Why stock does it

Stock gives each AI driver two random traits, safety `s` in [0.3, 1] and patience `p` in [0, 1] (T 5.1).
Everything else is fixed in code.

| Complaint | Stock rule behind it (spec section) |
|---|---|
| Brake checks | A light at yellow or red is a stopped leader; braking starts at 1.1 x the planned distance and may reach the class deceleration limit (9 m/s² car, 7 truck). There is no "can I still stop" test at yellow. Curve, weather and uneven-road speed requests are hard stops (T 5.2-5.5, T 10-11). |
| Cutting in | The lane-change gap check is a time gap times the follower's speed. The player's turn signal reserves nothing: AI sees the truck only once it is on the lane (T 8, T 18.17). |
| Merges | No yield to a merging vehicle at all; lane joins and merges depend on prefab conflict flags, some of which skip the right-of-way test (T 7, T 20.12). |
| Right of way | Priority is a class rank from prefab records; equal classes go nearest first with a 1.5 s bias. No left-turn-yields rule exists in code. A car that cannot stop takes priority (T 10-11). |
| Gridlock | A stuck vehicle is never revived or removed; only contact starts a revive. Crash calm only lowers spawning for about 45 s (T 13, TC 9). |
| Thin cities, pop-in | Count limit 50 x `g_traffic`; spawn 80-600 m ahead outside the camera cone; removal after 4 s unseen (TC 2, TC 10). |
| Uniform speed | Lane speed band 0.95-1.10 x the limit; `s` and `p` only shift gaps and braking onset (T 5.2-5.4). |

### What modding cannot reach

`traffic_data.sii` exposes 8 values (spawn and remove distances, vehicle count, drag-length limits). Vehicle
files set power, mass, deceleration limit and spawn ratios; prefabs set priorities. The decision model itself
is fixed in code: every `ai_*` coefficient, the trait ranges, the following rule, the lane-change checks, the
yield and overtake rules. This is why mods change density and speed but not merging, yielding or brake checks.

## 3. Target behavior

The models below are the standard ones in traffic engineering, chosen because they are cheap per vehicle,
stable, and calibrated on public trajectory data.

1. **Driver traits.** One latent aggressiveness value per driver moves desired speed factor, time headway,
   acceleration, comfortable deceleration, politeness, gap acceptance and reaction time together. Start with
   about 15-20 % aggressive, 60-70 % normal, 15-20 % cautious (a starting guess), then fit to data. Driver
   parameters are drawn correlated, not independently (Kim and Mahmassani). Trucks get their own
   distributions: speed factor about 1.0 of the limit with a small spread, longer headways, and power-limited
   acceleration, a = min(about 1.1 m/s² at launch, P/(m v)) minus grade, rolling and air drag, with the
   200 lb/hp design truck for grades. The US federal speed-limiter rule was withdrawn in 2025, so governed
   speeds vary by fleet, not by law.
2. **Following: IDM+** (Treiber-Kesting) with the constant-acceleration heuristic, so a car that is cut in on
   does not overreact, and look-ahead to the leader's leader so braking starts early. Brake reaction per
   driver from a lognormal: about 0.7 s when expected, 1.25 s for an unexpected but common event, 1.5 s for a
   surprise (Green 2000). Hard clamp at the emergency deceleration.
3. **Lane changes: MOBIL** (politeness p 0-0.5, safe deceleration 4 m/s², threshold 0.2 m/s², keep-right bias
   by country; US allows passing on the right). A hysteresis timer stops lane hopping. A driver who signals
   reserves the target gap: AI followers within about 3 s of that gap ease off or let the truck in, with a
   probability set by politeness. AI never takes a gap shorter than a truck's length plus margin in front of a
   truck. AI signals before 60 % of lane changes, during 33 % and never for 7 % (Gothenburg study), more often
   for planned changes than forced ones.
4. **Merging.** Ramp vehicles project onto the through lane; through vehicles with a free lane to the left move
   over, others ease off. Zipper merge at lane drops, at the taper end.
5. **Intersections.** Conflict zones built from prefab intersection records. Unprotected turns use gap
   acceptance with Highway Capacity Manual critical gaps (base: major left 4.1 s, minor right 6.2-6.9 s, minor
   through 6.5 s, minor left 7.1-7.5 s; plus 1-2 s for heavy vehicles and 0.1-0.2 s per percent of grade) and
   follow-up headways (2.2-4.0 s, plus 0.9-1.0 s for heavy vehicles), drawn per driver, shrinking slowly
   with waiting time.
   Do not enter a box you cannot leave. All-way stops are first come first served. A deadlock breaker gives
   way after a timeout.
6. **Yellow lights.** Stop or go from time to the stop line with a per-driver logistic curve and reaction time,
   centred so that a driver at the yellow duration from the line stops about half the time. Red-light running
   is a per-driver flag at about 0.1 % of entering vehicles (US measurements range 0.05-0.6 %), mostly in the
   first second of red, never a side effect of braking too late.
7. **Two-lane overtaking.** A state machine: speed deficit trigger, oncoming gap and sight distance check, pass,
   abort or return.
8. **Recovery.** A vehicle stuck for a set time is removed when unseen, or revived off-road when seen. A crash
   between AI vehicles clears once both are out of view.
9. **Density and spawning.** Three tiers: full model within about 500 m, a single-lane simplified model to
   about 2 km, and a queue model per 100 m road segment beyond (as in SUMO's mesoscopic mode, which runs up to
   100 times faster than the full model). Vehicles enter from the counts behind occluders,
   over crests or from side roads, with position and speed drawn to match the road's density, so the player
   never sees a car appear or a density jump. City density comes from time of day and city size.

## 4. How we will know it is right

- **Data, not pictures.** A headless harness runs the benchmark routes and writes per-lane flow, density,
  speed, time headway, accepted gaps, lane changes per km per hour and time-to-collision. Targets:
  - headway and gap distributions and the fundamental diagram shape from the highD drone dataset (German
    freeways; shape only). Mean time headway by follower and leader: car behind car 2.1-2.7 s, truck behind
    car 2.35-3.4 s, truck behind truck 2.3-3.2 s (inner to outer lane). US trucks follow at about 2 s (Volpe
    naturalistic study);
  - speeds per road class from the NHTSA National Traffic Speeds Survey III (US freeways: 85th percentile
    78 mph, 70 % over the limit);
  - intersection gap acceptance from the inD and rounD datasets and HCM tables.
- **Complaint tests.** One scripted scenario per complaint, each with a pass rule, for example: no AI vehicle
  decelerates harder than 3 m/s² within 3 s of moving in front of the truck; on a ramp, the truck finds a gap
  within the ramp length in at least 95 % of seeded runs; no vehicle runs a red except the rare-flag drivers.
- **Soak.** One hour of traffic with no stuck or crashed cars (goal M3), and a count of AI-AI conflicts.
- **Cost.** Release-build Tracy numbers on the benchmark route; the upgrade may not make the route slower
  than the stock model (AGENTS.md).

## 5. Where it goes in the code

`crates/wts-traffic` today runs a 64-car pool at 30 Hz in one job, with the stock following rule, lane speed
bands, signals and spawn zones; it has no lane changes, right of way, yielding or revive yet
(`docs/traffic.md`). The stock pieces still missing (lane changes, overtaking, right of way, revive, the 4 s
removal rule) are built first, for parity. The upgrade then goes in new files next to them, behind the
`traffic_model` option: `driver.rs` (traits), `idm.rs`, `mobil.rs`, `merge.rs`, `conflict.rs` (shared with
stock right of way), `recover.rs`, `lod.rs`. Data layout moves to struct-of-arrays per lane with a sorted
position index, so the pool can grow from 64 to several hundred near vehicles with no allocation in a frame.

## 6. Order of work

1. Finish the stock model: lane changes and overtaking (T 8-9), right of way from conflict zones (T 10), revive
   and the 4 s removal rule. Pass the side-by-side and telemetry checks.
2. Build the measurement harness and record stock numbers on the benchmark routes.
3. Driver traits plus IDM+ behind the option; compare against highD and NHTSA.
4. MOBIL with signal reservation, then merging.
5. Intersections: gap acceptance, yellow decision, deadlock breaker.
6. Recovery, then the three density tiers and occluded spawning.
7. Two-lane overtaking.

## 7. Open questions

- Whether the "real" model ships as a single option or as presets (stock, realistic, busy).
- How far the player's turn signal should be honored (always, or by AI politeness).
- Whether AI emergency vehicles and police pursuit belong in this plan or a later one.

## Sources

- Player reports: [SCS forum, brake checks 2026](https://forum.scssoft.com/viewtopic.php?p=2140760),
  [ATS Steam discussion](https://steamcommunity.com/app/270880/discussions/0/3038228110738138139),
  [ETS2 Steam discussion](https://steamcommunity.com/app/227300/discussions/0/1733213724890278880),
  [SCS forum, city density](https://forum.scssoft.com/viewtopic.php?p=2116815)
- Models: [IDM](https://traffic-simulation.de/info/info_IDM.html), [MOBIL](https://traffic-simulation.de/info/info_MOBIL.html),
  [Treiber-Kesting](https://arxiv.org/pdf/0803.4063), [SUMO vehicle types](https://sumo.dlr.de/docs/Definition_of_Vehicles,_Vehicle_Types,_and_Routes.html),
  [SUMO sublane model](https://sumo.dlr.de/docs/Simulation/SublaneModel.html)
- Calibration: [Kurtc-Treiber IDM calibration](https://www.arxiv.org/abs/1610.03124)
- Intersections: [PTV Visum critical gaps (HCM)](https://cgi.ptvgroup.com/vision-help/VISUM_2024_ENG/Content/1_Benutzermodell%20IV/1_5_Vorfahrtsgeregelte%20Knoten.htm),
  [NCHRP 3-95 yellow and dilemma zone](https://onlinepubs.trb.org/onlinepubs/nchrp/docs/NCHRP03-95_FR.pdf)
- Human factors: [Green 2000 brake reaction](https://drivingresearch.pages.dev/catalog/green-2000-perception-brake-times/),
  [NHTSA speeds survey III](https://www.nhtsa.gov/sites/nhtsa.gov/files/traffic_tech/812489_tt-national-traffic-speeds-survey-iii-2015.pdf)
- Data: [highD](https://arxiv.org/pdf/1810.05642.pdf), [inD](https://arxiv.org/pdf/1911.07602),
  [rounD](https://arxiv.org/pdf/2007.08463.pdf), [I-24 MOTION](https://arxiv.org/abs/2301.11198)
