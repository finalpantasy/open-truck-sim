//! What is drawn at a world point: every model and generated mesh with a
//! triangle inside a box around it, and every surface a vertical line through
//! it crosses. For naming the thing a truck hit and for explaining a hole.
//!
//! ```text
//! what_at [--game DIR] [--cook DIR] [--map NAME] [--r M] [--h M] X,Y,Z ...
//! what_at ... --holes X,Z,HALF [--step M]
//! ```
//!
//! `--r` is the half width of the box (default 2 m), `--h` its half height
//! (default 3 m). Builds the sectors cold. Ends itself after 300 s.
//!
//! `--holes` prints a map of the square of half width `HALF` around X,Z: `#`
//! where a vertical line meets a surface that faces up or down, `.` where it
//! meets nothing, and the centre of each group of empty cells.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context, Result};
use glam::Vec3;
use wts_cook::blob::MeshView;
use wts_cook::{CookedMesh, Decoder, Submesh, Vertex};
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

#[derive(Default)]
struct Found {
    triangles: usize,
    min: [f32; 3],
    max: [f32; 3],
    /// Heights where the vertical line crosses, with the normal's y.
    crossings: Vec<(f32, f32)>,
}

fn main() -> Result<()> {
    std::thread::spawn(|| {
        std::thread::sleep(Duration::from_secs(300));
        std::process::exit(3);
    });
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let game = take(&mut args, "--game").or_else(|| std::env::var("WTS_GAME").ok()).unwrap_or_else(|| "F:/Steam/steamapps/common/American Truck Simulator".into());
    let cook = PathBuf::from(take(&mut args, "--cook").unwrap_or_else(|| wts_cook::all::default_cache()));
    let map = take(&mut args, "--map").unwrap_or_else(|| "usa".into());
    let r: f32 = take(&mut args, "--r").and_then(|a| a.parse().ok()).unwrap_or(2.0);
    let h: f32 = take(&mut args, "--h").and_then(|a| a.parse().ok()).unwrap_or(3.0);
    let holes: Option<Vec<f64>> = take(&mut args, "--holes").map(|a| a.split(',').filter_map(|x| x.parse().ok()).collect());
    let step: f64 = take(&mut args, "--step").and_then(|a| a.parse().ok()).unwrap_or(4.0);
    let points: Vec<[f64; 3]> = args.iter().filter_map(|a| {
        let v: Vec<f64> = a.split(',').filter_map(|x| x.parse().ok()).collect();
        (v.len() == 3).then(|| [v[0], v[1], v[2]])
    }).collect();
    wts_trace::init("main");
    let vfs = Arc::new(Vfs::open(game.as_ref()).with_context(|| game.clone())?);
    let defs = Arc::new(WorldDefs::load(&vfs));
    let jobs = Jobs::new(0);
    let scratch = std::env::temp_dir().join(format!("wts-what-at-{}", std::process::id()));
    let builder = SectorBuilder::new(vfs, defs, &cook.join("index.wtsi"), &jobs, &map, &scratch)?;
    let store = wts_cook::open(&cook.join("index.wtsi"))?;
    let known: std::collections::BTreeSet<SectorId> = builder.sectors().into_iter().collect();
    let mut packages = BTreeMap::new();
    if let Some(hv) = holes.filter(|v| v.len() == 3) {
        hole_map(&builder, &store, &known, hv[0], hv[1], hv[2], step)?;
    }
    for p in &points {
        println!("== {:.1}, {:.1}, {:.1} (box {r} m wide, {h} m high)", p[0], p[1], p[2]);
        let sec = |x: f64, z: f64| SectorId::new((x / 4000.0).floor() as i32, (z / 4000.0).floor() as i32);
        let (lo, hi) = (sec(p[0] - 500.0, p[2] - 500.0), sec(p[0] + 500.0, p[2] + 500.0));
        for id in (lo.x..=hi.x).flat_map(|x| (lo.z..=hi.z).map(move |z| SectorId::new(x, z))).filter(|id| known.contains(id)) {
            if !packages.contains_key(&id) {
                packages.insert(id, builder.build_cold(id)?);
            }
            let pkg = &packages[&id];
            let q = Vec3::new((p[0] - pkg.origin[0]) as f32, (p[1] - pkg.origin[1]) as f32, (p[2] - pkg.origin[2]) as f32);
            let (blo, bhi) = (q - Vec3::new(r, h, r), q + Vec3::new(r, h, r));
            let mut dec = Decoder::new()?;
            let mut scratch_mesh = CookedMesh::default();
            // (mesh, instance, material) -> what was found.
            let mut found: BTreeMap<(u32, u32, u32), Found> = BTreeMap::new();
            let mut draws: Vec<_> = pkg.draws.iter().collect();
            draws.sort_by_key(|d| (d.mesh, d.instance, d.submesh));
            let mut at = 0;
            while at < draws.len() {
                let mesh = draws[at].mesh;
                let end = at + draws[at..].iter().take_while(|d| d.mesh == mesh).count();
                let group = &draws[at..end];
                at = end;
                let mut look = |vertices: &[Vertex], indices: &[u32], subs: &[Submesh]| {
                    for d in group {
                        let (Some(sub), Some(inst)) = (subs.get(d.submesh as usize), pkg.instances.get(d.instance as usize)) else { continue };
                        let lod = sub.lods[0];
                        let Some(idx) = indices.get(lod.first_index as usize..(lod.first_index + lod.index_count) as usize) else { continue };
                        let local = idx.iter().all(|&i| i < sub.vertex_count);
                        let base = if local { sub.vertex_base as usize } else { 0 };
                        let (o, bx, by, bz) = (Vec3::from(inst.local), Vec3::from(inst.basis[0]), Vec3::from(inst.basis[1]), Vec3::from(inst.basis[2]));
                        let place = |i: u32| vertices.get(base + i as usize).map(|v| o + bx * v.pos[0] + by * v.pos[1] + bz * v.pos[2]);
                        for t in idx.chunks_exact(3) {
                            let (Some(a), Some(b), Some(c)) = (place(t[0]), place(t[1]), place(t[2])) else { continue };
                            let (tlo, thi) = (a.min(b).min(c), a.max(b).max(c));
                            if tlo.cmpgt(bhi).any() || thi.cmplt(blo).any() {
                                continue;
                            }
                            let f = found.entry((d.mesh, d.instance, d.material)).or_insert_with(|| Found { min: [f32::MAX; 3], max: [f32::MIN; 3], ..Found::default() });
                            f.triangles += 1;
                            for k in 0..3 {
                                f.min[k] = f.min[k].min(tlo[k]);
                                f.max[k] = f.max[k].max(thi[k]);
                            }
                            // The vertical line through the point against the triangle.
                            let n = (b - a).cross(c - a);
                            if n.y.abs() > 1e-9 {
                                let y = a.y - (n.x * (q.x - a.x) + n.z * (q.z - a.z)) / n.y;
                                let hit = Vec3::new(q.x, y, q.z);
                                let inside = [(a, b), (b, c), (c, a)].iter().all(|(u, v)| (*v - *u).cross(hit - *u).dot(n) >= -1e-6);
                                if inside {
                                    f.crossings.push((y + pkg.origin[1] as f32, n.y / n.length()));
                                }
                            }
                        }
                    }
                };
                if (mesh as usize) < pkg.models.len() {
                    if let Some(view) = store.mesh(&pkg.models[mesh as usize], &mut dec).and_then(MeshView::new) {
                        look(view.vertices(), view.indices(), view.submeshes());
                    }
                } else if let Some(i) = pkg.generated_index(mesh) {
                    pkg.decode_mesh(i, &mut scratch_mesh);
                    look(&scratch_mesh.vertices, &scratch_mesh.indices, &scratch_mesh.submeshes);
                }
            }
            for ((mesh, instance, material), f) in &found {
                let name = match pkg.models.get(*mesh as usize) {
                    Some(m) => m.clone(),
                    None => format!("generated {:?}", pkg.generated_index(*mesh).and_then(|i| pkg.mesh_classes.get(i)).copied().unwrap_or_default()),
                };
                let inst = &pkg.instances[*instance as usize];
                let w = pkg.world(inst);
                let scale = Vec3::from(inst.basis[0]).length();
                let cross: String = f.crossings.iter().map(|(y, ny)| format!(" {y:.2}(n.y {ny:+.2})")).collect();
                println!(
                    "sec {},{} {name} | {} | instance at {:.1} {:.1} {:.1} scale {scale:.2} | {} tris in the box, x {:.1}..{:.1} y {:.1}..{:.1} z {:.1}..{:.1} | line crosses at:{}",
                    id.x, id.z, pkg.materials.get(*material as usize).map_or("?", String::as_str), w.x, w.y, w.z, f.triangles,
                    f64::from(f.min[0]) + pkg.origin[0], f64::from(f.max[0]) + pkg.origin[0], f.min[1], f.max[1], f64::from(f.min[2]) + pkg.origin[2], f64::from(f.max[2]) + pkg.origin[2],
                    if cross.is_empty() { " nothing".into() } else { cross }
                );
            }
        }
    }
    let _ = std::fs::remove_dir_all(&scratch);
    jobs.shutdown();
    Ok(())
}

/// The `--holes` map: which cells of a square have a surface over or under them.
fn hole_map(builder: &SectorBuilder, store: &wts_cook::Store, known: &std::collections::BTreeSet<SectorId>, x: f64, z: f64, half: f64, step: f64) -> Result<()> {
    let n = ((2.0 * half) / step).ceil() as usize;
    let mut hit = vec![false; n * n];
    let (x0, z0) = (x - half, z - half);
    let sec = |x: f64, z: f64| SectorId::new((x / 4000.0).floor() as i32, (z / 4000.0).floor() as i32);
    let (lo, hi) = (sec(x0 - 500.0, z0 - 500.0), sec(x + half + 500.0, z + half + 500.0));
    let mut dec = Decoder::new()?;
    let mut scratch = CookedMesh::default();
    for id in (lo.x..=hi.x).flat_map(|x| (lo.z..=hi.z).map(move |z| SectorId::new(x, z))).filter(|id| known.contains(id)) {
        let pkg = builder.build_cold(id)?;
        let mut draws: Vec<_> = pkg.draws.iter().collect();
        draws.sort_by_key(|d| (d.mesh, d.instance, d.submesh));
        draws.dedup_by_key(|d| (d.mesh, d.instance, d.submesh));
        let mut at = 0;
        while at < draws.len() {
            let mesh = draws[at].mesh;
            let end = at + draws[at..].iter().take_while(|d| d.mesh == mesh).count();
            let group = &draws[at..end];
            at = end;
            let mut look = |vertices: &[Vertex], indices: &[u32], subs: &[Submesh]| {
                for d in group {
                    let (Some(sub), Some(inst)) = (subs.get(d.submesh as usize), pkg.instances.get(d.instance as usize)) else { continue };
                    let lod = sub.lods[0];
                    let Some(idx) = indices.get(lod.first_index as usize..(lod.first_index + lod.index_count) as usize) else { continue };
                    let local = idx.iter().all(|&i| i < sub.vertex_count);
                    let base = if local { sub.vertex_base as usize } else { 0 };
                    let (o, bx, by, bz) = (Vec3::from(inst.local), Vec3::from(inst.basis[0]), Vec3::from(inst.basis[1]), Vec3::from(inst.basis[2]));
                    let place = |i: u32| vertices.get(base + i as usize).map(|v| o + bx * v.pos[0] + by * v.pos[1] + bz * v.pos[2]);
                    for t in idx.chunks_exact(3) {
                        let (Some(a), Some(b), Some(c)) = (place(t[0]), place(t[1]), place(t[2])) else { continue };
                        let nrm = (b - a).cross(c - a);
                        if !(nrm.y.abs() > 0.35 * nrm.length()) {
                            continue;
                        }
                        // To map cells.
                        let w = |p: Vec3| ((f64::from(p.x) + pkg.origin[0] - x0) / step, (f64::from(p.z) + pkg.origin[2] - z0) / step);
                        let (pa, pb, pc) = (w(a), w(b), w(c));
                        let (ilo, ihi) = (pa.0.min(pb.0).min(pc.0).floor().max(0.0) as usize, pa.0.max(pb.0).max(pc.0).ceil().min(n as f64) as usize);
                        let (jlo, jhi) = (pa.1.min(pb.1).min(pc.1).floor().max(0.0) as usize, pa.1.max(pb.1).max(pc.1).ceil().min(n as f64) as usize);
                        for j in jlo..jhi {
                            for i in ilo..ihi {
                                let q = (i as f64 + 0.5, j as f64 + 0.5);
                                let e = |u: (f64, f64), v: (f64, f64)| (v.0 - u.0) * (q.1 - u.1) - (v.1 - u.1) * (q.0 - u.0);
                                let (s1, s2, s3) = (e(pa, pb), e(pb, pc), e(pc, pa));
                                if (s1 >= 0.0 && s2 >= 0.0 && s3 >= 0.0) || (s1 <= 0.0 && s2 <= 0.0 && s3 <= 0.0) {
                                    hit[j * n + i] = true;
                                }
                            }
                        }
                    }
                }
            };
            if (mesh as usize) < pkg.models.len() {
                if let Some(view) = store.mesh(&pkg.models[mesh as usize], &mut dec).and_then(MeshView::new) {
                    look(view.vertices(), view.indices(), view.submeshes());
                }
            } else if let Some(i) = pkg.generated_index(mesh) {
                pkg.decode_mesh(i, &mut scratch);
                look(&scratch.vertices, &scratch.indices, &scratch.submeshes);
            }
        }
    }
    println!("holes around {x:.0}, {z:.0}: {n} x {n} cells of {step} m; top row is z {z0:.0}, left column is x {x0:.0}");
    for j in 0..n {
        println!("{}", (0..n).map(|i| if hit[j * n + i] { '#' } else { '.' }).collect::<String>());
    }
    // Groups of empty cells, largest first.
    let mut seen = vec![false; n * n];
    let mut groups = Vec::new();
    for start in 0..n * n {
        if hit[start] || seen[start] {
            continue;
        }
        let (mut stack, mut cells, mut edge) = (vec![start], Vec::new(), false);
        seen[start] = true;
        while let Some(c) = stack.pop() {
            cells.push(c);
            let (i, j) = (c % n, c / n);
            edge |= i == 0 || j == 0 || i == n - 1 || j == n - 1;
            for (di, dj) in [(1i64, 0i64), (-1, 0), (0, 1), (0, -1)] {
                let (ni, nj) = (i as i64 + di, j as i64 + dj);
                if ni >= 0 && nj >= 0 && (ni as usize) < n && (nj as usize) < n {
                    let k = nj as usize * n + ni as usize;
                    if !hit[k] && !seen[k] {
                        seen[k] = true;
                        stack.push(k);
                    }
                }
            }
        }
        groups.push((cells, edge));
    }
    groups.sort_by_key(|g| std::cmp::Reverse(g.0.len()));
    for (cells, edge) in groups.iter().take(25) {
        let m = cells.len() as f64;
        let cx = cells.iter().map(|c| (c % n) as f64 + 0.5).sum::<f64>() / m * step + x0;
        let cz = cells.iter().map(|c| (c / n) as f64 + 0.5).sum::<f64>() / m * step + z0;
        let one = cells[cells.len() / 2];
        println!("empty: {:>6.0} m2 centre {cx:.0}, {cz:.0}; a cell of it at {:.0}, {:.0}{}", m * step * step, (one % n) as f64 * step + x0 + step / 2.0, (one / n) as f64 * step + z0 + step / 2.0, if *edge { " (touches the map edge)" } else { "" });
    }
    Ok(())
}
