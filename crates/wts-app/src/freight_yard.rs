//! Headless CPU simulation of cargo jobs for diagnosing yard exit, road, and
//! yard delivery without waiting on the GPU queue.

use std::path::Path;
use std::sync::Arc;

use wts_drive::truck::SteeringMode;
use wts_drive::truck::contact::{ContactReport, ContactTuning, Streamer};
use wts_drive::{CollisionWorld, TICK_HZ, TrailerChoice, TrailerSpec, Truck, TruckChoice, TruckSpec, Tuning};
use wts_formats::defs::WorldDefs;
use wts_formats::vfs::Vfs;
use wts_freight::defs::Defs;
use wts_freight::delivery::Stage;
use wts_freight::offers;
use wts_freight::sites;
use wts_jobs::Jobs;
use wts_stream::SectorId;
use wts_world::SectorBuilder;

use super::freight::{Args, Job};
use super::{Autopilot, Common, LanePoint, MPH, SIGHT, standing_height};

/// The parking spec's L5 box (`trailer-parking.md`: the trailer's width, height and length where it
/// waits) against the static world, as a measurement: the spec leaves open whether static geometry
/// counts, so nothing is refused on it. Columns a metre apart along the body at its two sides and middle,
/// each a ray from the box's top down to 0.3 m over `origin`'s height: it meets something there, or
/// meets nothing at all (it starts inside a solid). The trailer faces `f`, its +z is the rear. The
/// count, of how many, and the span along the body (model z) of the columns that meet something.
fn box_in_static(view: &wts_drive::CollisionView, origin: [f64; 3], f: [f64; 2], min: [f32; 3], max: [f32; 3]) -> (usize, usize, Option<(f64, f64)>) {
    let right = [-f[1], f[0]];
    let top = origin[1] + f64::from(max[1]);
    let (mut inside, mut total, mut span) = (0, 0, None::<(f64, f64)>);
    let mut z = f64::from(min[2]);
    while z <= f64::from(max[2]) {
        for x in [f64::from(min[0]) * 0.9, 0.0, f64::from(max[0]) * 0.9] {
            let (px, pz) = (origin[0] - f[0] * z + right[0] * x, origin[2] - f[1] * z + right[1] * x);
            let reach = (top - origin[1]) as f32 + 1.0;
            let meets = view.cast([px, top, pz], [0.0, -1.0, 0.0], reach).is_none_or(|h| top - f64::from(h.distance) > origin[1] + 0.3);
            total += 1;
            if meets {
                inside += 1;
                span = Some(span.map_or((z, z), |(a, b)| (a.min(z), b.max(z))));
            }
        }
        z += 1.0;
    }
    (inside, total, span)
}

fn run_job_cpu(job_num: usize, seed: u64, max_s: f64) -> anyhow::Result<Stage> {
    let game = std::env::var("WTS_GAME").unwrap_or_else(|_| "F:/Steam/steamapps/common/American Truck Simulator".into());
    let c = Common { game: game.into(), cache: "cache".into(), map: "usa".into(), jobs: 0 };
    let vfs = Arc::new(Vfs::open(&c.game)?);
    let jobs = Jobs::new(0);
    let defs = Arc::new(WorldDefs::load(&vfs));
    let store_index = &wts_cook::all::cache_dir().join("index.wtsi");
    let sector_cache = std::env::var("OTS_SIM_CACHE").unwrap_or_else(|_| "A:/dev/wts-targets/gemini-jobs-second-yard/sector-cache".into());
    let sector_cache = Path::new(&sector_cache);
    let _ = std::fs::create_dir_all(sector_cache);
    let builder = SectorBuilder::new(vfs.clone(), defs.clone(), store_index, &jobs, &c.map, sector_cache)?;
    let _ = crate::fly::play::collide_view::Collide::start(&builder, &vfs, store_index);
    let obstacles = Streamer::start(builder, vfs.clone(), Arc::new(wts_cook::Store::open(store_index)?));

    // Reopen a builder for CollisionWorld sectors.
    let builder_ground = SectorBuilder::new(vfs.clone(), defs, store_index, &jobs, &c.map, sector_cache)?;
    let store = Arc::new(wts_cook::open(store_index)?);
    let mut ground = CollisionWorld::new();
    ground.set_known(builder_ground.sectors());

    let nav_path = wts_nav::cache::path_for(&c.game)?;
    let graph = Arc::new(wts_nav::cache::load_or_build(&vfs, &jobs, &nav_path)?);
    let spec = TruckSpec::load(&vfs, &TruckChoice { truck: "kenworth.w900", chassis: Some("6x4_mid"), engine: Some("isx15_550"), transmission: Some("18_speed_retarder") })?;

    let fdefs = Defs::load(&vfs);
    let fsites = sites::load(&vfs, &jobs, &c.map, &nav_path)?;
    // `OTS_SIM_CITY` (default Barstow): whose offers `job_num` counts in; `OTS_SIM_FIRST=1`: the stock
    // first-job selection of that city instead (as `play --first-job --city C --seed S`).
    let city = std::env::var("OTS_SIM_CITY").unwrap_or_else(|_| "barstow".into());
    let args = if std::env::var("OTS_SIM_FIRST").is_ok_and(|v| v == "1") {
        println!("\n=== FIRST JOB of {city} (seed {seed}) ===");
        Args::first_job(&city, seed)
    } else {
        let foffers = offers::offers(&fdefs, &fsites, &graph, &jobs, &city, seed, 20.0);
        let offer = job_num.checked_sub(1).and_then(|i| foffers.get(i)).ok_or_else(|| anyhow::anyhow!("job {job_num} seed {seed}: the offer list has {} entries (jobs are numbered from 1)", foffers.len()))?;
        let (src, dst) = (&fsites[offer.source], &fsites[offer.dest]);
        println!("\n=== JOB {job_num} (seed {seed}): {} ({}) -> {} ({}), {:.2} km ===", src.company, offer.cargo, dst.company, dst.city, offer.road_m / 1000.0);
        Args::from_save(city.clone(), seed, job_num)
    };
    let mut job = Job::setup(args, &c, &vfs, &jobs, &graph, &spec, true)?;
    job.set_lockstep(true);

    // Load ground around start and dest.
    let start_pos = job.start.0;
    let load_ground_around = |ground: &mut CollisionWorld, p: [f64; 3]| {
        for dx in [-1200.0, 0.0, 1200.0] {
            for dz in [-1200.0, 0.0, 1200.0] {
                let ids: Vec<SectorId> = ground.missing([p[0] + dx, p[1], p[2] + dz]).collect();
                for id in ids {
                    if let Ok(pkg) = builder_ground.build(id) {
                        let pkg = Arc::new(pkg);
                        ground.submit(&jobs, id, Some(store.clone()), move || Ok(pkg));
                    }
                }
            }
        }
        while ground.pending() > 0 {
            ground.poll();
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    };
    load_ground_around(&mut ground, start_pos);

    let view0 = loop {
        ground.poll();
        if let Some(v) = ground.view(start_pos) {
            break v;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    };
    let y0 = job.start_height(standing_height(&view0, start_pos, job.start.1)).unwrap_or(start_pos[1]);
    let mut truck = Truck::new(spec.clone(), Tuning::default(), [start_pos[0], y0, start_pos[2]], job.start.1);
    let tc = job.trailer_choice().unwrap_or(TrailerChoice::ATS_DRY_VAN);
    let tr = TrailerSpec::load(&vfs, &tc).or_else(|_| TrailerSpec::load(&vfs, &TrailerChoice::ATS_DRY_VAN))?;
    let (inside, total, span) = box_in_static(&view0, job.stand.0, job.start.1, tr.body_min, tr.body_max);
    println!("job: the trailer's box where it waits: {inside} of {total} columns meet the static world{}", span.map_or(String::new(), |(a, b)| format!(", {a:.1} to {b:.1} m along it (+ is the rear)")));
    // The game's vehicle-body sweep before it makes the trailer (spawn_sweep.rs, trailer-parking spec L5);
    // the sim has no traffic, so only parked hookup vehicles count.
    let mut near = Vec::new();
    super::spawn_sweep::parked_bodies(&store, job.stand.0, 40.0, job.stand.0, &|id| builder_ground.build(id).ok().map(Arc::new), &mut near);
    let swept = super::spawn_sweep::Body::of_model(job.stand.0, job.start.1, tr.body_min, tr.body_max);
    match super::spawn_sweep::first_hit(&swept, &near) {
        Some(i) => anyhow::bail!("job: the trailer could not be created: a vehicle body at {:?} stands in its box ({} within 40 m)", near[i].center, near.len()),
        None => println!("job: the vehicle-body sweep where the trailer is made: no hit ({} bodies within 40 m)", near.len()),
    }
    truck.attach_trailer(tr, job.cargo_kg);
    truck.set_steering_mode(SteeringMode::Absolute);

    let mut ap = Autopilot {
        points: [LanePoint::default(); SIGHT],
        wheelbase: spec.wheelbase(),
        max_steer: spec.max_steering_angle.to_radians().max(0.1),
        off: 0.0,
        edge: wts_nav::NONE,
        route: Vec::new(),
        at: 0,
        cruise: (35.0 / MPH) as f32,
        by_curve: true,
        relocated: 0,
        left: wts_nav::NONE,
    };

    let dt = 1.0 / f64::from(TICK_HZ);
    let steps = (max_s / dt) as usize;
    let mut report = ContactReport::default();
    let mut last_print = -5.0;
    // OTS_SIM_FINE="t0,t1": print every half second between t0 and t1.
    let fine = std::env::var("OTS_SIM_FINE").ok().and_then(|s| s.split_once(',').and_then(|(a, b)| Some((a.trim().parse::<f64>().ok()?, b.trim().parse::<f64>().ok()?)))).unwrap_or((50.0, 62.0));
        let mut last = truck.tick(Default::default(), &view0);
    let mut last_tcur = truck.trailer_state().unwrap_or_default();
    let mut coupled = true;
    let prev_stage = Stage::Driving;

    let mut touch_at = [f64::MAX; 2];
    // `OTS_SIM_AP=seconds` prints the autopilot's lines for three seconds from then (a truck that stops with no contacts).
    let ap_from: Option<f64> = std::env::var("OTS_SIM_AP").ok().and_then(|v| v.parse().ok());
    for step in 0..steps {
        let t = step as f64 * dt;
        let pos = truck.position();
        if step % 120 == 0 {
            load_ground_around(&mut ground, pos);
        }
        let view = match ground.view(pos) {
            Some(v) => v,
            None => {
                load_ground_around(&mut ground, pos);
                ground.view(pos).expect("ground view")
            }
        };
        job.give_ground(Some(&view), pos);
        let c_step = job.drive(&graph, &last, &mut ap).unwrap_or_default();
        if (t < 12.0 && step % 15 == 0) || (t > 54.0 && t < 57.0 && step % 6 == 0) || (ap_from.is_some_and(|f| t > f && t < f + 3.0) && step % 15 == 0) {
            println!("    [ap] t={t:.2} edge={} at={} off={:.2} steer={:+.2} throttle={:.2} brake={:.2} pos=({:.1},{:.1})", ap.edge, ap.at, ap.off, c_step.steer, c_step.throttle, c_step.brake, last.position[0], last.position[2]);
        }
        if job.take_hitch() && coupled {
            let _ = truck.detach_trailer();
            coupled = false;
        }
        let obs = obstacles.view_complete(pos);
        let cur = truck.tick_with_obstacles(c_step, &view, &obs, &ContactTuning::default(), &mut report);
        if coupled
            && let Some(ts) = truck.trailer_state() {
                last_tcur = ts;
            }
        let _ = job.frame(&jobs, &cur, &last_tcur, coupled, t, dt);
        if (touch_at[0] - cur.position[0]).hypot(touch_at[1] - cur.position[2]) > 2.0 && report.last_contacts > 0 && cur.speed.abs() < 0.05 && t > 3.0 && std::env::var_os("OTS_SIM_TOUCH").is_some() {
            touch_at = [cur.position[0], cur.position[2]];
            // What stands around a stopped truck and trailer, in each body's own frame (right, up, forward of its position).
            for (name, p, o) in [("truck", cur.position, cur.orientation), ("trailer", last_tcur.position, last_tcur.orientation)] {
                let rot = glam::Quat::from_array(o);
                let mut rows: Vec<(f32, String)> = Vec::new();
                for sec in obs.sectors() {
                    let c = glam::Vec3::new((p[0] - sec.origin[0]) as f32, (p[1] - sec.origin[1]) as f32, (p[2] - sec.origin[2]) as f32);
                    sec.query(c - glam::Vec3::new(9.0, 1.0, 9.0), c + glam::Vec3::new(9.0, 5.0, 9.0), &mut |kind, tri| {
                        let (mut lo, mut hi) = (glam::Vec3::MAX, glam::Vec3::MIN);
                        for v in tri {
                            let l = rot.inverse() * (v - c);
                            let l = glam::Vec3::new(l.x, l.y, -l.z);
                            (lo, hi) = (lo.min(l), hi.max(l));
                        }
                        let mid = (lo + hi) * 0.5;
                        if mid.x.abs() < 2.2 && mid.z > -16.0 && mid.z < 8.0 {
                            rows.push((mid.z, format!("    {name} {:?}: right {:+.2}..{:+.2}  up {:+.2}..{:+.2}  forward {:+.2}..{:+.2}", kind as u8, lo.x, hi.x, lo.y, hi.y, lo.z, hi.z)));
                        }
                    });
                }
                rows.sort_by(|a, b| a.0.total_cmp(&b.0));
                println!("  touch: {} triangles within 2.2 m of the {name}'s axis at ({:.1}, {:.1}, {:.1}); lane follower {:.2} m off lane {}", rows.len(), p[0], p[1], p[2], ap.off, ap.edge);
                for r in rows.iter().take(60) {
                    println!("{}", r.1);
                }
            }
        }
        if ap_from.is_some_and(|f| t > f && t < f + 3.0) && step % 15 == 0 {
            println!("    [stuck] truck y {:.2} vel {:?} wheel_load {:?} susp {:?} rpm {:.0} | trailer articulation {:?} flags {} pivot_gap {:.2} load {:?}", cur.position[1], cur.velocity, &cur.wheel_load[..cur.wheel_count as usize], &cur.suspension[..cur.wheel_count as usize], cur.rpm, last_tcur.articulation, last_tcur.flags, last_tcur.pivot_gap, &last_tcur.wheel_load[..last_tcur.wheel_count as usize]);
        }
        if ap_from.is_some_and(|f| t > f + 0.4 && t < f + 0.5) {
            // Ground height above the truck's own, on a 1 m grid in the truck's frame (right across, forward along).
            let rot = glam::Quat::from_array(cur.orientation);
            let (fw, rt) = (rot * glam::Vec3::new(0.0, 0.0, -1.0), rot * glam::Vec3::new(1.0, 0.0, 0.0));
            println!("    [grid] truck at ({:.1}, {:.1}) forward ({:.2}, {:.2}) right ({:.2}, {:.2})", cur.position[0], cur.position[2], fw.x, fw.z, rt.x, rt.z);
            for dz in (-12..=6).rev() {
                let mut row = String::new();
                for dx in -5..=5 {
                    let l = rot * glam::Vec3::new(dx as f32, 0.0, -(dz as f32));
                    let from = [cur.position[0] + f64::from(l.x), cur.position[1] + 3.0, cur.position[2] + f64::from(l.z)];
                    match view.cast(from, [0.0, -1.0, 0.0], 8.0) {
                        Some(h) => row.push_str(&format!("{:+5.2} ", 3.0 - h.distance)),
                        None => row.push_str("  --  "),
                    }
                }
                println!("    [grid] fwd {dz:+3}: {row}");
            }
        }
        last = cur;

        if t - last_print >= 10.0 || (t > fine.0 && t < fine.1 && t - last_print >= 0.5) || (report.last_contacts > 0 && t - last_print >= 2.0) {
            last_print = t;
            println!(
                "  t {:5.1} s  pos ({:8.1}, {:5.1}, {:8.1})  {:4.1} mph  gear {:2}  steer {:+.2}  contacts {} (depth {:.3})",
                t, cur.position[0], cur.position[1], cur.position[2], f64::from(cur.speed) * MPH, cur.gear, c_step.steer, report.last_contacts, report.last_depth
            );
        }
        if job.over(t) {
            println!("  ended at t={t:.1} s");
            break;
        }
    }
    let mut failures = Vec::new();
    job.report(&mut failures);
    if !failures.is_empty() {
        println!("  FAILURES: {failures:?}");
    } else {
        println!("  PASS!");
    }
    let _ = prev_stage;
    jobs.shutdown();
    Ok(if failures.is_empty() { Stage::Delivered } else { Stage::Driving })
}

#[allow(dead_code)]
fn test_yard_arrival(company_name: &str, arrive_pos: [f64; 3], arrive_heading: [f64; 2], spot_pos: [f64; 3], spot_heading: [f64; 2]) -> anyhow::Result<()> {
    let game = std::env::var("WTS_GAME").unwrap_or_else(|_| "F:/Steam/steamapps/common/American Truck Simulator".into());
    let c = Common { game: game.into(), cache: "cache".into(), map: "usa".into(), jobs: 0 };
    let vfs = Arc::new(Vfs::open(&c.game)?);
    let jobs = Jobs::new(0);
    let defs = Arc::new(WorldDefs::load(&vfs));
    let store_index = &wts_cook::all::cache_dir().join("index.wtsi");
    let sector_cache = std::env::var("OTS_SIM_CACHE").unwrap_or_else(|_| "A:/dev/wts-targets/gemini-jobs-second-yard/sector-cache".into());
    let sector_cache = Path::new(&sector_cache);
    let builder = SectorBuilder::new(vfs.clone(), defs.clone(), store_index, &jobs, &c.map, sector_cache)?;
    let _ = crate::fly::play::collide_view::Collide::start(&builder, &vfs, store_index);
    let obstacles = Streamer::start(builder, vfs.clone(), Arc::new(wts_cook::Store::open(store_index)?));
    let builder_ground = SectorBuilder::new(vfs.clone(), defs, store_index, &jobs, &c.map, sector_cache)?;
    let store = Arc::new(wts_cook::open(store_index)?);
    let mut ground = CollisionWorld::new();
    ground.set_known(builder_ground.sectors());
    for dx in [-1200.0, 0.0, 1200.0] {
        for dz in [-1200.0, 0.0, 1200.0] {
            let ids: Vec<SectorId> = ground.missing([arrive_pos[0] + dx, arrive_pos[1], arrive_pos[2] + dz]).collect();
            for id in ids {
                if let Ok(pkg) = builder_ground.build(id) {
                    let pkg = Arc::new(pkg);
                    ground.submit(&jobs, id, Some(store.clone()), move || Ok(pkg));
                }
            }
        }
    }
    while ground.pending() > 0 {
        ground.poll();
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    let view0 = ground.view(arrive_pos).expect("view0");
    let spec = TruckSpec::load(&vfs, &TruckChoice { truck: "kenworth.w900", chassis: Some("6x4_mid"), engine: Some("isx15_550"), transmission: Some("18_speed_retarder") })?;
    let y0 = standing_height(&view0, arrive_pos, arrive_heading).unwrap_or(arrive_pos[1]);
    let mut truck = Truck::new(spec.clone(), Tuning::default(), [arrive_pos[0], y0, arrive_pos[2]], arrive_heading);
    let tr = TrailerSpec::load(&vfs, &TrailerChoice::ATS_DRY_VAN)?;
    let tail_z = tr.body_max[2];
    truck.attach_trailer(tr, 8000.0);
    truck.set_steering_mode(SteeringMode::Absolute);

    let spot = wts_freight::sites::Spot { position: spot_pos, heading: spot_heading, flags: 2 };
    let obs0 = obstacles.view_complete(spot.position);
    let grid = crate::fly::play::collide_view::sample_yard_grid(&obs0, spot.position, 60.0, 2.0);
    let mut backing = wts_freight::yard::YardDriver::new(
        [spot.position[0], spot.position[2]],
        spot.axis(),
        [arrive_pos[0], arrive_pos[2]],
        wts_freight::backing::Params { wheelbase: f64::from(spec.wheelbase()), max_steer: f64::from(spec.max_steering_angle.to_radians().max(0.1)) },
        Some(grid),
    );
    let dt = 1.0 / f64::from(TICK_HZ);
    let mut report = ContactReport::default();
    let mut last = truck.tick(Default::default(), &view0);
    let mut last_print = -5.0;
    println!("\n=== ARRIVAL TEST: {company_name} ===");
    for step in 0..(240.0 / dt) as usize {
        let t = step as f64 * dt;
        let view = ground.view(truck.position()).expect("view");
        let ts = truck.trailer_state().expect("ts");
        let f = glam::Quat::from_array(ts.orientation) * glam::Vec3::NEG_Z;
        let nose = [f64::from(f.x), f64::from(f.z)];
        let tail = [ts.position[0] - nose[0] * f64::from(tail_z), ts.position[2] - nose[1] * f64::from(tail_z)];
        let hf = glam::Quat::from_array(last.orientation) * glam::Vec3::NEG_Z;
        let cmd = backing.step(&wts_freight::backing::Input {
            truck: [last.position[0], last.position[2]],
            heading: [f64::from(hf.x), f64::from(hf.z)],
            speed: last.speed,
            gear: last.gear,
            tail,
            nose,
            dt,
        });
        if let Some(l) = backing.log.take() {
            println!("  t={t:5.1}s {l}");
        }
        let c = wts_input::Controls { steer: cmd.steer, throttle: cmd.throttle, brake: cmd.brake, gear_up: cmd.gear_up, gear_down: cmd.gear_down, ..Default::default() };
        let obs = obstacles.view_complete(truck.position());
        last = truck.tick_with_obstacles(c, &view, &obs, &ContactTuning::default(), &mut report);
        if t - last_print >= 10.0 || (report.last_contacts > 0 && t - last_print >= 2.0) {
            last_print = t;
            println!("  t={t:5.1}s pos=({:.1},{:.1}) spd={:.1}mph steer={:+.2} contacts={}", last.position[0], last.position[2], f64::from(last.speed) * MPH, c.steer, report.last_contacts);
        }
        if backing.done() {
            let fit = wts_freight::delivery::Fit::of(&spot, tail, nose);
            println!("  PARKED at t={t:.1}s: side={:.2}m along={:.2}m yaw={:.1}deg", fit.side, fit.along, fit.yaw_deg);
            jobs.shutdown();
            return Ok(());
        }
    }
    println!("  TIMED OUT at 200s");
    jobs.shutdown();
    Ok(())
}

#[allow(dead_code)]
fn print_yard_map(name: &str, center: [f64; 3], half_m: f64, marks: &[(&str, [f64; 2])]) -> anyhow::Result<()> {
    let game = std::env::var("WTS_GAME").unwrap_or_else(|_| "F:/Steam/steamapps/common/American Truck Simulator".into());
    let vfs = Arc::new(Vfs::open(Path::new(&game))?);
    let jobs = Jobs::new(0);
    let defs = Arc::new(WorldDefs::load(&vfs));
    let store_index = &wts_cook::all::cache_dir().join("index.wtsi");
    let sector_cache = std::env::var("OTS_SIM_CACHE").unwrap_or_else(|_| "A:/dev/wts-targets/gemini-jobs-second-yard/sector-cache".into());
    let sector_cache = Path::new(&sector_cache);
    let builder = SectorBuilder::new(vfs.clone(), defs, store_index, &jobs, "usa", sector_cache)?;
    let obstacles = Streamer::start(builder, vfs, Arc::new(wts_cook::Store::open(store_index)?));
    let obs = obstacles.view_complete(center);
    let step = 2.0;
    let n = ((half_m * 2.0) / step) as usize;
    let mut grid = vec![vec!['.'; n]; n];
    for sec in obs.sectors() {
        let lo = glam::Vec3::new((center[0] - half_m - sec.origin[0]) as f32, (center[1] + 0.5 - sec.origin[1]) as f32, (center[2] - half_m - sec.origin[2]) as f32);
        let hi = glam::Vec3::new((center[0] + half_m - sec.origin[0]) as f32, (center[1] + 4.0 - sec.origin[1]) as f32, (center[2] + half_m - sec.origin[2]) as f32);
        sec.query(lo, hi, &mut |_, tri| {
            let mut tlo = [f32::MAX; 2];
            let mut thi = [f32::MIN; 2];
            for v in tri {
                tlo[0] = tlo[0].min(v.x);
                tlo[1] = tlo[1].min(v.z);
                thi[0] = thi[0].max(v.x);
                thi[1] = thi[1].max(v.z);
            }
            let x0 = (((f64::from(tlo[0]) + sec.origin[0]) - (center[0] - half_m)) / step).floor().max(0.0) as usize;
            let x1 = (((f64::from(thi[0]) + sec.origin[0]) - (center[0] - half_m)) / step).ceil().min((n - 1) as f64) as usize;
            let z0 = (((f64::from(tlo[1]) + sec.origin[2]) - (center[2] - half_m)) / step).floor().max(0.0) as usize;
            let z1 = (((f64::from(thi[1]) + sec.origin[2]) - (center[2] - half_m)) / step).ceil().min((n - 1) as f64) as usize;
            for gz in z0..=z1 {
                for gx in x0..=x1 {
                    grid[gz][gx] = '#';
                }
            }
        });
    }
    for (lbl, p) in marks {
        let gx = ((p[0] - (center[0] - half_m)) / step).round() as isize;
        let gz = ((p[1] - (center[2] - half_m)) / step).round() as isize;
        if gx >= 0 && gx < n as isize && gz >= 0 && gz < n as isize {
            grid[gz as usize][gx as usize] = lbl.chars().next().unwrap_or('*');
        }
    }
    println!("\n=== YARD MAP: {name} (2m/cell, X->right, Z->down) ===");
    for (gz, row) in grid.iter().enumerate() {
        let z = center[2] - half_m + gz as f64 * step;
        let line: String = row.iter().collect();
        println!("{z:7.0} {line}");
    }
    jobs.shutdown();
    Ok(())
}

#[test]
#[ignore]
fn sim_barstow_jobs() {
    let s11 = run_job_cpu(11, 0, 570.0);
    println!("JOB 11 RESULT: {s11:?}");
    let s9 = run_job_cpu(9, 0, 570.0);
    println!("JOB 9 RESULT: {s9:?}");
}

/// `OTS_SIM_JOBS="chm_che_str@barstow/soda_ash/sb_whs@mojave:34,17:34"`: the listed jobs through the scripted
/// run without a window. A job is `source@city/cargo/target@city` (the Barstow offer of that seed with that
/// company, cargo and target) or its number in the list; `:seed` defaults to 0.
/// `OTS_SIM_TOUCH=1` prints what stands around the truck and trailer where they first stop against something.
#[test]
#[ignore]
fn sim_jobs_env() {
    let list = std::env::var("OTS_SIM_JOBS").unwrap_or_default();
    let secs: f64 = std::env::var("OTS_SIM_SECONDS").ok().and_then(|v| v.parse().ok()).unwrap_or(570.0);
    for pair in list.split(',').filter(|p| !p.trim().is_empty()) {
        let (job, seed) = pair.trim().rsplit_once(':').unwrap_or((pair.trim(), "0"));
        let seed: u64 = seed.trim().parse().expect("seed");
        let n = match job.trim().parse::<usize>() {
            Ok(n) => n,
            Err(_) => job_number(job.trim(), seed).unwrap_or_else(|e| panic!("job {job}: {e:#}")),
        };
        println!("
##### job {} seed {seed}: {:?} (number {n})", job.trim(), run_job_cpu(n, seed, secs));
    }
}

/// The number in the Barstow offer list of `seed` of the job named `source@city/cargo/target@city`.
fn job_number(name: &str, seed: u64) -> anyhow::Result<usize> {
    let game = std::env::var("WTS_GAME").unwrap_or_else(|_| "F:/Steam/steamapps/common/American Truck Simulator".into());
    let vfs = Arc::new(Vfs::open(Path::new(&game))?);
    let jobs = Jobs::new(0);
    let nav_path = wts_nav::cache::path_for(Path::new(&game))?;
    let graph = wts_nav::cache::load_or_build(&vfs, &jobs, &nav_path)?;
    let fdefs = Defs::load(&vfs);
    let fsites = sites::load(&vfs, &jobs, "usa", &nav_path)?;
    let list = offers::offers(&fdefs, &fsites, &graph, &jobs, "barstow", seed, 20.0);
    jobs.shutdown();
    let found = list.iter().position(|o| {
        let (s, d) = (&fsites[o.source], &fsites[o.dest]);
        format!("{}@{}/{}/{}@{}", s.company, s.city, o.cargo, d.company, d.city) == name
    });
    found.map(|i| i + 1).ok_or_else(|| anyhow::anyhow!("no Barstow offer of seed {seed} is {name} (OTS_SIM_SEEDS={seed} offer_list_env lists them)"))
}

/// `OTS_SIM_WHAT="x,y,z,r;..."`: the meshes the world build made (roads and items) with
/// vertices within `r` metres of the point, with their class and material.
#[test]
#[ignore]
fn what_mesh_env() {
    let game = std::env::var("WTS_GAME").unwrap_or_else(|_| "F:/Steam/steamapps/common/American Truck Simulator".into());
    let vfs = Arc::new(Vfs::open(Path::new(&game)).unwrap());
    let jobs = Jobs::new(0);
    let defs = Arc::new(WorldDefs::load(&vfs));
    let cache = std::env::var("OTS_SIM_CACHE").expect("OTS_SIM_CACHE");
    let builder = SectorBuilder::new(vfs, defs, &wts_cook::all::cache_dir().join("index.wtsi"), &jobs, "usa", Path::new(&cache)).unwrap();
    for spec in std::env::var("OTS_SIM_WHAT").unwrap_or_default().split(';').filter(|s| !s.is_empty()) {
        let v: Vec<f64> = spec.split(',').map(|x| x.trim().parse().expect("number")).collect();
        let pkg = builder.build(SectorId::new((v[0] / 4000.0).floor() as i32, (v[2] / 4000.0).floor() as i32)).unwrap();
        println!("\n=== within {} m of {:.1}, {:.1}, {:.1}", v[3], v[0], v[1], v[2]);
        let mut scratch = wts_cook::CookedMesh::default();
        let mut decoded = usize::MAX;
        for d in &pkg.draws {
            if (d.mesh as usize) < pkg.models.len() {
                let at = pkg.world(&pkg.instances[d.instance as usize]);
                if d.submesh == 0 && (at.x - v[0]).hypot(at.z - v[2]) < v[3] * 3.0 {
                    println!("  model {} placed at {:.1}, {:.1}, {:.1}", pkg.models[d.mesh as usize], at.x, at.y, at.z);
                }
                continue;
            }
            let Some(i) = pkg.generated_index(d.mesh) else { continue };
            let class = pkg.mesh_classes.get(i).copied().unwrap_or_default();
            if decoded != i {
                pkg.decode_mesh(i, &mut scratch);
                decoded = i;
            }
            let inst = &pkg.instances[d.instance as usize];
            let at = pkg.world(inst);
            let b = glam::Mat3::from_cols_array_2d(&inst.basis);
            let Some(s) = scratch.submeshes.get(d.submesh as usize) else { continue };
            let (mut n, mut lo, mut hi) = (0, f64::MAX, f64::MIN);
            let (mut blo, mut bhi) = (glam::DVec3::MAX, glam::DVec3::MIN);
            for vx in &scratch.vertices[s.vertex_base as usize..(s.vertex_base + s.vertex_count) as usize] {
                let p = at + (b * glam::Vec3::from(vx.pos)).as_dvec3();
                (blo, bhi) = (blo.min(p), bhi.max(p));
                if (p.x - v[0]).hypot(p.z - v[2]) < v[3] {
                    n += 1;
                    if std::env::var_os("OTS_SIM_VERTS").is_some_and(|w| w.to_string_lossy() == format!("{i}:{}", d.submesh)) {
                        println!("    vertex ({:.2}, {:.2}, {:.2})", p.x, p.y, p.z);
                    }
                    (lo, hi) = (lo.min(p.y), hi.max(p.y));
                }
            }
            if n > 0 {
                println!("  mesh {i} {class:?} submesh {} material {}: {n} vertices, heights {lo:.2}..{hi:.2}; the whole submesh spans x {:.1}..{:.1} z {:.1}..{:.1}", d.submesh, pkg.materials.get(d.material as usize).map_or("?", String::as_str), blo.x, bhi.x, blo.z, bhi.z);
            }
        }
    }
    jobs.shutdown();
}

/// `OTS_SIM_GROUND="x,z;x,z"`: every triangle of a ground model (`wts_drive::collision::is_ground_model`) whose
/// outline covers each point, with its submesh, its model-space heights, its world height there and whether the
/// ground build keeps it (slope, depot roof).
#[test]
#[ignore]
fn ground_tris_env() {
    let game = std::env::var("WTS_GAME").unwrap_or_else(|_| "F:/Steam/steamapps/common/American Truck Simulator".into());
    let vfs = Arc::new(Vfs::open(Path::new(&game)).unwrap());
    let jobs = Jobs::new(0);
    let defs = Arc::new(WorldDefs::load(&vfs));
    let cache = std::env::var("OTS_SIM_CACHE").expect("OTS_SIM_CACHE");
    let index = &wts_cook::all::cache_dir().join("index.wtsi");
    // `OTS_SIM_PMC=<model>`: the model's collision shapes (first variant), in the model's frame.
    if let Ok(model) = std::env::var("OTS_SIM_PMC") {
        match wts_formats::collision::load(&vfs, &model) {
            Ok(Some(c)) => {
                for (name, shapes) in &c.variants {
                    println!("pmc variant {name}: {} shapes", shapes.len());
                    for s in shapes {
                        let ext = match &s.form {
                            wts_formats::collision::Form::Convex { piece } => {
                                let p = &c.pieces[*piece];
                                let lo = p.vertices.iter().fold([f32::MAX; 3], |a, v| [a[0].min(v[0]), a[1].min(v[1]), a[2].min(v[2])]);
                                let hi = p.vertices.iter().fold([f32::MIN; 3], |a, v| [a[0].max(v[0]), a[1].max(v[1]), a[2].max(v[2])]);
                                format!("convex {lo:.1?}..{hi:.1?}")
                            }
                            f => format!("{f:?}"),
                        };
                        println!("  {} at {:.1?} rot {:.2?}: {ext}", s.name, s.position, s.rotation);
                    }
                }
            }
            Ok(None) => println!("pmc: {model} has none"),
            Err(e) => println!("pmc: {e:#}"),
        }
    }
    let builder = SectorBuilder::new(vfs, defs, index, &jobs, "usa", Path::new(&cache)).unwrap();
    let store = wts_cook::open(index).unwrap();
    let mut dec = wts_cook::Decoder::new().unwrap();
    for spec in std::env::var("OTS_SIM_GROUND").unwrap_or_default().split(';').filter(|s| !s.is_empty()) {
        let v: Vec<f64> = spec.split(',').map(|x| x.trim().parse().expect("number")).collect();
        let pkg = builder.build(SectorId::new((v[0] / 4000.0).floor() as i32, (v[1] / 4000.0).floor() as i32)).unwrap();
        println!("\n=== ground triangles over {:.1}, {:.1}", v[0], v[1]);
        // Down rays from 5 m over the yard's 26.9, a metre apart over 30 m round the point: # ground, . none.
        let ground = wts_drive::collision::SectorCollision::build_on(&pkg, Some(&store), Some(&jobs));
        for dz in -15..=15 {
            let row: String = (-15..=15).map(|dx| if ground.cast([v[0] + f64::from(dx), 31.9, v[1] + f64::from(dz)], [0.0, -1.0, 0.0], 10.0).is_some() { '#' } else { '.' }).collect();
            println!("  z {:+3} {row}", dz);
        }
        let mut seen = std::collections::BTreeSet::new();
        // Generated meshes (roads, terrain, prefab ground): the triangles over the point, with the mesh's class.
        for d in &pkg.draws {
            let Some(gi) = pkg.generated_index(d.mesh) else { continue };
            if !seen.insert((d.mesh, d.submesh, d.instance)) {
                continue;
            }
            let m = pkg.shared_mesh(gi);
            let Some(sub) = m.submeshes.get(d.submesh as usize) else { continue };
            let inst = &pkg.instances[d.instance as usize];
            let at = pkg.world(inst);
            let b = glam::Mat3::from_cols_array_2d(&inst.basis);
            let lod = sub.lods[0];
            let Some(ix) = m.indices.get(lod.first_index as usize..(lod.first_index + lod.index_count) as usize) else { continue };
            let local = ix.iter().all(|&i| i < sub.vertex_count);
            let base = if local { sub.vertex_base as usize } else { 0 };
            for t in ix.chunks_exact(3) {
                let Some(w) = t.iter().map(|&i| m.vertices.get(base + i as usize).map(|vx| at + (b * glam::Vec3::from(vx.pos)).as_dvec3())).collect::<Option<Vec<_>>>() else { continue };
                let (p0, p1, p2) = (w[0], w[1], w[2]);
                let den = (p1.z - p2.z) * (p0.x - p2.x) + (p2.x - p1.x) * (p0.z - p2.z);
                if den.abs() < 1e-9 {
                    continue;
                }
                let l0 = ((p1.z - p2.z) * (v[0] - p2.x) + (p2.x - p1.x) * (v[1] - p2.z)) / den;
                let l1 = ((p2.z - p0.z) * (v[0] - p2.x) + (p0.x - p2.x) * (v[1] - p2.z)) / den;
                if l0 < -1e-6 || l1 < -1e-6 || 1.0 - l0 - l1 < -1e-6 {
                    continue;
                }
                let y = l0 * p0.y + l1 * p1.y + (1.0 - l0 - l1) * p2.y;
                println!("  generated mesh {gi} {:?} sub {} material {}: world y {y:.2}", pkg.mesh_classes.get(gi), d.submesh, pkg.materials.get(d.material as usize).map_or("?", String::as_str));
            }
        }
        let mut seen = std::collections::BTreeSet::new();
        let mut walls: Vec<(glam::DVec3, glam::DVec3, glam::DVec3)> = Vec::new();
        for d in &pkg.draws {
            let Some(path) = pkg.models.get(d.mesh as usize) else { continue };
            if !seen.insert((d.mesh, d.submesh, d.instance)) {
                continue;
            }
            let inst = &pkg.instances[d.instance as usize];
            let at = pkg.world(inst);
            if (at.x - v[0]).hypot(at.z - v[1]) > 400.0 {
                continue;
            }
            let Some(view) = store.mesh(path, &mut dec).and_then(wts_cook::blob::MeshView::new) else {
                println!("  {path} at {:.1}, {:.1}: NOT IN THE STORE", at.x, at.z);
                continue;
            };
            let (verts, idx, subs) = (view.vertices(), view.indices(), view.submeshes());
            let Some(sub) = subs.get(d.submesh as usize) else { continue };
            let b = glam::Mat3::from_cols_array_2d(&inst.basis);
            for (li, lod) in sub.lods.iter().enumerate().take(1) {
                let Some(ix) = idx.get(lod.first_index as usize..(lod.first_index + lod.index_count) as usize) else { continue };
                let local = ix.iter().all(|&i| i < sub.vertex_count);
                let base = if local { sub.vertex_base as usize } else { 0 };
                for t in ix.chunks_exact(3) {
                    let Some(q) = t.iter().map(|&i| verts.get(base + i as usize)).collect::<Option<Vec<_>>>() else { continue };
                    let w: Vec<glam::DVec3> = q.iter().map(|vx| at + (b * glam::Vec3::from(vx.pos)).as_dvec3()).collect();
                    // Steep triangles reaching below 3 m over the yard: walls, for the map below.
                    let nn = (w[1] - w[0]).cross(w[2] - w[0]);
                    if nn.y.abs() < 0.35 * nn.length() && w.iter().any(|p| p.y < 29.9) && w.iter().any(|p| (p.x - v[0]).abs() < 16.0 && (p.z - v[1]).abs() < 16.0) {
                        walls.push((w[0], w[1], w[2]));
                    }
                    // Point in the triangle's outline (x, z), and the height there.
                    let (p0, p1, p2) = (w[0], w[1], w[2]);
                    let den = (p1.z - p2.z) * (p0.x - p2.x) + (p2.x - p1.x) * (p0.z - p2.z);
                    if den.abs() < 1e-9 {
                        continue;
                    }
                    let l0 = ((p1.z - p2.z) * (v[0] - p2.x) + (p2.x - p1.x) * (v[1] - p2.z)) / den;
                    let l1 = ((p2.z - p0.z) * (v[0] - p2.x) + (p0.x - p2.x) * (v[1] - p2.z)) / den;
                    let l2 = 1.0 - l0 - l1;
                    if l0 < -1e-6 || l1 < -1e-6 || l2 < -1e-6 {
                        continue;
                    }
                    let y = l0 * p0.y + l1 * p1.y + l2 * p2.y;
                    let n = (p1 - p0).cross(p2 - p0);
                    let ny = n.y.abs() / n.length().max(1e-9);
                    let roof = path.contains("/prefab/depots/") && q.iter().all(|vx| vx.pos[1] > wts_drive::collision::DEPOT_ROOF_Y);
                    println!(
                        "  {path}{} sub {} lod {li}: local y {:.2} {:.2} {:.2}, world y {y:.2}, normal y {ny:.2}{}{}",
                        if wts_drive::collision::is_ground_model(path) { "" } else { " (no ground model)" },
                        d.submesh,
                        q[0].pos[1],
                        q[1].pos[1],
                        q[2].pos[1],
                        if ny < f64::from(wts_drive::collision::MAX_SLOPE_COS) { ", DROPPED (steep)" } else { "" },
                        if roof { ", DROPPED (depot roof)" } else { "" }
                    );
                }
            }
        }
        // Walls of the models from above, a metre a cell: W where a wall reaching below 3 m crosses the cell,
        // # ground, . neither (the same grid as the ground map).
        let mut cells = vec![false; 31 * 31];
        for (a, b, c) in &walls {
            for (p, q) in [(a, b), (b, c), (c, a)] {
                let n = ((q.x - p.x).hypot(q.z - p.z) / 0.25).ceil().max(1.0) as usize;
                for k in 0..=n {
                    let t = k as f64 / n as f64;
                    let (x, z) = (p.x + (q.x - p.x) * t - v[0], p.z + (q.z - p.z) * t - v[1]);
                    let (cx, cz) = ((x.round() + 15.0) as i64, (z.round() + 15.0) as i64);
                    if (0..31).contains(&cx) && (0..31).contains(&cz) {
                        cells[cz as usize * 31 + cx as usize] = true;
                    }
                }
            }
        }
        for dz in -15..=15i64 {
            let row: String = (-15..=15i64)
                .map(|dx| {
                    if cells[((dz + 15) * 31 + dx + 15) as usize] {
                        'W'
                    } else if ground.cast([v[0] + dx as f64, 31.9, v[1] + dz as f64], [0.0, -1.0, 0.0], 10.0).is_some() {
                        '#'
                    } else {
                        '.'
                    }
                })
                .collect();
            println!("  w {dz:+3} {row}");
        }
    }
    jobs.shutdown();
}

/// Curve items of the sectors around Barstow: the length the map stores against the straight
/// distance between the two nodes and against the length of our bend through the nodes' rotations.
#[test]
#[ignore]
fn curve_lengths() {
    use wts_formats::map::ItemData;
    use wts_formats::map::items::Curve;
    use wts_formats::map::kdop::node_position;
    let game = std::env::var("WTS_GAME").unwrap_or_else(|_| "F:/Steam/steamapps/common/American Truck Simulator".into());
    let vfs = Vfs::open(Path::new(&game)).unwrap();
    let jobs = Jobs::new(0);
    let index = wts_world::MapIndex::open(&vfs, "usa");
    let near: Vec<&wts_world::map::SectorName> = index.sectors.iter().filter(|s| (-26..=-23).contains(&s.x) && (1..=4).contains(&s.z)).collect();
    let loaded = wts_world::map::load(&vfs, &jobs, "usa", &near).unwrap();
    println!("{} sectors of {} (first {:?}), {} items", near.len(), index.sectors.len(), index.sectors.first().map(|s| (s.x, s.z, s.stem.clone())), loaded.items.len());
    // [straight, bent]: items whose stored length is within 0.5 % of that one and not of the other.
    let (mut n, mut same, mut straight, mut bent, mut neither) = (0, 0, 0, 0, 0);
    let mut bits = [[0u32; 32]; 2];
    let mut node_bits = [[0u32; 32]; 2];
    let mut shown = 0;
    for item in &loaded.items {
        let ItemData::Curve(c) = &item.data else { continue };
        let Curve::Multi(m) = &**c else { continue };
        if m.node_uids[2] != 0 || m.node_uids[3] != 0 {
            continue;
        }
        let (Some(a), Some(b)) = (loaded.node(m.node_uids[0]), loaded.node(m.node_uids[1])) else { continue };
        let (pa, pb) = (glam::DVec3::from(node_position(a)), glam::DVec3::from(node_position(b)));
        let chord = pa.distance(pb);
        let mut arc = 0.0;
        let mut prev = wts_world::build::hermite(a, b, 0.0).0;
        for i in 1..=48 {
            let p = wts_world::build::hermite(a, b, f64::from(i) / 48.0).0;
            arc += prev.distance(p);
            prev = p;
        }
        let stored = f64::from(m.length);
        if chord < 5.0 {
            continue;
        }
        n += 1;
        let (near_chord, near_arc) = ((stored - chord).abs() < chord * 0.005, (stored - arc).abs() < arc * 0.005);
        match (near_chord, near_arc) {
            (true, true) => same += 1,
            (true, false) => {
                straight += 1;
                if shown < 25 {
                    shown += 1;
                    println!("  stored {stored:.1} m = straight {chord:.1} m, our bend {arc:.1} m: {} from {:.1}, {:.1} to {:.1}, {:.1}, node flags {:#x} {:#x}", m.subcurves.first().map_or(String::new(), |s| s.model.to_string()), pa.x, pa.z, pb.x, pb.z, a.flags, b.flags);
                }
            }
            (false, true) => bent += 1,
            (false, false) => {}
        }
        if near_chord != near_arc {
            let k = usize::from(near_arc);
            for bit in 0..32 {
                bits[k][bit] += item.header.flags >> bit & 1;
                node_bits[k][bit] += (a.flags >> bit & 1) + (b.flags >> bit & 1);
            }
        }
        match (near_chord, near_arc) {
            (true, true) | (true, false) | (false, true) => {}
            (false, false) => neither += 1,
        }
    }
    println!("item flag bits set, straight ones then bent ones:
  {:?}
  {:?}
node flag bits (both nodes):
  {:?}
  {:?}", bits[0], bits[1], node_bits[0], node_bits[1]);
    println!("curve items of two nodes over 5 m: {n}; stored length fits both {same}, only the straight line {straight}, only our bend {bent}, neither {neither}");
    jobs.shutdown();
}

/// `OTS_SIM_MAP="x,y,z,half;..."`: the obstacles from 0.5 m to 4 m over `y` around a point, 1 m a cell
/// (X right, Z down): R the game's collision file, V visible walls, B bent along a curve, P the point.
#[test]
#[ignore]
fn kind_map_env() -> anyhow::Result<()> {
    let game = std::env::var("WTS_GAME").unwrap_or_else(|_| "F:/Steam/steamapps/common/American Truck Simulator".into());
    let vfs = Arc::new(Vfs::open(Path::new(&game))?);
    let jobs = Jobs::new(0);
    let defs = Arc::new(WorldDefs::load(&vfs));
    let store_index = &wts_cook::all::cache_dir().join("index.wtsi");
    let cache = std::env::var("OTS_SIM_CACHE").expect("OTS_SIM_CACHE");
    let builder = SectorBuilder::new(vfs.clone(), defs, store_index, &jobs, "usa", Path::new(&cache))?;
    let obstacles = Streamer::start(builder, vfs, Arc::new(wts_cook::Store::open(store_index)?));
    for spec in std::env::var("OTS_SIM_MAP").unwrap_or_default().split(';').filter(|s| !s.is_empty()) {
        let v: Vec<f64> = spec.split(',').filter_map(|s| s.trim().parse().ok()).collect();
        let (center, half) = ([v[0], v[1], v[2]], v[3]);
        let obs = obstacles.view_complete(center);
        let n = (half * 2.0) as usize;
        let mut grid = vec![vec!['.'; n]; n];
        for sec in obs.sectors() {
            let lo = glam::Vec3::new((center[0] - half - sec.origin[0]) as f32, (center[1] + 0.5 - sec.origin[1]) as f32, (center[2] - half - sec.origin[2]) as f32);
            let hi = glam::Vec3::new((center[0] + half - sec.origin[0]) as f32, (center[1] + 4.0 - sec.origin[1]) as f32, (center[2] + half - sec.origin[2]) as f32);
            sec.query(lo, hi, &mut |kind, tri| {
                let (a, b, c) = (tri[0], tri[1], tri[2]);
                let m = ((f64::from((b - a).length().max((c - a).length())) / 0.5).ceil() as usize).clamp(1, 256);
                for i in 0..=m {
                    for j in 0..=(m - i) {
                        let p = a + (b - a) * (i as f32 / m as f32) + (c - a) * (j as f32 / m as f32);
                        let gx = (f64::from(p.x) + sec.origin[0] - (center[0] - half)).floor();
                        let gz = (f64::from(p.z) + sec.origin[2] - (center[2] - half)).floor();
                        if gx >= 0.0 && gz >= 0.0 && (gx as usize) < n && (gz as usize) < n {
                            let ch = ['R', 'V', 'B', 'C', 'I'][kind as usize];
                            let cell = &mut grid[gz as usize][gx as usize];
                            if *cell == '.' || ch == 'R' {
                                *cell = ch;
                            }
                        }
                    }
                }
            });
        }
        grid[n / 2][n / 2] = 'P';
        println!("\n=== MAP {spec}");
        for (gz, row) in grid.iter().enumerate() {
            println!("{:8.0} {}", center[2] - half + gz as f64, row.iter().collect::<String>());
        }
    }
    jobs.shutdown();
    Ok(())
}

/// `OTS_SIM_YARDS="hms_con_svc@bakersfield,..."`: each unloading place of the yard, the lane `offers::arrive`
/// would end a route on, and the nearest lane to points behind, at and in front of the place, with the map item
/// (road or prefab curve) the lane belongs to; then every prefab-curve lane within 60 m of the place.
#[test]
#[ignore]
fn arrive_env() -> anyhow::Result<()> {
    let game = std::env::var("WTS_GAME").unwrap_or_else(|_| "F:/Steam/steamapps/common/American Truck Simulator".into());
    let vfs = Arc::new(Vfs::open(Path::new(&game))?);
    let jobs = Jobs::new(0);
    let nav_path = wts_nav::cache::path_for(Path::new(&game))?;
    let graph = wts_nav::cache::load_or_build(&vfs, &jobs, &nav_path)?;
    let fsites = sites::load(&vfs, &jobs, "usa", &nav_path)?;
    let lane = |e: u32| {
        let ed = &graph.edges[e as usize];
        format!("edge {e} item {:#x} {} flags {:#x}", graph.items[ed.item as usize].uid, if ed.curve_flags != 0 { "prefab curve" } else { "road" }, ed.flags)
    };
    for want in std::env::var("OTS_SIM_YARDS").unwrap_or_default().split(',').filter(|s| !s.is_empty()) {
        let (company, city) = want.split_once('@').unwrap_or((want, ""));
        for site in fsites.iter().filter(|s| s.company == company && (city.is_empty() || s.city == city)) {
            println!("\n=== {}@{} item node at {:.1}, {:.1}, {:.1}", site.company, site.city, site.position[0], site.position[1], site.position[2]);
            // The company item's prefab and that prefab's nodes: where a road joins it is the yard's gate.
            let index = wts_world::map::MapIndex::open(&vfs, "usa");
            let (sx, sz) = ((site.position[0] / 4000.0).floor() as i32, (site.position[2] / 4000.0).floor() as i32);
            let near: Vec<&wts_world::map::SectorName> = index.sectors.iter().filter(|s| (s.x - sx).abs() <= 1 && (s.z - sz).abs() <= 1).collect();
            let loaded = wts_world::map::load(&vfs, &jobs, "usa", &near)?;
            for item in &loaded.items {
                let wts_formats::map::ItemData::Company(c) = &item.data else { continue };
                let Some(cp) = loaded.node_pos(c.node_uid) else { continue };
                if c.company.to_string() != site.company || (cp[0] - site.position[0]).hypot(cp[2] - site.position[2]) > 1.0 {
                    continue;
                }
                let Some(pf) = loaded.items.iter().find(|i| i.header.uid == c.prefab_uid) else {
                    println!("  prefab {:#x} not in the loaded sectors", c.prefab_uid);
                    continue;
                };
                let wts_formats::map::ItemData::Prefab(p) = &pf.data else { continue };
                println!("  prefab {:#x} model {} with {} nodes", c.prefab_uid, p.head.model, p.head.node_uids.len());
                for (k, uid) in p.head.node_uids.iter().enumerate() {
                    let Some(n) = loaded.node(*uid) else { continue };
                    let at = wts_formats::map::kdop::node_position(n);
                    let other = if n.forward_item_uid == c.prefab_uid { n.backward_item_uid } else { n.forward_item_uid };
                    let hit = graph.nearest_with(at, 1.0, wts_nav::eflag::FROM_MAIN);
                    println!(
                        "    node {k} at {:.1}, {:.1}, {:.1}: joins item {other:#x}; nearest lane {}",
                        at[0],
                        at[1],
                        at[2],
                        hit.map_or("none".into(), |h| format!("at {:.1}, {:.1}, {:.1} m off, {}", h.position[0], h.position[2], h.distance, lane(h.edge)))
                    );
                }
            }
            if let Some((hit, i)) = offers::arrive(&graph, site) {
                println!("  arrive: place {i:?}, lane at {:.1}, {:.1}, {:.1}, {:.1} m off; {}", hit.position[0], hit.position[1], hit.position[2], hit.distance, lane(hit.edge));
            }
            for (i, s) in site.spots.iter().enumerate().filter(|(_, s)| offers::is_unload(s)) {
                println!("  place {i} {} group {} at {:.1}, {:.1}, {:.1} axis {:.2}, {:.2}", s.name(), s.group(), s.position[0], s.position[1], s.position[2], s.axis()[0], s.axis()[1]);
                for m in [-offers::APPROACH_M, 0.0, offers::APPROACH_M] {
                    let p = [s.position[0] + s.axis()[0] * m, s.position[1], s.position[2] + s.axis()[1] * m];
                    if let Some(h) = graph.nearest_with(p, 1.0, wts_nav::eflag::FROM_MAIN) {
                        println!("    {m:+5.0} m on the axis: lane at {:.1}, {:.1}, {:.1}, {:.1} m off; {}", h.position[0], h.position[1], h.position[2], h.distance, lane(h.edge));
                    }
                }
                for e in 0..graph.edges.len() as u32 {
                    if graph.edges[e as usize].curve_flags == 0 {
                        continue;
                    }
                    let n = graph.edges[e as usize].point_count as usize;
                    let near = (0..n).map(|k| graph.point(e, k)).map(|q| (q[0] - s.position[0]).hypot(q[2] - s.position[2])).fold(f64::INFINITY, f64::min);
                    if near < 60.0 {
                        let (a, b) = (graph.point(e, 0), graph.point(e, n - 1));
                        println!("    curve within {near:4.1} m: {:.1}, {:.1} -> {:.1}, {:.1}; {}", a[0], a[2], b[0], b[2], lane(e));
                    }
                }
            }
        }
    }
    jobs.shutdown();
    Ok(())
}

/// `OTS_SIM_SEEDS="1,2,3"`: the Barstow offer list of each seed, one line an offer, for the matrix in
/// `docs/slice-matrix.md`. Rows with the same yards, trailer and cargo drive the same way.
#[test]
#[ignore]
fn offer_list_env() -> anyhow::Result<()> {
    let game = std::env::var("WTS_GAME").unwrap_or_else(|_| "F:/Steam/steamapps/common/American Truck Simulator".into());
    let vfs = Arc::new(Vfs::open(Path::new(&game))?);
    let jobs = Jobs::new(0);
    let nav_path = wts_nav::cache::path_for(Path::new(&game))?;
    let graph = wts_nav::cache::load_or_build(&vfs, &jobs, &nav_path)?;
    let fdefs = Defs::load(&vfs);
    let fsites = sites::load(&vfs, &jobs, "usa", &nav_path)?;
    for seed in std::env::var("OTS_SIM_SEEDS").unwrap_or_else(|_| "1".into()).split(',').filter_map(|s| s.trim().parse::<u64>().ok()) {
        for (i, o) in offers::offers(&fdefs, &fsites, &graph, &jobs, "barstow", seed, 20.0).iter().enumerate() {
            let (s, d) = (&fsites[o.source], &fsites[o.dest]);
            println!("OFFER|{seed}|{}|{}@{}|{}@{}|{}|{}|{:.1}|{}|{}|{}", i + 1, s.company, s.city, d.company, d.city, o.cargo, fdefs.trailers[o.trailer].name, o.road_m / 1000.0, o.drawn, o.source, o.dest);
        }
    }
    jobs.shutdown();
    Ok(())
}

/// `OTS_SIM_LINE="x0,z0,x1,z1,y;..."`: the drive ground under a line, a sample every half metre on the
/// line and 1.2 m to each side: the height a ray from `y + 15` straight down meets first.
#[test]
#[ignore]
fn ground_line_env() -> anyhow::Result<()> {
    let game = std::env::var("WTS_GAME").unwrap_or_else(|_| "F:/Steam/steamapps/common/American Truck Simulator".into());
    let vfs = Arc::new(Vfs::open(Path::new(&game))?);
    let jobs = Jobs::new(0);
    let defs = Arc::new(WorldDefs::load(&vfs));
    let cache = std::env::var("OTS_SIM_CACHE").expect("OTS_SIM_CACHE");
    let store_index = &wts_cook::all::cache_dir().join("index.wtsi");
    let builder = SectorBuilder::new(vfs.clone(), defs, store_index, &jobs, "usa", Path::new(&cache))?;
    let store = Arc::new(wts_cook::open(store_index)?);
    for spec in std::env::var("OTS_SIM_LINE").unwrap_or_default().split(';').filter(|s| !s.is_empty()) {
        let v: Vec<f64> = spec.split(',').map(|x| x.trim().parse().expect("number")).collect();
        let mut ground = CollisionWorld::new();
        ground.set_known(builder.sectors());
        let ids: Vec<SectorId> = ground.missing([v[0], v[4], v[1]]).collect();
        let mut floors = Vec::new();
        for id in ids {
            let pkg = Arc::new(builder.build(id)?);
            floors.push(Arc::new(wts_world::collide::build(&pkg, &vfs, &store)));
            ground.submit(&jobs, id, Some(store.clone()), move || Ok(pkg));
        }
        while ground.pending() > 0 {
            ground.poll();
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let view = ground.view([v[0], v[4], v[1]]).expect("view");
        let with = view.with_floors(floors.iter());
        let len = (v[2] - v[0]).hypot(v[3] - v[1]);
        let (dx, dz) = ((v[2] - v[0]) / len, (v[3] - v[1]) / len);
        println!("\n=== ground from {:.1}, {:.1} to {:.1}, {:.1} (left 1.2 m, centre, right 1.2 m)", v[0], v[1], v[2], v[3]);
        for k in 0..=(len * 2.0) as usize {
            let s = k as f64 * 0.5;
            let h = [(-1.2, &view), (0.0, &view), (1.2, &view), (-1.2, &with), (0.0, &with), (1.2, &with)].map(|(side, view)| {
                let (x, z) = (v[0] + dx * s + dz * side, v[1] + dz * s - dx * side);
                view.cast([x, v[4] + 15.0, z], [0.0, -1.0, 0.0], 60.0).map_or(f64::NAN, |hit| v[4] + 15.0 - f64::from(hit.distance))
            });
            println!("  {s:5.1} m  x {:9.1} z {:8.1}   {:7.2} {:7.2} {:7.2}  floors {:7.2} {:7.2} {:7.2}", v[0] + dx * s, v[1] + dz * s, h[0], h[1], h[2], h[3], h[4], h[5]);
        }
    }
    jobs.shutdown();
    Ok(())
}

/// `OTS_SIM_DRIVE="x,z,hx,hz,mph;..."`: the truck alone starts at each point facing (hx, hz) and
/// drives straight at `mph` for 20 s. It prints where it stops, its lowest height and the contacts.
/// For walls the obstacle set must hold, e.g. Bitumen's depot building
/// (`-95838,13112,-1,0,10`; stock stops at x -95852.4, spec item-collision-and-curves 9.3).
#[test]
#[ignore]
fn drive_at_env() -> anyhow::Result<()> {
    let game = std::env::var("WTS_GAME").unwrap_or_else(|_| "F:/Steam/steamapps/common/American Truck Simulator".into());
    let vfs = Arc::new(Vfs::open(Path::new(&game))?);
    let jobs = Jobs::new(0);
    let defs = Arc::new(WorldDefs::load(&vfs));
    let store_index = &wts_cook::all::cache_dir().join("index.wtsi");
    let sector_cache = std::env::var("OTS_SIM_CACHE").unwrap_or_else(|_| "A:/dev/wts-targets/gemini-jobs-second-yard/sector-cache".into());
    let sector_cache = Path::new(&sector_cache);
    let builder = SectorBuilder::new(vfs.clone(), defs.clone(), store_index, &jobs, "usa", sector_cache)?;
    let obstacles = Streamer::start(builder, vfs.clone(), Arc::new(wts_cook::Store::open(store_index)?));
    let builder_ground = SectorBuilder::new(vfs.clone(), defs, store_index, &jobs, "usa", sector_cache)?;
    let store = Arc::new(wts_cook::open(store_index)?);
    let spec = TruckSpec::load(&vfs, &TruckChoice { truck: "kenworth.w900", chassis: Some("6x4_mid"), engine: Some("isx15_550"), transmission: Some("18_speed_retarder") })?;
    let dt = 1.0 / f64::from(TICK_HZ);
    for run in std::env::var("OTS_SIM_DRIVE").unwrap_or_default().split(';').filter(|s| !s.trim().is_empty()) {
        let v: Vec<f64> = run.split(',').map(|s| s.trim().parse().unwrap_or(0.0)).collect();
        anyhow::ensure!(v.len() == 5, "OTS_SIM_DRIVE wants x,z,hx,hz,mph: {run}");
        let (start, heading, mph) = ([v[0], 0.0, v[1]], [v[2], v[3]], v[4]);
        let mut ground = CollisionWorld::new();
        ground.set_known(builder_ground.sectors());
        for id in ground.missing(start).collect::<Vec<SectorId>>() {
            if let Ok(pkg) = builder_ground.build(id) {
                let pkg = Arc::new(pkg);
                ground.submit(&jobs, id, Some(store.clone()), move || Ok(pkg));
            }
        }
        while ground.pending() > 0 {
            ground.poll();
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let view0 = ground.view(start).expect("ground view");
        let y0 = standing_height(&view0, start, heading).unwrap_or(30.0);
        let mut truck = Truck::new(spec.clone(), Tuning::default(), [start[0], y0, start[2]], heading);
        truck.set_steering_mode(SteeringMode::Absolute);
        let mut report = ContactReport::default();
        let mut last = truck.tick(Default::default(), &view0);
        let (mut low, mut first_touch) = (f64::MAX, None);
        println!("\n=== drive from {:.1}, {:.1}, {:.1} facing {:+.2}, {:+.2} at {mph} mph", start[0], y0, start[2], heading[0], heading[1]);
        for step in 0..(20.0 / dt) as usize {
            let t = step as f64 * dt;
            let Some(view) = ground.view(truck.position()) else { break };
            let obs = obstacles.view_complete(truck.position());
            let speed = f64::from(last.speed) * MPH;
            let c = wts_input::Controls { throttle: if speed < mph { 0.6 } else { 0.0 }, gear_up: last.gear == 0 && step % 30 == 0, ..Default::default() };
            last = truck.tick_with_obstacles(c, &view, &obs, &ContactTuning::default(), &mut report);
            low = low.min(last.position[1]);
            if report.last_contacts > 0 && first_touch.is_none() {
                first_touch = Some((t, last.position));
                println!("  first touch at t {t:.2} s: x {:.2}, y {:.2}, z {:.2}, {:.1} mph", last.position[0], last.position[1], last.position[2], speed);
                // What is there: obstacle triangles within 6 m, by kind, with their box.
                for s in obs.sectors() {
                    let o = s.origin;
                    let c = glam::Vec3::new((last.position[0] - o[0]) as f32, (last.position[1] - o[1]) as f32, (last.position[2] - o[2]) as f32);
                    let mut by: std::collections::BTreeMap<String, (usize, glam::Vec3, glam::Vec3)> = Default::default();
                    s.query(c - glam::Vec3::splat(6.0), c + glam::Vec3::splat(6.0), &mut |k, tri| {
                        let e = by.entry(format!("{k:?}")).or_insert((0, glam::Vec3::MAX, glam::Vec3::MIN));
                        e.0 += 1;
                        for p in tri {
                            e.1 = e.1.min(p);
                            e.2 = e.2.max(p);
                        }
                    });
                    for (k, (n, lo, hi)) in by {
                        println!("    {k}: {n} triangles, x {:.1}..{:.1}, y {:.2}..{:.2}, z {:.1}..{:.1}", f64::from(lo.x) + o[0], f64::from(hi.x) + o[0], f64::from(lo.y) + o[1], f64::from(hi.y) + o[1], f64::from(lo.z) + o[2], f64::from(hi.z) + o[2]);
                    }
                }
            }
            if step % (TICK_HZ as usize * 2) == 0 {
                println!("  t {t:5.1} s  pos ({:.2}, {:.2}, {:.2})  {:.1} mph  gear {}  contacts {}", last.position[0], last.position[1], last.position[2], speed, last.gear, report.last_contacts);
            }
        }
        println!("  end: x {:.2}, y {:.2}, z {:.2}; lowest y {low:.2} (start {y0:.2}); touched: {}", last.position[0], last.position[1], last.position[2], first_touch.is_some());
    }
    jobs.shutdown();
    Ok(())
}

/// `OTS_SIM_COLL="x,z,r;..."`: every placed model whose `coll` part (spec item-collision-and-curves 9)
/// has a triangle within `r` m of each point (in x and z), with how many, their height span and how many
/// face up (ground) or stand (walls). Ground height under the point from the drive ground, for comparison.
#[test]
#[ignore]
fn coll_near_env() {
    let game = std::env::var("WTS_GAME").unwrap_or_else(|_| "F:/Steam/steamapps/common/American Truck Simulator".into());
    let vfs = Arc::new(Vfs::open(Path::new(&game)).unwrap());
    let jobs = Jobs::new(0);
    let defs = Arc::new(WorldDefs::load(&vfs));
    let cache = std::env::var("OTS_SIM_CACHE").expect("OTS_SIM_CACHE");
    let builder = SectorBuilder::new(vfs.clone(), defs, &wts_cook::all::cache_dir().join("index.wtsi"), &jobs, "usa", Path::new(&cache)).unwrap();
    let mut meshes: std::collections::HashMap<String, (Vec<[f32; 3]>, Vec<[u32; 3]>)> = Default::default();
    for spec in std::env::var("OTS_SIM_COLL").unwrap_or_default().split(';').filter(|s| !s.is_empty()) {
        let v: Vec<f64> = spec.split(',').map(|x| x.trim().parse().expect("number")).collect();
        let pkg = builder.build(SectorId::new((v[0] / 4000.0).floor() as i32, (v[1] / 4000.0).floor() as i32)).unwrap();
        println!("\n=== coll triangles within {} m of {:.1}, {:.1}", v[2], v[0], v[1]);
        let mut seen = std::collections::BTreeSet::new();
        for d in &pkg.draws {
            if (d.mesh as usize) >= pkg.models.len() || !seen.insert((d.mesh, d.instance)) {
                continue;
            }
            let path = &pkg.models[d.mesh as usize];
            let (pts, tris) = meshes
                .entry(path.clone())
                .or_insert_with(|| vfs.read(&format!("{}.pmg", path.trim_end_matches(".pmd"))).ok().and_then(|b| wts_formats::model::collision_mesh(&b, &|_| true).ok()).unwrap_or_default());
            if tris.is_empty() {
                continue;
            }
            let inst = &pkg.instances[d.instance as usize];
            let at = pkg.world(inst);
            let b = glam::Mat3::from_cols_array_2d(&inst.basis);
            let w = |i: u32| at + (b * glam::Vec3::from(pts[i as usize])).as_dvec3();
            let (mut n, mut up, mut lo, mut hi) = (0, 0, f64::MAX, f64::MIN);
            for t in tris.iter() {
                let [a, bb, c] = t.map(w);
                let (mn, mx) = (a.min(bb).min(c), a.max(bb).max(c));
                if mn.x > v[0] + v[2] || mx.x < v[0] - v[2] || mn.z > v[1] + v[2] || mx.z < v[1] - v[2] {
                    continue;
                }
                n += 1;
                let nrm = (bb - a).cross(c - a);
                if nrm.y.abs() > 0.7 * nrm.length() {
                    up += 1;
                }
                if std::env::var_os("OTS_SIM_COLL_TRIS").is_some() {
                    println!("    tri ({:.1}, {:.2}, {:.1}) ({:.1}, {:.2}, {:.1}) ({:.1}, {:.2}, {:.1}) normal {:+.2}, {:+.2}, {:+.2} in {path}", a.x, a.y, a.z, bb.x, bb.y, bb.z, c.x, c.y, c.z, nrm.x / nrm.length(), nrm.y / nrm.length(), nrm.z / nrm.length());
                }
                (lo, hi) = (lo.min(mn.y), hi.max(mx.y));
            }
            if n > 0 {
                println!("  {path} at {:.1}, {:.1}, {:.1}: {n} triangles ({up} face up), heights {lo:.2}..{hi:.2}", at.x, at.y, at.z);
                if std::env::var_os("OTS_SIM_COLL_VIS").is_some()
                    && let Ok(m) = wts_formats::model::Model::load(&vfs, path) {
                        let drawn: std::collections::BTreeSet<u32> = pkg.draws.iter().filter(|e| e.mesh == d.mesh && e.instance == d.instance).map(|e| e.submesh).collect();
                        println!("    drawn submeshes {drawn:?}; scale/basis {:?}", inst.basis);
                        for (k, pc) in m.pieces.iter().enumerate() {
                            let (mut lo, mut hi) = (glam::DVec3::MAX, glam::DVec3::MIN);
                            for p in &pc.positions {
                                let q = at + (b * glam::Vec3::from(*p)).as_dvec3();
                                (lo, hi) = (lo.min(q), hi.max(q));
                            }
                            println!("    visible piece {k} part {} {}: x {:.1}..{:.1} y {:.1}..{:.1} z {:.1}..{:.1}", pc.part, wts_formats::token_text(m.part_names[pc.part]), lo.x, hi.x, lo.y, hi.y, lo.z, hi.z);
                        }
                    }
            }
        }
    }
    jobs.shutdown();
}

/// `OTS_KM_PAIRS=file`: lines `source city target city km ferry_time` (the offers of a stock save)
/// against our yard km table (job-offers.md 3.10, `wts_freight::market_km`): how many agree, and the worst.
#[test]
#[ignore]
fn km_pairs_env() -> anyhow::Result<()> {
    let game = std::env::var("WTS_GAME").unwrap_or_else(|_| "F:/Steam/steamapps/common/American Truck Simulator".into());
    let vfs = Arc::new(Vfs::open(Path::new(&game))?);
    let jobs = Jobs::new(0);
    let nav_path = wts_nav::cache::path_for(Path::new(&game))?;
    let graph = wts_nav::cache::load_or_build(&vfs, &jobs, &nav_path)?;
    let fsites = sites::load(&vfs, &jobs, "usa", &nav_path)?;
    let t0 = std::time::Instant::now();
    let cost = wts_freight::mode0::costs(&graph, &wts_freight::mode0::Limits::load(&vfs), &wts_freight::mode0::lane_classes(&vfs), &wts_freight::mode0::Params::default());
    let gps = wts_freight::route::gps_graph(&vfs, &jobs).expect("gps graph");
    let table = if std::env::var_os("OTS_KM_FRESH").is_some() { wts_freight::market_km::build_gps(&gps, &fsites, &jobs) } else { wts_freight::market_km::load_or_build_gps(&gps, &fsites, &jobs, &nav_path.with_extension("yardkmg"))? };
    println!("yard km table: {} yards in {:.1} s", table.n, t0.elapsed().as_secs_f64());
    // OTS_KM_TRACE="company city company city": the items of our cheapest way, one line an item.
    if let Ok(spec) = std::env::var("OTS_KM_TRACE") {
        let w: Vec<&str> = spec.split_whitespace().collect();
        let find = |c: &str, t: &str| fsites.iter().find(|s| s.company == c && s.city == t);
        if let (Some(a), Some(b)) = (find(w[0], w[1]), find(w[2], w[3])) {
            use wts_freight::market_km as mk;
            let (from, to) = (mk::snap(&graph, a).unwrap(), mk::snap(&graph, b).unwrap());
            let (lv, ar) = (mk::Leaving::new(&graph, 0), mk::Leaving::new(&graph, 1));
            let path = mk::path_between(&graph, &cost, &lv, &ar, from, to);
            let (mut sum_d, mut sum_l, mut last) = (0f64, 0f64, u32::MAX);
            for &e in &path {
                let x = &graph.edges[e as usize];
                let (c, d) = cost[e as usize];
                let l = graph.curve_len.get(e as usize).copied().unwrap_or(x.length);
                sum_d += f64::from(d);
                sum_l += f64::from(l);
                let p = graph.point(e, 0);
                let f = x.flags;
                let tags: String = [(wts_nav::eflag::SLOW_TIME, 'S'), (wts_nav::eflag::IN_CITY, 'C'), (wts_nav::eflag::ROUNDABOUT, 'R'), (wts_nav::eflag::MAIN, 'M')].iter().map(|&(b, ch)| if f & b != 0 { ch } else { '.' }).collect();
                let it = &graph.items[x.item as usize];
                if x.item != last || x.kind == 1 {
                    println!("  item {:6} uid {:016x} k{} {tags} L {l:8.1} D {d:8.1} cost {c:8.1} spd {:3} at {:.0},{:.0}  sum D {:.1} km L {:.1} km ev sem {} rule {} cf {:#x}", x.item, it.uid, x.kind, x.speed_kph, p[0], p[2], sum_d / 1000.0, sum_l / 1000.0, x.semaphore, if x.traffic_rule == u16::MAX { "-" } else { graph.name(u32::from(x.traffic_rule)) }, x.curve_flags);
                }
                last = x.item;
            }
            println!("trace {spec}: {} lanes, D {:.1} km, L {:.1} km", path.len(), sum_d / 1000.0, sum_l / 1000.0);
        }
    }
    let snapped: Vec<f64> = fsites
        .iter()
        .filter_map(|s| wts_freight::market_km::snap(&graph, s).map(|n| graph.snap_nodes[n as usize]).map(|q| (0..3).map(|i| (q[i] - s.position[i]).powi(2)).sum::<f64>().sqrt()))
        .collect();
    {
        use wts_nav::eflag;
        let leaving = wts_freight::market_km::Leaving::new(&graph, 0);
        let (mut none, mut main, mut sample) = (0, 0, 0);
        for s in &fsites {
            let Some(n) = wts_freight::market_km::snap(&graph, s) else { continue };
            let lanes = leaving.of(n);
            let open: Vec<&u32> = lanes.iter().filter(|&&e| graph.edges[e as usize].flags & (eflag::HIDDEN | eflag::TRUCK_CLOSED) == 0).collect();
            none += usize::from(open.is_empty());
            main += usize::from(open.iter().any(|&&e| graph.edges[e as usize].flags & eflag::MAIN != 0));
            if sample < 6 {
                sample += 1;
                let q = graph.snap_nodes[n as usize];
                let desc: Vec<String> = lanes.iter().map(|&e| { let x = &graph.edges[e as usize]; format!("{}k{}f{:#x}", e, x.kind, x.flags) }).collect();
                println!("  snap {}@{} at {:.1},{:.1} (company {:.1},{:.1}): leaving {desc:?}", s.company, s.city, q[0], q[2], s.position[0], s.position[2]);
            }
        }
        println!("snapped yards with no open lane out {none}, with a MAIN lane out {main}");
    }
    let with_exit = fsites.iter().filter(|s| s.prefab != 0 && graph.exits.binary_search_by_key(&s.prefab, |x| x.prefab).is_ok()).count();
    println!("exit points {}; yards whose prefab has one {with_exit} of {}", graph.exits.len(), fsites.len());
    let item_uids: std::collections::HashSet<u64> = graph.items.iter().map(|i| i.uid).collect();
    let no_prefab = fsites.iter().filter(|s| s.prefab == 0).count();
    let not_item = fsites.iter().filter(|s| s.prefab != 0 && !item_uids.contains(&s.prefab)).count();
    println!("  yards with no prefab uid {no_prefab}, prefab not a graph item {not_item}");
    for s in fsites.iter().filter(|s| graph.exits.binary_search_by_key(&s.prefab, |x| x.prefab).is_err()).take(4) {
        println!("  no exit: {}@{} prefab {:#x}", s.company, s.city, s.prefab);
    }
    let mut sorted = snapped.clone();
    sorted.sort_by(f64::total_cmp);
    println!("snap nodes {}; yards snapped {} of {}, distance median {:.1} m, 90% {:.1} m", graph.snap_nodes.len(), sorted.len(), fsites.len(), sorted.get(sorted.len() / 2).copied().unwrap_or(0.0), sorted.get(sorted.len() * 9 / 10).copied().unwrap_or(0.0));
    let at: std::collections::HashMap<(&str, &str), usize> = fsites.iter().enumerate().map(|(i, s)| ((s.company.as_str(), s.city.as_str()), i)).collect();
    let text = std::fs::read_to_string(std::env::var("OTS_KM_PAIRS")?)?;
    let (mut same, mut one, mut n, mut missing) = (0, 0, 0, 0);
    let mut worst: Vec<(i64, String)> = Vec::new();
    let mut ratios: Vec<f64> = Vec::new();
    for l in text.lines() {
        let f: Vec<&str> = l.split_whitespace().collect();
        if f.len() < 6 || f[5] != "0" {
            continue;
        }
        let (Some(&a), Some(&b)) = (at.get(&(f[0], f[1])), at.get(&(f[2], f[3]))) else {
            missing += 1;
            continue;
        };
        let want: i64 = f[4].parse()?;
        let Some(ours) = table.get(a, b) else {
            missing += 1;
            if missing <= 12 {
                println!("  no road: {l}");
            }
            continue;
        };
        n += 1;
        let d = i64::from(ours) - want;
        same += usize::from(d == 0);
        one += usize::from(d.abs() == 1);
        ratios.push(f64::from(ours) / want as f64);
        worst.push((d, l.to_string()));
    }
    worst.sort_by_key(|w| -w.0.abs());
    ratios.sort_by(f64::total_cmp);
    println!("pairs {n} (no yard or no road {missing}): same km {same}, off by one {one}; ours/stock median {:.3}, 10% {:.3}, 90% {:.3}", ratios[n / 2], ratios[n / 10], ratios[n * 9 / 10]);
    let (short, long) = (worst.iter().filter(|w| w.0 <= -2).count(), worst.iter().filter(|w| w.0 >= 2).count());
    println!("ours shorter by 2+ km {short}, longer by 2+ km {long}");
    for (d, l) in worst.iter().take(15) {
        println!("  {d:+} km: {l}");
    }
    if let Ok(out) = std::env::var("OTS_KM_OUT") {
        std::fs::write(out, worst.iter().map(|(d, l)| format!("{d} {l}\n")).collect::<String>())?;
    }
    jobs.shutdown();
    Ok(())
}

/// `OTS_STOCK_CITY=barstow OTS_STOCK_SEED=1`: `stock_jobs::stock_offers` of that city, one line an offer.
#[test]
#[ignore]
fn stock_offers_env() -> anyhow::Result<()> {
    let game = std::env::var("WTS_GAME").unwrap_or_else(|_| "F:/Steam/steamapps/common/American Truck Simulator".into());
    let city = std::env::var("OTS_STOCK_CITY").unwrap_or_else(|_| "barstow".into());
    let seed: u64 = std::env::var("OTS_STOCK_SEED").ok().and_then(|s| s.parse().ok()).unwrap_or(1);
    let vfs = Arc::new(Vfs::open(Path::new(&game))?);
    let jobs = Jobs::new(0);
    let nav_path = wts_nav::cache::path_for(Path::new(&game))?;
    let graph = wts_nav::cache::load_or_build(&vfs, &jobs, &nav_path)?;
    let fdefs = Defs::load(&vfs);
    let fsites = sites::load(&vfs, &jobs, "usa", &nav_path)?;
    let list = super::stock_jobs::stock_offers(&vfs, &jobs, &graph, &fdefs, &fsites, &nav_path, &city, seed)?;
    println!("STOCK {city} seed {seed}: {} offers", list.len());
    for (i, (o, line, _)) in list.iter().enumerate() {
        println!("STOCK|{}|quick pay {:.0}|{line}", i + 1, o.pay);
    }
    jobs.shutdown();
    Ok(())
}


/// `StockMarket` slots of `OTS_STOCK_CITY` (default barstow): each row names its real company and
/// slot; taking the first row empties that slot, and the market refills it at the same minute.
#[test]
#[ignore]
fn stock_slots_env() -> anyhow::Result<()> {
    let game = std::env::var("WTS_GAME").unwrap_or_else(|_| "F:/Steam/steamapps/common/American Truck Simulator".into());
    let city = std::env::var("OTS_STOCK_CITY").unwrap_or_else(|_| "barstow".into());
    let vfs = Arc::new(Vfs::open(Path::new(&game))?);
    let jobs = Jobs::new(0);
    let nav_path = wts_nav::cache::path_for(Path::new(&game))?;
    let graph = wts_nav::cache::load_or_build(&vfs, &jobs, &nav_path)?;
    let fdefs = Defs::load(&vfs);
    let fsites = sites::load(&vfs, &jobs, "usa", &nav_path)?;
    let mut s = super::stock_jobs::StockMarket::new_career(&vfs, &jobs, &graph, &fdefs, &fsites, &nav_path, 1)?;
    let rows = s.quick_jobs(&graph, &fsites, std::slice::from_ref(&city));
    for r in &rows {
        assert_eq!(s.market.slots[r.company][r.slot].offer.as_ref(), Some(&r.offer));
        println!("SLOT|company.volatile.{}|slot {}|{}", r.company_id, r.slot, r.line);
    }
    let r = rows.first().expect("offers in the city");
    let taken = s.take(r.company, r.slot);
    assert_eq!(taken.as_ref(), Some(&r.offer));
    assert!(s.market.slots[r.company][r.slot].offer.is_none());
    let (company, slot) = (r.company, r.slot);
    // The take adds no event: the slot refills at its old expiry (economy-complete B 2.4).
    s.advance(s.market.slots[company][slot].due);
    println!("SLOT after its expiry: {}", if s.market.slots[company][slot].offer.is_some() { "refilled" } else { "empty (no-cargo draw)" });
    jobs.shutdown();
    Ok(())
}

/// `StockMarket::from_save` on a stock save (`OTS_STOCK_SAVE`, default run/offer-saves/s1.sii) and
/// `OTS_STOCK_CITY` (default barstow): every row is the save's own slot (target, cargo, expiry and
/// slot index of that company's `job_offer[]`), every live save offer of the city is listed or named
/// in `save_misses`; prints the mode-0 speed lookup report.
#[test]
#[ignore]
fn stock_save_slots_env() -> anyhow::Result<()> {
    let game = std::env::var("WTS_GAME").unwrap_or_else(|_| "F:/Steam/steamapps/common/American Truck Simulator".into());
    let city = std::env::var("OTS_STOCK_CITY").unwrap_or_else(|_| "barstow".into());
    let save_path = std::env::var("OTS_STOCK_SAVE").unwrap_or_else(|_| concat!(env!("CARGO_MANIFEST_DIR"), "/../../run/offer-saves/s1.sii").into());
    let vfs = Arc::new(Vfs::open(Path::new(&game))?);
    let jobs = Jobs::new(0);
    let nav_path = wts_nav::cache::path_for(Path::new(&game))?;
    let graph = wts_nav::cache::load_or_build(&vfs, &jobs, &nav_path)?;
    let fdefs = Defs::load(&vfs);
    let fsites = sites::load(&vfs, &jobs, "usa", &nav_path)?;
    let limits = wts_freight::mode0::Limits::load(&vfs);
    println!("{}", wts_freight::mode0::lookup_report(&graph, &limits, &wts_freight::mode0::lane_classes(&vfs)));
    let save = wts_save::profile::load_game_file(Path::new(&save_path)).map_err(|e| anyhow::anyhow!("{e}"))?;
    let s = super::stock_jobs::StockMarket::from_save(&vfs, &jobs, &graph, &fdefs, &fsites, &nav_path, &save, 1, Default::default())?;
    println!("SAVE now {} visited {} misses {}", s.market.now, s.market.visited_cities, s.save_misses.len());
    let frac = s.save_misses.iter().filter(|m| m.contains("frac_tank")).count();
    println!("SAVE misses with a frac_tank trailer (not in Defs::trailers): {frac}");
    for m in s.save_misses.iter().filter(|m| !m.contains("frac_tank")) {
        println!("  miss {m}");
    }
    let rows = s.quick_jobs(&graph, &fsites, std::slice::from_ref(&city));
    for r in &rows {
        let cb = save.block_of(&wts_save::text::parse_id(&format!("company.volatile.{}", r.company_id)).unwrap()).unwrap();
        let ob = save.block_of(&save.ids(cb, "job_offer").unwrap()[r.slot]).unwrap();
        assert_eq!(save.text(ob, "target").unwrap(), wts_freight::market::company_id(&s.companies[r.offer.target]), "{}", r.line);
        assert_eq!(save.int(ob, "expiration_time").unwrap() as u32, r.offer.expiry, "{}", r.line);
        assert_eq!(save.text(ob, "cargo").unwrap(), format!("cargo.{}", s.cargoes[r.offer.cargo].token), "{}", r.line);
        println!("SLOT|company.volatile.{}|slot {}|{}", r.company_id, r.slot, r.line);
    }
    // Every live offer of the city's companies in the save is a row (or a miss, or has no drive).
    let mut live = 0;
    for c in s.companies.iter().enumerate().filter(|(c, co)| co.city == city && s.market.state[*c] != 2).map(|(c, _)| c) {
        live += s.market.slots[c].iter().filter(|sl| sl.offer.as_ref().is_some_and(|o| o.expiry > s.market.now && s.market.state[o.target] != 2)).count();
    }
    println!("SAVE {city}: {} rows of {live} live slots", rows.len());
    assert!(!rows.is_empty() && rows.len() <= live);
    jobs.shutdown();
    Ok(())
}

/// A stock save's Quick Job offer, listed, taken and saved: every field of the saved `job_offer_data`
/// slot equals the listed row, the take's `player_job` and trailer and truck, and the slot is cleared
/// in place (save-job-take.md 5.1). `OTS_STOCK_SAVE` (default run/offer-saves/s1.sii), `OTS_STOCK_CITY`
/// (default barstow), `WTS_GAME`. Prints one `CMP|` line per field for the comparison table.
#[test]
#[ignore]
fn stock_save_offer_round_trip_env() -> anyhow::Result<()> {
    let game_dir = std::env::var("WTS_GAME").unwrap_or_else(|_| "F:/Steam/steamapps/common/American Truck Simulator".into());
    let city = std::env::var("OTS_STOCK_CITY").unwrap_or_else(|_| "barstow".into());
    let save_path = std::env::var("OTS_STOCK_SAVE").unwrap_or_else(|_| concat!(env!("CARGO_MANIFEST_DIR"), "/../../run/offer-saves/s1.sii").into());
    let vfs = Arc::new(Vfs::open(Path::new(&game_dir))?);
    let jobs = Jobs::new(0);
    let nav_path = wts_nav::cache::path_for(Path::new(&game_dir))?;
    let graph = wts_nav::cache::load_or_build(&vfs, &jobs, &nav_path)?;
    let fdefs = Defs::load(&vfs);
    let fsites = sites::load(&vfs, &jobs, "usa", &nav_path)?;
    let load = || wts_save::profile::load_game_file(Path::new(&save_path)).map_err(|e| anyhow::anyhow!("{e}"));
    let save = load()?;
    let s = super::stock_jobs::StockMarket::from_save(&vfs, &jobs, &graph, &fdefs, &fsites, &nav_path, &save, 1, Default::default())?;
    let rows = s.quick_jobs(&graph, &fsites, std::slice::from_ref(&city));
    assert!(!rows.is_empty(), "no listed offers in {city}");
    let err = |e: wts_save::game::Error| anyhow::anyhow!("{e}");
    let mut taken_any = 0;
    for r in rows.iter().take(3) {
        let cb = save.block_of(&wts_save::text::parse_id(&format!("company.volatile.{}", r.company_id)).unwrap()).map_err(err)?;
        let ob = save.block_of(&save.ids(cb, "job_offer").map_err(err)?[r.slot]).map_err(err)?;
        // The saved slot, before the take.
        let slot = |f: &'static str| save.text(ob, f).unwrap_or_default();
        let num = |f: &'static str| save.int(ob, f).unwrap_or(0);
        let (s_cargo, s_target, s_tdef, s_truck) = (slot("cargo"), slot("target"), slot("trailer_definition"), slot("company_truck"));
        let (s_km, s_units, s_ferry_t, s_ferry_p, s_urg, s_exp) = (num("shortest_distance_km"), num("units_count"), num("ferry_time"), num("ferry_price"), num("urgency"), num("expiration_time"));
        // The menu row (what job_menu lists).
        let row = &r.row;
        let menu = (format!("cargo.{}", row.cargo), format!("{}.{}", fsites[row.dest].company, fsites[row.dest].city), fdefs.trailers[row.trailer].name.clone());
        assert_eq!(s_cargo, menu.0, "cargo {}", r.line);
        assert_eq!(s_target, menu.1, "target {}", r.line);
        assert_eq!(s_tdef.trim_start_matches("trailer_def."), menu.2, "trailer {}", r.line);
        assert_eq!(s_truck, r.offer.truck.clone().unwrap_or_default(), "truck {}", r.line);
        assert_eq!((s_km, s_units, s_ferry_t, s_ferry_p, s_urg, s_exp), (row.map_km as i64, i64::from(row.units), i64::from(row.ferry_time), i64::from(row.ferry_price), i64::from(row.urgency), i64::from(r.offer.expiry)), "numbers {}", r.line);
        // The take, as job_menu records it, applied to a fresh copy of the save.
        let offer = super::stock_jobs::row_offer_in(&fsites, &fdefs, row, r.offer.truck.as_deref(), r.offer.expiry);
        let now = s.market.now;
        let t = crate::save_quick::record(&vfs, &r.company_id, r.slot, now, offer, row.ferry_price, [None, None, None]);
        let mut g = load()?;
        // The save holds an earlier job: it is dropped first (the app tears it down with its truck; the offer fields do not depend on it).
        crate::save_quick::apply(&t, &mut g, |g| { let p = g.first("player").map_err(|e| anyhow::anyhow!("{e}"))?; g.set(p, "current_job", wts_save::bsii::Value::Id(wts_save::bsii::Id::Named(vec![]))).map_err(|e| anyhow::anyhow!("{e}")) }, None, false)?;
        // Our save: the slot is cleared in place, the job holds the offer.
        let cb2 = g.block_of(&wts_save::text::parse_id(&format!("company.volatile.{}", r.company_id)).unwrap()).map_err(err)?;
        let ob2 = g.block_of(&g.ids(cb2, "job_offer").map_err(err)?[r.slot]).map_err(err)?;
        assert!(g.text(ob2, "target").unwrap_or_default().is_empty(), "slot {} of {} not cleared: the take did not come from the save's slot", r.slot, r.company_id);
        let player = g.first("player").map_err(err)?;
        let jb = g.block_of(&g.id(player, "current_job").map_err(err)?.expect("a job")).map_err(err)?;
        let jt = |f: &'static str| g.text(jb, f).unwrap_or_default();
        let jn = |f: &'static str| g.int(jb, f).unwrap_or(0);
        let trailer = g.block_of(&g.id(jb, "company_trailer").map_err(err)?.expect("trailer")).map_err(err)?;
        let j_tdef = g.text(trailer, "trailer_definition").unwrap_or_default();
        let truck = g.block_of(&g.id(jb, "company_truck").map_err(err)?.expect("truck")).map_err(err)?;
        let j_paths: Vec<String> = g.ids(truck, "accessories").map_err(err)?.iter().filter_map(|i| g.block_of(i).ok()).filter_map(|b| g.text(b, "data_path").ok()).filter(|p| !p.is_empty()).collect();
        let file = format!("def/vehicle/truck_company/{s_truck}.sii");
        let want: Vec<String> = wts_formats::defs::units(&vfs, &file).iter().filter_map(|u| u.get("data_path").map(|p| p.trim().trim_matches('"').to_string())).collect();
        assert!(!want.is_empty() && want.iter().all(|p| j_paths.iter().any(|q| q == p)), "company truck {s_truck}: job truck data paths {j_paths:?} lack {want:?}");
        assert_eq!(jt("cargo"), s_cargo, "job cargo");
        assert_eq!(jt("target_company"), format!("company.volatile.{s_target}"), "job target");
        assert_eq!(jt("source_company"), format!("company.volatile.{}", r.company_id), "job source");
        assert_eq!(j_tdef, s_tdef, "job trailer definition");
        assert_eq!(jn("planned_distance_km"), s_km, "job km");
        assert_eq!((jn("units_count"), jn("ferry_time"), jn("ferry_price"), jn("urgency")), (s_units, s_ferry_t, s_ferry_p, s_urg), "job units/ferry/urgency");
        // Expiry: the take's window is built from the slot's own minute (cargo_model_index seed, save_take.rs 11.2); the slot's expiry is gone from the save, the job holds the window.
        let (lo, hi) = (jn("time_lower_limit"), jn("time_upper_limit"));
        assert!(hi > lo && lo >= now as i64, "window {lo}..{hi} at {now}");
        // Payout: the same inputs from the saved job and from the row.
        let fc = fdefs.cargoes.get(&row.cargo).expect("cargo def");
        let pay = |units: u32, km: u32, urg: u32, ferry: i64| {
            let ji = wts_economy::JobInputs { kind: wts_economy::JobKind::Quick, units, distance_km: km, urgency: urg, ferry_price: ferry, cargo: wts_economy::CargoPay { unit_reward_per_km: fc.unit_reward_per_km, fragility: fc.fragility, valuable: fc.valuable, adr_class: fc.adr_class } };
            wts_economy::pay(&wts_economy::EconomyDefs::load(&vfs), &ji, 0, &wts_economy::Skills::default()).total()
        };
        let (p_row, p_job) = (pay(row.units, row.map_km as u32, u32::from(row.urgency), i64::from(row.ferry_price)), pay(jn("units_count") as u32, jn("planned_distance_km") as u32, jn("urgency") as u32, jn("ferry_price")));
        assert_eq!(p_row, p_job, "payout row vs job");
        println!("CMP|{}|slot {}|{s_cargo}|{s_target}|{s_tdef}|{s_truck}|km {s_km}|units {s_units}|ferry {s_ferry_t}/{s_ferry_p}|urg {s_urg}|exp {s_exp}|pay {p_row}|window {lo}..{hi}", r.company_id, r.slot);
        taken_any += 1;
    }
    assert!(taken_any > 0);
    jobs.shutdown();
    Ok(())
}
