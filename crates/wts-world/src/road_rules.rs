//! Settled road-building rules as pure functions (specs `road-node-roll.md` sections 3 and 6, `roads-complete.md`
//! R1 to R2, `road-template-joins.md` correction 2026-12-10, `road-template-parts.md` sections 6 and 10). Each has an
//! oracle table under `tests/data/` that the tests below run row by row.
//!
//! Open rules are not here: overlay parts (O4, RL-2), the legacy surface and its lines (O-RL1, RL-1), overhanging
//! template parts (O3, RD-3), collision on banked roads (O6, RD-1).

use glam::{DQuat, DVec3};
use wts_formats::sii::Unit;

/// Road item flag value that selects the per-metre piece count (road-node-roll 7.1).
pub const FLAG_PER_METRE: u32 = 2;
/// Road item flag value (bit 24) that selects the per-5 m piece count and the x3 sample count.
pub const FLAG_PER_5M: u32 = 1 << 24;
/// Longest road item the builder accepts, metres (roads-complete R1.1).
pub const MAX_LENGTH: f32 = 1000.0;

/// The engine's Euler split of a node quaternion (w, x, y, z; not normalized): yaw about Y, then pitch about X, then
/// roll about Z, in radians (spec road-node-roll 3.1; roads-complete R2.1). Roll is 0 when `|pitch| >= 1.569051`.
pub fn node_euler(q: [f32; 4]) -> [f64; 3] {
    let [w, x, y, z] = q.map(f64::from);
    let r10 = 2.0 * (x * y + w * z);
    let r11 = 1.0 - 2.0 * (x * x + z * z);
    let r12 = 2.0 * (y * z - w * x);
    let r02 = 2.0 * (x * z + w * y);
    let r22 = 1.0 - 2.0 * (x * x + y * y);
    let pitch = (-r12).clamp(-1.0, 1.0).asin();
    let yaw = r02.atan2(r22);
    let roll = if pitch.abs() >= 1.569_051 { 0.0 } else { r10.atan2(r11) };
    [yaw, pitch, roll]
}

/// Whether the item passes the too-short gate of its mode (R1.2): per-metre L >= 0.4, per-5 m L >= 1.25, otherwise
/// L >= 3.75 unless the look allows short roads (`short_ok`, the look byte). Oracle: with short roads allowed the plain
/// count is still `ceil(L * 0.06666667)` (7 at 100 m), not 1 as the spec text reads; L = 0 gives 0.
pub fn passes_length_gate(len: f32, item_flags: u32, short_ok: bool) -> bool {
    if item_flags & FLAG_PER_METRE != 0 {
        len >= 0.4
    } else if item_flags & FLAG_PER_5M != 0 {
        len >= 1.25
    } else {
        short_ok || len >= 3.75
    }
}

/// Base piece count of a road item of length `len` (roads-complete R1.2): 0 means "too short", the item is rejected.
pub fn base_count(len: f32, item_flags: u32, short_ok: bool) -> u32 {
    if !passes_length_gate(len, item_flags, short_ok) {
        0
    } else if item_flags & FLAG_PER_METRE != 0 {
        len.ceil() as u32
    } else if item_flags & FLAG_PER_5M != 0 {
        (len * 0.2).ceil() as u32
    } else {
        (len * 0.066_666_67_f32).ceil() as u32
    }
}

/// Template copies on an item (R1.3): `max(1, u div repeat)` with `u = ceil(len * 0.06666667)` in single precision.
/// L = 45 m gives u = 4, not 3.
// The constant 0.06666667 (1/15, single precision) is read from the code (roads-complete A3-1), not fitted.
pub fn template_copies(len: f32, repeat: u32) -> u32 {
    let u = (len * 0.066_666_67_f32).ceil() as u32;
    (u / repeat.max(1)).max(1)
}

/// Sample count n of an item (R1.3, road-node-roll 7.1): the mode count, or with a template look
/// `max(1, u div R) * R` (times 3 in per-5 m mode). 0 rejects the item. The 1000 m cap is [`too_long`].
pub fn sample_count(len: f32, item_flags: u32, short_ok: bool, has_template: bool, repeat: u32) -> u32 {
    if !has_template {
        return base_count(len, item_flags, short_ok);
    }
    if !passes_length_gate(len, item_flags, short_ok) {
        return 0;
    }
    let r = repeat.max(1);
    template_copies(len, r) * r * if item_flags & FLAG_PER_5M != 0 { 3 } else { 1 }
}

/// Whether the builder rejects the item for its length ("Road item length exceeded").
pub fn too_long(len: f32) -> bool {
    len > MAX_LENGTH
}

/// A road curve with the two node rolls (road-node-roll 3.2; roads-complete R2.2, R2.3, R2.4, R2.6: curve, roll blend, frame, no cap on the roll): cubic through `p0`, `p0 + f0 L/3`, `p1 - f1 L/3`, `p1`
/// with `L` the item's stored length, and roll blended by smoothstep on the angle.
#[derive(Clone, Copy, Debug)]
pub struct RoadCurve {
    pub p0: DVec3,
    pub p1: DVec3,
    /// Control point offsets already scaled by `L / 3`.
    pub t0: DVec3,
    pub t1: DVec3,
    pub r0: f64,
    pub r1: f64,
}

impl RoadCurve {
    /// `f0`, `f1` are the node forward axes (unit), `len` the stored item length; zero length gives the chord.
    pub fn new(p0: DVec3, f0: DVec3, r0: f64, p1: DVec3, f1: DVec3, r1: f64, len: f64) -> Self {
        let k = len / 3.0;
        RoadCurve { p0, p1, t0: f0 * k, t1: f1 * k, r0, r1 }
    }

    /// Point and tangent at `t`; `t` is not clamped.
    pub fn at(&self, t: f64) -> (DVec3, DVec3) {
        let (a, b, c, d) = (self.p0, self.p0 + self.t0, self.p1 - self.t1, self.p1);
        let u = 1.0 - t;
        let p = a * (u * u * u) + b * (3.0 * u * u * t) + c * (3.0 * u * t * t) + d * (t * t * t);
        let tan = (b - a) * (3.0 * u * u) + (c - b) * (6.0 * u * t) + (d - c) * (3.0 * t * t);
        (p, tan)
    }

    /// Roll at `t`: `r0 + (r1 - r0) (3t^2 - 2t^3)`, no clamp.
    pub fn roll(&self, t: f64) -> f64 {
        self.r0 + (self.r1 - self.r0) * (t * t * (3.0 - 2.0 * t))
    }

    /// A point `d` metres along the rolled right axis and `h` metres up world Y from the centre at `t`
    /// (3.2, 3.3, 6.4): `d cos(roll)` out horizontally and `d sin(roll) cos(pitch)` up.
    pub fn place(&self, t: f64, d: f64, h: f64) -> DVec3 {
        let (p, tan) = self.at(t);
        let flat = DVec3::new(tan.x, 0.0, tan.z).try_normalize().unwrap_or(DVec3::NEG_Z);
        let right = DVec3::new(-flat.z, 0.0, flat.x);
        // road-node-roll 3.2: X(t) = cos(roll) H + sin(roll) U0, U0 = H x unit tangent
        let up0 = tan.try_normalize().and_then(|n| right.cross(n).try_normalize()).unwrap_or(DVec3::Y);
        let (s, c) = self.roll(t).sin_cos();
        p + (right * c + up0 * s) * d + DVec3::Y * h
    }

    /// Turn of an object placed at lateral offset `d` (6.5): heading of the tangent only, no pitch and no roll;
    /// turned round when `d <= 0`, and once more when `flip`. Heading 0 faces -Z.
    pub fn object_turn(&self, t: f64, d: f64, flip: bool) -> DQuat {
        let (_, tan) = self.at(t);
        let flat = DVec3::new(tan.x, 0.0, tan.z).try_normalize().unwrap_or(DVec3::NEG_Z);
        let back = (d <= 0.0) != flip;
        let dir = if back { -flat } else { flat };
        DQuat::from_rotation_y((-dir.x).atan2(-dir.z))
    }
}

/// Whether the item builds its centre strip: only when the look's `road_offset` is greater than 0 (roads-complete
/// R1/R5; road-template-parts section 6).
pub fn builds_centre_strip(road_offset: f32) -> bool {
    road_offset > 0.0
}

/// The only fields the road item builder reads from a look (road-template-parts section 10); `center_line_*`,
/// `inner_line_style` and `outer_line_style` draw nothing.
#[derive(Clone, Debug, PartialEq)]
pub struct LookFields {
    pub invisible: bool,
    pub template_repeat: u32,
    pub road_offset: f32,
    pub template_right: Option<String>,
    pub template_left: Option<String>,
}

impl LookFields {
    pub fn read(look: &Unit) -> Self {
        let name = |k: &str| look.get(k).map(|s| s.trim().trim_matches('"').to_string()).filter(|s| !s.is_empty());
        LookFields {
            invisible: look.get("invisible").is_some_and(|v| matches!(v.trim(), "true" | "1")),
            template_repeat: look.get("template_repeat").and_then(|s| s.trim().parse::<u32>().ok()).filter(|r| *r >= 1).unwrap_or(1),
            road_offset: look.get("road_offset").and_then(|s| s.trim().parse::<f32>().ok()).unwrap_or(0.0),
            template_right: name("template_right"),
            template_left: name("template_left"),
        }
    }

    pub fn has_template(&self) -> bool {
        self.template_right.is_some() || self.template_left.is_some()
    }
}

/// Result of the load-time lane-offset check of one side (road-template-parts section 6).
#[derive(Clone, Debug, PartialEq)]
pub struct LaneCheck {
    pub ok: bool,
    /// Lane index (from 0) that rejected the look.
    pub rejected: Option<usize>,
    /// Lane indexes `i` (from 0) whose position is below the previous lane's, a warning only.
    pub warned: Vec<usize>,
}

/// Walks `offsets` (x of each lane offset) from lane 0: `x_i = road_offset + 4.5 i + off_i`.
pub fn lane_check(road_offset: f32, offsets: &[f32]) -> LaneCheck {
    let mut warned = Vec::new();
    let mut prev = 0.0f32;
    for (i, off) in offsets.iter().enumerate() {
        let x = road_offset + 4.5 * i as f32 + off;
        if x <= -2.25 {
            return LaneCheck { ok: false, rejected: Some(i), warned };
        }
        if i > 0 && x < prev.max(0.0) {
            warned.push(i);
        }
        prev = x;
    }
    LaneCheck { ok: true, rejected: None, warned }
}

/// Road parameter of sample `i` of `n` (roads-complete R2.5): `t = i / n`, the last step forced to exactly 1. `t` is the
/// Bezier parameter, not arc length.
pub fn sample_t(i: u32, n: u32) -> f64 {
    if n == 0 || i >= n { 1.0 } else { f64::from(i) / f64::from(n) }
}

/// Def key of the edge part's variant (roads-complete R4.8d item 1): road item flag bit 24 (per-5 m piece mode, R1.2)
/// selects `variant_5`, every other road `variant_15`. No `road_edge` key or look value changes the choice.
/// Stubs, open until RUN ROAD-R48e: the per-piece flag p and the slot value E of R4.8b item 4 (R4.8d items 2 and 3).
pub fn edge_variant_key(item_flags: u32) -> &'static str {
    if item_flags & FLAG_PER_5M != 0 { "variant_5" } else { "variant_15" }
}

/// Whether one side of an item takes a hand-over from the item before its start node (roads-complete R1.6). Once per
/// side: the previous item is a Road item, this item has a template look (either side), the neighbour's look builds
/// geometry, the template model looks differ (the `.pmd` look names of `right_tmpl_look` / `left_tmpl_look`, not the
/// variants) and the stored sample count (R1.5) exceeds n (3 in per-5 m mode, bit 24, else 1).
pub fn side_takes_handover(prev_is_road: bool, has_template: bool, prev_builds_geometry: bool, prev_model_look: u64, own_model_look: u64, item_flags: u32, stored_samples: u32) -> bool {
    let n = if item_flags & FLAG_PER_5M != 0 { 3 } else { 1 };
    prev_is_road && has_template && prev_builds_geometry && prev_model_look != own_model_look && stored_samples > n
}
