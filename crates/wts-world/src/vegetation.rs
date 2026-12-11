//! Roadside and terrain vegetation placement.
//!
//! Every Road and Terrain item carries three vegetation settings per side (name of a
//! `vegetation_data` set, density, high-poly distance, scale type, start and end). The
//! placement follows what stock does with them, from the behavior spec `yard-rows-14-17.md`
//! section 7 (private, read from the engine's behavior; no code or table is copied):
//!
//! - one grid cell of the side terrain (the item's `quads` grid: `size_y` rows along the
//!   item, `size_x` columns outward) is one quad. A quad word with `word & 0x6000_0000 ==
//!   0x2000_0000` has no vegetation at all. Nothing else in the word is read;
//! - a slot's density is the side in metres of a square lattice cell aligned to world x and
//!   z; one cell holds 616 points ([`crate::veg_pool`]), so plants per m2 is `616 / side^2`;
//! - each quad is two triangles (V0 V1 V2 and V3 V1 V2); the lattice points inside are the
//!   candidates. `start` and `end` (metres) clip the quad by its straight distance from the
//!   side's edge point of the same row, with the squared-distance interpolation of the spec;
//! - one MT19937 stream per (side, slot), seeded `((side + 666 + slot + item_seed) * 333)`
//!   modulo 2^32 and walked row by row, column by column; per kept point it draws the model,
//!   then the scale (only when the scale type's range is not a single value), then the
//!   rotation byte;
//! - the first vegetation sphere that holds a point decides: kind 1 removes it;
//! - the scale type indexes the nine (min, max) pairs of the spec.
//!
//! Placeholders and approximations:
//! - the side index is left 0, right 1 (spec section 8.2): right seeds `i = 1`, so the first
//!   slot of a right side seeds 222111 and the second 222444 at item seed 0;
//! - hi-poly or sprite is decided once, here, at build time: the reference is the 3D midpoint
//!   of the column-0 edge vertices of the row and the next row (one point per row, any
//!   column); a plant inside `high_poly_distance` metres (3D, squared compare) takes the hi
//!   model, any other the sprite. Item flag bit 13 turns the rule off for the item (all
//!   sprite); a cell word `0x4000_0000` turns it off for that cell and `0x6000_0000` forces
//!   it on again. Sphere kind 2 forces the sprite, kind 3 the hi model. Item flag bits 29
//!   and 6 are collider booleans, not hi-poly bits. (Whether stock then fades by camera
//!   distance inside a batch is not recovered.) A model without a sprite keeps its hi model;
//! - a set with a distribution map (`.dmd`, 128x128 bytes, 44-byte header) picks the model
//!   from the map at the point (section 8.1): byte 0 drops the point and draws no random
//!   numbers, otherwise model `min((byte + 1) >> 5, count - 1)` and the occurrence weights
//!   are not used;
//! - detail vegetation (grass tufts) skips cells whose word has bit 28 set; this module
//!   places no grass;
//! - the lattice point table is the stock 616-point table (vegetation-complete R13), so plant counts and positions follow the rule;
//! - the start and end distances are measured from column 0 of the side's own grid (vegetation-complete R7a, RUN
//!   ng-road-edge): on a road item that is where the road look's template models end plus the edge model width
//!   ([`road_start`]); a road look without templates has no such grid in stock, so it gets no plants; a terrain
//!   item is measured from its own curve;
//! - terrain height is the curve height (flat terrain, milestone 0).


use std::collections::HashMap;

use glam::DVec3;
use wts_formats::defs::WorldDefs;
use wts_formats::map::items::Road;
use wts_formats::model::Model;
use wts_formats::vfs::Vfs;
use wts_formats::map::files::DataPayload;
use wts_formats::map::kdop::node_position;
use wts_formats::map::common::{QuadInfo, Vegetation, VegetationSphere};
use wts_formats::map::{ItemData, Node};

use crate::bent::CurveRec;
use crate::build::{Area, Region, hermite};
use crate::map::Loaded;
use crate::veg_pool::{self, Mt19937};

/// Safety cap on placements returned by one [`scatter`] call.
pub const MAX_PLACEMENTS: usize = 20_000;
/// The same cap for one whole sector ([`scatter_in`] with a sector region).
pub(crate) const MAX_SECTOR_PLACEMENTS: usize = 400_000;
/// Cap per item side band, so one huge item cannot eat the whole budget.
const MAX_PER_BAND: usize = 20_000;
/// Detail-strip fallback only (build.rs, grass tufts; not the plant bands). Plant bands have no such constant:
/// vegetation-complete R7a [code] RUN ng-road-edge. Whether tuft strips need one is a new reader question.
pub const ROAD_HALF_WIDTH: f64 = 4.5;
/// Curve sample spacing used to turn the Hermite curve into arc length.
const STEP: f64 = 2.0;


/// One plant: model file, world position, rotation about +Y, uniform scale.
///
/// `model_pmd` is the hi-poly model. `sprite_pmd` is the set model's sprite card, when it has
/// one. `low` is set when the build decided the low-detail model for this plant (outside the
/// hi-poly distance of its row, or a kind-2 sphere); [`Placement::drawn_pmd`] then gives the sprite.
#[derive(Debug, Clone, PartialEq)]
pub struct Placement {
    pub model_pmd: String,
    pub sprite_pmd: Option<String>,
    pub low: bool,
    pub position: [f64; 3],
    pub yaw: f32,
    pub scale: f32,
}

impl Placement {
    /// The model the world build draws: the sprite where the plant is low detail, else the hi-poly model.
    pub fn drawn_pmd(&self) -> &str {
        match (&self.sprite_pmd, self.low) {
            (Some(s), true) => s,
            _ => &self.model_pmd,
        }
    }
}

/// One model of a vegetation set: its hi-level file and its sprite card.
///
/// `hi` is the model level 2 draws (R58: hi, then med, then the sprite). `sprite_only` is set for a
/// sprite-only model (only `sprite_model`, or `detail_vegetation`), which R58 always draws as the sprite.
#[derive(Debug, Clone, PartialEq)]
pub struct Plant {
    pub hi: String,
    pub sprite: Option<String>,
    pub sprite_only: bool,
}

/// Small deterministic generator (SplitMix64).
#[derive(Debug, Clone)]
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Self {
        Rng(seed)
    }
    pub fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    /// Uniform in [0, 1).
    pub fn unit(&mut self) -> f64 {
        (self.next_u64() >> 11) as f64 / (1u64 << 53) as f64
    }
}


/// Item flag bit 21 ("use linear path"): the curve item runs straight between its two nodes
/// (spec map-item-visibility 3; `items.rs` lays the model curves the same way).
const CURVE_STRAIGHT: u32 = 1 << 21;

/// The path of a curve item between its nodes `a` and `d`: the Hermite spline, or the straight
/// line when the item sets [`CURVE_STRAIGHT`].
fn curve_item_path(a: &Node, d: &Node, item_flags: u32) -> CurveRec {
    if item_flags & CURVE_STRAIGHT != 0 { CurveRec::line(node_position(a), node_position(d)) } else { CurveRec::from_nodes(a, d) }
}

/// Frame axis A of a plant (vegetation-complete R44, RUN VEG-C2s, `[code]`): `(Tz, 0, -Tx) / hypot(Tx, Tz)` for the unit
/// tangent T taken along increasing spline parameter; zero length gives yaw 0, so (1, 0, 0). Heading -Z gives A = -X, so
/// positive lateral is the LEFT of travel.
pub fn frame_axis(tan: DVec3) -> DVec3 {
    DVec3::new(tan.z, 0.0, -tan.x).try_normalize().unwrap_or(DVec3::X)
}

/// Frame yaw in degrees (vegetation-complete R45a, RUN VEG-C2s, `[code]`): `atan2(Tx, Tz)` of the tangent, in (-180, 180];
/// zero length gives 0.
pub fn frame_yaw_deg(tan: DVec3) -> f64 {
    if tan.x == 0.0 && tan.z == 0.0 { 0.0 } else { tan.x.atan2(tan.z).to_degrees() }
}

/// Rotation base of a plant in degrees (vegetation-complete R45 and R45a): yaw + 90, or yaw + 450 when yaw < -90.
pub fn rotation_base_deg(yaw_deg: f64) -> f64 {
    if yaw_deg < -90.0 { yaw_deg + 450.0 } else { yaw_deg + 90.0 }
}

/// Where a curve plant's sample lands (spec yard-rows-14-17 9.2 step 5 and 6, 9.3): the path at
/// spline parameter `t` (not arc length), moved `lateral - off.0` along the frame axis [`frame_axis`] (positive lateral is
/// the left of travel, vegetation-complete R44) and `off.1` up.
fn curve_plant_sample(path: &CurveRec, t: f64, lateral: f64, off: (f64, f64)) -> DVec3 {
    let (p, tan) = path.at(t.clamp(0.0, 1.0));
    p + frame_axis(tan) * (lateral - off.0) + DVec3::Y * off.1
}

/// Curve sampled to a polyline with cumulative arc length.
struct Curve {
    pts: Vec<DVec3>,
    #[cfg_attr(not(test), allow(dead_code))] // read only by the arc-length reference in tests
    tans: Vec<DVec3>,
    cum: Vec<f64>,
}

impl Curve {
    fn from_nodes(a: &Node, b: &Node) -> Curve {
        let chord = DVec3::from(node_position(a)).distance(DVec3::from(node_position(b)));
        let n = ((chord / STEP).ceil() as usize).clamp(2, 4000);
        let (mut pts, mut tans, mut cum) = (Vec::new(), Vec::new(), Vec::new());
        for i in 0..=n {
            let (p, d) = hermite(a, b, i as f64 / n as f64);
            let len = pts.last().map_or(0.0, |q: &DVec3| q.distance(p)) + cum.last().copied().unwrap_or(0.0);
            pts.push(p);
            tans.push(d);
            cum.push(len);
        }
        Curve { pts, tans, cum }
    }
    /// The same polyline for a curve item's path (see [`curve_item_path`]).
    fn from_rec(c: &CurveRec) -> Curve {
        let chord = DVec3::from(c.p0).distance(DVec3::from(c.p1));
        let n = ((chord / STEP).ceil() as usize).clamp(2, 4000);
        let (mut pts, mut tans, mut cum) = (Vec::with_capacity(n + 1), Vec::with_capacity(n + 1), Vec::with_capacity(n + 1));
        for i in 0..=n {
            let (p, d) = c.at(i as f64 / n as f64);
            let len = pts.last().map_or(0.0, |q: &DVec3| q.distance(p)) + cum.last().copied().unwrap_or(0.0);
            pts.push(p);
            tans.push(d);
            cum.push(len);
        }
        Curve { pts, tans, cum }
    }
    fn length(&self) -> f64 {
        self.cum.last().copied().unwrap_or(0.0)
    }
    /// Point and unit tangent at arc length `s` (tests compare the spline-parameter rule against it).
    #[cfg(test)]
    fn at(&self, s: f64) -> (DVec3, DVec3) {
        let i = self.cum.partition_point(|&c| c < s).clamp(1, self.pts.len() - 1);
        let (c0, c1) = (self.cum[i - 1], self.cum[i]);
        let f = if c1 > c0 { ((s - c0) / (c1 - c0)).clamp(0.0, 1.0) } else { 0.0 };
        let p = self.pts[i - 1].lerp(self.pts[i], f);
        let t = self.tans[i - 1].lerp(self.tans[i], f);
        (p, t.try_normalize().unwrap_or(DVec3::NEG_Z))
    }
}

/// Everything one band needs besides the curve.
struct Band<'a> {
    veg: &'a Vegetation,
    /// Occurrence weight of each model of `unique` (R19; 1 each without `occurrence[]`).
    occ: &'a [f64],
    /// The set's models once each, in file order (what a distribution map indexes).
    unique: &'a [Plant],
    /// The set's distribution map, when it has one.
    dmap: Option<&'a DistMap>,
    /// The terrain item's header flags (bit 13: no distance hi-poly).
    item_flags: u32,
    /// +1 right, -1 left.
    side: f64,
    /// Where the strip starts: the road's half width for roads, 0 for terrain items.
    base: f64,
    /// Width of the side terrain, metres (used when no profile columns are known).
    width: f64,
    /// MT19937 seed of this (side, slot) stream.
    seed: u32,
    /// The side's quad grid and the distance from the strip's inner edge to the far
    /// edge of each of its columns (empty: equal columns).
    quads: &'a QuadInfo,
    cols: &'a [f32],
    /// The item's end nodes and the side's cross-section: grid vertices take the ground mesh's heights and moved
    /// vertices (spec yard-rows-14-17 7.1: plant height is the surface of the terrain grid's own vertices).
    nodes: (&'a Node, &'a Node),
    section: crate::build::Section<'a>,
    /// Sphere inclusion mode (spec world-content-2 18.4.3): only points inside some sphere are kept.
    inclusion: bool,
    /// The side's noise level and join rows (spec terrain-noise.md 2, 3): plant height follows the ground mesh.
    noise: crate::terrain::SideNoise,
}

/// The nine (min, max) scale pairs, indexed by `scale_type`.
const SCALES: [(f32, f32); 9] = [(0.8, 1.2), (0.6, 1.0), (0.5, 0.8), (1.0, 1.4), (0.35, 0.5), (1.0, 1.0), (0.8, 0.8), (0.6, 0.6), (1.8, 2.0)];

/// Quad word bits 30:29 equal to this: the cell grows nothing.
const NO_VEGETATION: u32 = 0x2000_0000;
/// Cell word bits 30:29 equal to this: no distance hi-poly in the cell; [`FORCE_DISTANCE`] turns it back on.
const NO_DISTANCE: u32 = 0x4000_0000;
const FORCE_DISTANCE: u32 = 0x6000_0000;
/// Item flag bit 13: no distance hi-poly for the whole item.
const ITEM_NO_DISTANCE: u32 = 1 << 13;

/// Sphere inclusion mode (spec world-content-2 18.4.3): on only for a curve item (type 0x27, our `BezierPatch`) whose
/// header flags have bit 8 (0x100) set; any other item kind with that bit stays in normal mode.
fn inclusion_mode(type_id: u32, flags: u32) -> bool {
    type_id == 0x27 && flags & 0x100 != 0
}

/// The item's spheres against one plant point (spec world-content-2 18.4.1): the first sphere in list order that holds
/// the point (edge inside) decides. `None`: the point is removed (normal mode: kind 1; inclusion mode: no sphere holds
/// it). `Some(kind)`: kept, with the kind of the sphere that holds it, if any (2 forces the sprite, 3 the hi model).
fn sphere_test(spheres: &[([f64; 3], f64, u32)], pos: DVec3, inclusion: bool) -> Option<Option<u32>> {
    let kind = spheres
        .iter()
        .find(|(c, rad, _)| {
            let (ex, ey, ez) = (pos.x - c[0], pos.y - c[1], pos.z - c[2]);
            ex * ex + ey * ey + ez * ez <= rad * rad
        })
        .map(|s| s.2);
    match (inclusion, kind) {
        (true, None) | (false, Some(1)) => None,
        _ => Some(kind),
    }
}

/// A distribution map (`.dmd`): one 8-bit channel, row-major, repeating every `tex_gen` metres.
// V-12: distribution map sampler.
pub struct DistMap {
    w: u32,
    h: u32,
    data: Vec<u8>,
    tex_gen: [f64; 2],
}

impl DistMap {
    /// Parse a `.dmd` file: 44-byte header (u16 width at 12, u16 height at 14), then width x height bytes.
    pub fn parse(bytes: &[u8], tex_gen: [f64; 2]) -> Option<DistMap> {
        let w = u32::from(u16::from_le_bytes([*bytes.get(12)?, *bytes.get(13)?]));
        let h = u32::from(u16::from_le_bytes([*bytes.get(14)?, *bytes.get(15)?]));
        let data = bytes.get(44..44 + (w * h) as usize)?.to_vec();
        let fix = |v: f64| if v < 0.001 { 1.0 } else { v };
        (w > 0 && h > 0).then_some(DistMap { w, h, data, tex_gen: [fix(tex_gen[0]), fix(tex_gen[1])] })
    }

    /// The byte under world (x, z): nearest texel, repeating, modulo taken on the 32-bit unsigned wrap.
    // R56: u = wx / tex_gen.x, nearest texel, unsigned wrap; tex_gen < 0.001 -> 1.0.
    pub fn at(&self, x: f64, z: f64) -> u8 {
        let iu = ((x / self.tex_gen[0]) * f64::from(self.w)).floor() as i64 as u32;
        let iv = ((z / self.tex_gen[1]) * f64::from(self.h)).floor() as i64 as u32;
        self.data[((iv % self.h) * self.w + iu % self.w) as usize]
    }
}

/// vegetation-complete R9: seed of the (side, slot) stream: `((side + 666 + slot + item_seed) * 333) mod 2^32`.
// R9: ((side + 666 + slot + item_seed) x 333) mod 2^32.
fn stream_seed(side: u32, slot: u32, item_seed: u32) -> u32 {
    side.wrapping_add(666).wrapping_add(slot).wrapping_add(item_seed).wrapping_mul(333)
}

/// vegetation-complete R1a: the engine's side index of a side, left 0, right 1.
// R1: sides are walked 0 then 1.
fn side_index(side: f64) -> u32 {
    u32::from(side > 0.0)
}

/// vegetation-complete R15: barycentric weights of `p` in the triangle (x, z of the corners), when inside.
// R15: x/z barycentric test, edges inclusive, either winding; quads split on the V1-V2 diagonal.
fn in_triangle(p: (f64, f64), a: DVec3, b: DVec3, c: DVec3) -> Option<[f64; 3]> {
    let (v0, v1, v2) = ((b.x - a.x, b.z - a.z), (c.x - a.x, c.z - a.z), (p.0 - a.x, p.1 - a.z));
    let den = v0.0 * v1.1 - v1.0 * v0.1;
    if den.abs() < 1e-12 {
        return None;
    }
    let u = (v2.0 * v1.1 - v1.0 * v2.1) / den;
    let v = (v0.0 * v2.1 - v2.0 * v0.1) / den;
    const E: f64 = -1e-9;
    (u >= E && v >= E && u + v <= 1.0 - E).then_some([1.0 - u - v, u, v])
}

/// One band (one side, one slot) of a tree set over the side's quad grid.
/// vegetation-complete R3: a quad word with bits 30:29 = 0x20000000 grows nothing.
/// vegetation-complete R4: a slot needs a name and a density.
/// vegetation-complete R5: the density is the cell side.
/// vegetation-complete R6: the scale pair is the nine-pair row of `scale_type`.
/// vegetation-complete R7: the start and end clip the quad on squared distances.
/// vegetation-complete R14: lattice cells run from floor(min/cell) to ceil(max/cell).
/// vegetation-complete R18: the draws per point are model, scale, rotation.
/// vegetation-complete R22: a distribution map replaces the model draw and byte 0 drops the point.
/// vegetation-complete R23: the draws come before the sphere test.
/// vegetation-complete R10: hi or low is decided once from the row midpoint.
/// vegetation-complete R20: the scale is the byte-space draw over 127.5. vegetation-complete R21: the rotation is a byte over 255 of a turn.
fn place_band(curve: &Curve, band: &Band, spheres: &[([f64; 3], f64, u32)], area: &Region, out: &mut Vec<Placement>, cap: usize) {
    // R4: a slot is used when its name and density are both non-zero (the early return below).
    // R5: cell side = density (the density field already carries the x 0.1).
    let cell = band.veg.density.to_f64();
    let length = curve.length();
    if cell <= 0.0 || band.unique.is_empty() || length <= 0.0 {
        return;
    }
    let (start, end) = (band.veg.start.to_f64(), band.veg.end.to_f64());
    let (s2, e2) = (start * start, end * end);
    // The stored byte is metres as it stands (50 at the Barstow item), not tenths.
    let hi_dist = f64::from(band.veg.high_poly_distance.0);
    let hi_d2 = hi_dist * hi_dist;
    // The grid: the item's own, or an even one of about 4 m cells when the item stores none.
    let (qx, qy, stride, words): (usize, usize, usize, &[u32]) = match (usize::from(band.quads.size_x), usize::from(band.quads.size_y)) {
        (0, _) | (_, 0) => ((band.width / 4.0).ceil().clamp(1.0, 64.0) as usize, (length / 4.0).ceil().clamp(1.0, 4000.0) as usize, 0, &[]),
        (qx, qy) if band.quads.quads.len() >= (qx + 1) * (qy + 1) => (qx, qy, qx + 1, &band.quads.quads),
        (qx, qy) if band.quads.quads.len() >= qx * qy => (qx, qy, qx, &band.quads.quads),
        (qx, qy) => (qx, qy, 0, &[]),
    };
    let far = if band.cols.len() == qx { band.cols.last().map_or(band.width, |&c| f64::from(c)) } else { band.cols.last().map_or(band.width, |&c| f64::from(c)).min(band.width) };
    // Distance of grid column `c` from the strip's inner edge.
    let dist = |c: usize| -> f64 {
        if c == 0 {
            0.0
        } else if band.cols.len() == qx {
            f64::from(band.cols[(c - 1).min(qx - 1)])
        } else {
            far * c as f64 / qx as f64
        }
    };
    // The grid vertices, placed as `build::terrain_strip` places the ground's: row frames of the item curve, the
    // profile height across, then the stored moved vertices.
    let (a, b) = band.nodes;
    let origin = DVec3::from(node_position(a));
    let size = band.width as f32;
    let sec = &band.section;
    // The join and the noise follow the ground's own rule (`build::terrain_strip`, spec terrain-noise.md 2 and 3): over
    // the first K stored rows the previous profile blends in by smoothstep (column distances linearly), and the noise of
    // the world position is added to the height of the vertices that take it.
    let noise = band.noise;
    let k = if noise.join_rows > 0 { noise.join_rows.min(qy) } else { 0 };
    let prev_cross: Option<Vec<f32>> = sec.from.and_then(|(p0, _)| p0).map(|p0| p0.vertices(size).into_iter().map(|(d, _)| d).collect()).filter(|v: &Vec<f32>| v.len() == qx + 1);
    let mut grid = Vec::with_capacity((qy + 1) * (qx + 1));
    for r in 0..=qy {
        let t = r as f64 / qy as f64;
        let (p, right, up, _) = crate::build::frame(a, b, t);
        for c in 0..=qx {
            let mut d = dist(c);
            let mut h = crate::terrain::height(sec.profile, sec.coef, d as f32, size);
            if let Some((p0, c0)) = sec.from {
                if k > 0 {
                    let lin = (r as f32 / k as f32).min(1.0);
                    if let Some(pc) = &prev_cross {
                        d = f64::from(pc[c] + (d as f32 - pc[c]) * lin);
                    }
                    let prev = crate::terrain::height(p0, c0, d as f32, size);
                    h = prev + (h - prev) * crate::terrain::join_weight(r, k);
                } else {
                    h = crate::terrain::height(p0, c0, d as f32, size) * (1.0 - t as f32) + h * t as f32;
                }
            }
            let across = p + right * (band.side * (band.base + d));
            if noise.factor > 0.0 && crate::terrain::noisy(r, c, qy, k, noise.quiet) {
                h += crate::terrain::noise(across.x, across.z) * noise.factor;
            }
            let mut w = across + up * f64::from(h);
            if let Some(o) = crate::terrain::quad_offset(band.quads, r as u16, c as u16) {
                let moved_to = origin + DVec3::new(f64::from(o[0]), f64::from(o[1]), f64::from(o[2]));
                if moved_to.distance(w) < crate::sidewalk::MOVED_LIMIT {
                    w = moved_to;
                }
            }
            grid.push(w);
        }
    }
    let vertex = |r: usize, c: usize| grid[r * (qx + 1) + c];
    // R9: one stream per side and slot, seeded from `band.seed` (stream_seed).
    let mut mt = Mt19937::new(band.seed);
    // R6: scale pair = SCALES row of scale_type (nine pairs).
    let (lo, hi) = SCALES[usize::from(band.veg.scale_type).min(8)];
    let mut made = 0usize;
    // R2: per side, rows 0..size_y-1, then columns 0..size_x-1.
    for r in 0..qy {
        for c in 0..qx {
            // R2: quad word index is row x stride + col (rows first, then columns).
            let word = if stride > 0 { words.get(r * stride + c).copied().unwrap_or(0) } else { 0 };
            // R3: quad word bits 30:29 = 0x20000000 means no trees on the cell.
            if word & 0x6000_0000 == NO_VEGETATION {
                continue;
            }
            // Distance rule: on unless the item or the cell turns it off (the cell can force it back on).
            let distance_rule = match word & 0x6000_0000 {
                FORCE_DISTANCE => true,
                NO_DISTANCE => false,
                _ => band.item_flags & ITEM_NO_DISTANCE == 0,
            };
            let (mut v0, mut v1, mut v2, mut v3) = (vertex(r, c), vertex(r + 1, c), vertex(r, c + 1), vertex(r + 1, c + 1));
            let (e0, e1) = (vertex(r, 0), vertex(r + 1, 0));
            let mid = (e0 + e1) * 0.5;
            let (d0, d1, d2, d3) = (v0.distance_squared(e0), v1.distance_squared(e1), v2.distance_squared(e0), v3.distance_squared(e1));
            // R7: band clip on squared distances, linear in squared distance.
            if d0 > e2 || d1 > e2 || d2 < s2 || d3 < s2 {
                continue;
            }
            let (o0, o1, o2, o3) = (v0, v1, v2, v3);
            if d0 < s2 && d2 > d0 {
                v0 = o0.lerp(o2, (s2 - d0) / (d2 - d0));
            }
            if d1 < s2 && d3 > d1 {
                v1 = o1.lerp(o3, (s2 - d1) / (d3 - d1));
            }
            if d2 > e2 && d2 > d0 {
                v2 = o0.lerp(o2, (e2 - d0) / (d2 - d0));
            }
            if d3 > e2 && d3 > d1 {
                v3 = o1.lerp(o3, (e2 - d1) / (d3 - d1));
            }
            // A cell whose four corners all sit inside one kind-1 sphere is dropped before any draw (spec yard-rows-14-17 7.3).
            if !band.inclusion && spheres.iter().any(|(c, rad, k)| *k == 1 && [v0, v1, v2, v3].iter().all(|v| (*v - DVec3::from(*c)).length_squared() <= rad * rad)) {
                continue;
            }
            let corners = [v0, v1, v2, v3];
            let mut in_polygon = 0usize;
            let (min_x, max_x) = corners.iter().fold((f64::MAX, f64::MIN), |a, p| (a.0.min(p.x), a.1.max(p.x)));
            let (min_z, max_z) = corners.iter().fold((f64::MAX, f64::MIN), |a, p| (a.0.min(p.z), a.1.max(p.z)));
            for cx in (min_x / cell).floor() as i64..(max_x / cell).ceil() as i64 {
                for cz in (min_z / cell).floor() as i64..(max_z / cell).ceil() as i64 {
                    for j in 0..veg_pool::POINTS {
                        let (fx, fz) = veg_pool::point(j);
                        let p = ((cx as f64 + fx) * cell, (cz as f64 + fz) * cell);
                        if p.0 < min_x || p.0 > max_x || p.1 < min_z || p.1 > max_z {
                            continue;
                        }
                        let y_at = |w: [f64; 3], a: DVec3, b: DVec3, c: DVec3| w[0] * a.y + w[1] * b.y + w[2] * c.y;
                        let y = if let Some(w) = in_triangle(p, v0, v1, v2) {
                            y_at(w, v0, v1, v2)
                        } else if let Some(w) = in_triangle(p, v3, v1, v2) {
                            y_at(w, v3, v1, v2)
                        } else {
                            continue;
                        };
                        in_polygon += 1;
                        if in_polygon > POLYGON_POINT_CAP {
                            break;
                        }
                        let pos = DVec3::new(p.0, y, p.1);
                        // R18: draw order per kept point is model, scale, rotation.
                        // Draw order per kept point: model, scale (when the range is not one value), rotation.
                        // A distribution map picks the model from its byte (0 drops the point before any draw).
                        // R22: a distribution map replaces the model draw; byte 0 drops the point with no draws.
                        let plant = if let Some(m) = band.dmap {
                            let byte = m.at(p.0, p.1);
                            if byte == 0 {
                                continue;
                            }
                            &band.unique[((usize::from(byte) + 1) >> 5).min(band.unique.len() - 1)]
                        } else {
                            &band.unique[pick_model(mt.next_u32() >> 9, band.occ)]
                        };
                        // R20: the byte-space scale from the 23-bit draw (taken only when the range is not one value).
                        let scale = scale_value(if hi > lo { mt.next_u32() >> 9 } else { 0 }, lo, hi).trunc() / 127.5;
                        let yaw = ((mt.unit() * 255.0).trunc() / 255.0 * std::f64::consts::TAU) as f32;
                        // R23: draws happen before the sphere test.
                        // The draws come first: a point a sphere then removes has still used them (spec prefab-vegetation 1.5).
                        let Some(held) = sphere_test(spheres, pos, band.inclusion) else { continue };
                        if out.len() >= cap {
                            return;
                        }
                        made += 1;
                        if made > MAX_PER_BAND {
                            return;
                        }
                        if area.circle().is_some_and(|c| !c.holds(pos.to_array())) {
                            continue;
                        }
                        // R10: the hi/low flag is evaluated once at generation, no hysteresis.
                        // Hi or sprite, decided once: inside the hi-poly distance of the row's reference point (3D); kinds 2 and 3 override.
                        let inside = (pos - mid).length_squared() < hi_d2;
                        // R58: a sprite-only model is low whatever the distance or sphere says.
                        let low = plant.sprite_only
                            || match held {
                                Some(2) => true,
                                Some(3) => false,
                                _ => !(distance_rule && inside),
                            };
                        out.push(Placement { model_pmd: plant.hi.clone(), sprite_pmd: plant.sprite.clone(), low, position: pos.to_array(), yaw, scale });
                    }
                }
            }
        }
    }
}

/// vegetation-complete R28/R29 [code]: sort one item's kept points by (model index, hi flag) ascending and return the batch runs
/// `(model, hi, start, len)`, one append per run. The model index is the model's first-seen position in `models` (the
/// engine's table order is not read; the key order is the rule). The unstable-sort permutation among equal keys is not
/// reproduced (spec: only byte-exact instance buffers need it).
pub(crate) fn sort_item_points(points: &mut [Placement], models: &mut Vec<String>) -> Vec<(u32, u32, usize, usize)> {
    let mut keyed: Vec<((u32, u32), Placement)> = Vec::with_capacity(points.len());
    for p in points.iter() {
        let m = models.iter().position(|n| *n == p.model_pmd).unwrap_or_else(|| {
            models.push(p.model_pmd.clone());
            models.len() - 1
        });
        keyed.push(((m as u32, u32::from(!p.low)), p.clone()));
    }
    veg_pool::sort_kept(&mut keyed, |k| k.0);
    let keys: Vec<(u32, u32)> = keyed.iter().map(|k| k.0).collect();
    for (slot, (_, p)) in points.iter_mut().zip(keyed) {
        *slot = p;
    }
    veg_pool::batch_runs(&keys)
}

/// A vegetation set's models: each once (file order) with its occurrence weight (R19),
/// and its distribution map file with the tile side in metres.
#[derive(Clone, Default)]
struct Models {
    unique: Vec<Plant>,
    occ: Vec<f64>,
    dmap: Option<(String, [f64; 2])>,
}

fn resolve(defs: &WorldDefs, cache: &mut HashMap<String, Models>, name: &str) -> Models {
    if let Some(v) = cache.get(name) {
        return v.clone();
    }
    let short = |n: &str| n.split_once('.').map_or(n.to_string(), |x| x.1.to_string());
    let mut out = Models::default();
    if let Some(u) = defs.vegetation.get(name) {
        // `occurrence[]` runs parallel to `model[]`: a model is listed once per point of it.
        let weights: Vec<f64> = u.all("occurrence").map(|w| w.trim().parse::<f64>().unwrap_or(1.0)).collect();
        for (i, m) in u.all("model").enumerate() {
            let Some(vm) = defs.vegetation_models.get(&short(m)) else { continue };
            // R58: level 2 draws hi, then med, then the sprite; a sprite-only model (only `sprite_model`, or detail
            // vegetation) always draws the sprite. A model with none of the three draws nothing.
            let paths = [vm.get("sprite_model"), vm.get("med_poly_model"), vm.get("hi_poly_model")];
            let detail = vm.get("detail_vegetation").is_some_and(|v| v.trim() == "true");
            let level = if detail && paths[0].is_some() { Some(0) } else { pick_level(2, paths.map(|p| p.is_some())) };
            if let Some((level, path)) = level.and_then(|l| paths[l].map(|p| (l, p))) {
                // Level 0 here means a detail model or one with no med or hi model: both are sprite-only.
                out.occ.push(weights.get(i).copied().unwrap_or(1.0));
                out.unique.push(Plant { hi: path.to_string(), sprite: paths[0].map(str::to_string), sprite_only: level == 0 });
            }
        }
        if let Some(path) = u.get("distribution_map_path") {
            let nums: Vec<f64> = u.get("distribution_tex_gen").map(|t| t.split(|c: char| !(c.is_ascii_digit() || c == '.' || c == '-')).filter_map(|n| n.parse().ok()).collect()).unwrap_or_default();
            let tex = match nums.as_slice() {
                [a, b, ..] => [*a, *b],
                [a] => [*a, *a],
                [] => [1.0, 1.0],
            };
            out.dmap = Some((path.trim().trim_matches('"').trim_start_matches('/').to_string(), tex));
        }
    }
    cache.insert(name.to_string(), out.clone());
    out
}


/// One `vegetation[]` line of a vegetation-only curve model: `name : vegetmodel.<id> | a : b | c : d | e : f | g : h`
/// (spacing along the curve, sideways offset, scale, rotation in degrees; the meaning is read from the spec's
/// source 2 in `roadside-vegetation.md`, marked inferred there).
struct CurvePlant {
    name: String,
    model: String,
    spacing: (f64, f64),
    lateral: (f64, f64),
    scale: (f64, f64),
    rot: (f64, f64),
}

fn parse_range(s: &str) -> Option<(f64, f64)> {
    let (a, b) = s.split_once(':')?;
    Some((a.trim().parse().ok()?, b.trim().parse().ok()?))
}

fn parse_curve_plant(line: &str) -> Option<CurvePlant> {
    let mut it = line.split('|').map(str::trim);
    let (name, model) = it.next()?.split_once(':')?;
    let model = model.trim();
    let model = model.split_once('.').map_or(model, |x| x.1).to_string();
    Some(CurvePlant { name: name.trim().to_string(), model, spacing: parse_range(it.next()?)?, lateral: parse_range(it.next()?)?, scale: parse_range(it.next()?)?, rot: parse_range(it.next()?)? })
}

/// The `variation[]` entry a subcurve's centre token names (else the first): the plant names with weights.
fn curve_variation(unit: &wts_formats::sii::Unit, token: u64) -> Vec<(String, f64)> {
    let all: Vec<Vec<(String, f64)>> = unit
        .all("variation")
        .filter(|s| !s.trim().bytes().all(|b| b.is_ascii_digit()))
        .map(|s| {
            let mut it = s.split('|').map(str::trim);
            let name = it.next().unwrap_or("").to_string();
            let mut v = vec![(name, 0.0)];
            v.extend(it.map(|g| {
                let (n, w) = g.rsplit_once(':').unwrap_or((g, "1"));
                (n.trim().to_string(), w.trim().parse().unwrap_or(1.0))
            }));
            v
        })
        .collect();
    let pick = all.iter().find(|v| wts_formats::token(&v[0].0) == token).or(all.first());
    pick.map(|v| v[1..].to_vec()).unwrap_or_default()
}

/// vegetation-complete R42: the factor that scales every spacing so they sum to the item length: `L / (L - remaining)`, remaining counted only
/// when it is negative (the last spacing overshot).
fn spacing_rescale(length: f64, remaining: f64) -> f64 {
    length / (length - remaining.min(0.0))
}

/// vegetation-complete R43: the start/end offset pair blended along the item by smoothstep(t): (x amount along the lateral axis, y added to height).
fn offset_blend(start: [f64; 2], end: [f64; 2], t: f64) -> (f64, f64) {
    let k = t * t * (3.0 - 2.0 * t);
    (start[0] + (end[0] - start[0]) * k, start[1] + (end[1] - start[1]) * k)
}

/// vegetation-complete R41: one stream per sub-curve seeded with `random_seed`. vegetation-complete R46: height is the curve's plus
/// `height_offsets[i]`, no terrain snap. vegetation-complete R47: level 2 for every plant unless item flag bit 20.
/// Plants of vegetation-only curve items (a curve model with `vegetation[]` lines and no model file), laid out as in
/// spec `yard-rows-14-17.md` section 9: one MT19937 stream per subcurve seeded with `random_seed` picks the plants
/// (weighted variation, then spacing times `stretch_coef`) until the item length is used, the spacings are rescaled to
/// sum to the length, each plant sits mid-slot; a fresh stream then draws all laterals, then per plant rotation, scale
/// and one spare draw. Height is the curve's with the start/end offset blend plus `height_offsets[i]`, no terrain
/// snap. Hi-poly unless item flag bit 20 is set; no distance rule, no skips. The lateral axis is [`frame_axis`] (R44, positive
/// is the left of travel) and the rotation starts from the frame yaw of the tangent at the slot-end sample (R45, R45a).
// V-10: curve items with vegetation-only models.
fn curve_plants(defs: &WorldDefs, map: &Loaded, area: &Region, out: &mut Vec<Placement>, cap: usize) {
    wts_trace::zone!("world curve vegetation");
    const SPRITE_FLAG: u32 = 1 << 20;
    for item in &map.items {
        if out.len() >= cap {
            return;
        }
        let ItemData::Curve(c) = &item.data else { continue };
        let wts_formats::map::items::Curve::Multi(m) = &**c else { continue };
        let (Some(a), Some(d)) = (map.node(m.node_uids[0]), map.node(m.node_uids[1])) else { continue };
        let path = curve_item_path(a, d, item.header.flags);
        let curve = Curve::from_rec(&path);
        let length = curve.length();
        let near = match area.circle() {
            Some(c) => curve.pts.iter().any(|p| (p.x - c.center[0]).hypot(p.z - c.center[2]) <= c.radius + 20.0),
            None => area.holds(node_position(a)),
        };
        if length < 1.0 || !near {
            continue;
        }
        // R47: level 2 (hi) for every plant unless item flag bit 20 (then the sprite).
        let sprite = item.header.flags & SPRITE_FLAG != 0;
        for sub in &m.subcurves {
            let Some(unit) = defs.curve_models.get(&sub.model.to_string()) else { continue };
            if unit.get("model_desc").is_some() {
                continue;
            }
            let lines: Vec<CurvePlant> = unit.all("vegetation").filter_map(parse_curve_plant).collect();
            let options = curve_variation(unit, sub.center_part_variation.0);
            let total: f64 = options.iter().map(|o| o.1).sum();
            if options.is_empty() || total <= 0.0 {
                continue;
            }
            // 9.2: the sequence.
            // R41: one stream per sub-curve, seeded with random_seed exactly.
            let mut mt = Mt19937::new(sub.random_seed);
            let mut seq: Vec<(&CurvePlant, f64)> = Vec::new();
            let mut remaining = length;
            let stretch = f64::from(sub.stretch_coef);
            while remaining > 0.0 && seq.len() < 4000 {
                let u = mt.unit() * total;
                let mut acc = 0.0;
                let mut pick = &options[options.len() - 1].0;
                for (n, w) in &options {
                    acc += w;
                    if u < acc {
                        pick = n;
                        break;
                    }
                }
                let Some(e) = lines.iter().find(|l| &l.name == pick) else { break };
                let sp = if e.spacing.0 < e.spacing.1 { e.spacing.0 + mt.unit() * (e.spacing.1 - e.spacing.0) } else { e.spacing.0 };
                let sp = sp * stretch;
                if sp <= 0.0 {
                    break;
                }
                seq.push((e, sp));
                remaining -= sp;
            }
            if seq.is_empty() {
                continue;
            }
            let shrink = spacing_rescale(length, remaining);
            // 9.3 and 9.4: the second stream.
            // R44, R45, R45a (RUN VEG-C2s): lateral axis and frame-yaw rotation base are settled; see frame_axis and rotation_base_deg.
            // R44: laterals drawn first for all plants from a stream re-seeded with random_seed (0 and no draw when l0 >= l1).
            let mut mt = Mt19937::new(sub.random_seed);
            let laterals: Vec<f64> = seq.iter().map(|(e, _)| if e.lateral.0 < e.lateral.1 { e.lateral.0 + mt.unit() * (e.lateral.1 - e.lateral.0) } else { 0.0 }).collect();
            // R43: smoothstep blend of the start and end offsets along the item.
            let blend = |t: f64| -> (f64, f64) {
                offset_blend(sub.start_offset.map(f64::from), sub.end_offset.map(f64::from), t)
            };
            let sample = |cum: f64, lat: f64| -> DVec3 {
                let t = (cum / length).clamp(0.0, 1.0);
                curve_plant_sample(&path, t, lat, blend(t))
            };
            let mut prev = 0.0;
            for (i, (e, sp)) in seq.iter().enumerate() {
                let cum = prev + sp * shrink;
                // R45a: base from the unit tangent at the slot-end sample (start toward end), then the r0..r1 draw when r0 < r1.
                let last = i + 1 == seq.len();
                let end = if last { length } else { cum };
                let mut turn = rotation_base_deg(frame_yaw_deg(path.at((end / length).clamp(0.0, 1.0)).1));
                if e.rot.0 < e.rot.1 {
                    turn += e.rot.0 + mt.unit() * (e.rot.1 - e.rot.0);
                }
                turn = (turn % 360.0 / 360.0 * 255.0).trunc() / 255.0 * 360.0;
                let mut scale = if e.scale.0 < e.scale.1 { e.scale.0 + mt.unit() * (e.scale.1 - e.scale.0) } else { e.scale.0 };
                scale = (scale * f64::from(sub.scale) * 127.5).trunc().min(255.0) / 127.5;
                let _spare = mt.unit();
                let lat = laterals[i];
                let mut pos = (sample(prev, lat) + sample(end, lat)) * 0.5;
                // R46: height = sampled curve y + height_offsets[i], 0 past the list end; no terrain snap, no spheres.
                pos.y += sub.height_offsets.get(i).map_or(0.0, |h| f64::from(*h));
                prev = cum;
                if out.len() >= cap {
                    return;
                }
                if area.circle().is_some_and(|c| !c.holds(pos.to_array())) {
                    continue;
                }
                let Some(vm) = defs.vegetation_models.get(&e.model) else { continue };
                // R58: the level to draw, hi first (level 2), then med, then the sprite.
                let paths = [vm.get("sprite_model"), vm.get("med_poly_model"), vm.get("hi_poly_model")];
                let Some(hi) = pick_level(2, paths.map(|p| p.is_some())).and_then(|i| paths[i]) else { continue };
                out.push(Placement { model_pmd: hi.to_string(), sprite_pmd: vm.get("sprite_model").map(str::to_string), low: sprite, position: pos.to_array(), yaw: turn.to_radians() as f32, scale: scale as f32 });
            }
        }
    }
}

fn spheres_of(list: &[VegetationSphere], out: &mut Vec<([f64; 3], f64, u32)>) {
    for s in list {
        out.push(([f64::from(s.center.x), f64::from(s.center.y), f64::from(s.center.z)], f64::from(s.radius), s.kind));
    }
}
/// Plants for every Road and Terrain item of `map` whose strips reach `area`.
/// Deterministic; at most [`MAX_PLACEMENTS`] results.
pub fn scatter(vfs: &Vfs, defs: &WorldDefs, map: &Loaded, area: Area) -> Vec<Placement> {
    scatter_in(vfs, defs, map, area.into(), MAX_PLACEMENTS)
}

/// Leaves fade band, metres (spec vegetation-complete R65, `leaves_lod_start` / `leaves_lod_end` of game_data.sii): the
/// dither factor is 0 at 240 m and 1 at 300 m; vertices are culled 8 m outside the band (232 and 308 m).
pub const LEAVES_FADE_START: f64 = 240.0;
pub const LEAVES_FADE_END: f64 = 300.0;

/// Dither factor of a fading leaf vertex at `dist` metres (vegetation-complete R61: `sat(dist x lod.x + lod.y)`, lod.x = 1/60, lod.y = -4).
// V-19: leaves_data fade values.
pub fn leaves_fade(dist: f64) -> f64 {
    LeavesFade::default().factor(dist)
}

/// Class-0 leaves fade band read from `def/game_data.sii` (`leaves_lod_start` and `leaves_lod_end`, x of each vector);
/// the constants above are the fallback.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LeavesFade {
    pub start: f64,
    pub end: f64,
}

impl Default for LeavesFade {
    fn default() -> Self {
        Self { start: LEAVES_FADE_START, end: LEAVES_FADE_END }
    }
}

impl LeavesFade {
    pub fn load(vfs: &Vfs) -> Self {
        let mut out = Self::default();
        for u in wts_formats::defs::units(vfs, "def/game_data.sii") {
            let x = |k: &str| u.get(k).and_then(|v| v.trim().trim_start_matches('(').split(',').next().and_then(|n| n.trim().parse::<f64>().ok()));
            if let (Some(s), Some(e)) = (x("leaves_lod_start"), x("leaves_lod_end")) {
                out = Self { start: s, end: e };
            }
        }
        out
    }

    /// Dither factor at `dist` metres (R61: `sat(dist x lod.x + lod.y)`).
    pub fn factor(&self, dist: f64) -> f64 {
        let w = self.end - self.start;
        (dist / w - self.start / w).clamp(0.0, 1.0)
    }
}

/// Billboard card width factor for an on-screen size of `px` pixels (vegetation-complete R64): zero below 1.25 px, full at 1.5 px, cubic ease.
// V-18: billboard cards.
pub fn billboard_width(px: f64) -> f64 {
    let t = ((px - 1.25) * 4.0).clamp(0.0, 1.0);
    1.0 - (1.0 - t).powi(3)
}

/// vegetation-complete R64: a card narrower than 1.25 px draws nothing.
pub fn billboard_visible(px: f64) -> bool {
    billboard_width(px) > 0.0
}

/// Plant grey tint byte at world `x`, `z` (vegetation-complete R30): `t = min(B[(X & 255) x 256 + (Z & 255)] x 0.2 + 0.5, 1)`, X, Z = floor(+ 0.5),
/// The table B is the colour table behind [`crate::terrain::grey_factor`] (which returns twice the stored byte / 255).
// V-06: plant grey tint (noise table B).
pub fn plant_grey(x: f64, z: f64) -> u8 {
    (crate::terrain::grey_factor(x, z) * 127.5).round() as u8
}

/// vegetation-complete R16: points kept per polygon; the rest are dropped.
const POLYGON_POINT_CAP: usize = 12288;

/// Centre strips are on: R32 to R35 are settled (vegetation-complete.md R32 "Correction 12-10 (ocv-csv)", no open lines). Segments
/// are the item's R1.3 sample count (confirmed by ocv-csv). Not checked against a stock capture of strip plant positions.
pub const CENTRE_STRIPS: bool = true;

/// R32 (Correction 12-10, ocv-csv): the two shifts from the centre line, `a = road_offset + minx(slot 0) + minx(slot 1) - maxx(slot 1)`
/// on the right and `b = road_offset + minx(slot 3) + minx(slot 5) - maxx(slot 5)` on the left, over shown pieces; `minx - maxx` of an
/// edge slot is minus its shown-piece x extent, so the edge slots pass `ext`. An empty slot gives 0 for both.
fn strip_offsets(road_offset: f32, min0: f32, ext1: f32, min3: f32, ext5: f32) -> (f32, f32) {
    (road_offset + min0 - ext1, road_offset + min3 - ext5)
}

/// R32: the 2(n+1) strip points from the n+1 sections `(C, X)` (centre point, unit right axis): `P(2i) = C + X a`,
/// `P(2i+1) = C - X b`. `heights` = (slot0.v30 + slot1.v34, slot3.v34 + slot5.v34), added to y.
fn strip_points(frames: &[(DVec3, DVec3)], a: f64, b: f64, h_right: f64, h_left: f64) -> Vec<DVec3> {
    let mut out = Vec::with_capacity(frames.len() * 2);
    for &(c, x) in frames {
        out.push(c + x * a + DVec3::new(0.0, h_right, 0.0));
        out.push(c - x * b + DVec3::new(0.0, h_left, 0.0));
    }
    out
}

/// R34 corner order: `[P(2i), P(2i+2), P(2i+1), P(2i+3)]` (zigzag strip order; c0-c2 and c1-c3 are the cross pairs).
fn strip_quad(pts: &[DVec3], i: usize) -> [DVec3; 4] {
    [pts[2 * i], pts[2 * i + 2], pts[2 * i + 1], pts[2 * i + 3]]
}

/// R34: each corner moves `off` metres toward its cross partner along the 3D line; a pair closer than 1e-5 m is left alone.
fn pull_in(mut c: [DVec3; 4], off: f64) -> [DVec3; 4] {
    if off > 0.0 {
        for (i, j) in [(0, 2), (1, 3)] {
            let d = c[i].distance(c[j]);
            if d > 1e-5 {
                let u = (c[j] - c[i]) / d;
                c[i] += u * off;
                c[j] -= u * off;
            }
        }
    }
    c
}

/// R33: the centre strip lattice cell side in metres, `center_veg_density x 0.1`.
fn centre_cell(density: f64) -> f64 {
    density * 0.1
}

/// R35: the centre strip stream seed.
fn centre_seed(item_seed: u32) -> u32 {
    item_seed.wrapping_add(673).wrapping_mul(333)
}

/// Road centre strip plants (R32 to R35): per road item with a `center_vegetation` set and a look `road_offset` > 0, the strip
/// between the carriageways cut into 4 m segments, one stream `((seed + 673) x 333)` for the whole item, every plant hi.
/// Open: the engine's segment length (only the draw order across segments depends on it, not which points are kept).
// V-08: road centre strip vegetation.
fn centre_strips(vfs: &Vfs, defs: &WorldDefs, map: &Loaded, area: &Region, cache: &mut HashMap<String, Models>, dmaps: &mut HashMap<String, Option<DistMap>>, out: &mut Vec<Placement>, cap: usize) {
    let mut ground_defs: Option<crate::sidewalk::GroundDefs> = None;
    for item in &map.items {
        if out.len() >= cap {
            return;
        }
        let ItemData::Road(r) = &item.data else { continue };
        let Some(DataPayload::Road(d)) = map.data.get(&item.header.uid) else { continue };
        if d.center_vegetation.0 == 0 || d.center_vegetation_density == 0 {
            continue;
        }
        let Some(look) = defs.road_looks.get(&r.road_look.to_string()) else { continue };
        let half = look.get("road_offset").and_then(|o| o.trim().parse::<f64>().ok()).unwrap_or(0.0);
        if !crate::road_rules::builds_centre_strip(half as f32) {
            continue;
        }
        let (Some(a), Some(b)) = (map.node(r.node0_uid), map.node(r.node1_uid)) else { continue };
        let set = resolve(defs, cache, &d.center_vegetation.to_string());
        let dmap = set.dmap.as_ref().and_then(|(path, tex)| dmaps.entry(format!("{path}|{tex:?}")).or_insert_with(|| vfs.read(path).ok().and_then(|b| DistMap::parse(&b, *tex))).as_ref());
        if set.unique.is_empty() {
            continue;
        }
        let curve = Curve::from_nodes(a, b);
        let near = match area.circle() {
            Some(c) => curve.pts.iter().any(|p| (p.x - c.center[0]).hypot(p.z - c.center[2]) <= c.radius + half + 20.0),
            None => area.holds(node_position(a)),
        };
        let length = curve.length();
        if !near || length <= 0.0 {
            continue;
        }
        let mut spheres = Vec::new();
        spheres_of(&d.vegetation_spheres, &mut spheres);
        let o = node_position(a);
        for s in &mut spheres {
            s.0 = [s.0[0] + f64::from(o[0]), s.0[1] + f64::from(o[1]), s.0[2] + f64::from(o[2])];
        }
        // R32 (ocv-csv, third pass): the slot extents. Slot 0 template_right, 1 right_edge_left, 3 template_left, 5 left_edge_right.
        let off = f64::from(d.center_vegetation_offset) * 0.1;
        let steps = crate::road_rules::sample_count(length as f32, item.header.flags, true, false, 1).max(1) as usize;
        let decal = |m: &str| crate::build::is_decal(vfs, m);
        let slot_template = |key: &str, lk: u64, var: u64| {
            let m = look.get(key).and_then(|p| Model::load(vfs, p).ok());
            m.map_or(0.0, |m| crate::build::template_range(&m, lk, var, &decal).min_x)
        };
        let ground = ground_defs.get_or_insert_with(|| crate::sidewalk::GroundDefs::load(vfs));
        let long = usize::from(length >= 10.0);
        let slot_edge = |t: u64| {
            if t == 0 {
                return 0.0;
            }
            crate::build::edge_piece_pair(vfs, &ground.edges, &wts_formats::token_text(t)).map_or(0.0, |p| crate::terrain_rules::edge_model_extent(&p[long]))
        };
        let (min0, ext1) = (slot_template("template_right", r.right_template_look.0, r.right_template_variant.0), slot_edge(r.right_edge_left.0));
        let (min3, ext5) = (slot_template("template_left", r.left_template_look.0, r.left_template_variant.0), slot_edge(r.left_edge_right.0));
        let (sa, sb) = strip_offsets(half as f32, min0, ext1, min3, ext5);
        let frames: Vec<(DVec3, DVec3)> = (0..=steps).map(|i| { let (p, right, _, _) = crate::build::frame(a, b, i as f64 / steps as f64); (p, right) }).collect();
        // R32 v30 / v34 (ocv-csv): the y of the slot models' `minx_h` / `maxx_h` locators; stock templates and edges have neither,
        // so both heights are 0. The engine default for a missing locator was not read; taken as 0.
        let pts = strip_points(&frames, f64::from(sa), f64::from(sb), 0.0, 0.0);
        let cell = centre_cell(f64::from(d.center_vegetation_density));
        let (lo, hi) = SCALES[usize::from(d.center_vegetation_scale).min(8)];
        let mut mt = Mt19937::new(centre_seed(d.random_seed));
        for i in 0..steps {
            let corners = pull_in(strip_quad(&pts, i), off);
            let [v0, v1, v2, v3] = corners;
            let (min_x, max_x) = corners.iter().fold((f64::MAX, f64::MIN), |a, p| (a.0.min(p.x), a.1.max(p.x)));
            let (min_z, max_z) = corners.iter().fold((f64::MAX, f64::MIN), |a, p| (a.0.min(p.z), a.1.max(p.z)));
            if spheres.iter().any(|(c, rad, k)| *k == 1 && corners.iter().all(|v| (*v - DVec3::from(*c)).length_squared() <= rad * rad)) {
                continue;
            }
            let mut in_polygon = 0usize;
            for cx in (min_x / cell).floor() as i64..(max_x / cell).ceil() as i64 {
                for cz in (min_z / cell).floor() as i64..(max_z / cell).ceil() as i64 {
                    for j in 0..veg_pool::POINTS {
                        let (fx, fz) = veg_pool::point(j);
                        let p = ((cx as f64 + fx) * cell, (cz as f64 + fz) * cell);
                        if p.0 < min_x || p.0 > max_x || p.1 < min_z || p.1 > max_z {
                            continue;
                        }
                        let y = if let Some(w) = in_triangle(p, v0, v1, v2) {
                            w[0] * v0.y + w[1] * v1.y + w[2] * v2.y
                        } else if let Some(w) = in_triangle(p, v3, v1, v2) {
                            w[0] * v3.y + w[1] * v1.y + w[2] * v2.y
                        } else {
                            continue;
                        };
                        in_polygon += 1;
                        if in_polygon > POLYGON_POINT_CAP {
                            break;
                        }
                        let pos = DVec3::new(p.0, y, p.1);
                        let plant = if let Some(m) = dmap {
                            let byte = m.at(p.0, p.1);
                            if byte == 0 {
                                continue;
                            }
                            &set.unique[((usize::from(byte) + 1) >> 5).min(set.unique.len() - 1)]
                        } else {
                            &set.unique[pick_model(mt.next_u32() >> 9, &set.occ)]
                        };
                        // R20: the byte-space scale from the 23-bit draw (taken only when the range is not one value).
                        let scale = scale_value(if hi > lo { mt.next_u32() >> 9 } else { 0 }, lo, hi).trunc() / 127.5;
                        let yaw = ((mt.unit() * 255.0).trunc() / 255.0 * std::f64::consts::TAU) as f32;
                        let Some(held) = sphere_test(&spheres, pos, false) else { continue };
                        if out.len() >= cap {
                            return;
                        }
                        if area.circle().is_some_and(|c| !c.holds(pos.to_array())) {
                            continue;
                        }
                        out.push(Placement { model_pmd: plant.hi.clone(), sprite_pmd: plant.sprite.clone(), low: plant.sprite_only || held == Some(2), position: pos.to_array(), yaw, scale });
                    }
                }
            }
        }
    }
}

/// Distance from a road's centre line to the edge of its surface, right side then left: how
/// far the road look's template models reach (the side terrain starts there too, see the road
/// build in build.rs). `None` for a look without template models (the old ETS2 looks).
///
/// `reach(template path, variant, road offset)` is [`crate::build::template_reach`] of that
/// template model, `None` when the model does not load.
pub(crate) fn road_half(defs: &WorldDefs, r: &Road, reach: &mut dyn FnMut(&str, u64, f32) -> Option<(f32, f32)>) -> Option<[f64; 2]> {
    let look = defs.road_looks.get(&r.road_look.to_string())?;
    let offset = look.get("road_offset").and_then(|o| o.trim().parse::<f32>().ok()).unwrap_or(0.0);
    let mut half = [0.0f32; 2];
    // The left template is laid turned half round: its own side is the road's left.
    for (key, variant, own_side) in [("template_right", r.right_template_variant.0, 0), ("template_left", r.left_template_variant.0, 1)] {
        let Some(path) = look.get(key) else { continue };
        let Some((own, across)) = reach(path, variant, offset) else { continue };
        half[own_side] = half[own_side].max(own);
        half[1 - own_side] = half[1 - own_side].max(across);
    }
    (half[0].max(half[1]) > 0.5).then(|| half.map(f64::from))
}

/// Where the ground grid of a road's two sides starts, metres from the centre line, right then left: the
/// templates' own surface edge (decal strips left out) plus the width of that side's road edge model
/// (spec terrain-edges 1; the same numbers as the ground build in build.rs). Looks without template
/// models keep [`road_half`].
fn road_start(vfs: &Vfs, defs: &WorldDefs, r: &Road, length: f64, templates: &mut HashMap<String, Option<Model>>, edges: &mut Option<crate::sidewalk::GroundDefs>) -> Option<[f64; 2]> {
    let look = defs.road_looks.get(&r.road_look.to_string())?;
    let offset = look.get("road_offset").and_then(|o| o.trim().parse::<f32>().ok()).unwrap_or(0.0);
    for key in ["template_right", "template_left"] {
        if let Some(path) = look.get(key) {
            templates.entry(path.to_string()).or_insert_with(|| Model::load(vfs, path).ok());
        }
    }
    let find = |key: &str| look.get(key).and_then(|p| templates.get(p)).and_then(Option::as_ref);
    let (right, left) = (find("template_right"), find("template_left"));
    let (mut half, mut solid) = ([0.0f32; 2], [0.0f32; 2]);
    let decal = |m: &str| crate::build::is_decal(vfs, m);
    if let Some(t) = right {
        let (own, across) = crate::build::template_reach(t, r.right_template_variant.0, offset);
        half = [half[0].max(own), half[1].max(across)];
        let (own, across) = crate::build::template_solid_reach(t, r.right_template_look.0, r.right_template_variant.0, offset, &decal);
        solid = [solid[0].max(own), solid[1].max(across)];
    }
    if let Some(t) = left {
        let (own, across) = crate::build::template_reach(t, r.left_template_variant.0, offset);
        half = [half[0].max(across), half[1].max(own)];
        let (own, across) = crate::build::template_solid_reach(t, r.left_template_look.0, r.left_template_variant.0, offset, &decal);
        solid = [solid[0].max(across), solid[1].max(own)];
    }
    if half[0].max(half[1]) <= 0.5 {
        return None;
    }
    let has = [right.is_some(), left.is_some()];
    let tok = [if has[0] { r.right_edge_right } else { r.left_edge_left }, if has[1] { r.left_edge_right } else { r.right_edge_left }];
    let ground = edges.get_or_insert_with(|| crate::sidewalk::GroundDefs::load(vfs));
    let long = usize::from(length >= 10.0);
    let w = tok.map(|t| if t.0 == 0 { 0.0 } else { crate::build::edge_width_pair(vfs, &ground.edges, &t.to_string()).map_or(0.0, |p| p[long]) });
    Some([0, 1].map(|i| f64::from((if solid[i] > 0.5 { solid[i] } else { half[i] }) + w[i])))
}

/// [`scatter`] for a region. A circle takes the plants that stand inside it;
/// a sector takes every plant of the roads and terrain it owns (see
/// [`Region`]), also those that stand past its edge.
pub(crate) fn scatter_in(vfs: &Vfs, defs: &WorldDefs, map: &Loaded, area: Region, cap: usize) -> Vec<Placement> {
    let mut templates: HashMap<String, Option<Model>> = HashMap::new();
    let mut edges: Option<crate::sidewalk::GroundDefs> = None;
    wts_trace::zone!("world vegetation");
    let mut cache = HashMap::new();
    let mut dmaps: HashMap<String, Option<DistMap>> = HashMap::new();
    let mut out = Vec::new();
    let mut model_index: Vec<String> = Vec::new();
    let probe: Option<Vec<f64>> = std::env::var("WTS_PROBE_VEG").ok().and_then(|v| v.split(',').map(|n| n.trim().parse().ok()).collect()).filter(|v: &Vec<f64>| v.len() == 3);
    for item in &map.items {
        if out.len() >= cap {
            break;
        }
        // (nodes, sides as (+1/-1, bands), seed, base offset)
        let (n0, n1, seed, base, sides): (u64, u64, u32, [f64; 2], [(f64, f64, &[Vegetation; 3], &QuadInfo, String); 2]);
        let data;
        match &item.data {
            ItemData::Road(r) => {
                let Some(DataPayload::Road(d)) = map.data.get(&item.header.uid) else { continue };
                data = d;
                let grows = |s: &[Vegetation; 3]| s.iter().any(|v| v.name.0 != 0 && v.density.to_f64() > 0.0);
                if !grows(&data.right.vegetation) && !grows(&data.left.vegetation) {
                    continue;
                }
                (n0, n1, seed, base) = (r.node0_uid, r.node1_uid, d.random_seed, [0.0; 2]);
                sides = [
                    (1.0, data.right.terrain_size.to_f64(), &data.right.vegetation, &data.right.terrain, r.right_profile.to_string()),
                    (-1.0, data.left.terrain_size.to_f64(), &data.left.vegetation, &data.left.terrain, r.left_profile.to_string()),
                ];
            }
            ItemData::Terrain(t) => {
                (n0, n1, seed, base) = (t.node0_uid, t.node1_uid, t.random_seed, [0.0; 2]);
                sides = [
                    (1.0, t.right.terrain_size.to_f64(), &t.right.vegetation, &t.right_terrain, t.right.profile.to_string()),
                    (-1.0, t.left.terrain_size.to_f64(), &t.left.vegetation, &t.left_terrain, t.left.profile.to_string()),
                ];
            }
            _ => continue,
        }
        let (Some(a), Some(b)) = (map.node(n0), map.node(n1)) else { continue };
        let base = match &item.data {
            // R7a: no template models, no side grid, no band.
            ItemData::Road(r) => match road_start(vfs, defs, r, f64::from(r.length).max(DVec3::from(node_position(a)).distance(DVec3::from(node_position(b)))), &mut templates, &mut edges) {
                Some(b) => b,
                None => continue,
            },
            _ => base,
        };
        let reach = sides
            .iter()
            .flat_map(|(_, width, bands, ..)| bands.iter().map(|v| v.end.to_f64().min(*width)))
            .fold(0.0, f64::max)
            + base[0].max(base[1]);
        // Spheres: only this item's own list (spec world-content-2 18.4), centres moved to world by the item's stored
        // position, never its box (18.4.3): node 0 (for roads node 0 against the node midpoint is still open; node 0 until a still settles it).
        let mut spheres = Vec::new();
        match (&item.data, map.data.get(&item.header.uid)) {
            (ItemData::Road(_), Some(DataPayload::Road(d))) => spheres_of(&d.vegetation_spheres, &mut spheres),
            (ItemData::Terrain(t), _) => spheres_of(&t.vegetation_spheres, &mut spheres),
            _ => {}
        }
        let o = node_position(a);
        for s in &mut spheres {
            s.0 = [s.0[0] + f64::from(o[0]), s.0[1] + f64::from(o[1]), s.0[2] + f64::from(o[2])];
        }
        let item_first = out.len();
        let curve = Curve::from_nodes(a, b);
        let near = match area.circle() {
            Some(c) => curve.pts.iter().any(|p| {
                let (dx, dz) = (p.x - c.center[0], p.z - c.center[2]);
                (dx * dx + dz * dz).sqrt() <= c.radius + reach
            }),
            None => area.holds(node_position(a)),
        };
        if !near {
            continue;
        }
        if let Some(at) = probe.as_ref() {
            let dist = curve.pts.iter().map(|p| (p.x - at[0]).hypot(p.z - at[1])).fold(f64::MAX, f64::min);
            if dist <= at[2] + 40.0 {
                for (side, width, bands, ..) in &sides {
                    let b: Vec<String> = bands.iter().map(|v| format!("{} d{} {}-{}", v.name, v.density.to_f64(), v.start.to_f64(), v.end.to_f64())).collect();
                    eprintln!("veg item: {} {:x} side {side} width {width:.1} base {:.1}/{:.1} near {dist:.0} m | {}", if matches!(item.data, ItemData::Road(_)) { "road" } else { "terrain" }, item.header.uid, base[0], base[1], b.join(" ; "));
                }
            }
        }
        for (si, (side, width, bands, quads, profile)) in sides.iter().enumerate() {
            let is_road = matches!(item.data, ItemData::Road(_));
            let noise = match &item.data {
                ItemData::Road(_) => crate::terrain::SideNoise::road(item.header.flags, si == 1),
                ItemData::Terrain(_) => crate::terrain::SideNoise::terrain(item.header.flags, si == 1),
                _ => crate::terrain::SideNoise::default(),
            };
            let base = base[si];
            let ground = crate::build::terrain_profile(defs, profile);
            let cols: Vec<f32> = match &ground {
                Some(p) => p.vertices(*width as f32).into_iter().skip(1).map(|(d, _)| d).collect(),
                None => vec![*width as f32],
            };
            // The item's profile coefficient, and for a terrain item the cross-section it starts from.
            let (coef, previous) = match &item.data {
                ItemData::Road(r) => (if si == 0 { r.right_profile_coef } else { r.left_profile_coef }, None),
                ItemData::Terrain(t) => {
                    let ts = if si == 0 { &t.right } else { &t.left };
                    let differs = ts.previous_profile.0 != 0 && (ts.previous_profile.0 != ts.profile.0 || ts.previous_profile_coef != ts.profile_coef);
                    (ts.profile_coef, differs.then(|| (crate::build::terrain_profile(defs, &ts.previous_profile.to_string()), ts.previous_profile_coef)))
                }
                _ => (0.0, None),
            };
            for (bi, veg) in bands.iter().enumerate() {
                if veg.name.0 == 0 {
                    continue;
                }
                let set = resolve(defs, &mut cache, &veg.name.to_string());
                let dmap = set.dmap.as_ref().and_then(|(path, tex)| dmaps.entry(format!("{path}|{tex:?}")).or_insert_with(|| vfs.read(path).ok().and_then(|b| DistMap::parse(&b, *tex))).as_ref());
                let item_flags = if matches!(item.data, ItemData::Terrain(_)) { item.header.flags } else { 0 };
                let stream = stream_seed(side_index(*side), bi as u32, seed);
                let first = out.len();
                place_band(&curve, &Band { veg, occ: &set.occ, unique: &set.unique, dmap, item_flags, side: *side, base, width: *width, seed: stream, quads, cols: &cols, nodes: (a, b), inclusion: inclusion_mode(item.data.type_id(), item.header.flags), noise, section: crate::build::Section { profile: ground.as_ref(), coef, from: previous.as_ref().map(|(p, c)| (p.as_ref(), *c)) } }, &spheres, &area, &mut out, cap);
                // `WTS_PROBE_VEG=x,z,radius` prints every band plant near a point with the band it came from.
                if let Some(at) = probe.as_ref() {
                    for p in out[first..].iter().filter(|p| (p.position[0] - at[0]).hypot(p.position[2] - at[1]) <= at[2]) {
                        let name = p.model_pmd.rsplit('/').next().unwrap_or("");
                        eprintln!(
                            "veg probe: {name} at {:.1} {:.1} height {:.1} scale {:.2} | set {} density {} from {} to {} side {side} width {width} | item {:x} {} flags {:x}",
                            p.position[0],
                            p.position[2],
                            p.position[1],
                            p.scale,
                            veg.name,
                            veg.density.to_f64(),
                            veg.start.to_f64(),
                            veg.end.to_f64(),
                            item.header.uid,
                            if is_road { format!("road edge {base:.1}") } else { "terrain".to_string() },
                            item.header.flags
                        );
                    }
                }
            }
        }
        // R28/R29: the item's kept points go to its batches in (model, hi) order.
        sort_item_points(&mut out[item_first..], &mut model_index);
    }
    if CENTRE_STRIPS {
        centre_strips(vfs, defs, map, &area, &mut cache, &mut dmaps, &mut out, cap);
    }
    curve_plants(defs, map, &area, &mut out, cap);
    out
}


#[cfg(test)]
mod tests {
    use super::*;

    // R32 (ocv-csv, third pass): n quads from 2(n+1) points; sums a and b; empty slot 0; zigzag order; R34 pull-in.
    fn frames(n: usize) -> Vec<(DVec3, DVec3)> {
        (0..=n).map(|i| (DVec3::new(0.0, 1.0, i as f64 * 10.0), DVec3::X)).collect()
    }

    // V-08: road centre strip vegetation.
    #[test]
    fn r32_points_and_quads() {
        let n = 4;
        let pts = strip_points(&frames(n), 1.5, 2.0, 0.0, 0.0);
        assert_eq!(pts.len(), 2 * (n + 1));
        assert_eq!(pts[0], DVec3::new(1.5, 1.0, 0.0));
        assert_eq!(pts[1], DVec3::new(-2.0, 1.0, 0.0));
        // Zigzag corner order c0 = P(2i), c1 = P(2i+2), c2 = P(2i+1), c3 = P(2i+3).
        let q = strip_quad(&pts, 1);
        assert_eq!(q, [pts[2], pts[4], pts[3], pts[5]]);
        assert_eq!((0..n).map(|i| strip_quad(&pts, i)).count(), n);
    }

    #[test]
    fn r32_offset_sums_and_empty_slot() {
        // a = 2.25 + (-0.5) - 1.0, b = 2.25 + (-0.25) - 0.5
        assert_eq!(strip_offsets(2.25, -0.5, 1.0, -0.25, 0.5), (0.75, 1.5));
        // ocv-csv measured: us_tmpl2343 (road_offset 2.25, templates min x -0.5): 0.75 m with `sh` edges (ext 1.0), 1.25 m with `kb_dirt` (0.5).
        assert_eq!(strip_offsets(2.25, -0.5, 1.0, -0.5, 0.5), (0.75, 1.25));
        // An empty slot gives minx = ext = 0.
        assert_eq!(strip_offsets(2.25, 0.0, 0.0, 0.0, 0.0), (2.25, 2.25));
    }

    #[test]
    fn r32_no_strip_at_zero_road_offset() {
        assert!(!crate::road_rules::builds_centre_strip(0.0));
        assert!(crate::road_rules::builds_centre_strip(2.25));
    }

    #[test]
    fn r32_heights_add_slot_terms() {
        let pts = strip_points(&frames(1), 1.0, 1.0, 0.3, -0.2);
        assert!((pts[0].y - 1.3).abs() < 1e-12 && (pts[1].y - 0.8).abs() < 1e-12);
    }

    #[test]
    fn r34_pull_in_moves_each_corner_toward_partner() {
        let pts = strip_points(&frames(1), 2.0, 2.0, 0.0, 0.0);
        let c = pull_in(strip_quad(&pts, 0), 0.5);
        assert!((c[0].x - 1.5).abs() < 1e-12 && (c[2].x + 1.5).abs() < 1e-12);
        assert!((c[1].x - 1.5).abs() < 1e-12 && (c[3].x + 1.5).abs() < 1e-12);
        assert_eq!(pull_in(strip_quad(&pts, 0), 0.0), strip_quad(&pts, 0));
    }

    #[test]
    fn r34_pull_in_skips_pairs_within_1e5() {
        let pts = strip_points(&frames(1), 0.0, 0.0, 0.0, 0.0);
        assert_eq!(pull_in(strip_quad(&pts, 0), 0.5), strip_quad(&pts, 0));
        let near = strip_points(&frames(1), 2e-6, 2e-6, 0.0, 0.0);
        assert_eq!(pull_in(strip_quad(&near, 0), 0.5), strip_quad(&near, 0));
    }
    use wts_formats::map::Node;
    use wts_formats::map::primitives::U16Tenths;

    fn node(x: f64, z: f64) -> Node {
        let c = |v: f64| wts_formats::map::primitives::Coord::from_f64(v).unwrap();
        // Identity rotation faces -Z.
        Node { position: [c(x), c(0.0), c(z)], rotation: [1.0, 0.0, 0.0, 0.0], ..Default::default() }
    }

    fn veg(density: f64, start: f64, end: f64, scale_type: u8) -> Vegetation {
        Vegetation {
            density: U16Tenths::from_f64(density).unwrap(),
            start: U16Tenths::from_f64(start).unwrap(),
            end: U16Tenths::from_f64(end).unwrap(),
            scale_type,
            ..Default::default()
        }
    }

    fn big() -> Region {
        Area { center: [0.0, 0.0, -500.0], radius: 10_000.0 }.into()
    }

    /// A 100 m item with a side grid of `qx` columns of 10 m by 25 rows; `words` per cell.
    fn run(v: &Vegetation, words: Vec<u32>, qx: u16, spheres: &[([f64; 3], f64, u32)], seed: u32) -> Vec<Placement> {
        run_full(v, words, qx, spheres, seed, 0, None)
    }

    fn run_full(v: &Vegetation, words: Vec<u32>, qx: u16, spheres: &[([f64; 3], f64, u32)], seed: u32, item_flags: u32, dmap: Option<&DistMap>) -> Vec<Placement> {
        run_noise(v, words, qx, spheres, seed, item_flags, dmap, crate::terrain::SideNoise::default())
    }

    #[allow(clippy::too_many_arguments)]
    fn run_noise(v: &Vegetation, words: Vec<u32>, qx: u16, spheres: &[([f64; 3], f64, u32)], seed: u32, item_flags: u32, dmap: Option<&DistMap>, noise: crate::terrain::SideNoise) -> Vec<Placement> {
        let curve = Curve::from_nodes(&node(0.0, 0.0), &node(0.0, -100.0));
        let models = vec![Plant { hi: "/a.pmd".into(), sprite: Some("/a_sprite.pmd".into()), sprite_only: false }, Plant { hi: "/b.pmd".into(), sprite: None, sprite_only: false }];
        let quads = QuadInfo { size_x: qx, size_y: 25, quads: words, ..Default::default() };
        let cols: Vec<f32> = (1..=qx).map(|c| f32::from(c) * 10.0).collect();
        let mut out = Vec::new();
        let (a, b) = (node(0.0, 0.0), node(0.0, -100.0));
        place_band(&curve, &Band { veg: v, occ: &vec![1.0; models.len()], unique: &models, dmap, item_flags, side: 1.0, base: 0.0, width: f64::from(qx) * 10.0, seed, quads: &quads, cols: &cols, nodes: (&a, &b), inclusion: false, noise, section: crate::build::Section { profile: None, coef: 0.0, from: None } }, spheres, &big(), &mut out, 100_000);
        out
    }

    /// A node at (x, 0, z) turned `deg` about Y (0 faces -Z, 90 faces -X).
    fn turned(x: f64, z: f64, deg: f32) -> Node {
        let h = deg.to_radians() * 0.5;
        Node { rotation: [h.cos(), 0.0, h.sin(), 0.0], ..node(x, z) }
    }

    /// Spec map-item-visibility 3 (item flag bit 21, "use linear path"): a vegetation curve with the bit runs
    /// straight between its nodes whatever way the nodes face; without it the plants follow the spline.
    #[test]
    fn a_linear_path_curve_lays_its_plants_on_the_chord() {
        let (a, d) = (turned(0.0, 0.0, 90.0), node(0.0, -100.0));
        let line = curve_plant_sample(&curve_item_path(&a, &d, CURVE_STRAIGHT), 0.5, 0.0, (0.0, 0.0));
        assert!(line.distance(DVec3::new(0.0, 0.0, -50.0)) < 1e-6, "{line}");
        let spline = curve_plant_sample(&curve_item_path(&a, &d, 0), 0.5, 0.0, (0.0, 0.0));
        assert!(spline.distance(line) > 1.0, "{spline}");
        // The polyline the rest of the pass reads (reach test, length) is the same path.
        assert!((Curve::from_rec(&curve_item_path(&a, &d, CURVE_STRAIGHT)).length() - 100.0).abs() < 1e-6);
    }

    /// Spec yard-rows-14-17 9.2 step 5: a plant slot is sampled at the spline parameter `t = c / L`, not at arc
    /// length `c`. On a spline whose speed changes along it the two land metres apart.
    // vegetation-complete R43: plants sit at the spline parameter with lateral and offset moves.
    // V-10: curve items with vegetation-only models.
    #[test]
    fn curve_plants_sample_the_spline_parameter() {
        let (a, d) = (turned(0.0, 0.0, 90.0), node(0.0, -100.0));
        let path = curve_item_path(&a, &d, 0);
        let poly = Curve::from_rec(&path);
        let t = 0.25;
        let got = curve_plant_sample(&path, t, 0.0, (0.0, 0.0));
        assert!(got.distance(path.at(t).0) < 1e-9);
        assert!(got.distance(poly.at(t * poly.length()).0) > 0.5, "the arc-length point is not the rule");
        // vegetation-complete R44: lateral goes left of travel (A = (Tz, 0, -Tx)), the start/end offset's x the other way, its y up.
        let (_, tan) = path.at(t);
        let right = DVec3::new(tan.z, 0.0, -tan.x).normalize();
        let moved = curve_plant_sample(&path, t, 2.0, (0.5, 1.0));
        assert!((moved - got).distance(right * 1.5 + DVec3::Y) < 1e-9);
    }

    /// Rows of an oracle proof table (header skipped), or `None` when the file is absent (no oracle checkout).
    fn proof_rows(name: &str) -> Option<Vec<Vec<f64>>> {
        let text = std::fs::read_to_string(format!("A:/dev/wts-re/oracle/proof/{name}.tsv")).ok()?;
        Some(text.lines().skip(1).filter(|l| !l.trim().is_empty()).map(|l| l.split('\t').map(|c| c.trim().parse().unwrap()).collect()).collect())
    }

    /// vegetation-complete R45a, oracle `ocv-veg-dir2yaw`: heading of the frame built from D = -T is `atan2(Dx, Dz) + pi`
    /// (0 for zero length); the yaw read back is that wrapped to (-pi, pi], which `frame_yaw_deg` reproduces from T.
    #[test]
    fn r45a_dir2yaw_table() {
        let Some(rows) = proof_rows("ocv-veg-dir2yaw") else { return };
        assert!(rows.len() >= 20);
        for r in rows {
            let (dx, dz, h) = (r[0], r[1], r[2]);
            let tan = DVec3::new(-dx, 0.0, -dz);
            let yaw = frame_yaw_deg(tan).to_radians();
            let wrapped = if h > std::f64::consts::PI { h - std::f64::consts::TAU } else { h };
            assert!((yaw - wrapped).abs() < 1e-5, "D=({dx},{dz}): heading {h}, yaw {yaw}");
        }
    }

    /// vegetation-complete R44, oracle `ocv-veg-frameaxis`: the axis of yaw t is `(cos t, 0, -sin t)`, and `frame_axis` of a
    /// tangent with yaw t is that axis.
    #[test]
    fn r44_frame_axis_table() {
        let Some(rows) = proof_rows("ocv-veg-frameaxis") else { return };
        assert!(rows.len() >= 6);
        for r in rows {
            let t = r[0];
            let a = frame_axis(DVec3::new(t.sin(), 0.0, t.cos()));
            assert!((a.x - r[1]).abs() < 1e-5 && (a.y - r[2]).abs() < 1e-9 && (a.z - r[3]).abs() < 1e-5, "yaw {t}: {a:?} vs {r:?}");
        }
    }

    /// vegetation-complete R44, R45a: heading -Z gives A = -X (left of travel), and the rotation base steps.
    #[test]
    fn r44_r45a_axis_and_rotation_base() {
        assert!((frame_axis(DVec3::new(0.0, 0.0, -1.0)) - DVec3::new(-1.0, 0.0, 0.0)).length() < 1e-12);
        assert_eq!(frame_axis(DVec3::ZERO), DVec3::X);
        assert_eq!([0.0, 90.0, 180.0, -45.0, -90.0, -90.5, -180.0].map(rotation_base_deg), [90.0, 180.0, 270.0, 45.0, 0.0, 359.5, 270.0]);
        assert_eq!(frame_yaw_deg(DVec3::new(1.0, 0.0, 0.0)), 90.0);
        assert_eq!(frame_yaw_deg(DVec3::new(-1.0, 0.0, 0.0)), -90.0);
        assert_eq!(frame_yaw_deg(DVec3::ZERO), 0.0);
    }

    #[test]
    fn plants_follow_the_noisy_ground_height() {
        // Flat ground (no profile): without noise every plant stands at 0; with the side's noise the interior vertices move
        // by noise x factor (spec terrain-noise.md 2), so the plants rise and sink within the table's range.
        let v = veg(20.0, 0.0, 100.0, 5);
        let flat = run(&v, vec![0; 25], 3, &[], 1);
        assert!(flat.iter().all(|p| p.position[1] == 0.0));
        let noise = crate::terrain::SideNoise { factor: 1.5, join_rows: 0, quiet: false };
        let bumpy = run_noise(&v, vec![0; 75], 3, &[], 1, 0, None, noise);
        assert!(bumpy.iter().any(|p| p.position[1].abs() > 0.05));
        assert!(bumpy.iter().all(|p| p.position[1].abs() <= 1.5 * 0.76 + 1e-6));
        // Row 0 and the last row, and columns 0 and 1, stay flat: a plant in the first row's cells is bounded by the
        // noisy vertices of row 1 only.
        let quiet = crate::terrain::SideNoise { factor: 0.0, ..noise };
        assert!(run_noise(&v, vec![0; 75], 3, &[], 1, 0, None, quiet).iter().all(|p| p.position[1] == 0.0));
    }

    // vegetation-complete R1a: side 0 is the left side, side 1 the right.
    #[test]
    fn r28_r29_points_sort_by_model_then_hi_and_batch_in_runs() {
        let pt = |m: &str, low: bool, x: f64| Placement { model_pmd: m.into(), sprite_pmd: None, low, position: [x, 0.0, 0.0], yaw: 0.0, scale: 1.0 };
        let mut pts = vec![pt("/b.pmd", false, 0.0), pt("/a.pmd", false, 1.0), pt("/b.pmd", true, 2.0), pt("/a.pmd", true, 3.0), pt("/b.pmd", false, 4.0)];
        let mut models = vec!["/a.pmd".to_string()];
        let runs = sort_item_points(&mut pts, &mut models);
        assert_eq!(runs, vec![(0, 0, 0, 1), (0, 1, 1, 1), (1, 0, 2, 1), (1, 1, 3, 2)]);
        assert_eq!(pts.iter().map(|p| p.position[0]).take(3).collect::<Vec<_>>(), vec![3.0, 1.0, 2.0]);
    }

    #[test]
    fn side_index_is_left_0_right_1() {
        assert_eq!(side_index(-1.0), 0);
        assert_eq!(side_index(1.0), 1);
    }

    // vegetation-complete R4: a slot with density 0 or no models places nothing.
    #[test]
    fn an_unused_slot_places_nothing() {
        assert!(run(&veg(0.0, 0.0, 100.0, 5), vec![0; 25], 1, &[], 1).is_empty());
    }

    // vegetation-complete R15: x/z barycentric test, edges inclusive, either winding, zero area gives none.
    #[test]
    fn triangle_test_is_inclusive_and_winding_free() {
        let (a, b, c) = (DVec3::new(0.0, 0.0, 0.0), DVec3::new(10.0, 0.0, 0.0), DVec3::new(0.0, 0.0, 10.0));
        assert!(in_triangle((2.0, 2.0), a, b, c).is_some());
        assert!(in_triangle((2.0, 2.0), a, c, b).is_some());
        assert!(in_triangle((5.0, 5.0), a, b, c).is_some(), "the far edge is inside");
        assert!(in_triangle((0.0, 0.0), a, b, c).is_some(), "a corner is inside");
        assert!(in_triangle((6.0, 6.0), a, b, c).is_none());
        assert!(in_triangle((1.0, 0.0), a, b, DVec3::new(20.0, 0.0, 0.0)).is_none(), "zero area");
    }

    // vegetation-complete R18, R20: draws per kept point come in the order model, scale (range > 0), rotation, from the one stream.
    #[test]
    fn draw_order_is_model_scale_rotation() {
        let got = run(&veg(20.0, 0.0, 100.0, 0), vec![0; 25], 1, &[], 1);
        let mut mt = Mt19937::new(1);
        for p in got.iter().take(30) {
            let m = pick_model(mt.next_u32() >> 9, &[1.0, 1.0]);
            assert_eq!(p.model_pmd, if m == 0 { "/a.pmd" } else { "/b.pmd" });
            let s = scale_value(mt.next_u32() >> 9, 0.8, 1.2).trunc() / 127.5;
            assert_eq!(p.scale, s);
            let yaw = ((mt.unit() * 255.0).trunc() / 255.0 * std::f64::consts::TAU) as f32;
            assert_eq!(p.yaw, yaw);
        }
    }

    // vegetation-complete R42: the spacings are rescaled to the item length.
    #[test]
    fn spacing_rescale_matches_the_length() {
        assert_eq!(spacing_rescale(100.0, 5.0), 1.0, "positive remaining: no overshoot");
        assert!((spacing_rescale(100.0, -4.0) - 100.0 / 104.0).abs() < 1e-12);
    }

    // vegetation-complete R43: smoothstep blend of the start and end offsets.
    #[test]
    fn offset_blend_is_smoothstep() {
        assert_eq!(offset_blend([1.0, 2.0], [3.0, 6.0], 0.0), (1.0, 2.0));
        assert_eq!(offset_blend([1.0, 2.0], [3.0, 6.0], 1.0), (3.0, 6.0));
        assert_eq!(offset_blend([1.0, 2.0], [3.0, 6.0], 0.5), (2.0, 4.0));
        assert!(offset_blend([0.0, 0.0], [1.0, 1.0], 0.25).0 < 0.25, "ease in");
    }

    // vegetation-complete R9: stream seed formula.
    #[test]
    fn the_seed_follows_the_formula() {
        assert_eq!(stream_seed(1, 0, 0), (1 + 666) * 333);
        assert_eq!(stream_seed(0, 1, 7), (666 + 1 + 7) * 333);
    }

    // vegetation-complete R16: one quad keeps at most 12288 lattice points.
    #[test]
    fn a_polygon_keeps_at_most_12288_points() {
        let mut words = vec![NO_VEGETATION; 25];
        words[0] = 0;
        assert_eq!(run(&veg(0.5, 0.0, 100.0, 5), words, 1, &[], 1).len(), POLYGON_POINT_CAP);
    }

    // vegetation-complete R5, R14: density is the cell side and the count follows the area.
    #[test]
    fn density_is_a_lattice_cell_side_and_count_follows_the_area() {
        // 1000 m2 of grid (100 m x 10 m), cell side 20 m: 616 / 400 per m2 = about 1540 plants.
        let a = run(&veg(20.0, 0.0, 100.0, 5), vec![0; 25], 1, &[], 1);
        assert!((1300..1800).contains(&a.len()), "{}", a.len());
        // A bigger number is sparser, quadratically: side 40 m gives about a quarter.
        let b = run(&veg(40.0, 0.0, 100.0, 5), vec![0; 25], 1, &[], 1);
        assert!((250..520).contains(&b.len()), "{}", b.len());
        assert_eq!(a, run(&veg(20.0, 0.0, 100.0, 5), vec![0; 25], 1, &[], 1));
    }

    // vegetation-complete R3: rows walk in order and bit 29 switches a cell off.
    #[test]
    fn bit_29_switches_a_quad_off() {
        let mut words = vec![0u32; 25];
        for w in words.iter_mut().take(20) {
            *w = 0x2000_0000;
        }
        let a = run(&veg(20.0, 0.0, 100.0, 5), words, 1, &[], 1);
        // The remaining five rows are the last 20 m of the item, z in -100..-80.
        assert!(!a.is_empty() && a.iter().all(|p| p.position[2] <= -80.0 + 1e-6), "{:?}", a.first());
        // Bits 30:29 = 11 is processed.
        let b = run(&veg(20.0, 0.0, 100.0, 5), vec![0x6000_0000; 25], 1, &[], 1);
        assert!(b.len() > 1000);
    }

    // vegetation-complete R7: start and end clip the band.
    #[test]
    fn start_and_end_clip_the_band() {
        let a = run(&veg(20.0, 3.0, 7.0, 5), vec![0; 25], 1, &[], 1);
        assert!(!a.is_empty());
        for p in &a {
            // The clip interpolates in squared distance (spec 7.3), so over a 10 m column it lands inside the true radius: no plant stands past `end`.
            assert!(p.position[0] >= 0.0 && p.position[0] <= 7.0, "{:?}", p.position);
        }
    }

    // vegetation-complete R23: sphere kind 1 removes the point.
    #[test]
    fn a_kind_1_sphere_removes_and_other_kinds_keep() {
        let c = [5.0, 0.0, -50.0];
        let all = run(&veg(20.0, 0.0, 100.0, 5), vec![0; 25], 1, &[], 1).len();
        let gone = run(&veg(20.0, 0.0, 100.0, 5), vec![0; 25], 1, &[(c, 1000.0, 1)], 1).len();
        let kept = run(&veg(20.0, 0.0, 100.0, 5), vec![0; 25], 1, &[(c, 1000.0, 2)], 1).len();
        assert_eq!((gone, kept), (0, all));
    }

    #[test]
    fn inclusion_mode_keeps_only_points_inside_a_sphere() {
        // Only a curve item (0x27) with flag bit 8 turns it on.
        assert!(inclusion_mode(0x27, 0x100) && inclusion_mode(0x27, 0x101));
        assert!(!inclusion_mode(0x27, 0x80) && !inclusion_mode(0x03, 0x100) && !inclusion_mode(0x04, 0x100) && !inclusion_mode(0x01, 0x100));
        let s = [([0.0, 0.0, 0.0], 2.0, 1), ([10.0, 0.0, 0.0], 2.0, 2)];
        let (inside1, inside2, edge, out) = (DVec3::ZERO, DVec3::new(10.0, 0.0, 0.0), DVec3::new(2.0, 0.0, 0.0), DVec3::new(5.0, 0.0, 0.0));
        // Normal mode: kind 1 removes, the edge counts as inside, outside keeps.
        assert_eq!((sphere_test(&s, inside1, false), sphere_test(&s, edge, false)), (None, None));
        assert_eq!((sphere_test(&s, inside2, false), sphere_test(&s, out, false)), (Some(Some(2)), Some(None)));
        // Inclusion mode: inside any sphere (kind 1 too) keeps, outside all removes.
        assert_eq!((sphere_test(&s, inside1, true), sphere_test(&s, inside2, true), sphere_test(&s, out, true)), (Some(Some(1)), Some(Some(2)), None));
    }

    // R58: sprite-only models (only `sprite_model`, or `detail_vegetation`) stay in the set and are always the sprite;
    // a med-only model draws its med level; a model with no level drops out.
    #[test]
    fn r58_sprite_only_models_resolve_to_the_sprite() {
        let unit = |text: &str| wts_formats::sii::parse(text, &mut |_| None).remove(0);
        let mut defs = WorldDefs::default();
        for (name, body) in [
            ("tree", "hi_poly_model: \"/t.pmd\"\n sprite_model: \"/t_s.pmd\""),
            ("grass", "sprite_model: \"/g_s.pmd\""),
            ("tuft", "hi_poly_model: \"/u.pmd\"\n sprite_model: \"/u_s.pmd\"\n detail_vegetation: true"),
            ("bush", "med_poly_model: \"/b_m.pmd\""),
            ("none", "colbox_size: (1, 1, 1)"),
        ] {
            defs.vegetation_models.insert(name.into(), unit(&format!("vegetation_model : vegetmodel.{name}\n{{\n {body}\n}}\n")));
        }
        let set = "vegetation : veg.s\n{\n model[]: vegetmodel.tree\n model[]: vegetmodel.grass\n model[]: vegetmodel.tuft\n model[]: vegetmodel.bush\n model[]: vegetmodel.none\n}\n";
        defs.vegetation.insert("s".into(), unit(set));
        let got = resolve(&defs, &mut HashMap::new(), "s").unique;
        let want = [("/t.pmd", false), ("/g_s.pmd", true), ("/u_s.pmd", true), ("/b_m.pmd", false)];
        assert_eq!(got.iter().map(|p| (p.hi.as_str(), p.sprite_only)).collect::<Vec<_>>(), want);
    }

    // vegetation-complete R23: sphere kinds 2 and 3 force low and hi.
    #[test]
    fn kind_2_forces_the_sprite_and_kind_3_the_hi_poly_model() {
        let c = [5.0, 0.0, -50.0];
        let low = run(&veg(20.0, 0.0, 100.0, 5), vec![0; 25], 1, &[(c, 1000.0, 2)], 1);
        assert!(low.iter().all(|p| p.low));
        assert!(low.iter().any(|p| p.drawn_pmd() == "/a_sprite.pmd"));
        // A plant whose model has no sprite keeps its hi-poly model.
        assert!(low.iter().filter(|p| p.model_pmd == "/b.pmd").all(|p| p.drawn_pmd() == "/b.pmd"));
        let hi = run(&veg(20.0, 0.0, 100.0, 5), vec![0; 25], 1, &[(c, 1000.0, 3)], 1);
        assert!(hi.iter().all(|p| !p.low && p.drawn_pmd() == p.model_pmd));
        // The first sphere in list order decides.
        // (A small kind-1 sphere: one that held a whole cell would drop the cell before any point is tested.)
        let first = run(&veg(20.0, 0.0, 100.0, 5), vec![0; 25], 1, &[(c, 1000.0, 3), (c, 3.0, 1)], 1);
        assert_eq!(first.len(), hi.len());
        // A kind-1 sphere that holds every corner of a cell drops the cell whole, even behind an earlier kind-3 sphere (spec 7.3).
        let whole = run(&veg(20.0, 0.0, 100.0, 5), vec![0; 25], 1, &[(c, 1000.0, 3), (c, 1000.0, 1)], 1);
        assert!(whole.is_empty());
    }

    fn hi_veg(dist: u8) -> Vegetation {
        Vegetation { high_poly_distance: wts_formats::map::primitives::Fixed(dist), ..veg(20.0, 0.0, 100.0, 5) }
    }

    /// Reference of row r: the midpoint of its column-0 edge vertices (x = 0 curve, z from -4r to -4(r+1) here).
    fn row_mid(p: &Placement) -> [f64; 3] {
        let r = (-p.position[2] / 4.0).floor();
        [0.0, 0.0, -(r * 4.0 + 2.0)]
    }

    // vegetation-complete R10: hi or low decided once from the row midpoint.
    #[test]
    fn hi_poly_is_decided_at_build_time_by_the_row_midpoint() {
        let a = run(&hi_veg(5), vec![0; 25], 1, &[], 1);
        assert!(a.iter().any(|p| p.low) && a.iter().any(|p| !p.low));
        for p in &a {
            let m = row_mid(p);
            let d2: f64 = (0..3).map(|i| (p.position[i] - m[i]).powi(2)).sum();
            assert_eq!(!p.low, d2 < 25.0, "{:?}", p.position);
        }
        // A larger distance holds more plants hi.
        let b = run(&hi_veg(8), vec![0; 25], 1, &[], 1);
        assert_eq!(a.len(), b.len());
        assert!(b.iter().filter(|p| !p.low).count() > a.iter().filter(|p| !p.low).count());
    }

    // vegetation-complete R3: item bit 13 and the cell word bits 30:29 pick the distance rule.
    #[test]
    fn item_bit_13_and_the_cell_words_switch_the_rule() {
        let v = hi_veg(250);
        assert!(run(&v, vec![0; 25], 1, &[], 1).iter().all(|p| !p.low));
        // Item bit 13: everything is low.
        assert!(run_full(&v, vec![0; 25], 1, &[], 1, ITEM_NO_DISTANCE, None).iter().all(|p| p.low));
        // Cell word 0x40000000: low in that cell only (row 0 here).
        let mut w = vec![0u32; 25];
        w[0] = NO_DISTANCE;
        let a = run(&v, w.clone(), 1, &[], 1);
        assert!(a.iter().any(|p| p.low) && a.iter().any(|p| !p.low));
        assert!(a.iter().filter(|p| p.low).all(|p| p.position[2] > -4.0 && p.position[2] <= 0.0));
        // Cell word 0x60000000 forces the rule on over the item bit.
        w[0] = FORCE_DISTANCE;
        let b = run_full(&v, w, 1, &[], 1, ITEM_NO_DISTANCE, None);
        assert!(b.iter().filter(|p| p.position[2] > -4.0).all(|p| !p.low));
        assert!(b.iter().filter(|p| p.position[2] < -4.0).all(|p| p.low));
    }

    // vegetation-complete R22, R56: map byte 0 drops the point, otherwise model (byte + 1) >> 5.
    // V-12: distribution map sampler.
    #[test]
    fn a_distribution_map_picks_the_model_and_zero_drops_the_point() {
        // 128 x 128 map: x 5..64 byte 0, the rest byte 40 (model (41 >> 5) = 1), tile 128 m so a texel is 1 m.
        let mut bytes = vec![0u8; 44];
        bytes[12..14].copy_from_slice(&128u16.to_le_bytes());
        bytes[14..16].copy_from_slice(&128u16.to_le_bytes());
        for _ in 0..128 {
            bytes.extend((0..128).map(|x| if (5..64).contains(&x) { 0u8 } else { 40 }));
        }
        let m = DistMap::parse(&bytes, [128.0, 128.0]).unwrap();
        assert_eq!((m.at(10.0, 5.0), m.at(70.0, 5.0)), (0, 40));
        // Negative world x wraps on the unsigned 32-bit value.
        assert_eq!(m.at(-128.0 + 70.0, 5.0), 40);
        let a = run_full(&hi_veg(100), vec![0; 25], 1, &[], 1, 0, Some(&m));
        let free = run(&hi_veg(100), vec![0; 25], 1, &[], 1);
        assert!(!a.is_empty() && a.len() < free.len());
        // Item x runs 0 to 10 m: texels 5..64 are empty, so only x < 5 m keeps plants; byte 40 maps to model 1.
        assert!(a.iter().all(|p| p.position[0] >= 0.0 && p.position[0] < 5.0 && p.model_pmd == "/b.pmd"));
    }

    #[test]
    fn a_curve_vegetation_line_parses() {
        let p = parse_curve_plant("tree_3 : vegetmodel.boxelder.tree.dense03 | 4.5 : 8.5 | -3.0 : 3.0 | 0.7 : 1.1 | 0.0 : 360.0").unwrap();
        assert_eq!((p.name.as_str(), p.model.as_str()), ("tree_3", "boxelder.tree.dense03"));
        assert_eq!((p.spacing, p.lateral, p.scale, p.rot), ((4.5, 8.5), (-3.0, 3.0), (0.7, 1.1), (0.0, 360.0)));
        assert!(parse_curve_plant("tree_3 : vegetmodel.x | 1 : 2").is_none());
    }

    // vegetation-complete R6: scale_type picks the nine-pair row.
    #[test]
    fn scale_type_picks_its_range() {
        for (t, lo, hi) in [(4u8, 0.35, 0.5), (7, 0.6, 0.6), (8, 1.8, 2.0)] {
            let a = run(&veg(20.0, 0.0, 100.0, t), vec![0; 25], 1, &[], 3);
            assert!(!a.is_empty());
            assert!(a.iter().all(|p| p.scale >= lo - 0.01 && p.scale <= hi + 0.01), "type {t}");
        }
    }

    /// vegetation-complete R33 (cell) and R35 (seed).
    #[test]
    fn centre_seed_follows_the_spec() {
        assert_eq!(centre_cell(50.0), 5.0);
        assert_eq!(centre_seed(0), 673 * 333);
        assert_eq!(centre_seed(u32::MAX), 672u32.wrapping_mul(333));
    }

    // V-19: leaves fade band values.
    #[test]
    fn leaves_fade_band_is_240_to_300() {
        assert_eq!(leaves_fade(240.0), 0.0);
        assert_eq!(leaves_fade(300.0), 1.0);
        assert!((leaves_fade(270.0) - 0.5).abs() < 1e-12);
        assert_eq!(leaves_fade(100.0), 0.0);
        assert!((LeavesFade { start: 100.0, end: 200.0 }.factor(150.0) - 0.5).abs() < 1e-12);
    }

    // V-18: billboard card width fade.
    #[test]
    fn billboard_width_is_zero_at_1_25_and_full_at_1_5() {
        assert_eq!(billboard_width(1.25), 0.0);
        assert!(!billboard_visible(1.0));
        assert!((billboard_width(1.5) - 1.0).abs() < 1e-12);
        assert!((billboard_width(1.375) - 0.875).abs() < 1e-12);
    }

    /// vegetation-complete R30 acceptance: grey byte 91..166 over the table.
    // V-06: plant grey tint.
    #[test]
    fn plant_grey_matches_the_spec_range() {
        let (mut sum, mut min, mut max) = (0u64, 255u8, 0u8);
        for x in 0..256 {
            for z in 0..256 {
                let g = plant_grey(f64::from(x), f64::from(z));
                sum += u64::from(g);
                min = min.min(g);
                max = max.max(g);
            }
        }
        let mean = sum as f64 / 65536.0;
        assert!((mean - 127.66).abs() < 0.2 && min == 91 && max == 166, "{min} {max} {mean}");
    }

    /// vegetation-complete R21: rotation byte / 255 of a turn.
    #[test]
    fn yaw_is_a_byte_over_255_of_a_turn() {
        let out = run(&veg(10.0, 0.0, 40.0, 0), vec![], 4, &[], 1);
        let step = std::f64::consts::TAU / 255.0;
        assert!(!out.is_empty());
        assert!(out.iter().all(|p| {
            let k = f64::from(p.yaw) / step;
            (k - k.round()).abs() < 1e-3 && k.round() <= 254.0
        }));
    }
}

// ---------------------------------------------------------------------------------------------------------------------
// Settled rules of vegetation-complete.md as pure functions with tests (Status INCOMPLETE: open rows R44 sign, R49 runtime
// bits, R54 rand() order, R57 mesh byte, R66 wind stay stubs; RUN VEG-C1..C6). Wired: R19, R20, R58 (scatter and curve plants),
// R51 and R52 (detail.rs). Not wired: R53 (detail.rs shares a cell by mean corner weight, no per-point draw), R59 and R63 (shader side).
// ---------------------------------------------------------------------------------------------------------------------

/// vegetation-complete R20: scale draw `v = (n * K) * (max - min) + min * 127.5` with `K = 127.5 * 2^-23` in f32; no draw when max <= min.
/// `n` is the 23-bit value `u >> 9`. Returns the scale byte-space value (127.5 = scale 1.0).
pub(crate) fn scale_value(n: u32, min: f32, max: f32) -> f32 {
    if max <= min {
        return min * 127.5;
    }
    let k = 127.5f32 * (1.0 / 8_388_608.0);
    (n as f32 * k) * (max - min) + min * 127.5
}

/// vegetation-complete R19: model pick `r = n * 2^-23`, first model whose cumulative occurrence share exceeds r; no weights = 1 each.
pub(crate) fn pick_model(n: u32, occurrence: &[f64]) -> usize {
    let r = n as f64 / 8_388_608.0;
    let total: f64 = occurrence.iter().sum();
    let mut sum = 0.0;
    for (m, o) in occurrence.iter().enumerate() {
        sum += o;
        if r < sum / total {
            return m;
        }
    }
    occurrence.len().saturating_sub(1)
}

/// vegetation-complete R51: grass factor from `g_grass_density`: 0 = none, 1 = 2.0, >= 2 = 1.0.
pub(crate) fn grass_factor(setting: i32) -> f64 {
    match setting {
        i32::MIN..=0 => 0.0,
        1 => 2.0,
        _ => 1.0,
    }
}

/// vegetation-complete R51: tuft cell side in metres: `grassFactor x density`, density the mean of two materials' densities, else the one.
#[allow(dead_code)]
pub(crate) fn tuft_cell(setting: i32, a: Option<f64>, b: Option<f64>) -> f64 {
    let d = match (a, b) {
        (Some(a), Some(b)) => (a + b) * 0.5,
        (Some(a), None) | (None, Some(a)) => a,
        (None, None) => 0.0,
    };
    grass_factor(setting) * d
}

/// vegetation-complete R52: tuft band in metres from the `.grass` raw numbers: start = raw x 0.01, end = raw / 1000 x 105.
// V-11: detail vegetation generator band.
pub(crate) fn tuft_band(start_raw: f64, end_raw: f64) -> (f64, f64) {
    (start_raw * 0.01, end_raw / 1000.0 * 105.0)
}

/// vegetation-complete R53: which material a tuft point takes from the interpolated corner weight `w`: `Some(false)` = A, `Some(true)` = B,
/// `None` = dropped. `draw` is the one draw (0..1) taken only in the 0.4..0.6 band with a B material.
pub(crate) fn blend_material(w: f64, has_b: bool, draw: f64) -> Option<bool> {
    if w > 0.6 {
        Some(false)
    } else if w >= 0.4 {
        if !has_b {
            None
        } else if draw >= 0.5 {
            Some(false)
        } else {
            Some(true)
        }
    } else if has_b {
        Some(true)
    } else {
        None
    }
}

/// vegetation-complete R58: which model level to draw. `levels` = [sprite, med, hi] availability; `level` = 0 (low) or 2 (hi). Level 0 picks sprite,
/// then med, then hi; level 2 picks hi, then med, then sprite. With G = 2 med is never used (R24), so it stays last resort.
// V-14: model def level choice.
pub(crate) fn pick_level(level: u8, has: [bool; 3]) -> Option<usize> {
    let order: [usize; 3] = if level == 0 { [0, 1, 2] } else { [2, 1, 0] };
    order.into_iter().find(|&i| has[i])
}

/// R59: decoded leaves vertex colour flags.
#[derive(Clone, Copy, Debug, PartialEq)]
#[allow(dead_code)]
pub(crate) struct LeafColour {
    pub grey: f32,
    pub fade_in: bool,
    pub fade_out: bool,
    pub wind: f32,
    pub wind_vertical: f32,
    pub shadow_off: bool,
    pub phase: f32,
    pub wiggle: f32,
}

/// R59: packed mode (g >= 0.5 and b >= 0.5), else plain mode. Channels are 0..1.
#[allow(dead_code)]
// V-15: leaves vertex stage colour decode.
pub(crate) fn leaf_colour(r: f32, g: f32, b: f32, a: f32) -> LeafColour {
    let grey = r * 2.0;
    if g >= 0.5 && b >= 0.5 {
        let gg = (255.0 * g).round() - 128.0;
        let band = (gg / 42.0).floor();
        let wind_vertical = (gg - 42.0 * band) / 41.0 * 1.5;
        let bb = (255.0 * b).round() - 128.0;
        let shadow_off = bb >= 64.0;
        let wind = (bb - if shadow_off { 64.0 } else { 0.0 }) / 63.0 * 1.5;
        let aa = (255.0 * a).round();
        LeafColour {
            grey,
            fade_in: band == 1.0,
            fade_out: band == 2.0,
            wind,
            wind_vertical,
            shadow_off,
            phase: (aa / 16.0).floor() / 15.0 * std::f32::consts::PI,
            wiggle: (aa % 16.0) / 15.0,
        }
    } else {
        let q = |c: f32| (2.0 * c - 1.004).clamp(0.0, 1.0);
        LeafColour { grey, fade_in: g >= 0.5, fade_out: b >= 0.5, wind: q(b), wind_vertical: 0.0, shadow_off: false, phase: q(g), wiggle: q(a) }
    }
}

/// R63: position of an instanced leaves word from four u16 A.x, A.y, A.z, A.w.
#[allow(dead_code)]
// V-17: instanced leaves variants.
pub(crate) fn instance_position(a: [u16; 4]) -> [f64; 3] {
    let w = a[3] as f64;
    let hi = |shift: u32, mask: u32| ((a[3] as u32 >> shift) & mask) as f64 * 65536.0;
    let _ = w;
    [
        (a[0] as f64 + hi(0, 63)) / 512.0 - 4096.0,
        (a[1] as f64 + hi(6, 15)) / 512.0 - 1024.0,
        (a[2] as f64 + hi(10, 63)) / 512.0 - 4096.0,
    ]
}

#[cfg(test)]
mod rule_tests {
    use super::*;

    // vegetation-complete R20: the scale byte-space value.
    #[test]
    fn r20_scale_value() {
        assert_eq!(scale_value(0, 0.6, 0.6), 0.6 * 127.5);
        assert_eq!(scale_value(0, 0.35, 0.5), 0.35 * 127.5);
        let top = scale_value(8_388_607, 0.35, 0.5);
        assert!((top - 0.5 * 127.5).abs() < 1e-2);
        assert_eq!(scale_value(5, 1.0, 0.5), 127.5);
    }

    // vegetation-complete R19: the cumulative occurrence pick.
    #[test]
    fn r19_model_pick() {
        assert_eq!(pick_model(0, &[1.0, 1.0]), 0);
        assert_eq!(pick_model(4_194_304, &[1.0, 1.0]), 1);
        assert_eq!(pick_model(8_388_607, &[1.0, 3.0]), 1);
        assert_eq!(pick_model(1_000_000, &[1.0, 3.0]), 0);
    }

    // vegetation-complete R51, R52: grass factor and band numbers.
    // V-11: detail vegetation generator numbers.
    #[test]
    fn r51_r52_tuft_numbers() {
        // Stock check: share_80 density 35 at setting 2 -> 35 m, setting 1 -> 70 m.
        assert_eq!(tuft_cell(2, Some(35.0), None), 35.0);
        assert_eq!(tuft_cell(1, Some(35.0), None), 70.0);
        assert_eq!(tuft_cell(0, Some(35.0), None), 0.0);
        assert_eq!(tuft_cell(2, Some(10.0), Some(20.0)), 15.0);
        assert_eq!(tuft_band(50.0, 2000.0), (0.5, 210.0));
        assert_eq!(tuft_band(50.0, 1000.0), (0.5, 105.0));
    }

    // vegetation-complete R53: corner weight picks the material.
    #[test]
    fn r53_blend() {
        assert_eq!(blend_material(0.9, true, 0.0), Some(false));
        assert_eq!(blend_material(0.5, true, 0.5), Some(false));
        assert_eq!(blend_material(0.5, true, 0.49), Some(true));
        assert_eq!(blend_material(0.5, false, 0.0), None);
        assert_eq!(blend_material(0.2, true, 0.0), Some(true));
        assert_eq!(blend_material(0.2, false, 0.0), None);
    }

    // vegetation-complete R58: level order by availability.
    // V-14: vegetation model def level choice.
    #[test]
    fn r58_level_choice() {
        assert_eq!(pick_level(0, [true, true, true]), Some(0));
        assert_eq!(pick_level(2, [true, true, true]), Some(2));
        assert_eq!(pick_level(2, [true, true, false]), Some(1));
        assert_eq!(pick_level(2, [true, false, false]), Some(0));
        assert_eq!(pick_level(0, [false, false, true]), Some(2));
        assert_eq!(pick_level(0, [false; 3]), None);
    }

    // V-15: leaves vertex stage, colour flags.
    #[test]
    fn r59_leaf_colour() {
        // Plain mode: g and b below 0.5 never fade.
        let p = leaf_colour(0.5, 0.2, 0.2, 0.0);
        assert!(!p.fade_in && !p.fade_out && p.grey == 1.0);
        // Plain mode flags.
        assert!(leaf_colour(0.5, 0.6, 0.1, 0.0).fade_in);
        assert!(leaf_colour(0.5, 0.1, 0.6, 0.0).fade_out);
        // Packed: g byte 128 + 42 -> band 1 fade_in; b byte 128 + 64 -> shadow off, wind 0.
        let k = leaf_colour(0.5, (128.0 + 42.0) / 255.0, (128.0 + 64.0) / 255.0, 0.0);
        assert!(k.fade_in && !k.fade_out && k.shadow_off);
        assert!(k.wind.abs() < 1e-6 && k.wind_vertical.abs() < 1e-6);
        // Packed: g byte 128 + 84 -> band 2 fade_out.
        assert!(leaf_colour(0.5, (128.0 + 84.0) / 255.0, 1.0, 0.0).fade_out);
        // Alpha: 255 -> phase 15/15 pi, wiggle 15/15.
        let a = leaf_colour(0.5, 1.0, 1.0, 1.0);
        assert!((a.phase - std::f32::consts::PI).abs() < 1e-6 && a.wiggle == 1.0);
    }

    // V-17: instanced leaves variants, position words.
    #[test]
    fn r63_instance_position() {
        assert_eq!(instance_position([0, 0, 0, 0]), [-4096.0, -1024.0, -4096.0]);
        assert_eq!(instance_position([512, 1024, 2048, 0]), [-4095.0, -1022.0, -4092.0]);
        // High bits: A.w & 63 adds 65536/512 = 128 m to x.
        assert_eq!(instance_position([0, 0, 0, 1])[0], -4096.0 + 128.0);
        assert_eq!(instance_position([0, 0, 0, 1 << 6])[1], -1024.0 + 128.0);
        assert_eq!(instance_position([0, 0, 0, 1 << 10])[2], -4096.0 + 128.0);
    }
}

/// Probe for RQ-1211-VEGPICS-R1 (no values chosen here): every plant of the named curve models (default `rus_1z001`,
/// `rus_1z002`) near a stand, next to the R42 sequence recomputed from each sub-curve's `random_seed`; the plants ours
/// emits per item against the sequence length shows any plant ours drops.
#[cfg(test)]
mod veg_dump {
    use super::*;

    #[test]
    #[ignore = "reads the stock install: WTS_DUMP_AT=x,z cargo test -p wts-world veg_dump -- --ignored --nocapture"]
    fn dump_curve_plants() {
        let game = std::env::var("WTS_GAME").unwrap_or_else(|_| "F:/Steam/steamapps/common/American Truck Simulator".into());
        let Ok(vfs) = Vfs::open(std::path::Path::new(&game)) else { return };
        let at: Vec<f64> = std::env::var("WTS_DUMP_AT").unwrap_or_else(|_| "-95934.9,12849.6".into()).split(',').filter_map(|n| n.parse().ok()).collect();
        let only = std::env::var("WTS_DUMP_MODELS").unwrap_or_else(|_| "rus_1z001,rus_1z002".into());
        let (jobs, defs) = (wts_jobs::Jobs::new(4), WorldDefs::load(&vfs));
        let index = crate::map::MapIndex::open(&vfs, "usa");
        let all: Vec<&crate::map::SectorName> = index.sectors.iter().collect();
        let mut map = crate::map::load(&vfs, &jobs, "usa", &all).unwrap();
        let everywhere = Region::from(Area { center: [at[0], 0.0, at[1]], radius: 1.0e7 });
        let items = std::mem::take(&mut map.items);
        let (mut expect, mut emitted, mut inside) = (0usize, 0usize, 0usize);
        for item in items {
            let (mut want, mut length, mut keys, mut near) = (Vec::new(), 0.0, Vec::new(), false);
            if let ItemData::Curve(c) = &item.data
                && let wts_formats::map::items::Curve::Multi(m) = &**c
                && let (Some(a), Some(d)) = (map.node(m.node_uids[0]), map.node(m.node_uids[1]))
            {
                let path = curve_item_path(a, d, item.header.flags);
                let curve = Curve::from_rec(&path);
                length = curve.length();
                near = curve.pts.iter().any(|p| (p.x - at[0]).hypot(p.z - at[1]) <= 200.0);
                for sub in &m.subcurves {
                    let key = sub.model.to_string();
                    let Some(unit) = defs.curve_models.get(&key) else { continue };
                    let name = unit.get("name").unwrap_or("").to_string();
                    if !only.split(',').any(|o| name == o || key == o) || unit.get("model_desc").is_some() {
                        continue;
                    }
                    keys.push((key, name, sub.random_seed));
                    let lines: Vec<CurvePlant> = unit.all("vegetation").filter_map(parse_curve_plant).collect();
                    let options = curve_variation(unit, sub.center_part_variation.0);
                    let total: f64 = options.iter().map(|o| o.1).sum();
                    let mut mt = Mt19937::new(sub.random_seed);
                    let (mut remaining, mut seq) = (length, Vec::new());
                    while remaining > 0.0 && seq.len() < 4000 && total > 0.0 {
                        let u = mt.unit() * total;
                        let (mut acc, mut pick) = (0.0, &options[options.len() - 1].0);
                        for (n, w) in &options {
                            acc += w;
                            if u < acc {
                                pick = n;
                                break;
                            }
                        }
                        let Some(e) = lines.iter().find(|l| &l.name == pick) else { break };
                        let sp = if e.spacing.0 < e.spacing.1 { e.spacing.0 + mt.unit() * (e.spacing.1 - e.spacing.0) } else { e.spacing.0 } * f64::from(sub.stretch_coef);
                        seq.push((e.name.clone(), e.model.clone(), sp));
                        remaining -= sp;
                        if sp <= 0.0 {
                            break;
                        }
                    }
                    want.push((seq, spacing_rescale(length, remaining)));
                }
            }
            if !near || want.is_empty() {
                continue;
            }
            let (uid, flags) = (item.header.uid, item.header.flags);
            map.items = vec![item];
            let mut ours = Vec::new();
            curve_plants(&defs, &map, &everywhere, &mut ours, usize::MAX);
            let n: usize = want.iter().map(|w| w.0.len()).sum();
            println!("item {uid:#x} {keys:?} L {length:.1} flags {flags:#x}: R42 {n} plants (rescale {:?}), ours emits {}", want.iter().map(|w| (w.1 * 1e4).round() / 1e4).collect::<Vec<_>>(), ours.len());
            expect += n;
            emitted += ours.len();
            // Emit order is sub-curve by sub-curve, then slot: the same order as the sequence.
            let flat: Vec<_> = want.iter().flat_map(|w| w.0.iter()).collect();
            for (i, p) in ours.iter().enumerate() {
                let d = (p.position[0] - at[0]).hypot(p.position[2] - at[1]);
                inside += usize::from(d <= 200.0);
                let w = flat.get(i).map_or(("?".to_string(), "?".to_string(), 0.0), |w| (*w).clone());
                println!("  #{i} {} ({}) spacing {:.2} -> {} scale {:.3} low {} at {:.1} {:.1} {:.1} yaw {:.2} dist {d:.0} m", w.0, w.1, w.2, p.model_pmd.rsplit('/').next().unwrap_or(""), p.scale, p.low, p.position[0], p.position[1], p.position[2], p.yaw);
            }
            map.items = vec![];
        }
        println!("items within 200 m of {at:?}: R42 expects {expect} plants, ours emits {emitted} ({inside} of them within 200 m)");
    }
}
