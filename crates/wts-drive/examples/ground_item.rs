//! The map item under a point by gps-complete.md 15.1: builds the sector packages and ground within
//! `wts_drive::collision::REACH` of each point, then casts the 4.0 m downward ray from it and prints the
//! road or prefab uid of the ground it hits (0: other ground, none: no hit).
//!
//! ```text
//! ground_item [--game DIR] [--cook DIR] [--map NAME] --cache DIR X,Y,Z ...
//! ```
//!
//! `--cache` is required and should be a folder of your own: a package built here has this checkout's builder
//! version. With no point given it checks the spec's worked example: the Truckee entry
//! (-105,044.5; 89.69; -17,031.8) stands on road 0x60372D312A0B0015 (exit code 1 when it does not).
//! Ends itself after 300 s.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result, bail};
use wts_cook::Store;
use wts_drive::collision::{CollisionView, REACH, SECTOR_SIZE, SectorCollision};
use wts_formats::defs::WorldDefs;
use wts_formats::vfs::Vfs;
use wts_jobs::Jobs;
use wts_stream::SectorId;
use wts_world::SectorBuilder;

/// 15.1 worked example `[measured]`.
const TRUCKEE: ([f64; 3], u64) = ([-105_044.5, 89.69, -17_031.8], 0x6037_2D31_2A0B_0015);

fn take(args: &mut Vec<String>, name: &str) -> Option<String> {
    let i = args.iter().position(|a| a == name)?;
    args.remove(i);
    (i < args.len()).then(|| args.remove(i))
}

fn main() -> Result<()> {
    std::thread::spawn(|| {
        std::thread::sleep(Duration::from_secs(300));
        eprintln!("ground_item: hard deadline of 300 s reached, stopping");
        std::process::exit(3);
    });
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let game = take(&mut args, "--game").or_else(|| std::env::var("WTS_GAME").ok()).unwrap_or_else(|| "F:/Steam/steamapps/common/American Truck Simulator".into());
    let cook = PathBuf::from(take(&mut args, "--cook").unwrap_or_else(|| wts_cook::all::cache_dir().display().to_string()));
    let cache = PathBuf::from(take(&mut args, "--cache").context("--cache DIR (a folder of your own)")?);
    let map = take(&mut args, "--map").unwrap_or_else(|| "usa".into());
    let why = args.iter().position(|a| a == "--why").map(|i| args.remove(i)).is_some();
    let mut points: Vec<([f64; 3], Option<u64>)> = args
        .iter()
        .filter_map(|a| {
            let v: Vec<f64> = a.split(',').filter_map(|s| s.trim().parse().ok()).collect();
            (v.len() == 3).then(|| ([v[0], v[1], v[2]], None))
        })
        .collect();
    if points.is_empty() {
        points.push((TRUCKEE.0, Some(TRUCKEE.1)));
    }
    let vfs = Arc::new(Vfs::open(game.as_ref()).with_context(|| game.clone())?);
    let defs = Arc::new(WorldDefs::load(&vfs));
    let jobs = Jobs::new(0);
    let index = cook.join("index.wtsi");
    std::fs::create_dir_all(&cache)?;
    let builder = SectorBuilder::new(vfs.clone(), defs, &index, &jobs, &map, &cache)?;
    let store = Store::open(&index)?;
    let mut wrong = 0;
    for (p, want) in points {
        let (x0, x1) = (((p[0] - REACH) / SECTOR_SIZE).floor() as i32, ((p[0] + REACH) / SECTOR_SIZE).floor() as i32);
        let (z0, z1) = (((p[2] - REACH) / SECTOR_SIZE).floor() as i32, ((p[2] + REACH) / SECTOR_SIZE).floor() as i32);
        let mut sectors = Vec::new();
        let mut pkgs = Vec::new();
        for x in x0..=x1 {
            for z in z0..=z1 {
                let mut pkg = builder.build(SectorId::new(x, z))?;
                if why {
                    // Every untagged instance gets its own tag: (1 << 60) | (package << 40) | instance.
                    let n = pkgs.len() as u64;
                    for (i, it) in pkg.instance_items.iter_mut().enumerate() {
                        if *it == 0 {
                            *it = 1 << 60 | n << 40 | i as u64;
                        }
                    }
                }
                sectors.push(Arc::new(SectorCollision::build_on(&pkg, Some(&store), Some(&jobs))));
                pkgs.push(pkg);
            }
        }
        // 15.1 pass 15: the ray starts 1.0 m above the origin (the probe takes the truck level).
        let s = [p[0], p[1] + f64::from(wts_drive::truck::GROUND_RAY_UP_M), p[2]];
        if why && let Some(h) = CollisionView::of(&sectors).cast(s, [0.0, -1.0, 0.0], wts_drive::truck::GROUND_RAY_M).filter(|h| h.item >> 60 == 1) {
            let (pkg, inst) = (&pkgs[(h.item >> 40 & 0xFFFFF) as usize], (h.item & 0xFF_FFFF_FFFF) as u32);
            for d in pkg.draws.iter().filter(|d| d.instance == inst).take(4) {
                let what = match pkg.models.get(d.mesh as usize) {
                    Some(m) => m.clone(),
                    None => format!("generated mesh, {:?}", pkg.generated_index(d.mesh).and_then(|g| pkg.mesh_classes.get(g))),
                };
                println!("  untagged hit: instance {inst} at {:?}: {what}", pkg.instances[inst as usize].local);
            }
        }
        let hit = CollisionView::of(&sectors).cast(s, [0.0, -1.0, 0.0], wts_drive::truck::GROUND_RAY_M);
        if why {
            // The layers under the point: rays from 1 m above it, each starting just under the last hit.
            let mut y = p[1] + 1.0;
            for _ in 0..4 {
                let Some(h) = CollisionView::of(&sectors).cast([p[0], y, p[2]], [0.0, -1.0, 0.0], 6.0) else { break };
                println!("  layer at y {:.4}: item {:#018X}", y - f64::from(h.distance), h.item);
                y -= f64::from(h.distance) + 0.001;
            }
        }
        let got = hit.map(|h| h.item);
        println!("{:.2},{:.2},{:.2}: {} ({} sectors)", p[0], p[1], p[2], hit.map_or("no hit".to_string(), |h| format!("item {:#018X} at {:.3} m", h.item, h.distance)), sectors.len());
        if let Some(w) = want {
            if got == Some(w) {
                println!("  matches 15.1's worked example ({w:#018X})");
            } else {
                println!("  WRONG: 15.1's worked example names {w:#018X}");
                wrong += 1;
            }
        }
    }
    if wrong > 0 {
        bail!("{wrong} point(s) wrong");
    }
    Ok(())
}
