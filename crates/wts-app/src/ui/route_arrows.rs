//! The green crossroad arrows laid along the job's route on the tilted maps (route advisor minimap levels 0 and 1, and
//! the cab GPS screen), gps-map-draw.md section 10 (GPS-RB3) and hud-complete.md 4.8 "Crossroad arrows" [code, measured].
//!
//! Colour `navigation_arrow_color` #11FB06, drawn over the route band, first leg only, one dart every 100 world units along
//! the path (the 30 unit short-spacing flag of a segment is not read, so 100 throughout). Each dart is a quad centred on
//! its path point: 3.0 x hw long, 0.7 x hw half width, notch 1.0 x hw deep, where hw is the band's half width. The tip
//! faces back toward the truck and the flat notched end forward [measured on the stock minimap, hud-complete.md 4.8].
//! Not read: the stock window starts 200 units before the truck's node; we start at the truck's segment.

/// `navigation_arrow_color` (file value FF06FB11 as ABGR).
pub const COLOR: [u8; 4] = [0x11, 0xFB, 0x06, 255];
/// Whether the arrows are drawn. Off until the two unread rules are measured (open: RUN GPS-ARROW-SPACING, the 30 unit
/// short-spacing flag; GPS-ARROW-START, the window starting 200 units before the truck's node).
pub const ARROWS_READ: bool = false;
/// World units between two arrows along the route.
pub const SPACING: f32 = 100.0;
/// How far ahead of the start of the line arrows are laid, world units (the stock window ends 1000 past the node).
pub const WINDOW: f32 = 1100.0;

/// sRGB byte to the linear byte the stock render target holds (the cab screen's target stores linear values).
pub fn linear_byte(v: u8) -> u8 {
    let s = f32::from(v) / 255.0;
    let l = if s <= 0.04045 { s / 12.92 } else { ((s + 0.055) / 1.055).powf(2.4) };
    (l * 255.0).round() as u8
}

/// Calls `emit(point, unit direction)` for each arrow along the polyline `pts` (any units; `spacing` and `window` in the
/// same units), starting at the first point, the remainder carried across segments. No allocation.
pub fn marks(pts: impl Iterator<Item = [f32; 2]>, spacing: f32, window: f32, emit: &mut dyn FnMut([f32; 2], [f32; 2])) {
    let mut pts = pts;
    let Some(mut a) = pts.next() else { return };
    let (mut travelled, mut next) = (0.0f32, 0.0f32);
    for b in pts {
        let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
        let len = dx.hypot(dy);
        if len < 1e-6 {
            continue;
        }
        let dir = [dx / len, dy / len];
        while next <= travelled + len && next <= window {
            let t = next - travelled;
            emit([a[0] + dir[0] * t, a[1] + dir[1] * t], dir);
            next += spacing;
        }
        travelled += len;
        if travelled > window {
            return;
        }
        a = b;
    }
}

/// The four dart corners in drawing order: tip, left wing, notch, right wing, for centre `c`, direction of travel `dir`
/// (unit) and band half width `hw`, all in the same flat units.
pub fn dart(c: [f32; 2], dir: [f32; 2], hw: f32) -> [[f32; 2]; 4] {
    let side = [-dir[1], dir[0]];
    let at = |along: f32, across: f32| [c[0] + dir[0] * along * hw + side[0] * across * hw, c[1] + dir[1] * along * hw + side[1] * across * hw];
    // Length 3.0, from the tip at -1.5 to the flat end at +1.5; the notch cuts 1.0 into the flat end.
    [at(-1.5, 0.0), at(1.5, 0.7), at(0.5, 0.0), at(1.5, -0.7)]
}

/// The dart as two triangles in the overlay's four-corner order (a triangle repeats its last corner).
pub fn triangles(d: [[f32; 2]; 4]) -> [[[f32; 2]; 4]; 2] {
    [[d[0], d[1], d[2], d[2]], [d[0], d[2], d[3], d[3]]]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all(pts: &[[f32; 2]], spacing: f32, window: f32) -> Vec<([f32; 2], [f32; 2])> {
        let mut v = Vec::new();
        marks(pts.iter().copied(), spacing, window, &mut |p, d| v.push((p, d)));
        v
    }

    #[test]
    fn arrows_stay_off_until_spacing_and_start_are_measured() {
        assert!(!ARROWS_READ, "open: RUN GPS-ARROW-SPACING, GPS-ARROW-START");
    }

    #[test]
    fn arrows_lie_100_units_apart_from_the_start() {
        let v = all(&[[0.0, 0.0], [350.0, 0.0]], SPACING, WINDOW);
        let xs: Vec<f32> = v.iter().map(|m| m.0[0]).collect();
        assert_eq!(xs, vec![0.0, 100.0, 200.0, 300.0]);
        assert!(v.iter().all(|m| m.1 == [1.0, 0.0]));
    }

    #[test]
    fn the_remainder_is_carried_over_a_bend() {
        // 150 east, then north: arrows at 0, 100 (east leg), 200 (50 up the north leg).
        let v = all(&[[0.0, 0.0], [150.0, 0.0], [150.0, 400.0]], SPACING, WINDOW);
        assert_eq!(v[2].0, [150.0, 50.0]);
        assert_eq!(v[2].1, [0.0, 1.0]);
    }

    #[test]
    fn no_arrow_past_the_window() {
        let v = all(&[[0.0, 0.0], [5000.0, 0.0]], SPACING, WINDOW);
        assert_eq!(v.len(), 12, "0, 100 .. 1100");
    }

    #[test]
    fn a_dart_is_3_long_07_wide_and_notched_1_deep_in_band_half_widths() {
        let hw = 13.5;
        let d = dart([0.0, 0.0], [1.0, 0.0], hw);
        assert!(((d[1][0] - d[0][0]).abs() - 3.0 * hw).abs() < 1e-4, "length");
        assert!((d[1][1] - 0.7 * hw).abs() < 1e-4 && (d[3][1] + 0.7 * hw).abs() < 1e-4, "half width");
        assert!(((d[1][0] - d[2][0]) - 1.0 * hw).abs() < 1e-4, "notch depth");
        // The advisor's S = 0.85 gives hw 11.475: 34.4 long, 16.1 wide (hud-complete.md 4.8).
        let adv = dart([0.0, 0.0], [1.0, 0.0], 13.5 * 0.85);
        assert!((adv[1][0] - adv[0][0] - 34.425).abs() < 0.01);
        assert!((adv[1][1] - adv[3][1] - 16.065).abs() < 0.01);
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
