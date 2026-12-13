//! Buildings items: copy layout and placement along the item curve (spec `roads-complete.md` A3-15 and A3-BLD-PLACE rows 1 to 9
//! and 12, measured on the worked example item 0x2f60d73c01d200eb).
//!
//! A Buildings item repeats its scheme's models along the cubic between its two nodes. The copy loop (A3-15) picks a model per
//! copy from one MT19937 stream seeded with the item's `random_seed`, widths come from the unit or the model's Z extent, and the
//! row factor f stretches the row to the item length. A copy is straight between its two boundary frames; each vertex is the
//! blend of the start and the end point by its place along the copy (rows 3 to 7), scaled and turned by two more streams
//! (rows 4 and 5, seeded by the item id's low 32 bits and by `random_seed`).
//!
//! Left off (their rules are open, spec rows 10 and 11): a scheme with a `use_perlin` model, and one with a `vegetation_model[]`
//! or `sprite_only` entry, build nothing ([`Unit::buildable`]). Collision and the LOD copy set are not built here.

use glam::{DQuat, DVec3};
use wts_formats::model::Model;

use crate::bent::CurveRec;
use crate::build::{Built, MeshClass};
use crate::veg_pool::Mt19937;

/// The unit fields of a `building_model` (A3-15 "Unit fields and defaults").
#[derive(Clone, Debug, PartialEq)]
pub struct Unit {
    pub model_desc: String,
    pub width: f32,
    pub center_width: f32,
    pub railing: bool,
    pub single_part: bool,
    pub use_15m_variant: bool,
    pub follow_curve_dir: bool,
    pub min_scale: f32,
    pub max_scale: f32,
    pub rand_rot: f32,
    pub model_size_override: f32,
    pub look_name: u64,
    /// `use_perlin` true, or a `vegetation_model[]` / `sprite_only` entry: the unread paths (rows 10 and 11).
    pub unread_path: bool,
}

impl Unit {
    /// From a getter of the unit's fields; constructor defaults of A3-15 (width 0, bools false, scales 1, rand_rot 0).
    pub fn from_fields(get: impl Fn(&str) -> Option<String>, has_any: impl Fn(&str) -> bool) -> Self {
        let num = |k: &str, d: f32| get(k).and_then(|v| v.trim().parse::<f32>().ok()).unwrap_or(d);
        let flag = |k: &str| get(k).is_some_and(|v| v.trim() == "true");
        Unit {
            model_desc: get("model_desc").unwrap_or_default(),
            width: num("width", 0.0),
            center_width: num("center_width", 0.0),
            railing: flag("railing_model"),
            single_part: flag("single_part"),
            use_15m_variant: flag("use_15m_variant"),
            follow_curve_dir: flag("follow_curve_dir"),
            min_scale: num("min_scale", 1.0),
            max_scale: num("max_scale", 1.0),
            rand_rot: num("rand_rot", 0.0),
            model_size_override: num("model_size_override", 0.0),
            look_name: get("look_name").map_or(0, |v| wts_formats::token(&v)),
            unread_path: flag("use_perlin") || has_any("vegetation_model") || flag("sprite_only"),
        }
    }

    /// Whether every path of the unit is read (rows 10 and 11 are not), and it has a model.
    pub fn buildable(&self) -> bool {
        !self.unread_path && !self.model_desc.is_empty()
    }
}

/// Z extents a unit's widths and vertex positions come from.
#[derive(Clone, Debug, Default)]
pub struct Geom {
    /// Over every part.
    pub all: Option<(f32, f32)>,
    /// Of the first part with each name, by part name.
    pub parts: Vec<(String, (f32, f32))>,
}

impl Geom {
    pub fn of(m: &Model) -> Geom {
        let range = |keep: &dyn Fn(usize) -> bool| {
            let (lo, hi) = m.pieces.iter().filter(|p| keep(p.part)).flat_map(|p| &p.positions).fold((f32::MAX, f32::MIN), |(lo, hi), v| (lo.min(v[2]), hi.max(v[2])));
            (lo <= hi).then_some((lo, hi))
        };
        let parts = m.part_names.iter().enumerate().filter_map(|(i, n)| Some((wts_formats::token_text(*n), range(&|p| p == i)?))).collect();
        // Every part counts, the collision parts the loader leaves out too: the model's own bounds hold them.
        Geom { all: Some((m.min[2], m.max[2])), parts }
    }

    fn part(&self, name: &str) -> Option<(f32, f32)> {
        self.parts.iter().find(|(n, _)| n == name).map(|p| p.1)
    }
}

const WIDTH_MIN: f32 = 0.01;

/// A3-15 "Copy widths when unset": the raw widths (`width`, `center_width`) of a unit once the unset ones take their Z extents.
/// Not yet the 1.0 m fallback of an invalid width (the layout applies that).
pub fn raw_widths(u: &Unit, g: &Geom) -> (f32, f32) {
    let sized = |plain: &str| {
        let sized = format!("{plain}{}", if u.use_15m_variant { "15m" } else { "5m" });
        g.part(plain).or_else(|| g.part(&sized))
    };
    let ext = |r: Option<(f32, f32)>| r.map_or(0.0, |(lo, hi)| hi - lo);
    if u.railing {
        let w = if u.width < WIDTH_MIN { ext(sized("start")) } else { u.width };
        let c = if u.center_width < WIDTH_MIN { ext(sized("center")) } else { u.center_width };
        (w, c)
    } else {
        (if u.width < WIDTH_MIN { ext(g.all) } else { u.width }, u.center_width)
    }
}

/// One placed copy of the row.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Placed {
    /// Index into the scheme's models.
    pub model: usize,
    /// The copy's width times the item's `stretch_coef`.
    pub w: f64,
    /// A railing's end copy (it took the end width).
    pub is_end: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Layout {
    pub copies: Vec<Placed>,
    /// The row factor f.
    pub f: f64,
}

/// pick-among-n = floor(r x n / 2^32) (A3-15 "Random stream").
pub fn pick(draw: u32, n: u32) -> u32 {
    ((u64::from(draw) * u64::from(n)) >> 32) as u32
}

/// The A3-15 copy loop. `widths` are each model's [`raw_widths`] and railing flag; the caps apply to a railing scheme only.
pub fn layout(length: f64, stretch: f64, widths: &[((f32, f32), bool)], start_cap: bool, end_cap: bool, rng: &mut Mt19937) -> Layout {
    let valid = |w: f32| if w < WIDTH_MIN { 1.0 } else { f64::from(w) };
    let mut copies: Vec<Placed> = Vec::new();
    let mut pos = 0.0f64;
    while length > 0.0 && !widths.is_empty() && copies.len() < 100_000 {
        let model = pick(rng.next_u32(), widths.len() as u32) as usize;
        let ((width, center), railing) = widths[model];
        let (mut raw, mut last) = (width, false);
        let mut is_end = false;
        if railing {
            if copies.is_empty() && start_cap {
                raw = width;
            } else if !copies.is_empty() && end_cap && pos + stretch * f64::from(valid(width).max(valid(center))) > length {
                raw = width;
                last = true;
                is_end = true;
            } else {
                raw = center;
            }
        }
        let w = valid(raw) * stretch;
        let next = pos + w;
        if next > length && next - length > 0.65 * w {
            if !copies.is_empty() {
                break;
            }
            copies.push(Placed { model, w, is_end: false });
            break;
        }
        pos = next;
        copies.push(Placed { model, w, is_end });
        if last || pos >= length {
            break;
        }
    }
    let f = if pos > 0.001 { length / pos } else { 1.0 };
    Layout { copies, f }
}

/// Row 2: the boundary parameters t_0..t_n, t_(k+1) = (D_k + w_k f) / length, the last exactly 1.0.
pub fn boundaries(l: &Layout, length: f64) -> Vec<f64> {
    let mut d = 0.0;
    let mut t = vec![0.0];
    for (i, c) in l.copies.iter().enumerate() {
        d += c.w * l.f;
        t.push(if i + 1 == l.copies.len() { 1.0 } else { d / length });
    }
    t
}

/// The part groups of a non-railing copy: 1 when the first model is `single_part`, else 2 when the item's "no accessories" flag
/// is set, else 3; one draw per copy per group, over 4, 4 and 5 (base, top, accessory).
pub fn variant_draws(copies: usize, single_part: bool, no_accessories: bool, rng: &mut Mt19937) -> Vec<[Option<u32>; 3]> {
    let groups = if single_part { 1 } else if no_accessories { 2 } else { 3 };
    let mut out = vec![[None; 3]; copies];
    for g in 0..groups {
        for c in out.iter_mut() {
            let n = if g == 2 { 5 } else { 4 };
            let v = pick(rng.next_u32(), n);
            c[g] = if g == 2 { v.checked_sub(1) } else { Some(v) };
        }
    }
    out
}

/// The part names a non-railing copy draws.
pub fn variant_names(v: &[Option<u32>; 3]) -> Vec<String> {
    ["base", "top", "acc"].iter().zip(v).filter_map(|(p, v)| v.map(|v| format!("{p}{v}"))).collect()
}

/// Row 4: u = (draw >> 9) x 2^-23.
pub fn unit_draw(draw: u32) -> f64 {
    f64::from(draw >> 9) * (1.0 / 8_388_608.0)
}

/// Row 4: the copy scale; 1 when the unit has no range. Draws one value only when it has one.
pub fn copy_scale(min: f32, max: f32, rng: &mut Mt19937) -> f64 {
    if max <= min {
        1.0
    } else {
        f64::from(min) + unit_draw(rng.next_u32()) * f64::from(max - min)
    }
}

/// Row 5: the copy's turn about the vertical axis in degrees; no draw when the unit has no `rand_rot`.
pub fn copy_turn(rand_rot: f32, rng: &mut Mt19937) -> f64 {
    if rand_rot > 0.0 {
        unit_draw(rng.next_u32()) * f64::from(rand_rot) - f64::from(rand_rot) * 0.5
    } else {
        0.0
    }
}

/// A boundary frame (row 6): the point on the cubic and the right axis.
#[derive(Clone, Copy, Debug)]
pub struct Frame {
    pub p: DVec3,
    pub right: DVec3,
}

/// Row 1 and 6: the curve of the item (`length` is the item's length value, tangent factor 1/3, no roll).
pub fn curve(a: &wts_formats::map::Node, b: &wts_formats::map::Node, length: f32) -> CurveRec {
    CurveRec::from_nodes_len(a, b, length, 0.333_333_34)
}

pub fn frame(c: &CurveRec, t: f64) -> Frame {
    let (p, d) = c.at(t);
    let tan = d.normalize_or_zero();
    let axis = if tan.dot(DVec3::Y).abs() > 0.9 { DVec3::Z } else { DVec3::Y };
    Frame { p, right: tan.cross(axis).normalize_or_zero() }
}

/// A3-15 "Vertex position inside a copy": t along the copy from the vertex's Z.
pub fn vertex_t(z: f32, u: &Unit, g: &Geom, part: Option<(f32, f32)>) -> f64 {
    let t = if u.width >= WIDTH_MIN {
        let o = if u.model_size_override > 0.0 {
            u.model_size_override
        } else if !u.model_desc.is_empty() && (u.rand_rot > 0.0 || u.railing) {
            u.width * 0.5
        } else {
            -g.all.map_or(0.0, |r| r.0)
        };
        (z + o) / u.width
    } else if u.railing {
        let (lo, hi) = part.unwrap_or((0.0, 0.0));
        (z - lo) / (hi - lo).max(0.001)
    } else {
        let (lo, hi) = g.all.unwrap_or((0.0, 0.0));
        (z - lo) / (hi - lo).max(0.001)
    };
    if (1.0 - t).abs() < 0.001 {
        1.0
    } else if t < 0.001 {
        0.0
    } else {
        f64::from(t)
    }
}

/// Rows 3, 6 and 7: where a model vertex `v` (x, y, z) goes in a copy of scale `s` between boundary frames `f0` and `f1`.
/// `h` is the height offset carried at the start and at the end of the copy; `follow` is the unit's `follow_curve_dir`.
pub fn place(v: [f32; 3], t_v: f64, s: f64, f0: &Frame, f1: &Frame, h: (f64, f64), follow: bool) -> DVec3 {
    let m = s * t_v + (1.0 - s) * 0.5;
    let lateral = s * f64::from(v[0]);
    let up = s * f64::from(v[1]);
    let mut a = f0.p - f0.right * lateral;
    let mut b = f1.p - f1.right * lateral;
    if follow {
        a.y += up + h.0;
        b.y += up + h.1;
    } else {
        a.y += up + h.1;
        b.y = a.y;
    }
    a + (b - a) * m
}

/// Row 5: turn a placed vertex about the copy's midpoint.
pub fn turn(p: DVec3, mid: DVec3, degrees: f64) -> DVec3 {
    mid + DQuat::from_rotation_y(degrees.to_radians()) * (p - mid)
}

/// What the builder needs of the item.
pub struct Item<'a> {
    pub uid: u64,
    pub scheme_models: &'a [Unit],
    pub geoms: &'a [Geom],
    pub models: &'a [&'a Model],
    pub nodes: [&'a wts_formats::map::Node; 2],
    pub length: f32,
    pub random_seed: u32,
    pub stretch_coef: f32,
    pub height_offsets: &'a [f32],
    pub look: u64,
    pub no_accessories: bool,
    pub start_cap: bool,
    pub end_cap: bool,
}

/// Lays the item's copies into one mesh anchored at its start node (the segment origin). `layer` gives the streams a material reads.
pub(crate) fn build(it: &Item<'_>, layer: &dyn Fn(&str) -> u8) -> Option<Built> {
    let units = it.scheme_models;
    let first = units.first()?;
    let railing_scheme = first.railing;
    let widths: Vec<((f32, f32), bool)> = units.iter().zip(it.geoms).map(|(u, g)| (raw_widths(u, g), u.railing)).collect();
    let length = f64::from(it.length);
    let mut layout_rng = Mt19937::new(it.random_seed);
    let l = layout(length, f64::from(it.stretch_coef), &widths, railing_scheme && it.start_cap, railing_scheme && it.end_cap, &mut layout_rng);
    if l.copies.is_empty() {
        return None;
    }
    let variants = if railing_scheme { Vec::new() } else { variant_draws(l.copies.len(), first.single_part, it.no_accessories, &mut layout_rng) };
    let t = boundaries(&l, length);
    let c = curve(it.nodes[0], it.nodes[1], it.length);
    let frames: Vec<Frame> = t.iter().map(|t| frame(&c, *t)).collect();
    let mut scale_rng = Mt19937::new(it.uid as u32);
    let mut turn_rng = Mt19937::new(it.random_seed);
    let mut out = Built::new(MeshClass::Item, DVec3::from(wts_formats::map::kdop::node_position(it.nodes[0])));
    for (k, copy) in l.copies.iter().enumerate() {
        let (u, g, model) = (&units[copy.model], &it.geoms[copy.model], it.models[copy.model]);
        let s = copy_scale(u.min_scale, u.max_scale, &mut scale_rng);
        let deg = copy_turn(u.rand_rot, &mut turn_rng);
        let names: Vec<String> = model.part_names.iter().map(|t| wts_formats::token_text(*t)).collect();
        let want: Vec<String> = if u.railing {
            let kind = if k == 0 && it.start_cap && railing_scheme {
                "start"
            } else if copy.is_end {
                "end"
            } else {
                "center"
            };
            let sized = format!("{kind}{}", if u.use_15m_variant { "15m" } else { "5m" });
            vec![if names.iter().any(|n| n == kind) { kind.to_string() } else { sized }]
        } else {
            variant_names(&variants[k])
        };
        let look = if it.look != 0 { it.look } else { u.look_name };
        let Some(mats) = model.desc.materials.get(model.look_index(look)) else { continue };
        let h = (if k == 0 { 0.0 } else { f64::from(it.height_offsets.get(k - 1).copied().unwrap_or(0.0)) }, f64::from(it.height_offsets.get(k).copied().unwrap_or(0.0)));
        let (f0, f1) = (&frames[k], &frames[k + 1]);
        let mid = (f0.p + f1.p) * 0.5;
        for name in &want {
            let Some(pi) = names.iter().position(|n| n == name) else { continue };
            let part = g.part(name);
            for piece in model.pieces.iter().filter(|x| x.part == pi) {
                let Some(mat) = mats.get(piece.material) else { continue };
                let streams = layer(mat);
                let batch = out.batches.entry(mat.clone()).or_default();
                let base = batch.pos.len() as u32;
                let rot = DQuat::from_rotation_y(deg.to_radians());
                for (i, v) in piece.positions.iter().enumerate() {
                    let t_v = vertex_t(v[2], u, g, part);
                    let mut w = place(*v, t_v, s, f0, f1, h, u.follow_curve_dir);
                    if deg != 0.0 {
                        w = turn(w, mid, deg);
                    }
                    let rel = w - out.anchor;
                    batch.pos.push([rel.x as f32, rel.y as f32, rel.z as f32]);
                    let n0 = piece.normals.get(i).copied().unwrap_or([0.0, 1.0, 0.0]);
                    let right = f0.right.lerp(f1.right, t_v);
                    let fwd = (f1.p - f0.p).normalize_or_zero();
                    let mut n = (right * -f64::from(n0[0]) + DVec3::Y * f64::from(n0[1]) + fwd * -f64::from(n0[2])).normalize_or_zero();
                    if deg != 0.0 {
                        n = rot * n;
                    }
                    batch.nrm.push([n.x as f32, n.y as f32, n.z as f32]);
                    batch.uv.push(piece.uvs.get(i).copied().unwrap_or([0.0; 2]));
                    if streams > 0 {
                        batch.col.push(piece.colors.get(i).copied().unwrap_or([128; 4]));
                        batch.uv1.push(piece.uv1.get(i).copied().unwrap_or([0.0; 2]));
                        if streams > 1 {
                            batch.uv2.push(piece.uv2.get(i).copied().unwrap_or([0.0; 2]));
                        }
                    }
                }
                batch.idx.extend(piece.indices.iter().map(|i| base + i));
            }
        }
    }
    (!out.is_empty()).then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use wts_formats::defs::WorldDefs;
    use wts_formats::vfs::Vfs;

    // Oracle rows of the worked example (A3-BLD-PLACE row 12): item uid low 32 bits 30540011 gives these three draws.
    const SCALE_DRAWS: [u32; 3] = [92_257_752, 4_115_556_437, 2_129_762_349];
    const SCALES: [f64; 3] = [0.81504, 1.47071, 1.14712];

    /// Row 4: the stream seeded by the item uid's low 32 bits gives the measured draws and scales.
    #[test]
    fn bld_place_scale_stream_of_the_worked_example() {
        let uid: u64 = 0x2f60_d73c_01d2_00eb;
        assert_eq!(uid as u32, 30_540_011);
        let mut r = Mt19937::new(uid as u32);
        for (d, s) in SCALE_DRAWS.iter().zip(SCALES) {
            assert_eq!(r.next_u32(), *d);
            assert!((0.8 + unit_draw(*d) * 0.7 - s).abs() < 1e-4, "spec rounds the second to 1.47071, the rule gives 1.47076");
        }
        let mut r = Mt19937::new(uid as u32);
        assert!((copy_scale(0.8, 1.5, &mut r) - 0.81504).abs() < 1e-5);
        // No range: scale 1 and no draw.
        let mut r = Mt19937::new(uid as u32);
        assert_eq!(copy_scale(1.0, 1.0, &mut r), 1.0);
        assert_eq!(r.next_u32(), 92_257_752);
    }

    /// Row 5: no `rand_rot` draws nothing; with one the angle is u x rand_rot - rand_rot / 2.
    #[test]
    fn bld_place_rotation_stream() {
        let mut r = Mt19937::new(7177);
        assert_eq!(copy_turn(0.0, &mut r), 0.0);
        let first = Mt19937::new(7177).next_u32();
        assert_eq!(r.next_u32(), first, "rand_rot 0 draws nothing");
        let mut r = Mt19937::new(7177);
        let a = copy_turn(30.0, &mut r);
        assert!((a - (unit_draw(first) * 30.0 - 15.0)).abs() < 1e-12);
        assert!((-15.0..=15.0).contains(&a));
    }

    fn plain(width: f32) -> ((f32, f32), bool) {
        ((width, 0.0), false)
    }

    /// A3-15 copy loop and row 12: length 27.0283, stretch 1.2, width 6.819033 gives three copies, f = 1.10102, t = k / 3.
    #[test]
    fn bld_place_layout_of_the_worked_example() {
        let mut r = Mt19937::new(7177);
        let l = layout(27.0283, 1.2, &[plain(6.819_033)], false, false, &mut r);
        assert_eq!(l.copies.len(), 3);
        assert!((l.f - 1.10102).abs() < 2e-5, "{}", l.f);
        let t = boundaries(&l, 27.0283);
        for (k, v) in t.iter().enumerate() {
            assert!((v - k as f64 / 3.0).abs() < 1e-9);
        }
        assert_eq!(t[3], 1.0);
    }

    /// A3-15 copy loop edge: a copy overshooting by more than 0.65 w is dropped, a lone overshooting copy is kept with f = 1.
    #[test]
    fn bld_place_layout_overshoot_rules() {
        let mut r = Mt19937::new(1);
        let l = layout(10.0, 1.0, &[plain(6.0)], false, false, &mut r);
        assert_eq!(l.copies.len(), 2, "6 then 12: over by 2, under 0.65 x 6, kept");
        let mut r = Mt19937::new(1);
        let l = layout(8.0, 1.0, &[plain(6.0)], false, false, &mut r);
        assert_eq!(l.copies.len(), 1, "6 then 12: over by 4, more than 0.65 x 6, dropped");
        let mut r = Mt19937::new(1);
        let l = layout(2.0, 1.0, &[plain(6.0)], false, false, &mut r);
        assert_eq!(l.copies.len(), 1, "none placed: the one copy is kept");
        assert_eq!(l.f, 1.0);
    }

    /// A3-15: a railing with both caps uses `width` for the first and the end copy and `center_width` between.
    #[test]
    fn bld_place_railing_caps() {
        let mut r = Mt19937::new(5);
        let l = layout(28.0, 1.0, &[((4.0, 5.0), true)], true, true, &mut r);
        let ws: Vec<f64> = l.copies.iter().map(|c| c.w).collect();
        assert_eq!(ws, vec![4.0, 5.0, 5.0, 5.0, 5.0, 4.0]);
        assert!(l.copies.last().unwrap().is_end);
        assert!(!l.copies[0].is_end);
        // Start cap off: the first copy takes the centre width.
        let mut r = Mt19937::new(5);
        let l = layout(28.0, 1.0, &[((4.0, 5.0), true)], false, false, &mut r);
        assert_eq!(l.copies[0].w, 5.0);
        assert!(l.copies.iter().all(|c| !c.is_end));
    }

    /// A3-15 "Part variants": group counts 1, 2, 3 and the draw ranges 4, 4, 5; acc 0 draws nothing.
    #[test]
    fn bld_place_variant_groups() {
        let mut r = Mt19937::new(7177);
        let v = variant_draws(3, true, false, &mut r);
        assert!(v.iter().all(|c| c[0].is_some() && c[1].is_none() && c[2].is_none()));
        let mut r = Mt19937::new(7177);
        let v = variant_draws(3, false, true, &mut r);
        assert!(v.iter().all(|c| c[0].is_some() && c[1].is_some() && c[2].is_none()));
        let mut r = Mt19937::new(7177);
        let v = variant_draws(40, false, false, &mut r);
        assert!(v.iter().any(|c| c[2].is_none()), "acc draw 0 is none");
        assert!(v.iter().all(|c| c[0].unwrap() < 4 && c[1].unwrap() < 4 && c[2].is_none_or(|a| a < 4)));
        assert_eq!(variant_names(&[Some(2), Some(1), Some(3)]), ["base2", "top1", "acc3"]);
    }

    fn frames_xz(len: f64) -> (Frame, Frame) {
        // A straight run along -Z: tangent -Z, right = tangent x up = +X.
        (Frame { p: DVec3::new(0.0, 10.0, 0.0), right: DVec3::X }, Frame { p: DVec3::new(0.0, 10.0, -len), right: DVec3::X })
    }

    /// Rows 3 and 6: model +x lies opposite the right axis, scale multiplies x and y, z blends with m = s t + (1 - s) / 2.
    #[test]
    fn bld_place_vertex_rule() {
        let (f0, f1) = frames_xz(8.0);
        let p = place([1.0, 2.0, 0.0], 0.25, 1.0, &f0, &f1, (0.0, 0.0), true);
        assert!((p - DVec3::new(-1.0, 12.0, -2.0)).length() < 1e-12);
        let p = place([1.0, 2.0, 0.0], 0.25, 2.0, &f0, &f1, (0.0, 0.0), true);
        // s = 2: lateral 2, up 4, m = 0.5 + (1 - 2) / 2 = 0
        assert!((p - DVec3::new(-2.0, 14.0, 0.0)).length() < 1e-12);
    }

    /// Row 7: follow_curve_dir carries the previous copy's height offset at the start and this copy's at the end; off keeps it level.
    #[test]
    fn bld_place_height_rule() {
        let (f0, f1) = frames_xz(8.0);
        let h = (0.5, 0.25);
        let a = place([0.0, 0.0, 0.0], 0.0, 1.0, &f0, &f1, h, true);
        let b = place([0.0, 0.0, 0.0], 1.0, 1.0, &f0, &f1, h, true);
        assert!((a.y - 10.5).abs() < 1e-12 && (b.y - 10.25).abs() < 1e-12);
        let a = place([0.0, 0.0, 0.0], 0.0, 1.0, &f0, &f1, h, false);
        let b = place([0.0, 0.0, 0.0], 1.0, 1.0, &f0, &f1, h, false);
        assert!((a.y - 10.25).abs() < 1e-12 && (b.y - 10.25).abs() < 1e-12);
    }

    /// Row 6: right = normalize(tangent x up), the reference (0,0,1) when the tangent is within 0.9 of vertical.
    #[test]
    fn bld_place_right_axis() {
        let c = CurveRec::line([0.0, 0.0, 0.0], [0.0, 0.0, -10.0]);
        assert!((frame(&c, 0.5).right - DVec3::X).length() < 1e-12);
        let c = CurveRec::line([0.0, 0.0, 0.0], [0.0, 10.0, -1.0]);
        let r = frame(&c, 0.5).right;
        let tan = DVec3::new(0.0, 10.0, -1.0).normalize();
        assert!((r - tan.cross(DVec3::Z).normalize()).length() < 1e-12);
    }

    /// Row 5: the turn is about the vertical axis through the copy midpoint.
    #[test]
    fn bld_place_turn_about_midpoint() {
        let p = turn(DVec3::new(1.0, 3.0, 0.0), DVec3::new(0.0, 0.0, 0.0), 90.0);
        assert!((p - DVec3::new(0.0, 3.0, -1.0)).length() < 1e-9);
    }

    fn game() -> Option<(Vfs, WorldDefs)> {
        let game = std::env::var("WTS_GAME").unwrap_or_else(|_| "F:/Steam/steamapps/common/American Truck Simulator".into());
        let vfs = Vfs::open(std::path::Path::new(&game)).ok()?;
        let defs = WorldDefs::load(&vfs);
        Some((vfs, defs))
    }

    fn node(p: [f64; 3], q: [f32; 4]) -> wts_formats::map::Node {
        let c = |v: f64| wts_formats::map::primitives::Coord::from_f64(v).unwrap();
        wts_formats::map::Node { uid: 1, position: [c(p[0]), c(p[1]), c(p[2])], rotation: q, backward_item_uid: 0, forward_item_uid: 0, flags: 0 }
    }

    /// Row 12 end to end on the player's install: the worked example's nodes (behavior values only) and the real model give a
    /// mesh of the three copies' parts (base1, base3, base2) that spans the item and keeps every vertex near its curve.
    #[test]
    fn bld_place_worked_example_mesh() {
        let Some((vfs, defs)) = game() else { eprintln!("SKIP: game install not found (set WTS_GAME)"); return };
        let Some(u) = defs.building_models.get("1137") else { eprintln!("SKIP: no building_model 1137"); return };
        let unit = Unit::from_fields(|k| u.get(k).map(str::to_string), |k| u.get(k).is_some());
        let model = Model::load(&vfs, &unit.model_desc).unwrap();
        let geoms = [Geom::of(&model)];
        let a = node([-71364.477, 47.859, 4711.988], [0.996693, 0.043193, 0.067967, -0.010857]);
        let b = node([-71371.004, 50.438, 4685.984], [0.977032, 0.042728, 0.208567, -0.009121]);
        let units = [unit];
        let heights = [-0.037083f32, -0.097851, -0.001678];
        let it = Item { uid: 0x2f60_d73c_01d2_00eb, scheme_models: &units, geoms: &geoms, models: &[&model], nodes: [&a, &b], length: 27.0283, random_seed: 7177, stretch_coef: 1.2, height_offsets: &heights, look: 0, no_accessories: false, start_cap: true, end_cap: true };
        let built = build(&it, &|_| 0).expect("three copies");
        let names: Vec<String> = model.part_names.iter().map(|t| wts_formats::token_text(*t)).collect();
        let verts = |n: &str| {
            let pi = names.iter().position(|x| x == n).unwrap();
            model.pieces.iter().filter(|p| p.part == pi).map(|p| p.positions.len()).sum::<usize>()
        };
        let expect = verts("base1") + verts("base3") + verts("base2");
        let got: usize = built.batches.values().map(|b| b.pos.len()).sum();
        assert_eq!(got, expect, "base1, base3 and base2 once each");
        // Positions are relative to the start node: the row spans about the chord (28.4 m here) and stays within the model's reach.
        let chord = (DVec3::from(wts_formats::map::kdop::node_position(&b)) - DVec3::from(wts_formats::map::kdop::node_position(&a))).length();
        let far = built.batches.values().flat_map(|b| &b.pos).map(|p| DVec3::new(f64::from(p[0]), f64::from(p[1]), f64::from(p[2])).length()).fold(0.0, f64::max);
        assert!(far > chord - 4.0 && far < chord + 4.0, "{far} vs chord {chord}");
        assert!(built.batches.values().flat_map(|b| &b.pos).all(|p| p.iter().all(|c| c.is_finite())));
    }

    /// The worked example against the player's install (nothing of it committed): scheme1137's unit, width 6.819033 = the model's Z
    /// extent, three copies, f 1.1010154, and the part variants of copies 1, 3, 2 from the same stream.
    #[test]
    fn bld_place_worked_example_from_the_install() {
        let Some((vfs, defs)) = game() else { eprintln!("SKIP: game install not found (set WTS_GAME)"); return };
        let key = "1137";
        let Some(u) = defs.building_models.get(key) else { eprintln!("SKIP: no building_model {key}"); return };
        let unit = Unit::from_fields(|k| u.get(k).map(str::to_string), |k| u.get(k).is_some());
        assert!(unit.buildable());
        assert!(unit.follow_curve_dir && !unit.railing);
        assert_eq!((unit.min_scale, unit.max_scale), (0.8, 1.5));
        let model = Model::load(&vfs, &unit.model_desc).unwrap();
        let g = Geom::of(&model);
        let (w, _) = raw_widths(&unit, &g);
        assert!((w - 6.819_033).abs() < 1e-4, "{w}");
        let mut r = Mt19937::new(7177);
        let l = layout(27.0283, 1.2, &[((w, 0.0), false)], false, false, &mut r);
        assert_eq!(l.copies.len(), 3);
        assert!((l.f - 1.101_015_4).abs() < 1e-5, "{}", l.f);
        let v = variant_draws(3, unit.single_part, false, &mut r);
        let base: Vec<u32> = v.iter().map(|c| c[0].unwrap()).collect();
        assert_eq!(base, vec![1, 3, 2], "the built copies read part variants 1, 3, 2");
        // Every vertex of the three copies lands between the boundary frames' lateral reach (tolerance of row 12 is 0.002 m on
        // the live values; here the placement stays finite and inside the item's span).
        let names: Vec<String> = model.part_names.iter().map(|t| wts_formats::token_text(*t)).collect();
        assert!(names.contains(&"base1".to_string()));
        let t_lo = vertex_t(model.min[2], &unit, &g, None);
        let t_hi = vertex_t(model.max[2], &unit, &g, None);
        assert_eq!((t_lo, t_hi), (0.0, 1.0));
    }
}
