//! Measurements for `docs/ideas.md`, all from one pass over the sector
//! packages the gate route loads.
//!
//! ```text
//! corridor [--route FILE] [--game DIR] [--cook DIR] [--cache DIR] [--ro DIR[,DIR]]
//! ```
//!
//! `--ro` folders are sector caches that are only read; a sector missing
//! there (or with another key) is built into `--cache`. Ends itself after
//! 570 s.
//!
//! What it prints:
//! - A: how much of what the streamer loads lies within R of the route.
//! - B: how close any road ever comes to each model and texture.
//! - C: how many objects terrain hides from every camera spot on the route.
//! - D: from how many compass directions roads can see each object.
//! - E: sector reloads under a memory budget, eviction with and without
//!   knowledge of the route ahead.
//! - F: decode time of generated meshes and how many are identical copies.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use wts_cook::blob::{MaterialView, MeshView};
use wts_cook::{CookedMesh, Decoder, Store};
use wts_formats::defs::WorldDefs;
use wts_formats::vfs::Vfs;
use wts_jobs::Jobs;
use wts_stream::SectorId;
use wts_world::{MeshClass, SectorBuilder, SectorInstance, SectorPackage};

const SECTOR: f64 = 4000.0;
const LOAD_RADIUS: f64 = 5500.0;
const UNLOAD_RADIUS: f64 = 7500.0;
/// Cell of the distance grids, metres.
const CELL: f64 = 25.0;
/// Cell of the terrain height grid, metres.
const HCELL: f64 = 8.0;
/// Terrain must stand this far above a sight line to block it, metres.
static BIAS_MM: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(1000);

const C_ITEM: u8 = 0;
const C_PLANT: u8 = 1;
const C_PREFAB: u8 = 2;
const C_ROAD: u8 = 3;
const C_TERRAIN: u8 = 4;
const C_CURVE: u8 = 6;
const C_SIDEWALK: u8 = 7;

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
    cell: f64,
    w: usize,
    h: usize,
}

impl Frame {
    fn new(x0: f64, z0: f64, x1: f64, z1: f64, cell: f64) -> Self {
        Frame { x0, z0, cell, w: ((x1 - x0) / cell).ceil() as usize, h: ((z1 - z0) / cell).ceil() as usize }
    }
    fn idx(&self, x: f64, z: f64) -> Option<usize> {
        let (cx, cz) = (((x - self.x0) / self.cell).floor(), ((z - self.z0) / self.cell).floor());
        (cx >= 0.0 && cz >= 0.0 && (cx as usize) < self.w && (cz as usize) < self.h).then(|| cz as usize * self.w + cx as usize)
    }
    fn center(&self, i: usize) -> (f64, f64) {
        (self.x0 + ((i % self.w) as f64 + 0.5) * self.cell, self.z0 + ((i / self.w) as f64 + 0.5) * self.cell)
    }
}

#[derive(Clone, Copy)]
struct Obj {
    x: f64,
    z: f64,
    top: f32,
    radius: f32,
    tris: u32,
    bytes: u32,
    /// Global model number, or `u32::MAX` for a generated mesh.
    model: u32,
    class: u8,
}

struct ModelInfo {
    min: [f32; 3],
    max: [f32; 3],
    sub_tris: Vec<u32>,
    stored: u32,
    class: u8,
}

#[derive(Default)]
struct Intern {
    model_ids: HashMap<String, u32>,
    models: Vec<Arc<ModelInfo>>,
    model_names: Vec<String>,
    mat_ids: HashMap<String, u32>,
    mat_names: Vec<String>,
}

#[derive(Default)]
struct SecOut {
    objs: Vec<Obj>,
    /// (object number in `objs`, global material) for generated meshes.
    gen_mats: Vec<(u32, u32)>,
    model_mats: HashSet<(u32, u32)>,
    heights: HashMap<u32, f32>,
    road: HashSet<u32>,
    pkg_bytes: u64,
    decoded_bytes: u64,
    cached: bool,
    /// Decode time of baked meshes and of recipes, milliseconds.
    decode_ms: [f64; 2],
    /// Per generated mesh: content hash, mesh class, decoded bytes, recipe, stored bytes.
    dups: Vec<(u64, u8, u64, bool, u64)>,
}

fn xf(o: &[f64; 3], inst: &SectorInstance, v: [f32; 3]) -> [f64; 3] {
    let b = &inst.basis;
    let r = |k: usize| f64::from(inst.local[k] + b[0][k] * v[0] + b[1][k] * v[1] + b[2][k] * v[2]);
    [o[0] + r(0), o[1] + r(1), o[2] + r(2)]
}

/// Centre (x, z), top height and radius of a box under an instance.
fn placed(o: &[f64; 3], inst: &SectorInstance, min: [f32; 3], max: [f32; 3]) -> (f64, f64, f32, f32) {
    let (mut lo, mut hi) = ([f64::MAX; 3], [f64::MIN; 3]);
    for c in 0..8 {
        let v = [if c & 1 == 0 { min[0] } else { max[0] }, if c & 2 == 0 { min[1] } else { max[1] }, if c & 4 == 0 { min[2] } else { max[2] }];
        let p = xf(o, inst, v);
        for k in 0..3 {
            lo[k] = lo[k].min(p[k]);
            hi[k] = hi[k].max(p[k]);
        }
    }
    let r = 0.5 * ((hi[0] - lo[0]).powi(2) + (hi[2] - lo[2]).powi(2)).sqrt();
    (0.5 * (lo[0] + hi[0]), 0.5 * (lo[2] + hi[2]), hi[1] as f32, r as f32)
}

fn model_info(store: &Store, dec: &mut Decoder, path: &str) -> ModelInfo {
    let class = if path.contains("vegetation") {
        C_PLANT
    } else if path.contains("prefab") {
        C_PREFAB
    } else {
        C_ITEM
    };
    let stored = store.find(path).map_or(0, |e| e.stored_len);
    let mut info = ModelInfo { min: [0.0; 3], max: [0.0; 3], sub_tris: Vec::new(), stored, class };
    if let Some(view) = store.mesh(path, dec).and_then(MeshView::new) {
        let (mut lo, mut hi) = ([f32::MAX; 3], [f32::MIN; 3]);
        for v in view.vertices() {
            for k in 0..3 {
                lo[k] = lo[k].min(v.pos[k]);
                hi[k] = hi[k].max(v.pos[k]);
            }
        }
        if lo[0] <= hi[0] {
            info.min = lo;
            info.max = hi;
        }
        info.sub_tris = view.submeshes().iter().map(|s| s.lods[0].index_count / 3).collect();
    }
    info
}

#[allow(clippy::too_many_arguments)]
fn digest(p: &SectorPackage, store: &Store, dec: &mut Decoder, intern: &Mutex<Intern>, hf: Frame, df: Frame) -> SecOut {
    let mut out = SecOut { pkg_bytes: p.bytes(), cached: p.info.cached, ..Default::default() };
    let nm = p.models.len();
    // Global numbers of this package's models and materials.
    let (models, mats): (Vec<(u32, Arc<ModelInfo>)>, Vec<u32>) = {
        let mut g = intern.lock().unwrap();
        let models = p
            .models
            .iter()
            .map(|path| {
                if let Some(&id) = g.model_ids.get(path) {
                    return (id, g.models[id as usize].clone());
                }
                let info = Arc::new(model_info(store, dec, path));
                let id = g.models.len() as u32;
                g.model_ids.insert(path.clone(), id);
                g.model_names.push(path.clone());
                g.models.push(info.clone());
                (id, info)
            })
            .collect();
        let mats = p
            .materials
            .iter()
            .map(|path| {
                if let Some(&id) = g.mat_ids.get(path) {
                    return id;
                }
                let id = g.mat_names.len() as u32;
                g.mat_ids.insert(path.clone(), id);
                g.mat_names.push(path.clone());
                id
            })
            .collect();
        (models, mats)
    };
    let n = p.instances.len();
    let mut inst_mesh = vec![u32::MAX; n];
    let mut inst_tris = vec![0u32; n];
    let mut inst_draws = vec![0u32; n];
    let mut gen_inst = vec![u32::MAX; p.mesh_count()];
    let mut gen_draws = vec![0u32; p.mesh_count()];
    let mut gen_mat_local: Vec<(u32, u32)> = Vec::new();
    for d in &p.draws {
        let i = d.instance as usize;
        if (d.mesh as usize) < nm {
            inst_mesh[i] = d.mesh;
            inst_draws[i] += 1;
            let (gid, info) = &models[d.mesh as usize];
            inst_tris[i] += info.sub_tris.get(d.submesh as usize).copied().unwrap_or(0);
            if let Some(&m) = mats.get(d.material as usize) {
                out.model_mats.insert((*gid, m));
            }
        } else if let Some(g) = p.generated_index(d.mesh) {
            gen_inst[g] = d.instance;
            gen_draws[g] += 1;
            if let Some(&m) = mats.get(d.material as usize) {
                gen_mat_local.push((g as u32, m));
            }
        }
    }
    for i in 0..n {
        if inst_mesh[i] == u32::MAX {
            continue;
        }
        let (gid, info) = &models[inst_mesh[i] as usize];
        let inst = &p.instances[i];
        let (x, z, top, radius) = placed(&p.origin, inst, info.min, info.max);
        out.objs.push(Obj { x, z, top, radius, tris: inst_tris[i], bytes: 48 + 16 * inst_draws[i], model: *gid, class: info.class });
        if info.class == C_PREFAB {
            // A prefab's footprint counts as road: its lanes are inside it.
            let (sx, sz) = (((info.max[0] - info.min[0]) / 12.5).ceil().max(1.0) as usize, ((info.max[2] - info.min[2]) / 12.5).ceil().max(1.0) as usize);
            for a in 0..=sx {
                for b in 0..=sz {
                    let v = [info.min[0] + (info.max[0] - info.min[0]) * a as f32 / sx as f32, 0.0, info.min[2] + (info.max[2] - info.min[2]) * b as f32 / sz as f32];
                    let w = xf(&p.origin, inst, v);
                    if let Some(c) = df.idx(w[0], w[2]) {
                        out.road.insert(c as u32);
                    }
                }
            }
        }
    }
    let mut gen_obj = vec![u32::MAX; p.mesh_count()];
    let mut m = CookedMesh::default();
    for g in 0..p.mesh_count() {
        if gen_inst[g] == u32::MAX {
            continue;
        }
        let t = Instant::now();
        p.decode_mesh(g, &mut m);
        let recipe = p.mesh_is_recipe(g);
        out.decode_ms[usize::from(recipe)] += t.elapsed().as_secs_f64() * 1000.0;
        out.decoded_bytes += (m.vertices.len() * 24 + m.indices.len() * 4) as u64;
        // Content hash of the decoded mesh (FNV-1a over 32-bit words).
        let mut h = 0xcbf2_9ce4_8422_2325u64 ^ m.vertices.len() as u64;
        let mut eat = |w: u32| h = (h ^ u64::from(w)).wrapping_mul(0x0100_0000_01b3);
        for v in &m.vertices {
            for w in [v.pos[0].to_bits(), v.pos[1].to_bits(), v.pos[2].to_bits(), v.normal, v.uv[0].to_bits(), v.uv[1].to_bits()] {
                eat(w);
            }
        }
        m.indices.iter().for_each(|&i| eat(i));
        let mesh_class = p.mesh_classes.get(g).copied().unwrap_or_default() as u8;
        out.dups.push((h, mesh_class, (m.vertices.len() * 24 + m.indices.len() * 4) as u64, recipe, p.mesh_stored_bytes(g) as u64));
        let inst = &p.instances[gen_inst[g] as usize];
        let class = match p.mesh_classes.get(g).copied().unwrap_or_default() {
            MeshClass::Road => C_ROAD,
            MeshClass::Terrain => C_TERRAIN,
            MeshClass::Patch => C_TERRAIN,
            MeshClass::Item => C_CURVE,
            MeshClass::Sidewalk => C_SIDEWALK,
            MeshClass::Decor => C_CURVE,
        };
        let (x, z, top, radius) = placed(&p.origin, inst, m.min, m.max);
        let tris: u32 = m.submeshes.iter().map(|s| s.lods[0].index_count / 3).sum();
        gen_obj[g] = out.objs.len() as u32;
        out.objs.push(Obj { x, z, top, radius, tris, bytes: 48 + 16 * gen_draws[g] + p.mesh_stored_bytes(g) as u32, model: u32::MAX, class });
        if class == C_ROAD {
            for v in &m.vertices {
                let w = xf(&p.origin, inst, v.pos);
                if let Some(c) = df.idx(w[0], w[2]) {
                    out.road.insert(c as u32);
                }
            }
        }
        if class == C_TERRAIN {
            for s in &m.submeshes {
                let l = &s.lods[0];
                let idx = &m.indices[l.first_index as usize..(l.first_index + l.index_count) as usize];
                for t in idx.chunks_exact(3) {
                    let a = xf(&p.origin, inst, m.vertices[(s.vertex_base + t[0]) as usize].pos);
                    let b = xf(&p.origin, inst, m.vertices[(s.vertex_base + t[1]) as usize].pos);
                    let c = xf(&p.origin, inst, m.vertices[(s.vertex_base + t[2]) as usize].pos);
                    let len = |p: &[f64; 3], q: &[f64; 3]| ((p[0] - q[0]).powi(2) + (p[2] - q[2]).powi(2)).sqrt();
                    let steps = ((len(&a, &b).max(len(&a, &c)).max(len(&b, &c)) / (HCELL * 0.5)).ceil() as usize).clamp(1, 400);
                    for i in 0..=steps {
                        for j in 0..=steps - i {
                            let (u, v) = (i as f64 / steps as f64, j as f64 / steps as f64);
                            let q = [a[0] + (b[0] - a[0]) * u + (c[0] - a[0]) * v, a[1] + (b[1] - a[1]) * u + (c[1] - a[1]) * v, a[2] + (b[2] - a[2]) * u + (c[2] - a[2]) * v];
                            if let Some(cell) = hf.idx(q[0], q[2]) {
                                let e = out.heights.entry(cell as u32).or_insert(f32::NEG_INFINITY);
                                *e = e.max(q[1] as f32);
                            }
                        }
                    }
                }
            }
        }
    }
    for (g, mat) in gen_mat_local {
        if gen_obj[g as usize] != u32::MAX {
            out.gen_mats.push((gen_obj[g as usize], mat));
        }
    }
    out
}

/// Squared distance to the nearest set cell, in cells (Felzenszwalb and
/// Huttenlocher, "Distance Transforms of Sampled Functions", 2012).
fn edt(set: &[bool], w: usize, h: usize) -> Vec<f32> {
    const INF: f64 = 1e12;
    let mut g: Vec<f64> = set.iter().map(|&s| if s { 0.0 } else { INF }).collect();
    let n = w.max(h);
    let (mut f, mut d, mut v, mut z) = (vec![0.0f64; n], vec![0.0f64; n], vec![0usize; n], vec![0.0f64; n + 1]);
    let mut pass = |f: &[f64], d: &mut [f64]| {
        let n = f.len();
        let mut k = 0usize;
        v[0] = 0;
        z[0] = -INF * 4.0;
        z[1] = INF * 4.0;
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
                    z[k + 1] = INF * 4.0;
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
            f[y] = g[y * w + x];
        }
        pass(&f[..h], &mut d[..h]);
        for y in 0..h {
            g[y * w + x] = d[y];
        }
    }
    for y in 0..h {
        f[..w].copy_from_slice(&g[y * w..(y + 1) * w]);
        pass(&f[..w], &mut d[..w]);
        g[y * w..(y + 1) * w].copy_from_slice(&d[..w]);
    }
    g.iter().map(|&v| (v.sqrt() * CELL) as f32).collect()
}

fn sector_distance(id: SectorId, x: f64, z: f64) -> f64 {
    let (x0, z0) = (f64::from(id.x) * SECTOR, f64::from(id.z) * SECTOR);
    let dx = (x0 - x).max(0.0).max(x - (x0 + SECTOR));
    let dz = (z0 - z).max(0.0).max(z - (z0 + SECTOR));
    (dx * dx + dz * dz).sqrt()
}

fn main() -> Result<()> {
    std::thread::spawn(|| {
        std::thread::sleep(Duration::from_secs(570));
        eprintln!("corridor: hard deadline of 570 s reached, stopping");
        std::process::exit(3);
    });
    let t0 = Instant::now();
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let game = take(&mut args, "--game").or_else(|| std::env::var("WTS_GAME").ok()).unwrap_or_else(|| "F:/Steam/steamapps/common/American Truck Simulator".into());
    let cook = PathBuf::from(take(&mut args, "--cook").unwrap_or_else(|| wts_cook::all::cache_dir().display().to_string()));
    let cache = PathBuf::from(take(&mut args, "--cache").context("--cache DIR is required")?);
    let ro: Vec<PathBuf> = take(&mut args, "--ro").map(|s| s.split(',').map(PathBuf::from).collect()).unwrap_or_default();
    if let Some(b) = take(&mut args, "--bias").and_then(|b| b.parse::<f32>().ok()) {
        BIAS_MM.store((b * 1000.0) as u32, Ordering::Relaxed);
    }
    #[allow(non_snake_case)]
    let BIAS = BIAS_MM.load(Ordering::Relaxed) as f32 / 1000.0;
    let route_path = take(&mut args, "--route").unwrap_or_else(|| "bench/route-ats-gate.json".into());

    let route: serde_json::Value = serde_json::from_slice(&std::fs::read(&route_path).with_context(|| route_path.clone())?)?;
    let eye = route["camera_height_m"].as_f64().unwrap_or(3.5) as f32;
    let map = route["map"].as_str().unwrap_or("usa").to_string();
    let pts: Vec<[f64; 3]> = route["points"].as_array().context("points")?.iter().filter_map(|p| Some([p[0].as_f64()?, p[1].as_f64()?, p[2].as_f64()?])).collect();
    let mut cum = vec![0.0f64; pts.len()];
    for i in 1..pts.len() {
        cum[i] = cum[i - 1] + ((pts[i][0] - pts[i - 1][0]).powi(2) + (pts[i][2] - pts[i - 1][2]).powi(2)).sqrt();
    }
    println!("route {route_path}: {} points, {:.1} km", pts.len(), cum.last().copied().unwrap_or(0.0) / 1000.0);

    wts_trace::init("main");
    let vfs = Arc::new(Vfs::open(game.as_ref()).with_context(|| game.clone())?);
    let defs = Arc::new(WorldDefs::load(&vfs));
    let jobs = Jobs::new(0);
    let builder = SectorBuilder::new(vfs, defs, &cook.join("index.wtsi"), &jobs, &map, &cache)?;
    let store = Arc::new(wts_cook::open(&cook.join("index.wtsi"))?);

    // The sectors the streamer's load radius touches along the route.
    let mut ids: Vec<SectorId> = builder.sectors().filter(|&id| pts.iter().any(|p| sector_distance(id, p[0], p[2]) <= LOAD_RADIUS)).collect();
    ids.sort_by_key(|i| (i.x, i.z));
    let (minx, maxx) = (ids.iter().map(|i| i.x).min().unwrap_or(0) - 1, ids.iter().map(|i| i.x).max().unwrap_or(0) + 2);
    let (minz, maxz) = (ids.iter().map(|i| i.z).min().unwrap_or(0) - 1, ids.iter().map(|i| i.z).max().unwrap_or(0) + 2);
    let bounds = (f64::from(minx) * SECTOR, f64::from(minz) * SECTOR, f64::from(maxx) * SECTOR, f64::from(maxz) * SECTOR);
    let hf = Frame::new(bounds.0, bounds.1, bounds.2, bounds.3, HCELL);
    let df = Frame::new(bounds.0, bounds.1, bounds.2, bounds.3, CELL);
    println!("{} sectors within {LOAD_RADIUS:.0} m of the route; grids {}x{} (height, {HCELL} m) and {}x{} (distance, {CELL} m)", ids.len(), hf.w, hf.h, df.w, df.h);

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
                    let o = digest(&pkg, &store, &mut dec, &intern, hf, df);
                    outs.lock().unwrap().push((i, o));
                }
            });
        }
    });
    let mut outs = outs.into_inner().unwrap();
    outs.sort_by_key(|o| o.0);
    let intern = intern.into_inner().unwrap();
    println!("loaded in {:.0} s: {} read from a cache, {} built", t0.elapsed().as_secs_f32(), outs.iter().filter(|o| o.1.cached).count(), outs.iter().filter(|o| !o.1.cached).count());

    // Merge.
    let mut height = vec![f32::NEG_INFINITY; hf.w * hf.h];
    let mut road = vec![false; df.w * df.h];
    let mut objs: Vec<Obj> = Vec::new();
    let mut gen_mats: Vec<(u32, u32)> = Vec::new();
    let mut model_mats: HashSet<(u32, u32)> = HashSet::new();
    let mut sector_decoded: HashMap<SectorId, u64> = HashMap::new();
    let (mut pkg_bytes, mut decoded_bytes, mut largest) = (0u64, 0u64, 0u64);
    // F. Identical generated meshes and decode time (printed here, while the per-sector lists exist).
    {
        println!("\n== F. Generated meshes: decode time and identical copies across the {} sectors ==", outs.len());
        let ms = outs.iter().fold([0.0f64; 2], |a, o| [a[0] + o.1.decode_ms[0], a[1] + o.1.decode_ms[1]]);
        println!("decode, summed over meshes (6 sectors at a time): baked {:.0} ms, recipes {:.0} ms ({:.1} % of decode time)", ms[0], ms[1], pct(ms[1], ms[0] + ms[1]));
        let mut seen: HashMap<u64, u32> = HashMap::new();
        // class, recipe -> meshes, decoded bytes, stored bytes, repeat meshes, repeat decoded bytes, repeat stored bytes
        let mut rows: std::collections::BTreeMap<(u8, bool), [u64; 6]> = Default::default();
        for (_, o) in &outs {
            for &(h, class, bytes, recipe, stored) in &o.dups {
                let n = seen.entry(h ^ bytes.rotate_left(32)).or_insert(0);
                let r = rows.entry((class, recipe)).or_default();
                r[0] += 1;
                r[1] += bytes;
                r[2] += stored;
                if *n > 0 {
                    r[3] += 1;
                    r[4] += bytes;
                    r[5] += stored;
                }
                *n += 1;
            }
        }
        println!("{:<9} {:<7} {:>8} {:>12} {:>11} {:>9} {:>14} {:>7} {:>13} {:>7}", "class", "kept as", "meshes", "decoded MiB", "stored MiB", "repeats", "rep. dec. MiB", "%", "rep. st. MiB", "%");
        let mut tot = [0u64; 6];
        for ((class, recipe), r) in &rows {
            let name = ["Road", "Terrain", "Patch", "Item", "Sidewalk"].get(*class as usize).copied().unwrap_or("?");
            println!("{name:<9} {:<7} {:>8} {:>12.1} {:>11.1} {:>9} {:>14.1} {:>7.1} {:>13.1} {:>7.1}", if *recipe { "recipe" } else { "baked" }, r[0], mib(r[1]), mib(r[2]), r[3], mib(r[4]), pct(r[4] as f64, r[1] as f64), mib(r[5]), pct(r[5] as f64, r[2] as f64));
            for k in 0..6 {
                tot[k] += r[k];
            }
        }
        println!("{:<9} {:<7} {:>8} {:>12.1} {:>11.1} {:>9} {:>14.1} {:>7.1} {:>13.1} {:>7.1}", "all", "", tot[0], mib(tot[1]), mib(tot[2]), tot[3], mib(tot[4]), pct(tot[4] as f64, tot[1] as f64), mib(tot[5]), pct(tot[5] as f64, tot[2] as f64));
    }
    for (i, o) in &outs {
        let base = objs.len() as u32;
        objs.extend_from_slice(&o.objs);
        gen_mats.extend(o.gen_mats.iter().map(|&(a, b)| (a + base, b)));
        model_mats.extend(o.model_mats.iter().copied());
        for (&c, &h) in &o.heights {
            height[c as usize] = height[c as usize].max(h);
        }
        for &c in &o.road {
            road[c as usize] = true;
        }
        pkg_bytes += o.pkg_bytes;
        decoded_bytes += o.decoded_bytes;
        largest = largest.max(o.pkg_bytes);
        sector_decoded.insert(ids[*i], o.decoded_bytes + o.pkg_bytes);
    }
    drop(outs);
    let class_count = |c: u8| objs.iter().filter(|o| o.class == c).count();
    println!(
        "packages {:.0} MiB (largest {:.0} MiB), generated meshes decoded {:.0} MiB; objects {}: {} plants, {} model items, {} prefabs, {} curve items, {} road, {} terrain, {} sidewalk; {} models, {} materials",
        mib(pkg_bytes), mib(largest), mib(decoded_bytes), objs.len(), class_count(C_PLANT), class_count(C_ITEM), class_count(C_PREFAB), class_count(C_CURVE), class_count(C_ROAD), class_count(C_TERRAIN), class_count(C_SIDEWALK), intern.models.len(), intern.mat_names.len()
    );
    println!("height grid cells with terrain: {:.1} %; road cells: {}", pct(height.iter().filter(|h| h.is_finite()).count() as f64, height.len() as f64), road.iter().filter(|&&r| r).count());

    let mut on_route = vec![false; df.w * df.h];
    for w in pts.windows(2) {
        let steps = (((w[1][0] - w[0][0]).powi(2) + (w[1][2] - w[0][2]).powi(2)).sqrt() / (CELL * 0.5)).ceil().max(1.0) as usize;
        for s in 0..=steps {
            let t = s as f64 / steps as f64;
            if let Some(c) = df.idx(w[0][0] + (w[1][0] - w[0][0]) * t, w[0][2] + (w[1][2] - w[0][2]) * t) {
                on_route[c] = true;
                road[c] = true;
            }
        }
    }
    let route_d = edt(&on_route, df.w, df.h);
    let road_d = edt(&road, df.w, df.h);
    let d_route: Vec<f32> = objs.iter().map(|o| df.idx(o.x, o.z).map_or(f32::MAX, |c| route_d[c])).collect();
    let d_road: Vec<f32> = objs.iter().map(|o| df.idx(o.x, o.z).map_or(f32::MAX, |c| (road_d[c] - o.radius).max(0.0))).collect();

    // Materials to textures, with stored sizes.
    let mut dec = Decoder::new()?;
    let mut tex_ids: HashMap<String, u32> = HashMap::new();
    let mut tex_bytes: Vec<u64> = Vec::new();
    let mut mat_tex: Vec<Vec<u32>> = Vec::with_capacity(intern.mat_names.len());
    let mut mat_missing = 0;
    for name in &intern.mat_names {
        let mut list = Vec::new();
        match store.material(wts_world::terrain::split_tint(name).0, &mut dec).and_then(MaterialView::new) {
            Some(view) => {
                for (_, _, path) in view.textures() {
                    let id = *tex_ids.entry(path.to_string()).or_insert_with(|| {
                        tex_bytes.push(store.find(path).map_or(0, |e| u64::from(e.stored_len)));
                        tex_bytes.len() as u32 - 1
                    });
                    list.push(id);
                }
            }
            None => mat_missing += 1,
        }
        mat_tex.push(list);
    }
    println!("textures named by those materials: {} ({:.0} MiB stored, {} not in the store); materials not in the store: {mat_missing}", tex_bytes.len(), mib(tex_bytes.iter().sum()), tex_bytes.iter().filter(|&&b| b == 0).count());

    // Closest the route and any road get to each model, material and texture.
    let nmodel = intern.models.len();
    let (mut model_route, mut model_road) = (vec![f32::MAX; nmodel], vec![f32::MAX; nmodel]);
    let (mut mat_route, mut mat_road) = (vec![f32::MAX; mat_tex.len()], vec![f32::MAX; mat_tex.len()]);
    for (i, o) in objs.iter().enumerate() {
        if o.model != u32::MAX {
            model_route[o.model as usize] = model_route[o.model as usize].min(d_route[i]);
            // Road closeness only counts where every nearby road was loaded.
            if d_route[i] <= 2500.0 {
                model_road[o.model as usize] = model_road[o.model as usize].min(d_road[i]);
            }
        }
    }
    for &(m, mat) in &model_mats {
        mat_route[mat as usize] = mat_route[mat as usize].min(model_route[m as usize]);
        mat_road[mat as usize] = mat_road[mat as usize].min(model_road[m as usize]);
    }
    for &(o, mat) in &gen_mats {
        mat_route[mat as usize] = mat_route[mat as usize].min(d_route[o as usize]);
        if d_route[o as usize] <= 2500.0 {
            mat_road[mat as usize] = mat_road[mat as usize].min(d_road[o as usize]);
        }
    }
    let (mut tex_route, mut tex_road) = (vec![f32::MAX; tex_bytes.len()], vec![f32::MAX; tex_bytes.len()]);
    for (mat, list) in mat_tex.iter().enumerate() {
        for &t in list {
            tex_route[t as usize] = tex_route[t as usize].min(mat_route[mat]);
            tex_road[t as usize] = tex_road[t as usize].min(mat_road[mat]);
        }
    }
    let model_bytes: Vec<u64> = intern.models.iter().map(|m| u64::from(m.stored)).collect();

    // ---------------------------------------------------------------- A
    println!("\n== A. What the load radius holds against what lies within R of the route ==");
    println!("{:>8} {:>10} {:>7} {:>10} {:>7} {:>10} {:>7} {:>8} {:>10} {:>9} {:>10}", "R m", "objects", "%", "lod0 Mtri", "%", "pkg MiB", "%", "models", "model MiB", "textures", "tex MiB");
    let tot = (objs.len() as f64, objs.iter().map(|o| f64::from(o.tris)).sum::<f64>(), objs.iter().map(|o| f64::from(o.bytes)).sum::<f64>());
    for r in [250.0f32, 500.0, 1000.0, 1500.0, 2500.0, 4000.0, f32::MAX] {
        let (mut n, mut tris, mut bytes) = (0.0, 0.0, 0.0);
        for (i, o) in objs.iter().enumerate() {
            if d_route[i] <= r {
                n += 1.0;
                tris += f64::from(o.tris);
                bytes += f64::from(o.bytes);
            }
        }
        let models = (0..nmodel).filter(|&m| model_route[m] <= r);
        let (mc, mb) = models.fold((0, 0u64), |a, m| (a.0 + 1, a.1 + model_bytes[m]));
        let (tc, tb) = (0..tex_bytes.len()).filter(|&t| tex_route[t] <= r).fold((0, 0u64), |a, t| (a.0 + 1, a.1 + tex_bytes[t]));
        let label = if r == f32::MAX { "all".to_string() } else { format!("{r:.0}") };
        println!("{label:>8} {n:>10.0} {:>7.1} {:>10.1} {:>7.1} {:>10.1} {:>7.1} {mc:>8} {:>10.1} {tc:>9} {:>10.1}", pct(n, tot.0), tris / 1e6, pct(tris, tot.1), bytes / 1048576.0, pct(bytes, tot.2), mib(mb), mib(tb));
    }
    let far_sectors = ids.iter().filter(|&&id| pts.iter().all(|p| sector_distance(id, p[0], p[2]) > 1500.0)).count();
    println!("sectors loaded: {}; of those, wholly farther than 1500 m from the route: {far_sectors}", ids.len());
    println!("pkg MiB counts each object's instance, draws and generated mesh as stored ({:.0} % of the packages' {:.0} MiB; the rest is shared pieces and names)", pct(tot.2, pkg_bytes as f64), mib(pkg_bytes));

    // ---------------------------------------------------------------- B
    println!("\n== B. Closest any road comes (objects within 2500 m of the route; distance to the object's edge, {CELL} m grid) ==");
    let near: Vec<usize> = (0..objs.len()).filter(|&i| d_route[i] <= 2500.0 && matches!(objs[i].class, C_ITEM | C_PLANT | C_CURVE)).collect();
    let ntot = (near.len() as f64, near.iter().map(|&i| f64::from(objs[i].tris)).sum::<f64>());
    let seen_models: Vec<usize> = (0..nmodel).filter(|&m| model_road[m] < f32::MAX && intern.models[m].class != C_PREFAB).collect();
    let seen_tex: Vec<usize> = (0..tex_bytes.len()).filter(|&t| tex_road[t] < f32::MAX).collect();
    let (mb_tot, tb_tot) = (seen_models.iter().map(|&m| model_bytes[m]).sum::<u64>(), seen_tex.iter().map(|&t| tex_bytes[t]).sum::<u64>());
    println!("{:>10} {:>12} {:>12} {:>10} {:>12} {:>10} {:>12}", "farther m", "objects %", "lod0 tri %", "models", "model MiB %", "textures", "tex MiB %");
    for t in [25.0f32, 50.0, 100.0, 200.0, 400.0, 800.0] {
        let (n, tris) = near.iter().filter(|&&i| d_road[i] > t).fold((0.0, 0.0), |a, &i| (a.0 + 1.0, a.1 + f64::from(objs[i].tris)));
        let (mc, mb) = seen_models.iter().filter(|&&m| model_road[m] > t).fold((0, 0u64), |a, &m| (a.0 + 1, a.1 + model_bytes[m]));
        let (tc, tb) = seen_tex.iter().filter(|&&x| tex_road[x] > t).fold((0, 0u64), |a, &x| (a.0 + 1, a.1 + tex_bytes[x]));
        println!("{t:>10.0} {:>12.1} {:>12.1} {mc:>10} {:>12.1} {tc:>10} {:>12.1}", pct(n, ntot.0), pct(tris, ntot.1), pct(mb as f64, mb_tot as f64), pct(tb as f64, tb_tot as f64));
    }
    println!("of {} objects, {} models ({:.0} MiB stored) and {} textures ({:.0} MiB stored); models and textures are judged by their closest use in this region only", near.len(), seen_models.len(), mib(mb_tot), seen_tex.len(), mib(tb_tot));
    let area: Vec<usize> = (0..df.w * df.h).filter(|&c| route_d[c] <= 2500.0).collect();
    let within = |d: f32| pct(area.iter().filter(|&&c| road_d[c] <= d).count() as f64, area.len() as f64);
    println!("ground within 2500 m of the route that is within D of a road: 100 m {:.1} %, 200 m {:.1} %, 400 m {:.1} %, 800 m {:.1} %, 1600 m {:.1} %", within(100.0), within(200.0), within(400.0), within(800.0), within(1600.0));

    // ---------------------------------------------------------------- C
    println!("\n== C. Terrain-only line of sight from the route (camera every 50 m at {eye} m, range 1500 m, every 4th object, terrain must be {BIAS} m above the sight line) ==");
    let mut cams: Vec<[f32; 3]> = Vec::new();
    {
        let (mut s, mut k) = (0.0, 0usize);
        let total = cum.last().copied().unwrap_or(0.0);
        while s <= total {
            while k + 2 < pts.len() && cum[k + 1] < s {
                k += 1;
            }
            let t = ((s - cum[k]) / (cum[k + 1] - cum[k]).max(1e-6)).clamp(0.0, 1.0);
            let p = |a: usize| pts[k][a] + (pts[k + 1][a] - pts[k][a]) * t;
            cams.push([(p(0) - hf.x0) as f32, p(1) as f32 + eye, (p(2) - hf.z0) as f32]);
            s += 50.0;
        }
    }
    let hsample = |x: f32, z: f32| -> f32 {
        let (cx, cz) = ((x / HCELL as f32) as isize, (z / HCELL as f32) as isize);
        if cx < 0 || cz < 0 || cx as usize >= hf.w || cz as usize >= hf.h { f32::NEG_INFINITY } else { height[cz as usize * hf.w + cx as usize] }
    };
    let buried = cams.iter().filter(|c| hsample(c[0], c[2]) > c[1] + BIAS).count();
    let mut buckets: HashMap<(i32, i32), Vec<u32>> = HashMap::new();
    for (i, c) in cams.iter().enumerate() {
        buckets.entry(((c[0] / 500.0).floor() as i32, (c[2] / 500.0).floor() as i32)).or_default().push(i as u32);
    }
    let targets: Vec<usize> = (0..objs.len()).filter(|&i| i % 4 == 0 && d_route[i] <= 1500.0 && matches!(objs[i].class, C_ITEM | C_PLANT | C_CURVE)).collect();
    let nseg = cams.len() / 4 + 1;
    #[derive(Default, Clone)]
    struct Vis {
        band: [[f64; 4]; 4],
        pairs: f64,
        pairs_hidden: f64,
        seg_in: Vec<u32>,
        seg_hidden: Vec<u32>,
    }
    let threads = std::thread::available_parallelism().map_or(8, |n| n.get()).min(24);
    let chunk = targets.len().div_ceil(threads).max(1);
    let parts: Vec<Vis> = std::thread::scope(|s| {
        let handles: Vec<_> = targets
            .chunks(chunk)
            .map(|part| {
                let (objs, cams, buckets, d_route, hsample) = (&objs, &cams, &buckets, &d_route, &hsample);
                s.spawn(move || {
                    let mut v = Vis { seg_in: vec![0; nseg], seg_hidden: vec![0; nseg], ..Default::default() };
                    let mut list: Vec<u32> = Vec::new();
                    for &i in part {
                        let o = &objs[i];
                        let (ox, oz) = ((o.x - hf.x0) as f32, (o.z - hf.z0) as f32);
                        list.clear();
                        let (bx, bz) = ((ox / 500.0).floor() as i32, (oz / 500.0).floor() as i32);
                        for dx in -3..=3 {
                            for dz in -3..=3 {
                                if let Some(b) = buckets.get(&(bx + dx, bz + dz)) {
                                    list.extend(b.iter().filter(|&&c| (cams[c as usize][0] - ox).powi(2) + (cams[c as usize][2] - oz).powi(2) <= 1500.0 * 1500.0));
                                }
                            }
                        }
                        if list.is_empty() {
                            continue;
                        }
                        list.sort_unstable();
                        let (mut ever, mut seg, mut seg_seen) = (false, u32::MAX, false);
                        for &c in &list {
                            let cam = cams[c as usize];
                            let len = ((cam[0] - ox).powi(2) + (cam[2] - oz).powi(2)).sqrt();
                            let steps = (len / HCELL as f32).ceil() as usize;
                            let mut seen = true;
                            for k in 2..steps.saturating_sub(2) {
                                let t = k as f32 / steps as f32;
                                if hsample(cam[0] + (ox - cam[0]) * t, cam[2] + (oz - cam[2]) * t) > cam[1] + (o.top - cam[1]) * t + BIAS {
                                    seen = false;
                                    break;
                                }
                            }
                            v.pairs += 1.0;
                            v.pairs_hidden += f64::from(u8::from(!seen));
                            ever |= seen;
                            if c / 4 != seg {
                                if seg != u32::MAX {
                                    v.seg_in[seg as usize] += 1;
                                    v.seg_hidden[seg as usize] += u32::from(!seg_seen);
                                }
                                seg = c / 4;
                                seg_seen = false;
                            }
                            seg_seen |= seen;
                        }
                        v.seg_in[seg as usize] += 1;
                        v.seg_hidden[seg as usize] += u32::from(!seg_seen);
                        let b = match d_route[i] {
                            d if d <= 250.0 => 0,
                            d if d <= 500.0 => 1,
                            d if d <= 1000.0 => 2,
                            _ => 3,
                        };
                        v.band[b][0] += 1.0;
                        v.band[b][1] += f64::from(u8::from(!ever));
                        v.band[b][2] += f64::from(o.tris);
                        v.band[b][3] += if ever { 0.0 } else { f64::from(o.tris) };
                    }
                    v
                })
            })
            .collect();
        handles.into_iter().map(|h| h.join().expect("visibility thread")).collect()
    });
    let mut vis = Vis { seg_in: vec![0; nseg], seg_hidden: vec![0; nseg], ..Default::default() };
    for p in &parts {
        for b in 0..4 {
            for k in 0..4 {
                vis.band[b][k] += p.band[b][k];
            }
        }
        vis.pairs += p.pairs;
        vis.pairs_hidden += p.pairs_hidden;
        for s in 0..nseg {
            vis.seg_in[s] += p.seg_in[s];
            vis.seg_hidden[s] += p.seg_hidden[s];
        }
    }
    println!("{} camera spots ({buried} under terrain cells, for example in a cut or under a bridge deck), {} objects tested", cams.len(), targets.len());
    println!("{:>12} {:>10} {:>16} {:>18}", "from route m", "objects", "never seen %", "tris never seen %");
    let mut all = [0.0; 4];
    for (b, name) in ["0-250", "250-500", "500-1000", "1000-1500"].iter().enumerate() {
        let r = vis.band[b];
        println!("{name:>12} {:>10.0} {:>16.1} {:>18.1}", r[0], pct(r[1], r[0]), pct(r[3], r[2]));
        for k in 0..4 {
            all[k] += r[k];
        }
    }
    println!("{:>12} {:>10.0} {:>16.1} {:>18.1}", "all", all[0], pct(all[1], all[0]), pct(all[3], all[2]));
    let mut seg_share: Vec<f64> = (0..nseg).filter(|&s| vis.seg_in[s] > 0).map(|s| pct(f64::from(vis.seg_hidden[s]), f64::from(vis.seg_in[s]))).collect();
    seg_share.sort_by(f64::total_cmp);
    let q = |v: &[f64], f: f64| if v.is_empty() { 0.0 } else { v[((v.len() - 1) as f64 * f).round() as usize] };
    println!(
        "objects in range that terrain hides: from one camera spot {:.1} % (mean over all pairs); from a whole 200 m stretch of road: mean {:.1} %, median {:.1} %, 90th percentile {:.1} % ({} stretches)",
        pct(vis.pairs_hidden, vis.pairs),
        seg_share.iter().sum::<f64>() / seg_share.len().max(1) as f64,
        q(&seg_share, 0.5),
        q(&seg_share, 0.9),
        seg_share.len()
    );

    // ---------------------------------------------------------------- D
    println!("\n== D. Compass directions an object is seen from (viewers: road cells 300 to 2000 m away, 5 degree bins, every 64th object within 1500 m of the route, no occlusion) ==");
    let mut road_buckets: HashMap<(i32, i32), Vec<(f32, f32)>> = HashMap::new();
    for c in (0..road.len()).filter(|&c| road[c]) {
        let (x, z) = df.center(c);
        road_buckets.entry(((x / 500.0).floor() as i32, (z / 500.0).floor() as i32)).or_default().push(((x - df.x0) as f32, (z - df.z0) as f32));
    }
    let mut rows: Vec<(f32, u32, f64)> = Vec::new();
    for i in (0..objs.len()).filter(|&i| i % 64 == 0 && d_route[i] <= 1500.0 && matches!(objs[i].class, C_ITEM | C_PLANT | C_CURVE)) {
        let o = &objs[i];
        let (ox, oz) = ((o.x - df.x0) as f32, (o.z - df.z0) as f32);
        let (bx, bz) = ((o.x / 500.0).floor() as i32, (o.z / 500.0).floor() as i32);
        let mut bins = 0u128;
        for dx in -4..=4 {
            for dz in -4..=4 {
                for &(x, z) in road_buckets.get(&(bx + dx, bz + dz)).map_or(&[][..], |v| &v[..]) {
                    let d2 = (x - ox).powi(2) + (z - oz).powi(2);
                    if (300.0 * 300.0..=2000.0 * 2000.0).contains(&d2) {
                        let a = (z - oz).atan2(x - ox).to_degrees().rem_euclid(360.0);
                        bins |= 1u128 << ((a / 5.0) as u32).min(71);
                    }
                }
            }
        }
        rows.push((d_road[i], bins.count_ones() * 5, f64::from(o.tris)));
    }
    for (name, lo, hi) in [("all", 0.0f32, f32::MAX), ("under 100 m from a road", 0.0, 100.0), ("100 to 300 m", 100.0, 300.0), ("over 300 m", 300.0, f32::MAX)] {
        let mut deg: Vec<f64> = rows.iter().filter(|r| r.0 >= lo && r.0 < hi).map(|r| f64::from(r.1)).collect();
        deg.sort_by(f64::total_cmp);
        let share = |d: f64| pct(deg.iter().filter(|&&x| x <= d).count() as f64, deg.len() as f64);
        println!(
            "{name:>24}: {:>7} objects, seen-from arc mean {:.0} deg, median {:.0}, 90th percentile {:.0}; arc of 90 deg or less {:.1} %, 180 or less {:.1} %, 270 or less {:.1} %",
            deg.len(),
            deg.iter().sum::<f64>() / deg.len().max(1) as f64,
            q(&deg, 0.5),
            q(&deg, 0.9),
            share(90.0),
            share(180.0),
            share(270.0)
        );
    }

    // ---------------------------------------------------------------- E
    println!("\n== E. Sector loads along the route under a memory budget (size = package + decoded generated meshes) ==");
    let size: Vec<u64> = ids.iter().map(|id| sector_decoded.get(id).copied().unwrap_or(0)).collect();
    let need: Vec<Vec<u16>> = pts.iter().map(|p| (0..ids.len()).filter(|&s| sector_distance(ids[s], p[0], p[2]) <= LOAD_RADIUS).map(|s| s as u16).collect()).collect();
    let peak_need = need.iter().map(|n| n.iter().map(|&s| size[s as usize]).sum::<u64>()).max().unwrap_or(0);
    let mut times: Vec<Vec<u32>> = vec![Vec::new(); ids.len()];
    for (t, n) in need.iter().enumerate() {
        for &s in n {
            times[s as usize].push(t as u32);
        }
    }
    let next_need = |s: usize, t: u32| -> u32 { times[s].get(times[s].partition_point(|&x| x <= t)).copied().unwrap_or(u32::MAX) };
    // Policy 0: the streamer's rule (unload beyond the unload radius, no budget).
    {
        let mut held = vec![false; ids.len()];
        let (mut loads, mut bytes, mut peak) = (0u32, 0u64, 0u64);
        for (t, n) in need.iter().enumerate() {
            for &s in n {
                if !held[s as usize] {
                    held[s as usize] = true;
                    loads += 1;
                    bytes += size[s as usize];
                }
            }
            for s in 0..ids.len() {
                if held[s] && sector_distance(ids[s], pts[t][0], pts[t][2]) > UNLOAD_RADIUS {
                    held[s] = false;
                }
            }
            peak = peak.max((0..ids.len()).filter(|&s| held[s]).map(|s| size[s]).sum());
        }
        println!("needed at once at the worst spot: {:.0} MiB. Unload radius {UNLOAD_RADIUS:.0} m, no budget: {loads} loads, {:.0} MiB read, peak held {:.0} MiB ({} sectors, {:.0} MiB if each loads once)", mib(peak_need), mib(bytes), mib(peak), ids.len(), mib(size.iter().sum()));
    }
    println!("{:>14} {:>22} {:>22} {:>22}", "budget", "evict least recent", "evict farthest", "evict needed latest");
    for f in [1.0f64, 1.1, 1.25, 1.5, 2.0] {
        let budget = (peak_need as f64 * f) as u64;
        let mut cells = Vec::new();
        for policy in 0..3 {
            let mut held = vec![false; ids.len()];
            let mut last = vec![0u32; ids.len()];
            let (mut used, mut loads, mut bytes) = (0u64, 0u32, 0u64);
            for (t, n) in need.iter().enumerate() {
                for &s in n {
                    let s = s as usize;
                    last[s] = t as u32;
                    if !held[s] {
                        held[s] = true;
                        used += size[s];
                        loads += 1;
                        bytes += size[s];
                    }
                }
                while used > budget {
                    let cand = (0..ids.len()).filter(|&s| held[s] && last[s] != t as u32);
                    let pick = match policy {
                        0 => cand.min_by_key(|&s| last[s]),
                        1 => cand.max_by(|&a, &b| sector_distance(ids[a], pts[t][0], pts[t][2]).total_cmp(&sector_distance(ids[b], pts[t][0], pts[t][2]))),
                        _ => cand.max_by_key(|&s| next_need(s, t as u32)),
                    };
                    let Some(s) = pick else { break };
                    held[s] = false;
                    used -= size[s];
                }
            }
            cells.push(format!("{loads} loads, {:.0} MiB", mib(bytes)));
        }
        println!("{:>8.0} MiB x{f:<4} {:>22} {:>22} {:>22}", mib(budget), cells[0], cells[1], cells[2]);
    }
    println!("\ndone in {:.0} s", t0.elapsed().as_secs_f32());
    jobs.shutdown();
    Ok(())
}
