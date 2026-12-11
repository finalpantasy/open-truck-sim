//! Measurement H for `docs/ideas.md`: how much do repeated big opaque models
//! hide from the road, beyond what terrain already hides?
//!
//! ```text
//! occluder_census --cache DIR [--ro DIR[,DIR]] [--route FILE] [--game DIR] [--cook DIR] [--unknown-opaque]
//! ```
//!
//! Tests design 1 of `docs/research/codex-road-engine-research-round2.md`
//! (prove once what a bridge or building hides, reuse the proof at every
//! copy). Same inputs, cameras, targets and terrain test as measurement C in
//! `corridor.rs`. On top of that every big opaque model placement becomes one
//! shrunk box, and an object counts as hidden from a camera spot only when the
//! sight lines to six points around it all pass through one such box.
//! Ends itself after 570 s.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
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
/// Cell of the route distance grid, metres.
const CELL: f64 = 25.0;
/// Cell of the terrain height grid, metres.
const HCELL: f64 = 8.0;
/// Terrain must stand this far above a sight line to block it, metres.
const BIAS: f32 = 1.0;
/// Cell of the occluder lookup grid, metres.
const OCELL: f64 = 32.0;
/// An occluder's opaque box must be at least this tall and this wide, metres.
const MIN_TALL: f32 = 4.0;
const MIN_WIDE: f32 = 8.0;
/// The box keeps this share of each horizontal size, and loses this share of its height at the top.
const KEEP_WIDE: f32 = 0.7;
const CUT_TOP: f32 = 0.15;
/// A model counts as repeated from this many qualifying placements.
const REPEAT: u32 = 5;

static UNKNOWN_OPAQUE: AtomicBool = AtomicBool::new(false);

const C_ITEM: u8 = 0;
const C_PLANT: u8 = 1;
const C_PREFAB: u8 = 2;
const C_GROUND: u8 = 3;
const C_CURVE: u8 = 6;

const M_OPAQUE: u8 = 0;
const M_CUTOUT: u8 = 1;
const M_BLEND: u8 = 2;
const M_HIDDEN: u8 = 3;
const M_UNKNOWN: u8 = 4;

/// Occluder sets, one bit each.
const NSET: usize = 8;
const SET_NAMES: [&str; NSET] = [
    "any big box, silhouette not checked",
    "solid (90 %): any model",
    "solid (90 %): models with 5+ copies",
    "solid (90 %): models with 20+ copies",
    "solid (90 %): the 20 most repeated",
    "silhouette not checked: 5+ copies",
    "half solid (50 %): any model",
    "half solid (50 %): 5+ copies",
];

fn take(args: &mut Vec<String>, name: &str) -> Option<String> {
    let i = args.iter().position(|a| a == name)?;
    args.remove(i);
    (i < args.len()).then(|| args.remove(i))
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
}

#[derive(Clone, Copy)]
struct Obj {
    x: f64,
    z: f64,
    top: f32,
    bot: f32,
    radius: f32,
    tris: u32,
    class: u8,
}

/// One big opaque model placement, as a box in the model's own axes.
#[derive(Clone)]
struct Occ {
    /// World to model axes.
    inv: [[f64; 3]; 3],
    org: [f64; 3],
    /// The opaque box, and the shrunk box that does the hiding.
    lo: [f32; 3],
    hi: [f32; 3],
    slo: [f32; 3],
    shi: [f32; 3],
    /// World footprint of the shrunk box.
    wlo: [f64; 2],
    whi: [f64; 2],
    /// World size: wide, deep, tall.
    size: [f32; 3],
    /// Share of the box's two side silhouettes the opaque triangles cover (the lower of the two).
    fill: f32,
    model: u32,
    obj: u32,
    sets: u8,
}

struct ModelInfo {
    min: [f32; 3],
    max: [f32; 3],
    sub_tris: Vec<u32>,
    sub_box: Vec<([f32; 3], [f32; 3])>,
    class: u8,
}

#[derive(Default)]
struct Intern {
    model_ids: HashMap<String, u32>,
    models: Vec<Arc<ModelInfo>>,
    model_names: Vec<String>,
    mat_ids: HashMap<String, u32>,
    mat_class: Vec<u8>,
}

#[derive(Default)]
struct SecOut {
    objs: Vec<Obj>,
    occs: Vec<Occ>,
    heights: HashMap<u32, f32>,
    cached: bool,
    /// Placements (not plants) whose whole drawn box is big enough; of those, with a big enough
    /// opaque box; of the rest, how many draw a material missing from the store.
    big_drawn: u32,
    big_opaque: u32,
    lost_unknown: u32,
    /// Draws of the big-drawn placements by material class.
    draws: [u32; 5],
}

fn xf(o: &[f64; 3], inst: &SectorInstance, v: [f32; 3]) -> [f64; 3] {
    let b = &inst.basis;
    let r = |k: usize| f64::from(inst.local[k] + b[0][k] * v[0] + b[1][k] * v[1] + b[2][k] * v[2]);
    [o[0] + r(0), o[1] + r(1), o[2] + r(2)]
}

/// Centre (x, z), top, bottom and radius of a box under an instance.
fn placed(o: &[f64; 3], inst: &SectorInstance, min: [f32; 3], max: [f32; 3]) -> (f64, f64, f32, f32, f32) {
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
    (0.5 * (lo[0] + hi[0]), 0.5 * (lo[2] + hi[2]), hi[1] as f32, lo[1] as f32, r as f32)
}

fn model_info(store: &Store, dec: &mut Decoder, path: &str) -> ModelInfo {
    let class = if path.contains("vegetation") {
        C_PLANT
    } else if path.contains("prefab") {
        C_PREFAB
    } else {
        C_ITEM
    };
    let mut info = ModelInfo { min: [0.0; 3], max: [0.0; 3], sub_tris: Vec::new(), sub_box: Vec::new(), class };
    if let Some(view) = store.mesh(path, dec).and_then(MeshView::new) {
        let (verts, indices) = (view.vertices(), view.indices());
        let (mut lo, mut hi) = ([f32::MAX; 3], [f32::MIN; 3]);
        for s in view.submeshes() {
            let l = &s.lods[0];
            let (mut slo, mut shi) = ([f32::MAX; 3], [f32::MIN; 3]);
            for &i in indices.get(l.first_index as usize..(l.first_index + l.index_count) as usize).unwrap_or(&[]) {
                if let Some(v) = verts.get((s.vertex_base + i) as usize) {
                    for k in 0..3 {
                        slo[k] = slo[k].min(v.pos[k]);
                        shi[k] = shi[k].max(v.pos[k]);
                    }
                }
            }
            for k in 0..3 {
                lo[k] = lo[k].min(slo[k]);
                hi[k] = hi[k].max(shi[k]);
            }
            info.sub_tris.push(l.index_count / 3);
            info.sub_box.push((slo, shi));
        }
        if lo[0] <= hi[0] {
            info.min = lo;
            info.max = hi;
        }
    }
    info
}

/// Draw class of a cooked material, by the same effect-name rules as
/// `wts_formats::material::Material::class` (effect names: SCS modding wiki,
/// "Supported shaders").
fn material_class(store: &Store, dec: &mut Decoder, name: &str) -> u8 {
    let Some(view) = store.material(wts_world::terrain::split_tint(name).0, dec).and_then(MaterialView::new) else { return M_UNKNOWN };
    let e = view.effect();
    let parts: Vec<&str> = e.split('.').collect();
    if e.contains("water")
        || e.contains("none.rfx")
        || e.starts_with("eut2.shadowmap")
        || e.contains("shadowonly")
        || e.contains("fakeshadow")
        || e.contains("light.tex")
        || e.contains("window.night")
        || e.contains("lightmap.night")
        || e.contains("flare")
        || e.contains("sky")
        || (view.textures().next().is_none() && !e.contains("dif"))
    {
        return M_HIDDEN;
    }
    if parts.iter().any(|p| matches!(*p, "a" | "test" | "alphatest" | "alpha_test")) || e.contains("grass") || e.contains("foliage") || e.contains(".veg") || e.contains("leaves") || e.contains("billboard") {
        return M_CUTOUT;
    }
    if e.contains("decal") || parts.contains(&"over") || e.contains("glass") || parts.contains(&"blend") || parts.contains(&"add") {
        return M_BLEND;
    }
    M_OPAQUE
}

/// Share of the box's side silhouette that the given submeshes cover, seen
/// along the model's x axis and along its z axis; the lower of the two.
fn silhouette_fill(view: &MeshView, subs: &[u32], lo: [f32; 3], hi: [f32; 3]) -> f32 {
    let (verts, indices, submeshes) = (view.vertices(), view.indices(), view.submeshes());
    let mut worst = 1.0f32;
    for u in [2usize, 0] {
        let (du, dv) = ((hi[u] - lo[u]).max(1e-3), (hi[1] - lo[1]).max(1e-3));
        let cell = (du.max(dv) / 256.0).max(0.25);
        let (nu, nv) = (((du / cell).ceil() as usize).max(1), ((dv / cell).ceil() as usize).max(1));
        let mut grid = vec![false; nu * nv];
        for &si in subs {
            let Some(s) = submeshes.get(si as usize) else { continue };
            let l = &s.lods[0];
            let Some(idx) = indices.get(l.first_index as usize..(l.first_index + l.index_count) as usize) else { continue };
            for t in idx.chunks_exact(3) {
                let p = |i: u32| verts.get((s.vertex_base + i) as usize).map_or([0.0, 0.0], |v| [v.pos[u] - lo[u], v.pos[1] - lo[1]]);
                let (a, b, c) = (p(t[0]), p(t[1]), p(t[2]));
                let len = |p: [f32; 2], q: [f32; 2]| ((p[0] - q[0]).powi(2) + (p[1] - q[1]).powi(2)).sqrt();
                let steps = ((len(a, b).max(len(a, c)).max(len(b, c)) / (cell * 0.5)).ceil() as usize).clamp(1, 600);
                for i in 0..=steps {
                    for j in 0..=steps - i {
                        let (f, g) = (i as f32 / steps as f32, j as f32 / steps as f32);
                        let q = [a[0] + (b[0] - a[0]) * f + (c[0] - a[0]) * g, a[1] + (b[1] - a[1]) * f + (c[1] - a[1]) * g];
                        let (cu, cv) = (((q[0] / cell) as usize).min(nu - 1), ((q[1] / cell) as usize).min(nv - 1));
                        grid[cv * nu + cu] = true;
                    }
                }
            }
        }
        worst = worst.min(grid.iter().filter(|&&g| g).count() as f32 / grid.len() as f32);
    }
    worst
}

fn invert(inst: &SectorInstance) -> Option<[[f64; 3]; 3]> {
    // world = org + sum_j basis[j] * v[j], so the matrix has basis[j] as column j.
    let b = &inst.basis;
    let m = |r: usize, c: usize| f64::from(b[c][r]);
    let cof = |r0: usize, r1: usize, c0: usize, c1: usize| m(r0, c0) * m(r1, c1) - m(r0, c1) * m(r1, c0);
    let det = m(0, 0) * cof(1, 2, 1, 2) - m(0, 1) * cof(1, 2, 0, 2) + m(0, 2) * cof(1, 2, 0, 1);
    if det.abs() < 1e-9 {
        return None;
    }
    let d = 1.0 / det;
    Some([
        [cof(1, 2, 1, 2) * d, -cof(0, 2, 1, 2) * d, cof(0, 1, 1, 2) * d],
        [-cof(1, 2, 0, 2) * d, cof(0, 2, 0, 2) * d, -cof(0, 1, 0, 2) * d],
        [cof(1, 2, 0, 1) * d, -cof(0, 2, 0, 1) * d, cof(0, 1, 0, 1) * d],
    ])
}

impl Occ {
    fn local(&self, p: [f64; 3]) -> [f64; 3] {
        let d = [p[0] - self.org[0], p[1] - self.org[1], p[2] - self.org[2]];
        let r = |k: usize| self.inv[k][0] * d[0] + self.inv[k][1] * d[1] + self.inv[k][2] * d[2];
        [r(0), r(1), r(2)]
    }
    fn inside(&self, v: [f64; 3]) -> bool {
        (0..3).all(|k| v[k] >= f64::from(self.lo[k]) && v[k] <= f64::from(self.hi[k]))
    }
    /// The sight line from `a` to `b` (both in model axes) enters and leaves
    /// the shrunk box strictly between its two ends.
    fn blocks(&self, a: [f64; 3], b: [f64; 3]) -> bool {
        let (mut t0, mut t1) = (f64::NEG_INFINITY, f64::INFINITY);
        for k in 0..3 {
            let (lo, hi, d) = (f64::from(self.slo[k]), f64::from(self.shi[k]), b[k] - a[k]);
            if d.abs() < 1e-9 {
                if a[k] < lo || a[k] > hi {
                    return false;
                }
            } else {
                let (x, y) = ((lo - a[k]) / d, (hi - a[k]) / d);
                t0 = t0.max(x.min(y));
                t1 = t1.min(x.max(y));
            }
        }
        t0 > 0.0 && t0 < t1 && t1 < 1.0
    }
}

fn digest(p: &SectorPackage, store: &Store, dec: &mut Decoder, intern: &Mutex<Intern>, fills: &Mutex<HashMap<(u32, u64), f32>>, hf: Frame) -> SecOut {
    let mut out = SecOut { cached: p.info.cached, ..Default::default() };
    let nm = p.models.len();
    let (models, mats): (Vec<(u32, Arc<ModelInfo>)>, Vec<u8>) = {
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
                    return g.mat_class[id as usize];
                }
                let class = material_class(store, dec, path);
                let id = g.mat_class.len() as u32;
                g.mat_ids.insert(path.clone(), id);
                g.mat_class.push(class);
                class
            })
            .collect();
        (models, mats)
    };
    let unknown_opaque = UNKNOWN_OPAQUE.load(Ordering::Relaxed);
    let n = p.instances.len();
    let mut inst_mesh = vec![u32::MAX; n];
    let mut inst_tris = vec![0u32; n];
    let mut gen_inst = vec![u32::MAX; p.mesh_count()];
    // (instance, submesh, material class) of every model draw.
    let mut model_draws: Vec<(u32, u32, u8)> = Vec::new();
    for d in &p.draws {
        let i = d.instance as usize;
        if (d.mesh as usize) < nm {
            inst_mesh[i] = d.mesh;
            let info = &models[d.mesh as usize].1;
            inst_tris[i] += info.sub_tris.get(d.submesh as usize).copied().unwrap_or(0);
            if info.class != C_PLANT {
                model_draws.push((d.instance, d.submesh, mats.get(d.material as usize).copied().unwrap_or(M_UNKNOWN)));
            }
        } else if let Some(g) = p.generated_index(d.mesh) {
            gen_inst[g] = d.instance;
        }
    }
    let mut inst_obj = vec![u32::MAX; n];
    for i in 0..n {
        if inst_mesh[i] == u32::MAX {
            continue;
        }
        let info = &models[inst_mesh[i] as usize].1;
        let (x, z, top, bot, radius) = placed(&p.origin, &p.instances[i], info.min, info.max);
        inst_obj[i] = out.objs.len() as u32;
        out.objs.push(Obj { x, z, top, bot, radius, tris: inst_tris[i], class: info.class });
    }
    // Occluders: one box per placement, around its opaque submeshes only.
    model_draws.sort_unstable();
    let mut subs: Vec<u32> = Vec::new();
    for group in model_draws.chunk_by(|a, b| a.0 == b.0) {
        let i = group[0].0 as usize;
        let inst = &p.instances[i];
        let (gid, info) = &models[inst_mesh[i] as usize];
        let scale = |j: usize| (inst.basis[j][0].powi(2) + inst.basis[j][1].powi(2) + inst.basis[j][2].powi(2)).sqrt();
        let big = |lo: [f32; 3], hi: [f32; 3]| lo[0] <= hi[0] && (hi[1] - lo[1]) * scale(1) >= MIN_TALL && ((hi[0] - lo[0]) * scale(0)).max((hi[2] - lo[2]) * scale(2)) >= MIN_WIDE;
        let (mut lo, mut hi) = ([f32::MAX; 3], [f32::MIN; 3]);
        let (mut alo, mut ahi) = ([f32::MAX; 3], [f32::MIN; 3]);
        subs.clear();
        let mut has_unknown = false;
        let mut classes = [0u32; 5];
        for &(_, s, class) in group {
            let Some(&(slo, shi)) = info.sub_box.get(s as usize) else { continue };
            classes[class as usize] += 1;
            has_unknown |= class == M_UNKNOWN;
            for k in 0..3 {
                alo[k] = alo[k].min(slo[k]);
                ahi[k] = ahi[k].max(shi[k]);
            }
            if class == M_OPAQUE || (unknown_opaque && class == M_UNKNOWN) {
                subs.push(s);
                for k in 0..3 {
                    lo[k] = lo[k].min(slo[k]);
                    hi[k] = hi[k].max(shi[k]);
                }
            }
        }
        if !big(alo, ahi) {
            continue;
        }
        out.big_drawn += 1;
        for k in 0..5 {
            out.draws[k] += classes[k];
        }
        if !big(lo, hi) {
            out.lost_unknown += u32::from(has_unknown);
            continue;
        }
        let Some(inv) = invert(inst) else { continue };
        out.big_opaque += 1;
        subs.dedup();
        let key = subs.iter().fold(0xcbf2_9ce4_8422_2325u64, |h, &s| (h ^ u64::from(s)).wrapping_mul(0x0100_0000_01b3));
        let cached = fills.lock().unwrap().get(&(*gid, key)).copied();
        let fill = cached.unwrap_or_else(|| {
            let f = store.mesh(&p.models[inst_mesh[i] as usize], dec).and_then(MeshView::new).map_or(0.0, |v| silhouette_fill(&v, &subs, lo, hi));
            fills.lock().unwrap().insert((*gid, key), f);
            f
        });
        let (mut slo, mut shi) = (lo, hi);
        for k in [0usize, 2] {
            let (c, half) = (0.5 * (lo[k] + hi[k]), 0.5 * (hi[k] - lo[k]) * KEEP_WIDE);
            slo[k] = c - half;
            shi[k] = c + half;
        }
        shi[1] = hi[1] - (hi[1] - lo[1]) * CUT_TOP;
        let (mut wlo, mut whi) = ([f64::MAX; 2], [f64::MIN; 2]);
        for c in 0..8 {
            let v = [if c & 1 == 0 { slo[0] } else { shi[0] }, if c & 2 == 0 { slo[1] } else { shi[1] }, if c & 4 == 0 { slo[2] } else { shi[2] }];
            let w = xf(&p.origin, inst, v);
            wlo = [wlo[0].min(w[0]), wlo[1].min(w[2])];
            whi = [whi[0].max(w[0]), whi[1].max(w[2])];
        }
        let org = [p.origin[0] + f64::from(inst.local[0]), p.origin[1] + f64::from(inst.local[1]), p.origin[2] + f64::from(inst.local[2])];
        let (sx, sz) = ((hi[0] - lo[0]) * scale(0), (hi[2] - lo[2]) * scale(2));
        out.occs.push(Occ { inv, org, lo, hi, slo, shi, wlo, whi, size: [sx.max(sz), sx.min(sz), (hi[1] - lo[1]) * scale(1)], fill, model: *gid, obj: inst_obj[i], sets: 0 });
    }
    // Generated meshes: targets (curve items) and the terrain height grid.
    let mut m = CookedMesh::default();
    for g in 0..p.mesh_count() {
        if gen_inst[g] == u32::MAX {
            continue;
        }
        p.decode_mesh(g, &mut m);
        let inst = &p.instances[gen_inst[g] as usize];
        let mesh_class = p.mesh_classes.get(g).copied().unwrap_or_default();
        let class = if matches!(mesh_class, MeshClass::Item) { C_CURVE } else { C_GROUND };
        let (x, z, top, bot, radius) = placed(&p.origin, inst, m.min, m.max);
        let tris: u32 = m.submeshes.iter().map(|s| s.lods[0].index_count / 3).sum();
        out.objs.push(Obj { x, z, top, bot, radius, tris, class });
        if matches!(mesh_class, MeshClass::Terrain | MeshClass::Patch) {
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
    out
}

/// Distance to the nearest set cell, metres (Felzenszwalb and Huttenlocher,
/// "Distance Transforms of Sampled Functions", 2012).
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

#[derive(Default, Clone)]
struct Pool {
    vis: f64,
    vis_tris: f64,
    comb: [f64; NSET],
    comb_tris: [f64; NSET],
    strict: [f64; NSET],
}

#[derive(Default, Clone)]
struct Vis {
    /// Per 200 m stretch: objects in range, hidden by terrain, left visible, then hidden per set.
    seg_in: Vec<u32>,
    seg_terr: Vec<u32>,
    seg_comb: Vec<[u32; NSET]>,
    /// By target kind: model, plant, curve item.
    pool: [Pool; 3],
    /// By distance of the target from the route: left visible, hidden per set.
    band: [[f64; 1 + NSET]; 4],
    /// Single camera spots: pairs, hidden by terrain, hidden by a box (terrain-visible pairs only).
    pairs: f64,
    pairs_terr: f64,
    pairs_box: [f64; NSET],
    /// Hidden (object, stretch) pairs by the model of the box that did it, for sets 1 and 2.
    credit: [HashMap<u32, u32>; 2],
    tests: u64,
}

fn main() -> Result<()> {
    std::thread::spawn(|| {
        std::thread::sleep(Duration::from_secs(570));
        eprintln!("occluder_census: hard deadline of 570 s reached, stopping");
        std::process::exit(3);
    });
    let t0 = Instant::now();
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    if let Some(i) = args.iter().position(|a| a == "--unknown-opaque") {
        args.remove(i);
        UNKNOWN_OPAQUE.store(true, Ordering::Relaxed);
    }
    let game = take(&mut args, "--game").or_else(|| std::env::var("WTS_GAME").ok()).unwrap_or_else(|| "F:/Steam/steamapps/common/American Truck Simulator".into());
    let cook = PathBuf::from(take(&mut args, "--cook").unwrap_or_else(|| wts_cook::all::cache_dir().display().to_string()));
    let cache = PathBuf::from(take(&mut args, "--cache").context("--cache DIR is required")?);
    let ro: Vec<PathBuf> = take(&mut args, "--ro").map(|s| s.split(',').map(PathBuf::from).collect()).unwrap_or_default();
    let route_path = take(&mut args, "--route").unwrap_or_else(|| "bench/route-ats-gate.json".into());

    let route: serde_json::Value = serde_json::from_slice(&std::fs::read(&route_path).with_context(|| route_path.clone())?)?;
    let eye = route["camera_height_m"].as_f64().unwrap_or(3.5);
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

    let mut ids: Vec<SectorId> = builder.sectors().filter(|&id| pts.iter().any(|p| sector_distance(id, p[0], p[2]) <= LOAD_RADIUS)).collect();
    ids.sort_by_key(|i| (i.x, i.z));
    let (minx, maxx) = (ids.iter().map(|i| i.x).min().unwrap_or(0) - 1, ids.iter().map(|i| i.x).max().unwrap_or(0) + 2);
    let (minz, maxz) = (ids.iter().map(|i| i.z).min().unwrap_or(0) - 1, ids.iter().map(|i| i.z).max().unwrap_or(0) + 2);
    let bounds = (f64::from(minx) * SECTOR, f64::from(minz) * SECTOR, f64::from(maxx) * SECTOR, f64::from(maxz) * SECTOR);
    let hf = Frame::new(bounds.0, bounds.1, bounds.2, bounds.3, HCELL);
    let df = Frame::new(bounds.0, bounds.1, bounds.2, bounds.3, CELL);
    let of = Frame::new(bounds.0, bounds.1, bounds.2, bounds.3, OCELL);

    let intern = Mutex::new(Intern::default());
    let fills: Mutex<HashMap<(u32, u64), f32>> = Mutex::new(HashMap::new());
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
                    let o = digest(&pkg, &store, &mut dec, &intern, &fills, hf);
                    outs.lock().unwrap().push((i, o));
                }
            });
        }
    });
    let mut outs = outs.into_inner().unwrap();
    outs.sort_by_key(|o| o.0);
    let intern = intern.into_inner().unwrap();
    println!("{} sectors within {LOAD_RADIUS:.0} m of the route, loaded in {:.0} s: {} read from a cache, {} built", ids.len(), t0.elapsed().as_secs_f32(), outs.iter().filter(|o| o.1.cached).count(), outs.iter().filter(|o| !o.1.cached).count());

    let mut height = vec![f32::NEG_INFINITY; hf.w * hf.h];
    let mut objs: Vec<Obj> = Vec::new();
    let mut occs: Vec<Occ> = Vec::new();
    let (mut big_drawn, mut big_opaque, mut lost_unknown, mut draws) = (0u32, 0u32, 0u32, [0u64; 5]);
    for (_, o) in &outs {
        let base = objs.len() as u32;
        objs.extend_from_slice(&o.objs);
        occs.extend(o.occs.iter().cloned().map(|mut c| {
            c.obj += base;
            c
        }));
        for (&c, &h) in &o.heights {
            height[c as usize] = height[c as usize].max(h);
        }
        big_drawn += o.big_drawn;
        big_opaque += o.big_opaque;
        lost_unknown += o.lost_unknown;
        for k in 0..5 {
            draws[k] += u64::from(o.draws[k]);
        }
    }
    drop(outs);
    let class_count = |c: u8| objs.iter().filter(|o| o.class == c).count();
    println!("objects {}: {} plants, {} model items, {} prefabs, {} curve items; {} models, {} materials", objs.len(), class_count(C_PLANT), class_count(C_ITEM), class_count(C_PREFAB), class_count(C_CURVE), intern.models.len(), intern.mat_class.len());

    // ------------------------------------------------------------ census
    let mat_count = |c: u8| intern.mat_class.iter().filter(|&&m| m == c).count();
    println!("\n== H1. Census of big opaque placements (opaque box at least {MIN_TALL} m tall and {MIN_WIDE} m wide; plants left out by model path) ==");
    println!("materials: {} opaque, {} alpha-tested, {} blended, {} not drawn (shadow, light, water), {} not in the cook store (unknown{})", mat_count(M_OPAQUE), mat_count(M_CUTOUT), mat_count(M_BLEND), mat_count(M_HIDDEN), mat_count(M_UNKNOWN), if UNKNOWN_OPAQUE.load(Ordering::Relaxed) { ", counted as opaque in this run" } else { ", counted as not opaque" });
    let dsum: u64 = draws.iter().sum();
    println!(
        "placements whose whole drawn box is big enough: {big_drawn}; with a big enough opaque box: {big_opaque} ({:.1} %); dropped while drawing an unknown material: {lost_unknown}. Their draws: opaque {:.1} %, alpha-tested {:.1} %, blended {:.1} %, not drawn {:.1} %, unknown {:.1} %",
        pct(f64::from(big_opaque), f64::from(big_drawn)), pct(draws[0] as f64, dsum as f64), pct(draws[1] as f64, dsum as f64), pct(draws[2] as f64, dsum as f64), pct(draws[3] as f64, dsum as f64), pct(draws[4] as f64, dsum as f64)
    );
    let nmodel = intern.models.len();
    // Per model: copies with any silhouette, 50 % and 90 %; then size and fill sums.
    let mut copies = vec![[0u32; 3]; nmodel];
    let mut sums = vec![[0.0f64; 4]; nmodel];
    for o in &occs {
        let m = o.model as usize;
        copies[m][0] += 1;
        copies[m][1] += u32::from(o.fill >= 0.5);
        copies[m][2] += u32::from(o.fill >= 0.9);
        for k in 0..3 {
            sums[m][k] += f64::from(o.size[k]);
        }
        sums[m][3] += f64::from(o.fill);
    }
    let ranked = |k: usize| -> Vec<usize> {
        let mut v: Vec<usize> = (0..nmodel).filter(|&m| copies[m][k] > 0).collect();
        v.sort_by(|&a, &b| copies[b][k].cmp(&copies[a][k]).then(intern.model_names[a].cmp(&intern.model_names[b])));
        v
    };
    let top20: Vec<usize> = ranked(2).into_iter().take(20).collect();
    let table = |title: &str, list: &[usize], k: usize| {
        println!("\n{title}");
        println!("{:>3} {:>7} {:>8} {:>8} {:>8} {:>7}  model", "#", "copies", "wide m", "deep m", "tall m", "solid %");
        for (i, &m) in list.iter().enumerate() {
            let n = f64::from(copies[m][0]);
            println!("{:>3} {:>7} {:>8.1} {:>8.1} {:>8.1} {:>7.0}  {}", i + 1, copies[m][k], sums[m][0] / n, sums[m][1] / n, sums[m][2] / n, 100.0 * sums[m][3] / n, intern.model_names[m]);
        }
    };
    table("The 20 most repeated, solid silhouette (opaque triangles cover 90 % or more of both side views of the box):", &top20, 2);
    table("The 20 most repeated, silhouette not checked (what the solid rule removes):", &ranked(0).into_iter().take(20).collect::<Vec<_>>(), 0);
    for (k, name) in [(0usize, "silhouette not checked"), (1, "half solid (50 %)"), (2, "solid (90 %)")] {
        let r = ranked(k);
        let total: u32 = r.iter().map(|&m| copies[m][k]).sum();
        let rep = |n: u32| (r.iter().filter(|&&m| copies[m][k] >= n).count(), r.iter().filter(|&&m| copies[m][k] >= n).map(|&m| copies[m][k]).sum::<u32>());
        let (r5, r20) = (rep(REPEAT), rep(20));
        println!("{name}: {total} placements of {} models; {} models have 5+ copies ({} placements, {:.1} %); {} have 20+ ({} placements, {:.1} %)", r.len(), r5.0, r5.1, pct(f64::from(r5.1), f64::from(total)), r20.0, r20.1, pct(f64::from(r20.1), f64::from(total)));
    }
    let prefab_occ = occs.iter().filter(|o| intern.models[o.model as usize].class == C_PREFAB).count();
    println!("of the {} boxes, {} are prefabs ({} of them solid)", occs.len(), prefab_occ, occs.iter().filter(|o| o.fill >= 0.9 && intern.models[o.model as usize].class == C_PREFAB).count());
    for o in &mut occs {
        let m = o.model as usize;
        let (half, solid) = (o.fill >= 0.5, o.fill >= 0.9);
        o.sets = 1
            | u8::from(solid) << 1
            | u8::from(solid && copies[m][2] >= REPEAT) << 2
            | u8::from(solid && copies[m][2] >= 20) << 3
            | u8::from(solid && top20.contains(&m)) << 4
            | u8::from(copies[m][0] >= REPEAT) << 5
            | u8::from(half) << 6
            | u8::from(half && copies[m][1] >= REPEAT) << 7;
    }

    // Occluder lookup grid.
    let mut cell_n = vec![0u32; of.w * of.h + 1];
    let span = |o: &Occ| {
        let c = |v: f64, x0: f64, n: usize| (((v - x0) / OCELL).floor().max(0.0) as usize).min(n - 1);
        (c(o.wlo[0], of.x0, of.w), c(o.whi[0], of.x0, of.w), c(o.wlo[1], of.z0, of.h), c(o.whi[1], of.z0, of.h))
    };
    for o in &occs {
        let (a, b, c, d) = span(o);
        for z in c..=d {
            for x in a..=b {
                cell_n[z * of.w + x + 1] += 1;
            }
        }
    }
    for i in 1..cell_n.len() {
        cell_n[i] += cell_n[i - 1];
    }
    let mut cell_occ = vec![0u32; *cell_n.last().unwrap_or(&0) as usize];
    let mut fillp = cell_n.clone();
    for (i, o) in occs.iter().enumerate() {
        let (a, b, c, d) = span(o);
        for z in c..=d {
            for x in a..=b {
                let p = &mut fillp[z * of.w + x];
                cell_occ[*p as usize] = i as u32;
                *p += 1;
            }
        }
    }
    drop(fillp);

    // Distance of every object to the route.
    let mut on_route = vec![false; df.w * df.h];
    for w in pts.windows(2) {
        let steps = (((w[1][0] - w[0][0]).powi(2) + (w[1][2] - w[0][2]).powi(2)).sqrt() / (CELL * 0.5)).ceil().max(1.0) as usize;
        for s in 0..=steps {
            let t = s as f64 / steps as f64;
            if let Some(c) = df.idx(w[0][0] + (w[1][0] - w[0][0]) * t, w[0][2] + (w[1][2] - w[0][2]) * t) {
                on_route[c] = true;
            }
        }
    }
    let route_d = edt(&on_route, df.w, df.h);
    let d_route: Vec<f32> = objs.iter().map(|o| df.idx(o.x, o.z).map_or(f32::MAX, |c| route_d[c])).collect();

    // ------------------------------------------------------------ sight lines
    println!("\n== H2. Sight lines (camera every 50 m at {eye} m, range 1500 m, every 4th object, terrain as in C; box shrunk to {:.0} % wide and deep, top lowered {:.0} %) ==", KEEP_WIDE * 100.0, CUT_TOP * 100.0);
    let mut cams: Vec<[f64; 3]> = Vec::new();
    {
        let (mut s, mut k) = (0.0, 0usize);
        let total = cum.last().copied().unwrap_or(0.0);
        while s <= total {
            while k + 2 < pts.len() && cum[k + 1] < s {
                k += 1;
            }
            let t = ((s - cum[k]) / (cum[k + 1] - cum[k]).max(1e-6)).clamp(0.0, 1.0);
            let p = |a: usize| pts[k][a] + (pts[k + 1][a] - pts[k][a]) * t;
            cams.push([p(0), p(1) + eye, p(2)]);
            s += 50.0;
        }
    }
    let hsample = |x: f32, z: f32| -> f32 {
        let (cx, cz) = ((x / HCELL as f32) as isize, (z / HCELL as f32) as isize);
        if cx < 0 || cz < 0 || cx as usize >= hf.w || cz as usize >= hf.h { f32::NEG_INFINITY } else { height[cz as usize * hf.w + cx as usize] }
    };
    let mut buckets: HashMap<(i32, i32), Vec<u32>> = HashMap::new();
    for (i, c) in cams.iter().enumerate() {
        buckets.entry((((c[0] - hf.x0) / 500.0).floor() as i32, ((c[2] - hf.z0) / 500.0).floor() as i32)).or_default().push(i as u32);
    }
    let targets: Vec<usize> = (0..objs.len()).filter(|&i| i % 4 == 0 && d_route[i] <= 1500.0 && matches!(objs[i].class, C_ITEM | C_PLANT | C_CURVE)).collect();
    // Which occluder a target is itself, if any.
    let mut self_occ: HashMap<u32, u32> = HashMap::new();
    for (i, o) in occs.iter().enumerate() {
        self_occ.insert(o.obj, i as u32);
    }
    let nseg = cams.len() / 4 + 1;
    let threads = std::thread::available_parallelism().map_or(8, |n| n.get()).min(24);
    let chunk = targets.len().div_ceil(threads).max(1);
    let t1 = Instant::now();
    let parts: Vec<Vis> = std::thread::scope(|s| {
        let handles: Vec<_> = targets
            .chunks(chunk)
            .map(|part| {
                let (objs, occs, cams, buckets, d_route, hsample, cell_n, cell_occ, self_occ) = (&objs, &occs, &cams, &buckets, &d_route, &hsample, &cell_n, &cell_occ, &self_occ);
                s.spawn(move || {
                    let mut v = Vis { seg_in: vec![0; nseg], seg_terr: vec![0; nseg], seg_comb: vec![[0; NSET]; nseg], ..Default::default() };
                    let mut list: Vec<u32> = Vec::new();
                    let mut stamp = vec![0u32; occs.len()];
                    let mut tick = 0u32;
                    for &i in part {
                        let o = &objs[i];
                        let (ox, oz) = ((o.x - hf.x0) as f32, (o.z - hf.z0) as f32);
                        list.clear();
                        let (bx, bz) = ((ox / 500.0).floor() as i32, (oz / 500.0).floor() as i32);
                        for dx in -3..=3 {
                            for dz in -3..=3 {
                                if let Some(b) = buckets.get(&(bx + dx, bz + dz)) {
                                    list.extend(b.iter().filter(|&&c| (cams[c as usize][0] - o.x).powi(2) + (cams[c as usize][2] - o.z).powi(2) <= 1500.0 * 1500.0));
                                }
                            }
                        }
                        if list.is_empty() {
                            continue;
                        }
                        list.sort_unstable();
                        let me = self_occ.get(&(i as u32)).copied().unwrap_or(u32::MAX);
                        let kind = match o.class {
                            C_ITEM => 0,
                            C_PLANT => 1,
                            _ => 2,
                        };
                        let band = match d_route[i] {
                            d if d <= 250.0 => 0,
                            d if d <= 500.0 => 1,
                            d if d <= 1000.0 => 2,
                            _ => 3,
                        };
                        // Stretch state: seen past terrain, sets hiding it at every spot (with
                        // and without terrain's help), and the first box that hid it.
                        let (mut seg, mut seen_terr, mut comb, mut strict, mut who) = (u32::MAX, false, 0xffu8, 0xffu8, [u32::MAX; 2]);
                        let close = |v: &mut Vis, seg: u32, seen_terr: bool, comb: u8, strict: u8, who: [u32; 2]| {
                            let s = seg as usize;
                            v.seg_in[s] += 1;
                            if !seen_terr {
                                v.seg_terr[s] += 1;
                                return;
                            }
                            let p = &mut v.pool[kind];
                            p.vis += 1.0;
                            p.vis_tris += f64::from(o.tris);
                            v.band[band][0] += 1.0;
                            for b in 0..NSET {
                                if comb >> b & 1 == 1 {
                                    v.seg_comb[s][b] += 1;
                                    p.comb[b] += 1.0;
                                    p.comb_tris[b] += f64::from(o.tris);
                                    v.band[band][1 + b] += 1.0;
                                }
                                if strict >> b & 1 == 1 {
                                    p.strict[b] += 1.0;
                                }
                            }
                            for (k, b) in [1usize, 2].into_iter().enumerate() {
                                if comb >> b & 1 == 1 && who[k] != u32::MAX {
                                    *v.credit[k].entry(who[k]).or_insert(0) += 1;
                                }
                            }
                        };
                        for &c in &list {
                            if c / 4 != seg {
                                if seg != u32::MAX {
                                    close(&mut v, seg, seen_terr, comb, strict, who);
                                }
                                (seg, seen_terr, comb, strict, who) = (c / 4, false, 0xff, 0xff, [u32::MAX; 2]);
                            }
                            let cam = cams[c as usize];
                            let (cx, cz) = ((cam[0] - hf.x0) as f32, (cam[2] - hf.z0) as f32);
                            let len = ((cx - ox).powi(2) + (cz - oz).powi(2)).sqrt();
                            let steps = (len / HCELL as f32).ceil() as usize;
                            let mut terr_seen = true;
                            for k in 2..steps.saturating_sub(2) {
                                let t = k as f32 / steps as f32;
                                if hsample(cx + (ox - cx) * t, cz + (oz - cz) * t) > cam[1] as f32 + (o.top - cam[1] as f32) * t + BIAS {
                                    terr_seen = false;
                                    break;
                                }
                            }
                            // Boxes: six points around the target, all behind one box.
                            let len = f64::from(len).max(1e-3);
                            let (px, pz) = (-(o.z - cam[2]) / len * f64::from(o.radius), (o.x - cam[0]) / len * f64::from(o.radius));
                            let mut mask = 0u8;
                            let mut first = [u32::MAX; 2];
                            tick += 1;
                            let osteps = (len / 8.0).ceil() as usize;
                            let mut last = usize::MAX;
                            for k in 0..=osteps {
                                let t = k as f64 / osteps as f64;
                                let Some(cell) = of.idx(cam[0] + (o.x - cam[0]) * t, cam[2] + (o.z - cam[2]) * t) else { continue };
                                if cell == last {
                                    continue;
                                }
                                last = cell;
                                for &oi in &cell_occ[cell_n[cell] as usize..cell_n[cell + 1] as usize] {
                                    if stamp[oi as usize] == tick || oi == me {
                                        continue;
                                    }
                                    stamp[oi as usize] = tick;
                                    let b = &occs[oi as usize];
                                    if b.sets & !mask == 0 {
                                        continue;
                                    }
                                    v.tests += 1;
                                    let a = b.local(cam);
                                    if b.inside(a) || b.inside(b.local([o.x, f64::from(o.top), o.z])) || b.inside(b.local([o.x, f64::from(o.bot), o.z])) {
                                        continue;
                                    }
                                    let all = [-1.0f64, 0.0, 1.0].iter().all(|&s| [o.top, o.bot].iter().all(|&y| b.blocks(a, b.local([o.x + px * s, f64::from(y), o.z + pz * s]))));
                                    if all {
                                        for (k, bit) in [1usize, 2].into_iter().enumerate() {
                                            if b.sets >> bit & 1 == 1 && first[k] == u32::MAX {
                                                first[k] = b.model;
                                            }
                                        }
                                        mask |= b.sets;
                                    }
                                }
                            }
                            v.pairs += 1.0;
                            if terr_seen {
                                for b in 0..NSET {
                                    v.pairs_box[b] += f64::from(mask >> b & 1);
                                }
                                for k in 0..2 {
                                    if who[k] == u32::MAX {
                                        who[k] = first[k];
                                    }
                                }
                            } else {
                                v.pairs_terr += 1.0;
                            }
                            seen_terr |= terr_seen;
                            comb &= if terr_seen { mask } else { 0xff };
                            strict &= mask;
                        }
                        close(&mut v, seg, seen_terr, comb, strict, who);
                    }
                    v
                })
            })
            .collect();
        handles.into_iter().map(|h| h.join().expect("visibility thread")).collect()
    });
    let mut vis = Vis { seg_in: vec![0; nseg], seg_terr: vec![0; nseg], seg_comb: vec![[0; NSET]; nseg], ..Default::default() };
    for p in &parts {
        for s in 0..nseg {
            vis.seg_in[s] += p.seg_in[s];
            vis.seg_terr[s] += p.seg_terr[s];
            for b in 0..NSET {
                vis.seg_comb[s][b] += p.seg_comb[s][b];
            }
        }
        for k in 0..3 {
            let (a, b) = (&mut vis.pool[k], &p.pool[k]);
            a.vis += b.vis;
            a.vis_tris += b.vis_tris;
            for s in 0..NSET {
                a.comb[s] += b.comb[s];
                a.comb_tris[s] += b.comb_tris[s];
                a.strict[s] += b.strict[s];
            }
        }
        for k in 0..4 {
            for s in 0..=NSET {
                vis.band[k][s] += p.band[k][s];
            }
        }
        vis.pairs += p.pairs;
        vis.pairs_terr += p.pairs_terr;
        for s in 0..NSET {
            vis.pairs_box[s] += p.pairs_box[s];
        }
        for k in 0..2 {
            for (&m, &n) in &p.credit[k] {
                *vis.credit[k].entry(m).or_insert(0) += n;
            }
        }
        vis.tests += p.tests;
    }
    let q = |v: &[f64], f: f64| if v.is_empty() { 0.0 } else { v[((v.len() - 1) as f64 * f).round() as usize] };
    let (seg_in, seg_terr): (f64, f64) = (vis.seg_in.iter().map(|&n| f64::from(n)).sum(), vis.seg_terr.iter().map(|&n| f64::from(n)).sum());
    let mut terr_share: Vec<f64> = (0..nseg).filter(|&s| vis.seg_in[s] > 0).map(|s| pct(f64::from(vis.seg_terr[s]), f64::from(vis.seg_in[s]))).collect();
    terr_share.sort_by(f64::total_cmp);
    println!("{} camera spots, {} objects tested, {} boxes, {:.0} million box tests in {:.1} s", cams.len(), targets.len(), occs.len(), vis.tests as f64 / 1e6, t1.elapsed().as_secs_f32());
    println!(
        "check against C: terrain hides from one camera spot {:.1} % of pairs; from a whole 200 m stretch: mean {:.1} %, median {:.1} %, 90th percentile {:.1} % ({} stretches)",
        pct(vis.pairs_terr, vis.pairs), terr_share.iter().sum::<f64>() / terr_share.len().max(1) as f64, q(&terr_share, 0.5), q(&terr_share, 0.9), terr_share.len()
    );
    let vis_all: f64 = vis.pool.iter().map(|p| p.vis).sum();
    let tris_all: f64 = vis.pool.iter().map(|p| p.vis_tris).sum();
    println!("(object, 200 m stretch) pairs in range: {seg_in:.0}; hidden by terrain: {seg_terr:.0} ({:.1} %); left visible by terrain: {vis_all:.0} (models {:.0}, plants {:.0}, curve items {:.0})", pct(seg_terr, seg_in), vis.pool[0].vis, vis.pool[1].vis, vis.pool[2].vis);
    println!("\nshare of the pairs terrain leaves visible that a box hides from the whole stretch");
    println!("{:<38} {:>8} {:>8} {:>8} {:>8} {:>8} {:>10} {:>8} {:>8} {:>8} {:>9}", "boxes allowed", "all %", "models %", "plants %", "curves %", "tris %", "box only %", "median %", "90th %", "1 spot %", "boxes");
    for b in 0..NSET {
        let sum = |f: &dyn Fn(&Pool) -> f64| vis.pool.iter().map(f).sum::<f64>();
        let mut share: Vec<f64> = (0..nseg).filter(|&s| vis.seg_in[s] > vis.seg_terr[s]).map(|s| pct(f64::from(vis.seg_comb[s][b]), f64::from(vis.seg_in[s] - vis.seg_terr[s]))).collect();
        share.sort_by(f64::total_cmp);
        println!(
            "{:<38} {:>8.2} {:>8.2} {:>8.2} {:>8.2} {:>8.2} {:>10.2} {:>8.2} {:>8.2} {:>8.2} {:>9}",
            SET_NAMES[b],
            pct(sum(&|p| p.comb[b]), vis_all),
            pct(vis.pool[0].comb[b], vis.pool[0].vis),
            pct(vis.pool[1].comb[b], vis.pool[1].vis),
            pct(vis.pool[2].comb[b], vis.pool[2].vis),
            pct(sum(&|p| p.comb_tris[b]), tris_all),
            pct(sum(&|p| p.strict[b]), vis_all),
            q(&share, 0.5),
            q(&share, 0.9),
            pct(vis.pairs_box[b], vis.pairs - vis.pairs_terr),
            occs.iter().filter(|o| o.sets >> b & 1 == 1).count()
        );
    }
    println!("all %: at every camera spot of the stretch the object is behind terrain or behind one box (and terrain alone does not hide it). box only %: behind a box at every spot. median and 90th: over the stretches. 1 spot %: single camera spots.");
    println!("\nby distance of the object from the route (all kinds)");
    println!("{:>12} {:>12} {:>14} {:>16} {:>16}", "from route m", "visible", "any big box %", "solid, any %", "solid, 5+ %");
    for (k, name) in ["0-250", "250-500", "500-1000", "1000-1500"].iter().enumerate() {
        let r = vis.band[k];
        println!("{name:>12} {:>12.0} {:>14.2} {:>16.2} {:>16.2}", r[0], pct(r[1], r[0]), pct(r[2], r[0]), pct(r[3], r[0]));
    }

    // ------------------------------------------------------------ who hides
    println!("\n== H3. How many models do the hiding (each hidden pair goes to the first box that hid it) ==");
    for (k, name) in [(0usize, "solid, any model"), (1, "solid, models with 5+ copies")] {
        let mut v: Vec<(u32, u32)> = vis.credit[k].iter().map(|(&m, &n)| (m, n)).collect();
        v.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
        let total: u32 = v.iter().map(|x| x.1).sum();
        let (mut acc, mut n80, mut n50) = (0u32, 0usize, 0usize);
        for (i, x) in v.iter().enumerate() {
            if f64::from(acc) < 0.5 * f64::from(total) {
                n50 = i + 1;
            }
            if f64::from(acc) < 0.8 * f64::from(total) {
                n80 = i + 1;
            }
            acc += x.1;
        }
        println!("{name}: {total} hidden pairs credited to {} models; {n50} models cover 50 %, {n80} cover 80 %", v.len());
        for (m, n) in v.iter().take(10) {
            println!("  {:>7} {:>5.1} %  {:>5} copies  {}", n, pct(f64::from(*n), f64::from(total)), copies[*m as usize][2], intern.model_names[*m as usize]);
        }
    }
    println!("\ndone in {:.0} s", t0.elapsed().as_secs_f32());
    Ok(())
}
