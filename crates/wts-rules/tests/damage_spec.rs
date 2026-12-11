//! One test per rules-complete.md damage rule (DMG-xx); numbers are stated in the spec's damage section.

use wts_rules::damage_rules::{dashboard_lights, gear_grind};

#[test]
fn dmg_31_gear_grind() {
    // rules-complete.md DMG-31: the grind plays on a shift when s_T > 0.05 and a 0..1 draw is below s_T.
    assert!(gear_grind(0.5, 0.49));
    assert!(!gear_grind(0.5, 0.5));
    assert!(!gear_grind(0.05, 0.0), "s_T must be above 0.05");
    assert!(gear_grind(0.06, 0.0));
}

#[test]
fn dmg_33_dashboard_lights() {
    // rules-complete.md DMG-33: light 17 when core > 0.15, light 18 when core > 0.5.
    assert_eq!(dashboard_lights(0.15), (false, false));
    assert_eq!(dashboard_lights(0.16), (true, false));
    assert_eq!(dashboard_lights(0.5), (true, false));
    assert_eq!(dashboard_lights(0.51), (true, true));
}
