//! `wts-traffic`: looks at the traffic data and runs the simulation without a picture.
//!
//! ```text
//! wts-traffic signals  --at X,Z [--radius M]   every traffic light near a spot: program, head model, lenses, guarded lanes
//! wts-traffic vehicles                         the AI vehicles of the car and truck storage files
//! wts-traffic run      --at X,Y,Z [--seconds S] [--count N] [--seed N]
//!                                              the simulation around a standing player: counts and the time per step
//! wts-traffic lane     EDGE                    one lane of the graph: its points and neighbours
//! common: --game DIR (default: env WTS_GAME, else the Steam ATS folder)  --map NAME (default: usa)
//! ```

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use anyhow::{Context, Result, bail};
use wts_formats::defs::WorldDefs;
use wts_formats::vfs::Vfs;
use wts_jobs::Jobs;
use wts_traffic::signals::SignalSet;
use wts_traffic::sim::{Kind, MAX_VEHICLES, Part, Player, Pose, Sim};
use wts_traffic::{STEP, vehicles};

fn take(args: &mut Vec<String>, name: &str) -> Option<String> {
    let i = args.iter().position(|a| a == name)?;
    args.remove(i);
    (i < args.len()).then(|| args.remove(i))
}

fn flag(args: &mut Vec<String>, name: &str) -> bool {
    let Some(i) = args.iter().position(|a| a == name) else { return false };
    args.remove(i);
    true
}

fn floats(text: &str, n: usize) -> Result<Vec<f64>> {
    let v: Vec<f64> = text.split(',').map(|s| s.trim().parse::<f64>()).collect::<Result<_, _>>().with_context(|| text.to_string())?;
    if v.len() != n {
        bail!("{text}: {n} numbers wanted");
    }
    Ok(v)
}

fn main() -> Result<()> {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let game: PathBuf = take(&mut args, "--game").or_else(|| std::env::var("WTS_GAME").ok()).unwrap_or_else(|| "F:/Steam/steamapps/common/American Truck Simulator".into()).into();
    let map = take(&mut args, "--map").unwrap_or_else(|| "usa".into());
    let command = if args.is_empty() { String::new() } else { args.remove(0) };
    let vfs = Vfs::open(&game).with_context(|| game.display().to_string())?;
    let jobs = Jobs::new(0);
    match command.as_str() {
        "signals" => {
            let at = floats(&take(&mut args, "--at").context("--at X,Z")?, 2)?;
            let radius: f64 = take(&mut args, "--radius").map_or(Ok(400.0), |r| r.parse())?;
            let defs = WorldDefs::load(&vfs);
            let t0 = Instant::now();
            let set = SignalSet::build(&vfs, &defs, &jobs, &map, [at[0], at[1]], radius)?;
            println!("{} signals, {} lenses, {} lens groups left out (not a column of three), built in {:.2} s", set.signals.len(), set.lenses.len(), set.odd_groups, t0.elapsed().as_secs_f64());
            let graph = wts_nav::cache::load(&wts_nav::cache::path_for(&game)?).context("lane graph cache (run ots play or wts-nav build once)")?;
            let mut guarded: HashMap<(u64, i8), Vec<u32>> = HashMap::new();
            for (i, e) in graph.edges.iter().enumerate() {
                if e.kind == wts_nav::kind::PREFAB && e.semaphore >= 0 {
                    guarded.entry((graph.items[e.item as usize].uid, e.semaphore)).or_default().push(i as u32);
                }
            }
            for s in &set.signals {
                let p = s.program;
                let lanes = guarded.get(&(s.item, s.id as i8)).map_or(0, Vec::len);
                println!(
                    "item {:016x} slot {} id {:2} profile {:<12} at {:9.1} {:6.1} {:9.1}  green {:4.1} yellow {:3.1} red {:4.1} red-yellow {:3.1} delay {:4.1} (cycle {:4.1} s)  lenses {:2}  guarded lanes {lanes}  head {}",
                    s.item,
                    s.slot,
                    s.id,
                    s.profile,
                    s.position[0],
                    s.position[1],
                    s.position[2],
                    p.intervals[0],
                    p.intervals[1],
                    p.intervals[2],
                    p.intervals[3],
                    p.offset,
                    p.total(),
                    s.lens_count,
                    if s.model.is_empty() { "-" } else { s.model.rsplit('/').next().unwrap_or("") }
                );
            }
            // The plan of each junction, a letter per 2 s: which slots are open together.
            let mut items: Vec<u64> = set.signals.iter().map(|s| s.item).collect();
            items.dedup();
            for item in items {
                println!("item {item:016x}, one letter per 2 s (G green, y yellow, . red, r red-yellow):");
                print_lanes(&graph, item);
                for s in set.signals.iter().filter(|s| s.item == item) {
                    let line: String = (0..(s.program.total() / 2.0).ceil() as usize).map(|k| match s.program.lamp(k as f64 * 2.0 + 0.5) {
                        wts_traffic::signals::Lamp::Green => 'G',
                        wts_traffic::signals::Lamp::Yellow => 'y',
                        wts_traffic::signals::Lamp::Red => '.',
                        wts_traffic::signals::Lamp::RedYellow => 'r',
                    }).collect();
                    println!("  slot {} id {:2} {line}", s.slot, s.id);
                }
            }
        }
        "vehicles" => {
            for (file, truck) in [("def/vehicle/traffic_storage_car.sii", false), ("def/vehicle/traffic_storage_truck.kenworth_t680.sii", true), ("def/vehicle/traffic_storage_truck.peterbilt_579.sii", true)] {
                let defs = vehicles::load(&vfs, file, truck);
                println!("{file}: {} vehicles", defs.len());
                for d in defs {
                    println!("  {:<28} {:3.0} km/h  {} colours  chassis {}  front wheel {}  rear wheels {:?}", d.name, d.max_speed_kph, d.colors.len(), d.chassis, d.front_wheel.as_deref().unwrap_or("-"), d.rear_wheels);
                }
            }
            println!("stop rule: {:?} (seconds to stand, standing speed m/s)", vehicles::stop_rule_params(&vfs));
        }
        "run" => {
            let at = floats(&take(&mut args, "--at").context("--at X,Y,Z")?, 3)?;
            let seconds: f64 = take(&mut args, "--seconds").map_or(Ok(120.0), |r| r.parse())?;
            let count: usize = take(&mut args, "--count").map_or(Ok(24), |r| r.parse())?;
            let defs = WorldDefs::load(&vfs);
            let signals = Arc::new(SignalSet::build(&vfs, &defs, &jobs, &map, [at[0], at[2]], 1500.0)?);
            let graph = Arc::new(wts_nav::cache::load(&wts_nav::cache::path_for(&game)?).context("lane graph cache (run ots play or wts-nav build once)")?);
            let snap = flag(&mut args, "--snap");
            let real_kinds = flag(&mut args, "--real");
            let queued_report = flag(&mut args, "--queued");
            let held_report = flag(&mut args, "--held");
            let car_hw: f32 = take(&mut args, "--car-half-width").map_or(Ok(0.95), |r| r.parse())?;
            let kinds: Vec<Kind> = if real_kinds {
                let mut cars = vehicles::load(&vfs, "def/vehicle/traffic_storage_car.sii", false);
                let mut trucks = Vec::new();
                let (files, _) = vfs.list("def/vehicle");
                let mut truck_files: Vec<&String> = files.iter().filter(|f| f.starts_with("traffic_storage_truck") && f.ends_with(".sii")).collect();
                truck_files.sort();
                for f in truck_files {
                    if let Some(d) = vehicles::load(&vfs, &format!("def/vehicle/{f}"), true).into_iter().next() {
                        trucks.push(d);
                    }
                }
                let cs = (cars.len() / 8).max(1);
                let car_defs: Vec<_> = cars.drain(..).step_by(cs).take(8).collect();
                let ts = (trucks.len() / 2).max(1);
                let truck_defs: Vec<_> = trucks.drain(..).step_by(ts).take(2).collect();
                let measure = |d: &vehicles::VehicleDef| -> Kind {
                    let stem = d.chassis.trim_end_matches(".pmd");
                    let pmd = vfs.read(&d.chassis).unwrap();
                    let pmg = vfs.read(&format!("{stem}.pmg")).unwrap();
                    let m = wts_formats::model::Model::parse(&d.chassis, &pmd, &pmg).unwrap();
                    let (mut mn, mut mx) = ([f32::INFINITY; 3], [f32::NEG_INFINITY; 3]);
                    for p in &m.pieces {
                        for v in &p.positions {
                            for k in 0..3 {
                                mn[k] = mn[k].min(v[k]);
                                mx[k] = mx[k].max(v[k]);
                            }
                        }
                    }
                    let hw = mx[0].max(-mn[0]).clamp(0.7, 1.4);
                    println!("real kind {}: front={:.2} back={:.2} hw={:.2} (max_kph={:.0})", d.name, -mn[2], mx[2], hw, d.max_speed_kph);
                    { let k = Kind::sized((-mn[2]).max(1.0), mx[2].max(1.0), hw, d.truck).with_def(d); Kind { max_speed: k.max_speed.max(8.0), ..k } }
                };
                let car_k: Vec<Kind> = car_defs.iter().map(measure).collect();
                let truck_k: Vec<Kind> = truck_defs.iter().map(measure).collect();
                (0..MAX_VEHICLES).map(|slot| if slot % 5 == 4 && !truck_k.is_empty() { truck_k[(slot / 5) % truck_k.len()] } else { car_k[slot % car_k.len()] }).collect()
            } else {
                (0..MAX_VEHICLES).map(|i| if i % 6 == 5 { Kind::sized(1.5, 7.0, 1.25, true) } else { Kind::sized(2.4, 2.4, car_hw, false) }).collect()
            };
            // --slots N: a smaller pool (the global limit is min(50, pool)); 32 was the pool before 4396c032.
            let mut kinds = kinds;
            if let Some(s) = take(&mut args, "--slots") {
                kinds.truncate(s.parse()?);
            }
            let mut sim = Sim::new(graph.clone(), signals.clone(), kinds, count, vehicles::stop_rule_params(&vfs));
            sim.set_class_free();
            sim.window = Some(([at[0], at[2]], 400.0));
            if let Ok(v) = std::env::var("OTS_TRAFFIC_PROBE_EDGES") {
                sim.probe_edges = v.split(',').filter_map(|e| e.trim().parse().ok()).collect();
            }
            sim.set_limits(wts_traffic::limits::Limits::load(&vfs, true));
            if !(flag(&mut args, "--no-posted") || std::env::var_os("OTS_TRAFFIC_NO_POSTED").is_some()) {
                // 27.80: the AI latch reads the sign rules of the sectors around the window (ATS: mph).
                let (list, types) = wts_traffic::signs::square_entries(&vfs, &map, &graph, [at[0], at[2]], 1500.0, 0.447_04);
                println!("posted rules: {} entries on road lanes", list.len());
                sim.set_posted(wts_traffic::sim::posted::Table::from_entries(list, types));
            }
            let no_row = flag(&mut args, "--no-row");
            let cmap = wts_traffic::conflict_build::build_near(&vfs, &defs, &graph, [at[0], at[2]], 1500.0);
            println!("junction objects: {} with {} slots; right of way {}", cmap.objects(), cmap.slots(), if no_row { "off" } else { "on" });
            sim.set_conflicts(Some(Arc::new(cmap)));
            sim.set_right_of_way(!no_row);
            let mix = (!flag(&mut args, "--no-mix")).then(|| std::sync::Arc::new(wts_traffic::mix::Mix::load(&vfs)));
            if let Some(m) = &mix {
                sim.set_mix(m.clone());
            }
            if !flag(&mut args, "--no-density") {
                sim.set_density(wts_traffic::density::Density::load(&vfs));
            }
            if let Some(v) = take(&mut args, "--seed") {
                sim.set_seed(v.parse()?);
            }
            if let Some(h) = take(&mut args, "--hour") {
                sim.set_hour(h.parse()?);
            }
            // Probe: `--urban-at x,z;x,z` prints bit 20 (27.13) of the nearest MAIN lane edge at each ground point.
            if let Some(list) = take(&mut args, "--urban-at") {
                for pt in list.split(';') {
                    let v: Vec<f64> = pt.split(',').filter_map(|n| n.trim().parse().ok()).collect();
                    let [x, z] = v[..] else {
                        eprintln!("--urban-at: cannot read point {pt:?}, want x,z");
                        continue;
                    };
                    {
                        if let Some(h) = graph.nearest_with([x, 24.0, z], 1.0, wts_nav::eflag::MAIN) {
                            println!("urban-at {x},{z}: edge {} item {} at {:.1},{:.1} urban {}", h.edge, graph.edges[h.edge as usize].item, h.position[0], h.position[2], sim.lane_is_urban(h.edge));
                        }
                    }
                }
            }
            // The standing player: a tractor and a 53 ft trailer in line, heading `--heading` degrees (stock's sign: 0 looks along -Z, +90 along -X), or snapped to nearest MAIN lane.
            let mut heading_arg = take(&mut args, "--heading");
            // `--stock-pose`: the player stands as in the stock captures (spec 27.41): the spot's settled heading and the cab camera
            // as the traffic camera zone origin (0.4 m west, 1.44 m ahead of the truck origin).
            let mut cab_camera = None;
            if flag(&mut args, "--stock-pose") {
                let (h, off) = wts_traffic::pose::spot_pose([at[0], at[2]]).unwrap_or((0.0, wts_traffic::pose::CAB_OFFSET));
                heading_arg = Some(format!("{h}"));
                cab_camera = Some((h, off));
            }
            let (base_pos, f) = if snap || heading_arg.is_none() {
                if let Some(hit) = graph.nearest_with([at[0], at[1], at[2]], 1.0, wts_nav::eflag::MAIN) {
                    let mut pts = [wts_nav::query::LanePoint::default(); 8];
                    let n = graph.ahead(hit.edge, hit.s, 6.0, &mut |g, e| g.first_continuation(e), &mut pts);
                    let mut dir = [0.0f32, -1.0];
                    if n >= 2 {
                        let dx = (pts[n - 1].position[0] - pts[0].position[0]) as f32;
                        let dz = (pts[n - 1].position[2] - pts[0].position[2]) as f32;
                        let l = dx.hypot(dz);
                        if l > 1e-4 {
                            dir = [dx / l, dz / l];
                        }
                    }
                    println!("snapped player to {:.1},{:.1},{:.1} edge {} dir ({:.3},{:.3})", hit.position[0], hit.position[1], hit.position[2], hit.edge, dir[0], dir[1]);
                    (hit.position, dir)
                } else {
                    let h: f64 = heading_arg.map_or(Ok(0.0), |r| r.parse())?;
                    ([at[0], at[1], at[2]], wts_traffic::pose::forward_of(h))
                }
            } else {
                let h: f64 = heading_arg.unwrap().parse()?;
                // `--stock-pose`: the truck stands where stock's settles after the teleport (27.52, `memwatch zones` truck origin).
                let settle = if cab_camera.is_some() { wts_traffic::pose::spot_settle([at[0], at[2]]) } else { [0.0; 2] };
                ([at[0] + settle[0], at[1], at[2] + settle[1]], wts_traffic::pose::forward_of(h))
            };
            let tractor = Part { position: base_pos, forward: f, front: 2.0, back: 6.5, half_width: 1.3 };
            let mut tf = f;
            if let Some(hit) = graph.nearest_with(base_pos, 1.0, wts_nav::eflag::MAIN).filter(|h| h.distance < 2.0) {
                let mut edge = hit.edge;
                let mut cur_s = hit.s;
                let mut rem = 13.75f32;
                let mut rear = None;
                for _ in 0..8 {
                    if cur_s >= rem {
                        let e = &graph.edges[edge as usize];
                        let o = graph.origin(e.sector);
                        let pts = graph.local_points(edge);
                        let mut left = cur_s - rem;
                        for w in pts.windows(2) {
                            let d = [w[1][0] - w[0][0], w[1][1] - w[0][1], w[1][2] - w[0][2]];
                            let len = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
                            if len > 1e-5 && left <= len {
                                let t = left / len;
                                rear = Some([o[0] + f64::from(w[0][0] + d[0] * t), o[1] + f64::from(w[0][2] + d[2] * t)]);
                                break;
                            }
                            left -= len;
                        }
                        break;
                    }
                    rem -= cur_s;
                    let cs = &graph.sectors[graph.edges[edge as usize].sector as usize];
                    let prev = graph.sectors.iter().filter(|s| (s.x - cs.x).abs() <= 1 && (s.z - cs.z).abs() <= 1).flat_map(|s| s.edge_start..s.edge_start + s.edge_count).find(|&p| {
                        graph.edges[p as usize].flags & wts_nav::eflag::MAIN != 0 && graph.successors(p).iter().any(|&v| wts_nav::link::kind(v) == wts_nav::link::CONTINUE && wts_nav::link::edge(v) == edge)
                    });
                    let Some(p) = prev else { break };
                    edge = p;
                    cur_s = graph.edges[p as usize].length;
                }
                if let Some(r) = rear {
                    let fx = base_pos[0] - f64::from(f[0]) * 3.25;
                    let fz = base_pos[2] - f64::from(f[1]) * 3.25;
                    let (dx, dz) = ((fx - r[0]) as f32, (fz - r[1]) as f32);
                    let l = dx.hypot(dz);
                    if l > 1.0 && (dx / l) * f[0] + (dz / l) * f[1] > 25.0_f32.to_radians().cos() {
                        tf = [dx / l, dz / l];
                    }
                }
            }
            let trailer = Part { position: [base_pos[0] - f64::from(f[0]) * 3.25 - f64::from(tf[0]) * 6.85, base_pos[1], base_pos[2] - f64::from(f[1]) * 3.25 - f64::from(tf[1]) * 6.85], forward: tf, front: 8.1, back: 8.2, half_width: 1.3 };
            let player = Player { position: base_pos, speed: 0.0, parts: [tractor, trailer], count: 2 };
            if let Some((h, off)) = cab_camera {
                let w = wts_traffic::pose::turned_offset(h, off);
                let fwd = f;
                sim.set_camera([base_pos[0] + w[0], base_pos[1] + 2.29, base_pos[2] + w[1]], [fwd[0], 0.0, fwd[1]]);
                // The owners' stored orientations at the spot (27.52): the cab camera's pitch widens the gather volume.
                if let Some((cq, tq)) = wts_traffic::pose::spot_tilt([at[0], at[2]]) {
                    sim.set_owner_tilt(Some(cq), Some(tq));
                }
                println!("stock pose: heading {h:.3} deg, camera zone origin {:.2},{:.2}", base_pos[0] + w[0], base_pos[2] + w[1]);
            }
            let mut poses = [Pose::default(); MAX_VEHICLES];
            let steps = (seconds / STEP) as u64;
            let (mut worst, mut sum) = (0u128, 0u128);
            let mut moving = 0u64;
            // Vehicle-steps within 150 m and 300 m of the player: how full the road near it looks.
            let (mut near150, mut near300, mut live) = (0u64, 0u64, 0u64);
            // Once a second from the start, like the stock memwatch samples (traffic-complete.md, Acceptance numbers):
            // (t, live, within 150 m, within 300 m); the first vehicle's time; made before the loop.
            let per_second = (1.0 / STEP).round() as u64;
            let mut samples: Vec<(f64, u32, u32, u32)> = Vec::with_capacity(seconds as usize + 2);
            samples.push((0.0, 0, 0, 0));
            let mut first_vehicle: Option<f64> = None;
            let mut stop_logs = take(&mut args, "--stops").map_or_else(Vec::new, |t| wts_traffic::stops::StopLog::parse(&t));
            for step in 0..steps {
                let t0 = Instant::now();
                sim.step(STEP as f32, &player, &mut poses);
                for l in &mut stop_logs {
                    l.update(&poses, sim.time());
                }
                let ns = t0.elapsed().as_nanos();
                sum += ns;
                worst = worst.max(ns);
                moving += poses.iter().filter(|p| p.alive && p.speed > 1.0).count() as u64;
                live += poses.iter().filter(|p| p.alive).count() as u64;
                for p in poses.iter().filter(|p| p.alive) {
                    let d = (p.position[0] - player.position[0]).hypot(p.position[2] - player.position[2]);
                    near150 += u64::from(d < 150.0);
                    near300 += u64::from(d < 300.0);
                }
                let alive_now = poses.iter().filter(|p| p.alive).count() as u32;
                if first_vehicle.is_none() && alive_now > 0 {
                    first_vehicle = Some((step + 1) as f64 * STEP);
                }
                if (step + 1) % per_second == 0 {
                    let near = |r: f64| poses.iter().filter(|p| p.alive && (p.position[0] - player.position[0]).hypot(p.position[2] - player.position[2]) < r).count() as u32;
                    samples.push(((step + 1) as f64 * STEP, alive_now, near(150.0), near(300.0)));
                }
                if queued_report && step % (2.0 / STEP) as u64 == 0 {
                    for line in sim.diagnose_near_player(&player) {
                        println!("near t={:5.1}: {line}", sim.time());
                    }
                }
                if held_report && step % (2.0 / STEP) as u64 == 0 {
                    for (i, p) in poses.iter().enumerate().filter(|(_, p)| p.alive && p.held && p.speed < 0.05) {
                        // How much the lane turns under the body: its direction 2.4 m ahead of the origin against 2.4 m behind (within this lane piece).
                        let e = &graph.edges[p.edge as usize];
                        let dir = |s: f32| {
                            let pts = graph.local_points(p.edge);
                            let mut left = s.clamp(0.0, e.length);
                            let mut d = [0.0f32, -1.0];
                            for w in pts.windows(2) {
                                let v = [w[1][0] - w[0][0], w[1][2] - w[0][2]];
                                let len = v[0].hypot(v[1]);
                                if len > 0.0 {
                                    d = [v[0] / len, v[1] / len];
                                    if left <= len {
                                        break;
                                    }
                                    left -= len;
                                }
                            }
                            d
                        };
                        let (a, b) = (dir(p.s - 2.4), dir(p.s + 2.4));
                        let turn = (a[0] * b[1] - a[1] * b[0]).clamp(-1.0, 1.0).asin().to_degrees();
                        println!("held: t {:5.1} slot {i:2} at {:9.1} {:9.1} edge {} kind {} item {} semaphore {} lane {} s {:.1} of {:.1}  body {:+.1} deg from the lane", sim.time(), p.position[0], p.position[2], p.edge, e.kind, e.item, e.semaphore, e.lane, p.s, e.length, turn);
                    }
                }
                if step % (10.0 / STEP) as u64 == 0 {
                    let s = sim.stats;
                    println!("t {:5.1} s: {} alive, {} standing at a signal, speeds {}", sim.time(), s.alive, s.at_red, poses.iter().filter(|p| p.alive).map(|p| format!("{:.0}", p.speed * 2.237)).collect::<Vec<_>>().join(" "));
                }
            }
            let s = sim.stats;
            for (n, l) in stop_logs.iter_mut().enumerate() {
                for line in l.report(&format!("#{n}")) {
                    println!("{line}");
                }
            }
            println!("{steps} steps of {:.1} ms: mean {:.1} us, worst {:.1} us per step", STEP * 1e3, sum as f64 / steps.max(1) as f64 / 1e3, worst as f64 / 1e3);
            println!("spawned {}, taken out: far {}, lane end {}, stuck {}; most alive {}; most standing at a signal {}; stop rules served {}; smallest bumper gap {:.2} m; vehicle-steps moving {moving}; spawn lanes {}; mean lateral offset above 5 m/s {:+.3} m", s.spawned, s.despawned_far, s.despawned_end, s.despawned_stuck, s.peak_alive, s.peak_at_red, s.stop_rules_served, s.min_gap, s.candidates, s.lat_sum / s.lat_n.max(1) as f64);
            let live = s.live_sum as f64 / s.live_steps.max(1) as f64;
            println!("mean live {live:.1}; lives ended {} from t 20 s; mean life by Little's law {:.1} s (live / removals per s), mean age at removal {:.1} s (censored)", s.life_n, live * (seconds - 20.0) / s.life_n.max(1) as f64, s.life_sum / s.life_n.max(1) as f64);
            println!("lane changes {} over {:.1} km on lanes of roads with 2 or more lanes: {:.2} per km", s.lane_changes, s.multilane_m / 1000.0, s.lane_changes as f64 / (s.multilane_m / 1000.0).max(1e-9));
            println!("window lane changes {} within 400 m of {:.1},{:.1} over {:.1} km on lanes of roads with 2 or more lanes: {:.2} per km", s.win_lane_changes, at[0], at[2], s.win_multilane_m / 1000.0, s.win_lane_changes as f64 / (s.win_multilane_m / 1000.0).max(1e-9));
            println!("window lane km {:.1} within 400 m over lanes of 80 m or more of any kind", s.win_long_m / 1000.0);
            println!("window km by speed band (m/s 0 5 10 15 20 25 30+): {}", s.win_band_m.iter().map(|m| format!("{:.1}", m / 1000.0)).collect::<Vec<_>>().join(" "));
            if s.probe_s > 0.0 {
                println!("probe lanes mean speed {:.2} m/s over {:.1} km", s.probe_m / s.probe_s, s.probe_m / 1000.0);
            }
            println!("lane change tasks {}, out of patience {}, ticks with a planned next road lane of another index {}; forced route records {}, sibling route records {}", s.lc_tasks, s.lc_failed, s.lc_delta_ticks, s.route_no_path, s.route_sibling);
            println!("route record held in {} of {} vehicle-ticks (counted with OTS_TRAFFIC_LC_TRACE set): {:.1} %", s.rec_held, s.rec_samples, 100.0 * s.rec_held as f64 / s.rec_samples.max(1) as f64);
            println!("route record held inside OTS_TRAFFIC_REC_BOX: {} vehicle-ticks", s.rec_in_box);
            println!("overtakes opened {}, pulled out {}", s.overtakes, s.overtake_pulls);
            println!("near the player on average: {:.1} vehicles within 150 m, {:.1} within 300 m; {:.1} alive", near150 as f64 / steps.max(1) as f64, near300 as f64 / steps.max(1) as f64, live as f64 / steps.max(1) as f64);
            // Acceptance windows (traffic-complete.md): mean over samples with lo <= t < hi, peak = largest sample.
            for (lo, hi) in [(0.0, 120.0), (0.0, 240.0), (120.0, 240.0)] {
                let w: Vec<_> = samples.iter().filter(|s| s.0.round() >= lo && s.0.round() < hi).collect();
                if w.is_empty() || hi > seconds.round() {
                    continue;
                }
                let k = w.len() as f64;
                let mean = |f: fn(&&(f64, u32, u32, u32)) -> u32| w.iter().map(|s| f64::from(f(s))).sum::<f64>() / k;
                println!("window {lo:.0}-{hi:.0} s ({} samples): live {:.2}, within 150 m {:.2}, within 300 m {:.2}, peak {}", w.len(), mean(|s| s.1), mean(|s| s.2), mean(|s| s.3), w.iter().map(|s| s.1).max().unwrap_or(0));
            }
            {
                // 1 Hz live samples from 25 s: the mean and the shares at or above the cap (27.43 / 27.72 compare stock's 48.9 and 45 %).
                let late: Vec<u32> = samples.iter().filter(|s| s.0 >= 25.0).map(|s| s.1).collect();
                let k = late.len().max(1) as f64;
                let share = |m: u32| 100.0 * late.iter().filter(|&&l| l >= m).count() as f64 / k;
                println!("live samples t >= 25 s ({}): mean {:.1}, >= 50 {:.1} %, >= 49 {:.1} %, >= 45 {:.1} %", late.len(), late.iter().map(|&l| f64::from(l)).sum::<f64>() / k, share(50), share(49), share(45));
            }
            // Least-squares slope of live against t over 5 <= t < 40 s.
            let fill: Vec<(f64, f64)> = samples.iter().filter(|s| s.0.round() >= 5.0 && s.0.round() < 40.0).map(|s| (s.0, f64::from(s.1))).collect();
            let slope = if fill.len() >= 2 {
                let k = fill.len() as f64;
                let (mt, ml) = (fill.iter().map(|p| p.0).sum::<f64>() / k, fill.iter().map(|p| p.1).sum::<f64>() / k);
                fill.iter().map(|p| (p.0 - mt) * (p.1 - ml)).sum::<f64>() / fill.iter().map(|p| (p.0 - mt).powi(2)).sum::<f64>()
            } else {
                f64::NAN
            };
            println!("first vehicle at {}; fill slope 5-40 s {slope:.3} per s", first_vehicle.map_or("never".to_string(), |t| format!("{t:.2} s")));
            for line in sim.rule_report() {
                println!("rule {line}");
            }
            let by_type: Vec<String> = sim.type_spawns.iter().filter(|t| t.1 > 0).map(|t| format!("{} {}", t.0, t.1)).collect();
            println!("spawns by type: {}", by_type.join(", "));
            if let Some(m) = &mix {
                let mut seen: Vec<(u32, &str)> = sim.vehicle_spawns.iter().enumerate().filter(|v| *v.1 > 0).map(|(i, &c)| (c, m.vehicles[i].unit.as_str())).collect();
                seen.sort_by(|a, b| b.0.cmp(&a.0));
                println!("vehicles ({} different): {}", seen.len(), seen.iter().take(12).map(|v| format!("{} {}", v.1, v.0)).collect::<Vec<_>>().join(", "));
            }
            println!("junctions: most held at a slot at once {}, {} vehicle-steps held, longest hold wait {:.1} s; stuck removals {}, smallest bumper gap {:.2} m, spawned {}", s.peak_row_holding, s.row_hold_steps, s.max_row_wait, s.despawned_stuck, s.min_gap, s.spawned);
            println!("player: most standing behind it {}, smallest room {:.2} m, drove into it {} times (last at {:.1} {:.1}), touches {}", s.peak_queued, s.min_player_gap, s.drove_into_player, s.drove_into_at[0], s.drove_into_at[2], s.touches);
        }
        "conflicts" => {
            // The prefab intersection records and curve flags near a spot, and the objects the builder makes of them.
            let at = floats(&take(&mut args, "--at").context("--at X,Z")?, 2)?;
            let radius: f64 = take(&mut args, "--radius").map_or(Ok(60.0), |r| r.parse())?;
            let defs = WorldDefs::load(&vfs);
            let graph = wts_nav::cache::load(&wts_nav::cache::path_for(&game)?).context("lane graph cache (run ots play or wts-nav build once)")?;
            let t0 = Instant::now();
            let edges = wts_traffic::conflict_build::prefab_edges_near(&graph, [at[0], at[1]], radius);
            let recs = wts_traffic::conflict_build::read_records(&vfs, &defs, &graph, &edges);
            let mut items: Vec<u32> = edges.iter().map(|&e| graph.edges[e as usize].item).collect();
            items.sort();
            items.dedup();
            for it in items {
                let es: Vec<u32> = edges.iter().copied().filter(|&e| graph.edges[e as usize].item == it).collect();
                let def = graph.edges[es[0] as usize].def;
                println!("item {:016x} prefab {} ({} lanes near)", graph.items[it as usize].uid, graph.name(u32::from(def)), es.len());
                for r in recs.get(&def).map(Vec::as_slice).unwrap_or(&[]) {
                    println!("  record curve {:3} pos {:7.2} radius {:6.2} flags {:#x}", r.curve, r.pos, r.radius, r.flags);
                }
                for &e in &es {
                    let ed = &graph.edges[e as usize];
                    println!("  edge {e} curve {:3} len {:6.1} flags {:#010x} class {} rule {} signal {}", ed.lane, ed.length, ed.curve_flags, ed.priority(), if ed.traffic_rule == u16::MAX { "-" } else { graph.name(u32::from(ed.traffic_rule)) }, ed.semaphore);
                }
            }
            let map = wts_traffic::conflict_build::build_near(&vfs, &defs, &graph, [at[0], at[1]], radius);
            println!("map: {} objects, {} slots, built in {:.2} s", map.objects(), map.slots(), t0.elapsed().as_secs_f64());
            for &e in &edges {
                for s in map.slots_on(e) {
                    println!("  slot edge {e} object {} mode {} start {:.2} len {:.2} class {}", s.object, map.mode(s.object), s.start, s.len, s.class);
                }
            }
        }
        "lane" => {
            // The centre line of one lane of the graph, and the lanes that continue it.
            let edge: u32 = args.first().context("lane EDGE")?.parse()?;
            let graph = wts_nav::cache::load(&wts_nav::cache::path_for(&game)?).context("lane graph cache (run ots play or wts-nav build once)")?;
            let e = graph.edges.get(edge as usize).context("no such lane")?;
            println!("lane {edge}: kind {} item {} lane {} length {:.1} m, {} km/h, signal {}, start unlinked {}, end unlinked {}", e.kind, e.item, e.lane, e.length, e.speed_kph, e.semaphore, e.start_unlinked(), e.end_unlinked());
            for k in 0..e.point_count as usize {
                let p = graph.point(edge, k);
                println!("  {:.1},{:.1},{:.1}", p[0], p[1], p[2]);
            }
            println!("rule {} lane_type {}", if e.traffic_rule == u16::MAX { "-" } else { graph.name(u32::from(e.traffic_rule)) }, e.lane_type);
            println!("continued by {:?}", graph.successors(edge).iter().map(|&v| wts_nav::link::edge(v)).collect::<Vec<_>>());
            println!("continues {:?}", (0..graph.edges.len() as u32).filter(|&o| graph.successors(o).iter().any(|&v| wts_nav::link::edge(v) == edge && wts_nav::link::kind(v) == wts_nav::link::CONTINUE)).collect::<Vec<_>>());
        }
        _ => bail!("wts-traffic signals --at X,Z | vehicles | run --at X,Y,Z | lane EDGE   (see the top of crates/wts-traffic/src/main.rs)"),
    }
    jobs.shutdown();
    Ok(())
}

/// For `signals --lanes`: every guarded lane of an item with where it starts and ends.
pub fn print_lanes(graph: &wts_nav::Graph, item: u64) {
    for (i, e) in graph.edges.iter().enumerate() {
        if e.kind == wts_nav::kind::PREFAB && e.semaphore >= 0 && graph.items[e.item as usize].uid == item {
            let (a, b) = (graph.point(i as u32, 0), graph.point(i as u32, e.point_count as usize - 1));
            println!("  lane {i} curve {:2} names signal {} from {:9.1} {:9.1} to {:9.1} {:9.1} length {:5.1} blinker {:2}", e.lane, e.semaphore, a[0], a[2], b[0], b[2], e.length, e.blinker());
        }
    }
}
