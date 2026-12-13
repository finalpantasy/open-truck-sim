//! Road railings (spec `roads-complete.md` A3-RAIL rows 1 to 9, read from the engine's railing builder, the public
//! road item layout and `def/world/railing*.sii`).
//!
//! A road item has two groups of three slots (A on the right of the node frame, B on the left), each a railing
//! model token and a signed offset in hundredths of a metre. Each placement is cut into pieces (row 4), each piece
//! takes a `start`, middle or `end` part (row 6), middle parts follow the unit's `variation_scheme` (row 7), and a
//! piece is straight between the road frames at its two boundaries (row 8). The lateral origin is the look's
//! `road_offset` plus the slot offset (row 9), measured along the frame's local +X axis, which is the road's rolled right
//! axis (the placer takes the frame axis by rotating the +X unit vector [code]); group A (slots 8 to 10 and the B0 copy) is
//! the +E side, so it stands on the right.
//!
//! Rows 11 and 15 are read (spec "A3-RAIL ramp mode, heights, edge"): the per-side vertical words (A = `right_road_height`,
//! B = `left_road_height`) and an item with no piece (N = 0), which places nothing. The look-change ramp (row 10, [`Ramp`]) stays
//! off behind [`RAMP_READ`].

use glam::DVec3;
use wts_formats::model::Model;

use crate::bent::CurveRec;
use crate::build::{Batch, Built};
use crate::road_rules::{base_count, FLAG_PER_5M, FLAG_PER_METRE};
use crate::veg_pool::Mt19937;

/// Row 10 (the look-change ramp). open: RUN A3-RAIL-RAMP3 = two gaps: (1) whether the vertical ramp runs under the same
/// condition as the lateral one, (2) how the stepped mode's k maps to piece boundaries. While false, an item where the ramp
/// would apply places no railing.
pub const RAMP_READ: bool = false;

/// Rows 4 and 5, second flags word bit 1 [code]: the railing placer tests bit 1 of the road item's word at the same place as
/// the second flags word's bits 24 and 25 (row 2) and divides the piece count by 5; the R1 oracle table (roadroll-segcount.tsv)
/// names that word `f70` and the per-metre flag is its bit 1, per-5 m is bit 24 of the item header word `f34`. Read, so on.
pub const PER_METRE_READ: bool = true;

/// The second flags word (`road_flags`) bit 1 of rows 4 and 5.
pub const ROAD_FLAG_FIVE: u32 = 1 << 1;
/// The second flags word bit 24 (row 2): group B slot 0's railing is also placed on the A side.
pub const ROAD_FLAG_MIRROR_B: u32 = 1 << 24;
/// The second flags word bit 25 (row 2): group A slot 0's railing is also placed on the B side.
pub const ROAD_FLAG_MIRROR_A: u32 = 1 << 25;
/// Item header flag bit 17 (row 3): inverts group A slot 0.
pub const ITEM_FLAG_INVERT_A: u32 = 1 << 17;
/// Item header flag bit 18 (row 3): inverts group B slot 0.
pub const ITEM_FLAG_INVERT_B: u32 = 1 << 18;

/// One stored railing slot: the railing model token and the offset in hundredths of a metre.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StoredSlot {
    pub model: u64,
    pub offset_cm: i16,
}

/// The six stored slots of a road item: `a[i]` is group A slot `i` (the right of the node frame), `b[i]` group B.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StoredSlots {
    pub a: [StoredSlot; 3],
    pub b: [StoredSlot; 3],
}

/// One railing set down on the road (row 1 to 3).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Placement {
    pub model: u64,
    /// Slot index 0 to 2 of the stored slot this placement comes from.
    pub slot: usize,
    /// Group of the stored slot.
    pub from_a: bool,
    /// The side the railing stands on (group A is the + side of the node frame).
    pub on_a: bool,
    /// A copy of slot 0 on the other side (row 2).
    pub mirror: bool,
    /// The stored offset of the slot, hundredths of a metre.
    pub offset_cm: i16,
    /// The model's own x is multiplied by this before the offset is added (+1 or -1, row 3).
    pub x_sign: f64,
    /// The slot offset on its side, metres, signed along the node frame's + axis (row 9: +offset on A, -offset on B).
    pub offset_m: f64,
}

/// The placements of a road item (rows 1 to 3). `item_flags` is the item header flags, `road_flags` the second flags word.
pub fn placements(s: &StoredSlots, item_flags: u32, road_flags: u32) -> Vec<Placement> {
    // Row 3: the side flag multiplies x by +1 (flag set) or -1.
    let flag = |on: bool| if on { 1.0 } else { -1.0 };
    let a0_flag = item_flags & ITEM_FLAG_INVERT_A == 0;
    let b0_flag = item_flags & ITEM_FLAG_INVERT_B != 0;
    let mut out = Vec::new();
    for i in 0..3 {
        let sl = s.a[i];
        if sl.model != 0 {
            out.push(Placement { model: sl.model, slot: i, from_a: true, on_a: true, mirror: false, offset_cm: sl.offset_cm, x_sign: flag(if i == 0 { a0_flag } else { true }), offset_m: f64::from(sl.offset_cm) * 0.01 });
        }
    }
    for i in 0..3 {
        let sl = s.b[i];
        if sl.model != 0 {
            out.push(Placement { model: sl.model, slot: i, from_a: false, on_a: false, mirror: false, offset_cm: sl.offset_cm, x_sign: flag(if i == 0 { b0_flag } else { false }), offset_m: f64::from(sl.offset_cm) * -0.01 });
        }
    }
    // Row 2: the mirrored copies use the opposite side flag.
    if road_flags & ROAD_FLAG_MIRROR_A != 0 && s.a[0].model != 0 {
        let sl = s.a[0];
        out.push(Placement { model: sl.model, slot: 0, from_a: true, on_a: false, mirror: true, offset_cm: sl.offset_cm, x_sign: flag(!a0_flag), offset_m: f64::from(sl.offset_cm) * -0.01 });
    }
    if road_flags & ROAD_FLAG_MIRROR_B != 0 && s.b[0].model != 0 {
        let sl = s.b[0];
        out.push(Placement { model: sl.model, slot: 0, from_a: false, on_a: true, mirror: true, offset_cm: sl.offset_cm, x_sign: flag(!b0_flag), offset_m: f64::from(sl.offset_cm) * 0.01 });
    }
    out
}

impl StoredSlots {
    /// From the item's three slot pairs as (A model, A offset, B model, B offset), A being the right side of the node frame.
    pub fn from_pairs(pairs: [(u64, i16, u64, i16); 3]) -> Self {
        let mut s = StoredSlots::default();
        for (i, p) in pairs.into_iter().enumerate() {
            s.a[i] = StoredSlot { model: p.0, offset_cm: p.1 };
            s.b[i] = StoredSlot { model: p.2, offset_cm: p.3 };
        }
        s
    }
}

/// What a neighbouring road item gives the cap rule and the ramp test.
#[derive(Clone, Copy, Debug)]
pub struct Link {
    pub slots: StoredSlots,
    pub item_flags: u32,
    pub road_flags: u32,
    pub look: u64,
    /// The item's two per-side vertical values in metres: A = `right_road_height`, B = `left_road_height` (row 15).
    pub heights: [f64; 2],
}

impl Link {
    pub fn placements(&self) -> Vec<Placement> {
        placements(&self.slots, self.item_flags, self.road_flags)
    }
}

impl Placement {
    /// The lateral origin O of row 9: +E on the A side, -E on the B side, plus the slot offset. `e` is the look's `road_offset`.
    pub fn origin(&self, e: f64) -> f64 {
        (if self.on_a { e } else { -e }) + self.offset_m
    }

    /// The same stored slot (row 6, cap rule): model, offset, and for slot 0 the invert flag.
    fn same_slot(&self, o: &Placement) -> bool {
        self.on_a == o.on_a && self.mirror == o.mirror && self.slot == o.slot && self.model == o.model && self.offset_cm == o.offset_cm && (self.slot != 0 || self.x_sign == o.x_sign)
    }
}

/// Row 6: a cap is switched off when the road item linked at that node has the same slot (model, offset and, for slot 0,
/// the invert flag). `neighbour` is that road's placements, `None` when the linked item is not a road.
pub fn cap_off(own: &Placement, neighbour: Option<&[Placement]>) -> bool {
    neighbour.is_some_and(|n| n.iter().any(|o| own.same_slot(o)))
}

/// Row 4: the piece count N. `u` is the road's piece count (roads-complete R1.2, single-precision length multiply). Of the
/// R1.2 flags only the two whose word is named are used: per-5 m is item flag bit 24 (A3-1), per-metre is the second flags
/// word bit 1 (rows 4 and 5, [`PER_METRE_READ`]). The item header's own bit 1 is set
/// on nearly every stock road and is not that flag. An item with no piece (N = 0, row 11) gives `None`.
pub fn piece_count(length: f32, item_flags: u32, road_flags: u32) -> Option<u32> {
    count(length, item_flags, road_flags, PER_METRE_READ)
}

fn count(length: f32, item_flags: u32, road_flags: u32, per_metre_read: bool) -> Option<u32> {
    let per_metre = road_flags & ROAD_FLAG_FIVE != 0;
    if per_metre && !per_metre_read {
        return None;
    }
    let flags = (item_flags & FLAG_PER_5M) | if per_metre { FLAG_PER_METRE } else { 0 };
    // The look's short-road byte is not read here (no short road is allowed): a length under 3.75 m gives 0.
    let u = base_count(length, flags, false);
    let n = if per_metre { u / 5 } else { u };
    (n > 0).then_some(n)
}

/// Row 5: the size token of the part names.
pub fn size_suffix(item_flags: u32, road_flags: u32) -> &'static str {
    if item_flags & FLAG_PER_5M != 0 || road_flags & ROAD_FLAG_FIVE != 0 { "5m" } else { "15m" }
}

/// Which part a piece takes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Start,
    Middle,
    End,
}

/// Row 6: pieces 1..N. Piece 1 is the start part when the start cap is on; piece N is the end part when the end cap is on and
/// N is more than the pieces already taken; every other piece is a middle piece.
pub fn kinds(n: u32, start_cap: bool, end_cap: bool) -> Vec<Kind> {
    let taken = u32::from(start_cap);
    (1..=n)
        .map(|k| {
            if k == 1 && start_cap {
                Kind::Start
            } else if k == n && end_cap && n > taken {
                Kind::End
            } else {
                Kind::Middle
            }
        })
        .collect()
}

/// Row 7: `name:weight | name:weight ...` as names with cumulative thresholds (running sum over the total, listed order).
pub fn parse_scheme(s: &str) -> Vec<(String, f32)> {
    let items: Vec<(String, f32)> = s
        .split('|')
        .filter_map(|e| {
            let (n, w) = e.split_once(':')?;
            Some((n.trim().to_string(), w.trim().parse::<f32>().ok()?))
        })
        .collect();
    let total: f32 = items.iter().map(|i| i.1).sum();
    let mut run = 0.0f32;
    items
        .into_iter()
        .map(|(n, w)| {
            run += w;
            (n, if total > 0.0 { run / total } else { 1.0 })
        })
        .collect()
}

/// Row 7: the first entry whose threshold exceeds `u`, the last when none.
pub fn pick<'a>(scheme: &'a [(String, f32)], u: f32) -> Option<&'a str> {
    scheme.iter().find(|e| u < e.1).or(scheme.last()).map(|e| e.0.as_str())
}

/// Row 7: one draw per middle piece in order from a fresh stream seeded with the low 32 bits of the road item's id;
/// u = (draw >> 9) x 2^-23. No scheme means `center` for every middle piece and no draw.
pub fn middle_names(count: usize, scheme: Option<&[(String, f32)]>, item_id: u64) -> Vec<String> {
    let Some(scheme) = scheme.filter(|s| !s.is_empty()) else { return vec!["center".to_string(); count] };
    let mut mt = Mt19937::new(item_id as u32);
    (0..count).map(|_| pick(scheme, (mt.next_u32() >> 9) as f32 * (1.0 / 8_388_608.0)).unwrap_or("center").to_string()).collect()
}

/// Row 8: piece boundaries t = k / N summed in single precision, the last forced to 1.0.
pub fn boundaries(n: u32) -> Vec<f64> {
    let step = 1.0f32 / n as f32;
    let mut t = 0.0f32;
    (0..=n)
        .map(|k| {
            if k == n {
                1.0
            } else {
                let v = t;
                t += step;
                f64::from(v)
            }
        })
        .collect()
}

/// Row 8: a vertex's t along its piece from its model Z, as the Buildings rule (A3-15): extent floor 0.001, t = 1 when
/// |1 - t| < 0.001, t = 0 when t < 0.001, t > 1 kept.
pub fn vertex_t(z: f32, zmin: f32, extent: f32) -> f32 {
    let t = (z - zmin) / extent.max(0.001);
    if (1.0 - t).abs() < 0.001 {
        1.0
    } else if t < 0.001 {
        0.0
    } else {
        t
    }
}

/// Row 8 and 9: a vertex is the blend of its start and end boundary points by `t_v`; each boundary point is the road frame
/// point plus `lateral` along the rolled right axis plus `up` metres of height (the side's vertical value and the model's y).
pub fn blend(f0: &(DVec3, DVec3, DVec3, DVec3), f1: &(DVec3, DVec3, DVec3, DVec3), lateral: f64, up: f64, t_v: f64) -> DVec3 {
    blend_ends(f0, f1, (lateral, up), (lateral, up), t_v)
}

/// [`blend`] with a lateral and a height of its own at each boundary (the ramp of row 10).
pub fn blend_ends(f0: &(DVec3, DVec3, DVec3, DVec3), f1: &(DVec3, DVec3, DVec3, DVec3), a: (f64, f64), b: (f64, f64), t_v: f64) -> DVec3 {
    let at = |f: &(DVec3, DVec3, DVec3, DVec3), (lateral, up): (f64, f64)| f.0 + f.1 * lateral + DVec3::Y * up;
    let (p0, p1) = (at(f0, a), at(f1, b));
    p0 + (p1 - p0) * t_v
}

/// Z range of the model's first part named `name`.
fn z_range(m: &Model, names: &[String], name: &str) -> Option<(f32, f32)> {
    let part = names.iter().position(|n| n == name)?;
    let (lo, hi) = m.pieces.iter().filter(|p| p.part == part).flat_map(|p| &p.positions).fold((f32::MAX, f32::MIN), |(lo, hi), v| (lo.min(v[2]), hi.max(v[2])));
    (lo <= hi).then_some((lo, hi))
}

/// What one railing placement needs from the model and the road.
pub struct Rail<'a> {
    pub model: &'a Model,
    pub look: u64,
    pub scheme: Option<&'a [(String, f32)]>,
    pub item_id: u64,
    pub suffix: &'static str,
    /// The look's `road_offset`.
    pub e: f64,
    /// The vertical value of the side the railing stands on, metres.
    pub height: f64,
    /// The look-change ramp (row 10), when it applies to this item.
    pub ramp: Option<Ramp>,
}

/// Row 10: the previous road item's lateral origin and side vertical values, and the mode (eased when the road look has a
/// `template_left` or `template_right`, else stepped).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Ramp {
    pub eased: bool,
    pub e_prev: f64,
    /// The previous item's vertical values in metres, [A, B].
    pub v_prev: [f64; 2],
}

/// Row 10: the lateral origin E at boundary `k` (0..=n) going from `prev` to `e`. Eased: prev + s^2 (3 - 2s) (e - prev),
/// s = k / n. Stepped: prev up to k = 2, then one step of (e - prev) / (n - 3) per boundary from k = 3; exactly `e` at k = n.
pub fn ramp_e(eased: bool, prev: f64, e: f64, k: u32, n: u32) -> f64 {
    if k >= n {
        return e;
    }
    if eased {
        let s = f64::from(k) / f64::from(n);
        prev + s * s * (3.0 - 2.0 * s) * (e - prev)
    } else if k < 3 {
        prev
    } else {
        prev + f64::from(k - 2) * (e - prev) / f64::from(n - 3)
    }
}

/// Row 10: the vertical value at boundary `k` going from `prev` to `v`. Eased as [`ramp_e`]; stepped adds (v - prev) / n per
/// boundary from k = 1; exactly `v` at k = n.
pub fn ramp_v(eased: bool, prev: f64, v: f64, k: u32, n: u32) -> f64 {
    if k >= n {
        return v;
    }
    if eased {
        let s = f64::from(k) / f64::from(n);
        prev + s * s * (3.0 - 2.0 * s) * (v - prev)
    } else {
        prev + f64::from(k) * (v - prev) / f64::from(n)
    }
}

/// Builds one placement's railing into `out` as plain batches (`layer` gives the streams a material reads besides
/// UV set 0: 0 none, 1 UV set 1 and colour, 2 also UV set 2). Pieces are straight between the road frames at their
/// boundaries; the collision-twin parts (names with col) are not drawn.
pub fn build(curve: &CurveRec, p: &Placement, rail: &Rail<'_>, start_cap: bool, end_cap: bool, n: u32, layer: &dyn Fn(&str) -> u8, out: &mut Built) {
    let model = rail.model;
    let Some(mats) = model.desc.materials.get(model.look_index(rail.look)) else { return };
    let names: Vec<String> = model.part_names.iter().map(|t| wts_formats::token_text(*t)).collect();
    // Row 8: zmin and extent from the centre part of the size in use, for every part.
    let Some((zmin, zmax)) = z_range(model, &names, &format!("center{}", rail.suffix)) else { return };
    let extent = zmax - zmin;
    let kinds = kinds(n, start_cap, end_cap);
    let middles = middle_names(kinds.iter().filter(|k| **k == Kind::Middle).count(), rail.scheme, rail.item_id);
    let mut mid = middles.into_iter();
    let t = boundaries(n);
    let frames: Vec<_> = t.iter().map(|t| curve.frame_road(*t)).collect();
    // Row 10: per boundary lateral origin and height, ramped from the previous item's where the ramp applies.
    let side = usize::from(!p.on_a);
    let at_boundary: Vec<(f64, f64)> = (0..=n)
        .map(|k| match rail.ramp {
            Some(r) => (p.origin(ramp_e(r.eased, r.e_prev, rail.e, k, n)), ramp_v(r.eased, r.v_prev[side], rail.height, k, n)),
            None => (p.origin(rail.e), rail.height),
        })
        .collect();
    for (k, kind) in kinds.iter().enumerate() {
        let part = match kind {
            Kind::Start => format!("start{}", rail.suffix),
            Kind::End => format!("end{}", rail.suffix),
            Kind::Middle => format!("{}{}", mid.next().unwrap_or_else(|| "center".into()), rail.suffix),
        };
        let Some(pi) = names.iter().position(|n| *n == part) else { continue };
        let (f0, f1) = (&frames[k], &frames[k + 1]);
        for piece in model.pieces.iter().filter(|x| x.part == pi) {
            let Some(mat) = mats.get(piece.material) else { continue };
            let streams = layer(mat);
            let batch: &mut Batch = out.batches.entry(mat.clone()).or_default();
            let base = batch.pos.len() as u32;
            for (i, v) in piece.positions.iter().enumerate() {
                let t_v = f64::from(vertex_t(v[2], zmin, extent));
                let x = p.x_sign * f64::from(v[0]);
                let (b0, b1) = (at_boundary[k], at_boundary[k + 1]);
                let w = blend_ends(f0, f1, (x + b0.0, b0.1 + f64::from(v[1])), (x + b1.0, b1.1 + f64::from(v[1])), t_v);
                let rel = w - out.anchor;
                batch.pos.push([rel.x as f32, rel.y as f32, rel.z as f32]);
                let n0 = piece.normals.get(i).copied().unwrap_or([0.0, 1.0, 0.0]);
                let right = f0.1.lerp(f1.1, t_v).normalize_or_zero();
                let fwd = f0.3.lerp(f1.3, t_v).normalize_or_zero();
                let n = (right * (p.x_sign * f64::from(n0[0])) + DVec3::Y * f64::from(n0[1]) + fwd * f64::from(n0[2])).normalize_or_zero();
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
            // Model x runs along the node frame's + axis and model z along travel: with +Z forward and +X right the map turns
            // the triangles round, and a negative x sign turns them back.
            let mirrored = p.x_sign > 0.0;
            for tri in piece.indices.chunks_exact(3) {
                if mirrored {
                    batch.idx.extend_from_slice(&[base + tri[0], base + tri[2], base + tri[1]]);
                } else {
                    batch.idx.extend_from_slice(&[base + tri[0], base + tri[1], base + tri[2]]);
                }
            }
        }
    }
}

/// Row 10: the look-change ramp applies when the previous item is a road, the two looks differ, both lateral origins E are
/// above 0 and N > 3 (the engine's preparation test; applied by [`ramp_e`] and [`ramp_v`]).
pub fn ramp_applies(prev_is_road: bool, look: u64, prev_look: u64, e: f32, e_prev: f32, n: u32) -> bool {
    prev_is_road && look != prev_look && e > 0.0 && e_prev > 0.0 && n > 3
}

#[cfg(test)]
mod tests {
    use super::*;

    fn slots() -> StoredSlots {
        let mut s = StoredSlots::default();
        s.a[0] = StoredSlot { model: 11, offset_cm: 797 };
        s.b[0] = StoredSlot { model: 12, offset_cm: 550 };
        s.b[1] = StoredSlot { model: 13, offset_cm: -350 };
        s
    }

    /// Row 1 and 3: group A offsets count +, group B -, slot 0 flags from the item bits 17 and 18, slots 1 and 2 fixed.
    #[test]
    fn rail_offsets_and_flags() {
        let p = placements(&slots(), 0, 0);
        assert_eq!(p.len(), 3);
        assert!(p[0].on_a && (p[0].offset_m - 7.97).abs() < 1e-9 && p[0].x_sign == 1.0);
        assert!(!p[1].on_a && (p[1].offset_m + 5.50).abs() < 1e-9 && p[1].x_sign == -1.0);
        assert!(!p[2].on_a && (p[2].offset_m - 3.50).abs() < 1e-9 && p[2].x_sign == -1.0);
        // Item bit 17 inverts A slot 0, bit 18 sets B slot 0's flag.
        let p = placements(&slots(), ITEM_FLAG_INVERT_A | ITEM_FLAG_INVERT_B, 0);
        assert_eq!(p[0].x_sign, -1.0);
        assert_eq!(p[1].x_sign, 1.0);
        // Slots 1 stay 0 on B whatever the bits say.
        assert_eq!(p[2].x_sign, -1.0);
    }

    /// Row 9: O = +E on the A side, -E on the B side, plus the slot offset (E = road_offset; look us_tmpl14 2.0 [measured]).
    #[test]
    fn rail_origin_adds_road_offset() {
        let p = placements(&slots(), 0, 0);
        assert!((p[0].origin(2.0) - 9.97).abs() < 1e-9);
        assert!((p[1].origin(2.0) + 7.50).abs() < 1e-9);
        assert!((p[0].origin(0.0) - 7.97).abs() < 1e-9);
    }

    /// Row 2: bit 25 copies A slot 0 to the B side with offset x -0.01 and the opposite flag; bit 24 copies B slot 0 to the A side.
    #[test]
    fn rail_mirrored_slot_zero() {
        let p = placements(&slots(), 0, ROAD_FLAG_MIRROR_A | ROAD_FLAG_MIRROR_B);
        assert_eq!(p.len(), 5);
        let (ma, mb) = (p[3], p[4]);
        assert!(ma.mirror && !ma.on_a && ma.model == 11 && ma.x_sign == -1.0);
        assert!((ma.origin(2.0) - (-2.0 - 7.97)).abs() < 1e-9);
        assert!(mb.mirror && mb.on_a && mb.model == 12 && mb.x_sign == 1.0);
        assert!((mb.origin(2.0) - (2.0 + 5.50)).abs() < 1e-9);
    }

    /// Row 4 and 5: N = u in plain mode (15 m pieces), u / 5 with the second flags word bit 1 (5 m names), item bit 24 per-5 m.
    #[test]
    fn rail_piece_count_and_suffix() {
        assert_eq!(piece_count(124.877, 0, 0), Some(9));
        // The header's bit 1 (set on nearly every stock road) is not a piece mode.
        assert_eq!(piece_count(124.877, 0xe4a, 0x20c2_0080), Some(9));
        assert_eq!(size_suffix(0, 0), "15m");
        // Per-5 m item flag (bit 24): ceil(104.998 x 0.2) = 21 pieces of 5 m.
        assert_eq!(piece_count(104.998, FLAG_PER_5M, 0), Some(21));
        assert_eq!(size_suffix(FLAG_PER_5M, 0), "5m");
        // 100 m with the second flags bit 1: u = ceil(100) = 100, N = floor(100 / 5) = 20, 5 m names (rule, flag read open).
        assert_eq!(count(100.0, 0, ROAD_FLAG_FIVE, true), Some(20));
        assert_eq!(size_suffix(0, ROAD_FLAG_FIVE), "5m");
    }

    /// Row 11: an item with no piece places nothing.
    #[test]
    fn rail_edge_cases_place_nothing() {
        assert_eq!(piece_count(2.0, 0, 0), None);
        assert_eq!(count(3.0, 0, ROAD_FLAG_FIVE, true), None, "N = 0 (u under 5)");
        assert_eq!(piece_count(50.0, 0, ROAD_FLAG_FIVE), Some(10), "ceil(50) / 5");
    }

    /// Row 10: the stepped lateral origin keeps E_prev for k <= 2, climbs by (E - E_prev) / (N - 3) from k = 3 and lands on E at k = N.
    #[test]
    fn rail_ramp_stepped_e() {
        let (prev, e, n) = (5.25, 2.0, 7);
        let v: Vec<f64> = (0..=n).map(|k| ramp_e(false, prev, e, k, n)).collect();
        assert_eq!(&v[..3], &[prev; 3]);
        let step = (e - prev) / 4.0;
        for k in 3..n {
            assert!((v[k as usize] - (prev + f64::from(k - 2) * step)).abs() < 1e-12, "k {k}");
        }
        assert!((v[(n - 1) as usize] - e).abs() < 1e-12, "the last step reaches E one boundary early");
        assert_eq!(v[n as usize], e);
    }

    /// Row 10: the eased lateral origin is E_prev + s^2 (3 - 2s) (E - E_prev), exactly E at k = N.
    #[test]
    fn rail_ramp_eased_e() {
        assert_eq!(ramp_e(true, 5.25, 2.0, 0, 8), 5.25);
        assert!((ramp_e(true, 5.25, 2.0, 4, 8) - 3.625).abs() < 1e-12, "s = 0.5 gives the midpoint");
        let s: f64 = 0.25;
        assert!((ramp_e(true, 0.0, 1.0, 2, 8) - s * s * (3.0 - 2.0 * s)).abs() < 1e-12);
        assert_eq!(ramp_e(true, 5.25, 2.0, 8, 8), 2.0);
    }

    /// Row 10: the vertical ramp, stepped (v - v_prev) / N per boundary from k = 1, eased smoothstep, both exactly v at k = N.
    #[test]
    fn rail_ramp_vertical() {
        assert_eq!(ramp_v(false, 0.0, 2.0, 0, 4), 0.0);
        assert!((ramp_v(false, 0.0, 2.0, 1, 4) - 0.5).abs() < 1e-12);
        assert!((ramp_v(false, 0.0, 2.0, 3, 4) - 1.5).abs() < 1e-12);
        assert_eq!(ramp_v(false, 0.0, 2.0, 4, 4), 2.0);
        assert!((ramp_v(true, 0.0, 2.0, 2, 4) - 1.0).abs() < 1e-12);
        assert_eq!(ramp_v(true, 0.0, 2.0, 4, 4), 2.0);
    }

    /// Row 15: group A takes `right_road_height`, group B `left_road_height` (side index 0 = A).
    #[test]
    fn rail_height_words_are_right_then_left() {
        let r = Ramp { eased: false, e_prev: 2.0, v_prev: [1.5, 0.0] };
        let p = placements(&slots(), 0, 0);
        let a = p.iter().find(|x| x.on_a).unwrap();
        let b = p.iter().find(|x| !x.on_a).unwrap();
        assert_eq!(r.v_prev[usize::from(!a.on_a)], 1.5);
        assert_eq!(r.v_prev[usize::from(!b.on_a)], 0.0);
    }

    /// Row 10: the ramp test of the preparation; the ramp itself is [`ramp_e`] and [`ramp_v`].
    #[test]
    fn rail_ramp_cases_are_detected() {
        assert!(ramp_applies(true, 1, 2, 2.0, 5.25, 4));
        assert!(!ramp_applies(true, 1, 1, 2.0, 5.25, 9));
        assert!(!ramp_applies(true, 1, 2, 0.0, 5.25, 9));
        assert!(!ramp_applies(true, 1, 2, 2.0, 5.25, 3));
        assert!(!ramp_applies(false, 1, 2, 2.0, 5.25, 9));
    }

    /// Row 6: start part first, end part last when it is more than the pieces taken, N = 1 with both caps is only the start.
    #[test]
    fn rail_caps_and_parts() {
        use Kind::*;
        assert_eq!(kinds(4, true, true), vec![Start, Middle, Middle, End]);
        assert_eq!(kinds(1, true, true), vec![Start]);
        assert_eq!(kinds(1, false, true), vec![End]);
        assert_eq!(kinds(2, true, true), vec![Start, End]);
        assert_eq!(kinds(3, false, false), vec![Middle, Middle, Middle]);
        assert_eq!(kinds(3, true, false), vec![Start, Middle, Middle]);
    }

    /// Row 6: a cap is off when the linked road has the same model, offset and (slot 0) invert flag in that slot.
    #[test]
    fn rail_cap_off_on_matching_neighbour() {
        let own = placements(&slots(), 0, 0);
        assert!(cap_off(&own[0], Some(&own)));
        assert!(!cap_off(&own[0], None));
        let mut other = slots();
        other.a[0].offset_cm = 800;
        assert!(!cap_off(&own[0], Some(&placements(&other, 0, 0))));
        // Slot 0 compares the invert flag too.
        assert!(!cap_off(&own[0], Some(&placements(&slots(), ITEM_FLAG_INVERT_A, 0))));
        // Slot 1 does not.
        assert!(cap_off(&own[2], Some(&placements(&slots(), ITEM_FLAG_INVERT_A, 0))));
    }

    /// Row 7: thresholds are running sums over the total in listed order; `center:3 | c_a:1 | c_b:2` gives 0.5, 0.667, 1.
    #[test]
    fn rail_scheme_thresholds_and_pick() {
        let s = parse_scheme("center:3 | c_a:1 | c_b:2");
        assert_eq!(s.iter().map(|e| e.0.as_str()).collect::<Vec<_>>(), ["center", "c_a", "c_b"]);
        assert!((s[0].1 - 0.5).abs() < 1e-6 && (s[1].1 - 4.0 / 6.0).abs() < 1e-6 && s[2].1 == 1.0);
        assert_eq!(pick(&s, 0.0), Some("center"));
        assert_eq!(pick(&s, 0.49), Some("center"));
        assert_eq!(pick(&s, 0.5), Some("c_a"));
        assert_eq!(pick(&s, 0.7), Some("c_b"));
        assert_eq!(pick(&s, 1.5), Some("c_b"));
    }

    /// Row 7: seed = low 32 bits of the item id, one draw per middle piece; no scheme is `center` and draws nothing.
    #[test]
    fn rail_variation_draws_follow_the_seed() {
        let s = parse_scheme("center:3 | c_a:1 | c_b:2");
        let a = middle_names(40, Some(&s), 0xAAAA_0000_1234_5678);
        let b = middle_names(40, Some(&s), 0x0000_0000_1234_5678);
        assert_eq!(a, b, "only the low 32 bits seed");
        assert_ne!(a, middle_names(40, Some(&s), 0x1234_5679));
        let mut mt = Mt19937::new(0x1234_5678);
        let first = pick(&s, (mt.next_u32() >> 9) as f32 * (1.0 / 8_388_608.0)).unwrap();
        assert_eq!(a[0], first);
        // Over many draws the weights show (3 : 1 : 2).
        let many = middle_names(6000, Some(&s), 99);
        let c = |n: &str| many.iter().filter(|x| *x == n).count();
        assert!((c("center") as f64 / 6000.0 - 0.5).abs() < 0.03 && (c("c_b") as f64 / 6000.0 - 1.0 / 3.0).abs() < 0.03);
        assert_eq!(middle_names(3, None, 5), ["center", "center", "center"]);
    }

    /// Row 8: boundaries t = k / N in single precision, the last exactly 1.
    #[test]
    fn rail_boundaries_sum_in_single_precision() {
        let b = boundaries(7);
        assert_eq!(b.len(), 8);
        assert_eq!(b[0], 0.0);
        assert_eq!(b[7], 1.0);
        let step = 1.0f32 / 7.0;
        let mut t = 0.0f32;
        for k in 1..7 {
            t += step;
            assert_eq!(b[k], f64::from(t));
        }
    }

    /// Row 8: t_v rule (A3-15): 1 within 0.001 of 1, 0 under 0.001, over 1 kept, extent floor 0.001.
    #[test]
    fn rail_vertex_t_clamps() {
        assert_eq!(vertex_t(0.0, 0.0, 5.0), 0.0);
        assert_eq!(vertex_t(4.9999, 0.0, 5.0), 1.0);
        assert!((vertex_t(2.5, 0.0, 5.0) - 0.5).abs() < 1e-6);
        assert!((vertex_t(6.0, 0.0, 5.0) - 1.2).abs() < 1e-6);
        assert_eq!(vertex_t(-1.0, 0.0, 5.0), 0.0);
        assert!(vertex_t(0.5, 0.0, 0.0) > 100.0, "extent floor 0.001");
    }

    /// Row 8 and 9: a piece's vertex is the blend of its two boundary points; lateral runs along the rolled right axis.
    #[test]
    fn rail_vertex_blends_boundary_frames() {
        let curve = CurveRec::line([0.0, 0.0, 0.0], [0.0, 0.0, -30.0]);
        let (f0, f1) = (curve.frame_road(0.0), curve.frame_road(1.0));
        let w = blend(&f0, &f1, 9.97, 1.5, 0.0);
        assert!((w - DVec3::new(9.97, 1.5, 0.0)).length() < 1e-9, "{w:?}");
        let w = blend(&f0, &f1, -7.5, 0.25, 0.5);
        assert!((w - DVec3::new(-7.5, 0.25, -15.0)).length() < 1e-9, "{w:?}");
        assert!((blend(&f0, &f1, 0.0, 0.0, 1.0) - DVec3::new(0.0, 0.0, -30.0)).length() < 1e-9);
    }
}
