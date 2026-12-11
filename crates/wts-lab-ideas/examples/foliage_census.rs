//! Measurement I for `docs/ideas.md`: how much could vegetation hide from the
//! road, beyond what terrain already hides?
//!
//! ```text
//! foliage_census --cache DIR [--ro DIR[,DIR]] [--route FILE] [--game DIR] [--cook DIR]
//! ```
//!
//! Runs the experiment of `docs/research/foliage-occlusion-research.md`,
//! section 5. Same inputs, cameras, targets, terrain test and unit as
//! measurement H in `occluder_census.rs` (the loading, terrain and solid-box
//! code is copied from it). Three counts:
//!
//! - A, height census: plant placements whose box top stands above 3.5 m.
//! - B, ceiling: every plant is a filled box; boxes add up along a sight line
//!   and across the six sight lines to an object.
//! - C, floor estimate: per plant model, two side views in 0.25 m cells. A cell
//!   is kept when opaque-material triangles (trunks) and leaf-card texels whose
//!   alpha is above 0.05 at every mip level cover all of it; the kept set is
//!   then shrunk by one cell. A sight line is blocked by a plant when it
//!   crosses a kept cell of the view facing it.
//!
//! Texture alpha is read from the cooked BC1, BC2, BC3 and RGBA8 levels
//! exactly. For BC7 the lowest alpha endpoint of each 4x4 block stands in for
//! all 16 texels, which can only lower C (block layouts: Khronos Data Format
//! Specification, "BPTC compressed texture image formats"; S3TC layouts from
//! the same document).
//! Stops taking new objects after 400 s and ends itself after 560 s.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use wts_cook::blob::{MaterialView, MeshView, TextureView};
use wts_cook::{CookedMesh, Decoder, Store};
use wts_formats::defs::WorldDefs;
use wts_formats::texture::Format;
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
/// Cell of the solid-box lookup grid, metres.
const OCELL: f64 = 32.0;
/// Cell of the plant lookup grid, metres.
const PCELL: f32 = 16.0;
/// Solid boxes, as in H: at least this tall and wide, shrunk like this.
const MIN_TALL: f32 = 4.0;
const MIN_WIDE: f32 = 8.0;
const KEEP_WIDE: f32 = 0.7;
const CUT_TOP: f32 = 0.15;
/// Height line of census A, metres above the plant's base.
const TALL: f32 = 3.5;
/// Side-view cell of count C, metres, and sample points per cell side.
const MCELL: f32 = 0.25;
const SUB: usize = 4;
/// Alpha test line of count C: a texel passes above 0.05 (13 of 255).
const ALPHA_MIN: u8 = 13;
/// The sight-line pass stops taking new objects after this many seconds.
const SOFT_DEADLINE: u64 = 400;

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

/// Hider sets, one bit each. Bits 0 to 5 are found per sight line; 6 and 7 are
/// joined per line from them; 8 is H's own rule (six lines through one box).
const NSET: usize = 9;
const ALL: u16 = (1 << NSET) - 1;
const SET_NAMES: [&str; NSET] = [
    "B  plants as filled boxes",
    "C  trunks + sure leaf cells, shrunk",
    "C  trunks only, shrunk",
    "   trunks + sure leaf cells, no shrink",
    "   trunks only, no shrink",
    "H' solid model boxes, added up",
    "B + H' together",
    "C + H' together",
    "H  solid model, one box (H's rule)",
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
    /// Index into the plant lists, if this object is a plant box.
    plant: u32,
}

/// What the cheap test needs of a plant: footprint circle and height span,
/// x and z measured from the grid corner.
#[derive(Clone, Copy)]
struct Plant {
    x: f32,
    z: f32,
    r: f32,
    top: f32,
    bot: f32,
    /// Box top above the placement point.
    h_top: f32,
}

/// World to model axes of a plant placement.
#[derive(Clone, Copy)]
struct PlantXf {
    inv: [[f32; 3]; 3],
    org: [f64; 3],
    model: u32,
}

impl PlantXf {
    fn local(&self, p: [f64; 3]) -> [f64; 3] {
        let d = [p[0] - self.org[0], p[1] - self.org[1], p[2] - self.org[2]];
        let r = |k: usize| f64::from(self.inv[k][0]) * d[0] + f64::from(self.inv[k][1]) * d[1] + f64::from(self.inv[k][2]) * d[2];
        [r(0), r(1), r(2)]
    }
}

/// One big solid model placement, as a box in the model's own axes (as in H).
#[derive(Clone)]
struct Occ {
    inv: [[f64; 3]; 3],
    org: [f64; 3],
    lo: [f32; 3],
    hi: [f32; 3],
    slo: [f32; 3],
    shi: [f32; 3],
    wlo: [f64; 2],
    whi: [f64; 2],
    obj: u32,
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
    mat_names: Vec<String>,
}

#[derive(Default)]
struct SecOut {
    objs: Vec<Obj>,
    occs: Vec<Occ>,
    plants: Vec<Plant>,
    pxf: Vec<PlantXf>,
    /// Per plant model seen here: the (submesh, material) draws of one placement.
    plant_draws: Vec<(u32, Vec<(u32, u32)>)>,
    /// Plant draws by material class.
    plant_draw_class: [u64; 5],
    heights: HashMap<u32, f32>,
    cached: bool,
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

/// Share of the box's side silhouette that the given submeshes cover (as in H).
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

/// The sight line from `a` to `b` enters and leaves the box strictly between its two ends.
fn crosses(lo: &[f32; 3], hi: &[f32; 3], a: [f64; 3], b: [f64; 3]) -> bool {
    let (mut t0, mut t1) = (f64::NEG_INFINITY, f64::INFINITY);
    for k in 0..3 {
        let (l, h, d) = (f64::from(lo[k]), f64::from(hi[k]), b[k] - a[k]);
        if d.abs() < 1e-9 {
            if a[k] < l || a[k] > h {
                return false;
            }
        } else {
            let (x, y) = ((l - a[k]) / d, (h - a[k]) / d);
            t0 = t0.max(x.min(y));
            t1 = t1.min(x.max(y));
        }
    }
    t0 > 0.0 && t0 < t1 && t1 < 1.0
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
}

// ---------------------------------------------------------------- texture alpha

/// Texels of the top level whose alpha passes the test at every mip level.
struct AlphaMap {
    w: usize,
    h: usize,
    sure: Vec<u8>,
    format: Format,
    /// Share of texels that are sure, and share that pass at the top level alone.
    share: f32,
    share_top: f32,
}

impl AlphaMap {
    fn sure(&self, uv: [f32; 2]) -> bool {
        if !uv[0].is_finite() || !uv[1].is_finite() {
            return false;
        }
        let x = (((uv[0] - uv[0].floor()) * self.w as f32) as usize).min(self.w - 1);
        let y = (((uv[1] - uv[1].floor()) * self.h as f32) as usize).min(self.h - 1);
        self.sure[y * self.w + x] != 0
    }
}

fn bits(b: &[u8], at: usize, n: usize) -> u32 {
    let v = u128::from_le_bytes(b[..16].try_into().unwrap_or([0; 16]));
    ((v >> at) & ((1u128 << n) - 1)) as u32
}

/// Lowest alpha any texel of a BC7 block can decode to: every decoded value
/// lies between the endpoints of its subset, so the lowest endpoint is a floor.
fn bc7_alpha_floor(b: &[u8]) -> u8 {
    let mode = b[0].trailing_zeros();
    match mode {
        0..=3 => 255,
        4 => {
            let rot = bits(b, 5, 2) as usize;
            let c5 = |at: usize| {
                let v = bits(b, at, 5);
                (v << 3 | v >> 2) as u8
            };
            let a6 = |at: usize| {
                let v = bits(b, at, 6);
                (v << 2 | v >> 4) as u8
            };
            match rot {
                0 => a6(38).min(a6(44)),
                r => c5(8 + (r - 1) * 10).min(c5(13 + (r - 1) * 10)),
            }
        }
        5 => {
            let rot = bits(b, 6, 2) as usize;
            let c7 = |at: usize| {
                let v = bits(b, at, 7);
                (v << 1 | v >> 6) as u8
            };
            match rot {
                0 => (bits(b, 50, 8) as u8).min(bits(b, 58, 8) as u8),
                r => c7(8 + (r - 1) * 14).min(c7(15 + (r - 1) * 14)),
            }
        }
        6 => {
            let a0 = (bits(b, 49, 7) << 1 | bits(b, 63, 1)) as u8;
            let a1 = (bits(b, 56, 7) << 1 | bits(b, 64, 1)) as u8;
            a0.min(a1)
        }
        7 => (0..4)
            .map(|e| {
                let v = bits(b, 74 + e * 5, 5) << 1 | bits(b, 94 + e, 1);
                (v << 2 | v >> 4) as u8
            })
            .min()
            .unwrap_or(0),
        _ => 0,
    }
}

/// Alpha of every texel of one mip level, or `None` when the format has no alpha this tool reads.
fn mip_alpha(format: Format, data: &[u8], w: usize, h: usize) -> Option<Vec<u8>> {
    let mut out = vec![255u8; w * h];
    match format {
        Format::Rgba8 | Format::Bgra8 => {
            if data.len() < w * h * 4 {
                return None;
            }
            for (o, p) in out.iter_mut().zip(data.chunks_exact(4)) {
                *o = p[3];
            }
        }
        Format::Bc1 | Format::Bc2 | Format::Bc3 | Format::Bc7 => {
            let size = if format == Format::Bc1 { 8 } else { 16 };
            let (bw, bh) = (w.div_ceil(4), h.div_ceil(4));
            if data.len() < bw * bh * size {
                return None;
            }
            for by in 0..bh {
                for bx in 0..bw {
                    let b = &data[(by * bw + bx) * size..][..size];
                    let mut a = [255u8; 16];
                    match format {
                        Format::Bc1 => {
                            let (c0, c1) = (u16::from_le_bytes([b[0], b[1]]), u16::from_le_bytes([b[2], b[3]]));
                            if c0 <= c1 {
                                let idx = u32::from_le_bytes([b[4], b[5], b[6], b[7]]);
                                for (i, v) in a.iter_mut().enumerate() {
                                    if idx >> (2 * i) & 3 == 3 {
                                        *v = 0;
                                    }
                                }
                            }
                        }
                        Format::Bc2 => {
                            for (i, v) in a.iter_mut().enumerate() {
                                *v = (b[i / 2] >> (4 * (i % 2)) & 15) * 17;
                            }
                        }
                        Format::Bc3 => {
                            let (a0, a1) = (u32::from(b[0]), u32::from(b[1]));
                            let mut pal = [a0 as u8, a1 as u8, 0, 0, 0, 0, 0, 255];
                            if a0 > a1 {
                                for k in 2..8u32 {
                                    pal[k as usize] = (((8 - k) * a0 + (k - 1) * a1) / 7) as u8;
                                }
                            } else {
                                for k in 2..6u32 {
                                    pal[k as usize] = (((6 - k) * a0 + (k - 1) * a1) / 5) as u8;
                                }
                            }
                            let idx = u64::from_le_bytes([b[2], b[3], b[4], b[5], b[6], b[7], 0, 0]);
                            for (i, v) in a.iter_mut().enumerate() {
                                *v = pal[(idx >> (3 * i) & 7) as usize];
                            }
                        }
                        _ => a = [bc7_alpha_floor(b); 16],
                    }
                    for i in 0..16 {
                        let (x, y) = (bx * 4 + i % 4, by * 4 + i / 4);
                        if x < w && y < h {
                            out[y * w + x] = a[i];
                        }
                    }
                }
            }
        }
        Format::Bc4 | Format::Bc5 | Format::Rg16 | Format::Rgb9e5 => return None,
    }
    Some(out)
}

fn alpha_map(store: &Store, dec: &mut Decoder, tobj: &str) -> Option<AlphaMap> {
    let view = TextureView::new(store.texture(tobj, dec)?)?;
    let format = view.format()?;
    let (w, h) = (view.header.width as usize, view.header.height as usize);
    if w == 0 || h == 0 || w * h > 8192 * 8192 {
        return None;
    }
    let mut sure = vec![1u8; w * h];
    let mut share_top = 0.0;
    for m in 0..view.header.mip_count as usize {
        let (mw, mh) = ((w >> m).max(1), (h >> m).max(1));
        let a = mip_alpha(format, view.mip(m), mw, mh)?;
        for y in 0..h {
            let row = (y >> m).min(mh - 1) * mw;
            for x in 0..w {
                if a[row + (x >> m).min(mw - 1)] < ALPHA_MIN {
                    sure[y * w + x] = 0;
                }
            }
        }
        if m == 0 {
            share_top = sure.iter().filter(|&&s| s != 0).count() as f32 / (w * h) as f32;
        }
    }
    let share = sure.iter().filter(|&&s| s != 0).count() as f32 / (w * h) as f32;
    Some(AlphaMap { w, h, sure, format, share, share_top })
}

// ---------------------------------------------------------------- side-view masks

/// Kept cells of one side view. Bits per cell: 1 trunks and sure leaf texels,
/// shrunk by one cell; 2 trunks only, shrunk; 4 and 8 the same two before the shrink.
struct ViewMask {
    nu: usize,
    nv: usize,
    lo: [f32; 2],
    cells: Vec<u8>,
}

struct PlantMask {
    /// View 0 looks along the model's x axis (cells over z and y), view 1 along z (cells over x and y).
    views: [ViewMask; 2],
    /// Where each view's plane stands on its depth axis.
    mid: [f32; 2],
    /// Kept cells per bit, both views added.
    kept: [u32; 4],
    cells: u32,
}

fn build_mask(view: &MeshView, draws: &[(u32, u8, Option<Arc<AlphaMap>>)], lo: [f32; 3], hi: [f32; 3]) -> Option<PlantMask> {
    let (verts, indices, submeshes) = (view.vertices(), view.indices(), view.submeshes());
    let mut kept = [0u32; 4];
    let mut cells = 0u32;
    let mut make = |u: usize| -> Option<ViewMask> {
        let (du, dv) = ((hi[u] - lo[u]).max(1e-3), (hi[1] - lo[1]).max(1e-3));
        let (nu, nv) = (((du / MCELL).ceil() as usize).max(1), ((dv / MCELL).ceil() as usize).max(1));
        if nu > 800 || nv > 800 {
            return None;
        }
        let (su, sv) = (nu * SUB, nv * SUB);
        let step = MCELL / SUB as f32;
        // Per sample point: bit 1 behind a trunk triangle, bit 2 behind a trunk triangle or a sure leaf texel.
        let mut cov = vec![0u8; su * sv];
        for (sub, class, amap) in draws {
            let Some(s) = submeshes.get(*sub as usize) else { continue };
            if *class != M_OPAQUE && amap.is_none() {
                continue;
            }
            let l = &s.lods[0];
            let Some(idx) = indices.get(l.first_index as usize..(l.first_index + l.index_count) as usize) else { continue };
            for t in idx.chunks_exact(3) {
                let get = |i: u32| verts.get((s.vertex_base + i) as usize);
                let (Some(va), Some(vb), Some(vc)) = (get(t[0]), get(t[1]), get(t[2])) else { continue };
                let p = |v: &wts_cook::Vertex| [(v.pos[u] - lo[u]) / step, (v.pos[1] - lo[1]) / step];
                let (a, b, c) = (p(va), p(vb), p(vc));
                let edge = |p: [f32; 2], q: [f32; 2], r: [f32; 2]| (q[0] - p[0]) * (r[1] - p[1]) - (q[1] - p[1]) * (r[0] - p[0]);
                let area = edge(a, b, c);
                if area.abs() < 1e-6 || !area.is_finite() {
                    continue;
                }
                let i0 = (a[0].min(b[0]).min(c[0]) - 0.5).floor().max(0.0) as usize;
                let i1 = (a[0].max(b[0]).max(c[0]).ceil().max(0.0) as usize).min(su - 1);
                let j0 = (a[1].min(b[1]).min(c[1]) - 0.5).floor().max(0.0) as usize;
                let j1 = (a[1].max(b[1]).max(c[1]).ceil().max(0.0) as usize).min(sv - 1);
                for j in j0..=j1 {
                    for i in i0..=i1 {
                        let q = [i as f32 + 0.5, j as f32 + 0.5];
                        let (w0, w1) = (edge(b, c, q) / area, edge(c, a, q) / area);
                        let w2 = 1.0 - w0 - w1;
                        if w0 < 0.0 || w1 < 0.0 || w2 < 0.0 {
                            continue;
                        }
                        let cell = &mut cov[j * su + i];
                        if *class == M_OPAQUE {
                            *cell |= 3;
                        } else if *cell & 2 == 0 {
                            let uv = [w0 * va.uv[0] + w1 * vb.uv[0] + w2 * vc.uv[0], w0 * va.uv[1] + w1 * vb.uv[1] + w2 * vc.uv[1]];
                            if amap.as_ref().is_some_and(|m| m.sure(uv)) {
                                *cell |= 2;
                            }
                        }
                    }
                }
            }
        }
        // Cells every sample point of which is covered.
        let mut full = vec![3u8; nu * nv];
        for j in 0..sv {
            for i in 0..su {
                full[(j / SUB) * nu + i / SUB] &= cov[j * su + i];
            }
        }
        let mut out = vec![0u8; nu * nv];
        for y in 0..nv {
            for x in 0..nu {
                let f = full[y * nu + x];
                let mut all = f;
                for dy in -1i32..=1 {
                    for dx in -1i32..=1 {
                        let (xx, yy) = (x as i32 + dx, y as i32 + dy);
                        all &= if xx < 0 || yy < 0 || xx as usize >= nu || yy as usize >= nv { 0 } else { full[yy as usize * nu + xx as usize] };
                    }
                }
                // full: bit 1 trunk, bit 2 trunk or leaf.
                let v = (all >> 1 & 1) | (all & 1) << 1 | (f >> 1 & 1) << 2 | (f & 1) << 3;
                out[y * nu + x] = v;
                for (k, n) in kept.iter_mut().enumerate() {
                    *n += u32::from(v >> k & 1);
                }
            }
        }
        cells += (nu * nv) as u32;
        Some(ViewMask { nu, nv, lo: [lo[u], lo[1]], cells: out })
    };
    let (v0, v1) = (make(2)?, make(0)?);
    Some(PlantMask { views: [v0, v1], mid: [0.5 * (lo[0] + hi[0]), 0.5 * (lo[2] + hi[2])], kept, cells })
}

/// Which kept-cell kinds the line from `a` to `b` (model axes) crosses, in the view facing it.
fn mask_bits(m: &PlantMask, a: [f64; 3], b: [f64; 3]) -> u8 {
    let d = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
    let (k, depth, u) = if d[0].abs() >= d[2].abs() { (0usize, 0usize, 2usize) } else { (1, 2, 0) };
    if d[depth].abs() < 1e-9 {
        return 0;
    }
    let t = (f64::from(m.mid[k]) - a[depth]) / d[depth];
    if !(t > 0.0 && t < 1.0) {
        return 0;
    }
    let v = &m.views[k];
    let (pu, pv) = ((a[u] + d[u] * t - f64::from(v.lo[0])) / f64::from(MCELL), (a[1] + d[1] * t - f64::from(v.lo[1])) / f64::from(MCELL));
    if pu < 0.0 || pv < 0.0 {
        return 0;
    }
    let (iu, iv) = (pu as usize, pv as usize);
    if iu >= v.nu || iv >= v.nv {
        return 0;
    }
    v.cells[iv * v.nu + iu]
}

// ---------------------------------------------------------------- sectors

fn digest(p: &SectorPackage, store: &Store, dec: &mut Decoder, intern: &Mutex<Intern>, fills: &Mutex<HashMap<(u32, u64), f32>>, hf: Frame) -> SecOut {
    let mut out = SecOut { cached: p.info.cached, ..Default::default() };
    let nm = p.models.len();
    let (models, mats): (Vec<(u32, Arc<ModelInfo>)>, Vec<(u8, u32)>) = {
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
                    return (g.mat_class[id as usize], id);
                }
                let class = material_class(store, dec, path);
                let id = g.mat_class.len() as u32;
                g.mat_ids.insert(path.clone(), id);
                g.mat_class.push(class);
                g.mat_names.push(path.clone());
                (class, id)
            })
            .collect();
        (models, mats)
    };
    let n = p.instances.len();
    let mut inst_mesh = vec![u32::MAX; n];
    let mut inst_tris = vec![0u32; n];
    let mut gen_inst = vec![u32::MAX; p.mesh_count()];
    // (instance, submesh, material class) of every model draw that is not a plant.
    let mut model_draws: Vec<(u32, u32, u8)> = Vec::new();
    // (model, instance, submesh, material) of every plant draw.
    let mut plant_draws: Vec<(u32, u32, u32, u32)> = Vec::new();
    for d in &p.draws {
        let i = d.instance as usize;
        if (d.mesh as usize) < nm {
            inst_mesh[i] = d.mesh;
            let info = &models[d.mesh as usize].1;
            inst_tris[i] += info.sub_tris.get(d.submesh as usize).copied().unwrap_or(0);
            let (class, mat) = mats.get(d.material as usize).copied().unwrap_or((M_UNKNOWN, u32::MAX));
            if info.class != C_PLANT {
                model_draws.push((d.instance, d.submesh, class));
            } else {
                out.plant_draw_class[class as usize] += 1;
                plant_draws.push((d.mesh, d.instance, d.submesh, mat));
            }
        } else if let Some(g) = p.generated_index(d.mesh) {
            gen_inst[g] = d.instance;
        }
    }
    plant_draws.sort_unstable();
    for group in plant_draws.chunk_by(|a, b| a.0 == b.0) {
        let first = group[0].1;
        let list = group.iter().take_while(|d| d.1 == first).map(|d| (d.2, d.3)).collect();
        out.plant_draws.push((models[group[0].0 as usize].0, list));
    }
    let mut inst_obj = vec![u32::MAX; n];
    for i in 0..n {
        if inst_mesh[i] == u32::MAX {
            continue;
        }
        let (gid, info) = &models[inst_mesh[i] as usize];
        let inst = &p.instances[i];
        let (x, z, top, bot, radius) = placed(&p.origin, inst, info.min, info.max);
        inst_obj[i] = out.objs.len() as u32;
        let mut plant = u32::MAX;
        if info.class == C_PLANT && info.min[0] < info.max[0]
            && let Some(inv) = invert(inst) {
                let org = [p.origin[0] + f64::from(inst.local[0]), p.origin[1] + f64::from(inst.local[1]), p.origin[2] + f64::from(inst.local[2])];
                plant = out.plants.len() as u32;
                out.plants.push(Plant { x: (x - hf.x0) as f32, z: (z - hf.z0) as f32, r: radius, top, bot, h_top: top - org[1] as f32 });
                out.pxf.push(PlantXf { inv: inv.map(|r| r.map(|v| v as f32)), org, model: *gid });
            }
        out.objs.push(Obj { x, z, top, bot, radius, tris: inst_tris[i], class: info.class, plant });
    }
    // Solid boxes: one per placement, around its opaque submeshes only (as in H).
    model_draws.sort_unstable();
    let mut subs: Vec<u32> = Vec::new();
    for group in model_draws.chunk_by(|a, b| a.0 == b.0) {
        let i = group[0].0 as usize;
        let inst = &p.instances[i];
        let (gid, info) = &models[inst_mesh[i] as usize];
        let scale = |j: usize| (inst.basis[j][0].powi(2) + inst.basis[j][1].powi(2) + inst.basis[j][2].powi(2)).sqrt();
        let big = |lo: [f32; 3], hi: [f32; 3]| lo[0] <= hi[0] && (hi[1] - lo[1]) * scale(1) >= MIN_TALL && ((hi[0] - lo[0]) * scale(0)).max((hi[2] - lo[2]) * scale(2)) >= MIN_WIDE;
        let (mut lo, mut hi) = ([f32::MAX; 3], [f32::MIN; 3]);
        subs.clear();
        for &(_, s, class) in group {
            let Some(&(slo, shi)) = info.sub_box.get(s as usize) else { continue };
            if class == M_OPAQUE {
                subs.push(s);
                for k in 0..3 {
                    lo[k] = lo[k].min(slo[k]);
                    hi[k] = hi[k].max(shi[k]);
                }
            }
        }
        if !big(lo, hi) {
            continue;
        }
        let Some(inv) = invert(inst) else { continue };
        subs.dedup();
        let key = subs.iter().fold(0xcbf2_9ce4_8422_2325u64, |h, &s| (h ^ u64::from(s)).wrapping_mul(0x0100_0000_01b3));
        let cached = fills.lock().unwrap().get(&(*gid, key)).copied();
        let fill = cached.unwrap_or_else(|| {
            let f = store.mesh(&p.models[inst_mesh[i] as usize], dec).and_then(MeshView::new).map_or(0.0, |v| silhouette_fill(&v, &subs, lo, hi));
            fills.lock().unwrap().insert((*gid, key), f);
            f
        });
        if fill < 0.9 {
            continue;
        }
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
        out.occs.push(Occ { inv, org, lo, hi, slo, shi, wlo, whi, obj: inst_obj[i] });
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
        out.objs.push(Obj { x, z, top, bot, radius, tris, class, plant: u32::MAX });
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
    /// Per 200 m stretch: objects in range, hidden by terrain, then hidden per set.
    seg_in: Vec<u32>,
    seg_terr: Vec<u32>,
    seg_comb: Vec<[u32; NSET]>,
    /// By target kind: model, plant, curve item.
    pool: [Pool; 3],
    /// By distance of the target from the route: left visible, hidden per set.
    band: [[f64; 1 + NSET]; 4],
    /// Single camera spots: pairs, hidden by terrain, hidden per set (terrain-visible pairs only).
    pairs: f64,
    pairs_terr: f64,
    pairs_set: [f64; NSET],
    cell_visits: u64,
    cheap_tests: u64,
    box_tests: u64,
    done: u64,
}

fn main() -> Result<()> {
    std::thread::spawn(|| {
        std::thread::sleep(Duration::from_secs(560));
        eprintln!("foliage_census: hard deadline of 560 s reached, stopping");
        std::process::exit(3);
    });
    let t0 = Instant::now();
    let mut args: Vec<String> = std::env::args().skip(1).collect();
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
    let pf = Frame::new(bounds.0, bounds.1, bounds.2, bounds.3, f64::from(PCELL));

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
    let mut plants: Vec<Plant> = Vec::new();
    let mut pxf: Vec<PlantXf> = Vec::new();
    let mut model_draws: HashMap<u32, Vec<(u32, u32)>> = HashMap::new();
    let mut plant_draw_class = [0u64; 5];
    for (_, o) in &outs {
        let (base, pbase) = (objs.len() as u32, plants.len() as u32);
        objs.extend(o.objs.iter().map(|ob| {
            let mut ob = *ob;
            if ob.plant != u32::MAX {
                ob.plant += pbase;
            }
            ob
        }));
        occs.extend(o.occs.iter().cloned().map(|mut c| {
            c.obj += base;
            c
        }));
        plants.extend_from_slice(&o.plants);
        pxf.extend_from_slice(&o.pxf);
        for (gid, list) in &o.plant_draws {
            model_draws.entry(*gid).or_insert_with(|| list.clone());
        }
        for k in 0..5 {
            plant_draw_class[k] += o.plant_draw_class[k];
        }
        for (&c, &h) in &o.heights {
            height[c as usize] = height[c as usize].max(h);
        }
    }
    drop(outs);
    let class_count = |c: u8| objs.iter().filter(|o| o.class == c).count();
    println!("objects {}: {} plants ({} with a box), {} model items, {} prefabs, {} curve items; {} models, {} materials; {} solid model boxes", objs.len(), class_count(C_PLANT), plants.len(), class_count(C_ITEM), class_count(C_PREFAB), class_count(C_CURVE), intern.models.len(), intern.mat_class.len(), occs.len());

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

    // ------------------------------------------------------------ A: height census
    println!("\n== I-A. Height census of plant placements (box top above the placement point) ==");
    let nmodel = intern.models.len();
    let np = plants.len().max(1) as f64;
    for line in [1.0f32, 2.2, 3.0, TALL, 5.0, 8.0, 12.0] {
        println!("box top above {line:>4.1} m: {:>8} placements, {:>5.1} %", plants.iter().filter(|p| p.h_top > line).count(), pct(plants.iter().filter(|p| p.h_top > line).count() as f64, np));
    }
    let mut band = [[0u64; 2]; 5];
    for o in objs.iter().enumerate().filter(|(_, o)| o.plant != u32::MAX) {
        let k = match d_route[o.0] {
            d if d <= 250.0 => 0,
            d if d <= 500.0 => 1,
            d if d <= 1000.0 => 2,
            d if d <= 1500.0 => 3,
            _ => 4,
        };
        band[k][0] += 1;
        band[k][1] += u64::from(plants[o.1.plant as usize].h_top > TALL);
    }
    println!("by distance from the route:");
    for (k, name) in ["0-250 m", "250-500 m", "500-1000 m", "1000-1500 m", "over 1500 m"].iter().enumerate() {
        println!("  {name:>12}: {:>8} placements, {:>5.1} % above {TALL} m", band[k][0], pct(band[k][1] as f64, band[k][0] as f64));
    }
    // Per model: placements, above the line, sum of top height.
    let mut per_model = vec![(0u32, 0u32, 0.0f64); nmodel];
    for (p, x) in plants.iter().zip(&pxf) {
        let m = &mut per_model[x.model as usize];
        m.0 += 1;
        m.1 += u32::from(p.h_top > TALL);
        m.2 += f64::from(p.h_top);
    }
    let mut ranked: Vec<usize> = (0..nmodel).filter(|&m| per_model[m].0 > 0).collect();
    ranked.sort_by(|&a, &b| per_model[b].0.cmp(&per_model[a].0).then(intern.model_names[a].cmp(&intern.model_names[b])));
    println!("{} plant models. A model counts as tall when its mean top is above {TALL} m: {} models", ranked.len(), ranked.iter().filter(|&&m| per_model[m].2 / f64::from(per_model[m].0) > f64::from(TALL)).count());

    // ------------------------------------------------------------ C: masks per plant model
    let t_mask = Instant::now();
    let textures: Mutex<HashMap<String, Option<Arc<AlphaMap>>>> = Mutex::new(HashMap::new());
    let masks: Mutex<Vec<Option<Arc<PlantMask>>>> = Mutex::new(vec![None; nmodel]);
    let next = AtomicUsize::new(0);
    let no_texture = AtomicUsize::new(0);
    std::thread::scope(|s| {
        for _ in 0..12 {
            s.spawn(|| {
                let (mut dec, mut dec2) = (Decoder::new().expect("zstd"), Decoder::new().expect("zstd"));
                loop {
                    let j = next.fetch_add(1, Ordering::Relaxed);
                    let Some(&m) = ranked.get(j) else { break };
                    let Some(list) = model_draws.get(&(m as u32)) else { continue };
                    let mut draws: Vec<(u32, u8, Option<Arc<AlphaMap>>)> = Vec::new();
                    for &(sub, mat) in list {
                        let class = intern.mat_class.get(mat as usize).copied().unwrap_or(M_UNKNOWN);
                        let mut amap = None;
                        if class == M_CUTOUT {
                            let name = &intern.mat_names[mat as usize];
                            let tobj = store.material(wts_world::terrain::split_tint(name).0, &mut dec2).and_then(MaterialView::new).and_then(|v| {
                                let t: Vec<(&str, u64, &str)> = v.textures().collect();
                                t.iter().find(|t| t.0.contains("base")).or(t.first()).map(|t| t.2.to_string())
                            });
                            if let Some(tobj) = tobj {
                                let hit = textures.lock().unwrap().get(&tobj).cloned();
                                amap = hit.unwrap_or_else(|| {
                                    let a = alpha_map(&store, &mut dec2, &tobj).map(Arc::new);
                                    textures.lock().unwrap().insert(tobj.clone(), a.clone());
                                    a
                                });
                            }
                            if amap.is_none() {
                                no_texture.fetch_add(1, Ordering::Relaxed);
                            }
                        }
                        let class = if amap.as_ref().is_some_and(|a| a.share >= 0.999) { M_OPAQUE } else { class };
                        draws.push((sub, class, amap));
                    }
                    let info = &intern.models[m];
                    let mask = store.mesh(&intern.model_names[m], &mut dec).and_then(MeshView::new).and_then(|v| build_mask(&v, &draws, info.min, info.max));
                    masks.lock().unwrap()[m] = mask.map(Arc::new);
                }
            });
        }
    });
    let masks = masks.into_inner().unwrap();
    let textures = textures.into_inner().unwrap();
    println!("\n{:>3} {:>8} {:>7} {:>7} {:>7} {:>8} {:>8} {:>9} {:>9}  model (box of the model file; top = mean placed top; kept = side-view cells after the shrink, both views)", "#", "placed", "wide m", "deep m", "tall m", "top m", ">3.5 m %", "kept all", "kept trnk");
    for (i, &m) in ranked.iter().take(20).enumerate() {
        let (info, pm) = (&intern.models[m], per_model[m]);
        let k = masks[m].as_ref().map_or([0; 4], |k| k.kept);
        println!("{:>3} {:>8} {:>7.1} {:>7.1} {:>7.1} {:>8.1} {:>8.1} {:>9} {:>9}  {}", i + 1, pm.0, info.max[0] - info.min[0], info.max[2] - info.min[2], info.max[1] - info.min[1], pm.2 / f64::from(pm.0), pct(f64::from(pm.1), f64::from(pm.0)), k[0], k[1], intern.model_names[m]);
    }
    let top20: u64 = ranked.iter().take(20).map(|&m| u64::from(per_model[m].0)).sum();
    let thin = |m: usize| (intern.models[m].max[0] - intern.models[m].min[0]).min(intern.models[m].max[2] - intern.models[m].min[2]) < MCELL;
    println!("flat models (box under {MCELL} m wide or deep in the model file; far-distance cards by their names): {} models, {} placements, {:.1} % of plant boxes", ranked.iter().filter(|&&m| thin(m)).count(), ranked.iter().filter(|&&m| thin(m)).map(|&m| u64::from(per_model[m].0)).sum::<u64>(), pct(ranked.iter().filter(|&&m| thin(m)).map(|&m| u64::from(per_model[m].0)).sum::<u64>() as f64, np));
    println!("the 20 models above are {:.1} % of all plant placements", pct(top20 as f64, np));

    println!("\n== I-C inputs. Side-view cells of {MCELL} m per plant model, built in {:.1} s ==", t_mask.elapsed().as_secs_f32());
    let dsum: u64 = plant_draw_class.iter().sum();
    println!("plant draws by material: opaque (trunks) {:.1} %, alpha-tested {:.1} %, blended {:.1} %, not drawn {:.1} %, not in the cook store {:.1} %", pct(plant_draw_class[0] as f64, dsum as f64), pct(plant_draw_class[1] as f64, dsum as f64), pct(plant_draw_class[2] as f64, dsum as f64), pct(plant_draw_class[3] as f64, dsum as f64), pct(plant_draw_class[4] as f64, dsum as f64));
    let mut fmt: HashMap<String, (u32, f64, f64)> = HashMap::new();
    for a in textures.values().flatten() {
        let e = fmt.entry(format!("{:?}", a.format)).or_default();
        e.0 += 1;
        e.1 += f64::from(a.share);
        e.2 += f64::from(a.share_top);
    }
    let mut fmt: Vec<_> = fmt.into_iter().collect();
    fmt.sort_by(|a, b| a.0.cmp(&b.0));
    println!("leaf textures read: {} ({} could not be read; {} alpha-tested draws of the sampled placements had no readable texture)", textures.values().flatten().count(), textures.values().filter(|t| t.is_none()).count(), no_texture.load(Ordering::Relaxed));
    for (name, (n, sure, top)) in &fmt {
        println!("  {name}: {n} textures; texels above 0.05 at the top level {:.1} %, at every level {:.1} % (mean per texture)", 100.0 * top / f64::from(*n), 100.0 * sure / f64::from(*n));
    }
    println!("textures solid at every texel and level (counted as trunk material): {}", textures.values().flatten().filter(|a| a.share >= 0.999).count());
    let with_mask = ranked.iter().filter(|&&m| masks[m].is_some()).count();
    let names = ["trunks + sure leaf cells, shrunk", "trunks only, shrunk", "trunks + sure leaf cells, no shrink", "trunks only, no shrink"];
    println!("{with_mask} of {} plant models have side views. Models and placements with at least one kept cell, and kept share of the side-view box area (weighted by placements):", ranked.len());
    for (k, name) in names.iter().enumerate() {
        let has = |m: usize| masks[m].as_ref().is_some_and(|x| x.kept[k] > 0);
        let nm = ranked.iter().filter(|&&m| has(m)).count();
        let npl: u64 = ranked.iter().filter(|&&m| has(m)).map(|&m| u64::from(per_model[m].0)).sum();
        let (mut kept, mut cells) = (0.0f64, 0.0f64);
        for &m in &ranked {
            if let Some(x) = &masks[m] {
                kept += f64::from(x.kept[k]) * f64::from(per_model[m].0);
                cells += f64::from(x.cells) * f64::from(per_model[m].0);
            }
        }
        println!("  {name:<36} {nm:>5} models, {:>5.1} % of placements, {:>6.2} % of box side area", pct(npl as f64, np), pct(kept, cells));
    }

    // ------------------------------------------------------------ lookup grids
    fn csr(n_cells: usize, spans: &mut dyn FnMut(&mut dyn FnMut(usize, usize))) -> (Vec<u32>, Vec<u32>) {
        let mut start = vec![0u32; n_cells + 1];
        spans(&mut |_, cell| start[cell + 1] += 1);
        for i in 1..start.len() {
            start[i] += start[i - 1];
        }
        let mut list = vec![0u32; *start.last().unwrap_or(&0) as usize];
        let mut fill = start.clone();
        spans(&mut |item, cell| {
            list[fill[cell] as usize] = item as u32;
            fill[cell] += 1;
        });
        (start, list)
    }
    let clampc = |v: f64, n: usize| (v.floor().max(0.0) as usize).min(n - 1);
    let (cell_n, cell_occ) = csr(of.w * of.h, &mut |emit| {
        for (i, o) in occs.iter().enumerate() {
            let (a, b) = (clampc((o.wlo[0] - of.x0) / OCELL, of.w), clampc((o.whi[0] - of.x0) / OCELL, of.w));
            let (c, d) = (clampc((o.wlo[1] - of.z0) / OCELL, of.h), clampc((o.whi[1] - of.z0) / OCELL, of.h));
            for z in c..=d {
                for x in a..=b {
                    emit(i, z * of.w + x);
                }
            }
        }
    });
    let mut pcell_top = vec![f32::NEG_INFINITY; pf.w * pf.h];
    let (pcell_n, pcell_list) = csr(pf.w * pf.h, &mut |emit| {
        for (i, p) in plants.iter().enumerate() {
            let (a, b) = (clampc(f64::from((p.x - p.r) / PCELL), pf.w), clampc(f64::from((p.x + p.r) / PCELL), pf.w));
            let (c, d) = (clampc(f64::from((p.z - p.r) / PCELL), pf.h), clampc(f64::from((p.z + p.r) / PCELL), pf.h));
            for z in c..=d {
                for x in a..=b {
                    emit(i, z * pf.w + x);
                    pcell_top[z * pf.w + x] = pcell_top[z * pf.w + x].max(p.top);
                }
            }
        }
    });

    // ------------------------------------------------------------ sight lines
    println!("\n== I-B, I-C. Sight lines (camera every 50 m at {eye} m, range 1500 m, every 4th object, terrain as in C and H) ==");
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
    let mut self_occ: HashMap<u32, u32> = HashMap::new();
    for (i, o) in occs.iter().enumerate() {
        self_occ.insert(o.obj, i as u32);
    }
    let nseg = cams.len() / 4 + 1;
    let threads = std::thread::available_parallelism().map_or(8, |n| n.get()).min(24);
    // Objects are taken in a scattered order, so a run cut short by the clock is still a fair sample.
    let nt = targets.len().max(1) as u64;
    let gcd = |mut a: u64, mut b: u64| {
        while b != 0 {
            (a, b) = (b, a % b);
        }
        a
    };
    let mut stride = 1_000_003u64;
    while gcd(stride, nt) != 1 {
        stride += 1;
    }
    let next = AtomicUsize::new(0);
    let stop = AtomicBool::new(false);
    let t1 = Instant::now();
    let parts: Vec<Vis> = std::thread::scope(|s| {
        let handles: Vec<_> = (0..threads)
            .map(|_| {
                let (objs, occs, cams, buckets, d_route, hsample, cell_n, cell_occ, self_occ) = (&objs, &occs, &cams, &buckets, &d_route, &hsample, &cell_n, &cell_occ, &self_occ);
                let (plants, pxf, masks, models, pcell_n, pcell_list, pcell_top, targets, next, stop) = (&plants, &pxf, &masks, &intern.models, &pcell_n, &pcell_list, &pcell_top, &targets, &next, &stop);
                s.spawn(move || {
                    let mut v = Vis { seg_in: vec![0; nseg], seg_terr: vec![0; nseg], seg_comb: vec![[0; NSET]; nseg], ..Default::default() };
                    let mut list: Vec<u32> = Vec::new();
                    let mut stamp = vec![0u32; occs.len()];
                    let mut pstamp = vec![0u32; plants.len()];
                    let (mut tick, mut ptick) = (0u32, 0u32);
                    loop {
                        if stop.load(Ordering::Relaxed) || t0.elapsed().as_secs() >= SOFT_DEADLINE {
                            stop.store(true, Ordering::Relaxed);
                            break;
                        }
                        let j0 = next.fetch_add(256, Ordering::Relaxed);
                        if j0 >= targets.len() {
                            break;
                        }
                        for j in j0..(j0 + 256).min(targets.len()) {
                            let i = targets[((j as u64 * stride) % nt) as usize];
                            v.done += 1;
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
                            // Stretch state: seen past terrain, sets hiding it at every spot with and without terrain's help.
                            let (mut seg, mut seen_terr, mut comb, mut strict) = (u32::MAX, false, ALL, ALL);
                            let close = |v: &mut Vis, seg: u32, seen_terr: bool, comb: u16, strict: u16| {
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
                            };
                            for &c in &list {
                                if c / 4 != seg {
                                    if seg != u32::MAX {
                                        close(&mut v, seg, seen_terr, comb, strict);
                                    }
                                    (seg, seen_terr, comb, strict) = (c / 4, false, ALL, ALL);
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
                                // Six points around the target: top and bottom, at the centre and one radius to each side.
                                let len = f64::from(len).max(1e-3);
                                let (px, pz) = (-(o.z - cam[2]) / len * f64::from(o.radius), (o.x - cam[0]) / len * f64::from(o.radius));
                                // Per sight line (side * 2 + top or bottom): the sets that block it.
                                let mut lm = [0u16; 6];
                                let mut single = false;
                                // Solid model boxes.
                                tick += 1;
                                for sgn in [-1.0f64, 0.0, 1.0].into_iter() {
                                    let (tx, tz) = (o.x + px * sgn, o.z + pz * sgn);
                                    let osteps = (len / 8.0).ceil() as usize;
                                    let mut last = usize::MAX;
                                    for k in 0..=osteps {
                                        let t = k as f64 / osteps as f64;
                                        let Some(cell) = of.idx(cam[0] + (tx - cam[0]) * t, cam[2] + (tz - cam[2]) * t) else { continue };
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
                                            let a = b.local(cam);
                                            if b.inside(a) || b.inside(b.local([o.x, f64::from(o.top), o.z])) || b.inside(b.local([o.x, f64::from(o.bot), o.z])) {
                                                continue;
                                            }
                                            let mut all = true;
                                            for (l2, s2) in [-1.0f64, 0.0, 1.0].into_iter().enumerate() {
                                                for (yi, y) in [o.top, o.bot].into_iter().enumerate() {
                                                    if crosses(&b.slo, &b.shi, a, b.local([o.x + px * s2, f64::from(y), o.z + pz * s2])) {
                                                        lm[l2 * 2 + yi] |= 1 << 5;
                                                    } else {
                                                        all = false;
                                                    }
                                                }
                                            }
                                            single |= all;
                                        }
                                    }
                                }
                                // Plants: walk the plant grid under each of the three lines.
                                let (ax, az, ay) = (cx, cz, cam[1] as f32);
                                for (li, sgn) in [-1.0f64, 0.0, 1.0].into_iter().enumerate() {
                                    let (twx, twz) = (o.x + px * sgn, o.z + pz * sgn);
                                    let (bx, bz) = ((twx - hf.x0) as f32, (twz - hf.z0) as f32);
                                    let (dx, dz) = (bx - ax, bz - az);
                                    let len2 = (dx * dx + dz * dz).max(1e-6);
                                    let (inv_len2, inv_len) = (1.0 / len2, 1.0 / len2.sqrt());
                                    let (mut top_m, mut bot_m) = (0u16, 0u16);
                                    ptick = ptick.wrapping_add(1);
                                    if ptick == 0 {
                                        pstamp.fill(0);
                                        ptick = 1;
                                    }
                                    let (mut gx, mut gz) = ((ax / PCELL).floor() as i32, (az / PCELL).floor() as i32);
                                    let (sx, sz) = (if dx > 0.0 { 1 } else { -1 }, if dz > 0.0 { 1 } else { -1 });
                                    let tdx = if dx != 0.0 { PCELL / dx.abs() } else { f32::INFINITY };
                                    let tdz = if dz != 0.0 { PCELL / dz.abs() } else { f32::INFINITY };
                                    let mut tmx = if dx > 0.0 { ((gx + 1) as f32 * PCELL - ax) / dx } else if dx < 0.0 { (gx as f32 * PCELL - ax) / dx } else { f32::INFINITY };
                                    let mut tmz = if dz > 0.0 { ((gz + 1) as f32 * PCELL - az) / dz } else if dz < 0.0 { (gz as f32 * PCELL - az) / dz } else { f32::INFINITY };
                                    let mut t_prev = 0.0f32;
                                    let wa = cam;
                                    let (wtop, wbot) = ([twx, f64::from(o.top), twz], [twx, f64::from(o.bot), twz]);
                                    for _ in 0..600 {
                                        let t_next = tmx.min(tmz).min(1.0);
                                        if gx >= 0 && gz >= 0 && (gx as usize) < pf.w && (gz as usize) < pf.h {
                                            let cell = gz as usize * pf.w + gx as usize;
                                            v.cell_visits += 1;
                                            // Lowest point of either line over this cell.
                                            let y = |end: f32, t: f32| ay + (end - ay) * t;
                                            let low = y(o.top, t_prev).min(y(o.top, t_next)).min(y(o.bot, t_prev)).min(y(o.bot, t_next));
                                            if pcell_top[cell] >= low {
                                                for &pi in &pcell_list[pcell_n[cell] as usize..pcell_n[cell + 1] as usize] {
                                                    if pstamp[pi as usize] == ptick || pi == o.plant {
                                                        continue;
                                                    }
                                                    pstamp[pi as usize] = ptick;
                                                    v.cheap_tests += 1;
                                                    let pl = &plants[pi as usize];
                                                    let (vx, vz) = (pl.x - ax, pl.z - az);
                                                    let tc = (vx * dx + vz * dz) * inv_len2;
                                                    let (ex, ez) = (vx - dx * tc, vz - dz * tc);
                                                    if ex * ex + ez * ez > pl.r * pl.r {
                                                        continue;
                                                    }
                                                    let dt = pl.r * inv_len;
                                                    let (ta, tb) = ((tc - dt).max(0.0), (tc + dt).min(1.0));
                                                    if ta >= tb {
                                                        continue;
                                                    }
                                                    let reach = |end: f32| {
                                                        let (y0, y1) = (y(end, ta), y(end, tb));
                                                        y0.min(y1) <= pl.top && y0.max(y1) >= pl.bot
                                                    };
                                                    let (do_top, do_bot) = (reach(o.top), reach(o.bot));
                                                    if !do_top && !do_bot {
                                                        continue;
                                                    }
                                                    v.box_tests += 1;
                                                    let x = &pxf[pi as usize];
                                                    let info = &models[x.model as usize];
                                                    let mask = masks[x.model as usize].as_deref();
                                                    let a = x.local(wa);
                                                    let one = |w: [f64; 3]| -> u16 {
                                                        let b = x.local(w);
                                                        let mut m = u16::from(crosses(&info.min, &info.max, a, b));
                                                        if let Some(k) = mask {
                                                            m |= u16::from(mask_bits(k, a, b)) << 1;
                                                        }
                                                        m
                                                    };
                                                    if do_top {
                                                        top_m |= one(wtop);
                                                    }
                                                    if do_bot {
                                                        bot_m |= one(wbot);
                                                    }
                                                }
                                            }
                                        }
                                        if t_next >= 1.0 || top_m & bot_m & 0x1f == 0x1f {
                                            break;
                                        }
                                        if tmx < tmz {
                                            gx += sx;
                                            tmx += tdx;
                                        } else {
                                            gz += sz;
                                            tmz += tdz;
                                        }
                                        t_prev = t_next;
                                    }
                                    lm[li * 2] |= top_m;
                                    lm[li * 2 + 1] |= bot_m;
                                }
                                let mut mask = ALL;
                                for l in lm {
                                    let joined = l | u16::from(l & 0b10_0001 != 0) << 6 | u16::from(l & 0b10_0010 != 0) << 7;
                                    mask &= joined | 1 << 8;
                                }
                                if !single {
                                    mask &= !(1 << 8);
                                }
                                v.pairs += 1.0;
                                if terr_seen {
                                    for b in 0..NSET {
                                        v.pairs_set[b] += f64::from(mask >> b & 1);
                                    }
                                } else {
                                    v.pairs_terr += 1.0;
                                }
                                seen_terr |= terr_seen;
                                comb &= if terr_seen { mask } else { ALL };
                                strict &= mask;
                            }
                            close(&mut v, seg, seen_terr, comb, strict);
                        }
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
            vis.pairs_set[s] += p.pairs_set[s];
        }
        vis.cell_visits += p.cell_visits;
        vis.cheap_tests += p.cheap_tests;
        vis.box_tests += p.box_tests;
        vis.done += p.done;
    }
    let q = |v: &[f64], f: f64| if v.is_empty() { 0.0 } else { v[((v.len() - 1) as f64 * f).round() as usize] };
    let (seg_in, seg_terr): (f64, f64) = (vis.seg_in.iter().map(|&n| f64::from(n)).sum(), vis.seg_terr.iter().map(|&n| f64::from(n)).sum());
    let mut terr_share: Vec<f64> = (0..nseg).filter(|&s| vis.seg_in[s] > 0).map(|s| pct(f64::from(vis.seg_terr[s]), f64::from(vis.seg_in[s]))).collect();
    terr_share.sort_by(f64::total_cmp);
    println!(
        "{} camera spots, {} of {} sampled objects tested ({:.1} %{}), {} plant boxes, {} solid boxes; {:.0} million grid cells walked, {:.0} million cheap plant tests, {:.0} million plant box tests in {:.1} s on {threads} threads",
        cams.len(), vis.done, targets.len(), pct(vis.done as f64, targets.len() as f64), if stop.load(Ordering::Relaxed) { ", cut short by the clock" } else { "" }, plants.len(), occs.len(), vis.cell_visits as f64 / 1e6, vis.cheap_tests as f64 / 1e6, vis.box_tests as f64 / 1e6, t1.elapsed().as_secs_f32()
    );
    println!(
        "check against C and H: terrain hides from one camera spot {:.1} % of pairs; from a whole 200 m stretch: mean {:.1} %, median {:.1} %, 90th percentile {:.1} % ({} stretches)",
        pct(vis.pairs_terr, vis.pairs), terr_share.iter().sum::<f64>() / terr_share.len().max(1) as f64, q(&terr_share, 0.5), q(&terr_share, 0.9), terr_share.len()
    );
    let vis_all: f64 = vis.pool.iter().map(|p| p.vis).sum();
    let tris_all: f64 = vis.pool.iter().map(|p| p.vis_tris).sum();
    println!("(object, 200 m stretch) pairs in range: {seg_in:.0}; hidden by terrain: {seg_terr:.0} ({:.1} %); left visible by terrain: {vis_all:.0} (models {:.0}, plants {:.0}, curve items {:.0})", pct(seg_terr, seg_in), vis.pool[0].vis, vis.pool[1].vis, vis.pool[2].vis);
    println!("triangles of the pairs terrain leaves visible: models {:.1} %, plants {:.1} %, curve items {:.1} %", pct(vis.pool[0].vis_tris, tris_all), pct(vis.pool[1].vis_tris, tris_all), pct(vis.pool[2].vis_tris, tris_all));
    println!("\nshare of the pairs terrain leaves visible that are hidden from the whole stretch");
    println!("{:<38} {:>8} {:>8} {:>8} {:>8} {:>8} {:>10} {:>8} {:>8} {:>8} {:>10} {:>10}", "hider", "all %", "models %", "plants %", "curves %", "tris %", "no terr. %", "median %", "90th %", "1 spot %", "plants in", "plant tris");
    for b in 0..NSET {
        let sum = |f: &dyn Fn(&Pool) -> f64| vis.pool.iter().map(f).sum::<f64>();
        let mut share: Vec<f64> = (0..nseg).filter(|&s| vis.seg_in[s] > vis.seg_terr[s]).map(|s| pct(f64::from(vis.seg_comb[s][b]), f64::from(vis.seg_in[s] - vis.seg_terr[s]))).collect();
        share.sort_by(f64::total_cmp);
        println!(
            "{:<38} {:>8.2} {:>8.2} {:>8.2} {:>8.2} {:>8.2} {:>10.2} {:>8.2} {:>8.2} {:>8.2} {:>10.1} {:>10.1}",
            SET_NAMES[b],
            pct(sum(&|p| p.comb[b]), vis_all),
            pct(vis.pool[0].comb[b], vis.pool[0].vis),
            pct(vis.pool[1].comb[b], vis.pool[1].vis),
            pct(vis.pool[2].comb[b], vis.pool[2].vis),
            pct(sum(&|p| p.comb_tris[b]), tris_all),
            pct(sum(&|p| p.strict[b]), vis_all),
            q(&share, 0.5),
            q(&share, 0.9),
            pct(vis.pairs_set[b], vis.pairs - vis.pairs_terr),
            pct(vis.pool[1].comb[b], sum(&|p| p.comb[b])),
            pct(vis.pool[1].comb_tris[b], sum(&|p| p.comb_tris[b])),
        );
    }
    println!("all %: at every camera spot of the stretch the object is behind terrain or behind the hider (and terrain alone does not hide it). no terr. %: behind the hider at every spot. median and 90th: over the stretches. 1 spot %: single camera spots. plants in: share of the hidden pairs whose object is itself a plant; plant tris: the same by triangles.");
    println!("\nby distance of the object from the route (all kinds)");
    println!("{:>12} {:>12} {:>8} {:>10} {:>12} {:>14} {:>10}", "from route m", "visible", "B %", "C %", "C trunks %", "C no shrink %", "B + H' %");
    for (k, name) in ["0-250", "250-500", "500-1000", "1000-1500"].iter().enumerate() {
        let r = vis.band[k];
        println!("{name:>12} {:>12.0} {:>8.2} {:>10.3} {:>12.3} {:>14.3} {:>10.2}", r[0], pct(r[1], r[0]), pct(r[2], r[0]), pct(r[3], r[0]), pct(r[4], r[0]), pct(r[7], r[0]));
    }
    println!("\ndone in {:.0} s", t0.elapsed().as_secs_f32());
    Ok(())
}
