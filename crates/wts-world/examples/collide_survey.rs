//! What the game ships for collision in a sector: which placed models have a
//! `.pmc`, which shapes those hold, and how they sit against the visible model.
//!
//! ```text
//! collide_survey [--game DIR] [--cook DIR] [--map NAME] [--cache DIR] [--show N] X,Z ...
//! ```
//!
//! Ends itself after 300 s.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result};
use glam::{Quat, Vec3};
use wts_cook::blob::MeshView;
use wts_cook::{Decoder, Store};
use wts_formats::collision::{self, Form};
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

fn group(path: &str) -> String {
    path.trim_start_matches('/').split('/').take(2).collect::<Vec<_>>().join("/")
}

fn main() -> Result<()> {
    std::thread::spawn(|| {
        std::thread::sleep(Duration::from_secs(300));
        eprintln!("collide_survey: hard deadline of 300 s reached, stopping");
        std::process::exit(3);
    });
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let game = take(&mut args, "--game").or_else(|| std::env::var("WTS_GAME").ok()).unwrap_or_else(|| "F:/Steam/steamapps/common/American Truck Simulator".into());
    let cook = PathBuf::from(take(&mut args, "--cook").unwrap_or_else(|| wts_cook::all::cache_dir().display().to_string()));
    let cache = PathBuf::from(take(&mut args, "--cache").unwrap_or_else(|| "A:/dev/cache/wts-collide-dev".into()));
    let map = take(&mut args, "--map").unwrap_or_else(|| "usa".into());
    let show: usize = take(&mut args, "--show").and_then(|s| s.parse().ok()).unwrap_or(6);
    let ids: Vec<SectorId> = args.iter().filter_map(|a| a.split_once(',')).filter_map(|(x, z)| Some(SectorId::new(x.parse().ok()?, z.parse().ok()?))).collect();
    wts_trace::init("main");
    let vfs = Arc::new(Vfs::open(game.as_ref()).with_context(|| game.clone())?);
    let defs = Arc::new(WorldDefs::load(&vfs));
    let jobs = Jobs::new(0);
    let index = cook.join("index.wtsi");
    let builder = SectorBuilder::new(vfs.clone(), defs, &index, &jobs, &map, &cache)?;
    let store = Store::open(&index)?;
    let mut dec = Decoder::new()?;
    let mut shown: BTreeMap<&'static str, usize> = BTreeMap::new();
    for id in ids {
        let p = builder.build(id)?;
        // Instances per model.
        let mut per_model: BTreeMap<u32, BTreeSet<u32>> = BTreeMap::new();
        for d in &p.draws {
            if (d.mesh as usize) < p.models.len() {
                per_model.entry(d.mesh).or_default().insert(d.instance);
            }
        }
        let mut groups: BTreeMap<String, [usize; 4]> = BTreeMap::new();
        let mut kinds: BTreeMap<&'static str, usize> = BTreeMap::new();
        let (mut multi, mut differ, mut bad) = (0, 0, 0);
        for (&m, inst) in &per_model {
            let path = &p.models[m as usize];
            let g = groups.entry(group(path)).or_default();
            g[0] += 1;
            g[1] += inst.len();
            let c = match collision::load(&vfs, path) {
                Ok(Some(c)) => c,
                Ok(None) => continue,
                Err(e) => {
                    bad += 1;
                    eprintln!("{e:#}");
                    continue;
                }
            };
            g[2] += 1;
            g[3] += inst.len();
            if c.variants.len() > 1 {
                multi += 1;
                if c.variants.iter().any(|v| v.1 != c.variants[0].1) {
                    differ += 1;
                }
            }
            // The visible model's box.
            let (mut lo, mut hi) = (Vec3::MAX, Vec3::MIN);
            if let Some(view) = store.mesh(path, &mut dec).and_then(MeshView::new) {
                for v in view.vertices() {
                    lo = lo.min(Vec3::from(v.pos));
                    hi = hi.max(Vec3::from(v.pos));
                }
            }
            for s in c.variants.first().map(|v| &v.1[..]).unwrap_or(&[]) {
                let kind = match s.form {
                    Form::Box { .. } => "box",
                    Form::Sphere { .. } => "sphere",
                    Form::Cylinder { .. } => "cylinder",
                    Form::Capsule { .. } => "capsule",
                    Form::Convex { .. } => "convex",
                };
                *kinds.entry(kind).or_default() += 1;
                let n = shown.entry(kind).or_default();
                if *n < show {
                    *n += 1;
                    let q = Quat::from_array(s.rotation);
                    let pos = Vec3::from(s.position);
                    let detail = match &s.form {
                        Form::Box { size } => format!("size {size:?} local axes x {:.2?} y {:.2?}", (q * Vec3::X).to_array(), (q * Vec3::Y).to_array()),
                        Form::Sphere { radius } => format!("radius {radius}"),
                        Form::Cylinder { radius, depth } => format!("radius {radius} depth {depth} own x {:.2?} y {:.2?} z {:.2?}", (q * Vec3::X).to_array(), (q * Vec3::Y).to_array(), (q * Vec3::Z).to_array()),
                        Form::Capsule { radius, depth } => format!("radius {radius} depth {depth} capsule"),
                        Form::Convex { piece } => {
                            let pc = &c.pieces[*piece];
                            let (mut rl, mut rh, mut tl, mut th) = (Vec3::MAX, Vec3::MIN, Vec3::MAX, Vec3::MIN);
                            for v in &pc.vertices {
                                let raw = Vec3::from(*v);
                                let placed = pos + q * raw;
                                rl = rl.min(raw);
                                rh = rh.max(raw);
                                tl = tl.min(placed);
                                th = th.max(placed);
                            }
                            // Winding: how many triangles face away from the piece's middle.
                            let mid = (rl + rh) * 0.5;
                            let out = pc.triangles.iter().filter(|t| {
                                let [a, b, cc] = t.map(|i| Vec3::from(pc.vertices[i as usize]));
                                (b - a).cross(cc - a).dot(a - mid) > 0.0
                            }).count();
                            format!("{} verts {} tris ({} face out); raw box {:.2?}..{:.2?}; placed box {:.2?}..{:.2?}", pc.vertices.len(), pc.triangles.len(), out, rl.to_array(), rh.to_array(), tl.to_array(), th.to_array())
                        }
                    };
                    println!("{kind} {} in {path}\n   model box {:.2?}..{:.2?}; at {:.2?} rot {:.3?}; {detail}", s.name, lo.to_array(), hi.to_array(), s.position, s.rotation);
                }
            }
        }
        let classes: BTreeMap<String, usize> = p.mesh_classes.iter().fold(BTreeMap::new(), |mut m, c| {
            *m.entry(format!("{c:?}")).or_default() += 1;
            m
        });
        println!("sector {} {}: {} models placed; pmc files unreadable {bad}; with several variants {multi}, of which the shapes differ in {differ}; shapes {kinds:?}; generated meshes {classes:?}; curve collision shapes {} ({} triangles)", id.x, id.z, per_model.len(), p.curve_coll.shapes.len(), p.curve_coll.tris.len());
        if std::env::var_os("SURVEY_CURVE_SHAPES").is_some() {
            for i in 0..p.curve_coll.shapes.len() {
                let (pts, tris, invis) = p.curve_coll.shape(i);
                let (mut lo, mut hi) = ([f32::MAX; 3], [f32::MIN; 3]);
                for t in &tris {
                    for &v in t.iter() {
                        for k in 0..3 {
                            lo[k] = lo[k].min(pts[v as usize][k]);
                            hi[k] = hi[k].max(pts[v as usize][k]);
                        }
                    }
                }
                let o = p.origin;
                println!("  curve shape {i}: invis {invis} tris {} x {:.1}..{:.1} y {:.1}..{:.1} z {:.1}..{:.1}", tris.len(), o[0] + lo[0] as f64, o[0] + hi[0] as f64, o[1] + lo[1] as f64, o[1] + hi[1] as f64, o[2] + lo[2] as f64, o[2] + hi[2] as f64);
            }
        }
        // The obstacle set: built cold, then through the cache twice (write, read).
        let c = wts_world::collide::build(&p, &vfs, &store);
        let s = &c.stats;
        println!(
            "  obstacles built in {:.0} ms (the sector package took {:.0} ms, cached {}): {:.2} MiB, {} triangles stored; placed real {} ({} triangles), visible {} ({}), bent {} ({}), coll {} ({}), coll invis {} ({}); left out on purpose {}, nothing to collide with {}",
            s.ms,
            p.info.ms,
            p.info.cached,
            c.bytes() as f64 / 1048576.0,
            c.stored_triangles(),
            s.placed[0],
            s.triangles[0],
            s.placed[1],
            s.triangles[1],
            s.placed[2],
            s.triangles[2],
            s.placed[3],
            s.triangles[3],
            s.placed[4],
            s.triangles[4],
            s.skipped,
            s.empty
        );
        let _ = std::fs::remove_file(wts_world::collide::cache_path(&builder, id));
        let first = wts_world::collide::load_or_build(&builder, &p, &vfs, &store);
        let second = wts_world::collide::load_or_build(&builder, &p, &vfs, &store);
        let size = std::fs::metadata(wts_world::collide::cache_path(&builder, id)).map_or(0, |m| m.len());
        println!("  through the cache: first {:.0} ms (cached {}), again {:.1} ms (cached {}), file {:.2} MiB", first.stats.ms, first.stats.cached, second.stats.ms, second.stats.cached, size as f64 / 1048576.0);
        println!("  {:<34} {:>7} {:>9} {:>9} {:>11}", "group", "models", "instances", "with pmc", "inst w/ pmc");
        for (g, v) in &groups {
            println!("  {:<34} {:>7} {:>9} {:>9} {:>11}", g, v[0], v[1], v[2], v[3]);
        }
    }
    jobs.shutdown();
    Ok(())
}
