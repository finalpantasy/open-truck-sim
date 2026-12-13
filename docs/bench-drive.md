# Driving baseline: stock ATS and our truck on the same input scripts

Recorded 2026-12-05 from American Truck Simulator 1.62 (telemetry game version 65544) and from
`wts-drive` after the two matching passes of the same day (section "Matching passes" below). The tables report stock next to ours and the
difference. They do not say which side is more realistic.

## What was run

Truck on both sides: Kenworth W900, 6x4 chassis, ISX15 550 engine, 18-speed gearbox with
retarder, no trailer. Stock reports 18 forward gears, differential ratio 3.25 and an rpm limit
of 2000 for it.

Stock road: the longest level straight lane run in the ATS map, found by
`wts-baseline straights` in the `wts-nav` graph. It is 2,156 m long at height 3.80 m, with a
113 km/h limit. The truck starts 30 m into it at `22143.0, 3.80, 484.0`, in the right lane, and
the scripts use 1,900 m. Traffic is off (`g_traffic 0`). Our side uses a level strip of its own
with no map.

Scripts (`crates/wts-baseline/src/script.rs`, one copy compiled into both sides):

| script | inputs |
|---|---|
| `accel` | no pedals for 3 s; throttle 1 to the end of the strip; brake 1 to a stop |
| `brake_full` | no pedals for 3 s; throttle 1 to 60 mph; brake 1 to a stop |
| `brake_half` | no pedals for 3 s; throttle 1 to 60 mph; brake 0.5 to a stop |
| `coast_gear` | no pedals for 3 s; throttle 1 to 60 mph; no pedals to the end of the strip or 2 m/s; brake 1 to a stop |
| `turn` | no pedals for 3 s; throttle 0.3 x (20 mph - speed in m/s), clamped 0 to 1, for 25 s; the same with steering 0.05 to the right for 4 s; brake 1 to a stop |
| `turn_45` | the same as `turn` at 45 mph (label `steer-a`) |
| `steer_step` | no pedals for 3 s; throttle 0.3 x (40 mph - speed in m/s), clamped 0 to 1, for 25 s; the same with steering 0.2 to the right for 1.5 s, then 0.2 to the left for 1.5 s; brake 1 to a stop (label `steer-a`) |

The scripts depend only on simulated time, speed and distance along the strip. Each step of a
script is decided from the latest tick of its own simulation.

## How the stock game is driven and read

- Launch: Roadwright's `rw-run launch --bridge --preview usa --home <own folder under run/>`,
  through `wts-baseline drive`, at BelowNormal priority, at most two games at once. The game is muted and uses its own home folder. No profile
  in Documents is touched.
- Truck: `wts-baseline drive-mod` writes a start mod at run time from the player's install. It
  holds the preview save's `vehicle.sui` with the chassis, engine and gearbox lines pointed at
  the parts above, plus the map header. The mod is generated under `run/` and is not in the repo.
- Telemetry: the `rw_bridge` SCS telemetry plugin, read over its named pipe once per telemetry
  frame. The game runs with `t_locked_fps 60`, so one telemetry frame is one 1/60 s simulation
  step at any frame rate. Each frame gives speed, local acceleration, gear, rpm, position,
  heading and the pedals the game used.
- Inputs: the bridge's SCS input device (`steering`, `throttle`, `brake` axes), set once per
  telemetry frame with the script's values. Pedal and steering values are the same in every
  run. The curve's phases start at the frame where the game reports the new pedal values as
  its input, so the pipe's delay is not in the numbers.
- Lane keeping: on the straight scripts the stock side adds a small steering correction
  (0.01 per metre off the line plus 0.5 per radian of heading error, at most 0.15). Our strip
  needs none and gets steering 0. During the 4 s of `turn` both sides get exactly 0.05. The `default` and `default-r2` launches steered left by mistake (the axis sign was wrong in the first build of the driver) and the later ones right; the `turn` rows are magnitudes.
- Settings: typed into the game's console over the bridge after the truck is placed
  (`g_brake_intensity 2.0`), then read back from `game.log.txt`. The echo is in each curve
  file's header.
- Scripts after the first in a launch start with `cheat teleport` back to the start point and
  6 s of rest. The driver checks position, heading and speed before each run.

Our side: `cargo run --release -p wts-drive --example drive_scripts`. It makes the truck with
`Tuning::default()`, applies the named settings that our tuning has, runs at 120 Hz and writes
every second tick. Steering is in absolute mode on both sides (the command is the steering
value).

## Raw curves

`bench/drive/stock/<label>/<script>.csv.gz` and `bench/drive/ours/<label>/<script>.csv.gz`.
Gzip of a text table: `# key: value` header lines, then one line of integers per 1/60 s with
the columns `t_us, phase, speed_mm_s, along_mm, side_mm, gear, rpm_x10, throttle_pm, brake_pm,
steer_right_pm, accel_mm_s2, yaw_urad, pitch_urad`. Phase 0 is the 3 s of rest, 1 the run-up,
2 the manoeuvre, 9 the stop after it. `accel_mm_s2` is the game's own forward acceleration
channel on the stock side and the speed difference between ticks on ours.

<!-- tables:begin -->

## Default settings: stock and ours

Difference is (ours - stock) / stock.

| script | number | stock | ours | difference, % |
|---|---|---:|---:|---:|
| accel | 0 to 30 mph, s | 8.82 | 8.98 | +1.9 |
| accel | 0 to 60 mph, s | 21.95 | 22.08 | +0.6 |
| accel | 0 to 60 mph distance, ft | 1101 | 1099 | -0.1 |
| accel | speed at 10 s, mph | 34.85 | 34.67 | -0.5 |
| accel | speed at 20 s, mph | 55.53 | 55.17 | -0.6 |
| accel | speed at 30 s, mph | 71.52 | 71.23 | -0.4 |
| accel | speed at 45 s, mph | 90.61 | 90.51 | -0.1 |
| accel | speed at 500 m, mph | 67.66 | 67.60 | -0.1 |
| accel | speed at 1000 m, mph | 87.64 | 87.68 | +0.0 |
| accel | speed at 1500 m, mph | 97.47 | 97.30 | -0.2 |
| accel | speed at the end of the strip, mph | 99.08 | 99.12 | +0.0 |
| accel | time to the end of the strip, s | 63.03 | 63.22 | +0.3 |
| accel | gear changes to 60 mph | 5 | 5 | +0.0 |
| brake_full | 0 to 60 mph, s | 21.95 | 22.12 | +0.8 |
| brake_full | speed when the brake goes on, mph | 60.09 | 60.11 | +0.0 |
| brake_full | stopping distance, ft | 107.9 | 110.9 | +2.8 |
| brake_full | stopping time, s | 2.43 | 2.49 | +2.3 |
| brake_full | mean deceleration (v2 / 2d), g | 1.119 | 1.089 | -2.6 |
| brake_full | peak deceleration over 0.25 s, g | 1.325 | 1.238 | -6.6 |
| brake_full | time from brake on to 0.5 g, s | 0.05 | 0.05 | +0.0 |
| brake_half | 0 to 60 mph, s | 21.95 | 22.12 | +0.8 |
| brake_half | speed when the brake goes on, mph | 60.09 | 60.11 | +0.0 |
| brake_half | stopping distance, ft | 155.1 | 153.3 | -1.1 |
| brake_half | stopping time, s | 3.42 | 3.38 | -1.2 |
| brake_half | mean deceleration (v2 / 2d), g | 0.778 | 0.788 | +1.2 |
| brake_half | peak deceleration over 0.25 s, g | 0.998 | 1.075 | +7.7 |
| brake_half | time from brake on to 0.5 g, s | 0.17 | 0.13 | -20.0 |
| coast_gear | speed when the pedals are let go, mph | 60.09 | 60.11 | +0.0 |
| coast_gear | speed 5 s later, mph | 56.75 | 56.58 | -0.3 |
| coast_gear | speed 10 s later, mph | 52.52 | 52.40 | -0.2 |
| coast_gear | speed 20 s later, mph | 45.26 | 45.00 | -0.6 |
| coast_gear | speed 30 s later, mph | 37.69 | 37.37 | -0.8 |
| coast_gear | speed 45 s later, mph | 27.19 | 26.59 | -2.2 |
| coast_gear | mean deceleration, first 10 s, m/s2 | 0.339 | 0.345 | +1.7 |
| coast_gear | mean deceleration, first 30 s, m/s2 | 0.334 | 0.339 | +1.5 |
| coast_gear | gear 10 s later | 17 | 17 | +0.0 |
| turn | speed before the steering input, mph | 19.36 | 19.36 | +0.0 |
| turn | speed, last 2 s of steering, mph | 19.37 | 19.36 | -0.0 |
| turn | steering as the simulation used it | 0.019 | 0.019 | +0.0 |
| turn | yaw rate, last 2 s, deg/s | 0.91 | 0.91 | -0.0 |
| turn | yaw rate per unit of steering used, deg/s | 48.2 | 48.2 | -0.1 |
| turn | turn radius (speed / yaw rate), m | 543.0 | 543.0 | -0.0 |
| turn | lateral acceleration (speed x yaw rate), g | 0.014 | 0.014 | -0.0 |
| turn | sideways move over the 4 s, m | 0.90 | 0.89 | -0.8 |

## Stock braking at default settings, by what ran before it in the launch

| stock run | script | place in the launch | stopping distance, ft | mean deceleration, g |
|---|---|---|---:|---:|
| default | brake_full | 2 of 5 | 136.2 | 0.886 |
| default | brake_half | 3 of 5 | 192.6 | 0.627 |
| default-cold-a | brake_full | 1 of 2 | 107.9 | 1.119 |
| default-cold-a | brake_half | 2 of 2 | 182.6 | 0.662 |
| default-cold-b | brake_full | 3 of 3 | 127.2 | 0.949 |
| default-cold-b | brake_half | 2 of 3 | 155.1 | 0.778 |
| default-r2 | brake_full | 2 of 5 | 135.0 | 0.894 |
| default-r2 | brake_half | 3 of 5 | 192.7 | 0.627 |

## Gear changes in the `accel` run, default settings

- Stock: 5>9 at 11.9 mph, 1469 rpm (2.3 s); 9>11 at 19.3 mph, 1299 rpm (4.6 s); 11>13 at 25.7 mph, 1258 rpm (6.9 s); 13>15 at 35.1 mph, 1280 rpm (10.4 s); 15>17 at 47.5 mph, 1226 rpm (15.4 s); 17>18 at 64.0 mph, 1278 rpm (24.3 s).
- Ours: 5>9 at 11.6 mph, 1441 rpm (2.3 s); 9>11 at 19.3 mph, 1316 rpm (4.7 s); 11>13 at 25.8 mph, 1285 rpm (7.1 s); 13>15 at 35.1 mph, 1262 rpm (10.4 s); 15>17 at 47.6 mph, 1248 rpm (15.6 s); 17>18 at 64.0 mph, 1242 rpm (24.4 s).

## Speed over time, default settings

Read from the curve files; time counts from the start of the named part of the script.

`accel`: from throttle on.

| time, s | stock, mph | ours, mph | difference, mph |
|---:|---:|---:|---:|
| 0.0 | 0.0 | 0.0 | +0.0 |
| 5.0 | 19.4 | 19.3 | -0.1 |
| 10.0 | 34.9 | 34.7 | -0.2 |
| 15.0 | 47.4 | 47.1 | -0.2 |
| 20.0 | 55.6 | 55.2 | -0.4 |
| 25.0 | 63.7 | 63.6 | -0.1 |
| 30.0 | 71.5 | 71.2 | -0.3 |
| 35.0 | 79.3 | 79.0 | -0.3 |
| 40.0 | 85.5 | 85.4 | -0.1 |
| 45.0 | 90.6 | 90.5 | -0.1 |
| 50.0 | 95.0 | 94.6 | -0.4 |
| 55.0 | 98.0 | 97.8 | -0.2 |
| 60.0 | 99.0 | 99.0 | +0.0 |

`brake_full`: from brake on.

| time, s | stock, mph | ours, mph | difference, mph |
|---:|---:|---:|---:|
| 0.0 | 60.1 | 60.1 | +0.0 |
| 0.5 | 49.8 | 49.9 | +0.1 |
| 1.0 | 35.7 | 36.5 | +0.8 |
| 1.5 | 22.7 | 23.2 | +0.5 |
| 2.0 | 10.2 | 11.5 | +1.3 |

`brake_half`: from brake on.

| time, s | stock, mph | ours, mph | difference, mph |
|---:|---:|---:|---:|
| 0.0 | 60.1 | 60.1 | +0.0 |
| 0.5 | 54.1 | 53.9 | -0.1 |
| 1.0 | 44.2 | 43.4 | -0.9 |
| 1.5 | 34.9 | 34.2 | -0.8 |
| 2.0 | 25.7 | 25.2 | -0.5 |
| 2.5 | 16.6 | 16.3 | -0.4 |
| 3.0 | 7.3 | 6.8 | -0.5 |

`coast_gear`: from pedals off.

| time, s | stock, mph | ours, mph | difference, mph |
|---:|---:|---:|---:|
| 0.0 | 60.1 | 60.1 | +0.0 |
| 5.0 | 56.7 | 56.6 | -0.2 |
| 10.0 | 52.5 | 52.4 | -0.1 |
| 15.0 | 48.7 | 48.5 | -0.1 |
| 20.0 | 45.3 | 45.0 | -0.2 |
| 25.0 | 41.4 | 41.1 | -0.3 |
| 30.0 | 37.7 | 37.4 | -0.3 |
| 35.0 | 34.2 | 33.9 | -0.3 |
| 40.0 | 31.0 | 30.5 | -0.6 |
| 45.0 | 27.2 | 26.6 | -0.6 |
| 50.0 | 23.5 | 22.9 | -0.6 |
| 55.0 | 19.9 | 18.9 | -1.0 |
| 60.0 | 15.6 | 14.9 | -0.7 |

## One setting changed at a time

"Stock change" and "ours change" compare the run with its own side's default run from the same place in a launch (same brake heat at the start). "Ours has it" says whether our tuning has that setting; where it says no, our column is our default run.

| setting | script | number | stock | stock change, % | ours | ours change, % | ours vs stock, % |
|---|---|---|---:|---:|---:|---:|---:|
| g_abs=0 | brake_full | stopping distance, ft | 90.4 | -16.2 | 90.2 | -18.7 | -0.2 |
| g_abs=0 | brake_full | stopping time, s | 2.10 | -13.6 | 2.05 | -17.6 | -2.5 |
| g_abs=0 | brake_full | mean deceleration (v2 / 2d), g | 1.336 | +19.4 | 1.339 | +23.0 | +0.2 |
| g_abs=0 | brake_full | peak deceleration over 0.25 s, g | 1.769 | +33.5 | 1.696 | +37.1 | -4.1 |
| g_abs=0 | brake_half | stopping distance, ft | 169.9 | -7.0 | 180.4 | -4.6 | +6.2 |
| g_abs=0 | brake_half | stopping time, s | 3.73 | -6.2 | 3.83 | -3.0 | +2.7 |
| g_abs=0 | brake_half | mean deceleration (v2 / 2d), g | 0.711 | +7.4 | 0.670 | +4.8 | -5.8 |
| g_abs=0 | brake_half | peak deceleration over 0.25 s, g | 0.889 | +12.8 | 0.825 | +0.1 | -7.2 |
| g_adaptive_shift=1 | accel | 0 to 30 mph, s | 8.47 | -4.0 | 8.56 | -4.7 | +1.1 |
| g_adaptive_shift=1 | accel | 0 to 60 mph, s | 18.73 | -14.7 | 18.80 | -14.9 | +0.4 |
| g_adaptive_shift=1 | accel | 0 to 60 mph distance, ft | 910 | -17.3 | 906 | -17.6 | -0.5 |
| g_adaptive_shift=1 | accel | speed at 1000 m, mph | 89.45 | +2.1 | 89.55 | +2.1 | +0.1 |
| g_adaptive_shift=1 | accel | speed at the end of the strip, mph | 99.10 | +0.0 | 99.14 | +0.0 | +0.0 |
| g_adaptive_shift=1 | accel | gear changes to 60 mph | 4 | -20.0 | 4 | -20.0 | +0.0 |
| g_adaptive_shift=1 | coast_gear | speed 10 s later, mph | 52.13 | -0.7 | 52.42 | +0.0 | +0.6 |
| g_adaptive_shift=1 | coast_gear | speed 30 s later, mph | 37.48 | -0.6 | 37.35 | -0.1 | -0.4 |
| g_adaptive_shift=1 | coast_gear | mean deceleration, first 30 s, m/s2 | 0.337 | +1.0 | 0.339 | +0.0 | +0.5 |
| g_adaptive_shift=1 | coast_gear | gear 10 s later | 16 | -5.9 | 16 | -5.9 | +0.0 |
| g_brake_intensity=0.5 | brake_full | stopping distance, ft | 166.6 | +54.4 | 157.3 | +41.8 | -5.6 |
| g_brake_intensity=0.5 | brake_full | stopping time, s | 3.70 | +52.0 | 3.50 | +40.7 | -5.3 |
| g_brake_intensity=0.5 | brake_full | mean deceleration (v2 / 2d), g | 0.724 | -35.2 | 0.768 | -29.5 | +6.0 |
| g_brake_intensity=0.5 | brake_full | peak deceleration over 0.25 s, g | 0.962 | -27.4 | 0.994 | -19.6 | +3.4 |
| g_brake_intensity=0.5 | brake_half | stopping distance, ft | 352.3 | +93.0 | 348.7 | +84.4 | -1.0 |
| g_brake_intensity=0.5 | brake_half | stopping time, s | 7.58 | +90.7 | 7.46 | +88.9 | -1.6 |
| g_brake_intensity=0.5 | brake_half | mean deceleration (v2 / 2d), g | 0.343 | -48.2 | 0.346 | -45.8 | +1.1 |
| g_brake_intensity=0.5 | brake_half | peak deceleration over 0.25 s, g | 0.422 | -46.4 | 0.425 | -48.4 | +0.7 |
| g_brake_intensity=2.0 | brake_full | stopping distance, ft | 91.3 | -15.4 | 85.4 | -23.0 | -6.4 |
| g_brake_intensity=2.0 | brake_full | stopping time, s | 2.18 | -10.4 | 1.95 | -21.6 | -10.4 |
| g_brake_intensity=2.0 | brake_full | mean deceleration (v2 / 2d), g | 1.322 | +18.2 | 1.414 | +29.8 | +6.9 |
| g_brake_intensity=2.0 | brake_full | peak deceleration over 0.25 s, g | 1.629 | +23.0 | 1.816 | +46.8 | +11.5 |
| g_brake_intensity=2.0 | brake_half | stopping distance, ft | 121.3 | -33.6 | 124.9 | -33.9 | +3.0 |
| g_brake_intensity=2.0 | brake_half | stopping time, s | 2.69 | -32.4 | 2.77 | -29.9 | +3.0 |
| g_brake_intensity=2.0 | brake_half | mean deceleration (v2 / 2d), g | 0.995 | +50.3 | 0.967 | +51.4 | -2.8 |
| g_brake_intensity=2.0 | brake_half | peak deceleration over 0.25 s, g | 1.172 | +48.7 | 1.258 | +52.6 | +7.4 |
| g_brake_intensity=3.0 | brake_full | stopping distance, ft | 73.5 | -31.8 | 82.1 | -26.0 | +11.6 |
| g_brake_intensity=3.0 | brake_full | stopping time, s | 1.66 | -31.7 | 1.95 | -21.5 | +17.5 |
| g_brake_intensity=3.0 | brake_full | mean deceleration (v2 / 2d), g | 1.643 | +46.9 | 1.472 | +35.2 | -10.4 |
| g_brake_intensity=3.0 | brake_full | peak deceleration over 0.25 s, g | 2.160 | +63.0 | 1.892 | +52.9 | -12.4 |
| g_brake_intensity=3.0 | brake_half | stopping distance, ft | 104.5 | -42.8 | 98.3 | -48.0 | -5.9 |
| g_brake_intensity=3.0 | brake_half | stopping time, s | 2.45 | -38.3 | 2.12 | -46.3 | -13.5 |
| g_brake_intensity=3.0 | brake_half | mean deceleration (v2 / 2d), g | 1.156 | +74.7 | 1.229 | +92.3 | +6.3 |
| g_brake_intensity=3.0 | brake_half | peak deceleration over 0.25 s, g | 1.514 | +92.1 | 1.477 | +79.1 | -2.5 |
| g_hardcore_simulation=1 | accel | 0 to 30 mph, s | 8.81 | -0.1 | 8.98 | +0.0 | +2.0 |
| g_hardcore_simulation=1 | accel | 0 to 60 mph, s | 21.95 | +0.0 | 22.08 | +0.0 | +0.6 |
| g_hardcore_simulation=1 | accel | 0 to 60 mph distance, ft | 1102 | +0.1 | 1099 | +0.0 | -0.2 |
| g_hardcore_simulation=1 | accel | speed at 1000 m, mph | 87.62 | -0.0 | 87.68 | +0.0 | +0.1 |
| g_hardcore_simulation=1 | accel | speed at the end of the strip, mph | 99.07 | -0.0 | 99.12 | +0.0 | +0.1 |
| g_hardcore_simulation=1 | accel | gear changes to 60 mph | 5 | +0.0 | 5 | +0.0 | +0.0 |
| g_hardcore_simulation=1 | brake_full | stopping distance, ft | 135.3 | -0.7 | 135.3 | +22.0 | -0.0 |
| g_hardcore_simulation=1 | brake_full | stopping time, s | 2.95 | -0.4 | 2.92 | +17.3 | -1.1 |
| g_hardcore_simulation=1 | brake_full | mean deceleration (v2 / 2d), g | 0.893 | +0.7 | 0.893 | -18.0 | +0.0 |
| g_hardcore_simulation=1 | brake_full | peak deceleration over 0.25 s, g | 1.078 | +2.6 | 1.133 | -8.4 | +5.1 |
| g_hardcore_simulation=1 | coast_gear | speed 10 s later, mph | 52.57 | +0.1 | 52.40 | +0.0 | -0.3 |
| g_hardcore_simulation=1 | coast_gear | speed 30 s later, mph | 37.78 | +0.2 | 37.37 | +0.0 | -1.1 |
| g_hardcore_simulation=1 | coast_gear | mean deceleration, first 30 s, m/s2 | 0.333 | -0.4 | 0.339 | +0.0 | +1.9 |
| g_hardcore_simulation=1 | coast_gear | gear 10 s later | 17 | +0.0 | 17 | +0.0 | +0.0 |
| g_intelligent_transmission=1 | accel | 0 to 30 mph, s | 8.82 | -0.0 | 8.98 | +0.0 | +1.9 |
| g_intelligent_transmission=1 | accel | 0 to 60 mph, s | 21.93 | -0.1 | 22.08 | +0.0 | +0.7 |
| g_intelligent_transmission=1 | accel | 0 to 60 mph distance, ft | 1100 | -0.1 | 1099 | +0.0 | -0.1 |
| g_intelligent_transmission=1 | accel | speed at 1000 m, mph | 87.63 | -0.0 | 87.68 | +0.0 | +0.1 |
| g_intelligent_transmission=1 | accel | speed at the end of the strip, mph | 99.08 | +0.0 | 99.12 | +0.0 | +0.0 |
| g_intelligent_transmission=1 | accel | gear changes to 60 mph | 5 | +0.0 | 5 | +0.0 | +0.0 |
| g_intelligent_transmission=1 | coast_gear | speed 10 s later, mph | 52.49 | -0.0 | 52.40 | +0.0 | -0.2 |
| g_intelligent_transmission=1 | coast_gear | speed 30 s later, mph | 37.71 | +0.1 | 37.37 | +0.0 | -0.9 |
| g_intelligent_transmission=1 | coast_gear | mean deceleration, first 30 s, m/s2 | 0.334 | -0.0 | 0.339 | +0.0 | +1.5 |
| g_intelligent_transmission=1 | coast_gear | gear 10 s later | 17 | +0.0 | 17 | +0.0 | +0.0 |
| g_motor_brake_auto=1 | brake_half | stopping distance, ft | 150.8 | -2.8 | 152.4 | +0.0 | +1.1 |
| g_motor_brake_auto=1 | brake_half | stopping time, s | 3.33 | -2.8 | 3.33 | +0.0 | +0.2 |
| g_motor_brake_auto=1 | brake_half | mean deceleration (v2 / 2d), g | 0.800 | +2.9 | 0.792 | +0.0 | -1.0 |
| g_motor_brake_auto=1 | brake_half | peak deceleration over 0.25 s, g | 1.033 | +3.5 | 1.048 | +0.0 | +1.5 |
| g_motor_brake_auto=1 | coast_gear | speed 10 s later, mph | 52.60 | +0.2 | 52.40 | +0.0 | -0.4 |
| g_motor_brake_auto=1 | coast_gear | speed 30 s later, mph | 37.75 | +0.2 | 37.37 | +0.0 | -1.0 |
| g_motor_brake_auto=1 | coast_gear | mean deceleration, first 30 s, m/s2 | 0.333 | -0.1 | 0.339 | +0.0 | +1.6 |
| g_motor_brake_auto=1 | coast_gear | gear 10 s later | 17 | +0.0 | 17 | +0.0 | +0.0 |
| g_retarder_auto=1 | brake_full | stopping distance, ft | 122.7 | -3.6 | 129.1 | +0.0 | +5.2 |
| g_retarder_auto=1 | brake_full | stopping time, s | 2.80 | -2.1 | 2.81 | +0.0 | +0.7 |
| g_retarder_auto=1 | brake_full | mean deceleration (v2 / 2d), g | 0.983 | +3.6 | 0.936 | +0.0 | -4.8 |
| g_retarder_auto=1 | brake_full | peak deceleration over 0.25 s, g | 1.169 | +5.3 | 1.220 | +0.0 | +4.3 |
| g_retarder_auto=1 | brake_half | stopping distance, ft | 151.4 | -2.4 | 152.4 | +0.0 | +0.7 |
| g_retarder_auto=1 | brake_half | stopping time, s | 3.36 | -1.9 | 3.33 | +0.0 | -0.8 |
| g_retarder_auto=1 | brake_half | mean deceleration (v2 / 2d), g | 0.798 | +2.6 | 0.792 | +0.0 | -0.7 |
| g_retarder_auto=1 | brake_half | peak deceleration over 0.25 s, g | 1.030 | +3.3 | 1.048 | +0.0 | +1.7 |
| g_retarder_auto=1 | coast_gear | speed 10 s later, mph | 52.59 | +0.1 | 52.40 | +0.0 | -0.4 |
| g_retarder_auto=1 | coast_gear | speed 30 s later, mph | 37.78 | +0.2 | 37.37 | +0.0 | -1.1 |
| g_retarder_auto=1 | coast_gear | mean deceleration, first 30 s, m/s2 | 0.333 | -0.4 | 0.339 | +0.0 | +1.9 |
| g_retarder_auto=1 | coast_gear | gear 10 s later | 17 | +0.0 | 17 | +0.0 | +0.0 |
| g_suspension_stiffness=0 | brake_full | stopping distance, ft | 111.6 | +3.4 | 112.8 | +1.7 | +1.1 |
| g_suspension_stiffness=0 | brake_full | stopping time, s | 2.51 | +3.4 | 2.53 | +1.7 | +0.7 |
| g_suspension_stiffness=0 | brake_full | mean deceleration (v2 / 2d), g | 1.082 | -3.3 | 1.071 | -1.7 | -1.0 |
| g_suspension_stiffness=0 | brake_full | peak deceleration over 0.25 s, g | 1.283 | -3.1 | 1.283 | +3.7 | -0.0 |
| g_suspension_stiffness=0 | turn | speed, last 2 s of steering, mph | 19.37 | -0.0 | 19.36 | +0.0 | -0.0 |
| g_suspension_stiffness=0 | turn | steering as the simulation used it | 0.019 | +0.0 | 0.019 | +0.0 | +0.0 |
| g_suspension_stiffness=0 | turn | yaw rate, last 2 s, deg/s | 0.91 | +0.0 | 0.91 | +0.0 | -0.0 |
| g_suspension_stiffness=0 | turn | yaw rate per unit of steering used, deg/s | 48.2 | +0.0 | 48.2 | +0.0 | -0.1 |
| g_suspension_stiffness=0 | turn | turn radius (speed / yaw rate), m | 543.0 | -0.0 | 543.0 | +0.0 | +0.0 |
| g_suspension_stiffness=0.5 | brake_full | stopping distance, ft | 112.2 | +4.0 | 116.1 | +4.7 | +3.5 |
| g_suspension_stiffness=0.5 | brake_full | stopping time, s | 2.54 | +4.4 | 2.60 | +4.6 | +2.5 |
| g_suspension_stiffness=0.5 | brake_full | mean deceleration (v2 / 2d), g | 1.076 | -3.8 | 1.040 | -4.5 | -3.3 |
| g_suspension_stiffness=0.5 | brake_full | peak deceleration over 0.25 s, g | 1.267 | -4.4 | 1.194 | -3.5 | -5.7 |
| g_suspension_stiffness=0.5 | turn | speed, last 2 s of steering, mph | 19.37 | -0.0 | 19.36 | +0.0 | -0.0 |
| g_suspension_stiffness=0.5 | turn | steering as the simulation used it | 0.019 | +0.0 | 0.019 | +0.0 | +0.0 |
| g_suspension_stiffness=0.5 | turn | yaw rate, last 2 s, deg/s | 0.91 | -0.0 | 0.91 | +0.0 | -0.0 |
| g_suspension_stiffness=0.5 | turn | yaw rate per unit of steering used, deg/s | 48.2 | -0.0 | 48.2 | +0.0 | -0.0 |
| g_suspension_stiffness=0.5 | turn | turn radius (speed / yaw rate), m | 543.1 | +0.0 | 543.0 | +0.0 | -0.0 |
| g_trailer_stability=0 | brake_full | stopping distance, ft | 111.8 | +3.7 | 115.0 | +3.7 | +2.9 |
| g_trailer_stability=0 | brake_full | stopping time, s | 2.53 | +3.9 | 2.59 | +3.9 | +2.3 |
| g_trailer_stability=0 | brake_full | mean deceleration (v2 / 2d), g | 1.079 | -3.5 | 1.050 | -3.6 | -2.7 |
| g_trailer_stability=0 | brake_full | peak deceleration over 0.25 s, g | 1.270 | -4.2 | 1.210 | -2.2 | -4.7 |
| g_trailer_stability=0 | turn | speed, last 2 s of steering, mph | 19.36 | -0.0 | 19.36 | +0.0 | +0.0 |
| g_trailer_stability=0 | turn | steering as the simulation used it | 0.019 | +0.0 | 0.019 | +0.0 | +0.0 |
| g_trailer_stability=0 | turn | yaw rate, last 2 s, deg/s | 0.91 | -0.0 | 0.91 | +0.0 | +0.0 |
| g_trailer_stability=0 | turn | yaw rate per unit of steering used, deg/s | 48.2 | -0.1 | 48.2 | +0.0 | +0.0 |
| g_trailer_stability=0 | turn | turn radius (speed / yaw rate), m | 543.0 | +0.0 | 543.0 | +0.0 | -0.0 |
| g_trailer_stability=1 | brake_full | stopping distance, ft | 112.4 | +4.2 | 115.0 | +3.7 | +2.3 |
| g_trailer_stability=1 | brake_full | stopping time, s | 2.54 | +4.5 | 2.59 | +3.9 | +1.7 |
| g_trailer_stability=1 | brake_full | mean deceleration (v2 / 2d), g | 1.074 | -4.0 | 1.050 | -3.6 | -2.2 |
| g_trailer_stability=1 | brake_full | peak deceleration over 0.25 s, g | 1.302 | -1.7 | 1.210 | -2.2 | -7.1 |
| g_trailer_stability=1 | turn | speed, last 2 s of steering, mph | 19.37 | -0.0 | 19.36 | +0.0 | -0.0 |
| g_trailer_stability=1 | turn | steering as the simulation used it | 0.019 | +0.0 | 0.019 | +0.0 | +0.0 |
| g_trailer_stability=1 | turn | yaw rate, last 2 s, deg/s | 0.91 | +0.0 | 0.91 | +0.0 | -0.0 |
| g_trailer_stability=1 | turn | yaw rate per unit of steering used, deg/s | 48.2 | -0.0 | 48.2 | +0.0 | -0.1 |
| g_trailer_stability=1 | turn | turn radius (speed / yaw rate), m | 543.0 | -0.0 | 543.0 | +0.0 | +0.0 |
| g_truck_stability=0 | brake_full | stopping distance, ft | 112.8 | +4.6 | 119.5 | +7.8 | +5.9 |
| g_truck_stability=0 | brake_full | stopping time, s | 2.56 | +5.1 | 2.73 | +9.7 | +6.8 |
| g_truck_stability=0 | brake_full | mean deceleration (v2 / 2d), g | 1.071 | -4.3 | 1.011 | -7.2 | -5.6 |
| g_truck_stability=0 | brake_full | peak deceleration over 0.25 s, g | 1.254 | -5.4 | 1.240 | +0.2 | -1.1 |
| g_truck_stability=0 | brake_half | stopping distance, ft | 192.5 | +5.4 | 190.6 | +0.8 | -1.0 |
| g_truck_stability=0 | brake_half | stopping time, s | 4.16 | +4.7 | 3.97 | +0.6 | -4.6 |
| g_truck_stability=0 | brake_half | mean deceleration (v2 / 2d), g | 0.627 | -5.2 | 0.634 | -0.8 | +1.0 |
| g_truck_stability=0 | brake_half | peak deceleration over 0.25 s, g | 0.759 | -3.6 | 0.822 | -0.3 | +8.2 |
| g_truck_stability=0 | turn | speed, last 2 s of steering, mph | 19.36 | -0.0 | 19.24 | -0.6 | -0.6 |
| g_truck_stability=0 | turn | steering as the simulation used it | 0.019 | +0.0 | 0.019 | +0.7 | +0.7 |
| g_truck_stability=0 | turn | yaw rate, last 2 s, deg/s | 0.91 | -0.2 | 0.91 | -0.1 | +0.1 |
| g_truck_stability=0 | turn | yaw rate per unit of steering used, deg/s | 48.1 | -0.2 | 47.8 | -0.8 | -0.7 |
| g_truck_stability=0 | turn | turn radius (speed / yaw rate), m | 543.8 | +0.1 | 540.0 | -0.5 | -0.7 |
| g_truck_stability=1 | brake_full | stopping distance, ft | 115.4 | +7.0 | 110.5 | -0.4 | -4.2 |
| g_truck_stability=1 | brake_full | stopping time, s | 2.62 | +7.5 | 2.47 | -0.8 | -5.6 |
| g_truck_stability=1 | brake_full | mean deceleration (v2 / 2d), g | 1.047 | -6.4 | 1.093 | +0.3 | +4.4 |
| g_truck_stability=1 | brake_full | peak deceleration over 0.25 s, g | 1.325 | -0.0 | 1.333 | +7.7 | +0.7 |
| g_truck_stability=1 | brake_half | stopping distance, ft | 188.4 | +3.2 | 190.9 | +1.0 | +1.3 |
| g_truck_stability=1 | brake_half | stopping time, s | 3.98 | +0.1 | 3.97 | +0.6 | -0.2 |
| g_truck_stability=1 | brake_half | mean deceleration (v2 / 2d), g | 0.641 | -3.1 | 0.633 | -1.0 | -1.3 |
| g_truck_stability=1 | brake_half | peak deceleration over 0.25 s, g | 0.810 | +2.7 | 0.824 | +0.0 | +1.8 |
| g_truck_stability=1 | turn | speed, last 2 s of steering, mph | 19.37 | -0.0 | 19.36 | +0.0 | -0.0 |
| g_truck_stability=1 | turn | steering as the simulation used it | 0.019 | -0.0 | 0.019 | +0.0 | +0.1 |
| g_truck_stability=1 | turn | yaw rate, last 2 s, deg/s | 0.91 | -0.0 | 0.91 | +0.0 | +0.0 |
| g_truck_stability=1 | turn | yaw rate per unit of steering used, deg/s | 48.2 | +0.0 | 48.2 | +0.0 | -0.1 |
| g_truck_stability=1 | turn | turn radius (speed / yaw rate), m | 543.2 | +0.0 | 543.0 | +0.0 | -0.0 |

| setting | ours has it |
|---|---|
| g_abs=0 | yes |
| g_adaptive_shift=1 | yes |
| g_brake_intensity=0.5 | yes |
| g_brake_intensity=2.0 | yes |
| g_brake_intensity=3.0 | yes |
| g_hardcore_simulation=1 | no |
| g_intelligent_transmission=1 | no |
| g_motor_brake_auto=1 | no |
| g_retarder_auto=1 | no |
| g_suspension_stiffness=0 | yes |
| g_suspension_stiffness=0.5 | yes |
| g_trailer_stability=0 | no |
| g_trailer_stability=1 | no |
| g_truck_stability=0 | yes |
| g_truck_stability=1 | yes |

## Repeat check: the same stock scripts run twice

| runs | script | number | first | second | difference | difference, % |
|---|---|---|---:|---:|---:|---:|
| default, default-r2 | accel | 0 to 30 mph, s | 8.82 | 8.81 | -0.00 | -0.1 |
| default, default-r2 | accel | 0 to 60 mph, s | 21.95 | 21.93 | -0.01 | -0.1 |
| default, default-r2 | accel | 0 to 60 mph distance, ft | 1101 | 1100 | -1.02 | -0.1 |
| default, default-r2 | accel | speed at 10 s, mph | 34.85 | 34.82 | -0.04 | -0.1 |
| default, default-r2 | accel | speed at 20 s, mph | 55.53 | 55.54 | +0.02 | +0.0 |
| default, default-r2 | accel | speed at 30 s, mph | 71.52 | 71.55 | +0.03 | +0.0 |
| default, default-r2 | accel | speed at 45 s, mph | 90.61 | 90.61 | +0.00 | +0.0 |
| default, default-r2 | accel | speed at 500 m, mph | 67.66 | 67.67 | +0.01 | +0.0 |
| default, default-r2 | accel | speed at 1000 m, mph | 87.64 | 87.66 | +0.02 | +0.0 |
| default, default-r2 | accel | speed at 1500 m, mph | 97.47 | 97.25 | -0.22 | -0.2 |
| default, default-r2 | accel | speed at the end of the strip, mph | 99.08 | 99.07 | -0.01 | -0.0 |
| default, default-r2 | accel | time to the end of the strip, s | 63.03 | 63.06 | +0.03 | +0.1 |
| default, default-r2 | accel | gear changes to 60 mph | 5 | 5 | +0.00 | +0.0 |
| default, default-r2 | brake_full | 0 to 60 mph, s | 21.93 | 21.95 | +0.02 | +0.1 |
| default, default-r2 | brake_full | speed when the brake goes on, mph | 60.10 | 60.11 | +0.01 | +0.0 |
| default, default-r2 | brake_full | stopping distance, ft | 136.2 | 135.0 | -1.21 | -0.9 |
| default, default-r2 | brake_full | stopping time, s | 2.96 | 2.94 | -0.02 | -0.7 |
| default, default-r2 | brake_full | mean deceleration (v2 / 2d), g | 0.886 | 0.894 | +0.008 | +0.9 |
| default, default-r2 | brake_full | peak deceleration over 0.25 s, g | 1.051 | 1.075 | +0.024 | +2.3 |
| default, default-r2 | brake_full | time from brake on to 0.5 g, s | 0.12 | 0.10 | -0.02 | -14.3 |
| default, default-r2 | brake_half | 0 to 60 mph, s | 21.93 | 21.95 | +0.02 | +0.1 |
| default, default-r2 | brake_half | speed when the brake goes on, mph | 60.09 | 60.12 | +0.03 | +0.0 |
| default, default-r2 | brake_half | stopping distance, ft | 192.6 | 192.7 | +0.12 | +0.1 |
| default, default-r2 | brake_half | stopping time, s | 4.13 | 4.06 | -0.06 | -1.5 |
| default, default-r2 | brake_half | mean deceleration (v2 / 2d), g | 0.627 | 0.627 | +0.000 | +0.0 |
| default, default-r2 | brake_half | peak deceleration over 0.25 s, g | 0.789 | 0.799 | +0.010 | +1.3 |
| default, default-r2 | brake_half | time from brake on to 0.5 g, s | 0.30 | 0.32 | +0.02 | +5.6 |
| default, default-r2 | coast_gear | speed when the pedals are let go, mph | 60.09 | 60.10 | +0.00 | +0.0 |
| default, default-r2 | coast_gear | speed 5 s later, mph | 56.75 | 56.75 | +0.00 | +0.0 |
| default, default-r2 | coast_gear | speed 10 s later, mph | 52.52 | 52.59 | +0.07 | +0.1 |
| default, default-r2 | coast_gear | speed 20 s later, mph | 45.26 | 45.33 | +0.07 | +0.2 |
| default, default-r2 | coast_gear | speed 30 s later, mph | 37.69 | 37.74 | +0.06 | +0.1 |
| default, default-r2 | coast_gear | speed 45 s later, mph | 27.19 | 27.13 | -0.05 | -0.2 |
| default, default-r2 | coast_gear | mean deceleration, first 10 s, m/s2 | 0.339 | 0.336 | -0.003 | -0.9 |
| default, default-r2 | coast_gear | mean deceleration, first 30 s, m/s2 | 0.334 | 0.333 | -0.001 | -0.2 |
| default, default-r2 | coast_gear | gear 10 s later | 17 | 17 | +0.00 | +0.0 |
| default, default-r2 | turn | speed before the steering input, mph | 19.36 | 19.37 | +0.00 | +0.0 |
| default, default-r2 | turn | speed, last 2 s of steering, mph | 19.37 | 19.37 | -0.00 | -0.0 |
| default, default-r2 | turn | steering as the simulation used it | 0.019 | 0.019 | +0.000 | +0.0 |
| default, default-r2 | turn | yaw rate, last 2 s, deg/s | 0.91 | 0.91 | -0.00 | -0.0 |
| default, default-r2 | turn | yaw rate per unit of steering used, deg/s | 48.2 | 48.2 | -0.01 | -0.0 |
| default, default-r2 | turn | turn radius (speed / yaw rate), m | 543.0 | 543.0 | +0.05 | +0.0 |
| default, default-r2 | turn | lateral acceleration (speed x yaw rate), g | 0.014 | 0.014 | -0.000 | -0.0 |
| default, default-r2 | turn | sideways move over the 4 s, m | 0.90 | 0.90 | +0.00 | +0.2 |

Largest speed gap between the two runs, at the same time since the start of each part of the script:

| runs | script | largest gap, mph |
|---|---|---:|
| default, default-r2 | accel | 0.327 |
| default, default-r2 | brake_full | 0.738 |
| default, default-r2 | brake_half | 0.705 |
| default, default-r2 | coast_gear | 0.089 |
| default, default-r2 | turn | 0.060 |

Largest difference in any number: 14.29 %. Largest speed gap at any time: 0.738 mph.
<!-- tables:end -->

## Matching passes, 2026-12-05: before and after

Our truck was changed to follow the stock curves, in two passes. Stock numbers are the cold runs.

| number | stock | ours at the start | after pass 1 | after pass 2 |
|---|---:|---:|---:|---:|
| 0 to 60 mph, s | 21.95 | 18.44 | 21.77 | 22.08 |
| gear changes to 60 mph | 5 | 8 | 5 | 5 |
| full-brake stop from 60 mph, ft | 107.9 | 92.5 | 109.7 | 110.9 |
| mean deceleration of that stop, g | 1.119 | 1.30 | 1.101 | 1.089 |
| peak deceleration over 0.25 s, g | 1.325 | 1.67 | 1.545 | 1.238 |
| time from brake on to 0.5 g, s | 0.05 | 0.02 | 0.12 | 0.05 |
| numbers further than 2.5 % from stock, all labels | | | 125 of 314 | 71 of 336 |

`wts-baseline drive-compare` prints the error of every script (`--all` adds the settings). Pass 2
added the label `steer-a` (scripts `turn_45` and `steer_step`), which is why the total grew.

### Read from the game's files

Engine torque curve, gear ratios, final drive, masses, wheel boxes, brake torque and balance,
brake warming and cooling rates, top brake temperature, shift time, and the road's rolling
resistance and grip. None of these changed in either pass.

### Where the stock curves and the spec disagree (for the spec owner)

The spec is `specs/truck-drivetrain.md` in the RE notes. The measurement won in each case.

1. **Throttle during an automatic gear change (spec 4.8, "no throttle cut", inferred).** Stock
   cuts the throttle to 0 from the shift decision until the clutch is closed again, about
   1.0 s. Engine torque then comes back at the turbo's pace. Seen in every shift of `accel`.
2. **Throttle input filter (not in the spec).** The stock throttle channel closes half of its
   gap to the pedal every 1/60 s. The brake channel has no filter.
3. **Pull-away gear (spec section 9, row 8, unread).** The bare W900 pulls away in 5th of 18.
   Ours picks the highest gear whose full-torque drive force gives the rig 8.7 m/s2
   (`Tuning::start_accel`, fitted by `accel`). The game's own rule is still unknown, so another
   truck or a trailer may pick a different gear than stock does.
4. **Pull-away timing (spec 4.8 has half the shift time, 30 frames here).** Stock shows 5th
   gear 14 frames after the pedal goes down, in every recording, and its throttle channel reads
   0 until then.
5. **Engine speed at pull-away (spec 4.8, anti-stall around idle).** The stock engine revs free
   from 650 to about 1,200 rpm in 0.17 s before the truck moves, then stays between 1,090 and
   1,200 rpm until the gearbox side catches up at about 6 mph. The spec's rule alone lets the
   closing clutch pull ours down to 480 rpm. Ours now applies the same anti-stall rule around a
   hold speed while pulling away (`Tuning::launch_rpm`, 900, fitted by `accel`).
6. **Rolling radius.** Road speed per engine turn in 17th and 18th gives an effective radius
   of 0.5076 m. The wheel's model box is 0.5136 m (ratio 0.988, `Tuning::rolling_radius`, fitted
   by `coast_gear` and `accel`).
7. **Brake torque and onset (spec 5.7).** Pass 1 fitted 0.82 of the spec's torque with a 0.1 s
   lag. That was a mis-fit. Stock's deceleration builds by about 1.2 m/s2 per frame at full
   pedal and in proportion to pedal and brake intensity, and the spec's torque with no lag
   gives the same build-up. Ours now uses the spec's torque (`brake_torque` 1.0) and no lag
   (`brake_rise` 0).
8. **Brake command delay (not in the spec).** Stock's deceleration starts two ticks after the
   brake command. Ours delays the brake input by two ticks.
9. **Brake heat (spec 5.6).** The spec's form (road speed times pedal) and its fade of 0.5 at
   top temperature fit the hot stops. The warm stops need 1.3 times the data file's warming
   rate (`Tuning::brake_heat`, fitted by the warm `brake_half` and `brake_full` runs).
10. **Tire friction by axle (spec 5.3 has one pair for all wheels).** With the stock wheel
    channels recorded (`drive --wheels`), the front wheels never slip more than 1 to 2 % in a
    full stop, and each rear wheel locks alone about every 16 frames for 2 to 3 frames. Ours
    needs static friction 1.1 on the steered wheels and 0.57 on the rest to do the same
    (`mu_static_steered`, `mu_static`).
11. **Sliding friction (spec 5.3).** With ABS off stock decelerates at 17.5 m/s2 at 55 mph and
    11.2 m/s2 near rest, a straight line in speed. That gives kinetic friction 0.8 and 0.6 of
    the spec's slip-speed term (`mu_kinetic`, `tire_viscous`).
12. **Steering input.** The game treats the bridge's steering command as a rate input, so of a
    0.05 command the simulation uses 0.019 after 4 s at 20 mph and 0.009 at 45 mph. Ours now
    shapes the command the same way (pass 2), and every `turn` and `turn_45` row is inside.
13. **Drive slip of the tires (open).** Under full power stock's engine turns 3.5 % faster per
    unit of road speed in 5th than the gear ratio gives, 1.1 % in 9th and 0.6 % in 11th. Ours
    is under 0.3 % in every gear. So stock's driven tires slip more under drive force than
    ours. See "Still outside tolerance", first upshift.

### Fitted constants (not in any data file)

`start_accel` 8.7 m/s2, `throttle_follow` 0.5 per tick, `rolling_radius` 0.988, `launch_rpm`
900, pull-away wait 14 frames, brake input delay 2 ticks, `brake_heat` 1.3, `mu_static` 0.57
(rear) and `mu_static_steered` 1.1, `mu_kinetic` 0.8, `tire_viscous` 0.6. Back at the spec's
value after pass 2: `brake_torque` 1.0, `brake_rise` 0, `brake_fade` 0.5. Each has a comment in
`crates/wts-drive/src/truck.rs` naming the script that set it. All come from one truck (W900,
ISX15 550, 18-speed, no trailer).

### Brake heat

Stopping distance from 60 mph, ft, with our truck run in the same order and its brake
temperature carried from script to script (6 s of rest between them):

| stock run | script | braking before it in the launch | stock | ours | difference, % |
|---|---|---|---:|---:|---:|
| default-cold-a | brake_full | none | 107.9 | 110.9 | +2.8 |
| default-cold-a | brake_half | one full stop | 182.6 | 189.1 | +3.6 |
| default-cold-b | brake_half | the stop that ends `coast_gear` | 155.1 | 152.4 | -1.7 |
| default-cold-b | brake_full | that and one half stop | 127.2 | 129.1 | +1.5 |
| default-r2 | brake_full | the stop from 99 mph that ends `accel` | 135.0 | 135.3 | +0.2 |
| default-r2 | brake_half | that and one full stop | 192.7 | 190.9 | -0.9 |

After pass 1 the warm full stops were 9 to 10 % short. They are now within 1.5 %.

### Still outside tolerance (2.5 %)

71 of 336 numbers after pass 2 (70 after pass 3, below). `wts-baseline drive-compare --all` marks
each with `<<`. By cause:

- **Acceleration, all labels: inside**, including adaptive shifting (stock 5>6>10>13>16>18,
  ours the same gears at the same times).
- **First upshift is a tie in our gear search (2 rows, `truck-stability-0`, 0 to 60 mph
  +6.2 %).** Stock always goes 5>9. Ours goes 5>9 in most runs and 5>8 in three, because 8th
  and 9th score within 25 rpm of each other in the search of spec 4.7. Stock's search sees a
  shaft speed 3.5 % higher (item 13), which puts 9th clearly ahead. The cause is the tire's
  drive slip. It was not refitted in this pass, because the same tire constants set every
  braking row.
- **Full stops with ABS (most of the rows left).** Stopping distance is within 6.5 % in every
  label except brake intensity 3.0 (+11.6 %). The rows outside are mostly peak deceleration
  over 0.25 s (4 to 12 %) and "time to 0.5 g", which is one or two 1/60 s ticks (0.05 s against
  0.07 s). Our rear wheels lock and release on a threshold that small changes move by a
  cycle, so a label's stop shifts by a few percent with no change in the setting. Stock's
  repeat runs do not show that. The tire carries more than friction times load while it rolls
  (the sliding ratio of spec 5.3 is taken from the slip at the start of a sub-step); a tire
  rework would fix this and item 13 together.
- **Brake intensity 2.0 and 3.0, full pedal:** -6.4 % and +11.6 % in distance. Stock reaches
  1.63 g and 2.16 g peak, ours 1.82 g and 1.89 g. Ours is at the tire's limit at both, stock
  is not.
- **Brake intensity 0.5, full pedal:** -5.6 % (166.6 and 157.3 ft). This is a long stop at half
  the torque on cold brakes; ours fades less over it than stock does.
- **ABS off, half pedal:** +6.2 % (169.9 and 180.4 ft). Full pedal is inside except the peak.
- **Half-pedal peak deceleration:** +5 to +8 % in four labels, with the distance inside.
- **Coast-down in gear, "mean deceleration, first 10 s" (3 rows):** stock reads 0.336 to
  0.357 m/s2 for the same manoeuvre across labels, ours 0.343 to 0.345. This is stock's own
  scatter between launches. `retarder-auto-1` "speed 45 s later" is -2.7 %.
- **`steer_step`, steering used at fixed times (5 rows):** the values are 0.012 to 0.036 and
  the telemetry gives three decimals, so one digit is 3 to 8 %. Peak yaw rate (3.47 deg/s both),
  its time, lateral acceleration and the final sideways move are inside. Sideways move 1.5 s
  in is +2.7 %.
- **Settings our tuning does not have** (hardcore simulation, intelligent transmission,
  automatic motor brake, automatic retarder, trailer stability): the rows outside are the
  braking ones above.

## Pass 3, 2026-12-06: the misses by cause, and stock's wheels

One row moved inside: 266 of 336 are within 2.5 %, 70 are outside. No row that passed now
fails. The truck's constants did not change. The 70 rows cannot be fixed by constants: the
recordings below show that the tire and the weight split work differently in stock.

| group | rows outside before | after |
|---|---:|---:|
| Full stops with ABS at brake intensity 1 (nine labels) | 29 | 28 |
| Brake intensity 0.5, 2.0 and 3.0, full and half pedal | 20 | 20 |
| `steer_step`, steering used and sideways move | 6 | 6 |
| ABS off | 5 | 5 |
| Half pedal with ABS at brake intensity 1 | 5 | 5 |
| Coast-down in gear | 4 | 4 |
| First upshift 5>8 where stock goes 5>9 (`truck-stability-0`) | 2 | 2 |
| all | 71 | 70 |

The row that moved is `default` / `brake_full` stopping time (+5.8 % to +2.3 %). It was a fault
of the measure, on our side only. The stop was extended to zero speed along the last two ticks.
Our last tick was written at a crawl (51 then 43 mm/s, the script ends under 50), so the line
reached zero 0.09 s late. `script.rs` now draws the line through the last tick and the tick
0.05 s before it. Every other row keeps its side of the tolerance.

### Stock wheel speeds and spring travel

New stock recordings with `drive --wheels`: `bench/drive/stock-wheels/wheels-cold` (defaults)
and `wheels-abs0` (`g_abs 0`), each `brake_full` then `brake_half`. The `.wheels.csv.gz` files
hold spin (turns/s) and spring travel (m) per wheel and frame. They are not in the row table.
The repeat stop came out at 108.8 ft and 1.110 g (107.9 and 1.119 in `default-cold-a`), with a
peak of 1.274 g against 1.325: stock's own peak moves 3.9 % between launches, so a peak row
inside 2.5 % is partly luck.

What they show, and what ours does:

1. **Front wheels never lock, even with ABS off at full pedal.** They run 0.25 to 0.4 m/s
   slower than the road for the whole stop. Pass 2 read the ABS-off stop as "every wheel
   locked" and took `mu_kinetic` 0.8 and `tire_viscous` 0.6 from it. Only the four rear wheels
   lock there.
2. **Rear wheels lock one at a time and all the way.** A rear wheel goes from road speed to
   zero in two frames, the gate lets it go, and it is back at road speed 7 frames later; each
   wheel has its own timing. Ours brakes left and right alike, and after the first dip its rear
   wheels only fall to 50 to 70 % of road speed, over about 10 frames.
3. **A braked or driven wheel slips in proportion to its force.** At half pedal (0.74 g, no
   wheel locks, ABS never acts) all six wheels run 0.15 to 0.22 m/s slower than the road from
   60 mph down to 4 mph. The full-pedal front wheels (about 1.1 times their load) slip 0.24 to
   0.39 m/s. Item 13 above is the same thing under power (0.19 m/s in 5th). That is about
   0.25 m/s of slip per unit of force over load. Ours slips under 0.3 % under power (item 13);
   its slip under braking was not measured. A relaxation term
   on the bristle (60 and 30 per second) was tried and dropped: the truck took 8 s to reach
   9 mph.
4. **With ABS off at half pedal the rear wheels settle at half speed.** From 42 mph down they
   turn at 35 to 50 % of road speed for 1.5 s, one after another, then stop at 13 mph. A tire
   whose friction rises with slip speed does that; it fits the spec's 0.1 s/m slip term better
   than our 0.06.
5. **Weight split.** Parked, every stock wheel sits 3 to 5 mm into its spring, so each axle
   carries about its `kerb_weight[]`: 56 % on the front. Ours has the centre of mass at the
   model origin (spec 6.7) and carries 44 % on the front. In a full stop stock's rear springs
   let out 20 to 30 mm and its nose drops 7.4 mrad; ours 4.3 mrad. Our rear wheels carry about
   12 kN each in the stop, stock's 7 to 8 kN by the spring curve of spec 6.1.
6. **Half pedal gives less brake force than the spec's torque.** With no wheel locked and ABS
   idle, stock holds 7.3 m/s2 at pedal 0.5 for the whole stop (the telemetry's effective brake
   reads 0.5; this stop came second in its launch, so its brakes were warm). The spec's torque
   (5.7) at pedal 0.5 comes to about 14 m/s2 for this truck before fade, and to about 15 kN at
   the road for each rear wheel after the fade of one full stop. A rear wheel carrying 8 to
   10 kN would lock under that, and none did. Ours matched the half stops in pass 2 only
   because its rear tires (static friction 0.57) cannot carry their share. The brake intensity
   rows miss in both directions for the same reason.

Tried with these, all labels: centre of mass on the kerb-weight point (`--tune kerb_balance=1`)
107 rows outside; one friction pair for all wheels at 1.22 times the spec's 0.9 and 0.75 with
the spec's slip term (`mu_static` and `mu_static_steered` 1.1, `mu_kinetic` 0.915,
`tire_viscous` 1) 100; both 99. With both, the ABS-off full stop is inside on distance, mean and
peak, but the stops with ABS are 9 to 18 % too strong, because of item 6. `kerb_balance` stays
in `Tuning` at 0 for the next pass.

For the spec owner, in the order the next pass needs them: the brake torque against pedal
position (item 6); where the centre of mass sits along the chassis and which mass rests on the
springs (item 5; the cabin's 650 kg may not); what makes a rolling tire slip under force
(item 3). The surface friction is now found: `/material/material.db` lists each `game_substance`
with `pt_static_friction`, `pt_dynamic_friction` and `pt_crr`. `road` sets only `pt_crr` 0.02,
so it takes the compiled defaults of spec 5.2.

Not explained from the recordings and not worked on: `steer_step` (one-digit rounding, as
above), coast-down (stock's scatter between launches), the first upshift tie (waits for item 3).

## Pass 4, 2026-12-06: the three behavior specs in, the fitted tire and brake constants out

Result first: worse than pass 3. 240 of 336 rows are within 2.5 %, 96 are outside (pass 3: 266
and 70). Every row that went outside is a braking row, and ours now stops shorter than stock in
all of them. The fitted constants of pass 2 that hid this are gone, so the gap is now two open
questions (brake heat between cold and the 200 degree limit, and how soon a rear wheel locks
again under ABS, both below) and no longer five constants.

The spec owner answered the three questions of pass 3 in `brake-torque.md`, `mass-and-centre.md`
and `tire-slip.md` (RE notes, outside the repo). `wts-drive` now follows them:

- **Brakes.** Torque as before (it was already the spec's: 21000 N m a wheel, 1.1 and 0.9 by axle,
  the curve on the wheel's own speed, fade to half at 200 degrees). The warming rate is the data
  file's 4.0 (`brake_heat` 1.3 removed). The brakes heat from the pedal before the ABS gates.
- **Mass.** The chassis body is the kerb weights plus fuel in whole 2 kg. Its centre of mass sits
  where the axles carry their `kerb_weight[]` (56.2 % front on the W900), at `cog_height / 2`, and
  the pitch and yaw inertia carry the `m * z_cg²` term. `kerb_balance` is removed. Fuel is 72 % of
  the tank, the bench truck's fill as the spec reads it from stock's parked spring travel (was
  50 %, ours).
- **Cabin.** Its 650 kg no longer rests on the wheel springs. The chassis still has to move it:
  along its up axis the chassis moves its own mass, along and across it its mass plus the
  cabin's. The cabin's own springs and joint are not simulated, and the pull acts at the chassis
  centre of mass (the joint's place was not read), so the cabin adds no pitch torque in a stop.
  The fifth-wheel solve uses the same two masses, and `drive_test` now expects the wheels to
  carry the weight less the cabin.
- **Tire load.** The tire sees the spring force after the anti-roll transfer. Damper, bump-stop
  boost and tilt fade act on the chassis only.
- **Tire.** The surface defaults of `/material/material.db`: static 0.9 along and 0.85 across,
  kinetic 0.75 and 0.79, slip term 0.1 s/m (`mu_static` 0.57, `mu_static_steered` 1.1,
  `mu_kinetic` 0.8 and `tire_viscous` 0.6 removed). The zero-crossing latch presets the bristle
  from the lateral pair. The bristle equations did not change: they were the spec's already.

Still fitted, all on the drivetrain and input side and none touched in this pass: `start_accel`
8.7, `throttle_follow` 0.5, `rolling_radius` 0.988, `launch_rpm` 900, pull-away wait 14 frames,
brake input delay 2 ticks.

2026-12-13: `throttle_follow` is no longer in the code: the effective throttle is the stock rule (truck-physics 3.5, turbo lag
only for turbocharged engines, throttle rising, clutch up). The `accel` and `brake_full` rows are to be measured again against it.

### Rows outside 2.5 %, by group

| group | pass 3 | pass 4 |
|---|---:|---:|
| Full stops with ABS at brake intensity 1 | 29 | 39 |
| Half pedal with ABS at brake intensity 1 | 6 | 25 |
| Brake intensity 0.5, 2.0 and 3.0, full and half pedal | 20 | 20 |
| `steer_step`, steering used and sideways move | 6 | 6 |
| ABS off | 5 | 5 |
| Coast-down in gear | 4 | 1 |
| all | 70 | 96 |

Groups are by label and script here, so the two "first upshift" rows of pass 3's table sit in
the full and half stop groups (they are run-up rows of `truck-stability-0`); that is why the
pass 3 column reads 29 and 6 where pass 3's own table had 28 and 5 plus 2. 13 rows moved inside
and 39 moved outside.

| number, default label | stock | pass 3 | pass 4 |
|---|---:|---:|---:|
| 0 to 60 mph, s | 21.95 | 22.08 | 22.24 |
| full-brake stop from 60 mph, cold, ft | 107.9 | 110.9 | 104.2 |
| mean deceleration of that stop, g | 1.119 | 1.089 | 1.159 |
| peak deceleration over 0.25 s, g | 1.325 | 1.238 | 1.397 |
| half-pedal stop, first braking of the launch, ft | 155.1 | 152.4 | 141.0 |
| full-brake stop, ABS off, ft | 90.4 | 90.2 | 90.6 |
| half-pedal stop on brakes at the 200 degree limit (`default-r2`), ft | 192.7 | 190.9 | 191.9 |

Moved inside (13): the first upshift is 5>9 in every label now (the two 0 to 60 mph rows of
`truck-stability-0`), the full stop of `truck-stability-0` on distance, time and mean and of
brake intensity 3.0 on distance and mean, both ABS-off peaks, three coast-down rows, one onset
row.

### The 39 rows that passed and now fail

All are braking rows and all say ours brakes harder than stock (the five "time from brake on to
0.5 g" rows among them are one or two ticks of 1/60 s).

| label | script | rows | stopping distance against stock |
|---|---|---:|---:|
| `default` | `brake_half` (first braking of the launch) | 3 | -9.1 % |
| `default` | `brake_full` (stopping time) | 1 | -3.4 % (was outside already) |
| `motor-brake-auto-1`, `retarder-auto-1` | `brake_half` | 10 | -6.2 %, -6.5 % |
| `truck-stability-0`, `truck-stability-1` | `brake_half` | 7 | -5.8 %, -8.0 % |
| `hardcore-simulation-1`, `suspension-stiffness-0`, `trailer-stability-1` | `brake_full` | 10 | -5.0 %, -4.9 %, -4.5 % |
| `retarder-auto-1`, `trailer-stability-0` | `brake_full` (stopping time) | 2 | -4.2 %, -4.0 % |
| `truck-stability-0`, `truck-stability-1` | `brake_full` (peak) | 2 | -0.4 %, -13.5 % |
| `abs-0` | `brake_full` (time, -2.6 %), `brake_half` (onset) | 2 | +0.2 %, -3.2 % |
| brake intensity 2.0 and 3.0 | `brake_half` (onset, peak) | 2 | -6.5 %, -15.7 % |

Why: pass 2 matched these stops with two fitted constants, rear static friction 0.57 (the rear
tires could not carry their share) and brake warming at 1.3 times the data file's rate. Both
are out. With the spec's values ours stops 3 to 9 % shorter wherever the brakes are between
cold and the limit:

- Stops on brakes at the 200 degree limit are inside (`default-r2` half stop -0.4 %, brake
  intensity 0.5 half stop -0.8 %). So the torque, the 1.1 and 0.9 split, the speed curve and
  the fade of 0.5 at the limit are right.
- The ABS-off full stop is inside on distance, mean and peak (+0.2 %, -0.3 %, -0.7 %). So the
  sliding law and the new weight split are right. Pass 3's trial of the kerb-weight centre of
  mass alone gave 107 rows outside; the difference is the rest of the specs.
- The spec owner's own check of the warm half stop came out 7 % over stock's force
  (`brake-torque.md` 6.1). Ours is 5.9 % short on distance in that stop.
- One trial with the warming rate back at 1.3 times and nothing else changed: 72 rows outside,
  the cold full stop +0.2 %. That is a diagnosis and it is not in the code. It says stock's
  brakes run hotter in the middle of a stop than 4 degrees a metre of full pedal gives. The
  first half-pedal stop of a launch stays 8.9 % short even then, so heat is not all of it.

### The unexplained rolling grip (`tire-slip.md` section 7)

The spec lists one stock behavior it cannot explain: a rolling wheel carries 1.2 to 1.4 times
its spring load without sliding, where the friction curve allows 0.9. No row fails because of
it. Solved the way spec 5.4 writes them (backward Euler on wheel speed and bristle, the
sliding ratio from the slip at the start of the sub-step), the spec's own equations do this:

| our truck, wheel slip in the stop (road speed less rim speed) | front, largest | worst rear wheel |
|---|---:|---:|
| full pedal, ABS on | 0.04 m/s | locks in turn, over 1 m/s on 54 of 127 ticks |
| full pedal, ABS off | 0.04 m/s | locked, over 1 m/s on 93 of 113 ticks |
| half pedal after a full stop, ABS on | 0.01 m/s | 0.04 m/s |
| half pedal after a full stop, ABS off | 0.01 m/s | 0.04 m/s |

The front wheels carry about 1.4 times their spring load at full pedal (by the torque formula
44 kN at the road a wheel at 20 m/s, on 31 kN of spring load) and stock's carry 1.42. The cause is the bristle damping term in the wheel's
own equation (`tire-slip.md` 4.3): it lets the deflection pass the friction curve while the
slip stays near zero. So the spec's reading "a braked wheel over 0.9 settles at several m/s of
slip" (4.2) is not what its equations give in discrete time.

The named tuning value asked for exists and is off: `Tuning::rolling_hold` (0). Set above 0.9
it treats a tire that has not broken away as having no slip along the wheel until its bristle
carries that ratio, then lets it slide by the spec's law. All labels with it at 1.2, 1.4, 1.55
and 1.7: 101, 101, 100 and 101 rows outside, against 96 with it off. Nothing else was fitted
around it.

One difference is left that the specs do not cover. At half pedal with ABS off stock's rear
wheels break away (at about 1.7 times load) and run 6 m/s slower than the road; ours keep
rolling, at about 1.4 times load by the torque formula.

### What stock's wheels do that ours still do not

Full pedal with ABS, a rear wheel's cycle, ours from `drive_scripts --trace`:

| | stock (pass 3, item 2) | ours, pass 4 | ours with `rolling_hold` 1.55 |
|---|---|---|---|
| road speed to zero | 2 frames | 2 to 3 frames | 1 to 2 frames |
| back to road speed | 6 frames, almost linear | 6 to 8 frames, almost linear (about 390 rad/s², stock about 430) | 1 frame |
| rolling before the next dive | 5 to 9 frames | 2 to 5 frames | about 10 frames |
| left and right | each wheel on its own timing | both wheels of an axle together, the two axles in turn | the same |

- The lock and the climb now look like stock's, with the wheel step at real speed. Three times
  real speed (the other reading of `tire-slip.md` section 5) was not tried; it would make both
  three times faster than stock's.
- Ours dives again sooner, so a rear wheel spends more of the stop sliding. By the sliding law
  a sliding wheel at speed grips harder than a rolling one, so this adds brake force. It is
  the spec's open item 4 (why stock's rear wheels wait 5 to 9 frames).
- Left and right lock together in ours because nothing differs between the sides on a level
  strip.

For the spec owner, in order: (1) where the brake temperature is advanced and with which step
length, and the ambient value (the measurements want about 1.3 times the heating of the read
formula, and the cold half stop wants more); (2) open item 4 of `tire-slip.md`, the wait
before a rear wheel dives again; (3) the place of the cabin joint, to put the cabin's pull at
the right height.

### Checked and not checked

- `drive_test`: all checks pass, 0 allocations in `Truck::tick`, 13 replay hashes identical;
  trailer rows settle and stop straight (loaded 174 ft, empty 104 ft from 60 mph).
- `just drive-check` (60 s scripted Barstow drive): PLAY PASS. 231 m driven, top speed 25.1 mph,
  at most 1.91 m off the lane centre, upright at the end (up.y 1.000), engine at idle after the
  final stop, body never touched the ground, no obstacle touched; truck step 28 us mean. The
  frame time of that run (62.6 ms) was taken with 13 jobs in the GPU queue and says nothing.
  The same drive on main was not run side by side.
- Not checked: any stock comparison with a trailer; a second truck; the lateral side (0.85 and
  0.79 are in, `steer_step` rows did not move); rain; the cabin's own motion, which is not
  simulated; the 0.018 s channel offset of `tire-slip.md` section 6 changes how stock's wheel
  recordings are read and no row of the table.

## Pass 5, 2026-12-06: air temperature, the ABS gate by yaw sign, the cabin's pull at its joint

Result first: 263 of 336 rows are within 2.5 %, 73 are outside. Main has 70 outside with five
fitted tire and brake constants; this has 73 with none of them. Pass 4 had 96.

The spec owner answered pass 4's three questions (second round of `brake-torque.md`,
`tire-slip.md` section 5, `mass-and-centre.md` section 9). What changed in `wts-drive`:

1. **Sub-steps: nothing to change.** The spec now confirms three wheel, tire and powertrain
   steps of 1/180 s in each 1/60 s step. That is what ours ran already.
2. **Brake temperature.** One explicit step a tick (the spec's "once per rendered frame") from
   chassis speed and the pedal before the ABS gates. It starts at and cools toward the weather's
   air temperature, less 6 degrees per 1000 m above 250 m of real height. Fade is unchanged,
   `P = 1 - 0.5 * T / 200`. The air temperature is the one named tuning value
   `Tuning::ambient_c`, 37 (was 20). The engine reads the sun profiles' `temperature[]` for the
   sky but not the climate profile's offset or which climate a place has, so nothing feeds the
   value yet; `Truck::set_air_temperature` is the way in. 37 is the spec's reading of the data
   files for a Barstow afternoon, not a measurement.
3. **ABS gate.** One gate a wheel, once a step before the sub-steps, from the state the last
   step left (ours did that already). New: the sign of the yaw rate picks the side each step.
   While the truck yaws right the left wheels close under 0.4 and the right ones under 0.8, and
   the other way round. No steering test (`abs_turn_steer` removed). The speed ratio uses the
   tire radius from the data, not our fitted rolling radius. With ABS off no gate closes.
4. **Cabin: not its own body in this pass.** The spec's "without a cabin body" form is in: the
   cabin's mass times the chassis acceleration along and across acts at the joint point, read
   from the game files (`TruckSpec::cabin_joint`: the chassis model's `cabin` locator, 0.20 m
   up, at the front end of the cabin model's box; 1.29 m up and 0.87 m behind the front axle on
   the W900). A stop now tips the nose down by that height over the centre of mass. Left out:
   the cabin's own springs, its pitch and roll against the hinge limits, and the under 0.9 kN
   the hinge passes down in a stop. The cabin model's box stands in for its collision bounds.

Nothing else was fitted.

### Rows outside 2.5 %, by group

| group | main (pass 3) | pass 4 | pass 5 |
|---|---:|---:|---:|
| Full stops with ABS at brake intensity 1 | 29 | 39 | 20 |
| Half pedal with ABS at brake intensity 1 | 6 | 25 | 19 |
| Brake intensity 0.5, 2.0 and 3.0, full and half pedal | 20 | 20 | 21 |
| `steer_step`, steering used and sideways move | 6 | 6 | 6 |
| ABS off | 5 | 5 | 6 |
| Coast-down in gear | 4 | 1 | 1 |
| all | 70 | 96 | 73 |

Against main 25 rows moved inside and 28 outside; against pass 4, 29 inside and 6 outside.

| number, default label | stock | main | pass 4 | pass 5 |
|---|---:|---:|---:|---:|
| 0 to 60 mph, s | 21.95 | 22.08 | 22.24 | 22.24 |
| full-brake stop from 60 mph, cold, ft | 107.9 | 110.9 | 104.2 | 107.2 |
| mean deceleration of that stop, g | 1.119 | 1.089 | 1.159 | 1.126 |
| peak deceleration over 0.25 s, g | 1.325 | 1.238 | 1.397 | 1.364 |
| half-pedal stop, first braking of the launch, ft | 155.1 | 152.4 | 141.0 | 144.7 |
| full-brake stop, ABS off, ft | 90.4 | 90.2 | 90.6 | 93.8 |
| half-pedal stop on brakes at the limit (`default-r2`), ft | 192.7 | 190.9 | 191.9 | 193.5 |

The air temperature is what moved the count. The same code with it back at 20: 96 rows
outside. At 22: 95. At 30: 88. At 37: 73. The cold full stop is -4.4 %, -2.1 % and -0.6 % at
20, 30 and 37. The new gate and the cabin's pull together did not change the count.

### Rows that passed in pass 4 and fail now (6)

| label, script | row | stock | ours | |
|---|---|---:|---:|---:|
| `abs-0`, `brake_full` | stopping distance, ft | 90.4 | 93.8 | +3.7 % |
| `abs-0`, `brake_full` | mean deceleration, g | 1.336 | 1.288 | -3.6 % |
| `abs-0`, `brake_full` | peak over 0.25 s, g | 1.769 | 1.720 | -2.8 % |
| `abs-0`, `brake_half` | peak over 0.25 s, g | 0.889 | 0.813 | -8.6 % |
| brake intensity 3.0, `brake_full` | stopping distance, ft | 73.5 | 77.1 | +4.9 % |
| brake intensity 3.0, `brake_full` | mean deceleration, g | 1.643 | 1.565 | -4.7 % |

Why: all six are stops where the front wheels are the limit, and the air temperature takes
0.04 off the fade factor everywhere below 200 degrees. With the air at 20 the ABS-off full stop
is +0.7 %, at 30 +2.3 %, at 37 +3.7 %. The stops with ABS want 37 and the stops without want
about 20. One air temperature cannot put both inside. Either those launches ran at different
times of day (the spec gives 22 to 37 around Barstow) or the ABS stops are still too strong
for another reason and 37 covers it. The recordings cannot tell: the brake temperature channel
was not recorded.

### Rows that passed on main and fail now (28)

All braking rows.

| label | script | rows | stopping distance against stock |
|---|---|---:|---:|
| `default`, `motor-brake-auto-1`, `retarder-auto-1` | `brake_half`, the first braking of its launch | 13 | -6.7 %, -5.2 %, -5.5 % |
| `hardcore-simulation-1` | `brake_full` after the stop from 99 mph | 3 | -5.0 % |
| `default`, `retarder-auto-1`, `suspension-stiffness-0`, `trailer-stability-0`, `trailer-stability-1` | `brake_full`, stopping time | 5 | -0.6 %, -1.6 %, -2.1 %, -1.9 %, -2.5 % |
| `suspension-stiffness-0`, `truck-stability-1` | `brake_full`, peak | 2 | -2.1 %, -10.2 % |
| `abs-0` | `brake_full`, distance and mean | 2 | +3.7 % |
| brake intensity 2.0 and 3.0, `truck-stability-0` | `brake_half`, onset or peak | 3 | -5.1 %, -13.5 %, -1.7 % |

- **First half-pedal stop of a launch, 5 to 7 % short.** The spec expected the air temperature
  to explain about 5 of the 9 %; it gave 1 to 2.4 points. On main the rear tires' fitted static
  friction of 0.57 held this stop back. What stock's rear wheels do in this stop is not
  recorded (the wheel recordings have the half stop second in the launch).
- **Full stops on brakes at the limit, 5 % short** (`hardcore-simulation-1`, also `default-r2`
  which was outside on main already). The air temperature changes nothing at 200 degrees. The
  half stop on the same hot brakes is inside (+0.4 %), so the torque is right and the excess
  is in what the rear wheels do under ABS.
- **Stopping time rows** with the distance inside: ours ends the stop faster below 5 mph.
- **ABS off:** above.

### Rear wheels under ABS against the spec's table (`brake-torque.md` 4.3)

Cold full stop, frames above 4 m/s, a wheel counted as down while its speed ratio is under 0.95.

| | stock | ours, pass 5 |
|---|---|---|
| frames | 126 | 121 |
| dips per rear wheel | 7, 7, 6, 8 | 5, 6, 6, 6 |
| frames down per rear wheel | 46, 24, 42, 38 | 27, 41, 49, 36 |
| deepest point of a dip | 0.00 to 0.53, about half of them full locks | 0.00 to 0.71, 12 of 23 under 0.05 |
| frames rolling between two dips | 9 to 13 in 20 of 25 | 1 to 8 in 11 of 19, 14 to 25 in 8 |
| front wheel frames under 0.95 | none | none |
| left and right | one at a time | one at a time |

The yaw-sign rule gives each wheel its own timing, as in stock, and the deep and shallow dips
come in the same mix. The wait between dips does not match: ours is either short (the bristle
is still loaded when the gate opens, the spec's reading) or long, where stock's is 9 to 13.
The spec lists this as not determined (what unloads the bristle while a gate is closed).

### Checked and not checked

- `drive_test`: 27 checks pass, 0 allocations in `Truck::tick`, 13 replay hashes identical.
  Full stop from 60 mph: bare 108 ft, loaded trailer 180 ft, empty trailer 107 ft.
- `just drive-check` (scripted Barstow drive, 60 s): PLAY PASS. 248 m driven, top speed
  21.7 mph, ends stopped and upright (up.y 1.000), 0.07 m from the lane centre, body never
  touched the ground, no obstacle contact. Truck step mean 81 us. Frame time mean 3.99 ms,
  99th percentile 6.89 ms, on a GPU shared with other runs (not a timing).
- Which side takes 0.4 comes from one stock recording (the spec says so); the code's own axis
  was not read.
- Not checked: a stock comparison with a trailer or a second truck; the air temperature
  against a recording (needs the telemetry's brake temperature channel in the bridge); the
  cabin as a body; the altitude term anywhere but the bench strip and Barstow (1.2 degrees
  there).
## Pass 6, 2026-12-06: brake temperature measured

Stock's brake temperature is now on file, per frame, from the telemetry SDK channel
`truck.brake.temperature`. No truck constant changed in this pass.

Recordings: `bench/drive/stock-brake-temp/abs1-full-half` (defaults) and `abs0-full-half`
(`g_abs 0`). Each launch ran `brake_full`, then `brake_half`. The `.wheels.csv.gz` files end
with three new columns: brake temperature (C), effective brake, game time (minutes).

| | ABS on | ABS off |
|---|---:|---:|
| game time at the start of the launch, minutes | 600 | 600 |
| temperature on the first frame, C | 30.12 | 29.42 |
| when the brake goes on for the full stop | 30.45 | 29.63 |
| at the end of the full stop | 163.51 | 141.69 |
| rise over the full stop | 133.1 | 112.1 |
| stopping distance, ft | 108.0 | 90.3 |
| rise per metre of the stop | 4.04 | 4.07 |
| first frame of the next script (6 s later) | 155.89 | 135.34 |
| when the brake goes on for the half stop | 128.19 | 112.00 |
| end of the half stop | 200 (reached 14.5 m/s) | 200 (reached 9 m/s) |

What this settles:

1. **Start temperature: about 30 C in both launches.** ABS on and off start 0.7 C apart, at
   the same game time (10:00, the preview save's). Neither 37 C nor 20 C is the start. The
   two fits differed for another reason: the ABS-off stop is 18 % shorter, so its brakes end
   21 C cooler and fade less in the stop that follows.
2. **The air temperature is a little above the start value.** With no pedal the brakes warm
   from 30.13 to 30.45 C in the 22 s run-up. At the spec's cooling rate that puts the air
   near 31.5 C. The SDK has no air temperature channel, so this is inferred.
3. **Warming follows the spec's formula at the data file's rate, 4.0.** Run on the recorded
   speed and pedal from the recorded start, `T += (|v| * u * 4.0 - (T - T_amb) * 0.01) * dt`
   gives 161.75 C at the end of the ABS-on full stop (recorded 163.51, 1.3 % more rise) and
   199.93 C at the end of the half stop (recorded 199.93). Our `brake_heat` 1.3 is 30 % too
   fast.
4. **Cooling is the spec's 0.01 per second.** 155.89 to 152.21 C over 2.98 s at rest gives
   0.0100 with the air at 30 C; the 22 s run-up at speed gives the same rate, so road speed
   does not cool the brakes faster.
5. **The top temperature is 200 C,** and the half stop that follows a full stop spends its
   second half there.
6. **Fade is consistent with `P = 1 - 0.5 * T / 200`, loosely.** In the ABS-on half stop no
   wheel locks. From 163 to 200 C the formula with the speed curve of 5.6 predicts 10 % less
   brake force and stock loses 4 % (7.20 to 6.92 m/s2). At a steady 200 C the speed curve
   predicts 17 % more from 14 to 1 m/s and stock gains 13 %. The deceleration includes drag
   and tire effects, so this is a check within about 6 %, not a measurement of the factor.

Not determined: the air temperature itself and how it moves with the hour and the weather
(one hour recorded, clear sky); a first stop of a launch at half pedal with ABS on or off
(the two `half, full` launches were dropped to keep the owner's PC free); the fade factor
by itself; why the half-pedal deceleration takes 0.6 s to build.

The channel is not in Roadwright's bridge yet. These launches used a copy of Roadwright's
committed source with three lines added to `rw-bridge` (`plugin.rs`: a `BrakeTemp` channel
kind, the row `truck.brake.temperature` as a float, its store; `protocol.rs`: the field
`brake_temperature` in `Telemetry`), built into its own target folder and passed as
`--runner`. Roadwright itself was not touched. `drive --wheels` writes 0 in the temperature
column with a bridge that lacks the channel.

## Pass 7, 2026-12-06: the measured air temperature and a fade curve fitted to it

Result first: 269 of 336 rows are within 2.5 %, 67 are outside. Main has 70 outside. This is
the spec-based truck of passes 4 and 5 with two values changed from pass 6's recordings:

1. **Air temperature 31.5 C** (`Tuning::ambient_c`, was 37), one value for ABS on and off.
   The brakes start at it; stock starts 1.4 C under it. The warming rate stays 4.0.
2. **Fade `P = 1 - 0.5 * (T / 200)^0.85`** (`Tuning::brake_fade_power`, new; 1 is the spec's
   straight line). Fitted, one number. Both ends stay where the spec has them: 1 at 0 C and
   0.5 at 200 C. In between it takes up to 3.5 % more than the line (at 100 C 0.723, line 0.750).

The recordings' "effective brake" column could not be used for the fit: it is the pedal after
the game's input handling (0.50 through the whole half stop), not a force. The fit is against
stopping distance in the launch with the recorded temperatures and no wheel lock in the half
stop (`abs1-full-half`), the cleanest fade measure on file:

| `bench/drive/stock-brake-temp`, distance against stock | power 1 | 0.85 | 0.7 | 0.55 |
|---|---:|---:|---:|---:|
| ABS on, full stop from 30 C (108.0 ft) | -2.0 % | +0.5 % | +1.5 % | +5.4 % |
| ABS on, half stop from 128 C to the limit (183.1 ft) | -2.3 % | -0.2 % | +1.6 % | +3.8 % |
| ABS off, full stop from 29 C (90.3 ft) | +3.2 % | +4.7 % | +7.5 % | +10.1 % |
| ABS off, half stop from 112 C (169.5 ft) | +1.7 % | +4.2 % | +7.0 % | +9.6 % |
| rows outside 2.5 %, all 336 | 88 | 67 | 66 | 74 |

In the ABS-on half stop between 175 and 196 C the line gives 7.6 to 7.8 m/s2 where stock has
7.35 to 7.39; at a steady 200 C below 12 m/s both have 7.25 to 7.33. So stock's brakes at
150 to 190 C are about 5 % weaker than the line and equal to it at the top. 0.85 was taken
because it fits that launch; 0.7 has one row fewer outside but is worse on all four stops.

### Rows outside 2.5 %, by group

| group | main | pass 5 | pass 7 |
|---|---:|---:|---:|
| Full stops with ABS at brake intensity 1 | 29 | 20 | 19 |
| Half pedal with ABS at brake intensity 1 | 6 | 19 | 16 |
| Brake intensity 0.5, 2.0 and 3.0, full and half pedal | 20 | 21 | 19 |
| `steer_step`, steering used and sideways move | 6 | 6 | 6 |
| ABS off | 5 | 6 | 6 |
| Coast-down in gear | 4 | 1 | 1 |
| all | 70 | 73 | 67 |

Against main 26 rows moved inside and 23 outside. The default label's cold full stop is
108.5 ft (stock 107.9).

### Rows that pass on main and fail here (23)

| label | script | rows | stopping distance against stock |
|---|---|---:|---:|
| `default`, `motor-brake-auto-1`, `retarder-auto-1` | `brake_half`, the first braking of its launch | 11 | -7.0 %, -5.0 %, -5.4 % |
| `hardcore-simulation-1` | `brake_full` after the stop from 99 mph | 3 | -4.2 % |
| `retarder-auto-1`, `suspension-stiffness-0`, `trailer-stability-0`, `trailer-stability-1` | `brake_full`, stopping time | 4 | -2.4 %, -2.2 %, -1.5 %, -2.1 % |
| `suspension-stiffness-0`, `truck-stability-1` | `brake_full`, peak | 2 | -2.2 %, -9.7 % |
| `abs-0` | `brake_full`, distance and mean | 2 | +4.6 % |
| brake intensity 3.0 | `brake_half`, peak | 1 | -13.0 % |

What is still wrong, by cause:

- **ABS off is 3 to 5 % long at a known temperature**, with the line or the curve, while ABS
  on is right. The fade cannot be the cause (same temperatures, opposite sign). With ABS off
  stock's rear wheels are locked and its fronts are not, so the miss is in what a locked rear
  tire or a front tire at its limit gives, not in the brake.
- **The first half-pedal stop of a launch is 5 to 7 % short.** No recording has the
  temperature of this case (pass 6 dropped the `half, full` launches).
- **Full stops that start at the temperature limit are 4 % short** (`hardcore-simulation-1`).
  Both fade forms give 0.5 there.
- **Stopping time** with the distance inside: ours ends the stop faster below 5 mph.
- **Rear wheel timing under ABS** is as in pass 5.

Checked: `drive_test` 27 checks pass, 0 allocations in `Truck::tick`, 13 replay hashes
identical; `cargo test -p wts-drive`; `cargo check --workspace --all-targets`. Not run again:
`just drive-check` (CPU-only pass; it passed on pass 5's truck, and only two brake values
changed since). Not checked: the fade curve against a force measurement (none exists; the
check is distance and deceleration, which include tires and drag); the air temperature at
another hour or place; a trailer or a second truck against stock.

## Repeat tolerance

The stock game does not repeat a run bit for bit. Two launches of the same five scripts at
default settings (`default` and `default-r2`, table above) agree within 2.5 % on every number
except "time from brake on to 0.5 g", which moved by one 1/60 s tick (0.12 s and 0.10 s). The
speed curves of the two launches stay within 1 mph of each other at any time. A stock-versus-ours
difference under 2.5 % is inside that noise.

The pipe poll missed some telemetry frames in every launch (the header line `frames` of each
curve gives the count, up to 332 of 4,229 in one `accel` run). A missed frame leaves a gap in
the curve. The numbers are read by game time, so a gap does not shift them.

## Brake heat carries over inside a stock launch

A stock stop is longer when the same launch braked hard just before it. `brake_full` at
default settings stops in 107.9 ft as the first script of a launch, 111.6 to 115.4 ft after
`turn` (one stop from 20 mph), 127.2 ft after a half-brake stop from 60 mph, and 135 to
136 ft after the stop from 99 mph that ends `accel`. Teleporting back to the start and 6 s
of rest do not undo it. The telemetry the bridge passes on has no brake temperature, so the
cause is inferred from the order alone.

What the tables do about it:

- The default table and the speed-over-time tables take `brake_full` from `default-cold-a`
  (scripts: `brake_full`, `brake_half`) and `brake_half` from `default-cold-b` (scripts:
  `coast_gear`, `brake_half`, `brake_full`). In both, the script named is the first hard stop
  of its launch. Our `default` runs start each script with a new, cold truck. Our runs under
  every other label go in the stock launch's order with the brake temperature carried over.
- In the settings table, "stock change" compares each braking run with the default run that
  had the same hard stops before it. The match is exact for braking intensity, ABS, hardcore
  simulation, motor brake and retarder. For truck stability, trailer stability and suspension
  stiffness the setting's launch ran `turn` first and its reference did not, which alone
  adds about 4 % to the stopping distance. A stock braking change under 7 % for those three
  settings is inside the order effect.
- Scripts per launch: `default` and `default-r2` ran `accel`, `brake_full`, `brake_half`,
  `coast_gear`, `turn`; each setting ran the scripts its rows show, in the order the
  `order in the launch` header line of each curve file gives.

## What could not be matched

- **Coast-down in neutral.** Not recorded. The bridge has no neutral input. `drive --neutral`
  (pass 2) tried `g_trans 1` mid-drive to get neutral; the gearbox stayed in gear, so that
  recording is an in-gear coast and was not kept. A second try with `g_trans 3` did not
  finish: after a PC restart the game exits with code 53 within 3 s of every launch through
  `rw-runner` (Steam was not running), and starting Steam was outside this task. Roadwright
  needs a `neutral` or `clutch` input for this row.
- **Shifting modes other than the simple automatic.** `g_trans` 1 (real automatic) was
  tried: the truck sat in neutral at full throttle for the whole 400 s, because that mode
  waits for a gear input to select drive. `g_trans` 2 (sequential) and 3 (H-shifter) need
  gear inputs for every change. None of the three could be driven, for the same missing
  inputs. Every stock run here is `g_trans` 0, the default. Our truck has one automatic.
- **Top speed.** The longest level straight in the map is 2,156 m. The stock truck reaches
  99.1 mph at 1,980 rpm at the end of the 1,900 m strip and is still gaining about 0.2 mph per
  second there; ours reaches 99.1 mph at the same point. No speed limiter shows in either
  curve. A true top speed needs a longer road than the map has level.
- **Steady turn on a known-radius curve.** No level curve of known radius was looked for.
  The `turn` script holds a fixed steering input of 0.05 for 4 s at 20 mph on the straight,
  and the radius is worked out from speed and yaw rate. `turn_45` does the same at 45 mph.
  The game treats the command as a rate, so the simulation used 0.019 of the 0.05 at 20 mph
  and 0.009 at 45 mph; ours shapes it the same way since pass 2.
- **Step steer, clean recording.** The `steer_step` stock curve was recorded once, with
  missed telemetry frames. A second recording had a 31-frame input latency and was dropped; a
  third could not be made (launch failure above).
- **Lane keeping.** The stock side's correction on the straights stayed below what the game
  registers (its effective steering read 0 in every straight run), and the truck drifted at
  most 0.12 m from the line in 1,900 m.
- **Stock longitudinal acceleration.** The stock curves hold the game's own acceleration
  channel. Ours hold the speed difference between written ticks. The table's deceleration
  numbers come from speed and distance on both sides and do not use that column.
- **Settings our tuning does not have:** see the "ours has it" table. For those, the stock
  change is real and our column is our default run.
- **Settings not run at all:** `g_cabin_suspension_stiffness` (camera only),
  `g_steer_autocenter` (the scripts feed a steering position), `g_pedal_clutch_range` and
  `g_clutch_brake` (no clutch input), `g_axle_drop_auto` (no lift axle on this chassis),
  `g_fuel_simulation`, `g_engine_start_auto`, `g_emergency_brake`, `g_trailer_advanced_coupling`
  (no trailer), `g_bad_weather_factor`, `g_fatigue`, `g_upshift_coef` and `g_downshift_coef`.
- **Trailer.** Every run is the tractor alone, like `drive_test`. Trailer stability was set
  to both ends to show it changes nothing without a trailer. One loaded run follows.

## Loaded Volvo against the stock hook measurement (2026-12-07)

Stock numbers: wts-re `specs/runtime-measured.md` section 4 (ATS 1.62.2.2s, full throttle from rest on
the level straight at 22143.0, 3.80, 484.0, traffic off, automatic). The stock profile's truck and trailer
were read from its save: Volvo VNL, long chassis, D16 600, 18-speed with retarder, trailer
`/def/vehicle/trailer/bottom_dump/chassis.sii` (45 ft, three axles). Its `trailer_def` is kept in the save
as a token, so ours takes `scs.bottomdumper.single_45_3.horizontal` (8,451 kg empty, limit 32,000 kg).
The spec says "cargo 55,494 lb" (25,172 kg). That is over the trailer's limit with this definition, so two
readings were run: cargo 25,172 kg (55,494 lb of cargo) and cargo 16,721 kg (55,494 lb of trailer and cargo).

```text
drive_scripts --out <dir> --truck volvo.vnl --chassis long --engine d16_600 --transmission 18_speed_retarder \
    --trailer-chassis def/vehicle/trailer/bottom_dump/chassis.sii \
    --trailer-def def/vehicle/trailer_defs/scs.bottomdumper.single_45_3.horizontal.sii \
    --cargo-kg 25171.6 --scripts accel,brake_20,brake_16
```

`brake_20` and `brake_16` are full throttle to 19.82 and 15.70 mph (the speeds stock was braked from), then
brake 1 to a stop. "Before" is main before this change (pull-away by a fixed 8.7 m/s2); "after" pulls away in
the highest gear that reaches 1500 rpm within 0.5 s at full torque (`Tuning::start_reach_s`), which keeps the
W900's 5th and gives stock's 2nd here. Nothing else changed: the brakes and tires are as main has them.

| Measure | Stock | 25,172 kg cargo, before | after | 16,721 kg cargo, before | after |
|---|---|---|---|---|---|
| 0 to 10 mph | 4.08 s | 5.70 | 4.65 (+14 %) | 5.36 | 4.16 (+2.0 %) |
| 0 to 20 mph | 10.03 s | 12.68 | 12.66 (+26 %) | 10.44 | 10.40 (+3.7 %) |
| 0 to 30 mph | 17.88 s | 21.75 | 21.70 (+21 %) | 19.09 | 19.04 (+6.5 %) |
| Pull-away gear, time, rpm | 2, 0.22 s, 600 | 1, 0.23 s, 599 | 2, 0.23 s, 599 | 1, 0.23 s, 599 | 2, 0.23 s, 599 |
| 1st shift (stock 2>5) | 1.98 s, 1468 | 1>4 2.03 s, 1468 | 2>5 2.22 s, 1414 | 1>4 1.92 s, 1460 | 2>5 2.08 s, 1444 |
| 2nd (5>8) | 4.20 s, 1277 | 4>7 4.27 s, 1324 | 5>8 4.73 s, 1292 | 4>7 4.07 s, 1338 | 5>8 4.43 s, 1303 |
| 3rd (8>10) | 6.95 s, 1216 | 7>10 7.07 s, 1246 | 8>10 7.93 s, 1233 | 7>10 6.63 s, 1257 | 8>10 7.32 s, 1241 |
| 10>12 | 10.05 s, 1189 | 11.72 s, 1205 | 11.65 s, 1203 | 10.65 s, 1209 | 10.58 s, 1208 |
| 12>14 | 15.05 s, 1169 | 18.08 s, 1184 | 18.03 s, 1184 | 16.03 s, 1187 | 15.97 s, 1186 |
| 14>16 | 23.93 s, 1149 | 29.62 s, 1168 | 29.57 s, 1168 | 25.48 s, 1169 | 25.43 s, 1169 |
| Highest rpm, first 25.9 s | 1748 | 1726 | 1670 | 1719 | 1702 |
| Full brake from 19.82 mph: distance | 4.85 m (15.9 ft) | 17.1 ft | 17.1 ft (+7.5 %) | 15.4 ft | 15.3 ft (-3.8 %) |
| same: time | 1.07 s | 0.97 | 0.97 (-9 %) | 0.92 | 0.90 (-16 %) |
| Full brake from 15.70 mph: distance | 3.48 m (11.4 ft) | 12.1 ft | 12.0 ft (+5.3 %) | 10.8 ft | 10.6 ft (-7.0 %) |
| same: time | 0.95 s | 0.83 | 0.84 (-12 %) | 0.78 | 0.77 (-19 %) |

What still differs:
- With the light reading every shift comes 5 to 6 % late, the same share at every gear: the rig is about 5 %
  heavier or 5 % weaker than stock's. Which reading of the load is right decides most of it; the stock cargo
  mass and trailer definition should be read from the telemetry's trailer configuration in the next capture.
- Stock's stops fit a constant 8.5 m/s2 from 0.03 s after the pedal (distance over speed 0.547 s, time 1.07 s).
  Ours brake late and hard: about 0.2 s before the deceleration builds, then 11 to 13 m/s2, rising as the wheels
  slow along the spec's brake curve (1.5 at rest). Stock looks held near 0.87 g, close to the 0.9 static
  friction, where ours is held only by brake torque. No spec explains stock's flat stop with a heavy trailer;
  nothing was fitted.
- The first shift comes 0.10 to 0.24 s after stock's; the cause was not looked into.

### 2026-12-07, brakes and shifts (branch `claude/ots-brakeshift`)

Spec: wts-re `brakes-shifts-coupling.md`. Light cargo reading (16,721 kg), same `drive_scripts` command as above.

Trailer coupling (landed `8c500c1`): `just drive-check "--trailer"` kingpin gap 0.187 m -> 0.000 m. The gap was
opened by the obstacle contact step (`truck/contact.rs`), which pushed the truck and trailer by different amounts
(up to 0.1 m a tick). Fix: the hard lock of spec 3.3, a direct projection of the pivot error (a few passes, split
by effective inverse mass) after the three sub-steps and again after the contact pushes.

Shifts: the throttle target while the gearbox waits for the gear and closes the clutch is now the spec's rev-match
(2.1): `clamp(0.01 * (driveshaft rpm * target ratio - engine rpm) + 0.06, 0, 0.2)`, through the existing filter
that halves the gap each step. Before, it was 0 for the whole shift.

| Measure | Stock | Before | After |
|---|---|---|---|
| W900 0 to 60 mph | 21.95 s | 22.24 | 21.81 |
| W900 60 to 0 | 107.9 ft | 108.5 | 108.7 |
| W900 shifts 9>11, 11>13, 13>15, 15>17, 17>18 | 4.6, 6.9, 10.4, 15.4, 24.3 s | 4.70, 7.08, 10.48, 15.67, 24.55 | 4.60, 6.92, 10.23, 15.32, 24.12 |
| Volvo 0 to 10 / 20 / 30 mph | 4.08 / 10.03 / 17.88 s | 4.16 / 10.40 / 19.04 | 4.06 / 10.13 / 18.57 |
| Volvo shifts 5>8, 8>10, 10>12, 12>14, 14>16 | 4.20, 6.95, 10.05, 15.05, 23.93 s | 4.43, 7.32, 10.58, 15.97, 25.43 | 4.33, 7.12, 10.32, 15.62, 24.97 |
| Volvo stop from 19.82 mph | 15.9 ft, 1.07 s | 15.4 ft, 0.90 s | 15.5 ft, 0.92 s |
| Volvo stop from 15.70 mph | 11.4 ft, 0.95 s | 10.6 ft, 0.77 s | 10.6 ft, 0.77 s |

Decision to engage is 0.683 s in ours (clutch opens 0.167 s, waits 0.5 s, one step). Stock's 0.775 s was tried as
0.09 s extra wait: every shift then came 0.1 to 0.4 s late and W900 0 to 60 went to 22.34 s, so it is not in.
The W900 60 to 0 is 0.2 ft longer because the stop now starts a little earlier in a slightly different engine state.

Brakes: nothing changed. Ours has no pedal smoothing or air-pressure term (`brake_rise` is 0), and the trailer
gets the same level in the same step. Per wheel the trace shows the build-up the spec's tire model gives:
bristle deflection rises with the 0.32 s time constant toward brake torque over load, the force passes
1.5 times the load before any wheel dives, and the ABS gate (0.8 / 0.4) first closes 0.5 to 0.6 s after the
pedal. The W900 full stop, which matches stock to 0.8 ft, has the same 0.35 s build-up. Stock's "flat 0.86 g"
is two numbers (4.85 m, 1.07 s) fitted with a first-order lag, not a measured curve. With a trailer wheel at
1.4 times the load in torque (spec 1.6), the spec's own equations cannot reach the 0.9 grip in 0.05 s (they need
a torque of 6 times the load), so the spec does not explain a flat 0.86 g here. Open question for the next
stock capture: the per-frame speed of the loaded stop and the cargo mass, not just distance and time.

### 2026-12-07, brake line removed (branch `claude/ots-brakeline`)

Spec: wts-re `brakes-shifts-coupling.md`, "Follow-up 2026-12-07" (F3: stock has no brake-line delay, only the
one-frame hand-over). `Truck::tick` had a two-tick brake line; it is now one tick (the pedal logged in frame N
moves the speed in frame N+1). The 0.32 s tire relaxation and the brake torque are unchanged.

Two clocks, same `drive_scripts` commands as above (W900 `--scripts brake_full`; Volvo with the trailer at
16,721 kg cargo, `--scripts brake_20,brake_16`). "From 1 m/s2" starts at the frame before the first one whose
deceleration passes 1 m/s2 (spec item 4); `wts-baseline` now reports it as "stopping distance/time from 1 m/s2".

| Measure | Stock | Before (2 ticks) | After (1 tick) |
|---|---|---|---|
| W900 60 to 0, from the pedal: distance, time | 107.9 ft, 2.43 s | 108.7 ft, 2.38 s | 106.2 ft, 2.34 s |
| W900 60 to 0, from 1 m/s2: distance, time | 103.5 ft, 2.38 s | 105.8 ft, 2.35 s | 104.7 ft, 2.32 s |
| Volvo from 19.82 mph, from the pedal | 15.9 ft, 1.07 s | 15.5 ft, 0.92 s | 15.0 ft, 0.90 s |
| Volvo from 19.82 mph, from 1 m/s2 | not re-measured | 14.6 ft, 0.89 s | 14.5 ft, 0.89 s |
| Volvo from 15.70 mph, from the pedal | 11.4 ft, 0.95 s | 10.6 ft, 0.77 s | 10.2 ft, 0.74 s |
| Volvo from 15.70 mph, from 1 m/s2 | not re-measured | 9.4 ft, 0.72 s | 9.4 ft, 0.70 s |

The stock Volvo stop (15.9 ft, 1.07 s) still needs re-measuring from the 1 m/s2 clock (the hook harness is doing
it); until then the Volvo rows compare ours on either clock with stock on an unknown clock. W900 from the pedal:
ours is now 1.6 % under stock's 107.9 ft (was 0.7 % over); the stop starts one frame earlier, worth about 1.4 ft
at 60 mph.

### 2026-12-07, starting gear from the spec (branch `claude/ots-brakeline`)

The fitted pull-away rule (highest gear reaching 1500 rpm within 0.5 s, commit 71917e4) is replaced by stock's
(brakes-shifts-coupling 2.5): the highest gear with `0.5 * T_max * final drive * ratio / (r * M) - 0.04905 -
9.81 sin(grade)` above 3 m/s2 with a trailer, 5 without; M is 32,000 kg with a trailer on the flat, the
truck's kerb mass (no fuel) without one. W900 without a trailer: 5th (stock 5>9), 0 to 60 mph 21.81 s and
60 to 0 106.2 ft as before the change; its fifth gear is only just over the 5 threshold (4.93 with fuel), so the kerb mass
(not the mass with fuel, which gave 4th) matters. Loaded Volvo (both cargo readings): 2nd, 2>5 at 2.22 s and
2.08 s as before. The job `27:2` (`OTS_SIM_JOBS=27:2`, 1500 simulated seconds) delivers again. The spec's
"rpm-match" gear, the other half of the max, is not implemented: from rest it is gear 1 in every case here.

### 2026-12-07, brake fade, trailer brakes and the loaded Volvo at 16,100 kg (branch `claude/ots-brakefade`)

Specs: wts-re `brake-torque.md` 2 and 3, `brakes-shifts-coupling.md` follow-ups 1 and 2, `runtime-measured.md` 9.
Cargo is now 16,100 kg (the live capture's), not 25,172 or 16,721. All runs cold (brakes at the 31.5 C ambient),
`drive_scripts --scripts brake_20,brake_full`; Volvo with `--cargo-kg 16100` and the bottom-dump trailer. Stock
columns are read from the per-step CSVs of `runtime-measured.md` 9 (`bp2-brake.csv`, `bc1-brake.csv`) on the same two
clocks as ours (hookmatch needs a hookmatch CSV, which `drive_scripts` does not write).

What brake-torque.md 2 and 3 need, against our code (nothing was missing, so no behavior change landed):
- Wheel-speed factor `C(w) = 1 + (peak - 1) / (1 + n / rpm)` with the wheel's own speed: in `wheels::tires`, on truck and trailer wheels alike.
- Fade `P`, one brake temperature per truck, advanced once per tick from chassis speed times the pedal (4 degrees a metre),
  cooling 0.01/s toward the ambient value, clamped at 200; starts at ambient at spawn; carried through a stop, and between
  scripts with `--carry-heat`. Ambient is 31.5 C (measured in pass 7), less 6 C per 1000 m above 250 m.
- Fitted, not spec: `brake_fade_power` 0.85 (spec is linear, power 1). With power 1 the W900 60 to 0 is 104.7 ft (stock 107.9,
  power 0.85 gives 106.2) and 20 mph 13.5 ft, so the fit stays (pass 7); it should be dropped once the real ambient is known.
- Trailer wheels: same A (21,000 N m a wheel), same `C(w)`, same pedal in the same step, same ABS gate, balance 1.
  The only difference from the truck is fade: the spec (`brakes-shifts-coupling` 1.3) gives the trailer `P = 1`.
  New `Tuning::trailer_brake_fade` (default off, `--tune trailer_brake_fade=1`) puts the truck's `P` on the trailer too.
  Measured on, the loaded build-up gets slower (1.0 3.2 5.0 6.6 against 1.1 3.4 5.4 7.0 m/s2 per 50 ms) and the 60 mph stop longer
  (124.2 ft against 118.7), away from stock, so it stays off.

Stops, cold (stock from the per-step CSVs; ours reached from 8.91 / 8.88 m/s, stock from 9.07 / 8.93, so ours is 1.7 % and 0.6 %
slower at the pedal and distances scaled by v squared are +3.5 % and +1.2 %):

| Stop | Stock, pedal clock | Ours, pedal clock | Stock, 1 m/s2 clock | Ours, 1 m/s2 clock |
|---|---|---|---|---|
| W900, no trailer, 20 mph | 4.37 m, 0.917 s | 4.20 m, 0.817 s | 4.22 m, 0.900 s | 4.05 m, 0.800 s |
| Volvo + 16,100 kg, 20 mph, stop 1 | 4.92 m, 1.050 s | 4.57 m, 0.883 s | 4.78 m, 1.033 s | 4.42 m, 0.867 s |
| Volvo, stop 2 (warm) | 5.16 m, 1.083 s | not run warm | 5.01 m, 1.067 s | |
| W900, 60 mph | 107.9 ft, 2.43 s (hook run) | 106.2 ft, 2.34 s | 103.5 ft, 2.38 s | 104.7 ft, 2.32 s |
| Volvo + 16,100 kg, 60 mph | no stock run | 118.7 ft, 2.58 s | | 117.2 ft, 2.57 s |

(Stock's own distance by the CSV differs a little from the table in `runtime-measured.md` 9, 4.45 m and 5.00 m: that
table integrates to the step the speed reads under 0.05, the CSV rows are summed here by the trapezoid rule.)
W900 0 to 60: 21.81 s (stock 21.95), unchanged.

Build-up from the speed column (deceleration per 50 ms from the pedal frame, m/s2, first six bins):

| | Bin 1 | 2 | 3 | 4 | 5 | 6 |
|---|---|---|---|---|---|---|
| W900 stock | 1.2 | 5.2 | 8.6 | 11.0 | 9.3 | 10.2 |
| W900 ours | 1.1 | 4.7 | 7.8 | 10.3 | 10.0 | 8.8 |
| Volvo stock, stop 1 | 1.2 | 3.8 | 5.9 | 7.7 | 9.3 | 10.6 |
| Volvo ours | 1.1 | 3.4 | 5.4 | 7.0 | 8.5 | 9.7 |

- Jerk (bins 2 to 3): W900 stock 68 m/s3, ours 62 (ratio 0.91); Volvo stock 42, ours 40 (0.95). Our simulated jerk already
  matches the measurement; the spec's own estimate (94 and 63 m/s3, "ratio 0.7 to 0.8") is the number that is off, so the gap
  is in the spec's hand estimate of R, not missing torque or an extra delay in ours.
- Build-up is 8 to 10 % slower than stock on both trucks, then ours does not stop building: the loaded Volvo goes 11 to 14 m/s2
  between 0.3 and 0.6 s while stock holds 10 to 11 and ends its stop at 7 to 8. That is why ours stops 7 % short in distance and
  16 % short in time. The cause is the one the spec lists as unknown (the rolling wheel's 1.2 to 1.4 grip over the spring load,
  `tire-slip.md` 7), and the rise of `C(w)` as the wheels slow. Nothing was fitted to close it.

### 2026-12-07, tire cap and ABS against `tire-slip` third pass (branch `claude/ots-tirecap`)

Question: does `wts-drive` follow the spec's bristle cap (`k z = mu_k^2 |s_new| / q`, q from the slip at the start of the
sub-step, no road multiplier, load term or slip-velocity term, same k, d, c, W on tractor and trailer) and its ABS (one
all-or-nothing gate a wheel, closes under 0.8 or 0.4 by yaw sign, reopens over 0.95, cuts the wheel's whole torque, once a
physics step)? Answer: yes already, nothing to change. `wheels::tires` reads q from the entry slip, solves
`z_new = (z + h s_new) / (1 + h sigma)` with `sigma = k q / mu_k^2` (so a steady slip gives the curve, and a slip that grows
in a step raises the cap by the same ratio), and the trailer reuses the truck's `WheelConsts`. `abs_gates` is the gate above and
`tires` zeroes `pressure` when it is closed. Two unit tests in `wheels.rs` pin this: a wheel held at a steady slip of 0.05, 0.5, 1
and 4 m/s ends at `k z` within 0.01 of `mu_k + (mu_s - mu_k) exp(-s/4)` for loads 20 to 100 kN, and the gate closes at 0.75,
stays closed through 0.94 and reopens at 0.96.

Bench, cold, defaults, from the pedal frame (`drive_scripts`, W900 `brake_20,brake_full,accel`; Volvo with the bottom dump at
16,100 kg `brake_20,brake_full`). Before and after are the same code. Stock from the table above.

| Measure | Stock | Ours (before = after) |
|---|---|---|
| W900 20 mph: distance, time | 4.37 m, 0.917 s | 4.32 m, 0.833 s |
| Volvo 16,100 kg, 20 mph: distance, time | 4.92 m, 1.050 s | 4.69 m, 0.900 s |
| W900 60 to 0, from the pedal | 107.9 ft, 2.43 s | 107.7 ft, 2.350 s |
| W900 0 to 60 | 21.95 s | 21.81 s |
| Volvo 20 mph deceleration, 0.3 to 0.6 s and 0.6 to 0.9 s | plateau 10 to 11, tail 7 to 8 | 12.4, 11.8 (no tail) |
| ABS dive period, trailer wheels (60 mph Volvo stop) | 0.25 to 0.32 s | 0.5 to 1.0 s; 20 mph stop: one dive, no second |
| ABS dive period, W900 rear wheels, 20 mph | not measured | 0.30 s |
| Closed time of a trailer gate | 0.02 to 0.12 s | about 0.11 s (7 frames) |

What differs from stock, found in a per-sub-step print of the wheel step (temporary, not kept):
- Ours trailer wheels climb along `kz' = (k/d)(f - kz)` (4 per second at first, `f = T/(r N)` about 2.4) to 1.9 times load, then dive and the
  gate closes: the same 1.9 as stock's 1.8 to 2.0. The tractor wheels in ours never dive: a steer wheel sits at `k z` 1.3 and a drive wheel
  creeps 0.6 to 1.5 at 0.01 to 0.03 m/s slip with the slip before the step near 0 (spec 3rd pass item 3 describes the same creep), and
  they roll to the end of the stop. Stock's tractor wheels 1 and 5 cycle with periods of 0.18 to 0.38 s. So the Volvo's tractor carries
  1.3 to 1.5 times load for the whole stop in ours, where stock's cut wheels pull the vehicle total to 0.9 to 1.07 times load. That is the 12.4 against 10 to 11.
- After the trailer gate reopens, `k z` starts again at 0.6 (the zero-crossing preset 0.8, decayed while the wheel spins up) and needs
  about 0.3 s to climb to 1.9 again, so a period is 0.5 s or more.

Tried and not kept (local edits, reverted):
- A hard cap `|z| <= |s_new| / sigma` after the solve: W900 0 to 60 25.6 s (stock 21.95). With slip near 0 the ratio `s_new / s_old` is noise, so
  the cap throws away the drive force. The spec's relation holds only "at equilibrium" (change per step under 15 % of slip), not as a clamp.
- The same with `max(|s_new|, |s_old|)`: 0 to 60 21.9 s (worse than 21.81), W900 60 to 0 108.1 ft, Volvo 4.69 m unchanged, tractor wheels still
  never dive. Invented rule, nothing in the spec supports it.

Open questions for the spec (nothing was fitted):
1. What makes stock's tractor wheel break away at `k z` 1.2 to 1.4 while ours rolls on to 1.5 at the same load and torque? Log, on a steady
   tractor wheel: |s| before and after the step, z, sigma and the wheel torque at the step where its gate closes.
2. What is the bristle state right after a trailer gate reopens, and how long is the gate closed? Ours restarts at 0.6 times load and stays closed 7 frames.
3. Which speed does a trailer wheel's ratio use: the trailer's own contact velocity (ours) or the truck's?

Update after `tire-slip` fourth pass (same branch): the ABS speed is already per vehicle (`abs_gates` takes the trailer's own pose and
`radius_data`). Implemented: a wheel that is fully locked (ratio under 0.02) has its longitudinal bristle zeroed in the step its gate closes.
Result, cold: W900 60 to 0 108.9 ft (107.7 before, stock 107.9), 0 to 60 21.81 s (unchanged), Volvo 20 mph 4.74 m, 0.917 s (4.69, 0.900), Volvo 60 mph
121.5 ft; trailer dive period still 0.6 to 0.8 s, because the climb from zero follows `kz' = (k/d)(f - kz)` (0.5 s to 1.9 at f 2.4) and
stock's trailer wheels carry 18 to 20 kN where ours carry 23 kN (stock trailer total 107 to 121 kN, ours 138 kN: a mass and pin-load
question, not tire). Why our tractor wheel holds `kz` 1.5 at 0.03 m/s: the entry slip of each sub-step is the exit slip of the last one
plus the chassis' own change in that sub-step (about 0.07 m/s at 12 m/s2, against the wheel's), so entry slip is 0.6 of the exit slip every step and the
cap `g * s_new / s_old` stays at 1.5 at any slip size, a steady state the backward Euler solve allows. Stock rows under 0.1 m/s hold 0.86 to 0.95. A hard cap
(`|z| <= max(|s_new|, |s_old|) / sigma`, three passes) makes the W900 rears cycle at 0.18 s but leaves the Volvo tractor wheels rolling, and 0 to 60 goes to 21.9 s:
not kept. The solve against the chassis velocity of the previous step (spec 8.3, the 0.018 s offset) is the untried candidate. Load transfer: ours
puts the steer axle from 26 to 39 kN per wheel (+50 %) and takes 35 to 24 kN off a drive wheel; stock gains 29 % on the steer axle and loses 9 to 12 kN on drive 2.

Fifth pass (`tire-slip` fifth update): the trailer's weight is the chassis `trailer_mass` (5,600 kg for the bottom dump), not the definition's
`chassis_mass` plus `body_mass` (8,451 kg). `data.rs` read the second; it now reads the chassis field first and falls back to the definition only
when the chassis has none, for every trailer. Velocity order checks out already (contact velocity from the body's current velocity at each
sub-step start). Truck y_cg 0.45 m and trailer y_cg 0.98 m (cargo offset 0.6 k, H 1.0, stability 0.5) already match the spec.
Rolling at 8.9 m/s ours loads tractor axles 50 / 66 / 66 kN (stock rolling 50.4 / 68.8 / 72.6) and trailer axles 42 each (stock 42.4 / 40.9 / 37.8), 308 kN in all
(stock 311.6). Cold bench after the change: Volvo 20 mph 4.65 m, 0.900 s (before 4.74, 0.917; stock 4.92, 1.050); 60 mph 119.4 ft (was 121.5); W900 0 to 60 21.81 s,
60 to 0 108.9 ft (both unchanged); Volvo deceleration 0.3 to 0.6 s 11.7 (was 12.4); trailer dive period at 60 mph 0.50 to 0.65 s (was 0.6 to 0.8; stock 0.25 to 0.32);
the Volvo tractor wheels still do not dive. By 1 m/s the steer axle carries 76 kN (+52 %, stock +29 %) and drive axle 2 carries 44 (-22 kN, stock -9 to -12), in a harder stop than stock's.

Per-sub-step log of a Volvo drive wheel (20 mph stop, `OTS_TIREDBG` print, not kept) against the fourth pass. Ours: `kz` climbs 0.6 to 1.5 over 0.4 s with
entry slip s0 +0.02 falling to about 0 and exit slip s1 -0.03 to -0.01, so |s1| / |s0| rises from 1.1 (kz 0.6 to 1.0, cap `g |s1|/|s0|` about 1.0) to 3 (kz 1.4, cap 2.7)
and the cap never binds; f = Tb / (r N) goes 1.4 to 2.0 and the gate stays open to the end of the stop. Stock holds kz 0.86 to 0.95 below 0.1 m/s and breaks away
at 0.25 to 0.9 m/s with kz 1.1 to 1.34, f 1.5 to 2.4, z fixed at its cap while slip grows 1.4 to 1.9 times a sub-step. First quantity that diverges: the entry slip s0 of ours
shrinks toward 0 (the chassis slows 0.055 m/s a sub-step against a steady exit slip of -0.03) while stock's ratio stays near the cap's 1.0 to 1.4; whether stock's s0 does
the same needs rows we do not have. Question to RE: for one stock tractor drive wheel on road in the 20 mph stop, the 40 sub-steps from kz first over 0.9 to the gate close:
entry slip s0 and exit slip s1 (same fresh velocity, old and new wheel speed), the contact-velocity slot at entry and exit, z before and after, q, N, Tb, wheel speed before and after.
Is s1/s0 near 1 to 1.4 while kz climbs from 0.9 to 1.3, or does s0 go to 0 as in ours?
Suspension fields (spec fifth update A6) against ours, all read right: residual travel 0.1 / 0.088 / 0.088, damping scaling front 1.0, rear 0.5, trailer 0.5, free length
travel / (1 - work) with work 0.5 (0.2, 0.176), the trailer's 0.12 m travel. Spring F0 differs, not the fields: ours 26.5 / 30.8 / 30.8 kN a wheel (kerb plus a pin load of 8,697 kg = 85 kN) against
the spec's 29.0 / 33.2 / 33.2 (measured, with 92 kN on the kingpin and the fuel); the pin comes from the trailer lever rule (trailer axle group mean against the kingpin, z_cg 0),
the 7 kN gap being the 43 % against our 40 % share. Cabin springs are not simulated (`Tuning::cabin_suspension_stiffness` is inert), and the spec ties part of the steer gain to the cabin joint.

Sixth pass (`tire-slip` sixth update), three changes landed:
1. Fifth wheel velocity solve once per physics step, after the three sub-steps (`Tuning::joint_per_step`, default on; `brakes-shifts-coupling` 3.3 says one solve per 60 Hz step
   after the three sub-steps). Ours solved it every sub-step, so the tractor body slowed a smooth 0.055 m/s a sub-step and the entry slip s0 of a drive wheel collapsed to 0.
   Now the tractor alone slows 0.1 to 0.2 m/s a sub-step and the joint takes it back at the step's end: the contact-velocity slot is the spec's period-3 sawtooth, and the
   tractor wheels break away.
2. A trailer chassis that sets no `cog_cargo_mass_max` gets 20,000 kg (fifth pass A4). Ours read 0, so cargo never raised the centre of mass (y_cg 0.50 m, spec 0.98 m).
3. A cabin with `suspension: false` (the Volvo VNL) adds no cabin mass to the chassis (sixth pass 3); the W900 keeps its 650 kg.
Cold bench, before (60e17c2) and after: Volvo 16,100 kg 20 mph 4.65 m, 0.900 s to 4.84 m, 1.017 s (stock 4.92 m, 1.050 s); Volvo deceleration 0.3 to 0.6 s 11.7 to 11.1 and 0.6 to 0.9 s 12.3 to 9.9
(stock 10 to 11, tail 7 to 8); Volvo tractor wheels now dive (one dive in the 20 mph stop); trailer wheel period 0.30 s on one pair at 20 mph, 0.38 to 0.48 s at 60 mph
(stock 0.25 to 0.32); Volvo 60 mph 126.2 ft (119.4); W900 20 mph 4.31 m, 0.817 s, 60 to 0 108.9 ft, 0 to 60 21.81 s: unchanged.
Open: our kingpin share is 0.401 = (z_ax - z_cg) / (z_ax - z_kp) with z_ax 4.165 m, z_kp -6.227 m and z_cg 0; the spec's 0.431 needs z_cg = -0.31 m. Which locator or rule
puts the trailer's centre of mass 0.31 m ahead of the frame origin, or does the share include something else (a kingpin height term)?
4. Tractor normal load in the stop: ours moves 26 to 39 kN onto the steer wheels and 35 to 24 kN off a drive wheel; the spec gives the tractor total only.
## Run it again

```text
wts-baseline drive-mod --out <run>/mod-w900
wts-baseline drive --runner <rw-run.exe> --repo <roadwright> --mod <run>/mod-w900 --run-dir <run> \
    --out bench/drive/stock --label <label> --start 22143.0,3.80,484.0,0.9995,-0.0314 \
    --scripts <a,b> [--set g_brake_intensity=2.0]
cargo run --release -p wts-drive --example drive_scripts -- --out bench/drive/ours --label <label> \
    --scripts <a,b> [--set g_brake_intensity=2.0] [--carry-heat]
wts-baseline drive-compare --all
wts-baseline drive-report --repeat default=default-r2 \
    --cold brake_full=default-cold-a --cold brake_half=default-cold-b \
    --ref brake-intensity-0.5:brake_half=default-cold-a --ref brake-intensity-2.0:brake_half=default-cold-a \
    --ref brake-intensity-3.0:brake_half=default-cold-a --ref abs-0:brake_half=default-cold-a \
    --ref truck-stability-0:brake_half=default-cold-a --ref truck-stability-1:brake_half=default-cold-a \
    --ref hardcore-simulation-1:brake_full=default --ref retarder-auto-1:brake_full=default-cold-b
```

## Frame time of the scripted Barstow day drive, by merge (2026-12-06)

Question: `just drive-check` read 506 fps at merge `3a94a05` and 204 fps on main at `5bf9175`. Which merge cost the time?

Answer: none that these runs can show. The old build and main draw the same scene and time within the run-to-run spread of each other whenever both see the same GPU load. The 506 and 204 readings were taken under different loads. Neither build reached 506 fps here; the best reading of any build was 371 fps.

### Why no quiet number exists

Every run used `spira-tool heavy --gpu --exclusive-gpu`. That keeps other queue jobs out, but apps started outside the queue keep running. `nvidia-smi pmon`, sampled every 4 s during the runs, showed another project's game window ("Alder Creek") holding 45 to 69% of the GPU through every back-to-back job, with smaller shares from `chase_bevy.exe`, `Antigravity.exe`, `procgen-viewer` and a real `amtrucks.exe`. A reading is only comparable with the readings taken minutes from it.

Each `ots` run also holds 9.6 GiB of video memory at Barstow (9,644 MiB at `3a94a05`, 9,653 MiB on main). The card has 24 GiB and the queue starts a GPU job when 4 GiB is free, so three `ots` runs side by side overcommit it. A shared run of main read 9 fps with a GPU mean of 97 ms that way, and a standing-still run read 8 fps.

### All eight builds, one after another

Same command as `just drive-check`, own sector cache, each build run once per round. Frame times in ms.

Round "warm" (outside load steady through the round):

| Build | Merge | Mean (fps) | Median | 99th pct | GPU mean |
|---|---|---|---|---|---|
| `3a94a05` | trailer | 4.27 (234) | 4.28 | 6.93 | 2.119 |
| `71a68b6` | traffic (off) | 4.23 (236) | 4.19 | 7.33 | 2.099 |
| `5a5b8fd` | vegetation, small plants | 4.42 (226) | 4.34 | 11.44 | 2.154 |
| `4e5687d` | night lights | 4.12 (243) | 4.15 | 6.62 | 2.102 |
| `8650bb7` | cab instruments | 4.16 (240) | 4.22 | 6.73 | 2.166 |
| `79ed16d` | world map tool | 4.21 (238) | 4.23 | 6.74 | 2.181 |
| `4e7874c` | route advisor, second pass | 4.13 (242) | 4.17 | 6.77 | 2.129 |
| `5bf9175` | main (teaser stills) | 4.28 (234) | 4.28 | 6.77 | 2.190 |

Round 1 (outside load dropped after the first run and rose again for the last two; the rows are not comparable across that change):

| Build | Mean (fps) | Median | 99th pct | GPU mean |
|---|---|---|---|---|
| `3a94a05` | 4.23 (236) | 4.21 | 7.48 | 2.098 |
| `71a68b6` | 2.87 (349) | 2.81 | 4.86 | 1.613 |
| `5a5b8fd` | 2.71 (369) | 2.67 | 4.02 | 1.564 |
| `4e5687d` | 2.70 (371) | 2.66 | 3.99 | 1.564 |
| `8650bb7` | 2.73 (367) | 2.69 | 4.04 | 1.573 |
| `79ed16d` | 2.86 (350) | 2.70 | 5.77 | 1.616 |
| `4e7874c` | 3.29 (304) | 3.16 | 8.27 | 1.786 |
| `5bf9175` | 3.35 (299) | 3.24 | 6.71 | 1.803 |

In the warm round the eight means span 4.12 to 4.42 ms with no order by merge. In round 1 the vegetation, night-light and cab-instrument builds read 2.70 to 2.73 ms, so those three merges cost nothing that shows.

### Old build, main and main with `--traffic`, back to back

`ab` rows are three queue jobs in a row; `trio` rows are one queue job that runs all three, so nothing else from the queue can start between them. Mean / median / 99th percentile in ms.

| Round | `3a94a05` | main `5bf9175` | main, `--traffic` | Main over old (mean) |
|---|---|---|---|---|
| ab1 | 3.26 / 3.21 / 4.91 | 4.03 / 3.55 / 7.28 | 4.93 / 4.90 / 7.99 | 1.24 (load rose during the round) |
| ab2 | 4.26 / 4.28 / 6.81 | 4.51 / 4.52 / 7.24 | 4.30 / 4.36 / 6.79 | 1.06 |
| ab3 | 4.31 / 4.33 / 7.13 | 4.43 / 4.44 / 7.25 | 4.98 / 4.74 / 12.13 | 1.03 |
| trio1 (Alder Creek at 45 to 49%) | 4.18 / 3.75 / 12.64 | 4.43 / 4.16 / 10.59 | 4.09 / 4.03 / 6.49 | 1.06 |
| trio2 (Alder Creek at 63 to 69%) | 9.84 / 9.45 / 20.72 | 8.05 / 8.50 / 18.02 | 10.51 / 9.79 / 20.68 | 0.82 |

Main over old ranges from 0.82 to 1.06 in the rounds with steady load (1.00 in the warm round above). The GPU mean of main is 1 to 7% above the old build in four of those five pairs and 12% below it in the fifth. A cost of a few percent is possible and is below what this PC could resolve tonight. The 5% target is neither met nor missed on this evidence.

### What the two builds draw

Standing still at the spawn pose (`play --spot barstow --seconds 12`, `WTS_STATS=1`), so both builds see the same view:

| Build | Camera draws | Camera triangles | Shadow triangles |
|---|---|---|---|
| `3a94a05` | 9,395 | 2,189,649 | 1,350,363 |
| main `5bf9175` | 9,472 | 2,190,620 | 1,350,730 |

Main adds 77 draws and 971 camera triangles (0.04%). Main-thread stages outside rendering stay under 0.03 ms mean in both builds (events 0.008, truck 0.013, stream 0.004 on main). By day `lamp_n` is 0, so the map-light loop in `draw.frag` runs no iterations; `day.map_lights` costs under the 0.013 ms the truck stage reads in total.

Counters from the scripted drive itself are not comparable between runs: the truck drives 150 to 252 m depending on frame rate, so each run sees a different view. `--fixed-step` on the threads branch fixes that once it is merged.

### `--traffic`

With steady load, traffic on reads within the spread of traffic off (ab2 4.30 against 4.51 ms, trio1 4.09 against 4.43 ms). The simulation takes 37.8 us per step on a job, 1,346 steps in a minute.

One long frame: in 1 of 9 traffic runs (ab3) the worst frame was 536 ms, of which 531 ms sat in the main-thread `stream` stage. It did not come back in 3 more traffic runs. The 93 fps and 242 ms reported from a shared-GPU run match the overcommitted-memory case above; that run's stage lines were not kept, so its long frame has no named stage.

`ots play` now prints one line that splits the stream stage's worst time into streamer update, sectors in and out, finished chunks and plant ring, so the next long frame names its part:

```
stream, worst on the main thread since launch (start-up included): streamer update 0.107 ms, sectors in and out 0.134 ms, finished chunks 5.341 ms, plant ring 0.170 ms
```

"Finished chunks" (handing a prepared sector to the renderer) is the largest part in every run so far: 4 to 12 ms, during start-up.

### Not done

- No quiet-GPU reading. It needs the apps outside the queue closed (Alder Creek first), then one `trio` job.
- Before/after pictures were not compared. The only change is the printed line; nothing in the renderer changed.
- The 531 ms stream frame has no cause yet.

### Run it again

Build `ots` at each commit into `bins/`, then per round one exclusive job that runs old, main and main with `--traffic` in a row, with `nvidia-smi pmon -c 1` sampled every 4 s beside it. Give the queue Git Bash by its full path (`C:/Program Files/Git/usr/bin/bash.exe script.sh`); a bare `bash` resolves to WSL inside the queue and the script's `A:/` paths fail.
