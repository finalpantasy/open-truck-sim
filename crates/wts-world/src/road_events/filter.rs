//! Candidate list (spec section 3, R15 to R21) and the road filter with placement modes (section 4,
//! R22 to R42).
//!
//! The filter reads the road through [`RoadItem`], so the caller supplies the map facts our parser
//! may not carry yet (road item flag words, road look lane layout, lane curves). Open: roadevt-H
//! (map-file meaning of the flag bits), roadevt-F (unit of the curvature compared in R38).

use super::data::RoadEventDef;
use super::Rng32;

/// First flag word of a road item (R22, R23, R27).
pub const F1_LEFT_HAND: u32 = 1 << 15;
pub const F1_SECRET: u32 = 1 << 16;
pub const F1_WITHOUT_AI: u32 = 1 << 22;
pub const F1_NOT_IN_UI_MAP: u32 = 1 << 25;
/// Second flag word (R19, R24, R38).
pub const F2_CENTER_BLOCKED: u32 = 1 << 4;
/// `tunnel_forbidden` pairs with this bit (R19).
pub const F2_TUNNEL: u32 = 1 << 16;
pub const F2_SHOULDER_BLOCKED_A: u32 = 1 << 22;
pub const F2_SHOULDER_BLOCKED_B: u32 = 1 << 23;
/// `bridge_forbidden` pairs with this bit (R19).
pub const F2_BRIDGE: u32 = 1 << 29;

/// Curvature limit of the centerline displacement test (R38); unit open: roadevt-F.
pub const CENTERLINE_MAX_CURVATURE: f32 = 0.015;
/// Slack taken off the half length and added to the curve limits (R35, R39).
pub const EPS: f32 = 0.00001;

/// Side of the road item: 1 = forward along the item, 0 = backward.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Placement {
    pub offset: f32,
    pub lane: u32,
    pub forward: bool,
}

impl Placement {
    /// The mirrored placement of a mirror event (R41).
    pub fn mirrored(self) -> Placement {
        Placement { offset: -self.offset, lane: self.lane, forward: !self.forward }
    }
}

/// Placement modes (spec 4).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Mode {
    /// 0: one random try (the roll).
    Random,
    /// 1 and 2 forward only (1 logs the reason), 3 and 4 backward only.
    Forward { log: bool },
    Backward { log: bool },
    /// 5: every placement, forward then backward.
    Enumerate,
    /// 6: verify a given placement.
    Verify(Placement),
    /// 7: verify the mirrored half of a mirror event.
    VerifyMirror(Placement),
}

/// Why a direction was rejected; the strings are the game's log texts where the spec gives them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reject {
    ItemFlags,
    HeightOffsetConflict,
    NeighborRoadLookConflict,
    ShoulderBlocked,
    DirectionNotAllowed,
    RoadLook,
    Handedness,
    MaxBelowMinLength,
    ShoulderTooNarrow,
    ShoulderTooWide,
    NoLanes,
    LaneCount,
    TrafficBlockSingleLane,
    NoAllowedLane,
    Semaphore,
    LaneType,
    TooShort,
    NotEnoughMiddleSpace,
    MiddleNotPositive,
    NotEnoughSpaceForTrafficBlock,
    CenterBlocked,
    OppositeLanes,
    NotEnoughSpaceForCenterlane,
    CurvatureAround,
    CurvatureCheck,
    /// A curve limit array is shorter than `layer_cutscenes` (a load bug).
    LayerCurveArrays,
    NotEnoughSpaceForSignage,
    MirrorNotAllowed,
}

/// What the filter needs to know about one road item. `dir` is `true` for forward.
pub trait RoadItem {
    fn flags1(&self) -> u32;
    fn flags2(&self) -> u32;
    /// Country token of the item.
    fn country(&self) -> &str;
    fn has_area_tag(&self, tag: &str) -> bool;
    /// The two height-offset values (R23).
    fn height_offsets(&self) -> [f32; 2];
    fn road_look(&self) -> &str;
    /// Look of the road item joined at the first node, when there is one (R23).
    fn neighbor_road_look(&self) -> Option<&str>;
    /// Length of the item (R36).
    fn item_length(&self) -> f32;
    /// Shoulder blocked on the side of `forward` (R24). Which of the two bits is which side is
    /// open: roadevt-H. [`shoulder_blocked_from_bits`] is the rule on top of the bits.
    fn shoulder_blocked(&self, forward: bool) -> bool;
    /// Road look shoulder width on that side (R29).
    fn shoulder_width(&self, forward: bool) -> f32;
    /// Width of the edge model on that side (R29); counted only when the side is not blocked.
    fn edge_width(&self, forward: bool) -> f32;
    /// Lanes in the direction (R30).
    fn lane_count(&self, forward: bool) -> u32;
    /// One-sided road look whose side setting disagrees with the item's handedness: lane order is
    /// swapped (R31).
    fn lane_order_swapped(&self, forward: bool) -> bool;
    /// First lane offset of the side of the road look (R32); an empty list returns 0.0 (passes).
    fn first_lane_offset(&self, forward: bool) -> f32;
    fn lane_types(&self, forward: bool, lane: u32) -> Vec<String>;
    /// Length of the lane curve on the item (R35).
    fn lane_length(&self, forward: bool, lane: u32) -> f32;
    /// Point at `at` m along the lane (may lie before 0 or past the item) reachable through road items
    /// with unblocked shoulders and valid for AI (R37, R40).
    fn lane_reachable(&self, forward: bool, lane: u32, at: f32) -> bool;
    /// Point on lane 1: road continues, AI valid, center not blocked (R38).
    fn center_reachable(&self, forward: bool, at: f32) -> bool;
    /// Absolute curvature of lane 1 at `at` (R38).
    fn lane1_curvature(&self, forward: bool, at: f32) -> f32;
    /// Cosine of the angle between the lane headings at `a` and `b` (R39).
    fn heading_cos(&self, forward: bool, lane: u32, a: f32, b: f32) -> f32;
}

/// R24 shoulder-blocked test (spec 11c item 9, oracle `ocv-rev2-sh-blocked`, 576 rows). `flags1` and `flags2` are
/// the item's flag words, `lanes` the road look's two lane-count fields, `one_sided` its setting (0 to 3),
/// `forward` the event direction. Bit 22 of the second word is the left shoulder, bit 23 the right.
/// - Neither bit set: not blocked. Total lane count below 2: blocked.
/// - Setting 0: the side is direction xor left-hand traffic (forward = right on right-hand traffic).
/// - Both counts above 0: setting 1 = forward right, 2 = forward left, 3 = like setting 0.
/// - Either count 0: settings 1 and 2 are ignored (handedness decides); setting 3 = forward left,
///   whatever the handedness.
pub fn shoulder_blocked_from_bits(flags1: u32, flags2: u32, lanes: [u32; 2], one_sided: u32, forward: bool) -> bool {
    if flags2 & (F2_SHOULDER_BLOCKED_A | F2_SHOULDER_BLOCKED_B) == 0 {
        return false;
    }
    if lanes[0] + lanes[1] < 2 {
        return true;
    }
    let left_hand = flags1 & F1_LEFT_HAND != 0;
    let both_counts = lanes[0] > 0 && lanes[1] > 0;
    let forward_is_right = if both_counts {
        match one_sided {
            1 => true,
            2 => false,
            _ => !left_hand,
        }
    } else if one_sided == 3 {
        false
    } else {
        !left_hand
    };
    let right = forward == forward_is_right;
    flags2 & if right { F2_SHOULDER_BLOCKED_B } else { F2_SHOULDER_BLOCKED_A } != 0
}

/// One entry of the candidate list (R21).
#[derive(Clone, Debug, PartialEq)]
pub struct Candidate {
    pub def: usize,
    pub placement: Placement,
    /// Running total after adding this definition's weight.
    pub cumulative: f32,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Candidates {
    pub list: Vec<Candidate>,
    pub total: f32,
}

impl Candidates {
    /// R13 and R21: the first entry whose cumulative weight is >= `r2` (already scaled by total).
    pub fn pick(&self, r2: f32) -> Option<&Candidate> {
        self.list.iter().find(|c| c.cumulative >= r2)
    }
}

/// R17: time window on world minutes mod 1440.
pub fn time_window_passes(min: u32, max: u32, t: u32) -> bool {
    if min < max {
        min <= t && t <= max
    } else {
        t >= min || t <= max
    }
}

/// R15 to R19 without the road filter: the part of the candidate test that needs no road geometry.
pub fn def_passes_static(def: &RoadEventDef, set: u32, minute: u32, country: &str, flags2: u32, area_ok: impl Fn(&str) -> bool) -> bool {
    def.set_idx == set
        && (def.countries.is_empty() || def.countries.iter().any(|c| c == country))
        && !def.excluded_countries.iter().any(|c| c == country)
        && time_window_passes(def.min_time_constraint, def.max_time_constraint, minute % 1440)
        && def.area_tag.as_deref().is_none_or(area_ok)
        && !(def.bridge_forbidden && flags2 & F2_BRIDGE != 0)
        && !(def.tunnel_forbidden && flags2 & F2_TUNNEL != 0)
}

/// R15 to R21 with a placement finder for R20 (the road filter in the roll; any stub in tests).
pub fn build_candidates(
    defs: &[RoadEventDef],
    set: u32,
    minute: u32,
    country: &str,
    flags2: u32,
    area_ok: &dyn Fn(&str) -> bool,
    placer: &mut dyn FnMut(&RoadEventDef) -> Option<Placement>,
) -> Candidates {
    let mut out = Candidates::default();
    for (i, d) in defs.iter().enumerate() {
        if !def_passes_static(d, set, minute, country, flags2, area_ok) {
            continue;
        }
        let Some(p) = placer(d) else { continue };
        out.total += d.weight;
        out.list.push(Candidate { def: i, placement: p, cumulative: out.total });
    }
    out
}

/// The candidate list of one road item with the real filter in mode 0 (R12, R20).
pub fn candidates_for_item(defs: &[RoadEventDef], set: u32, minute: u32, item: &dyn RoadItem, rng: &mut dyn Rng32) -> Candidates {
    build_candidates(
        defs,
        set,
        minute,
        item.country(),
        item.flags2(),
        &|t| item.has_area_tag(t),
        &mut |d| {
            let mut v = Vec::new();
            filter(d, item, Mode::Random, rng, &mut v, &mut |_| {});
            v.into_iter().next()
        },
    )
}

fn unit_rand(v: u32) -> f32 {
    (v >> 9) as f32 * (1.0 / 8_388_608.0)
}

/// Uniform in [0, 1) the way R9 and R13 convert a draw.
pub fn uniform(v: u32) -> f32 {
    unit_rand(v)
}

/// Index in 0..count from one draw: floor(value x count / 2^32) (R33, R45).
pub fn index_from(v: u32, count: usize) -> usize {
    ((v as u64 * count as u64) >> 32) as usize
}

/// The road filter: appends the placements found to `out` (modes 0 to 4 keep the first). Every
/// rejected direction reports its reason to `log`. Returns whether anything was found.
pub fn filter(
    def: &RoadEventDef,
    item: &dyn RoadItem,
    mode: Mode,
    rng: &mut dyn Rng32,
    out: &mut Vec<Placement>,
    log: &mut dyn FnMut(Reject),
) -> bool {
    let before = out.len();
    let dirs: Vec<bool> = match mode {
        Mode::Random => {
            let first = rng.next_u32() >> 31 == 1;
            vec![first, !first]
        }
        Mode::Forward { .. } => vec![true],
        Mode::Backward { .. } => vec![false],
        Mode::Enumerate => vec![true, false],
        Mode::Verify(p) | Mode::VerifyMirror(p) => vec![p.forward],
    };
    for fwd in dirs {
        match direction(def, item, mode, fwd, rng, out) {
            Ok(()) => {}
            Err(r) => log(r),
        }
        if out.len() > before && !matches!(mode, Mode::Enumerate) {
            break;
        }
    }
    out.len() > before
}

fn direction(def: &RoadEventDef, item: &dyn RoadItem, mode: Mode, fwd: bool, rng: &mut dyn Rng32, out: &mut Vec<Placement>) -> Result<(), Reject> {
    let f1 = item.flags1();
    // R22
    if f1 & (F1_NOT_IN_UI_MAP | F1_WITHOUT_AI | F1_SECRET) != 0 {
        return Err(Reject::ItemFlags);
    }
    // R23
    if !def.allowed_road_looks.is_empty() {
        if item.height_offsets().iter().any(|h| *h != 0.0) {
            return Err(Reject::HeightOffsetConflict);
        }
        if item.neighbor_road_look().is_some_and(|n| n != item.road_look()) {
            return Err(Reject::NeighborRoadLookConflict);
        }
    }
    // R24
    if item.shoulder_blocked(fwd) {
        return Err(Reject::ShoulderBlocked);
    }
    // R25
    if (fwd && !def.forward_allowed) || (!fwd && !def.backward_allowed) {
        return Err(Reject::DirectionNotAllowed);
    }
    // R26
    let look = item.road_look();
    if (!def.allowed_road_looks.is_empty() && !def.allowed_road_looks.iter().any(|l| l == look))
        || def.excluded_road_looks.iter().any(|l| l == look)
    {
        return Err(Reject::RoadLook);
    }
    // R27
    if def.left_hand_traffic != (f1 & F1_LEFT_HAND != 0) {
        return Err(Reject::Handedness);
    }
    // R28
    if def.max_length < def.min_length {
        return Err(Reject::MaxBelowMinLength);
    }
    // R29
    let edge = if item.shoulder_blocked(fwd) { 0.0 } else { item.edge_width(fwd) };
    let space = item.shoulder_width(fwd) + edge;
    if space < def.min_shoulder_space {
        return Err(Reject::ShoulderTooNarrow);
    }
    if space > def.max_shoulder_space {
        return Err(Reject::ShoulderTooWide);
    }
    // R30
    let n = item.lane_count(fwd);
    if n == 0 {
        return Err(Reject::NoLanes);
    }
    // R31, R32
    let mut lanes: Vec<u32> = Vec::new();
    if def.semaphore_profile_1x1.is_none() {
        if !def.allowed_lanes_count.is_empty() && !def.allowed_lanes_count.contains(&n) {
            return Err(Reject::LaneCount);
        }
        if def.traffic_block && n <= 1 {
            return Err(Reject::TrafficBlockSingleLane);
        }
        if n == 1 {
            if def.inner_lane_allowed || def.outer_lane_allowed {
                lanes.push(1);
            }
        } else {
            let swapped = item.lane_order_swapped(fwd);
            let (first_ok, last_ok) = if swapped {
                (def.outer_lane_allowed, def.inner_lane_allowed)
            } else {
                (def.inner_lane_allowed, def.outer_lane_allowed)
            };
            for l in 1..=n {
                let ok = if l == 1 {
                    first_ok
                } else if l == n {
                    last_ok
                } else {
                    def.center_lane_allowed
                };
                if ok {
                    lanes.push(l);
                }
            }
        }
        if lanes.is_empty() {
            return Err(Reject::NoAllowedLane);
        }
    } else {
        if n != 1
            || item.lane_count(!fwd) != 1
            || item.first_lane_offset(fwd).abs() > 0.1
            || item.first_lane_offset(!fwd).abs() > 0.1
        {
            return Err(Reject::Semaphore);
        }
        lanes.push(1);
    }
    // R33
    match mode {
        Mode::Verify(p) | Mode::VerifyMirror(p) => {
            // Only the placement's lane, and only when it is in the allowed list; otherwise no
            // placement and no log line (spec 11c item 7). No random value is drawn.
            if !lanes.contains(&p.lane) {
                return Ok(());
            }
            lanes = vec![p.lane];
        }
        Mode::Enumerate => {}
        _ => {
            if lanes.len() >= 2 {
                let c = lanes.len();
                for _ in 0..c / 2 {
                    let a = index_from(rng.next_u32(), c);
                    let b = index_from(rng.next_u32(), c);
                    lanes.swap(a, b);
                }
            }
        }
    }
    let mut last = Reject::NoAllowedLane;
    let before = out.len();
    for lane in lanes {
        match lane_checks(def, item, mode, fwd, lane, rng, out) {
            Ok(()) => {}
            Err(r) => last = r,
        }
        if out.len() > before && !matches!(mode, Mode::Enumerate) {
            return Ok(());
        }
    }
    if out.len() > before {
        Ok(())
    } else {
        Err(last)
    }
}

fn lane_checks(
    def: &RoadEventDef,
    item: &dyn RoadItem,
    mode: Mode,
    fwd: bool,
    lane: u32,
    rng: &mut dyn Rng32,
    out: &mut Vec<Placement>,
) -> Result<(), Reject> {
    // R34
    let types = item.lane_types(fwd, lane);
    if types.iter().any(|t| def.excluded_lane_types.contains(t))
        || (!def.allowed_lane_types.is_empty() && !types.iter().any(|t| def.allowed_lane_types.contains(t)))
    {
        return Err(Reject::LaneType);
    }
    // R35
    let l = item.lane_length(fwd, lane);
    let g = Geometry::new(def, l).ok_or(Reject::TooShort)?;
    let g = g.with_step(def, l)?;
    let offsets: Vec<f32> = match mode {
        Mode::Random => {
            let sign = if rng.next_u32() < 1 << 31 { -1.0 } else { 1.0 };
            let mag = index_from(rng.next_u32(), g.half.trunc() as usize + 1);
            vec![sign * mag as f32]
        }
        Mode::Forward { .. } | Mode::Backward { .. } => vec![0.0],
        Mode::Enumerate => {
            let mut v = Vec::new();
            // Step 0 would never finish the loop (spec edge case): only the centered offset then.
            if def.layer_step > 0.0 {
                let mut f = g.half;
                while f > 0.0 {
                    v.push(f);
                    v.push(-f);
                    f -= def.layer_step;
                }
            }
            v.push(0.0);
            v
        }
        Mode::Verify(p) | Mode::VerifyMirror(p) => vec![p.offset],
    };
    let mut last = Reject::TooShort;
    for offset in offsets {
        match offset_checks(def, item, mode, fwd, lane, &g, offset, rng) {
            Ok(()) => out.push(Placement { offset, lane, forward: fwd }),
            Err(r) => last = r,
        }
        if !out.is_empty() && !matches!(mode, Mode::Enumerate) {
            break;
        }
    }
    let _ = last;
    if matches!(mode, Mode::Enumerate) || !out.is_empty() {
        Ok(())
    } else {
        Err(last)
    }
}

/// Lane geometry of R35 and R43.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Geometry {
    pub length: f32,
    pub half: f32,
    pub s_l: f32,
    pub s_r: f32,
    pub e_l: f32,
    pub e_r: f32,
}

impl Geometry {
    /// First part of R35 up to the layer step; `None` rejects (too short).
    pub fn new(def: &RoadEventDef, l: f32) -> Option<Geometry> {
        if def.min_length > 0.0 && l < def.min_length {
            return None;
        }
        if def.semaphore_profile_1x1.is_some() && l < 50.0 {
            return None;
        }
        let (s_l, s_r) = def.start_cutscene.as_ref().map_or((0.0, 0.0), |c| (c.left_width, c.right_width));
        let (e_l, e_r) = def.end_cutscene.as_ref().map_or((0.0, 0.0), |c| (c.left_width, c.right_width));
        let slack = l + s_r + e_l - l.min(def.max_length);
        Some(Geometry { length: l, half: slack / 2.0, s_l, s_r, e_l, e_r })
    }

    fn slack(&self, def: &RoadEventDef) -> f32 {
        self.length + self.s_r + self.e_l - self.length.min(def.max_length)
    }

    /// The layer-step part of R35.
    pub fn with_step(mut self, def: &RoadEventDef, l: f32) -> Result<Geometry, Reject> {
        let step = def.layer_step;
        if step > 0.0 {
            let m = (l - (self.s_l + self.e_r)) - self.slack(def);
            if m <= 0.0 {
                return Err(Reject::NotEnoughMiddleSpace);
            }
            self.half += (m % step) / 2.0;
            if self.half > EPS {
                self.half -= EPS;
            }
        }
        Ok(self)
    }

    /// Event start and end along the lane for an offset (R35).
    pub fn start_end(&self, offset: f32) -> (f32, f32) {
        (self.half + offset, (self.length - self.half) + offset)
    }

    /// R36 from the given length (the item length in the filter, the lane length in R43).
    pub fn middle(&self, length: f32) -> f32 {
        length - (self.s_l + self.e_r) - 2.0 * self.half
    }
}

#[allow(clippy::too_many_arguments)]
fn offset_checks(
    def: &RoadEventDef,
    item: &dyn RoadItem,
    mode: Mode,
    fwd: bool,
    lane: u32,
    g: &Geometry,
    offset: f32,
    rng: &mut dyn Rng32,
) -> Result<(), Reject> {
    let (start, end) = g.start_end(offset);
    // R36
    let middle = g.middle(item.item_length());
    if middle <= 0.0 {
        return Err(Reject::MiddleNotPositive);
    }
    // R37
    let sem = def.semaphore_profile_1x1.is_some();
    if def.traffic_block || sem {
        let d = if sem { 50.0 } else { 35.0 };
        if !item.lane_reachable(fwd, lane, start - g.s_r - d) || !item.lane_reachable(fwd, lane, end + g.e_l + d) {
            return Err(Reject::NotEnoughSpaceForTrafficBlock);
        }
    }
    // R38
    if def.centerline_displacement {
        if item.flags2() & F2_CENTER_BLOCKED != 0 {
            return Err(Reject::CenterBlocked);
        }
        if item.lane_count(!fwd) > 1 {
            return Err(Reject::OppositeLanes);
        }
        let pts = [start - g.s_r - 12.0, start - g.s_r - 24.0, end + g.e_l + 12.0, end + g.e_l + 24.0];
        if pts.iter().any(|p| !item.center_reachable(fwd, *p)) {
            return Err(Reject::NotEnoughSpaceForCenterlane);
        }
        if pts.iter().any(|p| item.lane1_curvature(fwd, *p).abs() > CENTERLINE_MAX_CURVATURE) {
            return Err(Reject::CurvatureAround);
        }
    }
    // R39
    for (k, c) in def.layer_cutscenes.iter().enumerate() {
        if !c.is_layer() {
            continue;
        }
        let piece = c.left_width + c.right_width;
        let n = (middle / piece).trunc() as i32;
        let base = (middle - n as f32 * piece) / 2.0 + g.s_l + g.half + offset;
        // Both arrays are indexed by the cutscene's position in `layer_cutscenes` (11c a); the loader pads
        // them to the layer count, so a short array is a bug: assert, and reject instead of clamping.
        debug_assert!(k < def.layer_max_curve.len() && k < def.layer_min_curve.len(), "curve arrays shorter than layer_cutscenes");
        let (Some(max_c), Some(min_c)) = (def.layer_max_curve.get(k), def.layer_min_curve.get(k)) else {
            return Err(Reject::LayerCurveArrays);
        };
        let lo = max_c - EPS;
        let hi = min_c + EPS;
        for i in 0..n {
            let a = base + i as f32 * piece;
            let cos = item.heading_cos(fwd, lane, a, a + piece);
            if cos < lo || cos > hi {
                return Err(Reject::CurvatureCheck);
            }
        }
    }
    // R40
    let (far, near) = sign_extent(def);
    if !item.lane_reachable(fwd, lane, start - far) || !item.lane_reachable(fwd, lane, end - near) {
        return Err(Reject::NotEnoughSpaceForSignage);
    }
    // R41
    if def.mirror_active && !matches!(mode, Mode::VerifyMirror(_)) {
        let p = Placement { offset, lane, forward: fwd }.mirrored();
        let mut v = Vec::new();
        if !filter(def, item, Mode::VerifyMirror(p), rng, &mut v, &mut |_| {}) {
            return Err(Reject::MirrorNotAllowed);
        }
    }
    Ok(())
}

/// R40: (largest positive distance, most negative distance) over the outer and inner signs, 0 when none.
pub fn sign_extent(def: &RoadEventDef) -> (f32, f32) {
    let mut far = 0.0f32;
    let mut near = 0.0f32;
    for s in def.signs_outer.iter().chain(def.signs_inner.iter()) {
        far = far.max(s.distance);
        near = near.min(s.distance);
    }
    (far, near)
}
