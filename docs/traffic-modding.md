# Traffic modding reference

This is the reference for the research traffic crate (`crates/wts-traffic-real`, option `traffic_model = real`). It covers the parameter file, the presets, the model registry and the crash-fault rules. The plan behind it is `docs/traffic-upgrade.md`.

Defaults in this file come from the code. The "source" column repeats what the code comment cites. "Chosen" means the code marks the value as a tuning choice with no published number.

## 1. The parameter file

Every behavior value of the model lives in one JSON object. The file name is `traffic_real.json` (named in the module doc of `params.rs`). The crate takes layers as JSON text through `Params::from_layers` and `Preset::params`. The code that finds the files on disk is outside this crate.

A mod file may set any subset of keys. Missing keys keep the value from the layer below.

### Layer order

1. The built-in defaults (`Params::default()`).
2. The preset layer: `stock`, `realistic` or `busy`.
3. Each mod file, in load order. Later files win.

### Merge rule

Objects merge key by key. Numbers, strings, booleans and arrays replace the whole value. So:

- To change one number, write only that number at its path.
- To change a list (`profiles`, `governed`), write the whole list. Your list replaces the old one.

### Worked example

A mod that gives trucks a longer headway and makes cars more polite to lane changers:

```json
{
  "version": 1,
  "drivers": {
    "truck": { "t_headway": { "mean": 2.3 } },
    "car": { "politeness": { "mean": 0.4 } }
  },
  "mobil": { "yield_p0": 0.5 }
}
```

Result on top of the `realistic` preset:

- Truck headway mean is 2.3 s. Its `sd`, `min`, `max` and `loading` keep the defaults (0.3, 1.0, 3.5, -0.6).
- Car politeness mean is 0.4. `sd`, `min`, `max` and `loading` stay at 0.12, 0.0, 0.5 and -0.4.
- Truck politeness stays at 0.35. To change it too, add `"truck": { "politeness": { "mean": ... } }`.
- The MOBIL yield probability at politeness 0 is 0.5. Everything else, including the preset's fault and avoidance settings, is unchanged.

A mean outside `min` and `max` is clamped on every draw.

## 2. Presets

Each preset is a small layer over the defaults. Files: `crates/wts-traffic-real/data/presets/*.json`.

| Key | stock | realistic | busy |
|---|---|---|---|
| `conflict.yellow_rule` | `treat_as_red` | `logistic` | `logistic` |
| `fault.enabled` | false | true | true |
| `fault.insurance` | `stock` | `full` | `full` |
| `fault.waive_fine` | false | true | true |
| `avoid.enabled` | false | true | true |
| `density_scale` | 1.0 (default) | 1.0 (default) | 1.6 |

- `stock` turns the new consequences off: no fault, the player pays as in the stock game, no active avoidance of the player. It does not select the stock traffic model. The game does that with `traffic_model = stock` (`crates/wts-traffic`).
- `realistic` is the research model with fault assignment, full insurance, fine waiver and active avoidance of the player.
- `busy` is `realistic` with 60 % more spawn density.

Why `stock` keeps `treat_as_red`: the stock AI has no yellow-light rule. This was measured against the stock game. A vehicle stops at yellow unless it physically cannot, so "treat yellow as red" is the closest match. The `logistic` rule is new design. It draws a per-driver stop decision from the time to the stop line.

## 3. Schema

Defaults are the code defaults, before any preset. "ratio" means a unitless multiplier.

### Top level

| Key | Type | Default | Unit | Meaning | Source |
|---|---|---|---|---|---|
| `version` | integer | 1 | none | Schema version. See section 6. | `params.rs` |
| `models` | object | below | none | Which registered model runs each slot. | `params.rs` |
| `drivers` | object | below | mixed | Driver profiles and distributions. | `driver.rs` |
| `idm` | object | below | mixed | Car following. | `idm.rs` |
| `mobil` | object | below | mixed | Lane changes. | `mobil.rs` |
| `merge` | object | below | mixed | Ramps and lane drops. | `merge.rs` |
| `conflict` | object | below | mixed | Junction gap acceptance, yellow and red. | `conflict.rs` |
| `recover` | object | below | mixed | Stuck and crashed vehicles. | `recover.rs` |
| `lod` | object | below | mixed | Density tiers. | `lod.rs` |
| `overtake` | object | below | mixed | Two-lane passing. | `overtake.rs` |
| `fault` | object | below | mixed | Crash fault and consequences. | `fault.rs` |
| `avoid` | object | below | mixed | Avoiding the player. | `avoid.rs` |
| `density_scale` | float | 1.0 | ratio | Multiplier on spawn density. | `params.rs` |

### `models`

| Key | Type | Default | Unit | Meaning | Source |
|---|---|---|---|---|---|
| `follow` | string | `idm_plus` | name | Following model. | `models.rs` |
| `lane_change` | string | `mobil` | name | Lane-change model. | `models.rs` |
| `gap_acceptance` | string | `hcm` | name | Junction gap model. | `models.rs` |

### `drivers`

`drivers.car` and `drivers.truck` each hold a class object (table below). The other keys sit directly under `drivers`.

| Key | Type | Default | Unit | Meaning | Source |
|---|---|---|---|---|---|
| `reaction_expected` | float | 0.7 | s | Median brake reaction, expected event. | Green 2000 |
| `reaction_unexpected` | float | 1.25 | s | Median, unexpected but common event. | Green 2000 |
| `reaction_surprise` | float | 1.5 | s | Median, surprise event. | Green 2000 |
| `reaction_sigma` | float | 0.3 | log-space sigma | Spread of the lognormal reaction time. | Guess, fit later |
| `reaction_ref` | float | 0.7 | s | Driver `reaction` value that counts as the reference driver. | Green 2000 |
| `signal_discretionary` | object | before 0.60, during 0.33, never 0.07 | share | When a free lane change is signaled. Shares are normalized on use. | Gothenburg naturalistic study |
| `signal_forced` | object | before 0.80, during 0.17, never 0.03 | share | Same for forced changes (ramp end, route). | Guess |

Class object, under `car` and `truck`:

| Key | Type | Default | Unit | Meaning | Source |
|---|---|---|---|---|---|
| `profiles` | list of profile | aggressive 0.175 / +1.0, normal 0.65 / 0.0, cautious 0.175 / -1.0 (share / latent mean) | share, z | Driver types. The whole list replaces. | Plan section 3.1 guess, fit later against highD |
| `v0_factor` | dist | car 1.07, truck 1.0 (mean) | ratio of limit | Desired speed over the limit. | NHTSA National Traffic Speeds Survey III (car) |
| `t_headway` | dist | car 1.3, truck 1.9 | s | Desired time headway T. | Car: below highD mean 2.1 to 2.7 s. Truck: Volpe, about 2 s |
| `s0` | dist | car 2.0, truck 3.0 | m | Jam distance. | IDM literature (car) |
| `a_max` | dist | car 1.4, truck 1.1 | m/s² | Maximum acceleration (truck: launch value). | IDM literature |
| `b_comf` | dist | car 2.0, truck 1.5 | m/s² | Comfortable deceleration. | IDM literature |
| `politeness` | dist | car 0.25, truck 0.35 | 0 to 0.5 | MOBIL politeness. | Kesting, Treiber, Helbing 2007. Truck value is a plan guess |
| `lc_threshold` | dist | car 0.2, truck 0.3 | m/s² | MOBIL switching threshold. | MOBIL paper (car) |
| `reaction` | dist | car 0.7, truck 0.8 | s | Brake reaction, expected event. | Green 2000 (car) |
| `gap_mult` | dist | car 1.0, truck 1.1 | ratio | Multiplier on junction critical gaps and follow-up headways. | No source cited |
| `yellow_t50` | dist | car 3.5, truck 4.0 | s | Time to the stop line at which the driver stops half the time. | Dilemma-zone studies. Guess, fit later |
| `yellow_slope` | dist | car 1.5, truck 1.5 | 1/s | Steepness of the stop-probability curve. | No source cited |
| `red_runner_prob` | float | 0.001 | probability | Chance a driver runs a red light. | Plan section 3.6 |
| `governed` | list of `{mph, share}` | car: empty. Truck: 62 / 0.10, 65 / 0.20, 68 / 0.15, 70 / 0.15, 75 / 0.10, 0 / 0.30 | mph, share | Speed limiter table. `mph` 0 means no limiter. Empty means nobody is governed. | Guess, fleets vary |

A profile has `name` (string, default `normal`), `share` (float, default 1.0, normalized within the class) and `latent_mean` (float, default 0.0; above 0 is aggressive, below 0 is cautious).

A dist has `mean`, `sd`, `min`, `max` and `loading`. `loading` (default 0.0, range -1 to 1) is the correlation with the driver's latent value z. Each draw is `clamp(mean + sd * (loading * z + sqrt(1 - loading^2) * e), min, max)`, with `e` a fresh standard normal. A positive `loading` means aggressive drivers get higher values. Defaults:

| Key | car min / max / loading | truck min / max / loading | sd (car / truck) |
|---|---|---|---|
| `v0_factor` | 0.85 / 1.30 / 0.6 | 0.85 / 1.15 / 0.6 | 0.06 / 0.03 |
| `t_headway` | 0.6 / 3.0 / -0.6 | 1.0 / 3.5 / -0.6 | 0.3 / 0.3 |
| `s0` | 1.0 / 4.0 / -0.4 | 1.5 / 5.0 / -0.4 | 0.4 / 0.5 |
| `a_max` | 0.7 / 2.5 / 0.4 | 0.6 / 1.6 / 0.4 | 0.25 / 0.15 |
| `b_comf` | 1.0 / 3.5 / 0.3 | 0.8 / 2.5 / 0.3 | 0.4 / 0.25 |
| `politeness` | 0.0 / 0.5 / -0.4 | 0.0 / 0.5 / -0.4 | 0.12 / 0.12 |
| `lc_threshold` | 0.05 / 0.5 / 0.0 | 0.1 / 0.6 / 0.0 | 0.05 / 0.05 |
| `reaction` | 0.4 / 1.3 / -0.3 | 0.5 / 1.4 / -0.3 | 0.15 / 0.15 |
| `gap_mult` | 0.7 / 1.4 / -0.5 | 0.8 / 1.5 / -0.5 | 0.1 / 0.1 |
| `yellow_t50` | 2.0 / 5.0 / -0.4 | 2.5 / 5.5 / -0.4 | 0.4 / 0.4 |
| `yellow_slope` | 0.5 / 4.0 / 0.0 | 0.5 / 4.0 / 0.0 | 0.3 / 0.3 |

### `idm`

| Key | Type | Default | Unit | Meaning | Source |
|---|---|---|---|---|---|
| `delta` | float | 4.0 | none | Free-acceleration exponent. | Treiber, Hennecke, Helbing 2000 |
| `coolness` | float | 0.99 | none | Blend between IDM and the constant-acceleration heuristic. | Kesting et al. 2010 |
| `lookahead_weight` | float | 1.0 | none | Weight of the leader's-leader term. 1 is the plain minimum, 0 is off. | No source cited |
| `lookahead_headway_mult` | float | 2.0 | ratio | Desired headway multiplier toward the leader's leader. | No source cited |
| `crr` | float | 0.006 | none | Rolling resistance coefficient, both classes. | Wong, Theory of Ground Vehicles |
| `air_density` | float | 1.2 | kg/m³ | Air density. | ISA sea level |
| `cda_car` | float | 0.7 | m² | Drag area of a car (Cd 0.30 x A 2.3). | Typical values |
| `cda_truck` | float | 6.0 | m² | Drag area of a tractor-trailer. | Typical class 8 range |
| `drivetrain_eff` | float | 0.85 | ratio | Engine-to-wheel efficiency. | Typical loaded truck driveline |
| `g` | float | 9.81 | m/s² | Gravity. | Physical constant |

### `mobil`

| Key | Type | Default | Unit | Meaning | Source |
|---|---|---|---|---|---|
| `b_safe` | float | 4.0 | m/s² | Hardest braking a lane change may force on the new follower. | Kesting et al. 2007, Table 1 |
| `hysteresis_s` | float | 4.0 | s | Minimum time between lane changes. | Chosen |
| `min_gap_front_m` | float | 2.0 | m | Minimum bumper gap to the new leader. | Chosen (about s0) |
| `min_gap_rear_m` | float | 2.0 | m | Minimum bumper gap to the new follower. | Chosen (about s0) |
| `truck_len_m` | float | 21.3 | m | Assumed length of a truck follower (70 ft). | FHWA size and weight guidance |
| `truck_front_margin_m` | float | 5.0 | m | Extra room ahead of a truck on top of its length. | Chosen, plan section 3.3 |
| `truck_front_time_gap_s` | float | 1.0 | s | Minimum time gap in front of a truck. | Chosen. CDL manual advice |
| `mandatory_incentive` | float | 100.0 | m/s² | Incentive for a safe mandatory change, so it outranks any discretionary one. | No source cited |
| `keep_side_gain` | float | 0.1 | m/s² | Keep-right preference. Small, since US rules allow passing on the right. | Chosen |
| `reservation_horizon_s` | float | 3.0 | s | Followers further than this from the gap do not yield. | Chosen, plan section 3.3 |
| `yield_p0` | float | 0.3 | probability | Yield probability at politeness 0. | Chosen |
| `yield_slope` | float | 1.4 | per unit politeness | Added yield probability per unit politeness. Politeness 0 to 0.5 spans 0.3 to 1.0. | Chosen |
| `max_yield_decel` | float | 2.5 | m/s² | Cap on a yielding follower's braking. The driver's `b_comf` caps it too. | No source cited |

### `merge`

| Key | Type | Default | Unit | Meaning | Source |
|---|---|---|---|---|---|
| `b_safe` | float | 4.0 | m/s² | Braking the lag vehicle may be asked for. | Kesting et al. 2007 |
| `min_lead_time` | float | 1.0 | s | Minimum time gap to the lead after merging. | Chosen. highD ramp merges (Krajewski et al. 2018) |
| `min_lag_time` | float | 1.0 | s | Minimum time gap the lag keeps behind the merger. | Chosen. HCM 7th ed. ch. 14 |
| `zipper_factor` | float | 0.5 | ratio | Time gaps shrink to this fraction at a lane-drop taper end. | Chosen |
| `ramp_taper_factor` | float | 0.7 | ratio | Same for an ordinary ramp. | Chosen |
| `taper_len` | float | 150.0 | m | Distance from the lane end over which gaps shrink linearly. | Chosen |
| `end_buffer` | float | 10.0 | m | Stop-at-end starts at stopping distance plus this. | Chosen |
| `courtesy_horizon` | float | 4.0 | s | A through vehicle reacts to a merger projected within this travel time. | Chosen |
| `max_courtesy_decel` | float | 2.0 | m/s² | Hardest ease-off offered to a merger. | Chosen. Treiber and Kesting 2013 |
| `move_left_politeness` | float | 0.1 | 0 to 0.5 | Politeness at or above which a driver moves left for a merger. | Chosen |
| `truck_len` | float | 10.0 | m | Vehicles at least this long count as trucks for the emergency braking limit. | No source cited |
| `speed_up_frac` | float | 0.8 | fraction of `a_max` | Acceleration used to reach a gap. | Chosen |

### `conflict`

| Key | Type | Default | Unit | Meaning | Source |
|---|---|---|---|---|---|
| `yellow_rule` | string | `logistic` | `logistic` or `treat_as_red` | How a yellow onset is decided. | NCHRP 3-95 style (logistic). Stock behavior (treat as red) |
| `four_lane` | bool | false | none | Major road has four lanes. | HCM |
| `tc_major_left` | float | 4.1 | s | Critical headway, major left, two lanes. | HCM 7th ed. Exhibit 20-12 |
| `tc_minor_right` | float | 6.2 | s | Minor right. | same |
| `tc_minor_through` | float | 6.5 | s | Minor through. | same |
| `tc_minor_left` | float | 7.1 | s | Minor left. | same |
| `tc4_major_left` | float | 4.1 | s | Major left, four lanes. | same |
| `tc4_minor_right` | float | 6.9 | s | Minor right, four lanes. | same |
| `tc4_minor_through` | float | 6.5 | s | Minor through, four lanes. | same |
| `tc4_minor_left` | float | 7.5 | s | Minor left, four lanes. | same |
| `heavy_tc` | float | 1.0 | s | Heavy-vehicle critical gap addition, two lanes. | same |
| `heavy_tc4` | float | 2.0 | s | Same, four lanes. | same |
| `grade_right` | float | 0.1 | s per % grade | Grade addition, minor right. | same |
| `grade_through_left` | float | 0.2 | s per % grade | Grade addition, minor through and left. | same |
| `tf_major_left` | float | 2.2 | s | Follow-up headway, major left. | same |
| `tf_minor_right` | float | 3.3 | s | Minor right. | same |
| `tf_minor_through` | float | 4.0 | s | Minor through. | same |
| `tf_minor_left` | float | 3.5 | s | Minor left. | same |
| `heavy_tf_major` | float | 0.9 | s | Heavy-vehicle follow-up addition, major left. | same |
| `heavy_tf_minor` | float | 1.0 | s | Heavy-vehicle follow-up addition, minor movements. | same |
| `tc_roundabout` | float | 5.19 | s | Roundabout entry critical headway, single lane. | HCM 6th ed. ch. 22 |
| `tf_roundabout` | float | 3.19 | s | Roundabout follow-up headway. | same |
| `heavy_tc_roundabout` | float | 1.0 | s | Heavy-vehicle addition. | Chosen |
| `heavy_tf_roundabout` | float | 1.0 | s | Heavy-vehicle addition. | Chosen |
| `ease_per_10s` | float | 0.03 | fraction per 10 s waited | Critical gap shrinks as a driver waits. | Chosen. Mahmassani and Sheffi 1981 |
| `ease_floor` | float | 0.8 | ratio | Floor of the easing multiplier. | Chosen |
| `red_decay_s` | float | 0.7 | s | Decay time of red-runner entry probability. | Chosen. Bonneson and Zimmerman, TTI 2004 |
| `red_cutoff_s` | float | 3.0 | s | After this much red nobody enters. | Chosen |
| `red_scale` | float | 1.0 | ratio | Scale on red entries for a runner. The runner share is `red_runner_prob`. | Chosen |

### `recover`

| Key | Type | Default | Unit | Meaning | Source |
|---|---|---|---|---|---|
| `stuck_speed` | float | 0.5 | m/s | Below this, a vehicle that wants to move is stuck. | Chosen, plan section 3.8 |
| `stuck_timeout_s` | float | 60.0 | s | A stuck vehicle nobody sees is removed after this. | Chosen |
| `revive_timeout_s` | float | 120.0 | s | A stuck vehicle that is seen is revived after this. Must be at least `stuck_timeout_s` to matter. | Chosen |
| `crash_clear` | bool | true | none | Remove crashed vehicles once unseen. When false they fall to the stuck rules. | Plan section 3.8 |

### `lod`

| Key | Type | Default | Unit | Meaning | Source |
|---|---|---|---|---|---|
| `full_m` | float | 500.0 | m | Full-model radius. | Design, plan section 3.9 |
| `simple_m` | float | 2000.0 | m | Simplified-model radius. | Design, plan section 3.9 |
| `hyst_m` | float | 50.0 | m | Hysteresis half-band at each boundary. | No source cited |
| `segment_len` | float | 100.0 | m | Queue-model segment length. | SUMO mesoscopic default is 98 m (Eissfeldt 2004) |
| `jam_spacing` | float | 7.5 | m | Jam spacing per lane (vehicle 5.5 plus s0 2.0). | Treiber, Hennecke, Helbing 2000 |
| `capacity_headway` | float | 2.0 | s | Capacity headway per lane (1800 veh/h/lane). | HCM 7th ed. basic segment |
| `idm_t` | float | 1.5 | s | IDM time headway for the queue model. | Treiber, Hennecke, Helbing 2000 |
| `idm_s0` | float | 2.0 | m | IDM minimum gap for the queue model. | same |
| `idm_delta` | float | 4.0 | none | IDM exponent for the queue model. | same |
| `min_speed` | float | 1.0 | m/s | Crawl speed for exit times in a jam. | No source cited |
| `pos_noise` | float | 0.5 | fraction of slack | Position noise range when materializing a vehicle. | No source cited |
| `speed_noise` | float | 0.05 | relative sigma | Speed noise when materializing. | Design |

### `overtake`

| Key | Type | Default | Unit | Meaning | Source |
|---|---|---|---|---|---|
| `deficit_trigger` | float | 2.222 (8 km/h) | m/s | Leader speed deficit that makes a driver want to pass. | Chosen. NCHRP 605 |
| `patience_base` | float | 12.0 | s | Time following below desired speed before wanting to pass (latent 0). | Chosen. NCHRP 605 |
| `patience_latent_k` | float | 0.35 | none | Patience scales by `exp(-k * latent)`. | Chosen |
| `patience_mult_min` | float | 0.4 | ratio | Lower clamp of the patience multiplier. | Chosen |
| `patience_mult_max` | float | 2.5 | ratio | Upper clamp. | Chosen |
| `accel_frac` | float | 0.8 | fraction of `a_max` | Acceleration used while passing. | Chosen |
| `return_gap_t` | float | 1.0 | s | Time headway left ahead of the passed vehicle before moving back. | AASHTO d3. Chosen |
| `return_gap_min` | float | 9.0 | m | Minimum return gap (30 ft). | AASHTO d3 low end |
| `margin_t` | float | 2.0 | s | Time margin to the oncoming vehicle to start a pass. | NCHRP 605 clearances of 1 to 3 s |
| `abort_margin_t` | float | 1.0 | s | Margin below which a started pass aborts. | Chosen |
| `abort_point` | float | 0.5 | fraction alongside | After this point the pass always completes. | AASHTO point of no return. Chosen |
| `max_pass_t` | float | 25.0 | s | A pass still running after this is aborted if before the abort point. | Chosen |
| `min_sight` | float | 137.0 | m | Minimum passing sight distance. | MUTCD 2009 Table 3B-1 (450 ft) |
| `max_start_gap` | float | 60.0 | m | Only start from a leader at most this far ahead. | Chosen |

### `fault`

| Key | Type | Default | Unit | Meaning | Source |
|---|---|---|---|---|---|
| `enabled` | bool | true | none | Assign fault at all. False is the stock behavior: no fault, the player pays. | Owner decision 2026-12-10 |
| `insurance` | string | `full` | `full`, `partial`, `stock` | Who pays the player's damage when the AI is at fault. | Owner decision 2026-12-10 |
| `partial_share` | float | 0.5 | fraction | Player's share of damage under `partial`. Clamped to 0 to 1. | No source cited |
| `waive_fine` | bool | true | none | Waive the stock fine when the AI is at fault. | Owner decision 2026-12-10 |
| `lc_recent_s` | float | 3.0 | s | A lane change counts as recent for rule 3 within this time. | Chosen |
| `lc_gap_headway` | float | 0.5 | s | A rear gap under this headway at the changer's speed is unsafe. | Chosen |
| `lc_gap_min` | float | 2.0 | m | Floor of the unsafe rear gap (about s0). | Chosen |
| `rear_tol` | float | 1.0 | m | Slack for "the follower's front is at the leader's rear". | Chosen |
| `reverse_v` | float | -0.5 | m/s | A leader slower than this is reversing: no rear-end fault. | Chosen |

The presets set `enabled`, `insurance` and `waive_fine` (section 2), so these defaults apply only when no preset is used.

### `avoid`

| Key | Type | Default | Unit | Meaning | Source |
|---|---|---|---|---|---|
| `enabled` | bool | true | none | Brake or swerve for the player and never finish a lane change into the truck's footprint. | Owner decision 2026-12-10 |
| `ttc_factor` | float | 1.0 | ratio | Act when time to collision is below `ttc_factor` x reaction + `brake_buildup_s`. | Chosen. Green 2000 |
| `brake_buildup_s` | float | 0.3 | s | Brake build-up time after the reaction. | Green 2000 (0.2 to 0.4 s) |
| `ttc_floor` | float | 1.0 | s | Lower bound of the action threshold. | Chosen |
| `emergency_use` | float | 1.0 | fraction | Share of the class emergency deceleration the driver may use. | No source cited |
| `margin` | float | 1.0 | m | Distance kept from the player's rear when computing the needed braking. | Chosen |
| `abort_progress` | float | 0.6 | fraction | Below this lane-change progress an overlapping change aborts. Past it the change still aborts while any overlap remains. | Chosen |

## 4. Extension point

Three model slots are replaceable. Each is a Rust trait in `crates/wts-traffic-real/src/models.rs`:

| Slot (`models` key) | Trait | Built-in name |
|---|---|---|
| `follow` | `FollowModel` | `idm_plus` |
| `lane_change` | `LaneChangeModel` | `mobil` |
| `gap_acceptance` | `GapModel` | `hcm` |

A mod crate registers a constructor under a new name with `Registry::add_follow`, `add_lane_change` or `add_gap`. The constructor is a plain `fn() -> Box<dyn Trait>`. The mod's data file then selects it by name:

```json
{ "models": { "follow": "my_follow" } }
```

`Registry::build` looks the name up. The latest registration of a name wins. A name nobody registered returns the error `unknown follow model 'my_follow'` (or `lane_change`, `gap_acceptance`). The traits are `Send + Sync`. A model reads its numbers from `Params`. `Params` has no free-form section, so a mod model with its own settings must load them from its own data.

```rust
use wts_traffic_real::core::{DriverParams, Neighbor};
use wts_traffic_real::idm::{self, Ego};
use wts_traffic_real::models::{FollowModel, Registry};
use wts_traffic_real::params::Params;

struct GentleFollow;
impl FollowModel for GentleFollow {
    fn accel(&self, prm: &Params, ego: &Ego, p: &DriverParams,
             leader: Option<&Neighbor>, leader2: Option<&Neighbor>) -> f32 {
        // Start from the built-in model and soften braking.
        idm::accel(&prm.idm, ego, p, leader, leader2).max(-3.0)
    }
}

fn register(reg: &mut Registry) {
    reg.add_follow("gentle", || -> Box<dyn FollowModel> { Box::new(GentleFollow) });
}
```

`LaneChangeModel::decide(&self, prm, inp: &LcInput, p: &DriverParams, keep_side_bias: f32) -> LcDecision` and `GapModel::{critical_gap, follow_up}` work the same way. `models.rs` has the exact signatures.

### Driver profiles need no code

A profile is data. To add an "elderly" type, replace the list. Arrays replace whole, so the list must hold every profile you want:

```json
{
  "drivers": {
    "car": {
      "profiles": [
        { "name": "normal",  "share": 0.80, "latent_mean": 0.0 },
        { "name": "elderly", "share": 0.20, "latent_mean": -1.5 }
      ]
    }
  }
}
```

`latent_mean` shifts every trait whose `loading` is not zero (section 3). Shares are normalized within the class.

## 5. Crash fault

Stock assigns no fault. The player pays for every contact. This crate adds fault assignment as new design. It is not a stock rule. Stock fine and damage amounts still come from the stock rules (`wts-rules`, `wts-drive`) and are passed in. The fault code never computes them. It only decides who pays.

Fault is decided for every contact that involves the player. Contacts between two AI vehicles get no verdict.

### Rule order

The first rule that matches wins.

1. Red light: exactly one party entered the conflict zone on red. That party is at fault (`red_light`).
2. Failed to yield: exactly one party entered a conflict zone without priority and without an accepted gap, and the other had priority. The first is at fault (`failed_to_yield`).
3. Unsafe lane change or merge: exactly one party changed lane within `lc_recent_s` and left a rear gap below `max(speed x lc_gap_headway, lc_gap_min)`. That party is at fault. The rule is `unsafe_merge` if the change was a merge (ramp, lane drop), otherwise `unsafe_lane_change`.
4. Rear-end: both in the same lane and the rear vehicle's front is at the leader's rear (within `rear_tol`). The follower is at fault (`rear_end`), unless the leader is reversing (speed below `reverse_v`). A leader that cut in recently is already caught by rule 3.
5. Anything else is `unknown`.

The rules use common traffic-law principles only: red-light violation, failure to yield, unsafe lane change or merge, and following too closely. They carry no jurisdiction-specific text.

### What is logged

Each player contact adds one entry to the fault log. It holds 256 entries. Later ones are dropped. An entry holds:

- The contact: time, closing speed, and the conflict zone (none outside a junction).
- Both parties: id, whether it is the player, class, lane, position along the lane, speed, acceleration, length, turn signal, time since the last lane change, lane it came from, accepted rear gap, and the red-light, yield, priority and merge flags.
- The verdict: which party is at fault (A, B or unknown) and the deciding rule.

### Consequences

When the AI is at fault, `fault.insurance` sets who pays the player's damage:

| Option | Player pays |
|---|---|
| `full` | No damage cost. The other driver's insurance pays all of it. |
| `partial` | `partial_share` of the stock damage cost (default 0.5). |
| `stock` | The full stock damage cost, fault or not. |

`waive_fine` true removes the stock fine when the AI is at fault. False keeps it.

If the player is at fault, or the verdict is `unknown`, the stock fine and damage apply. With `fault.enabled` false every verdict is `unknown`, so everything stays stock.

## 6. Versioning and invalid files

`version` is the schema version of the file. This crate writes 1, and every preset sets 1. The crate does not check the value today. A mod should write `"version": 1` so a later schema can reject or convert older files.

`Params::from_layers` and `Preset::params` return `Err(String)` for an invalid file. Nothing panics, and no partial result is used.

- Text that is not valid JSON: `layer N: <parser message>`. `N` counts from 0 over the layers passed in. With `Preset::params` the preset is layer 0, so the first mod file is layer 1.
- A key with the wrong type, such as a string where a number belongs: the message from the type check, with the key name.
- A layer that is valid JSON but not an object: it replaces the whole tree, and the type check then fails.
- An unknown model name: reported later by `Registry::build` (section 4).

Unknown keys are ignored without a message, so a misspelled key does nothing. Check key names against section 3.
