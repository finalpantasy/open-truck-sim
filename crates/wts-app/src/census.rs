//! `ots census [--game ats|ets2] [--radius M] [--top N] [--csv PATH] [--md PATH]`
//!
//! A CPU-only count of what the engine would hold and draw around a place, for every city start
//! of a map and for a grid over the whole map (docs/census.md). No window, no GPU.
//!
//! How it counts:
//! - Every sector of the map is read as the streamer reads it (the finished package from the
//!   sector cache, else built into the census's own cache folder) and every draw is binned to
//!   a 250 m cell by its instance. Meshes the world generates (roads, terrain, ground) are
//!   binned by meshlet, because their instance sits at one corner of a mesh that spans a sector.
//! - A place is the sum of the cells within the radius (default 5,500 m: the load radius of view
//!   step 2). Triangles at LOD 0 are the sum over draws. "Drawn" triangles apply the culling
//!   shader's own rules at the distance of each cell (`cull.comp`: object distance 4,000 m,
//!   vegetation 1,200 m, the size cut `min_pixels`, the LOD pick by error in pixels with the
//!   vegetation scale), for a 1080-line frame and a 55 degree field of view, in all directions
//!   (no frustum cut, no occlusion).
//! - Unique models, materials and textures are set unions. Texture memory is the cooked size
//!   of each texture with its whole mip chain (the renderer streams less of it).
//! - Items by kind come from the map files, lanes from the lane graph, lights from the models'
//!   hookup locators (`maplights.rs`).

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, RwLock};
use std::time::Instant;

use anyhow::{Context, Result, bail};
use wts_cook::blob::{MaterialView, MeshView};
use wts_cook::{CookedMesh, Decoder, Store, Submesh};
use wts_formats::defs::WorldDefs;
use wts_formats::vfs::Vfs;
use wts_jobs::Jobs;
use wts_stream::SectorId;
use wts_world::map::{self, MapIndex};
use wts_world::{SECTOR_SIZE, SectorBuilder, SectorPackage};

use crate::Common;
use crate::fly::play::start;

const CELL: f64 = 250.0;
/// Distance bins of the drawn-triangle tables.
const NB: usize = 20;
const BIN_NEAR: f64 = 25.0;
const BIN_FAR: f64 = 4000.0;
// What `ots play` uses by default: view step 2 (medium), 1080 lines, field of view 55 degrees.
const OBJECT_M: f64 = 4000.0;
const VEG_M: f64 = 1200.0;
const MIN_PIXELS: f64 = 0.5;
const LOD_PIXELS: f64 = 1.0;
const VEG_LOD_SCALE: f64 = 2.0;
const SPOT_BARSTOW: [f64; 2] = [-95851.8, 12555.4];

fn proj_scale() -> f64 {
    1080.0 / (2.0 * (55.0f64.to_radians() * 0.5).tan())
}

/// The distance each bin stands for (geometric middle of its edges).
fn bin_rep(k: usize) -> f64 {
    let e = |i: f64| BIN_NEAR * (BIN_FAR / BIN_NEAR).powf(i / NB as f64);
    (e(k as f64) * e(k as f64 + 1.0)).sqrt()
}

fn bin_of(d: f64) -> usize {
    if d <= BIN_NEAR {
        return 0;
    }
    (((d / BIN_NEAR).ln() / (BIN_FAR / BIN_NEAR).ln()) * NB as f64).floor().clamp(0.0, (NB - 1) as f64) as usize
}

// ---- global tables ----------------------------------------------------------------------

#[derive(Default)]
struct Interner {
    ids: HashMap<String, u32>,
    names: Vec<String>,
}

impl Interner {
    fn get(&mut self, s: &str) -> u32 {
        if let Some(&i) = self.ids.get(s) {
            return i;
        }
        let i = self.names.len() as u32;
        self.ids.insert(s.to_string(), i);
        self.names.push(s.to_string());
        i
    }
}

/// Triangles of one submesh: at LOD 0 and as drawn at each distance bin (objects and vegetation).
#[derive(Clone)]
struct SubTris {
    lod0: u32,
    obj: [u32; NB],
    veg: [u32; NB],
}

fn sub_tris(s: &Submesh) -> SubTris {
    let ps = proj_scale();
    let lods = (s.lod_count as usize).clamp(1, s.lods.len());
    let table = |scale: f64| {
        let mut out = [0u32; NB];
        for (k, o) in out.iter_mut().enumerate() {
            let dist = (bin_rep(k) - f64::from(s.radius)).max(0.05);
            if f64::from(s.radius) * ps < MIN_PIXELS * dist {
                continue;
            }
            let mut lod = 0;
            for l in 1..lods {
                if f64::from(s.lods[l].error) / dist * ps < LOD_PIXELS * scale {
                    lod = l;
                }
            }
            *o = s.lods[lod].index_count / 3;
        }
        out
    };
    SubTris { lod0: s.lods[0].index_count / 3, obj: table(1.0), veg: table(VEG_LOD_SCALE) }
}

struct ModelInfo {
    subs: Vec<SubTris>,
    bytes: u64,
}

struct MatInfo {
    hidden: bool,
    veg: bool,
    tex: Vec<u32>,
}

struct Tables {
    store: Store,
    vfs: Arc<Vfs>,
    models: Mutex<Interner>,
    mats: Mutex<Interner>,
    texs: Mutex<Interner>,
    model_info: RwLock<HashMap<u32, Option<Arc<ModelInfo>>>>,
    mat_info: RwLock<HashMap<u32, Arc<MatInfo>>>,
    tex_bytes: RwLock<HashMap<u32, u64>>,
    missing_models: std::sync::atomic::AtomicU64,
    missing_mats: std::sync::atomic::AtomicU64,
    meshlet_mismatch: std::sync::atomic::AtomicU64,
    meshlet_checked: std::sync::atomic::AtomicU64,
}

fn bytes_of(v: &MeshView) -> u64 {
    use std::mem::size_of_val as s;
    (s(v.vertices()) + s(v.indices()) + s(v.meshlet_vertices()) + s(v.meshlet_triangles()) + s(v.meshlets()) + s(v.extras())) as u64
}

fn decoded_bytes(m: &CookedMesh) -> u64 {
    use std::mem::size_of_val as s;
    (s(&m.vertices[..]) + s(&m.indices[..]) + s(&m.meshlet_vertices[..]) + s(&m.meshlet_triangles[..]) + s(&m.meshlets[..]) + s(&m.extras[..])) as u64
}

impl Tables {
    fn model(&self, gid: u32, path: &str, dec: &mut Decoder) -> Option<Arc<ModelInfo>> {
        if let Some(m) = self.model_info.read().unwrap().get(&gid) {
            return m.clone();
        }
        let info = self.store.mesh(path, dec).and_then(MeshView::new).map(|v| Arc::new(ModelInfo { subs: v.submeshes().iter().map(sub_tris).collect(), bytes: bytes_of(&v) }));
        if info.is_none() {
            self.missing_models.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
        self.model_info.write().unwrap().insert(gid, info.clone());
        info
    }

    fn tex(&self, tobj: &str) -> u32 {
        let gid = self.texs.lock().unwrap().get(tobj);
        if !self.tex_bytes.read().unwrap().contains_key(&gid) {
            let bytes = self.store.find(tobj).map_or(0, |e| u64::from(e.raw_len));
            self.tex_bytes.write().unwrap().insert(gid, bytes);
        }
        gid
    }

    fn material(&self, gid: u32, key: &str, dec: &mut Decoder) -> Arc<MatInfo> {
        if let Some(m) = self.mat_info.read().unwrap().get(&gid) {
            return m.clone();
        }
        let mut info_of = |key: &str| {
            let (path, hex) = key.rsplit_once('#').filter(|(_, h)| h.len() == 6 && h.bytes().all(|b| b.is_ascii_hexdigit())).map_or((key, None), |(p, h)| (p, Some(h)));
            // Sign-board materials are made at run time and are not in the store: read them from the game files.
            let parsed = match self.store.material(path, dec).and_then(MaterialView::new) {
                Some(v) => Some(v.to_material(path)),
                None => wts_formats::material::Material::load(&self.vfs, path.trim_start_matches('/')).ok(),
            };
            parsed.map(|m| wts_render::scene::material_info_of(&m, hex))
        };
        // A two-layer ground pair (`wts_render::scene::ground_pair`): A with B as its over layer.
        let info = match wts_render::scene::ground_pair(key) {
            Some((a, b)) => info_of(a).map(|a| match info_of(b) {
                Some(b) => wts_render::scene::ground_pair_info(a, &b),
                None => a,
            }),
            None => info_of(key),
        };
        let info = match info {
            Some(i) => {
                let mut tex = Vec::new();
                if !i.hidden {
                    for t in i.texture.iter().chain(i.layers.iter().flatten()) {
                        let g = self.tex(t);
                        if !tex.contains(&g) {
                            tex.push(g);
                        }
                    }
                }
                MatInfo { hidden: i.hidden, veg: i.flags & wts_render::gpu_types::MAT_VEG != 0, tex }
            }
            None => {
                if self.missing_mats.fetch_add(1, std::sync::atomic::Ordering::Relaxed) < 8 {
                    eprintln!("material not found: {key}");
                }
                MatInfo { hidden: true, veg: false, tex: Vec::new() }
            }
        };
        let info = Arc::new(info);
        self.mat_info.write().unwrap().insert(gid, info.clone());
        info
    }
}

// ---- per sector ---------------------------------------------------------------------------

#[derive(Clone)]
struct Acc {
    tris0: u64,
    tris_gen0: u64,
    draws: u32,
    hidden: u32,
    placed: u32,
    veg_inst: u32,
    lights: u32,
    plants: u32,
    obj: [u64; NB],
    veg: [u64; NB],
}

impl Default for Acc {
    fn default() -> Self {
        Acc { tris0: 0, tris_gen0: 0, draws: 0, hidden: 0, placed: 0, veg_inst: 0, lights: 0, plants: 0, obj: [0; NB], veg: [0; NB] }
    }
}

impl Acc {
    fn add(&mut self, o: &Acc) {
        self.tris0 += o.tris0;
        self.tris_gen0 += o.tris_gen0;
        self.draws += o.draws;
        self.hidden += o.hidden;
        self.placed += o.placed;
        self.veg_inst += o.veg_inst;
        self.lights += o.lights;
        self.plants += o.plants;
        for k in 0..NB {
            self.obj[k] += o.obj[k];
            self.veg[k] += o.veg[k];
        }
    }
}

#[derive(Default)]
struct CellSets {
    models: Vec<u32>,
    mats: Vec<u32>,
}

/// One sector's totals and its cells.
struct SectorOut {
    id: SectorId,
    from_shared_cache: bool,
    total: Acc,
    models: Vec<u32>,
    mats: Vec<u32>,
    gen_meshes: u32,
    gen_bytes: u64,
    instances: u32,
    cells: HashMap<(i32, i32), (Acc, CellSets)>,
}

fn cell_of(x: f64, z: f64) -> (i32, i32) {
    ((x / CELL).floor() as i32, (z / CELL).floor() as i32)
}

fn sector_out(t: &Tables, lights: &crate::maplights::LightCounter, pkg: &SectorPackage, from_shared_cache: bool) -> SectorOut {
    let mut dec = Decoder::new().expect("decoder");
    let origin = pkg.origin;
    // Local ids to global ones, and what each material is.
    let model_g: Vec<u32> = {
        let mut i = t.models.lock().unwrap();
        pkg.models.iter().map(|m| i.get(m)).collect()
    };
    let mat_g: Vec<u32> = {
        let mut i = t.mats.lock().unwrap();
        pkg.materials.iter().map(|m| i.get(m)).collect()
    };
    let mats: Vec<Arc<MatInfo>> = pkg.materials.iter().zip(&mat_g).map(|(k, &g)| t.material(g, k, &mut dec)).collect();
    let models: Vec<Option<Arc<ModelInfo>>> = pkg.models.iter().zip(&model_g).map(|(p, &g)| t.model(g, p, &mut dec)).collect();

    let mut cells: HashMap<(i32, i32), (Acc, CellSets)> = HashMap::new();
    let mut total = Acc::default();
    let inst_pos = |i: usize| {
        let inst = &pkg.instances[i];
        [origin[0] + f64::from(inst.local[0]), origin[1] + f64::from(inst.local[1]), origin[2] + f64::from(inst.local[2])]
    };
    let mut marked = vec![0u8; pkg.instances.len()];
    let mut by_mesh: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    for (di, d) in pkg.draws.iter().enumerate() {
        let (mi, ii) = (d.material as usize, d.instance as usize);
        if mi >= mats.len() || ii >= pkg.instances.len() {
            continue;
        }
        let p = inst_pos(ii);
        let (acc, sets) = cells.entry(cell_of(p[0], p[2])).or_default();
        acc.draws += 1;
        if mats[mi].hidden {
            acc.hidden += 1;
            continue;
        }
        sets.mats.push(mat_g[mi]);
        let veg = mats[mi].veg;
        if (d.mesh as usize) < pkg.models.len() {
            let Some(info) = &models[d.mesh as usize] else { continue };
            let Some(sub) = info.subs.get(d.submesh as usize) else { continue };
            acc.tris0 += u64::from(sub.lod0);
            let table = if veg { &sub.veg } else { &sub.obj };
            let out = if veg { &mut acc.veg } else { &mut acc.obj };
            for k in 0..NB {
                out[k] += u64::from(table[k]);
            }
            sets.models.push(model_g[d.mesh as usize]);
            if marked[ii] & 1 == 0 {
                marked[ii] |= 1;
                acc.placed += 1;
            }
            if veg && marked[ii] & 2 == 0 {
                marked[ii] |= 2;
                acc.veg_inst += 1;
            }
        } else if let Some(g) = pkg.generated_index(d.mesh) {
            by_mesh.entry(g).or_default().push(di);
        }
    }
    // Generated meshes: decode one at a time, bin their LOD 0 meshlets.
    let mut gen_bytes = 0u64;
    let mut mesh = CookedMesh::default();
    for (g, draws) in &by_mesh {
        pkg.decode_mesh(*g, &mut mesh);
        gen_bytes += decoded_bytes(&mesh);
        for &di in draws {
            let d = &pkg.draws[di];
            let Some(s) = mesh.submeshes.get(d.submesh as usize) else { continue };
            let veg = mats[d.material as usize].veg;
            let st = sub_tris(s);
            let lod0 = s.lods[0];
            let first = lod0.first_meshlet as usize;
            let list = mesh.meshlets.get(first..(first + lod0.meshlet_count as usize).min(mesh.meshlets.len())).unwrap_or(&[]);
            let sum: u64 = list.iter().map(|m| u64::from(m.counts >> 8)).sum();
            t.meshlet_checked.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            if sum != u64::from(st.lod0) {
                t.meshlet_mismatch.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            }
            let inst = &pkg.instances[d.instance as usize];
            let base = inst_pos(d.instance as usize);
            let table = if veg { &st.veg } else { &st.obj };
            let ratio: Vec<f32> = table.iter().map(|&v| if st.lod0 > 0 { v as f32 / st.lod0 as f32 } else { 0.0 }).collect();
            if list.is_empty() {
                // No meshlets: the submesh's own centre.
                let p = [base[0] + f64::from(s.center[0]), base[2] + f64::from(s.center[2])];
                let (acc, sets) = cells.entry(cell_of(p[0], p[1])).or_default();
                acc.tris0 += u64::from(st.lod0);
                acc.tris_gen0 += u64::from(st.lod0);
                let out = if veg { &mut acc.veg } else { &mut acc.obj };
                for k in 0..NB {
                    out[k] += u64::from(table[k]);
                }
                sets.mats.push(mat_g[d.material as usize]);
                continue;
            }
            let b = &inst.basis;
            for m in list {
                let c = m.center;
                let x = base[0] + f64::from(b[0][0] * c[0] + b[1][0] * c[1] + b[2][0] * c[2]);
                let z = base[2] + f64::from(b[0][2] * c[0] + b[1][2] * c[1] + b[2][2] * c[2]);
                let (acc, sets) = cells.entry(cell_of(x, z)).or_default();
                let tris = m.counts >> 8;
                acc.tris0 += u64::from(tris);
                acc.tris_gen0 += u64::from(tris);
                let out = if veg { &mut acc.veg } else { &mut acc.obj };
                for k in 0..NB {
                    out[k] += (tris as f32 * ratio[k]).round() as u64;
                }
                if sets.mats.last() != Some(&mat_g[d.material as usize]) {
                    sets.mats.push(mat_g[d.material as usize]);
                }
            }
        }
    }
    for p in &pkg.detail.plants {
        let (acc, _) = cells.entry(cell_of(origin[0] + f64::from(p.local[0]), origin[2] + f64::from(p.local[2]))).or_default();
        acc.plants += 1;
    }
    for l in lights.positions(pkg) {
        let (acc, _) = cells.entry(cell_of(l[0], l[2])).or_default();
        acc.lights += 1;
    }
    let (mut all_models, mut all_mats) = (Vec::new(), Vec::new());
    for (acc, sets) in cells.values_mut() {
        sets.models.sort_unstable();
        sets.models.dedup();
        sets.mats.sort_unstable();
        sets.mats.dedup();
        total.add(acc);
        all_models.extend_from_slice(&sets.models);
        all_mats.extend_from_slice(&sets.mats);
    }
    all_models.sort_unstable();
    all_models.dedup();
    all_mats.sort_unstable();
    all_mats.dedup();
    SectorOut { id: pkg.id, from_shared_cache, total, models: all_models, mats: all_mats, gen_meshes: pkg.mesh_count() as u32, gen_bytes, instances: pkg.instances.len() as u32, cells }
}

// ---- the whole map ------------------------------------------------------------------------

struct Grid {
    x0: i32,
    z0: i32,
    w: usize,
    h: usize,
    acc: Vec<Acc>,
    sets: HashMap<usize, CellSets>,
    items: HashMap<usize, Vec<u32>>,
    lanes: HashMap<usize, [u32; 2]>,
    kinds: Vec<String>,
}

impl Grid {
    fn idx(&self, c: (i32, i32)) -> Option<usize> {
        let (x, z) = (c.0 - self.x0, c.1 - self.z0);
        (x >= 0 && z >= 0 && (x as usize) < self.w && (z as usize) < self.h).then(|| z as usize * self.w + x as usize)
    }
}

#[derive(Default, Clone)]
struct Metrics {
    tris0: u64,
    tris_gen0: u64,
    drawn: u64,
    draws: u64,
    placed: u64,
    veg_inst: u64,
    lights: u64,
    plants: u64,
    // full only
    models: u32,
    mats: u32,
    texs: u32,
    tex_mib: f64,
    archives: Vec<(String, u32)>,
    map_archive: String,
    items: BTreeMap<String, u32>,
    lanes_road: u32,
    lanes_prefab: u32,
    sectors: u32,
    // sectors the engine would load
    ld_meshes: u64,
    ld_mesh_mib: f64,
    ld_texs: u32,
    ld_tex_mib: f64,
    ld_tris0: u64,
    ld_instances: u64,
}

struct World<'a> {
    grid: Grid,
    t: &'a Tables,
    sectors: Vec<SectorOut>,
    radius: f64,
    vfs: &'a Vfs,
    map: &'a str,
}

impl World<'_> {
    fn query(&self, x: f64, z: f64, full: bool) -> Metrics {
        let g = &self.grid;
        let mut m = Metrics::default();
        let r = self.radius;
        let (cx0, cz0) = cell_of(x - r, z - r);
        let (cx1, cz1) = cell_of(x + r, z + r);
        let mut seen_m = Vec::new();
        let mut seen_t = Vec::new();
        let (mut mark_models, mut mark_mats) = if full { (vec![false; self.t.models.lock().unwrap().names.len()], vec![false; self.t.mats.lock().unwrap().names.len()]) } else { (Vec::new(), Vec::new()) };
        for cz in cz0..=cz1 {
            for cx in cx0..=cx1 {
                let Some(i) = g.idx((cx, cz)) else { continue };
                let d = ((f64::from(cx) + 0.5) * CELL - x).hypot((f64::from(cz) + 0.5) * CELL - z);
                if d > r {
                    continue;
                }
                let a = &g.acc[i];
                if a.draws > 0 || a.plants > 0 || a.lights > 0 {
                    m.tris0 += a.tris0;
                    m.tris_gen0 += a.tris_gen0;
                    m.draws += u64::from(a.draws);
                    m.placed += u64::from(a.placed);
                    m.veg_inst += u64::from(a.veg_inst);
                    m.lights += u64::from(a.lights);
                    m.plants += u64::from(a.plants);
                    let k = bin_of(d);
                    if d <= OBJECT_M {
                        m.drawn += a.obj[k];
                    }
                    if d <= VEG_M {
                        m.drawn += a.veg[k];
                    }
                }
                if full {
                    if let Some(s) = g.sets.get(&i) {
                        for &id in &s.models {
                            if !mark_models[id as usize] {
                                mark_models[id as usize] = true;
                                seen_m.push(id);
                            }
                        }
                        for &id in &s.mats {
                            if !mark_mats[id as usize] {
                                mark_mats[id as usize] = true;
                            }
                        }
                    }
                    if let Some(it) = g.items.get(&i) {
                        for (k, n) in it.iter().enumerate() {
                            if *n > 0 {
                                *m.items.entry(g.kinds[k].clone()).or_default() += n;
                            }
                        }
                    }
                    if let Some(l) = g.lanes.get(&i) {
                        m.lanes_road += l[0];
                        m.lanes_prefab += l[1];
                    }
                }
            }
        }
        if full {
            m.models = seen_m.len() as u32;
            let mut mark_tex = HashMap::new();
            let mi = self.t.mat_info.read().unwrap();
            for (id, on) in mark_mats.iter().enumerate() {
                if *on {
                    m.mats += 1;
                    if let Some(info) = mi.get(&(id as u32)) {
                        for &t in &info.tex {
                            mark_tex.insert(t, ());
                        }
                    }
                }
            }
            let tb = self.t.tex_bytes.read().unwrap();
            for (t, _) in mark_tex {
                seen_t.push(t);
                m.tex_mib += tb.get(&t).copied().unwrap_or(0) as f64 / 1048576.0;
            }
            m.texs = seen_t.len() as u32;
            // Archives the unique models come from.
            let names = self.t.models.lock().unwrap();
            let mut by: HashMap<&str, u32> = HashMap::new();
            for &id in &seen_m {
                if let Some(a) = self.vfs.archive_of(names.names[id as usize].trim_start_matches('/')) {
                    *by.entry(a).or_default() += 1;
                }
            }
            let base: u32 = by.iter().filter(|(a, _)| !a.starts_with("dlc_")).map(|(_, n)| *n).sum();
            let mut v: Vec<(String, u32)> = by.into_iter().filter(|(a, _)| a.starts_with("dlc_")).map(|(a, n)| (a.to_string(), n)).collect();
            v.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
            v.truncate(3);
            v.push(("base*".to_string(), base));
            m.archives = v;
            let (sx, sz) = ((x / SECTOR_SIZE).floor() as i32, (z / SECTOR_SIZE).floor() as i32);
            m.map_archive = self.vfs.archive_of(&format!("map/{}/sec{sx:+05}{sz:+05}.base", self.map)).unwrap_or("-").trim_end_matches(".scs").to_string();
            // What the engine would hold: whole sectors whose square is within the load radius.
            let (mut sm, mut ss, mut gm) = (std::collections::HashSet::new(), std::collections::HashSet::new(), 0u64);
            let mut gen_mib = 0.0;
            let minfo = self.t.model_info.read().unwrap();
            for s in &self.sectors {
                let (x0, z0) = (f64::from(s.id.x) * SECTOR_SIZE, f64::from(s.id.z) * SECTOR_SIZE);
                let (dx, dz) = ((x0 - x).max(0.0).max(x - (x0 + SECTOR_SIZE)), (z0 - z).max(0.0).max(z - (z0 + SECTOR_SIZE)));
                if dx.hypot(dz) > 5500.0 {
                    continue;
                }
                m.sectors += 1;
                sm.extend(s.models.iter().copied());
                let mi = self.t.mat_info.read().unwrap();
                for &mt in &s.mats {
                    if let Some(info) = mi.get(&mt) {
                        ss.extend(info.tex.iter().copied());
                    }
                }
                gm += u64::from(s.gen_meshes);
                gen_mib += s.gen_bytes as f64 / 1048576.0;
                m.ld_tris0 += s.total.tris0;
                m.ld_instances += u64::from(s.instances);
            }
            let tb = self.t.tex_bytes.read().unwrap();
            m.ld_meshes = sm.len() as u64 + gm;
            m.ld_mesh_mib = gen_mib + sm.iter().map(|id| minfo.get(id).and_then(|i| i.as_ref()).map_or(0, |i| i.bytes)).sum::<u64>() as f64 / 1048576.0;
            m.ld_texs = ss.len() as u32;
            m.ld_tex_mib = ss.iter().map(|t| tb.get(t).copied().unwrap_or(0)).sum::<u64>() as f64 / 1048576.0;
        }
        m
    }
}

struct Row {
    name: String,
    at: [f64; 2],
    near: String,
    near_m: f64,
    m: Metrics,
}

fn mib(b: f64) -> String {
    format!("{b:.0}")
}

fn nearest(cities: &[(String, [f64; 3])], at: [f64; 2]) -> (String, f64) {
    cities.iter().map(|c| (c.0.clone(), (c.1[0] - at[0]).hypot(c.1[2] - at[1]))).min_by(|a, b| a.1.total_cmp(&b.1)).unwrap_or_default()
}

fn archive_short(m: &Metrics) -> String {
    format!("map {} | {}", m.map_archive, m.archives.iter().map(|(a, n)| format!("{}:{n}", a.trim_end_matches(".scs"))).collect::<Vec<_>>().join(" "))
}

const ITEM_COLS: [&str; 8] = ["Terrain", "Buildings", "Road", "Prefab", "Model", "Sign", "BezierPatch", "Curve"];

fn csv_header() -> String {
    let mut h = "kind,name,x,z,nearest_city,nearest_m,tris_lod0,tris_generated,tris_drawn_est,draws,placed_instances,veg_instances,detail_plants,lights,unique_models,unique_materials,unique_textures,texture_mib,lanes_road,lanes_prefab".to_string();
    for k in ITEM_COLS {
        h.push_str(&format!(",items_{}", k.to_lowercase()));
    }
    h.push_str(",items_total,loaded_sectors,loaded_meshes,loaded_mesh_mib,loaded_textures,loaded_texture_mib,loaded_tris_lod0,loaded_instances,archives\n");
    h
}

fn csv_row(kind: &str, r: &Row) -> String {
    let m = &r.m;
    let mut s = format!("{kind},{},{:.0},{:.0},{},{:.0},{},{},{},{},{},{},{},{},{},{},{},{:.1},{},{}", r.name, r.at[0], r.at[1], r.near, r.near_m, m.tris0, m.tris_gen0, m.drawn, m.draws, m.placed, m.veg_inst, m.plants, m.lights, m.models, m.mats, m.texs, m.tex_mib, m.lanes_road, m.lanes_prefab);
    for k in ITEM_COLS {
        s.push_str(&format!(",{}", m.items.get(k).copied().unwrap_or(0)));
    }
    s.push_str(&format!(",{},{},{},{:.1},{},{:.1},{},{},{}\n", m.items.values().sum::<u32>(), m.sectors, m.ld_meshes, m.ld_mesh_mib, m.ld_texs, m.ld_tex_mib, m.ld_tris0, m.ld_instances, archive_short(m)));
    s
}

fn m_tris(v: u64) -> String {
    format!("{:.2}", v as f64 / 1e6)
}

fn table(rows: &[&Row], with_arch: bool) -> String {
    let mut s = String::from("| # | place | tris LOD0 (M) | tris drawn est (M) | placed inst (k) | models | materials | textures | tex MiB | lights | sign | prefab | road lanes | loaded MiB mesh / tex |");
    s.push_str(if with_arch { " archives (unique models) |\n" } else { " nearest city |\n" });
    s.push_str(&format!("|{}\n", "---|".repeat(if with_arch { 15 } else { 15 })));
    for (i, r) in rows.iter().enumerate() {
        let m = &r.m;
        s.push_str(&format!(
            "| {} | {} | {} | {} | {:.1} | {} | {} | {} | {} | {} | {} | {} | {} | {} / {} | {} |\n",
            i + 1,
            if with_arch { r.name.clone() } else { format!("{:.0}, {:.0}", r.at[0], r.at[1]) },
            m_tris(m.tris0),
            m_tris(m.drawn),
            m.placed as f64 / 1000.0,
            m.models,
            m.mats,
            m.texs,
            mib(m.tex_mib),
            m.lights,
            m.items.get("Sign").copied().unwrap_or(0),
            m.items.get("Prefab").copied().unwrap_or(0),
            m.lanes_road,
            mib(m.ld_mesh_mib),
            mib(m.ld_tex_mib),
            if with_arch { archive_short(m) } else { format!("{} ({:.1} km)", r.near, r.near_m / 1000.0) }
        ));
    }
    s
}

/// The best `n` of `rows` by `key`, no two closer than `apart` metres.
fn spread<'a>(rows: &'a [Row], key: &dyn Fn(&Row) -> u64, n: usize, apart: f64) -> Vec<&'a Row> {
    let mut order: Vec<&Row> = rows.iter().collect();
    order.sort_by_key(|r| std::cmp::Reverse(key(r)));
    let mut out: Vec<&Row> = Vec::new();
    for r in order {
        if out.iter().all(|o| (o.at[0] - r.at[0]).hypot(o.at[1] - r.at[1]) >= apart) {
            out.push(r);
            if out.len() == n {
                break;
            }
        }
    }
    out
}

pub fn census(c: &Common, mut args: Vec<String>) -> Result<()> {
    let t_all = Instant::now();
    let radius: f64 = crate::take(&mut args, "--radius").map(|s| s.parse()).transpose().context("--radius")?.unwrap_or(5500.0);
    let top: usize = crate::take(&mut args, "--top").map(|s| s.parse()).transpose().context("--top")?.unwrap_or(15);
    let csv = crate::take(&mut args, "--csv").map(PathBuf::from);
    let md = crate::take(&mut args, "--md").map(PathBuf::from);
    let ets2 = c.map == "europe";
    let cook = PathBuf::from(crate::take(&mut args, "--cook").unwrap_or_else(|| if ets2 { wts_cook::all::cache_dir_tagged("ets2drive").display().to_string() } else { wts_cook::all::cache_dir().display().to_string() }));
    let shared_cache = PathBuf::from(crate::take(&mut args, "--sector-cache").unwrap_or_else(|| if ets2 { "A:/dev/cache/wts-world-ets2drive2" } else { "A:/dev/cache/wts-world" }.into()));
    let own_cache = PathBuf::from(crate::take(&mut args, "--own-cache").unwrap_or_else(|| format!("A:/dev/cache/census-world-{}", c.map)));
    if !args.is_empty() {
        bail!("unknown arguments {args:?}: ots census [--game ats|ets2] [--radius M] [--top N] [--csv PATH] [--md PATH] [--cook DIR] [--sector-cache DIR] [--own-cache DIR]");
    }
    let vfs = Arc::new(Vfs::open(&c.game).with_context(|| c.game.display().to_string())?);
    let jobs = Jobs::new(c.jobs);
    let defs = Arc::new(WorldDefs::load(&vfs));
    let store_index = cook.join("index.wtsi");
    let shared = SectorBuilder::new(vfs.clone(), defs.clone(), &store_index, &jobs, &c.map, &shared_cache)?;
    let own = SectorBuilder::new(vfs.clone(), defs.clone(), &store_index, &jobs, &c.map, &own_cache)?;
    let tables = Tables {
        vfs: vfs.clone(),
        store: wts_cook::open(&store_index)?,
        models: Default::default(),
        mats: Default::default(),
        texs: Default::default(),
        model_info: Default::default(),
        mat_info: Default::default(),
        tex_bytes: Default::default(),
        missing_models: Default::default(),
        missing_mats: Default::default(),
        meshlet_mismatch: Default::default(),
        meshlet_checked: Default::default(),
    };
    let lights = crate::maplights::LightCounter::new(vfs.clone());
    let mut ids: Vec<SectorId> = shared.sectors().collect();
    ids.sort_by_key(|s| (s.x, s.z));
    println!("census of {} ({} sectors), radius {radius} m, {} workers", c.map, ids.len(), jobs.worker_count());

    // ---- every sector
    let t = Instant::now();
    let done = std::sync::atomic::AtomicUsize::new(0);
    let outs: Vec<Option<SectorOut>> = jobs.map(&ids, 1, &|&id| {
        let key = shared.key(id);
        let mut pkg = None;
        if let Ok(bytes) = std::fs::read(shared.cache_path(id)) {
            pkg = shared.decode(&bytes, key, Instant::now()).map(|p| (p, true));
        }
        let (pkg, cached) = match pkg {
            Some(p) => p,
            None => match own.build(id) {
                Ok(p) => (p, false),
                Err(e) => {
                    eprintln!("sector {} {}: {e:#}", id.x, id.z);
                    return None;
                }
            },
        };
        let out = sector_out(&tables, &lights, &pkg, cached);
        let n = done.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
        if n.is_multiple_of(25) {
            eprintln!("  {n}/{} sectors, {:.0} s", ids.len(), t.elapsed().as_secs_f64());
        }
        Some(out)
    });
    let sectors: Vec<SectorOut> = outs.into_iter().flatten().collect();
    let t_sectors = t.elapsed().as_secs_f64();
    let from_shared = sectors.iter().filter(|s| s.from_shared_cache).count();
    println!("{} sectors counted in {t_sectors:.1} s ({from_shared} read from the shared sector cache, {} built here)", sectors.len(), sectors.len() - from_shared);

    // ---- the grid
    let (minx, maxx, minz, maxz) = ids.iter().fold((i32::MAX, i32::MIN, i32::MAX, i32::MIN), |a, s| (a.0.min(s.x), a.1.max(s.x), a.2.min(s.z), a.3.max(s.z)));
    let per = (SECTOR_SIZE / CELL) as i32;
    let (w, h) = (((maxx - minx + 1) * per) as usize, ((maxz - minz + 1) * per) as usize);
    let mut grid = Grid { x0: minx * per, z0: minz * per, w, h, acc: vec![Acc::default(); w * h], sets: HashMap::new(), items: HashMap::new(), lanes: HashMap::new(), kinds: Vec::new() };
    for s in &sectors {
        for (&cell, (acc, sets)) in &s.cells {
            let Some(i) = grid.idx(cell) else { continue };
            grid.acc[i].add(acc);
            let e = grid.sets.entry(i).or_default();
            e.models.extend_from_slice(&sets.models);
            e.mats.extend_from_slice(&sets.mats);
        }
    }
    for s in grid.sets.values_mut() {
        s.models.sort_unstable();
        s.models.dedup();
        s.mats.sort_unstable();
        s.mats.dedup();
    }

    // ---- items, lanes, cities
    let t = Instant::now();
    let index = MapIndex::open(&vfs, &c.map);
    let all: Vec<&map::SectorName> = index.sectors.iter().collect();
    let loaded = map::load(&vfs, &jobs, &c.map, &all)?;
    let mut kind_ids: HashMap<&'static str, usize> = HashMap::new();
    let mut city_items: Vec<(String, [f64; 3], f64)> = Vec::new();
    for item in &loaded.items {
        let name = item.data.name();
        let next = kind_ids.len();
        let k = *kind_ids.entry(name).or_insert(next);
        if grid.kinds.len() <= k {
            grid.kinds.push(name.to_string());
        }
        let Some(p) = item.data.node_uids().first().and_then(|u| loaded.node_pos(*u)) else { continue };
        if let wts_formats::map::ItemData::City(city) = &item.data {
            city_items.push((city.city.to_string(), p, f64::from(city.width) * f64::from(city.height)));
        }
        let Some(i) = grid.idx(cell_of(p[0], p[2])) else { continue };
        let nk = kind_ids.len();
        let v = grid.items.entry(i).or_default();
        v.resize(nk, 0);
        v[k] += 1;
    }
    drop(loaded);
    let nav_path = wts_nav::cache::path_for(&c.game)?;
    let graph = wts_nav::cache::load(&nav_path).context("the lane graph (run ots play once for this game)")?;
    for e in &graph.edges {
        if e.flags & (wts_nav::eflag::NOT_ROAD_LANE | wts_nav::eflag::OFF_NETWORK) != 0 || (e.kind != wts_nav::kind::ROAD && e.kind != wts_nav::kind::PREFAB) || e.point_count == 0 {
            continue;
        }
        let o = graph.origin(e.sector);
        let p = graph.points[e.first_point as usize];
        if let Some(i) = grid.idx(cell_of(o[0] + f64::from(p[0]), o[1] + f64::from(p[2]))) {
            grid.lanes.entry(i).or_default()[usize::from(e.kind == wts_nav::kind::PREFAB)] += 1;
        }
    }
    // The city list `ots play --city` uses, with its start lane.
    let cities: Vec<start::City> = match start::cached_cities(&nav_path, &c.map) {
        Some(l) => l,
        None => start::read_cities(&vfs, &jobs, &c.map, &nav_path)?,
    };
    let _ = city_items;
    println!("items, lanes and cities in {:.1} s ({} cities)", t.elapsed().as_secs_f64(), cities.len());
    let city_pos: Vec<(String, [f64; 3])> = cities.iter().map(|c| (c.name.clone(), c.position)).collect();

    let world = World { grid, t: &tables, sectors, radius, vfs: &vfs, map: &c.map };

    // ---- the cities at their start lane
    let t = Instant::now();
    let starts: Vec<[f64; 2]> = cities
        .iter()
        .map(|city| {
            let p = start::city_pose(&graph, city.position, 0).map_or(city.position, |(p, _, _)| p);
            [p[0], p[2]]
        })
        .collect();
    let rows: Vec<Row> = jobs.map(&(0..cities.len()).collect::<Vec<_>>(), 1, &|&i| {
        let at = starts[i];
        let (near, near_m) = nearest(&city_pos, at);
        Row { name: cities[i].name.clone(), at, near, near_m, m: world.query(at[0], at[1], true) }
    });
    let barstow_spot = {
        let at = SPOT_BARSTOW;
        let (near, near_m) = nearest(&city_pos, at);
        Row { name: "barstow-spot (ots play --spot barstow)".into(), at, near, near_m, m: world.query(at[0], at[1], true) }
    };
    println!("{} cities queried in {:.1} s", rows.len(), t.elapsed().as_secs_f64());

    // ---- grid scan: every other cell, light metrics, then full numbers for the winners
    let t = Instant::now();
    let step = 2usize;
    let points: Vec<(usize, usize)> = (0..world.grid.h).step_by(step).flat_map(|z| (0..world.grid.w).step_by(step).map(move |x| (x, z))).filter(|&(x, z)| world.grid.acc[z * world.grid.w + x].draws > 0 || world.grid.acc[z * world.grid.w + x].tris0 > 0).collect();
    let g = &world.grid;
    let grid_rows: Vec<Row> = jobs.map(&points, 32, &|&(x, z)| {
        let at = [(f64::from(g.x0) + x as f64 + 0.5) * CELL, (f64::from(g.z0) + z as f64 + 0.5) * CELL];
        let (near, near_m) = nearest(&city_pos, at);
        Row { name: String::new(), at, near, near_m, m: world.query(at[0], at[1], false) }
    });
    let picks: Vec<Vec<&Row>> = vec![spread(&grid_rows, &|r| r.m.drawn, top, 3000.0), spread(&grid_rows, &|r| r.m.tris0, top, 3000.0), spread(&grid_rows, &|r| r.m.placed, top, 3000.0)];
    let mut full: Vec<Row> = Vec::new();
    for p in &picks {
        for r in p {
            if !full.iter().any(|f| f.at == r.at) {
                full.push(Row { name: String::new(), at: r.at, near: r.near.clone(), near_m: r.near_m, m: world.query(r.at[0], r.at[1], true) });
            }
        }
    }
    println!("{} grid points scanned in {:.1} s ({} spots in full)", grid_rows.len(), t.elapsed().as_secs_f64(), full.len());
    let pick_full = |list: &[&Row]| -> Vec<&Row> { list.iter().filter_map(|r| full.iter().find(|f| f.at == r.at)).collect() };
    let spots_drawn = pick_full(&picks[0]);
    let spots_tris = pick_full(&picks[1]);
    let spots_inst = pick_full(&picks[2]);

    // ---- output
    let by = |key: &dyn Fn(&Row) -> f64| -> Vec<&Row> {
        let mut v: Vec<&Row> = rows.iter().collect();
        v.sort_by(|a, b| key(b).total_cmp(&key(a)));
        v.truncate(top);
        v
    };
    let c_drawn = by(&|r| r.m.drawn as f64);
    let c_tris = by(&|r| r.m.tris0 as f64);
    let c_inst = by(&|r| r.m.placed as f64);
    let c_tex = by(&|r| r.m.tex_mib);
    let mut text = String::new();
    text.push_str(&format!("## {} cities at their `ots play --city` start, radius {radius:.0} m\n\n", c.map));
    for (title, list) in [("by triangles drawn (estimate)", &c_drawn), ("by triangles at LOD 0", &c_tris), ("by placed model instances", &c_inst), ("by texture memory (full chains)", &c_tex)] {
        text.push_str(&format!("### cities {title}\n\n{}\n", table(list, true)));
    }
    for (title, list) in [("by triangles drawn (estimate)", &spots_drawn), ("by triangles at LOD 0", &spots_tris), ("by placed model instances", &spots_inst)] {
        text.push_str(&format!("### grid spots {title} (3 km apart)\n\n{}\n", table(list, false)));
    }
    text.push_str(&format!("### Barstow spot\n\n{}\n", table(&[&barstow_spot], true)));
    print!("{text}");
    println!(
        "bad lookups: {} models, {} materials; generated-mesh meshlet check: {} of {} submeshes disagree with the index count",
        tables.missing_models.load(std::sync::atomic::Ordering::Relaxed),
        tables.missing_mats.load(std::sync::atomic::Ordering::Relaxed),
        tables.meshlet_mismatch.load(std::sync::atomic::Ordering::Relaxed),
        tables.meshlet_checked.load(std::sync::atomic::Ordering::Relaxed)
    );
    if let Some(path) = csv {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let mut s = csv_header();
        for r in &rows {
            s.push_str(&csv_row("city", r));
        }
        if !ets2 {
            s.push_str(&csv_row("spot", &barstow_spot));
        }
        for r in &full {
            s.push_str(&csv_row("grid", r));
        }
        std::fs::write(&path, s).with_context(|| path.display().to_string())?;
        println!("CSV: {}", path.display());
    }
    if let Some(path) = md {
        std::fs::write(&path, text).with_context(|| path.display().to_string())?;
    }
    println!("census total {:.1} s", t_all.elapsed().as_secs_f64());
    Ok(())
}
