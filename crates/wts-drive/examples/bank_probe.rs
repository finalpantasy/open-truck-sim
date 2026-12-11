//! Ground heights across a road: casts straight down at lateral offsets from -9 to 9 m of a centre point and
//! prints the surface height and the bank angle between neighbouring rays (a banked road lifts one side).
//!
//! ```text
//! bank_probe [--game DIR] [--cook DIR] [--map NAME] [--cache DIR] X Z DX DZ
//! ```
//! `DX DZ` is the road's direction of travel; the right side is `(-DZ, DX)` normalised (spec road-node-roll: the
//! side that goes up for a positive roll).

use std::path::PathBuf;
use std::sync::Arc;

use anyhow::{Context, Result};
use wts_cook::Store;
use wts_drive::collision::SectorCollision;
use wts_formats::defs::WorldDefs;
use wts_formats::vfs::Vfs;
use wts_jobs::Jobs;
use wts_stream::SectorId;
use wts_world::SectorBuilder;

fn take(args: &mut Vec<String>, name: &str) -> Option<String> {
    let i = args.iter().position(|a| a == name)?;
    args.remove(i);
    (i < args.len()).then(|| args.remove(i))
}

fn main() -> Result<()> {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let game = take(&mut args, "--game").or_else(|| std::env::var("WTS_GAME").ok()).unwrap_or_else(|| "F:/Steam/steamapps/common/American Truck Simulator".into());
    let cook = PathBuf::from(take(&mut args, "--cook").unwrap_or_else(|| wts_cook::all::cache_dir().display().to_string()));
    let cache = PathBuf::from(take(&mut args, "--cache").unwrap_or_else(|| "A:/dev/cache/wts-world".into()));
    let map = take(&mut args, "--map").unwrap_or_else(|| "usa".into());
    let v: Vec<f64> = args.iter().filter_map(|a| a.parse().ok()).collect();
    anyhow::ensure!(v.len() == 4, "usage: bank_probe X Z DX DZ");
    let (x, z, d) = (v[0], v[1], glam::DVec2::new(v[2], v[3]).normalize());
    let right = glam::DVec2::new(-d.y, d.x);
    wts_trace::init("main");
    let vfs = Arc::new(Vfs::open(game.as_ref()).with_context(|| game.clone())?);
    let defs = Arc::new(WorldDefs::load(&vfs));
    let jobs = Jobs::new(0);
    let index = cook.join("index.wtsi");
    let builder = SectorBuilder::new(vfs.clone(), defs, &index, &jobs, &map, &cache)?;
    let store = Store::open(&index)?;
    let id = SectorId::new((x / 4000.0).floor() as i32, (z / 4000.0).floor() as i32);
    let pkg = builder.build(id)?;
    let ground = SectorCollision::build_on(&pkg, Some(&store), Some(&jobs));
    let mut last: Option<(f64, f64)> = None;
    for k in -9..=9 {
        let off = f64::from(k);
        let (px, pz) = (x + right.x * off, z + right.y * off);
        match ground.cast([px, 80.0, pz], [0.0, -1.0, 0.0], 120.0) {
            Some(h) => {
                let y = 80.0 - f64::from(h.distance);
                let slope = last.map_or(String::new(), |(_, ly)| format!("  step {:+.3} m ({:+.2} deg)", y - ly, (y - ly).atan2(1.0).to_degrees()));
                println!("right {off:+3.0} m  y {y:8.3}{slope}");
                last = Some((off, y));
            }
            None => println!("right {off:+3.0} m  no ground"),
        }
    }
    Ok(())
}
