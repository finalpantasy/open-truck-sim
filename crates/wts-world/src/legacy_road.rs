//! Road surface of the old road looks: looks with no template model.
//!
//! The first road looks of ETS2 (`def/world/road_look.sii`, 32 of them; Britain
//! is built from them) carry no `template_right` model. They describe the
//! road in numbers instead, per side:
//!
//! - `road_offset`: half the gap between the two carriageways;
//! - `road_size_*`: width of the carriageway;
//! - `shoulder_size_*`: width of the shoulder beyond it;
//! - `tex0_*`/`tex1_*`, `shoulder_tex0_*`/`shoulder_tex1_*`: the u coordinates
//!   of the two edges of that strip in the road texture.
//!
//! The texture is the road item's `road_material` token, a `road_material_def`
//! in `def/world/road_material.sii` (`path`). Source: the game's own text
//! definitions, read at run time; the field meanings are the names' and the
//! wiki's "Map format" road item page.
//!
//! Built here: the surface from the center line out to the shoulder's edge
//! on each side, following the road's curve. Not built yet: the painted
//! lines (`center_line_*`, `inner_line_style`, `outer_line_style`), which the
//! game draws on top, and the kerb (`kerb` material). The texture's repeat
//! along the road is not measured: one repeat per [`V_METRES`].

use glam::DVec3;
use wts_formats::map::Node;
use wts_formats::sii::Unit;

use crate::build::{frame, Built, Side};

/// Metres of road one repeat of the texture covers (not measured).
const V_METRES: f64 = 10.0;
/// Metres between cross-sections along the road.
const STEP: f64 = 4.0;

fn num(look: &Unit, key: &str) -> Option<f64> {
    look.get(key).and_then(|v| v.trim().parse::<f64>().ok())
}

/// Whether `look` is an old look: no template model on either side and a carriageway width.
pub(crate) fn is_legacy(look: &Unit) -> bool {
    look.get("template_right").is_none() && look.get("template_left").is_none() && (num(look, "road_size_right").is_some() || num(look, "road_size_left").is_some())
}

/// Lays the surface of an old-look road between nodes `a` and `b` into `out`
/// with material `mat`. Returns the half width built on the right and left.
pub(crate) fn surface(a: &Node, b: &Node, length: f64, look: &Unit, mat: &str, out: &mut Built) -> [f32; 2] {
    let offset = num(look, "road_offset").unwrap_or(0.0).max(0.0);
    let rows = ((length / STEP).ceil() as usize).max(1);
    let mut half = [0.0f32; 2];
    for (k, (side, name)) in [(Side::Right, "right"), (Side::Left, "left")].into_iter().enumerate() {
        let size = num(look, &format!("road_size_{name}")).unwrap_or(0.0);
        if size <= 0.0 {
            continue;
        }
        let shoulder = num(look, &format!("shoulder_size_{name}")).unwrap_or(0.0).max(0.0);
        let (u0, u1) = (num(look, &format!("tex0_{name}")).unwrap_or(0.0), num(look, &format!("tex1_{name}")).unwrap_or(1.0));
        let (s0, s1) = (num(look, &format!("shoulder_tex0_{name}")).unwrap_or(u1), num(look, &format!("shoulder_tex1_{name}")).unwrap_or(u1));
        // (distance from the center line, u) across this side.
        let mut across = vec![(0.0, u0), (offset, u0), (offset + size, u1)];
        if shoulder > 0.0 {
            across.push((offset + size, s0));
            across.push((offset + size + shoulder, s1));
        }
        half[k] = (offset + size + shoulder) as f32;
        let sign = if side == Side::Right { 1.0 } else { -1.0 };
        let batch = out.batches.entry(mat.to_string()).or_default();
        let base = batch.pos.len() as u32;
        let cols = across.len() as u32;
        for r in 0..=rows {
            let t = r as f64 / rows as f64;
            let (p, right, up, _) = frame(a, b, t);
            for &(x, u) in &across {
                let w: DVec3 = p + right * (sign * x);
                batch.pos.push((w - out.anchor).as_vec3().to_array());
                batch.nrm.push(up.as_vec3().to_array());
                batch.uv.push([u as f32, (t * length / V_METRES) as f32]);
            }
        }
        for r in 0..rows as u32 {
            for c in 0..cols - 1 {
                let (i0, i1, i2, i3) = (base + r * cols + c, base + r * cols + c + 1, base + (r + 1) * cols + c, base + (r + 1) * cols + c + 1);
                // Up-facing on both sides of the road.
                if side == Side::Right {
                    batch.idx.extend_from_slice(&[i0, i1, i2, i2, i1, i3]);
                } else {
                    batch.idx.extend_from_slice(&[i0, i2, i1, i1, i2, i3]);
                }
            }
        }
    }
    half
}

#[allow(dead_code)]
pub(crate) mod build_order {

    // ---------------------------------------------------------------------------------------------------------------
    // Road item build order and acceptance (spec roads-complete 0.2 and R1; Status INCOMPLETE, settled rules only).
    // The counts themselves live in `road_rules`; this is the order of the stages and the rejection tests.
    // ---------------------------------------------------------------------------------------------------------------

    use crate::road_rules::{sample_count, too_long, FLAG_PER_5M};

    /// The nine build stages of a road item, in order (spec 0.2).
    #[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
    pub(crate) enum Stage {
        /// 1: validate and count (R1).
        Validate,
        /// 2: geometry at the piece samples (R2).
        Geometry,
        /// 3: right side, then left side material batches.
        SideBatches,
        /// 4: template models of both sides registered.
        TemplateModels,
        /// 5: centre material, then one more centre step that item flag bit 27 skips.
        Centre,
        /// 6: template data per material, then the template part batches.
        TemplateData,
        /// 7: side edges, segment data, terrain transitions, signs.
        SidesAndTerrain,
        /// 8: final materials, then instance clusters (cluster step skipped when build-state bit 19 is set).
        Instances,
        /// 9: each node marked once and handed to the world's node queue.
        Finish,
    }

    impl Stage {
        /// Every stage in build order.
        pub(crate) const ALL: [Stage; 9] = [Stage::Validate, Stage::Geometry, Stage::SideBatches, Stage::TemplateModels, Stage::Centre, Stage::TemplateData, Stage::SidesAndTerrain, Stage::Instances, Stage::Finish];

        /// Whether a failure here rejects the item (stages 1 and 2 only, spec 0.2).
        pub(crate) fn can_reject(self) -> bool {
            matches!(self, Stage::Validate | Stage::Geometry)
        }
    }

    /// Road item flag bit 10: rejections are silent (no log line); the item is still rejected (R1.1).
    pub(crate) const SILENT: u32 = 1 << 10;
    /// Road item flag bit 27: skips the second centre step of stage 5.
    pub(crate) const SKIP_CENTRE_STEP: u32 = 1 << 27;
    /// Build-state bit 19: stage 8 does not register instance clusters.
    pub(crate) const NO_INSTANCES: u32 = 1 << 19;

    /// Whether stage 5's second centre step runs (bit 27 skips it).
    pub(crate) fn centre_second_step(item_flags: u32) -> bool {
        item_flags & SKIP_CENTRE_STEP == 0
    }

    /// Whether stage 8 registers instance clusters.
    pub(crate) fn registers_clusters(build_state: u32) -> bool {
        build_state & NO_INSTANCES == 0
    }

    /// Why a road item is rejected, with the stock log text (R1.1, R1.4, R1.5).
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub(crate) enum Rejection {
        LengthExceeded,
        TooShort,
        QuadMismatch,
        MissingLook,
    }

    impl Rejection {
        /// The stock log line.
        pub(crate) fn text(self) -> &'static str {
            match self {
                Rejection::LengthExceeded => "Road item length exceeded",
                Rejection::TooShort => "Road item is too short!",
                Rejection::QuadMismatch => "Road terrain quad info mismatch detected! Try update the road item",
                Rejection::MissingLook => "Missing road look definition",
            }
        }
    }

    /// What stage 1 reads.
    #[derive(Clone, Copy, Debug)]
    pub(crate) struct Check {
        pub(crate) length: f32,
        pub(crate) item_flags: u32,
        /// The look is defined; `false` rejects ("Missing road look definition").
        pub(crate) look_found: bool,
        /// The look byte "no geometry": the item is accepted and builds nothing.
        pub(crate) no_geometry: bool,
        /// The look byte "allows short roads".
        pub(crate) short_ok: bool,
        pub(crate) has_template: bool,
        pub(crate) repeat: u32,
        /// The piece counts stored by the right and left side.
        pub(crate) stored: [u32; 2],
    }

    /// Outcome of stage 1.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub(crate) enum Verdict {
        /// Accepted and builds `n` samples.
        Build(u32),
        /// Accepted, builds nothing (look marked as having no geometry).
        Nothing,
        /// Rejected; `silent` when item flag bit 10 is set.
        Reject { why: Rejection, silent: bool },
        /// The result depends on the order of the acceptance tests, which the spec does not state (open question).
        OrderGap,
    }

    /// Stage 1: validate and count (R1.1 to R1.5). The spec lists the failures but not the order in which the engine
    /// tests them (GAP, question for the roads reader), so no order is chosen here: every test runs, and when the result
    /// would depend on the order (two failures at once, or a failure on an item whose look builds no geometry) the
    /// verdict is [`Verdict::OrderGap`]. A missing look is the one fixed point: the later tests read the look.
    pub(crate) fn validate(c: &Check) -> Verdict {
        let silent = c.item_flags & SILENT != 0;
        if !c.look_found {
            return Verdict::Reject { why: Rejection::MissingLook, silent };
        }
        let n = sample_count(c.length, c.item_flags, c.short_ok, c.has_template, c.repeat);
        let failed = [
            (too_long(c.length), Rejection::LengthExceeded),
            (n == 0, Rejection::TooShort),
            (c.stored[0] != c.stored[1] || c.stored[0] != n, Rejection::QuadMismatch),
        ];
        let mut fails = failed.iter().filter(|f| f.0).map(|f| f.1);
        match (fails.next(), fails.next(), c.no_geometry) {
            (None, _, true) => Verdict::Nothing,
            (None, _, false) => Verdict::Build(n),
            (Some(why), None, false) => Verdict::Reject { why, silent },
            _ => Verdict::OrderGap,
        }
    }

    /// R1.6: which sides take a hand-over at the item start. `prev_models` and `own_models` are the template model looks of
    /// the previous item (`None` when it is not a Road item or builds no geometry) and of this item, right then left;
    /// `samples` is the stored sample count S. n is 3 in per-5 m mode, else 1.
    pub(crate) fn handover(item_flags: u32, has_template: bool, prev_models: Option<[u64; 2]>, own_models: [u64; 2], samples: u32) -> [bool; 2] {
        let Some(prev) = prev_models else { return [false; 2] };
        if !has_template {
            return [false; 2];
        }
        let n = if item_flags & FLAG_PER_5M != 0 { 3 } else { 1 };
        [0, 1].map(|s| prev[s] != own_models[s] && samples > n)
    }

    // ---------------------------------------------------------------------------------------------------------------
    // Template placement rules (roads-complete R3, R4, R3.2, R3.3, R3.4, R4.3, R4.4, R4.7, R4.8, R5.1-R5.3, R5.6, R5.7), settled rules only.
    // O3 (overhang: clamp along to 0..1 until RD-3), O4 (overlay scheme: none drawn) and O13 stay open.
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

    /// R5.1 to R5.3: parts drawn = the variant's visible parts plus the item's own add parts, never collision parts.
    /// Overlay parts are not drawn (O4 interim).
    pub(crate) fn drawn_parts<'a>(variant_parts: &[&'a str], add_parts: &[&'a str], is_collision: impl Fn(&str) -> bool) -> Vec<&'a str> {
        let mut v: Vec<&str> = Vec::new();
        for p in variant_parts.iter().chain(add_parts) {
            if !is_collision(p) && !v.contains(p) {
                v.push(p);
            }
        }
        v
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
        fn r5_1_to_r5_3_drawn_parts() {
            // roads-complete R5.1, R5.2, R5.3
            let col = |p: &str| p.starts_with("coll");
            assert_eq!(drawn_parts(&["vis", "coll"], &["rmb", "coll_rmb", "vis"], col), ["vis", "rmb"]);
        }
    }

    #[cfg(test)]
    mod build_tests {
        use super::*;

        fn tmpl(len: f32, n: u32) -> Check {
            Check { length: len, item_flags: 0, look_found: true, no_geometry: false, short_ok: false, has_template: true, repeat: 1, stored: [n, n] }
        }

        #[test]
        fn r0_2_nine_stages_in_order() {
            assert_eq!(Stage::ALL.len(), 9);
            use Stage::*;
            assert_eq!(Stage::ALL, [Validate, Geometry, SideBatches, TemplateModels, Centre, TemplateData, SidesAndTerrain, Instances, Finish]);
            assert_eq!(Stage::ALL.iter().filter(|s| s.can_reject()).count(), 2);
            assert!(centre_second_step(0) && !centre_second_step(SKIP_CENTRE_STEP));
            assert!(registers_clusters(0) && !registers_clusters(NO_INSTANCES));
        }

        #[test]
        fn r1_3_template_copy_example() {
            // roads-complete R1.3
            // 65.60 m template look, repeat 1: five copies (Barstow dump).
            assert_eq!(validate(&tmpl(65.60, 5)), Verdict::Build(5));
            // 45 m gives 4, not 3.
            assert_eq!(validate(&tmpl(45.0, 4)), Verdict::Build(4));
            // Repeat 2: 40 m is u 3, one copy of two samples.
            let mut c = tmpl(40.0, 2);
            c.repeat = 2;
            assert_eq!(validate(&c), Verdict::Build(2));
        }

        #[test]
        fn r1_3_copies_at_repeat_2() {
            // 100 m at repeat 2: u = 7, three copies of two samples; 40 m: one copy.
            assert_eq!(crate::road_rules::template_copies(100.0, 2), 3);
            assert_eq!(crate::road_rules::template_copies(40.0, 2), 1);
            let mut c = tmpl(100.0, 6);
            c.repeat = 2;
            assert_eq!(validate(&c), Verdict::Build(6));
        }

        #[test]
        fn r1_1_length_cap_and_silent_bit() {
            // roads-complete R1.1
            assert_eq!(validate(&tmpl(1000.5, 67)), Verdict::Reject { why: Rejection::LengthExceeded, silent: false });
            let mut c = tmpl(1000.5, 67);
            c.item_flags = SILENT;
            assert_eq!(validate(&c), Verdict::Reject { why: Rejection::LengthExceeded, silent: true });
            assert_eq!(validate(&tmpl(1000.0, 67)), Verdict::Build(67));
        }

        #[test]
        fn r1_4_too_short() {
            // roads-complete R1.4
            let mut c = tmpl(3.74, 0);
            c.has_template = false;
            assert_eq!(validate(&c), Verdict::Reject { why: Rejection::TooShort, silent: false });
            c.short_ok = true;
            c.stored = [1, 1];
            assert_eq!(validate(&c), Verdict::Build(1));
            c.length = 0.0;
            c.stored = [0, 0];
            assert_eq!(validate(&c), Verdict::Reject { why: Rejection::TooShort, silent: false });
        }

        #[test]
        fn r1_2_modes() {
            // roads-complete R1.2
            let mut c = tmpl(0.39, 0);
            c.has_template = false;
            c.item_flags = crate::road_rules::FLAG_PER_METRE;
            assert!(matches!(validate(&c), Verdict::Reject { why: Rejection::TooShort, .. }));
            c.length = 0.4;
            c.stored = [1, 1];
            assert_eq!(validate(&c), Verdict::Build(1));
            c.item_flags = FLAG_PER_5M;
            c.length = 1.24;
            c.stored = [0, 0]; // only the length gate fails; [1, 1] would also fail R1.5 and give OrderGap
            assert!(matches!(validate(&c), Verdict::Reject { why: Rejection::TooShort, .. }));
            c.length = 10.0;
            c.stored = [2, 2];
            assert_eq!(validate(&c), Verdict::Build(2));
        }

        #[test]
        fn r1_5_agreement_look_and_no_geometry() {
            assert_eq!(validate(&tmpl(65.60, 4)), Verdict::Reject { why: Rejection::QuadMismatch, silent: false });
            let mut c = tmpl(65.60, 5);
            c.stored = [5, 4];
            assert!(matches!(validate(&c), Verdict::Reject { why: Rejection::QuadMismatch, .. }));
            c.stored = [5, 5];
            c.no_geometry = true;
            assert_eq!(validate(&c), Verdict::Nothing);
            // A failure on a no-geometry look depends on the open test order: no verdict is invented.
            c.length = 1000.5;
            assert_eq!(validate(&c), Verdict::OrderGap);
            c.length = 65.60;
            c.look_found = false;
            assert!(matches!(validate(&c), Verdict::Reject { why: Rejection::MissingLook, .. }));
            assert_eq!(Rejection::MissingLook.text(), "Missing road look definition");
        }

        #[test]
        fn r1_6_handover() {
            // Item B with 5 copies after item A (different model look): both sides hand over.
            assert_eq!(handover(0, true, Some([1, 2]), [3, 4], 5), [true, true]);
            // Only the right differs.
            assert_eq!(handover(0, true, Some([1, 2]), [3, 2], 5), [true, false]);
            // One sample (S = 1): no hand-over.
            assert_eq!(handover(0, true, Some([1, 2]), [3, 4], 1), [false, false]);
            // Per-5 m mode needs S > 3.
            assert_eq!(handover(FLAG_PER_5M, true, Some([1, 2]), [3, 4], 3), [false, false]);
            assert_eq!(handover(FLAG_PER_5M, true, Some([1, 2]), [3, 4], 6), [true, true]);
            // No previous road item, or no template look here.
            assert_eq!(handover(0, true, None, [3, 4], 5), [false, false]);
            assert_eq!(handover(0, false, Some([1, 2]), [3, 4], 5), [false, false]);
        }
    }
}
