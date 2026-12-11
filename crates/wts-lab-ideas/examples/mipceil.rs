//! Measurement G for `docs/ideas.md`: the "mip ceiling".
//!
//! Scenery no drivable road passes close to can never be sampled at its
//! sharpest texture levels. This counts the texture bytes that lie above the
//! sharpest level any placement in a sector can need.
//!
//! ```text
//! mipceil --cache DIR [--ro DIR[,DIR]] [--route FILE] [--game DIR] [--cook DIR]
//! ```
//!
//! Definition (addendum of `docs/research/gemini-1d-road-research.md`):
//! `theta_px = (pi/3)/2160`, `ceiling = max(0, floor(log2(rho * d_min * theta_px)) - 1)`,
//! `rho` in texels per meter. Here `rho` is the smallest stretch of the
//! world-to-texel map over a submesh's triangles and `d_min` the ground
//! distance from the submesh's bounding sphere to the nearest road cell.
//! Ends itself after 570 s.

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use wts_cook::blob::{MaterialView, MeshView, TextureView};
use wts_cook::mesh::{Submesh, Vertex};
use wts_cook::{CookedMesh, Decoder, Store};
use wts_formats::defs::WorldDefs;
use wts_formats::vfs::Vfs;
use wts_jobs::Jobs;
use wts_stream::SectorId;
use wts_world::{MeshClass, SectorBuilder, SectorInstance, SectorPackage};

const SECTOR: f64 = 4000.0;
const LOAD_RADIUS: f64 = 5500.0;
/// Cell of the road distance grid, meters.
const CELL: f64 = 5.0;
/// Aspect steps: texture width / height = 2^(k - 4), k in 0..9.
const NK: usize = 9;
/// Per submesh: smallest stretch for each aspect, then the stretch that 5 %
/// of the surface area lies below.
type Rho = [f32; 2 * NK];
const PINNED: u32 = u32::MAX;

fn take(args: &mut Vec<String>, name: &str) -> Option<String> {
    let i = args.iter().position(|a| a == name)?;
    args.remove(i);
    (i < args.len()).then(|| args.remove(i))
}

fn mib(b: u64) -> f64 {
    b as f64 / 1048576.0
}

fn pct(a: f64, b: f64) -> f64 {
    if b > 0.0 { 100.0 * a / b } else { 0.0 }
}

#[derive(Clone, Copy)]
struct Frame {
    x0: f64,
    z0: f64,
    w: usize,
    h: usize,
}

impl Frame {
    fn idx(&self, x: f64, z: f64) -> Option<usize> {
        let (cx, cz) = (((x - self.x0) / CELL).floor(), ((z - self.z0) / CELL).floor());
        (cx >= 0.0 && cz >= 0.0 && (cx as usize) < self.w && (cz as usize) < self.h).then(|| cz as usize * self.w + cx as usize)
    }
}

/// Stretch of the world-to-UV map over the triangles of one submesh, in UV
/// units per meter with u scaled by the aspect. Zeros when no triangle has
/// area.
fn rho_of(verts: &[Vertex], idx: &[u32], base: u32) -> Rho {
    let mut tris: Vec<(f64, [f32; NK])> = Vec::with_capacity(idx.len() / 3);
    for t in idx.chunks_exact(3) {
        let v = |i: u32| verts.get((base + i) as usize).copied();
        let (Some(a), Some(b), Some(c)) = (v(t[0]), v(t[1]), v(t[2])) else { continue };
        let e = |p: &Vertex, q: &Vertex| [f64::from(q.pos[0] - p.pos[0]), f64::from(q.pos[1] - p.pos[1]), f64::from(q.pos[2] - p.pos[2])];
        let (e1, e2) = (e(&a, &b), e(&a, &c));
        let dot = |p: &[f64; 3], q: &[f64; 3]| p[0] * q[0] + p[1] * q[1] + p[2] * q[2];
        let (g11, g12, g22) = (dot(&e1, &e1), dot(&e1, &e2), dot(&e2, &e2));
        let det = g11 * g22 - g12 * g12;
        // Twice the area squared; below 1 mm^2 or a sliver counts as no surface.
        if !(det > 4e-12 && det > 1e-10 * g11 * g22) {
            continue;
        }
        let (du1, dv1) = (f64::from(b.uv[0] - a.uv[0]), f64::from(b.uv[1] - a.uv[1]));
        let (du2, dv2) = (f64::from(c.uv[0] - a.uv[0]), f64::from(c.uv[1] - a.uv[1]));
        let qa = (g22 * du1 * du1 - 2.0 * g12 * du1 * du2 + g11 * du2 * du2) / det;
        let qb = (g22 * du1 * dv1 - g12 * (du1 * dv2 + du2 * dv1) + g11 * du2 * dv2) / det;
        let qc = (g22 * dv1 * dv1 - 2.0 * g12 * dv1 * dv2 + g11 * dv2 * dv2) / det;
        let mut s = [0.0f32; NK];
        for (k, out) in s.iter_mut().enumerate() {
            let r = 2f64.powi(k as i32 - 4);
            let (tr, dt) = (r * r * qa + qc, r * r * (qa * qc - qb * qb));
            let lam = 0.5 * (tr - (tr * tr - 4.0 * dt).max(0.0).sqrt());
            *out = if lam.is_finite() && lam > 0.0 { lam.sqrt() as f32 } else { 0.0 };
        }
        tris.push((det.sqrt() * 0.5, s));
    }
    let mut out = [0.0f32; 2 * NK];
    if tris.is_empty() {
        return out;
    }
    let area: f64 = tris.iter().map(|t| t.0).sum();
    let mut col: Vec<(f32, f64)> = Vec::with_capacity(tris.len());
    for k in 0..NK {
        col.clear();
        col.extend(tris.iter().map(|t| (t.1[k], t.0)));
        col.sort_by(|a, b| a.0.total_cmp(&b.0));
        out[k] = col[0].0;
        let mut acc = 0.0;
        out[NK + k] = col[col.len() - 1].0;
        for &(s, a) in &col {
            acc += a;
            if acc >= 0.05 * area {
                out[NK + k] = s;
                break;
            }
        }
    }
    out
}

fn sub_rho(verts: &[Vertex], indices: &[u32], s: &Submesh) -> Rho {
    let l = &s.lods[0];
    let (a, b) = (l.first_index as usize, (l.first_index + l.index_count) as usize);
    indices.get(a..b).map_or([0.0; 2 * NK], |idx| rho_of(verts, idx, s.vertex_base))
}

struct ModelInfo {
    min: [f32; 3],
    max: [f32; 3],
    /// Per submesh: center, radius, first row in the stretch table.
    subs: Vec<([f32; 3], f32, u32)>,
    prefab: bool,
}

#[derive(Default)]
struct Intern {
    model_ids: HashMap<String, u32>,
    models: Vec<Arc<ModelInfo>>,
    mat_ids: HashMap<String, u32>,
    mat_names: Vec<String>,
    rho: Vec<Rho>,
}

#[derive(Clone, Copy)]
struct Draw {
    /// Position in the distance frame, meters.
    x: f32,
    z: f32,
    radius: f32,
    /// One over the largest axis scale of the instance.
    inv_scale: f32,
    /// Row of the stretch table, or `PINNED`.
    rho: u32,
    mat: u32,
    /// 0 model, 1 plant model, 2 curve item, 3 ground (road, terrain, sidewalk).
    kind: u8,
}

#[derive(Default)]
struct SecOut {
    draws: Vec<Draw>,
    road: Vec<u32>,
}

fn xf(o: &[f64; 3], inst: &SectorInstance, v: [f32; 3]) -> [f64; 3] {
    let b = &inst.basis;
    let r = |k: usize| f64::from(inst.local[k] + b[0][k] * v[0] + b[1][k] * v[1] + b[2][k] * v[2]);
    [o[0] + r(0), o[1] + r(1), o[2] + r(2)]
}

fn scale_of(inst: &SectorInstance) -> f32 {
    inst.basis.iter().map(|a| (a[0] * a[0] + a[1] * a[1] + a[2] * a[2]).sqrt()).fold(0.0, f32::max)
}

fn model_info(store: &Store, dec: &mut Decoder, path: &str, rho: &mut Vec<Rho>) -> ModelInfo {
    let mut info = ModelInfo { min: [0.0; 3], max: [0.0; 3], subs: Vec::new(), prefab: path.contains("prefab") };
    if let Some(view) = store.mesh(path, dec).and_then(MeshView::new) {
        info.min = view.header.min;
        info.max = view.header.max;
        for s in view.submeshes() {
            info.subs.push((s.center, s.radius, rho.len() as u32));
            rho.push(sub_rho(view.vertices(), view.indices(), s));
        }
    }
    info
}

/// Marks the cells a world-space triangle covers.
fn mark_tri(df: &Frame, a: [f64; 3], b: [f64; 3], c: [f64; 3], out: &mut Vec<u32>) {
    let len = |p: &[f64; 3], q: &[f64; 3]| ((p[0] - q[0]).powi(2) + (p[2] - q[2]).powi(2)).sqrt();
    let steps = ((len(&a, &b).max(len(&a, &c)).max(len(&b, &c)) / (CELL * 0.5)).ceil() as usize).clamp(1, 2000);
    for i in 0..=steps {
        for j in 0..=steps - i {
            let (u, v) = (i as f64 / steps as f64, j as f64 / steps as f64);
            if let Some(cell) = df.idx(a[0] + (b[0] - a[0]) * u + (c[0] - a[0]) * v, a[2] + (b[2] - a[2]) * u + (c[2] - a[2]) * v) {
                out.push(cell as u32);
            }
        }
    }
}

fn digest(p: &SectorPackage, store: &Store, dec: &mut Decoder, intern: &Mutex<Intern>, df: Frame, prefab_road: bool) -> SecOut {
    let mut out = SecOut::default();
    let nm = p.models.len();
    let (models, mats): (Vec<Arc<ModelInfo>>, Vec<u32>) = {
        let mut g = intern.lock().unwrap();
        let g = &mut *g;
        let models = p
            .models
            .iter()
            .map(|path| {
                if let Some(&id) = g.model_ids.get(path) {
                    return g.models[id as usize].clone();
                }
                let info = Arc::new(model_info(store, dec, path, &mut g.rho));
                g.model_ids.insert(path.clone(), g.models.len() as u32);
                g.models.push(info.clone());
                info
            })
            .collect();
        let mats = p
            .materials
            .iter()
            .map(|path| {
                *g.mat_ids.entry(path.clone()).or_insert_with(|| {
                    g.mat_names.push(path.clone());
                    g.mat_names.len() as u32 - 1
                })
            })
            .collect();
        (models, mats)
    };
    let plant: Vec<bool> = p.models.iter().map(|m| m.contains("vegetation")).collect();
    // Generated meshes: stretch per submesh, road cells.
    let mut gen_subs: Vec<Vec<([f32; 3], f32, Rho)>> = vec![Vec::new(); p.mesh_count()];
    let mut gen_inst = vec![u32::MAX; p.mesh_count()];
    let mut prefab_done = vec![false; p.instances.len()];
    for d in &p.draws {
        if let Some(g) = p.generated_index(d.mesh) {
            gen_inst[g] = d.instance;
        }
    }
    let mut m = CookedMesh::default();
    for g in 0..p.mesh_count() {
        if gen_inst[g] == u32::MAX {
            continue;
        }
        let class = p.mesh_classes.get(g).copied().unwrap_or_default();
        if !matches!(class, MeshClass::Item | MeshClass::Road) {
            continue;
        }
        p.decode_mesh(g, &mut m);
        if class == MeshClass::Item {
            gen_subs[g] = m.submeshes.iter().map(|s| (s.center, s.radius, sub_rho(&m.vertices, &m.indices, s))).collect();
        } else {
            let inst = &p.instances[gen_inst[g] as usize];
            for s in &m.submeshes {
                let l = &s.lods[0];
                let Some(idx) = m.indices.get(l.first_index as usize..(l.first_index + l.index_count) as usize) else { continue };
                for t in idx.chunks_exact(3) {
                    let v = |i: u32| m.vertices.get((s.vertex_base + i) as usize).map(|v| xf(&p.origin, inst, v.pos));
                    if let (Some(a), Some(b), Some(c)) = (v(t[0]), v(t[1]), v(t[2])) {
                        mark_tri(&df, a, b, c, &mut out.road);
                    }
                }
            }
        }
    }
    let mut gen_rows: Vec<(u32, u32, Rho)> = Vec::new();
    for (di, d) in p.draws.iter().enumerate() {
        let Some(inst) = p.instances.get(d.instance as usize) else { continue };
        let Some(&mat) = mats.get(d.material as usize) else { continue };
        let inv_scale = 1.0 / scale_of(inst).max(1e-6);
        let mut push = |center: [f32; 3], radius: f32, rho: u32, kind: u8| {
            let w = xf(&p.origin, inst, center);
            out.draws.push(Draw { x: (w[0] - df.x0) as f32, z: (w[2] - df.z0) as f32, radius: radius / inv_scale, inv_scale, rho, mat, kind });
            out.draws.len() as u32 - 1
        };
        if (d.mesh as usize) < nm {
            let info = &models[d.mesh as usize];
            match info.subs.get(d.submesh as usize) {
                Some(&(c, r, row)) => push(c, r, row, u8::from(plant[d.mesh as usize])),
                None => push([0.0; 3], 0.0, PINNED, u8::from(plant[d.mesh as usize])),
            };
            if prefab_road && info.prefab && !prefab_done[d.instance as usize] {
                // A prefab's whole footprint counts as drivable: its lanes are inside it.
                prefab_done[d.instance as usize] = true;
                let step = (CELL * 0.5) as f32;
                let (sx, sz) = (((info.max[0] - info.min[0]) / step).ceil().max(1.0) as usize, ((info.max[2] - info.min[2]) / step).ceil().max(1.0) as usize);
                for a in 0..=sx {
                    for b in 0..=sz {
                        let v = [info.min[0] + (info.max[0] - info.min[0]) * a as f32 / sx as f32, 0.0, info.min[2] + (info.max[2] - info.min[2]) * b as f32 / sz as f32];
                        let w = xf(&p.origin, inst, v);
                        if let Some(c) = df.idx(w[0], w[2]) {
                            out.road.push(c as u32);
                        }
                    }
                }
            }
        } else if let Some(g) = p.generated_index(d.mesh) {
            match gen_subs[g].get(d.submesh as usize) {
                Some(&(c, r, rho)) => {
                    let at = push(c, r, 0, 2);
                    gen_rows.push((at, di as u32, rho));
                }
                None => {
                    push([0.0; 3], 0.0, PINNED, if p.mesh_classes.get(g).copied().unwrap_or_default() == MeshClass::Item { 2 } else { 3 });
                }
            }
        }
    }
    if !gen_rows.is_empty() {
        let mut g = intern.lock().unwrap();
        for (i, _, rho) in gen_rows {
            out.draws[i as usize].rho = g.rho.len() as u32;
            g.rho.push(rho);
        }
    }
    out.road.sort_unstable();
    out.road.dedup();
    out
}

/// Exact Euclidean distance to the nearest set cell, in meters (Felzenszwalb).
fn edt(set: &[bool], w: usize, h: usize) -> Vec<f32> {
    const INF: f32 = 1e12;
    let mut g: Vec<f32> = set.iter().map(|&s| if s { 0.0 } else { INF }).collect();
    let n = w.max(h);
    let (mut f, mut d, mut v, mut z) = (vec![0.0f64; n], vec![0.0f64; n], vec![0usize; n], vec![0.0f64; n + 1]);
    let mut pass = |f: &[f64], d: &mut [f64]| {
        let n = f.len();
        let mut k = 0usize;
        v[0] = 0;
        z[0] = -4e12;
        z[1] = 4e12;
        for q in 1..n {
            loop {
                let p = v[k];
                let s = ((f[q] + (q * q) as f64) - (f[p] + (p * p) as f64)) / (2.0 * (q as f64 - p as f64));
                if s <= z[k] && k > 0 {
                    k -= 1;
                } else {
                    k += 1;
                    v[k] = q;
                    z[k] = s;
                    z[k + 1] = 4e12;
                    break;
                }
            }
        }
        k = 0;
        for (q, dq) in d.iter_mut().enumerate().take(n) {
            while z[k + 1] < q as f64 {
                k += 1;
            }
            let p = v[k];
            *dq = (q as f64 - p as f64).powi(2) + f[p];
        }
    };
    for x in 0..w {
        for y in 0..h {
            f[y] = f64::from(g[y * w + x]);
        }
        pass(&f[..h], &mut d[..h]);
        for y in 0..h {
            g[y * w + x] = d[y] as f32;
        }
    }
    for y in 0..h {
        for x in 0..w {
            f[x] = f64::from(g[y * w + x]);
        }
        pass(&f[..w], &mut d[..w]);
        for x in 0..w {
            g[y * w + x] = (d[x].sqrt() * CELL) as f32;
        }
    }
    g
}

fn sector_distance(id: SectorId, x: f64, z: f64) -> f64 {
    let (x0, z0) = (f64::from(id.x) * SECTOR, f64::from(id.z) * SECTOR);
    let dx = (x0 - x).max(0.0).max(x - (x0 + SECTOR));
    let dz = (z0 - z).max(0.0).max(z - (z0 + SECTOR));
    (dx * dx + dz * dz).sqrt()
}

struct Tex {
    name: String,
    w: u32,
    h: u32,
    mips: Vec<u64>,
    slot: String,
}

impl Tex {
    fn bytes(&self) -> u64 {
        self.mips.iter().sum()
    }
    /// Levels dropped for a reach value `q` (stretch times distance, UV units).
    fn levels(&self, q: f32, theta: f64, margin: i32) -> usize {
        if self.mips.is_empty() || !(q > 0.0) {
            return 0;
        }
        let lod = (f64::from(q) * f64::from(self.h) * theta).log2().floor() as i32 - margin;
        (lod.max(0) as usize).min(self.mips.len() - 1)
    }
    fn saved(&self, levels: usize) -> u64 {
        self.mips[..levels].iter().sum()
    }
    fn aspect(&self) -> usize {
        ((f64::from(self.w.max(1)) / f64::from(self.h.max(1))).log2().round() as i32).clamp(-4, 4) as usize + 4
    }
}

fn main() -> Result<()> {
    std::thread::spawn(|| {
        std::thread::sleep(Duration::from_secs(570));
        eprintln!("mipceil: hard deadline of 570 s reached, stopping");
        std::process::exit(3);
    });
    let t0 = Instant::now();
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let game = take(&mut args, "--game").or_else(|| std::env::var("WTS_GAME").ok()).unwrap_or_else(|| "F:/Steam/steamapps/common/American Truck Simulator".into());
    let cook = PathBuf::from(take(&mut args, "--cook").unwrap_or_else(|| wts_cook::all::cache_dir().display().to_string()));
    let cache = PathBuf::from(take(&mut args, "--cache").context("--cache DIR is required")?);
    let ro: Vec<PathBuf> = take(&mut args, "--ro").map(|s| s.split(',').map(PathBuf::from).collect()).unwrap_or_default();
    let route_path = take(&mut args, "--route").unwrap_or_else(|| "bench/route-ats-gate.json".into());
    let prefab_road = !args.iter().any(|a| a == "--no-prefab");
    let route: serde_json::Value = serde_json::from_slice(&std::fs::read(&route_path).with_context(|| route_path.clone())?)?;
    let map = route["map"].as_str().unwrap_or("usa").to_string();
    let pts: Vec<[f64; 3]> = route["points"].as_array().context("points")?.iter().filter_map(|p| Some([p[0].as_f64()?, p[1].as_f64()?, p[2].as_f64()?])).collect();

    wts_trace::init("main");
    let vfs = Arc::new(Vfs::open(game.as_ref()).with_context(|| game.clone())?);
    let defs = Arc::new(WorldDefs::load(&vfs));
    let jobs = Jobs::new(0);
    let builder = SectorBuilder::new(vfs, defs, &cook.join("index.wtsi"), &jobs, &map, &cache)?;
    let store = Arc::new(wts_cook::open(&cook.join("index.wtsi"))?);

    let mut ids: Vec<SectorId> = builder.sectors().filter(|&id| pts.iter().any(|p| sector_distance(id, p[0], p[2]) <= LOAD_RADIUS)).collect();
    ids.sort_by_key(|i| (i.x, i.z));
    let (minx, maxx) = (ids.iter().map(|i| i.x).min().unwrap_or(0) - 1, ids.iter().map(|i| i.x).max().unwrap_or(0) + 2);
    let (minz, maxz) = (ids.iter().map(|i| i.z).min().unwrap_or(0) - 1, ids.iter().map(|i| i.z).max().unwrap_or(0) + 2);
    let per = (SECTOR / CELL) as usize;
    let df = Frame { x0: f64::from(minx) * SECTOR, z0: f64::from(minz) * SECTOR, w: (maxx - minx) as usize * per, h: (maxz - minz) as usize * per };
    println!("{} sectors within {LOAD_RADIUS:.0} m of the route; distance grid {}x{} at {CELL} m", ids.len(), df.w, df.h);

    let intern = Mutex::new(Intern::default());
    let next = AtomicUsize::new(0);
    let outs: Mutex<Vec<(usize, SecOut)>> = Mutex::new(Vec::new());
    std::thread::scope(|s| {
        for _ in 0..6 {
            s.spawn(|| {
                let mut dec = Decoder::new().expect("zstd");
                loop {
                    let i = next.fetch_add(1, Ordering::Relaxed);
                    let Some(&id) = ids.get(i) else { break };
                    let key = builder.key(id);
                    let name = builder.cache_path(id).file_name().map(PathBuf::from).unwrap_or_default();
                    let from_ro = ro.iter().find_map(|d| builder.decode(&std::fs::read(d.join(&name)).ok()?, key, Instant::now()));
                    let pkg = match from_ro.map(Ok).unwrap_or_else(|| builder.build(id)) {
                        Ok(p) => p,
                        Err(e) => {
                            eprintln!("sector {} {}: {e:#}", id.x, id.z);
                            continue;
                        }
                    };
                    let o = digest(&pkg, &store, &mut dec, &intern, df, prefab_road);
                    outs.lock().unwrap().push((i, o));
                }
            });
        }
    });
    let mut outs = outs.into_inner().unwrap();
    outs.sort_by_key(|o| o.0);
    let intern = intern.into_inner().unwrap();
    println!("sectors read in {:.0} s: {} of {}; {} models, {} materials, {} draws", t0.elapsed().as_secs_f32(), outs.len(), ids.len(), intern.models.len(), intern.mat_names.len(), outs.iter().map(|o| o.1.draws.len()).sum::<usize>());

    // Drivable cells: road meshes, prefab footprints, the route, and every
    // sector that was not read (its roads are unknown, so it counts as road).
    let mut road = vec![false; df.w * df.h];
    let loaded: std::collections::HashSet<(i32, i32)> = outs.iter().map(|o| (ids[o.0].x, ids[o.0].z)).collect();
    for sz in minz..maxz {
        for sx in minx..maxx {
            if !loaded.contains(&(sx, sz)) {
                let (cx, cz) = ((sx - minx) as usize * per, (sz - minz) as usize * per);
                for y in cz..cz + per {
                    road[y * df.w + cx..y * df.w + cx + per].fill(true);
                }
            }
        }
    }
    let mut road_cells = 0usize;
    for (_, o) in &mut outs {
        road_cells += o.road.len();
        for &c in &o.road {
            road[c as usize] = true;
        }
        o.road = Vec::new();
    }
    for w in pts.windows(2) {
        let steps = (((w[1][0] - w[0][0]).powi(2) + (w[1][2] - w[0][2]).powi(2)).sqrt() / (CELL * 0.5)).ceil().max(1.0) as usize;
        for s in 0..=steps {
            let t = s as f64 / steps as f64;
            if let Some(c) = df.idx(w[0][0] + (w[1][0] - w[0][0]) * t, w[0][2] + (w[1][2] - w[0][2]) * t) {
                road[c] = true;
            }
        }
    }
    let road_d = edt(&road, df.w, df.h);
    drop(road);
    println!("road and prefab cells: {road_cells} ({:.1} km2); distance grid done at {:.0} s", road_cells as f64 * CELL * CELL / 1e6, t0.elapsed().as_secs_f32());

    // Materials to textures.
    let mut dec = Decoder::new()?;
    let mut tex_ids: HashMap<String, u32> = HashMap::new();
    let mut texs: Vec<Tex> = Vec::new();
    let mut mat_tex: Vec<Vec<u32>> = Vec::with_capacity(intern.mat_names.len());
    let mut mat_missing = 0;
    for name in &intern.mat_names {
        let mut list = Vec::new();
        match store.material(wts_world::terrain::split_tint(name).0, &mut dec).and_then(MaterialView::new) {
            Some(view) => {
                for (slot, _, path) in view.textures() {
                    let id = *tex_ids.entry(path.to_string()).or_insert_with(|| {
                        texs.push(Tex { name: path.to_string(), w: 0, h: 0, mips: Vec::new(), slot: slot.to_string() });
                        texs.len() as u32 - 1
                    });
                    list.push(id);
                }
            }
            None => mat_missing += 1,
        }
        mat_tex.push(list);
    }
    // Sizes of every mip level, from the cooked texture headers.
    {
        let next = AtomicUsize::new(0);
        let found: Mutex<Vec<(usize, u32, u32, Vec<u64>)>> = Mutex::new(Vec::new());
        std::thread::scope(|s| {
            for _ in 0..8 {
                s.spawn(|| {
                    let mut dec = Decoder::new().expect("zstd");
                    let mut local = Vec::new();
                    loop {
                        let i = next.fetch_add(1, Ordering::Relaxed);
                        let Some(t) = texs.get(i) else { break };
                        if let Some(v) = store.texture(&t.name, &mut dec).and_then(TextureView::new) {
                            let mips = (0..v.header.mip_count as usize).map(|l| v.mip(l).len() as u64).collect();
                            local.push((i, v.header.width, v.header.height, mips));
                        }
                    }
                    found.lock().unwrap().extend(local);
                });
            }
        });
        for (i, w, h, mips) in found.into_inner().unwrap() {
            texs[i].w = w;
            texs[i].h = h;
            texs[i].mips = mips;
        }
    }
    let tex_total: u64 = texs.iter().map(Tex::bytes).sum();
    let chain: BTreeMap<usize, usize> = texs.iter().fold(BTreeMap::new(), |mut m, t| {
        *m.entry(t.mips.len()).or_default() += 1;
        m
    });
    println!(
        "textures named by the materials: {} ({:.0} MiB as stored on the GPU, all levels; level 0 is {:.1} %); not in the store: {}; materials not in the store: {mat_missing}; textures read at {:.0} s",
        texs.len(),
        mib(tex_total),
        pct(texs.iter().filter_map(|t| t.mips.first()).sum::<u64>() as f64, tex_total as f64),
        texs.iter().filter(|t| t.mips.is_empty()).count(),
        t0.elapsed().as_secs_f32()
    );
    println!("levels per texture (levels: textures): {chain:?}");

    // Per sector and texture: the smallest reach (stretch x distance) of any
    // placement, for the smallest stretch [0] and the 5 % stretch [1], and
    // whether a ground mesh uses it.
    #[derive(Clone, Copy)]
    struct Use {
        q: [f32; 2],
        ground: bool,
        kinds: u8,
        /// Closest any placement that uses it comes to a drivable cell, meters.
        near: f32,
    }
    let margin_m = (CELL * std::f64::consts::SQRT_2) as f32;
    let mut uses: Vec<HashMap<u32, Use>> = Vec::with_capacity(outs.len());
    // Draw counts and distance histogram by kind.
    let mut dist_hist = [[0u64; 7]; 4];
    let edges = [0.0f32, 25.0, 50.0, 100.0, 200.0, 400.0, 800.0];
    for (_, o) in &outs {
        let mut per_mat: HashMap<u32, (Rho, bool, u8, f32)> = HashMap::new();
        for d in &o.draws {
            let Some(c) = df.idx(df.x0 + f64::from(d.x), df.z0 + f64::from(d.z)) else { continue };
            let dist = (road_d[c] - d.radius - margin_m).max(0.0);
            dist_hist[d.kind as usize][edges.iter().rposition(|&e| dist >= e).unwrap_or(0)] += 1;
            let e = per_mat.entry(d.mat).or_insert(([f32::MAX; 2 * NK], false, 0, f32::MAX));
            e.2 |= 1 << d.kind;
            e.3 = e.3.min(dist);
            if d.kind == 3 || d.rho == PINNED {
                e.0 = [0.0; 2 * NK];
                e.1 |= d.kind == 3;
                continue;
            }
            let rho = &intern.rho[d.rho as usize];
            for k in 0..2 * NK {
                e.0[k] = e.0[k].min(rho[k] * d.inv_scale * dist);
            }
        }
        let mut m: HashMap<u32, Use> = HashMap::new();
        for (mat, (q, ground, kinds, near)) in per_mat {
            for &t in &mat_tex[mat as usize] {
                let a = texs[t as usize].aspect();
                let u = m.entry(t).or_insert(Use { q: [f32::MAX; 2], ground: false, kinds: 0, near: f32::MAX });
                u.q = [u.q[0].min(q[a]), u.q[1].min(q[NK + a])];
                u.ground |= ground;
                u.kinds |= kinds;
                u.near = u.near.min(near);
            }
        }
        uses.push(m);
    }
    println!("\ndraws by distance from the nearest drivable cell (bounding sphere edge, less {margin_m:.1} m for the grid):");
    println!("{:<12} {:>10} {:>9} {:>9} {:>9} {:>9} {:>9} {:>9} {:>9}", "kind", "draws", "0-25 m", "25-50", "50-100", "100-200", "200-400", "400-800", "800+");
    for (k, name) in ["model", "plant model", "curve item", "ground"].iter().enumerate() {
        let n: u64 = dist_hist[k].iter().sum();
        print!("{name:<12} {n:>10}");
        for b in dist_hist[k] {
            print!(" {:>8.1}%", pct(b as f64, n as f64));
        }
        println!();
    }

    // Global use: the smallest reach over all sectors.
    let mut global: HashMap<u32, Use> = HashMap::new();
    for m in &uses {
        for (&t, u) in m {
            let g = global.entry(t).or_insert(Use { q: [f32::MAX; 2], ground: false, kinds: 0, near: f32::MAX });
            g.q = [g.q[0].min(u.q[0]), g.q[1].min(u.q[1])];
            g.ground |= u.ground;
            g.kinds |= u.kinds;
            g.near = g.near.min(u.near);
        }
    }

    // Why the ceiling rarely moves: how close the closest placement of each
    // texture stands, whatever its texel density.
    {
        let mut pair = [0u64; 7];
        let mut one = [0u64; 7];
        let bin = |d: f32| edges.iter().rposition(|&e| d >= e).unwrap_or(0);
        for m in &uses {
            for (&t, u) in m {
                pair[bin(u.near)] += texs[t as usize].bytes();
            }
        }
        for (&t, u) in &global {
            one[bin(u.near)] += texs[t as usize].bytes();
        }
        println!("\ntexture bytes by the distance of the texture's closest placement (prefab footprints count as drivable: {prefab_road}):");
        println!("{:<12} {:>9} {:>9} {:>9} {:>9} {:>9} {:>9} {:>9}", "", "0-25 m", "25-50", "50-100", "100-200", "200-400", "400-800", "800+");
        for (name, row) in [("per sector", pair), ("one copy", one)] {
            let n: u64 = row.iter().sum();
            print!("{name:<12}");
            for b in row {
                print!(" {:>8.1}%", pct(b as f64, n as f64));
            }
            println!();
        }
        // Texel density of the model submeshes, for a 1024 texel square texture.
        let mut dens: Vec<f32> = intern.rho.iter().map(|r| r[4] * 1024.0).collect();
        dens.sort_by(f32::total_cmp);
        let zero = dens.iter().filter(|&&d| d <= 0.0).count();
        let at = |p: f64| dens[((dens.len() - 1) as f64 * p) as usize];
        println!("smallest stretch per submesh, as texels per meter of a 1024 texture: {} submeshes, {:.1} % zero; 10 % {:.0}, median {:.0}, 90 % {:.0}", dens.len(), pct(zero as f64, dens.len() as f64), at(0.1), at(0.5), at(0.9));
        let mut dens: Vec<f32> = intern.rho.iter().map(|r| r[NK + 4] * 1024.0).collect();
        dens.sort_by(f32::total_cmp);
        let at = |p: f64| dens[((dens.len() - 1) as f64 * p) as usize];
        println!("5 % stretch per submesh, same unit: 10 % {:.0}, median {:.0}, 90 % {:.0}", at(0.1), at(0.5), at(0.9));
    }

    let theta = (std::f64::consts::PI / 3.0) / 2160.0;
    // Smallest angle one pixel covers: the screen corner along the radial
    // direction, 16:9 at 60 degrees vertical.
    let half = (std::f64::consts::PI / 6.0).tan();
    let corner2 = half * half * (1.0 + (16.0f64 / 9.0).powi(2));
    let theta_corner = (2.0 * half / 2160.0) / (1.0 + corner2);
    println!("\ntheta_px = {theta:.3e} rad (report); smallest pixel angle at the screen corner = {theta_corner:.3e} rad");

    let variants: [(&str, f64, i32, usize); 6] = [
        ("report formula: 4K, 1 level margin, smallest stretch", theta, 1, 0),
        ("no margin", theta, 0, 0),
        ("2 levels margin", theta, 2, 0),
        ("corner pixel angle, 1 level margin", theta_corner, 1, 0),
        ("5 % stretch in place of smallest, 1 level margin", theta, 1, 1),
        ("1080p, 1 level margin", theta * 2.0, 1, 0),
    ];
    println!("\n== G. Texture bytes above the mip ceiling ==");
    println!("{:<54} {:>14} {:>10} {:>8} {:>14} {:>10} {:>8}", "variant", "per-sector MiB", "saved MiB", "%", "one-copy MiB", "saved MiB", "%");
    for (name, th, margin, v) in variants {
        let (mut tot, mut sav) = (0u64, 0u64);
        for m in &uses {
            for (&t, u) in m {
                let tx = &texs[t as usize];
                tot += tx.bytes();
                sav += tx.saved(tx.levels(u.q[v], th, margin));
            }
        }
        let (mut gt, mut gs) = (0u64, 0u64);
        for (&t, u) in &global {
            let tx = &texs[t as usize];
            gt += tx.bytes();
            gs += tx.saved(tx.levels(u.q[v], th, margin));
        }
        println!("{name:<54} {:>14.0} {:>10.0} {:>8.2} {:>14.0} {:>10.0} {:>8.2}", mib(tot), mib(sav), pct(sav as f64, tot as f64), mib(gt), mib(gs), pct(gs as f64, gt as f64));
    }
    println!("per-sector: every sector keeps its own copy of each texture it uses, cut to that sector's ceiling. one-copy: one shared copy, cut to the lowest ceiling of any sector.");

    // Everything below uses the report formula.
    let lv = |t: u32, u: &Use| texs[t as usize].levels(u.q[0], theta, 1);
    println!("\nper sector (report formula):");
    println!("{:>10} {:>9} {:>10} {:>10} {:>7} {:>22}", "sector", "textures", "MiB", "saved MiB", "%", "textures losing 1+");
    let mut tex_saved: HashMap<u32, (u64, u32, usize, usize)> = HashMap::new();
    let mut pair_hist = [0u64; 4];
    let mut pair_bytes = [0u64; 4];
    let (mut ground_bytes, mut all_bytes, mut noground_saved) = (0u64, 0u64, 0u64);
    let mut by_kind: BTreeMap<u8, (u64, u64, u64)> = BTreeMap::new();
    let mut by_slot: BTreeMap<String, (u64, u64, u64)> = BTreeMap::new();
    let mut sector_pct: Vec<f64> = Vec::new();
    for (si, m) in uses.iter().enumerate() {
        let id = ids[outs[si].0];
        let (mut tot, mut sav, mut n) = (0u64, 0u64, 0u32);
        for (&t, u) in m {
            let tx = &texs[t as usize];
            let l = lv(t, u);
            let s = tx.saved(l);
            tot += tx.bytes();
            sav += s;
            n += u32::from(l > 0);
            pair_hist[l.min(3)] += 1;
            pair_bytes[l.min(3)] += tx.bytes();
            all_bytes += tx.bytes();
            if u.ground {
                ground_bytes += tx.bytes();
            } else {
                noground_saved += s;
            }
            let e = tex_saved.entry(t).or_insert((0, 0, usize::MAX, 0));
            *e = (e.0 + s, e.1 + 1, e.2.min(l), e.3.max(l));
            let k = by_kind.entry(u.kinds).or_default();
            *k = (k.0 + 1, k.1 + tx.bytes(), k.2 + s);
            let k = by_slot.entry(tx.slot.clone()).or_default();
            *k = (k.0 + 1, k.1 + tx.bytes(), k.2 + s);
        }
        sector_pct.push(pct(sav as f64, tot as f64));
        println!("{:>5},{:<4} {:>9} {:>10.0} {:>10.1} {:>7.2} {:>22}", id.x, id.z, m.len(), mib(tot), mib(sav), pct(sav as f64, tot as f64), n);
    }
    sector_pct.sort_by(f64::total_cmp);
    if !sector_pct.is_empty() {
        println!("sector share saved: min {:.2} %, median {:.2} %, max {:.2} %", sector_pct[0], sector_pct[sector_pct.len() / 2], sector_pct[sector_pct.len() - 1]);
    }
    println!("\nlevels lost, per (sector, texture) pair:  0: {} ({:.0} MiB)  1: {} ({:.0} MiB)  2: {} ({:.0} MiB)  3+: {} ({:.0} MiB)", pair_hist[0], mib(pair_bytes[0]), pair_hist[1], mib(pair_bytes[1]), pair_hist[2], mib(pair_bytes[2]), pair_hist[3], mib(pair_bytes[3]));
    let mut gh = [0u64; 4];
    let mut gb = [0u64; 4];
    for (&t, u) in &global {
        let l = lv(t, u).min(3);
        gh[l] += 1;
        gb[l] += texs[t as usize].bytes();
    }
    println!("levels lost, per texture (one shared copy): 0: {} ({:.0} MiB)  1: {} ({:.0} MiB)  2: {} ({:.0} MiB)  3+: {} ({:.0} MiB)", gh[0], mib(gb[0]), gh[1], mib(gb[1]), gh[2], mib(gb[2]), gh[3], mib(gb[3]));
    println!(
        "pairs whose texture a ground mesh (road, terrain, sidewalk) uses in that sector, held at level 0: {:.0} MiB = {:.1} % of per-sector bytes; saved share of the rest: {:.2} %",
        mib(ground_bytes),
        pct(ground_bytes as f64, all_bytes as f64),
        pct(noground_saved as f64, (all_bytes - ground_bytes) as f64)
    );
    println!("\nper-sector pairs by who uses the texture in the sector (m = model, p = plant model, c = curve item, g = ground):");
    for (k, (n, b, s)) in &by_kind {
        let name: String = ["m", "p", "c", "g"].iter().enumerate().filter(|(i, _)| k & (1 << i) != 0).map(|(_, s)| *s).collect::<Vec<_>>().join("+");
        println!("{name:<10} {n:>7} pairs {:>9.0} MiB  saved {:>8.1} MiB ({:.2} %)", mib(*b), mib(*s), pct(*s as f64, *b as f64));
    }
    println!("\nper-sector pairs by the material slot the texture was first seen in:");
    for (k, (n, b, s)) in &by_slot {
        println!("{k:<24} {n:>7} pairs {:>9.0} MiB  saved {:>8.1} MiB ({:.2} %)", mib(*b), mib(*s), pct(*s as f64, *b as f64));
    }
    println!("\ntop ten textures by bytes saved (summed over the sectors that use them):");
    println!("{:>10} {:>9} {:>8} {:>12} {:>10}  texture", "saved MiB", "size", "sectors", "levels lost", "one copy");
    let mut top: Vec<(u32, (u64, u32, usize, usize))> = tex_saved.into_iter().collect();
    top.sort_by_key(|t| std::cmp::Reverse(t.1.0));
    for (t, (s, n, lo, hi)) in top.iter().take(10) {
        let tx = &texs[*t as usize];
        println!("{:>10.1} {:>4}x{:<4} {:>8} {:>9}..{:<2} {:>10}  {}", mib(*s), tx.w, tx.h, n, lo, hi, lv(*t, &global[t]), tx.name);
    }
    println!("\ndone in {:.0} s", t0.elapsed().as_secs_f32());
    Ok(())
}
