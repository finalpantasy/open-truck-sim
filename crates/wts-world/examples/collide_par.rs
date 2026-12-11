//! Check and timing of the obstacle build on the job system: for each sector,
//! builds its obstacles on one thread and on the workers and compares the two
//! byte for byte, and against the cache file when there is one (a file an
//! older build wrote shows the new code makes what the old code made).
//! Writes nothing.
//!
//! ```text
//! collide_par [--game DIR] [--cook DIR] [--map NAME] [--cache DIR] X,Z ...
//! ```
//!
//! Exit code 1 when anything differs. Ends itself after 300 s.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use wts_cook::Store;
use wts_formats::defs::WorldDefs;
use wts_formats::vfs::Vfs;
use wts_jobs::Jobs;
use wts_stream::SectorId;
use wts_world::SectorBuilder;
use wts_world::collide;

fn take(args: &mut Vec<String>, name: &str) -> Option<String> {
    let i = args.iter().position(|a| a == name)?;
    args.remove(i);
    (i < args.len()).then(|| args.remove(i))
}

fn main() -> Result<()> {
    std::thread::spawn(|| {
        std::thread::sleep(Duration::from_secs(300));
        eprintln!("collide_par: hard deadline of 300 s reached, stopping");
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
        let one = collide::build_on(&p, &vfs, &store, None);
        let one_ms = t.elapsed().as_secs_f64() * 1e3;
        let cpu = wts_jobs::process_cpu_seconds();
        let t = Instant::now();
        let many = collide::build_on(&p, &vfs, &store, Some(&jobs));
        let many_ms = t.elapsed().as_secs_f64() * 1e3;
        let cpu_ms = (wts_jobs::process_cpu_seconds() - cpu) * 1e3;
        let same = one.fingerprint() == many.fingerprint();
        let file = collide::load_cached(&builder, id).map(|c| c.fingerprint() == many.fingerprint());
        differ += usize::from(!same) + usize::from(file == Some(false));
        println!(
            "sector {} {}: one thread {one_ms:.0} ms, {} workers {many_ms:.0} ms ({:.1}x, {cpu_ms:.0} ms of CPU); {:.1} MiB, {} triangles; same bytes: {same}; same as the cache file: {}",
            id.x,
            id.z,
            jobs.worker_count(),
            one_ms / many_ms,
            many.bytes() as f64 / 1048576.0,
            many.stored_triangles(),
            file.map_or("no file".to_string(), |s| s.to_string())
        );
    }
    jobs.shutdown();
    std::process::exit(i32::from(differ > 0));
}
