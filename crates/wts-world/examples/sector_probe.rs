//! Builds sectors cold (no cache read or write) and prints where the bytes
//! and the build time go.
//!
//! ```text
//! sector_probe [--game DIR] [--cook DIR] [--map NAME] [--list DIR] [X,Z ...]
//! ```
//!
//! `--list DIR` probes every sector that has a `.wsec` file in `DIR`. With
//! one sector the full byte table by mesh class is printed; with several,
//! one line of stage times per sector. Ends itself after 500 s.

use std::collections::{BTreeMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use wts_cook::CookedMesh;
use wts_formats::defs::WorldDefs;
use wts_formats::vfs::Vfs;
use wts_jobs::Jobs;
use wts_stream::SectorId;
use wts_world::{MeshClass, SectorBuilder, SectorPackage};

fn take(args: &mut Vec<String>, name: &str) -> Option<String> {
    let i = args.iter().position(|a| a == name)?;
    args.remove(i);
    (i < args.len()).then(|| args.remove(i))
}

#[derive(Default)]
struct ClassRow {
    meshes: usize,
    submeshes: usize,
    vertices: usize,
    unique_vertices: usize,
    unique_positions: usize,
    lod0_indices: usize,
    indices: usize,
    meshlet_bytes: usize,
    bytes: usize,
    max_extent: f32,
    multi_lod: usize,
    stored: usize,
    recipes: usize,
    decode_ms: f32,
    worst_decode_ms: f32,
}

fn mib(b: usize) -> f64 {
    b as f64 / 1048576.0
}

fn byte_table(p: &SectorPackage) {
    let mut rows: BTreeMap<MeshClass, ClassRow> = BTreeMap::new();
    let mut m = CookedMesh::default();
    for i in 0..p.mesh_count() {
        let t = Instant::now();
        p.decode_mesh(i, &mut m);
        let ms = t.elapsed().as_secs_f32() * 1000.0;
        let r = rows.entry(p.mesh_classes.get(i).copied().unwrap_or_default()).or_default();
        use std::mem::size_of_val as s;
        r.meshes += 1;
        r.stored += p.mesh_stored_bytes(i);
        r.recipes += usize::from(p.mesh_is_recipe(i));
        r.decode_ms += ms;
        r.worst_decode_ms = r.worst_decode_ms.max(ms);
        r.submeshes += m.submeshes.len();
        r.vertices += m.vertices.len();
        r.unique_vertices += m.vertices.iter().map(|v| (v.pos.map(f32::to_bits), v.normal, v.uv.map(f32::to_bits))).collect::<HashSet<_>>().len();
        r.unique_positions += m.vertices.iter().map(|v| v.pos.map(f32::to_bits)).collect::<HashSet<_>>().len();
        r.lod0_indices += m.submeshes.iter().map(|x| x.lods[0].index_count as usize).sum::<usize>();
        r.indices += m.indices.len();
        r.meshlet_bytes += s(&m.meshlet_vertices[..]) + s(&m.meshlet_triangles[..]) + s(&m.meshlets[..]);
        r.bytes += s(&m.vertices[..]) + s(&m.indices[..]) + s(&m.meshlet_vertices[..]) + s(&m.meshlet_triangles[..]) + s(&m.meshlets[..]) + s(&m.submeshes[..]);
        r.max_extent = (0..3).map(|k| m.max[k] - m.min[k]).fold(r.max_extent, f32::max);
        r.multi_lod += m.submeshes.iter().filter(|x| x.lod_count > 1).count();
    }
    println!("{:<9} {:>6} {:>7} {:>10} {:>10} {:>10} {:>10} {:>10} {:>9} {:>9} {:>9} {:>9} {:>8} {:>7}", "class", "meshes", "submesh", "vertices", "uniq vtx", "uniq pos", "lod0 idx", "all idx", "vtx MiB", "idx MiB", "mlet MiB", "MiB", "extent m", ">1 lod");
    let mut total = 0;
    for (c, r) in &rows {
        total += r.bytes;
        println!(
            "{:<9} {:>6} {:>7} {:>10} {:>10} {:>10} {:>10} {:>10} {:>9.1} {:>9.1} {:>9.1} {:>9.1} {:>8.0} {:>7}",
            format!("{c:?}"), r.meshes, r.submeshes, r.vertices, r.unique_vertices, r.unique_positions, r.lod0_indices, r.indices,
            mib(r.vertices * 24), mib(r.indices * 4), mib(r.meshlet_bytes), mib(r.bytes), r.max_extent, r.multi_lod
        );
    }
    println!("{:<9} {:>7} {:>11} {:>11} {:>10} {:>12}", "class", "recipes", "decoded MiB", "stored MiB", "decode ms", "worst decode");
    for (c, r) in &rows {
        println!("{:<9} {:>7} {:>11.1} {:>11.2} {:>10.1} {:>12.2}", format!("{c:?}"), r.recipes, mib(r.bytes), mib(r.stored), r.decode_ms, r.worst_decode_ms);
    }
    println!("model pieces shared by the recipes: {} in {:.2} MiB", p.piece_count(), mib(p.piece_bytes()));
    let inst = std::mem::size_of_val(&p.instances[..]);
    let draws = std::mem::size_of_val(&p.draws[..]);
    println!("generated meshes decoded {:.1} MiB; instances {} ({} plants) {:.1} MiB; draws {} {:.1} MiB; models {}, materials {}; package {:.1} MiB", mib(total), p.instances.len(), p.info.plants, mib(inst), p.draws.len(), mib(draws), p.models.len(), p.materials.len(), mib(p.bytes() as usize));
}

fn main() -> Result<()> {
    std::thread::spawn(|| {
        std::thread::sleep(Duration::from_secs(500));
        eprintln!("sector_probe: hard deadline of 500 s reached, stopping");
        std::process::exit(3);
    });
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let game = take(&mut args, "--game").or_else(|| std::env::var("WTS_GAME").ok()).unwrap_or_else(|| "F:/Steam/steamapps/common/American Truck Simulator".into());
    let cook = PathBuf::from(take(&mut args, "--cook").unwrap_or_else(|| wts_cook::all::cache_dir().display().to_string()));
    let map = take(&mut args, "--map").unwrap_or_else(|| "usa".into());
    let list = take(&mut args, "--list");
    let mut ids: Vec<SectorId> = args.iter().filter_map(|a| a.split_once(',')).filter_map(|(x, z)| Some(SectorId::new(x.parse().ok()?, z.parse().ok()?))).collect();
    if let Some(dir) = list {
        for e in std::fs::read_dir(&dir).with_context(|| dir.clone())?.flatten() {
            if let Some(id) = e.file_name().to_str().and_then(|n| n.strip_suffix(".wsec")).and_then(SectorId::parse) {
                ids.push(id);
            }
        }
    }
    wts_trace::init("main");
    let vfs = Arc::new(Vfs::open(game.as_ref()).with_context(|| game.clone())?);
    let defs = Arc::new(WorldDefs::load(&vfs));
    let jobs = Jobs::new(0);
    let scratch = std::env::temp_dir().join(format!("wts-sector-probe-{}", std::process::id()));
    let builder = SectorBuilder::new(vfs, defs, &cook.join("index.wtsi"), &jobs, &map, &scratch)?;
    let one = ids.len() == 1;
    let mut totals: BTreeMap<&'static str, f32> = BTreeMap::new();
    let (mut all_ms, mut all_mib): (Vec<f32>, Vec<f64>) = (Vec::new(), Vec::new());
    for id in &ids {
        let t = Instant::now();
        let p = builder.build_cold(*id)?;
        let ms = t.elapsed().as_secs_f32() * 1000.0;
        let stages: String = p.info.stages.iter().map(|(n, v)| format!("{n} {v:.0}")).collect::<Vec<_>>().join(", ");
        println!("sector {:>4} {:>3}: {ms:>7.0} ms, {:>7.1} MiB, {:>6} items, {:>6} plants, {:>5} meshes | {stages}", id.x, id.z, mib(p.bytes() as usize), p.info.items, p.info.plants, p.mesh_count());
        all_ms.push(ms);
        all_mib.push(mib(p.bytes() as usize));
        for (n, v) in &p.info.stages {
            *totals.entry(n).or_default() += v;
        }
        if one {
            byte_table(&p);
        }
    }
    if !one && !ids.is_empty() {
        all_ms.sort_by(f32::total_cmp);
        let at = |q: f64| all_ms[(((all_ms.len() - 1) as f64) * q).round() as usize];
        println!("build one at a time, ms: median {:.0}, p95 {:.0}, worst {:.0}; packages: largest {:.1} MiB, all together {:.1} MiB", at(0.5), at(0.95), at(1.0), all_mib.iter().copied().fold(0.0, f64::max), all_mib.iter().sum::<f64>());
        println!("stage totals over {} sectors, ms: {}", ids.len(), totals.iter().map(|(n, v)| format!("{n} {v:.0}")).collect::<Vec<_>>().join(", "));
    }
    let _ = std::fs::remove_dir_all(&scratch);
    jobs.shutdown();
    Ok(())
}
