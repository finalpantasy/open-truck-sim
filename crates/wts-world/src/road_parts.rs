//! Side parts of a road item: slots, placement formulas, width morph, override lists (roads-complete.md R3.1-R3.4,
//! R4.1-R4.8e, R5.6, R5.7), as pure functions. `build.rs` calls these; nothing here reads a model or a def.
//!
//! Stubs (open rules, each with its RUN id):
//! - R3.5 / O3 (RUN RD-3): `along` is clamped to 0..1 in [`copy_t`].
//! - E and the per-piece flag p of R4.8b item 4 (RUN ROAD-R48f): [`edge_extent`] takes E from the part model's largest
//!   lateral vertex x (inner = smallest, R4.8e item 3, implementer rule) and [`PIECE_FLAG_STUB`] is p = 0 on every piece.
//! - The second per-vertex path (R4.8b item 6) is not built (RUN ROAD-R48f).
//! - Stock base data sets no anchor flag (R4.8c item 1), so only the A-off rows of the table occur in stock.
//! - R4.8b item 1 (override copies never morph) and R4.8e item 1 (a whole-record copy keeps the source's w0/w1) disagree
//!   about override copies; R4.8b item 1 is built (see [`part_width_factor`]) and the clash is reader question RQ-1211-RD2.
// Pure rules, some not yet called from build.rs (the edge slots are placed elsewhere, R4.8 stubs below).
#![allow(dead_code)]

// ---------------------------------------------------------------------------------------------------------------

/// Smoothstep 3t^2 - 2t^3 used for every start-to-end blend of the cross-section (R4.3, R4.8).
pub(crate) fn smooth(t: f64) -> f64 {
    t * t * (3.0 - 2.0 * t)
}

/// roads-complete R3.2, R3.3 (copy ends coincide, so welded strips share vertices) plus R3.5 interim: the road parameter t of a template vertex at model z in copy `k` of `n`. `unit` is 15 m x
/// `template_repeat`. `along` is clamped to 0..1 until RUN RD-3 answers (O3). `mirrored` reverses along (R4.7).
pub(crate) fn copy_t(k: u32, n: u32, z: f64, unit: f64, mirrored: bool) -> f64 {
    let mut along = ((0.0 - z) / unit).clamp(0.0, 1.0);
    if mirrored {
        along = 1.0 - along;
    }
    (k as f64 + along) / n as f64
}

/// R4.4 and R2.5 (roads-complete): copy k spans t = k/n to (k+1)/n, the last end forced to exactly 1.
pub(crate) fn copy_span(k: u32, n: u32) -> (f64, f64) {
    (crate::road_rules::sample_t(k, n), crate::road_rules::sample_t(k + 1, n))
}

/// R4.8: width morph factor w(t) from the part's start width `w0` and end width `w1`; 1 unless both are > 0 and differ.
pub(crate) fn width_morph(w0: f64, w1: f64, t: f64) -> f64 {
    if w0 > 0.0 && w1 > 0.0 && w0 != w1 {
        (w1 / w0 - 1.0) * smooth(t) + 1.0
    } else {
        1.0
    }
}

/// One of the eight part slots of a road item (R4.7): side factor s and mirror factor m.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Slot {
    RightTemplate = 0,
    RightEdgeLeft,
    RightEdgeRight,
    LeftTemplate,
    LeftEdgeLeft,
    LeftEdgeRight,
    RightHandover,
    LeftHandover,
}

impl Slot {
    pub(crate) const ALL: [Slot; 8] = [Slot::RightTemplate, Slot::RightEdgeLeft, Slot::RightEdgeRight, Slot::LeftTemplate, Slot::LeftEdgeLeft, Slot::LeftEdgeRight, Slot::RightHandover, Slot::LeftHandover];

    /// Side factor s: +1 right of travel, -1 left.
    pub(crate) fn side(self) -> f64 {
        match self {
            Slot::RightTemplate | Slot::RightEdgeLeft | Slot::RightEdgeRight | Slot::RightHandover => 1.0,
            _ => -1.0,
        }
    }

    /// Mirror factor m (a half turn about up, not a reflection).
    pub(crate) fn mirror(self) -> f64 {
        match self {
            Slot::RightTemplate | Slot::RightEdgeRight | Slot::LeftEdgeRight | Slot::RightHandover => 1.0,
            _ => -1.0,
        }
    }
}

/// R4.3: lateral distance along X(t) of a template vertex at model x: `x*m*w + b*s + e`.
pub(crate) fn lateral(x: f64, slot: Slot, w: f64, base_offset: f64, part_offset: f64) -> f64 {
    x * slot.mirror() * w + base_offset * slot.side() + part_offset
}

/// R4.3: a base offset or road height term that the item marks as varying blends with the smoothstep, else is constant.
pub(crate) fn blend(start: f64, end: f64, varying: bool, t: f64) -> f64 {
    if varying {
        start + (end - start) * smooth(t)
    } else {
        start
    }
}

/// R4.3: normals and tangents of a mirrored part have x and z negated (y kept) before the frame rotation.
pub(crate) fn mirror_dir(v: [f64; 3], slot: Slot) -> [f64; 3] {
    if slot.mirror() < 0.0 {
        [-v[0], v[1], -v[2]]
    } else {
        v
    }
}

/// An override entry of R5.6 / R5.7: position (i16 as read) and count (u16 as read).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Over {
    pub position: i32,
    pub count: i32,
}

/// R5.6 / R5.7: clamp, drop and overlap rules for one override list. Entries are taken in order; the first wins.
/// `has_handover` (variant lists only): an entry at position 0 is dropped on a side with a hand-over. Returns the
/// accepted ranges clipped to `n` copies as (first copy, end copy exclusive).
pub(crate) fn accept_overrides(list: &[Over], n: u32, variant_list: bool, has_handover: bool) -> Vec<(u32, u32)> {
    accept_overrides_indexed(list, n, variant_list, has_handover).into_iter().map(|(_, a, b)| (a, b)).collect()
}

/// [`accept_overrides`] with the index of the list entry each accepted range came from.
pub(crate) fn accept_overrides_indexed(list: &[Over], n: u32, variant_list: bool, has_handover: bool) -> Vec<(usize, u32, u32)> {
    let mut out: Vec<(usize, u32, u32)> = Vec::new();
    let mut raw: Vec<(i64, i64)> = Vec::new();
    for (idx, e) in list.iter().enumerate() {
        let (mut pos, mut count) = (e.position, e.count);
        if pos < 0 {
            count += pos;
            pos = 0;
        }
        if count <= 0 {
            continue;
        }
        if variant_list && pos == 0 && has_handover {
            continue;
        }
        let (a, b) = (pos as i64, pos as i64 + count as i64);
        if raw.iter().any(|&(x, y)| a < y && x < b) {
            continue;
        }
        raw.push((a, b));
        out.push((idx, pos as u32, b.min(n as i64).max(a) as u32));
    }
    out
}

/// R5.6: which base slot an edge-override list replaces: right list -> slot 2; left list -> slot 4, or slot 1 when
/// the look has no left template.
pub(crate) fn edge_override_slot(right_list: bool, has_left_template: bool) -> Slot {
    if right_list {
        Slot::RightEdgeRight
    } else if has_left_template {
        Slot::LeftEdgeLeft
    } else {
        Slot::RightEdgeLeft
    }
}

/// R4.4: whether the base pass places copy `k` of a part. It skips copies covered by an accepted override of the same
/// part, and copy 0 of a template side with a hand-over (hand-over parts are placed only on copy 0).
pub(crate) fn base_places(k: u32, covered: &[(u32, u32)], template_handover: bool) -> bool {
    !covered.iter().any(|&(a, b)| k >= a && k < b) && !(template_handover && k == 0)
}

/// R4.4: order of the override passes after the base pass.
pub(crate) const PASS_ORDER: [&str; 4] = ["left_edge", "right_edge", "left_variant", "right_variant"];

/// R4.8b item 4 stub (RUN ROAD-R48f): the per-piece flag p is not read from the model file, so every piece uses p = 0.
pub(crate) const PIECE_FLAG_STUB: u8 = 0;

/// R4.8b item 4 with R4.8e item 3: the pair of lateral extents (inner, outer) of an edge part model, here its smallest and
/// largest model x over the shown pieces. The writer of the engine's pair was not found (RUN ROAD-R48f), so this is the
/// implementer rule of R4.8e item 3, not a read value. `None` for a model with no vertices.
pub(crate) fn edge_extent(xs: impl Iterator<Item = f32>) -> Option<(f32, f32)> {
    xs.fold(None, |a, x| Some(a.map_or((x, x), |(lo, hi): (f32, f32)| (lo.min(x), hi.max(x)))))
}

/// R4.8a items 1 and 2, R4.8b items 1 and 2, R4.8e item 1: the width factor w(t) of one part. Only the four edge slots
/// (1, 2, 4, 5) of the item's own base pass carry w0 and w1; templates (slots 0, 3), hand-over slots (6, 7, start at 0.0)
/// and override copies (`over`, R4.8b item 1) never morph, so w = 1.
pub(crate) fn part_width_factor(slot: Slot, over: bool, w0: f64, w1: f64, t: f64) -> f64 {
    match slot {
        Slot::RightEdgeLeft | Slot::RightEdgeRight | Slot::LeftEdgeLeft | Slot::LeftEdgeRight if !over => width_morph(w0, w1, t),
        _ => 1.0,
    }
}

/// R4.8b item 4: model x after the morph, from the factor `w` (R4.8a), the anchor flag A (`trans_type == 1`, R4.8c item 1),
/// the piece flag p and the extent E (the outer lateral extent). Height is not morphed.
pub(crate) fn morph_x(x: f64, w: f64, anchor: bool, p: u8, e: f64) -> f64 {
    match (anchor, p != 0) {
        (false, false) => x * w,
        (false, true) => x,
        (true, false) => {
            if x <= 0.0001 {
                0.0
            } else {
                w * e - (e - x)
            }
        }
        (true, true) => x + (w - 1.0) * e,
    }
}

/// R4.8a item 3: the item-wide t of a vertex at along fraction `a` of piece `j` of `n`: `j/n + a/n`.
pub(crate) fn item_t(j: u32, n: u32, a: f64) -> f64 {
    f64::from(j) / f64::from(n) + a * (1.0 / f64::from(n))
}

#[cfg(test)]
mod place_tests {
    use super::*;

    #[test]
    fn r3_2_copy_mapping() {
        // roads-complete R3.1, R3.2, R3.3
        assert_eq!(copy_t(2, 5, 0.0, 15.0, false), 0.4);
        assert!((copy_t(2, 5, -15.0, 15.0, false) - 0.6).abs() < 1e-12);
        // Welds: last row of copy k equals first row of copy k+1.
        assert!((copy_t(1, 5, -15.0, 15.0, false) - copy_t(2, 5, 0.0, 15.0, false)).abs() < 1e-12);
        // Overhang clamps (O3 interim); rail unit 30 m.
        assert_eq!(copy_t(0, 4, -15.27, 15.0, false), 0.25);
        assert_eq!(copy_t(0, 2, -15.0, 30.0, false), 0.25);
        // Mirrored along runs backward (R4.7).
        assert_eq!(copy_t(0, 4, 0.0, 15.0, true), 0.25);
    }

    /// `bend_template` now calls `copy_t`, `lateral` and `mirror_dir`; the f32 formulas it used before stay here as
    /// the oracle: both agree to well under a micron over a 15 m template and 30 m rail units, both sides.
    #[test]
    fn bend_template_math_matches_its_previous_inline_form() {
        let mut worst = 0.0f64;
        for unit in [15.0f32, 30.0] {
            for left in [false, true] {
                let slot = if left { Slot::LeftTemplate } else { Slot::RightTemplate };
                for copies in [1u32, 3, 5] {
                    for k in 0..copies {
                        for zi in 0..=40 {
                            let z = -(zi as f32) * 0.4;
                            let (vx, offset, nx, nz) = (3.7f32 - zi as f32 * 0.31, 1.25f32, 0.6f32, -0.8f32);
                            // The previous inline form.
                            let along = f64::from(((0.0 - z) / unit).clamp(0.0, 1.0));
                            let (along, x, onx, onz) = if left { (1.0 - along, -(vx + offset), -nx, -nz) } else { (along, vx + offset, nx, nz) };
                            let old_t = (k as f64 + along) / copies as f64;
                            let t = copy_t(k, copies, f64::from(z), f64::from(unit), slot.mirror() < 0.0);
                            let new_x = lateral(f64::from(vx), slot, 1.0, f64::from(offset), 0.0);
                            let [mx, _, mz] = mirror_dir([f64::from(nx), 0.0, f64::from(nz)], slot);
                            worst = worst.max((t - old_t).abs()).max((new_x - f64::from(x)).abs()).max((mx - f64::from(onx)).abs()).max((mz - f64::from(onz)).abs());
                        }
                    }
                }
            }
        }
        assert!(worst < 1e-6, "worst difference {worst}");
    }

    #[test]
    fn r4_4_spans_last_end_forced() {
        // roads-complete R2.5, R4.4
        assert_eq!(copy_span(0, 3), (0.0, 1.0 / 3.0));
        assert_eq!(copy_span(2, 3).1, 1.0);
    }

    #[test]
    fn r4_7_slot_table() {
        let sm: Vec<(f64, f64)> = Slot::ALL.iter().map(|s| (s.side(), s.mirror())).collect();
        assert_eq!(sm, [(1., 1.), (1., -1.), (1., 1.), (-1., -1.), (-1., -1.), (-1., 1.), (1., 1.), (-1., -1.)]);
        assert_eq!(mirror_dir([1.0, 2.0, 3.0], Slot::LeftTemplate), [-1.0, 2.0, -3.0]);
        assert_eq!(mirror_dir([1.0, 2.0, 3.0], Slot::RightTemplate), [1.0, 2.0, 3.0]);
    }

    #[test]
    fn r4_3_lateral_and_blend() {
        // roads-complete R4.3
        assert_eq!(lateral(2.0, Slot::RightTemplate, 1.0, 5.0, 0.5), 7.5);
        assert_eq!(lateral(2.0, Slot::LeftTemplate, 1.0, 5.0, 0.0), -7.0);
        assert_eq!(blend(1.0, 3.0, false, 0.5), 1.0);
        assert_eq!(blend(1.0, 3.0, true, 0.5), 2.0);
        assert_eq!(blend(1.0, 3.0, true, 1.0), 3.0);
    }

    #[test]
    fn r4_8_width_morph() {
        assert_eq!(width_morph(1.0, 1.0, 0.5), 1.0);
        assert_eq!(width_morph(0.0, 2.0, 0.5), 1.0);
        assert_eq!(width_morph(1.0, 2.0, 0.0), 1.0);
        assert_eq!(width_morph(1.0, 2.0, 1.0), 2.0);
        assert_eq!(width_morph(1.0, 2.0, 0.5), 1.5);
    }

    #[test]
    fn r5_6_r5_7_override_rules() {
        let o = |p, c| Over { position: p, count: c };
        assert_eq!(accept_overrides(&[o(-2, 5)], 10, false, false), [(0, 3)]);
        assert!(accept_overrides(&[o(-3, 3)], 10, false, false).is_empty());
        // Overlap with an accepted range drops the later entry; clipped to n.
        assert_eq!(accept_overrides(&[o(2, 4), o(4, 2), o(6, 10)], 8, false, false), [(2, 6), (6, 8)]);
        // Variant list: position 0 dropped with a hand-over.
        assert!(accept_overrides(&[o(0, 2)], 10, true, true).is_empty());
        assert_eq!(accept_overrides(&[o(0, 2)], 10, false, true), [(0, 2)]);
        assert_eq!(accept_overrides(&[o(0, 2)], 10, true, false), [(0, 2)]);
        assert_eq!(edge_override_slot(true, false), Slot::RightEdgeRight);
        assert_eq!(edge_override_slot(false, true), Slot::LeftEdgeLeft);
        assert_eq!(edge_override_slot(false, false), Slot::RightEdgeLeft);
    }

    #[test]
    fn r4_4_base_pass_skips() {
        assert!(!base_places(0, &[], true));
        assert!(base_places(1, &[], true));
        assert!(!base_places(3, &[(2, 5)], false));
        assert!(base_places(5, &[(2, 5)], false));
        assert_eq!(PASS_ORDER[0], "left_edge");
    }

    #[test]
    fn r4_8_part_width_factor_templates_handover_and_overrides_never_morph() {
        // roads-complete R4.8a items 1-2, R4.8b item 1, R4.8e item 1
        assert_eq!(part_width_factor(Slot::RightEdgeRight, false, 1.0, 2.0, 0.5), 1.5);
        assert_eq!(part_width_factor(Slot::RightEdgeRight, true, 1.0, 2.0, 0.5), 1.0);
        for s in [Slot::RightTemplate, Slot::LeftTemplate, Slot::RightHandover, Slot::LeftHandover] {
            assert_eq!(part_width_factor(s, false, 1.0, 2.0, 0.5), 1.0);
        }
        // No next def: w1 = 0, no morph.
        assert_eq!(part_width_factor(Slot::LeftEdgeLeft, false, 1.0, 0.0, 0.5), 1.0);
    }

    #[test]
    fn r4_8b_morph_table_four_rows() {
        // roads-complete R4.8b item 4 (A off, p 0), (A off, p != 0), (A on, p 0), (A on, p != 0)
        assert_eq!(morph_x(2.0, 1.5, false, 0, 4.0), 3.0);
        assert_eq!(morph_x(2.0, 1.5, false, 1, 4.0), 2.0);
        assert_eq!(morph_x(0.0001, 1.5, true, 0, 4.0), 0.0);
        assert_eq!(morph_x(3.0, 1.5, true, 0, 4.0), 1.5 * 4.0 - (4.0 - 3.0));
        assert_eq!(morph_x(3.0, 1.5, true, 1, 4.0), 3.0 + 0.5 * 4.0);
    }

    #[test]
    fn r4_8a_item_t_spans_the_item() {
        assert_eq!(item_t(0, 4, 0.0), 0.0);
        assert_eq!(item_t(2, 4, 0.5), 0.625);
        assert!((item_t(3, 4, 1.0) - 1.0).abs() < 1e-12);
    }

    #[test]
    fn r4_8e_edge_extent_is_min_and_max_x() {
        assert_eq!(edge_extent([0.5f32, -0.2, 1.8].into_iter()), Some((-0.2, 1.8)));
        assert_eq!(edge_extent(std::iter::empty()), None);
        assert_eq!(PIECE_FLAG_STUB, 0);
    }
}
