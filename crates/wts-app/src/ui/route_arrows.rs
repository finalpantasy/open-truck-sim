//! The green crossroa arrows laid along the job's route on the tilted maps (route advisor minimap levels 0 and 1, and
//! the cab GPS screen), gps-map-draw.md sections 10 (GPS-RB3), 11 and 12.5 (GPS-AS1 to AS12).
//!
//! Colour `navigation_arrow_color` #11FB06, drawn over the route band, first leg only. The darts are laid on the route
//! elements of `wts_freight::arrows`: the phase is anchored to the start of the element list (AS2), the step is 100 units, or
//! 30 on a `short` element (AS1), the dart is 3.0 x hw long, 0.75 of that on a short element under 4.5 x hw (AS3), and only
//! elements inside the window around the truck's node are laid (AS5). A lane-change element turns its darts 60 degrees by
//! the sign of `lc` (AS3a). Each dart is a quad centred on its path point: 0.7 x hw half width, notch 1.0 x hw deep, hw the
//! band's half width. The tip faces back toward the truck and the flat notched end forward [measured on the stock minimap,
//! hud-complete.md 4.8].
//! Open: RUN GPS-LANE-OFFSET-SIDE and GPS-LANE-ENDLOOK (a lane change that crosses a linked road item stays on the plain
//! tangent), RUN GPS-SAMENODE-IS-UTURN (kind 3 case b is not made).

use wts_freight::arrows::{Element, Kind};

/// `navigation_arrow_color` (file value FF06FB11 as ABGR).
pub const COLOR: [u8; 4] = [0x11, 0xFB, 0x06, 255];
/// Whether the arrows are drawn: on, the spacing, start and turn rules are read (gps-map-draw.md 11.2, 11.3, 12.5).
pub const ARROWS_READ: bool = true;
/// World units between two darts (AS1).
pub const STEP: f32 = 100.0;
/// World units between two darts on a short element (AS1).
pub const SHORT_STEP: f32 = 30.0;
/// The window starts this far before the previous node's distance (AS5).
pub const BEHIND: f32 = 200.0;
/// The window ends this far past the current node's distance plus the element's own length (AS5).
pub const AHEAD: f32 = 1000.0;
/// A short element under this many band half widths gets the smaller dart (AS3: 1.5 x the 3.0 long dart).
pub const SHORT_LEN_HW: f32 = 4.5;
/// The dart's length on such an element, as a part of the full length (AS3).
pub const SHORT_DART: f32 = 0.75;
/// Whether the AS3 short-dart test runs. The spec gives no units for it (path length under 4.5 x the band half width), so
/// the rule is never applied while this is false.
pub const AS3_UNITS_READ: bool = false; // open: RUN GPS-AS3-UNITS
/// How far a lane-change element turns its darts, radians per `lc` (AS3a: the quaternion angle 2a, a = -0.5235988).
pub const TURN: f32 = 2.0 * 0.523_598_8;

/// sRGB byte to the linear byte the stock render target holds (the cab screen's target stores linear values).
pub fn linear_byte(v: u8) -> u8 {
    let s = f32::from(v) / 255.0;
    let l = if s <= 0.04045 { s / 12.92 } else { ((s + 0.055) / 1.055).powf(2.4) };
    (l * 255.0).round() as u8
}

/// One dart: its place and unit direction in world metres (x east, z south) and its length as a part of the full dart.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Laid {
    pub at: [f32; 2],
    pub dir: [f32; 2],
    pub scale: f32,
}

/// The tangent `dir` turned about the vertical axis by `-60 degrees x lc` (AS3a: right-handed, y up, x east, z south, so a
/// positive `lc` turns toward the right of travel), normalized.
pub fn turned(dir: [f32; 2], lc: i8) -> [f32; 2] {
    if lc == 0 {
        return dir;
    }
    let (s, c) = (-TURN * f32::from(lc)).sin_cos();
    let r = [dir[0] * c + dir[1] * s, -dir[0] * s + dir[1] * c];
    let n = r[0].hypot(r[1]).max(1e-9);
    [r[0] / n, r[1] / n]
}

/// The point `s` metres along the element's path of length `len`, and the path tangent there. The points' own length is
/// scaled to `len`, the path length the element is stepped by.
fn along(pts: &[[f32; 2]], len: f32, s: f32) -> Option<([f32; 2], [f32; 2])> {
    let total: f32 = pts.windows(2).map(|w| (w[1][0] - w[0][0]).hypot(w[1][1] - w[0][1])).sum();
    if pts.len() < 2 || total <= 0.0 || len <= 0.0 {
        return None;
    }
    let mut left = (s / len).clamp(0.0, 1.0) * total;
    for w in pts.windows(2) {
        let (dx, dz) = (w[1][0] - w[0][0], w[1][1] - w[0][1]);
        let l = dx.hypot(dz);
        if l <= 1e-6 {
            continue;
        }
        if left <= l {
            return Some(([w[0][0] + dx * left / l, w[0][1] + dz * left / l], [dx / l, dz / l]));
        }
        left -= l;
    }
    let (a, b) = (pts[pts.len() - 2], pts[pts.len() - 1]);
    let l = (b[0] - a[0]).hypot(b[1] - a[1]).max(1e-6);
    Some((b, [(b[0] - a[0]) / l, (b[1] - a[1]) / l]))
}

/// Calls `emit` with each dart of the route elements `els`, the truck on element `current` (an index into `els`).
/// `hw` is the band's half width in the same units as the element lengths (the test of AS3).
///
/// AS2: the phase starts at 0 at the first element and runs through all of them, drawn or not; the first dart of an
/// element lies at `max(step - carry, 0)`. AS5: only elements with `dist >= D_prev - 200` and `dist <= D_cur + len + 1000`
/// are laid, D_cur the distance of the first node at or after `current`, D_prev that of the last node before it (D_cur when
/// there is none).
pub fn lay(els: &[Element], current: usize, hw: f32, emit: &mut dyn FnMut(Laid)) {
    let Some(cur) = els.iter().enumerate().skip(current).find(|(_, e)| e.kind == Kind::Node).map(|(i, _)| i) else { return };
    let d_cur = els[cur].dist;
    let d_prev = els[..cur].iter().rev().find(|e| e.kind == Kind::Node).map_or(d_cur, |e| e.dist);
    let mut carry = 0.0f32;
    for e in els.iter().filter(|e| e.kind == Kind::Path) {
        let step = if e.short { SHORT_STEP } else { STEP };
        let first = (step - carry).max(0.0);
        if first >= e.len {
            carry += e.len;
            continue;
        }
        let drawn = e.dist >= d_prev - BEHIND && e.dist <= d_cur + e.len + AHEAD;
        let scale = if AS3_UNITS_READ && e.short && e.len < SHORT_LEN_HW * hw { SHORT_DART } else { 1.0 };
        let mut s = first;
        let mut last = first;
        while s < e.len {
            if drawn && let Some((at, dir)) = along(&e.pts, e.len, s) {
                emit(Laid { at, dir: turned(dir, e.lc), scale });
            }
            last = s;
            s += step;
        }
        carry = e.len - last;
    }
}

/// The four dart corners in drawing order: tip, left wing, notch, right wing, for centre `c`, direction of travel `dir`
/// (unit) and band half width `hw`, all in the same flat units. `scale` is the dart's length as a part of 3.0 x hw (AS3);
/// the half width and the notch depth do not change with it.
pub fn dart(c: [f32; 2], dir: [f32; 2], hw: f32, scale: f32) -> [[f32; 2]; 4] {
    let side = [-dir[1], dir[0]];
    let at = |along: f32, across: f32| [c[0] + dir[0] * along * hw + side[0] * across * hw, c[1] + dir[1] * along * hw + side[1] * across * hw];
    // Length 3.0, from the tip at -1.5 to the flat end at +1.5; the notch cuts 1.0 into the flat end.
    let end = 1.5 * scale;
    [at(-end, 0.0), at(end, 0.7), at(end - 1.0, 0.0), at(end, -0.7)]
}

/// The corners of a laid dart in the map's flat units: `ground` maps a world point (x, z) to them, `hw` is the band half
/// width there. The direction is carried across by mapping a point ahead on the path.
pub fn laid_dart(ground: &dyn Fn([f32; 2]) -> [f32; 2], d: Laid, hw: f32) -> Option<[[f32; 2]; 4]> {
    let c = ground(d.at);
    let h = ground([d.at[0] + d.dir[0] * 10.0, d.at[1] + d.dir[1] * 10.0]);
    let (dx, dy) = (h[0] - c[0], h[1] - c[1]);
    let l = dx.hypot(dy);
    (l > 1e-6).then(|| dart(c, [dx / l, dy / l], hw, d.scale))
}

/// The dart as two triangles in the overlay's four-corner order (a triangle repeats its last corner).
pub fn triangles(d: [[f32; 2]; 4]) -> [[[f32; 2]; 4]; 2] {
    [[d[0], d[1], d[2], d[2]], [d[0], d[2], d[3], d[3]]]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(dist: f32) -> Element {
        Element { kind: Kind::Node, dist, len: 0.0, lc: 0, short: false, pts: Vec::new() }
    }

    /// A path element running east from `x0` for `len` metres.
    fn path(dist: f32, len: f32, lc: i8, short: bool) -> Element {
        Element { kind: Kind::Path, dist, len, lc, short: short || lc != 0, pts: vec![[dist, 0.0], [dist + len, 0.0]] }
    }

    fn marker(dist: f32) -> Element {
        Element { kind: Kind::Marker, dist, len: 0.0, lc: 0, short: false, pts: Vec::new() }
    }

    fn laid(els: &[Element], current: usize, hw: f32) -> Vec<Laid> {
        let mut v = Vec::new();
        lay(els, current, hw, &mut |d| v.push(d));
        v
    }

    fn xs(v: &[Laid]) -> Vec<f32> {
        v.iter().map(|d| (d.at[0] * 100.0).round() / 100.0).collect()
    }

    #[test]
    fn arrows_are_on() {
        assert!(ARROWS_READ);
    }

    #[test]
    fn as1_as2_the_first_dart_is_one_step_after_the_start_of_the_list() {
        let els = [node(0.0), path(0.0, 350.0, 0, false), node(350.0)];
        assert_eq!(xs(&laid(&els, 1, 13.5)), vec![100.0, 200.0, 300.0]);
    }

    #[test]
    fn as2_the_remainder_is_carried_to_the_next_element() {
        // 150 then 400: darts at 100 (carry 50), then at 100 - 50 = 50 into the second, and every 100 after.
        let els = [node(0.0), path(0.0, 150.0, 0, false), node(150.0), path(150.0, 400.0, 0, false), node(550.0)];
        assert_eq!(xs(&laid(&els, 1, 13.5)), vec![100.0, 200.0, 300.0, 400.0, 500.0]);
    }

    #[test]
    fn as2_an_element_shorter_than_the_first_step_only_adds_its_length() {
        // 60 then 100: the first has no dart (carry 60), the second's first dart is at 100 - 60 = 40 and the next at 140 (> 100).
        let els = [node(0.0), path(0.0, 60.0, 0, false), node(60.0), path(60.0, 100.0, 0, false), node(160.0)];
        assert_eq!(xs(&laid(&els, 1, 13.5)), vec![100.0]);
    }

    #[test]
    fn as1_a_short_element_steps_30() {
        let els = [node(0.0), path(0.0, 100.0, 0, true), node(100.0)];
        assert_eq!(xs(&laid(&els, 1, 1.0)), vec![30.0, 60.0, 90.0]);
    }

    #[test]
    fn as10_the_element_after_a_marker_steps_30_from_the_carried_phase() {
        // The marker itself draws nothing and moves nothing (its flag is on the next element, set by the builder).
        let els = [node(0.0), path(0.0, 200.0, 0, false), node(200.0), marker(200.0), node(200.0), path(200.0, 100.0, 0, true), node(300.0)];
        assert_eq!(xs(&laid(&els, 1, 13.5)), vec![100.0, 200.0, 230.0, 260.0, 290.0]);
    }

    #[test]
    fn as3_the_dart_is_three_long_07_wide_and_notched_1_deep_in_half_widths() {
        let hw = 13.5;
        let d = dart([0.0, 0.0], [1.0, 0.0], hw, 1.0);
        assert!(((d[1][0] - d[0][0]).abs() - 3.0 * hw).abs() < 1e-4, "length");
        assert!((d[1][1] - 0.7 * hw).abs() < 1e-4 && (d[3][1] + 0.7 * hw).abs() < 1e-4, "half width");
        assert!(((d[1][0] - d[2][0]) - 1.0 * hw).abs() < 1e-4, "notch depth");
        // The advisor's S = 0.85 gives hw 11.475: 34.4 long, 16.1 wide (hud-complete.md 4.8).
        let adv = dart([0.0, 0.0], [1.0, 0.0], 13.5 * 0.85, 1.0);
        assert!((adv[1][0] - adv[0][0] - 34.425).abs() < 0.01);
        assert!((adv[1][1] - adv[3][1] - 16.065).abs() < 0.01);
    }

    #[test]
    fn as3_the_small_dart_has_three_quarters_the_length_and_the_length_test_is_off() {
        let hw = 10.0;
        let small = dart([0.0, 0.0], [1.0, 0.0], hw, SHORT_DART);
        assert!(((small[1][0] - small[0][0]) - 2.25 * hw).abs() < 1e-4, "2.25 x hw long");
        assert!((small[1][1] - 0.7 * hw).abs() < 1e-4, "half width unchanged");
        assert!(((small[1][0] - small[2][0]) - hw).abs() < 1e-4, "notch depth unchanged");
        // The test is off until its units are read (open: RUN GPS-AS3-UNITS): no element gets the small dart.
        assert!(!AS3_UNITS_READ);
        let under = laid(&[node(0.0), path(0.0, 44.0, 0, true), node(44.0)], 1, hw);
        assert!(under.iter().all(|d| d.scale == 1.0) && !under.is_empty());
        // An element that is not short keeps the full dart whatever its length.
        assert!(laid(&[node(0.0), path(0.0, 150.0, 0, false), node(150.0)], 1, 100.0).iter().all(|d| d.scale == 1.0));
    }

    #[test]
    fn as3a_a_lane_change_turns_the_dart_sixty_degrees_toward_the_new_lane() {
        // Travel north is (0, -1) (z is south); right of travel is +x.
        let right = turned([0.0, -1.0], 1);
        assert!((right[0] - 0.866_025_4).abs() < 1e-5 && (right[1] + 0.5).abs() < 1e-5, "{right:?}");
        let left = turned([0.0, -1.0], -1);
        assert!((left[0] + 0.866_025_4).abs() < 1e-5 && (left[1] + 0.5).abs() < 1e-5, "{left:?}");
        assert_eq!(turned([1.0, 0.0], 0), [1.0, 0.0], "lc 0 keeps the plain tangent");
        let els = [node(0.0), path(0.0, 100.0, 1, false), node(100.0)];
        let d = laid(&els, 1, 1.0);
        assert_eq!(xs(&d), vec![30.0, 60.0, 90.0], "a lane change is short");
        // Travel east (1, 0); right of travel is +z. Turned right: (cos 60, +sin 60).
        assert!((d[0].dir[0] - 0.5).abs() < 1e-5 && (d[0].dir[1] - 0.866_025_4).abs() < 1e-5, "{:?}", d[0].dir);
    }

    #[test]
    fn as5_the_window_runs_from_200_before_the_previous_node_to_1000_past_the_current_one() {
        // Ten elements of 300 m; the truck is on the fifth (dist 1200..1500): window 1000 .. 1500 + 300 + 1000 = 2800.
        let mut els = vec![node(0.0)];
        for k in 0..10 {
            els.push(path(300.0 * k as f32, 300.0, 0, false));
            els.push(node(300.0 * (k + 1) as f32));
        }
        // path k is at index 1 + 2k; the fifth is k = 4, index 9.
        let v = laid(&els, 9, 13.5);
        let (lo, hi) = (v.first().unwrap().at[0], v.last().unwrap().at[0]);
        // Elements k = 3 (dist 900) is below 1200 - 200 = 1000: not drawn. k = 4 (1200) is the first drawn.
        assert!(lo >= 1200.0, "{lo}");
        // k = 8 has dist 2400 <= 1500 + 300 + 1000 = 2800 (drawn); k = 9 has 2700 <= 2800 (drawn too).
        assert!(hi > 2700.0 && hi < 3000.0, "{hi}");
        // Moving the truck back moves the window back.
        let earlier = laid(&els, 3, 13.5);
        assert!(earlier.first().unwrap().at[0] < 400.0 && earlier.last().unwrap().at[0] < 2100.0);
    }

    #[test]
    fn as5_the_phase_does_not_follow_the_truck() {
        // The same list from two truck places: a dart that lies in both windows is at the same place.
        let mut els = vec![node(0.0)];
        for k in 0..6 {
            els.push(path(170.0 * k as f32, 170.0, 0, false));
            els.push(node(170.0 * (k + 1) as f32));
        }
        let a = xs(&laid(&els, 3, 13.5));
        let b = xs(&laid(&els, 5, 13.5));
        let both: Vec<&f32> = a.iter().filter(|x| b.contains(x)).collect();
        assert!(!both.is_empty());
        // Darts of the list sit at exact multiples of 100 from the start (no turns, equal carry).
        for x in &a {
            assert!((x / 100.0 - (x / 100.0).round()).abs() < 1e-3, "{x}");
        }
    }

    #[test]
    fn no_node_ahead_no_darts() {
        let els = [node(0.0), path(0.0, 350.0, 0, false)];
        assert!(laid(&els, 1, 13.5).is_empty());
        assert!(laid(&[], 0, 13.5).is_empty());
    }

    #[test]
    fn the_first_element_has_its_own_start_as_the_previous_node() {
        // The route starts with a node entry, so the first element is laid from its start.
        let els = [node(0.0), path(0.0, 1000.0, 0, false), node(1000.0)];
        assert_eq!(laid(&els, 1, 13.5).len(), 9);
    }

    #[test]
    fn colours_match_the_stock_render_target_in_linear_space() {
        // Measured on the stock cab target (gps-map-draw.md RB4): band (188,14,1), arrow (1,245,0), road grey 41.
        let lin = |c: [u8; 4]| [linear_byte(c[0]), linear_byte(c[1]), linear_byte(c[2])];
        assert_eq!(lin(crate::ui::route::COLOR), [188, 14, 1]);
        let a = lin(COLOR);
        assert!(a[0] == 1 && a[2] == 0 && a[1].abs_diff(245) <= 1, "{a:?}: the stock target holds 245 where exact rounding gives 246");
        assert_eq!(linear_byte(0x70), 41);
    }
}
