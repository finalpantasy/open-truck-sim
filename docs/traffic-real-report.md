# Traffic model scenario report

- Date (UTC): 2026-12-10
- Commit: cf01c391
- Seeds: 1 to 3 (3 seeds)
- Wall time: 17.6 s
- A metric passes only if every seed passes. Mean, Min and Max are over seeds; Result names the worst failing seed.

## freeway

Complaint: 8 speed, calibration (highD headways, NHTSA speeds)

| Metric | Mean | Min | Max | Unit | Target | Source | Result |
|---|---|---|---|---|---|---|---|
| mean time headway car-car | 1.64 | 1.63 | 1.66 | s | 2.10 to 2.70 | highD (Krajewski 2018), plan §4 | FAIL (worst seed 1: 1.63) |
| 10th percentile time headway car-car | 0.98 | 0.97 | 0.99 | s | none (reported) | highD (Krajewski 2018), plan §4 | INFO |
| mean time headway truck-behind-car | 2.34 | 2.32 | 2.35 | s | 2.35 to 3.40 | highD, plan §4 | FAIL (worst seed 3: 2.32) |
| 10th percentile time headway truck-behind-car | 1.67 | 1.64 | 1.69 | s | none (reported) | highD, plan §4 | INFO |
| mean time headway truck-truck | 2.13 | 2.07 | 2.16 | s | 2.30 to 3.20 | highD, plan §4 | FAIL (worst seed 3: 2.07) |
| 10th percentile time headway truck-truck | 1.58 | 1.52 | 1.66 | s | none (reported) | highD, plan §4 | INFO |
| mean time headway car-behind-truck | 1.65 | 1.63 | 1.67 | s | none (reported) | reported only | INFO |
| 10th percentile time headway car-behind-truck | 0.97 | 0.93 | 1.00 | s | none (reported) | reported only | INFO |
| share of time headways under 1 s | 0.09 | 0.08 | 0.10 |  | none (reported) | plan §4 (tailgating rate) | INFO |
| car free speed 85th percentile | 71.74 | 70.71 | 72.54 | mph | none (reported) | NHTSA Speeds Survey III: 78 mph on 65-75 mph freeways | INFO |
| car free speed 85th percentile / limit | 1.10 | 1.09 | 1.12 |  | 1.04 to 1.20 | NHTSA Speeds Survey III (78 / 75 to 78 / 65) | PASS |
| share of free-flowing cars over the limit | 0.66 | 0.63 | 0.69 |  | 0.60 to 0.80 | NHTSA Speeds Survey III (about 70 %) | PASS |
| diagnostic: free-car share with desired speed over limit | 0.64 | 0.60 | 0.67 |  | none (reported) | driver table v0_factor | INFO |
| diagnostic: free-car mean speed / desired speed | 1.00 | 1.00 | 1.00 |  | none (reported) | IDM+ approach to v0 | INFO |
| truck free speed mean | 63.90 | 63.72 | 64.13 | mph | none (reported) | reported only | INFO |
| share of lane changes signalled | 0.92 | 0.92 | 0.93 |  | 0.85 to 0.97 | Gothenburg study via plan §3.3 (60 % before + 33 % during) | PASS |
| lane changes per vehicle-hour | 30.87 | 28.92 | 32.35 | 1/h | none (reported) | reported only | INFO |
| mean flow per lane (initial) | 1636 | 1636 | 1636 | veh/h | 1500 to 1800 | plan §1 demand band | PASS |
| crashes | 0.00 | 0.00 | 0.00 |  | at most 0.00 | plan §4 complaint rule | PASS |
| TTC under 1.5 s per vehicle-hour | 0.04 | 0.03 | 0.06 | 1/h | none (reported) | TTC threshold, Hayward 1972 | INFO |
| max deceleration | 7.20 | 5.91 | 9.00 | m/s2 | none (reported) | vehicle limit 9 m/s2 (cars), 7 (trucks) | INFO |
| share of decelerations over 3 m/s2 | 0.0062 | 0.0055 | 0.0067 |  | none (reported) | plan §4 | INFO |

## onramp

Complaint: 1 merges and on-ramps

| Metric | Mean | Min | Max | Unit | Target | Source | Result |
|---|---|---|---|---|---|---|---|
| merge success rate at ramp 400 veh/h | 1.00 | 1.00 | 1.00 |  | at least 0.99 | task brief target 99 % (plan §4: at least 95 % within the ramp length) | PASS |
| merge success rate at ramp 600 veh/h | 0.98 | 0.98 | 0.99 |  | at least 0.99 | task brief target 99 % (plan §4: at least 95 % within the ramp length) | FAIL (worst seed 2: 0.98) |
| merge success rate at ramp 800 veh/h | 0.98 | 0.95 | 1.00 |  | at least 0.99 | task brief target 99 % (plan §4: at least 95 % within the ramp length) | FAIL (worst seed 3: 0.95) |
| merge success rate (ramp vehicles that merged) | 0.99 | 0.97 | 0.99 |  | at least 0.99 | task brief target 99 % (plan §4: at least 95 % within the ramp length) | FAIL (worst seed 3: 0.97) |
| truck merge success rate | 0.97 | 0.96 | 0.98 |  | at least 0.95 | plan §4: the truck finds a gap within the ramp length in at least 95 % of runs | PASS |
| merges that stopped at the ramp end (share of ramp vehicles) | 0.12 | 0.10 | 0.12 |  | at most 0.05 | plan §4 (95 % find a gap within the ramp length) | FAIL (worst seed 2: 0.12) |
| merges counted | 366.33 | 346.00 | 381.00 |  | none (reported) | reported only | INFO |
| accepted lag gap, car merger (mean) | 2.76 | 2.69 | 2.90 | s | none (reported) | reported only; HCM ramp merge critical gaps are 1-3 s | INFO |
| accepted lead gap, car merger (mean) | 2.88 | 2.75 | 2.95 | s | none (reported) | reported only | INFO |
| accepted lag gap, car merger (10th percentile) | 1.24 | 1.22 | 1.27 | s | none (reported) | reported only | INFO |
| accepted lag gap, truck merger (mean) | 4.92 | 3.77 | 5.66 | s | none (reported) | reported only; HCM ramp merge critical gaps are 1-3 s | INFO |
| accepted lead gap, truck merger (mean) | 4.44 | 3.62 | 5.01 | s | none (reported) | reported only | INFO |
| accepted lag gap, truck merger (10th percentile) | 1.59 | 1.42 | 1.89 | s | none (reported) | reported only | INFO |
| mainline follower peak decel within 3 s of a merge (mean) | 1.06 | 1.02 | 1.10 | m/s2 | none (reported) | reported only | INFO |
| mainline follower peak decel within 3 s of a merge (95th percentile) | 3.24 | 3.08 | 3.36 | m/s2 | at most 3.00 | plan §4 complaint rule: no AI decelerates harder than 3 m/s2 within 3 s of moving in front | FAIL (worst seed 1: 3.36) |
| crashes | 0.00 | 0.00 | 0.00 |  | at most 0.00 | plan §4 complaint rule | PASS |
| TTC under 1.5 s per vehicle-hour | 5.37 | 4.11 | 7.86 | 1/h | none (reported) | TTC threshold, Hayward 1972 | INFO |
| max deceleration | 8.46 | 7.38 | 9.00 | m/s2 | none (reported) | vehicle limit 9 m/s2 (cars), 7 (trucks) | INFO |
| share of decelerations over 3 m/s2 | 0.03 | 0.03 | 0.03 |  | none (reported) | plan §4 | INFO |
| lane drop throughput (3 lanes into 2, 4500 veh/h demand) | 2831 | 2780 | 2872 | veh/h | none (reported) | reported only; HCM freeway capacity about 2200 pc/h/lane | INFO |
| lane drop merges | 1553 | 1461 | 1652 |  | none (reported) | reported only | INFO |
| lane drop merge stops | 32.67 | 27.00 | 36.00 |  | none (reported) | reported only | INFO |
| lane drop crashes | 0.33 | 0.00 | 1.00 |  | at most 0.00 | plan §4 complaint rule | FAIL (worst seed 3: 1.00) |

## brakecheck

Complaint: 2 brake checks and sudden stops, 6 cutting in

| Metric | Mean | Min | Max | Unit | Target | Source | Result |
|---|---|---|---|---|---|---|---|
| brake check (a) crashes | 0.00 | 0.00 | 0.00 |  | at most 0.00 | plan §4 complaint rule | PASS |
| brake check (a) minimum gap | 0.99 | 0.99 | 0.99 | m | at least 0.00 | no body contact | PASS |
| brake check (a) hardest follower deceleration | 8.00 | 8.00 | 8.00 | m/s2 | none (reported) | vehicle limit 9 m/s2 (cars), 7 (trucks) | INFO |
| brake check (a) reaction delays drawn | 8.00 | 7.00 | 9.00 |  | none (reported) | reported only | INFO |
| brake check (a) reaction delay mean | 0.87 | 0.81 | 0.93 | s | none (reported) | Green 2000: 0.7 s expected, 1.25 s unexpected | INFO |
| brake check (a) reaction delay 10th percentile | 0.54 | 0.51 | 0.58 | s | none (reported) | Green 2000 | INFO |
| brake check (a) reaction delay 90th percentile | 1.18 | 0.98 | 1.34 | s | none (reported) | Green 2000 | INFO |
| cut-in (b) crashes | 0.00 | 0.00 | 0.00 |  | at most 0.00 | plan §4 complaint rule | PASS |
| cut-in (b) minimum gap | 5.59 | 4.56 | 6.59 | m | at least 0.00 | no body contact | PASS |
| cut-in (b) follower peak decel (mean) | 1.43 | 1.25 | 1.57 | m/s2 | none (reported) | reported only | INFO |
| cut-in (b) follower peak decel (95th percentile) | 3.19 | 3.09 | 3.25 | m/s2 | at most 4.00 | task brief: under about 4 m/s2 where physically possible (IDM+ CAH, Kesting 2010) | PASS |
| cut-in (b) follower peak decel (worst) | 3.76 | 3.42 | 4.23 | m/s2 | none (reported) | reported only | INFO |
| player brake (c) AI crashes | 0.00 | 0.00 | 0.00 |  | at most 0.00 | plan §4 complaint rule | PASS |
| player brake (c) minimum gap | 1.06 | 1.06 | 1.06 | m | at least 0.00 | no body contact | PASS |
| player brake (c) hardest AI deceleration | 6.41 | 6.05 | 6.78 | m/s2 | none (reported) | vehicle limit 9 m/s2 (cars), 7 (trucks) | INFO |

## allway

Complaint: 3 right of way (all-way stop, priority junction)

| Metric | Mean | Min | Max | Unit | Target | Source | Result |
|---|---|---|---|---|---|---|---|
| allway: first-come-first-served violations | 0.00 | 0.00 | 0.00 |  | at most 0.00 | plan §3.5 (all-way stops are first come first served) | PASS |
| allway: entries at the all-way stop | 589.67 | 577.00 | 609.00 | veh | none (reported) | count | INFO |
| allway: crashes | 0.00 | 0.00 | 0.00 |  | at most 0.00 | plan §4 complaint rule | PASS |
| allway: delay per vehicle | 16.81 | 16.60 | 17.16 | s | none (reported) | time over free flow, 150 veh/h per approach | INFO |
| twsc: mean accepted gap, minor right | 8.70 | 8.07 | 9.65 | s | at least 6.20 | HCM 6th ed. Exhibit 20-8 base critical headway; accepted gaps average at or above it | PASS |
| twsc: accepted gaps sampled, minor right | 18.33 | 16.00 | 23.00 |  | none (reported) | count | INFO |
| twsc: mean accepted gap, minor through | 8.05 | 7.82 | 8.25 | s | at least 6.50 | HCM 6th ed. Exhibit 20-8 base critical headway; accepted gaps average at or above it | PASS |
| twsc: accepted gaps sampled, minor through | 168.33 | 160.00 | 176.00 |  | none (reported) | count | INFO |
| twsc: mean accepted gap, minor left | 8.02 | 7.95 | 8.06 | s | at least 7.10 | HCM 6th ed. Exhibit 20-8 base critical headway; accepted gaps average at or above it | PASS |
| twsc: accepted gaps sampled, minor left | 24.67 | 18.00 | 30.00 |  | none (reported) | count | INFO |
| twsc: mean accepted gap, major left | 8.76 | 8.38 | 9.06 | s | at least 4.10 | HCM 6th ed. Exhibit 20-8 base critical headway; accepted gaps average at or above it | PASS |
| twsc: accepted gaps sampled, major left | 74.00 | 63.00 | 82.00 |  | none (reported) | count | INFO |
| twsc: crashes | 0.33 | 0.00 | 1.00 |  | at most 0.00 | plan §4 complaint rule | FAIL (worst seed 1: 1.00) |
| twsc: delay per vehicle | 62.92 | 48.20 | 85.87 | s | none (reported) | time over free flow, 500 veh/h major, 150 minor | INFO |
| signal: red-run rate (Realistic) | 0.0043 | 0.0030 | 0.0063 |  | at most 0.0020 | plan §3.6: about 0.1 % of entering vehicles (US 0.05-0.6 %); limit doubled for sampling noise | FAIL (worst seed 3: 0.0063) |
| signal: red-run rate (Stock) | 0.0003 | 0.00 | 0.0008 |  | none (reported) | Stock preset | INFO |
| signal: share of entries on yellow (Realistic, logistic) | 0.07 | 0.06 | 0.07 |  | none (reported) | plan §3.6 stop-or-go on yellow | INFO |
| signal: share of entries on yellow (Stock, treat as red) | 0.03 | 0.03 | 0.04 |  | none (reported) | stock preset treats yellow as red | INFO |
| signal: entries (Realistic) | 1317 | 1272 | 1341 | veh | none (reported) | count | INFO |
| signal: crashes | 1.00 | 0.00 | 3.00 |  | at most 0.00 | plan §4 complaint rule | FAIL (worst seed 3: 3.00) |
| signal: delay per vehicle (Realistic) | 31.02 | 26.70 | 34.77 | s | none (reported) | 350 veh/h per approach, 70 s cycle | INFO |
| signal: delay per vehicle (Stock) | 35.17 | 27.86 | 45.39 | s | none (reported) | 350 veh/h per approach, 70 s cycle | INFO |

## roundabout

Complaint: 10 roundabouts

| Metric | Mean | Min | Max | Unit | Target | Source | Result |
|---|---|---|---|---|---|---|---|
| roundabout: mean accepted gap | 7.31 | 7.29 | 7.32 | s | at least 5.19 | HCM 6th ed. Ch. 22 critical headway 5.19 s; accepted gaps average at or above it | PASS |
| roundabout: accepted gaps sampled | 1338 | 1312 | 1359 |  | none (reported) | count | INFO |
| roundabout: mean follow-up headway (queued entries, 1200 veh/h per arm) | 5.35 | 5.31 | 5.42 | s | 2.55 to 3.99 | HCM 6th ed. Ch. 22 follow-up 3.19 s; tolerance -20 %/+25 % chosen | FAIL (worst seed 3: 5.42) |
| roundabout: entry capacity per arm (saturated) | 363.45 | 361.64 | 365.45 | veh/h | none (reported) | entries per arm per hour at 1200 veh/h demand | INFO |
| roundabout: circulating flow at entries (saturated) | 370.91 | 365.18 | 380.18 | veh/h | none (reported) | ring piece to ring piece passages per entry | INFO |
| roundabout: entry capacity over HCM model at that circulating flow | 0.38 | 0.38 | 0.39 |  | 0.70 to 1.30 | HCM 6th ed. Eq. 22-1; +-30 % chosen (the model's own calibration scatter) | FAIL (worst seed 1: 0.38) |
| roundabout: crashes | 0.00 | 0.00 | 0.00 |  | at most 0.00 | plan §4 complaint rule | PASS |
| roundabout: delay per vehicle (350 veh/h per arm) | 38.29 | 34.60 | 45.56 | s | none (reported) | time over free flow | INFO |

## gridlock

Complaint: 5 gridlock and stuck AI

| Metric | Mean | Min | Max | Unit | Target | Source | Result |
|---|---|---|---|---|---|---|---|
| gridlock forced loop, all-way stop: wait-for cycles formed | 25.33 | 25.00 | 26.00 |  | none (reported) | count of 0 to positive transitions of the breaker's cycle timer | INFO |
| gridlock forced loop, all-way stop: deadlocks broken (DeadlockBreak) | 24.67 | 24.00 | 25.00 |  | at least 1.00 | plan §3.5: a deadlock breaker gives way after a timeout | PASS |
| gridlock forced loop, all-way stop: longest time from cycle to break | 20.00 | 20.00 | 20.00 | s | at most 25.00 | plan §3.5: deadlock_timeout (20 s) plus a 5 s margin | PASS |
| gridlock forced loop, all-way stop: vehicles stuck over 60 s at a line after recovery | 1.00 | 1.00 | 1.00 |  | at most 0.00 | plan §3.8 and §4 soak: no stuck cars | FAIL (worst seed 3: 1.00) |
| gridlock forced loop, all-way stop: throughput after recovery | 5.03 | 4.86 | 5.17 | entries/min | at least 1.00 | plan §3.8: traffic resumes after a break (any flow of 1/min or more) | PASS |
| gridlock forced loop, all-way stop: crashes | 0.00 | 0.00 | 0.00 |  | at most 0.00 | plan §4 complaint rule | PASS |
| gridlock forced loop, two-way stop: wait-for cycles formed | 30.00 | 30.00 | 30.00 |  | none (reported) | count of 0 to positive transitions of the breaker's cycle timer | INFO |
| gridlock forced loop, two-way stop: deadlocks broken (DeadlockBreak) | 30.00 | 30.00 | 30.00 |  | at least 1.00 | plan §3.5: a deadlock breaker gives way after a timeout | PASS |
| gridlock forced loop, two-way stop: longest time from cycle to break | 20.00 | 20.00 | 20.00 | s | at most 25.00 | plan §3.5: deadlock_timeout (20 s) plus a 5 s margin | PASS |
| gridlock forced loop, two-way stop: vehicles stuck over 60 s at a line after recovery | 2.00 | 2.00 | 2.00 |  | at most 0.00 | plan §3.8 and §4 soak: no stuck cars | FAIL (worst seed 3: 2.00) |
| gridlock forced loop, two-way stop: throughput after recovery | 6.00 | 6.00 | 6.00 | entries/min | at least 1.00 | plan §3.8: traffic resumes after a break (any flow of 1/min or more) | PASS |
| gridlock forced loop, two-way stop: crashes | 0.00 | 0.00 | 0.00 |  | at most 0.00 | plan §4 complaint rule | PASS |
| gridlock 1500 veh/h per arm, all-way stop: wait-for cycles formed | 0.00 | 0.00 | 0.00 |  | none (reported) | count of 0 to positive transitions of the breaker's cycle timer | INFO |
| gridlock 1500 veh/h per arm, all-way stop: deadlocks broken (DeadlockBreak) | 0.00 | 0.00 | 0.00 |  | none (reported) | plan §3.5: a deadlock breaker gives way after a timeout | INFO |
| gridlock 1500 veh/h per arm, all-way stop: longest time from cycle to break | 0.00 | 0.00 | 0.00 | s | at most 25.00 | plan §3.5: deadlock_timeout (20 s) plus a 5 s margin | PASS |
| gridlock 1500 veh/h per arm, all-way stop: vehicles stuck over 60 s at a line after recovery | 0.00 | 0.00 | 0.00 |  | at most 0.00 | plan §3.8 and §4 soak: no stuck cars | PASS |
| gridlock 1500 veh/h per arm, all-way stop: throughput after recovery | 0.00 | 0.00 | 0.00 | entries/min | none (reported) | plan §3.8: traffic resumes after a break (any flow of 1/min or more) | INFO |
| gridlock 1500 veh/h per arm, all-way stop: crashes | 0.00 | 0.00 | 0.00 |  | at most 0.00 | plan §4 complaint rule | PASS |
| gridlock roundabout 2000 veh/h per arm: deadlocks broken (DeadlockBreak) | 0.00 | 0.00 | 0.00 |  | none (reported) | count | INFO |
| gridlock roundabout 2000 veh/h per arm: vehicles stuck over 60 s at a line | 0.00 | 0.00 | 0.00 |  | at most 0.00 | plan §3.8 and §4 soak: no stuck cars | PASS |
| gridlock roundabout 2000 veh/h per arm: crashes | 0.00 | 0.00 | 0.00 |  | at most 0.00 | plan §4 complaint rule | PASS |
| gridlock roundabout 2000 veh/h per arm: entries per arm | 366.50 | 363.00 | 370.50 | veh/h | none (reported) | throughput under overload | INFO |

## overtake2

Complaint: 9 overtaking on two-lane roads

| Metric | Mean | Min | Max | Unit | Target | Source | Result |
|---|---|---|---|---|---|---|---|
| passes started | 159.67 | 152.00 | 174.00 | count | none (reported) | reported | INFO |
| passes completed | 143.00 | 137.00 | 151.00 | count | at least 1.00 | plan sec. 4: slow trucks get passed in dashed zones | PASS |
| passes aborted | 15.00 | 11.00 | 21.00 | count | none (reported) | reported | INFO |
| passes started in no-passing zones | 0.00 | 0.00 | 0.00 | count | at most 0.00 | MUTCD 2009 sec. 3B.02/3B.03 | PASS |
| head-on crashes | 0.00 | 0.00 | 0.00 | count | at most 0.00 | plan sec. 4 safety rule; NCHRP 605 | PASS |
| min oncoming gap at pass end | 124.78 | 117.95 | 128.46 | m | at least 9.14 | AASHTO Green Book 2018 Table 3-4, d3 low end 30 ft | PASS |
| min oncoming gap time at pass end | 2.90 | 2.74 | 3.10 | s | at least 1.00 | NCHRP 605 accepted clearance 1 to 3 s | PASS |
| mean platoon length behind trucks | 0.50 | 0.48 | 0.53 | veh | none (reported) | HCM 7th ed. ch. 15, 3 s follower rule | INFO |
| max platoon length behind a truck | 4.67 | 4.00 | 6.00 | veh | none (reported) | HCM 7th ed. ch. 15, 3 s follower rule | INFO |

## complaint

Complaint: crash fault: AI cut-in, rear-end, failed yield against the player

| Metric | Mean | Min | Max | Unit | Target | Source | Result |
|---|---|---|---|---|---|---|---|
| cut-in: AI at fault (sim contact plus the cut-in record) | 1.00 | 1.00 | 1.00 | bool | at least 1.00 | owner rule 2026-12-10 (crash fault), plan sec. 1 #4 | PASS |
| cut-in: deciding rule is UnsafeLaneChange (got UnsafeLaneChange) | 1.00 | 1.00 | 1.00 | bool | at least 1.00 | owner rule 2026-12-10 (crash fault), plan sec. 1 #4 | PASS |
| cut-in: fine charged to player | 0.00 | 0.00 | 0.00 | currency | at most 0.00 | owner rule 2026-12-10 (crash fault), plan sec. 1 #4 | PASS |
| cut-in: damage charged to player (Full insurance) | 0.00 | 0.00 | 0.00 | currency | at most 0.00 | owner rule 2026-12-10 (crash fault), plan sec. 1 #4 | PASS |
| AI rear-ends player: AI at fault (Realistic run) | 1.00 | 1.00 | 1.00 | bool | at least 1.00 | owner rule 2026-12-10 (crash fault), plan sec. 1 #4 | PASS |
| AI rear-ends player: deciding rule is RearEnd (got RearEnd) | 1.00 | 1.00 | 1.00 | bool | at least 1.00 | owner rule 2026-12-10 (crash fault), plan sec. 1 #4 | PASS |
| AI rear-ends player: fine charged to player | 0.00 | 0.00 | 0.00 | currency | at most 0.00 | owner rule 2026-12-10 (crash fault), plan sec. 1 #4 | PASS |
| AI rear-ends player: damage charged to player (Full insurance) | 0.00 | 0.00 | 0.00 | currency | at most 0.00 | owner rule 2026-12-10 (crash fault), plan sec. 1 #4 | PASS |
| AI fails to yield: AI at fault (built from sim state (no crossing detection in sim)) | 1.00 | 1.00 | 1.00 | bool | at least 1.00 | owner rule 2026-12-10 (crash fault), plan sec. 1 #4 | PASS |
| AI fails to yield: deciding rule is FailedToYield (got FailedToYield) | 1.00 | 1.00 | 1.00 | bool | at least 1.00 | owner rule 2026-12-10 (crash fault), plan sec. 1 #4 | PASS |
| AI fails to yield: fine charged to player | 0.00 | 0.00 | 0.00 | currency | at most 0.00 | owner rule 2026-12-10 (crash fault), plan sec. 1 #4 | PASS |
| AI fails to yield: damage charged to player (Full insurance) | 0.00 | 0.00 | 0.00 | currency | at most 0.00 | owner rule 2026-12-10 (crash fault), plan sec. 1 #4 | PASS |
| player rear-ends braking AI: player at fault (sim contact) | 1.00 | 1.00 | 1.00 | bool | at least 1.00 | owner rule 2026-12-10 (crash fault), plan sec. 1 #4 | PASS |
| player rear-ends braking AI: rule is RearEnd (got RearEnd) | 1.00 | 1.00 | 1.00 | bool | at least 1.00 | owner rule 2026-12-10 (crash fault), plan sec. 1 #4 | PASS |
| player at fault: fine equals stock | 1.00 | 1.00 | 1.00 | bool | at least 1.00 | owner rule 2026-12-10 (crash fault), plan sec. 1 #4 | PASS |
| player at fault: damage equals stock | 1.00 | 1.00 | 1.00 | bool | at least 1.00 | owner rule 2026-12-10 (crash fault), plan sec. 1 #4 | PASS |
| AI avoids contact, Realistic avoidance on (80 braking-truck trials) | 0.64 | 0.61 | 0.69 | share | none (reported) | plan sec. 1 #4: realistic AI avoids by TTC brake or abort; Stock does not | INFO |
| AI avoids contact, Stock preset avoidance off (80 trials) | 0.60 | 0.55 | 0.64 | share | none (reported) | plan sec. 1 #4: realistic AI avoids by TTC brake or abort; Stock does not | INFO |
| avoidance gain (Realistic minus Stock) | 0.04 | 0.01 | 0.06 | share | at least 0.00 | plan sec. 1 #4: realistic AI avoids by TTC brake or abort; Stock does not | PASS |

## soak

Complaint: M3 one hour, no stuck or crashed cars

| Metric | Mean | Min | Max | Unit | Target | Source | Result |
|---|---|---|---|---|---|---|---|
| crashes | 1.00 | 0.00 | 2.00 |  | at most 0.00 | goal M3, plan §4 | FAIL (worst seed 2: 2.00) |
| stuck vehicles (over the stuck timeout, removed) | 2.00 | 0.00 | 4.00 |  | at most 0.00 | goal M3, plan §4 (timeout 60 s) | FAIL (worst seed 2: 4.00) |
| deadlocks unbroken (vehicles lost from the pool) | 2.00 | 0.00 | 4.00 |  | at most 0.00 | goal M3, plan §4 | FAIL (worst seed 2: 4.00) |
| deadlock breaks used | 0.00 | 0.00 | 0.00 |  | none (reported) | reported only | INFO |
| vehicles revived | 0.00 | 0.00 | 0.00 |  | none (reported) | reported only | INFO |
| stuck timeout | 60.00 | 60.00 | 60.00 | s | none (reported) | Config::stuck_timeout_s | INFO |
| vehicles | 342.67 | 339.00 | 348.00 |  | none (reported) | reported only | INFO |
| vehicle-hours simulated | 341.54 | 337.09 | 348.00 | h | none (reported) | reported only | INFO |
| sim seconds per wall second | 619.18 | 557.78 | 687.05 |  | none (reported) | wall clock of this build | INFO |

## Summary

| Scenario | Passes / total | Seconds |
|---|---|---|
| freeway | 5 / 8 | 11.5 |
| onramp | 3 / 9 | 3.4 |
| brakecheck | 7 / 7 | 0.2 |
| allway | 6 / 9 | 2.0 |
| roundabout | 2 / 4 | 1.7 |
| gridlock | 13 / 15 | 0.5 |
| overtake2 | 5 / 5 | 0.3 |
| complaint | 17 / 17 | 0.0 |
| soak | 0 / 3 | 17.6 |
| total | 58 / 77 | |

## Not yet measured

None.
