//! Check and timing of the ground collision build on the job system: for each
//! sector, builds its ground on one thread and on the workers and compares
//! the tiles' vertices and triangles (must be the same bits). Then builds it
//! as one triangle tree, as it was before the tiles, and casts a grid of rays
//! (straight down every 3 m, slanted, and up from below) at both: every ray
//! must hit or miss in both and agree within 1 mm. Where two layers of ground
//! lie in one plane the bits can differ (which layer a tree reports is float
//! rounding), and where two faces meet at the hit either normal can come
//! back; both are counted and the largest difference is printed. Writes nothing.
//!
//! ```text
//! ground_par [--game DIR] [--cook DIR] [--map NAME] [--cache DIR] X,Z ...
//! ```
//!
//! Exit code 1 when the tiles differ or a ray is wrong. Ends itself after 300 s.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use wts_cook::Store;
use wts_drive::collision::SectorCollision;
use wts_formats::defs::WorldDefs;
use wts_formats::vfs::Vfs;
use wts_jobs::Jobs;
use wts_stream::SectorId;
use wts_world::SectorBuilder;

/// A ray may differ from the one tree by this much in distance: where two layers of ground lie in
/// the same plane, which of them a tree reports is a matter of float rounding (the one tree did
/// not report the nearer one either). Where two faces of different slope meet at the hit (a
/// crease), either normal is a right answer; those rays are counted, not failed.
const MAX_DISTANCE: f32 = 0.001;
const MAX_NORMAL: f32 = 0.001;
/// Distance between rays, metres.
const STEP: f32 = 3.0;
/// A slanted ray (unit length).
const SLANT: [f32; 3] = [0.36, -0.8, 0.48];

fn take(args: &mut Vec<String>, name: &str) -> Option<String> {
    let i = args.iter().position(|a| a == name)?;
    args.remove(i);
    (i < args.len()).then(|| args.remove(i))
}

fn main() -> Result<()> {
    std::thread::spawn(|| {
        std::thread::sleep(Duration::from_secs(300));
        eprintln!("ground_par: hard deadline of 300 s reached, stopping");
        std::process::exit(3);
    });
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let game = take(&mut args, "--game").or_else(|| std::env::var("WTS_GAME").ok()).unwrap_or_else(|| "F:/Steam/steamapps/common/American Truck Simulator".into());
    let cook = PathBuf::from(take(&mut args, "--cook").unwrap_or_else(|| wts_cook::all::cache_dir().display().to_string()));
    let cache = PathBuf::from(take(&mut args, "--cache").unwrap_or_else(|| "A:/dev/cache/wts-world".into()));
    let map = take(&mut args, "--map").unwrap_or_else(|| "usa".into());
    let ids: Vec<SectorId> = args.iter().filter_map(|a| a.split_once(',')).filter_map(|(x, z)| Some(SectorId::new(x.parse().ok()?, z.parse().ok()?))).collect();
    wts_trace::init("main");
    let vfs = Arc::new(Vfs::open(game.as_ref()).with_context(|| game.clone())?);
    let defs = Arc::new(WorldDefs::load(&vfs));
    let jobs = Jobs::new(0);
    let index = cook.join("index.wtsi");
    let builder = SectorBuilder::new(vfs.clone(), defs, &index, &jobs, &map, &cache)?;
    let store = Store::open(&index)?;
    let mut differ = 0;
    for id in ids {
        let p = builder.build(id)?;
        let t = Instant::now();
        let one = SectorCollision::build_on(&p, Some(&store), None);
        let one_ms = t.elapsed().as_secs_f64() * 1e3;
        let cpu = wts_jobs::process_cpu_seconds();
        let t = Instant::now();
        let many = SectorCollision::build_on(&p, Some(&store), Some(&jobs));
        let many_ms = t.elapsed().as_secs_f64() * 1e3;
        let cpu_ms = (wts_jobs::process_cpu_seconds() - cpu) * 1e3;
        let same = one.fingerprint() == many.fingerprint();
        let t = Instant::now();
        let whole = SectorCollision::build_whole(&p, Some(&store));
        let whole_ms = t.elapsed().as_secs_f64() * 1e3;
        // Rays at the old single tree and at the tiles.
        let (lo, hi) = many.bounds();
        let (nx, nz) = ((((hi[0] - lo[0]) / STEP) as usize).max(1), (((hi[2] - lo[2]) / STEP) as usize).max(1));
        let (rays, hits, other_bits, bad, creases) = (AtomicU64::new(0), AtomicU64::new(0), AtomicU64::new(0), AtomicU64::new(0), AtomicU64::new(0));
        // Largest difference of distance (bits of a non-negative f32 order as the number does) and of a normal component.
        let (worst_d, worst_n) = (AtomicU32::new(0), AtomicU32::new(0));
        let origin = p.origin;
        jobs.par_for(0..nz, 8, |r| {
            let (mut n, mut h, mut w, mut b, mut c) = (0u64, 0u64, 0u64, 0u64, 0u64);
            let (mut dd, mut dn) = (0.0f32, 0.0f32);
            for iz in r {
                for ix in 0..nx {
                    let (x, z) = (f64::from(lo[0] + (ix as f32 + 0.37) * STEP), f64::from(lo[2] + (iz as f32 + 0.61) * STEP));
                    for (from_y, dir, max) in [(hi[1] + 5.0, [0.0, -1.0, 0.0], hi[1] - lo[1] + 10.0), (hi[1] + 5.0, SLANT, 2.0 * (hi[1] - lo[1]) + 40.0), (lo[1] - 5.0, [0.0, 1.0, 0.0], 60.0)] {
                        let from = [origin[0] + x, origin[1] + f64::from(from_y), origin[2] + z];
                        n += 1;
                        match (whole.cast(from, dir, max), many.cast(from, dir, max)) {
                            (None, None) => {}
                            (Some(a), Some(t)) => {
                                h += 1;
                                let same = a.distance.to_bits() == t.distance.to_bits() && a.normal.map(f32::to_bits) == t.normal.map(f32::to_bits);
                                w += u64::from(!same);
                                let d = (a.distance - t.distance).abs();
                                let nd = (0..3).map(|k| (a.normal[k] - t.normal[k]).abs()).fold(0.0f32, f32::max);
                                dd = dd.max(d);
                                dn = dn.max(nd);
                                b += u64::from(d > MAX_DISTANCE);
                                c += u64::from(d <= MAX_DISTANCE && nd > MAX_NORMAL);
                            }
                            _ => b += 1,
                        }
                    }
                }
            }
            rays.fetch_add(n, Ordering::Relaxed);
            hits.fetch_add(h, Ordering::Relaxed);
            other_bits.fetch_add(w, Ordering::Relaxed);
            bad.fetch_add(b, Ordering::Relaxed);
            creases.fetch_add(c, Ordering::Relaxed);
            worst_d.fetch_max(dd.to_bits(), Ordering::Relaxed);
            worst_n.fetch_max(dn.to_bits(), Ordering::Relaxed);
        });
        let bad = bad.into_inner();
        differ += usize::from(!same || bad > 0);
        println!(
            "sector {} {}: one thread {one_ms:.0} ms, {} workers {many_ms:.0} ms ({:.1}x, {cpu_ms:.0} ms of CPU), one tree as before {whole_ms:.0} ms; {} triangles in {} tiles; same tiles on one thread and on the workers: {same}; {} rays ({} hit) against the one tree: {bad} wrong (hit against miss, or over {MAX_DISTANCE} m apart), {} with other bits (largest difference {:.7} m), {} of them at a crease (same distance, normals over {MAX_NORMAL} apart, largest {:.3})",
            id.x,
            id.z,
            jobs.worker_count(),
            one_ms / many_ms,
            many.triangles,
            many.tile_count(),
            rays.into_inner(),
            hits.into_inner(),
            other_bits.into_inner(),
            f32::from_bits(worst_d.into_inner()),
            creases.into_inner(),
            f32::from_bits(worst_n.into_inner())
        );
    }
    jobs.shutdown();
    std::process::exit(i32::from(differ > 0));
}
