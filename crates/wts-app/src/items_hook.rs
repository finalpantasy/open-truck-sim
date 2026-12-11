//! Live callers of the landed world-items rules (`world-items-complete.md`, `wts_world::items::item_rules_more`).
//!
//! - V2: [`in_range`] is the item range test (bounding octagon against the camera shape from the view byte);
//!   `spawn_sweep::parked_body_made` calls it for the parked bodies a job trailer may hit.
//! - C7 and C9: traffic lights cycle in `wts_traffic::signals`, whose `Program::total` calls `signal_cycle` (cycle = sum of the four intervals, order
//!   green, yellow, red, red-yellow, the order of the profile file's own `interval[]` comment); the tests below pin
//!   that crate to the items.rs rule instead of duplicating it.
//! - C1 and T14: hookup placement and depot trains are made in `wts_world::content` (its `Hook::Parked` kinds and the
//!   company area zone of `train.rs`); the name rule and the gate are checked against the unit names stock uses.
use wts_world::items::item_rules_more as rules;

/// View byte of an item that stores none we have read: the default 40 (V2 item 1; 400 m).
pub(crate) const DEFAULT_VIEW_BYTE: u8 = 40;

/// V2: whether an item whose bounds are `min`..`max` is in range for a camera at `camera` with view byte `b`.
pub(crate) fn in_range(min: [f64; 3], max: [f64; 3], camera: [f64; 3], b: u8) -> bool {
    rules::in_active_range(&rules::Octagon::from_box(min, max), camera, b)
}

#[cfg(test)]
mod tests {
    use super::*;
    use wts_traffic::signals::{Lamp, Program};

    // world-items-complete.md V2 items 1-4: 440.125 m on the axes at byte 40, octagon corners cut, height ignored
    #[test]
    fn v2_point_item_range_is_the_octagon_of_the_view_byte() {
        let at = |x: f64, y: f64, z: f64| in_range([x, y, z], [x, y, z], [0.0; 3], DEFAULT_VIEW_BYTE);
        assert!(at(440.0, 0.0, 0.0) && !at(440.2, 0.0, 0.0));
        assert!(at(0.0, 9000.0, -440.0), "height is ignored inside 10 km");
        // 447 m away on the ground, but inside the octagon: the diagonal axes only cut at 311.2 m.
        assert!(at(400.0, 0.0, 200.0));
        assert!(!at(330.0, 0.0, 330.0), "diagonal 330 > 311.2");
        assert!(in_range([430.0, 0.0, 0.0], [450.0, 5.0, 4.0], [0.0; 3], DEFAULT_VIEW_BYTE), "a box that reaches in counts");
    }

    // world-items-complete.md C7 (cycle = sum of four intervals), C9 (green, yellow, red, red-yellow from the start)
    #[test]
    fn c7_traffic_crate_cycles_by_the_items_rule() {
        let p = Program { intervals: [20.0, 4.0, 30.0, 2.0], offset: 0.0 };
        assert!((f64::from(p.total()) - rules::signal_cycle([20.0, 4.0, 30.0, 2.0])).abs() < 1e-9);
        assert_eq!([p.lamp(0.0), p.lamp(21.0), p.lamp(30.0), p.lamp(55.0)], [Lamp::Green, Lamp::Yellow, Lamp::Red, Lamp::RedYellow]);
        assert_eq!(p.lamp(56.0), Lamp::Green, "wraps at the cycle");
        // C8: a light is `offset` s past the start of green.
        assert_eq!(Program { offset: 21.0, ..p }.lamp(0.0), Lamp::Yellow);
        assert!((rules::signal_start_phase(21.0, 56.0) - 21.0).abs() < 1e-6);
    }

    // world-items-complete.md C1, T14: names and tags the content builder is fed
    #[test]
    fn c1_t14_names_and_gate() {
        assert!(rules::hookup_is_parked("traffic.parked.car.common") && !rules::hookup_is_parked("traffic.ai.car"));
        assert!(rules::depot_rule_reachable(&["container", "company_area"]) && !rules::depot_rule_reachable(&["container"]));
    }
}
