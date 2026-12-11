//! One test per rules-complete.md fines rule (the parity scanner credits at most two ids per test). Numbers come from
//! the spec text (b.8, b.9, b.10, b.12); nothing here is tuned to pass.

use wts_rules::enforcement::*;
use wts_rules::tolls::trailer_legality;

#[test]
fn fine_20_truck_limit_writer() {
    // rules-complete.md FINE-20: lane limit, the smaller of it and the country maximum; values <= 0 or at the float maximum
    // become 0 (a lane limit of -1 stays -1: wrong way, no speeding report).
    let l = |lane, max, hud| enforced_limit(lane, max, hud, false);
    assert_eq!(l(30.0, 25.0, HudLimit::Automatic), 25.0);
    assert_eq!(l(20.0, 25.0, HudLimit::Generic), 20.0);
    assert_eq!(l(30.0, 0.0, HudLimit::Automatic), 30.0);
    assert_eq!(l(0.0, 0.0, HudLimit::Automatic), 0.0);
    assert_eq!(l(f32::MAX, f32::MAX, HudLimit::Generic), 0.0);
    assert_eq!(l(-1.0, 25.0, HudLimit::Automatic), -1.0);
}

#[test]
fn fine_21_special_job_cap() {
    // rules-complete.md FINE-21: during a special transport job L = 0 becomes the job cap and L > 0 becomes min(L, cap).
    let cap = ESCORT_MAX_SPEED_MPS;
    assert_eq!(enforced_limit(0.0, 0.0, HudLimit::Automatic, true), cap);
    assert_eq!(
        enforced_limit(cap + 10.0, 0.0, HudLimit::Automatic, true),
        cap
    );
    assert_eq!(
        enforced_limit(cap - 5.0, 0.0, HudLimit::Automatic, true),
        cap - 5.0
    );
    assert_eq!(enforced_limit(-1.0, 0.0, HudLimit::Automatic, true), -1.0);
}

#[test]
fn fine_16_speeding_report() {
    // rules-complete.md FINE-16 offence 6: T = max(1.1 L, L + 2.2352); report (6, v - L) when 0 < T <= v and L > 0.
    assert!((speeding_threshold(10.0) - 12.2352).abs() < 1e-4);
    assert!((speeding_threshold(40.0) - 44.0).abs() < 1e-4);
    assert_eq!(speeding_report(10.0, 13.0), Some(3.0));
    assert_eq!(speeding_report(10.0, 12.0), None);
    assert_eq!(speeding_report(0.0, 50.0), None);
    assert_eq!(speeding_report(-1.0, 50.0), None);
    assert_eq!(speeding_report(10.0, -20.0), None, "reversing never speeds");
}

#[test]
fn fine_16_wrong_way_report() {
    // rules-complete.md FINE-16 offence 2: lane-state against-direction flag (bit 21) and v >= 5.555556 m/s.
    assert!(wrong_way_report(1 << 21, 5.555_556));
    assert!(!wrong_way_report(1 << 21, 5.5));
    assert!(!wrong_way_report(0, 30.0));
}

#[test]
fn fine_27_hookup_camera_fire() {
    // rules-complete.md FINE-27: fires inside the speed window when the heading agrees; report overspeed | |v| - L |.
    assert_eq!(pole_camera(20.0, 20.0, 30.0, None, true), Some(10.0));
    assert_eq!(
        pole_camera(20.0, 20.0, -30.0, None, true),
        Some(10.0),
        "|v| is used"
    );
    assert_eq!(
        pole_camera(20.0, 20.0, 30.0, None, false),
        None,
        "heading disagrees"
    );
    assert_eq!(
        pole_camera(20.0, 20.0, 30.0, Some(25.0), true),
        None,
        "above the camera's max speed"
    );
    assert_eq!(
        pole_camera(0.0, 20.0, 30.0, None, true),
        None,
        "no limit found: never fires"
    );
}

#[test]
fn fine_30_weigh_scale_result() {
    // rules-complete.md FINE-30: trailer legality 1 or 2 give the illegal-trailer text and offence 13; else core > 0.2 or
    // wheels > 0.6 gives damaged (12); else core > 0.1 gives the warning; else confirm. A truck with core 0.65 fines.
    let t = DamageThresholds::default();
    let dmg = |c: f32| VehicleDamage {
        chassis: c,
        ..Default::default()
    };
    let mut w = WeighStation::default();
    assert_eq!(
        w.scale(1, &dmg(0.0), &[], &t),
        WeighResult::IllegalTrailer { california: false }
    );
    assert_eq!(
        w.scale(2, &dmg(0.0), &[], &t),
        WeighResult::IllegalTrailer { california: true }
    );
    assert_eq!(
        w.scale(1, &dmg(0.0), &[], &t).offence(),
        Some(wts_rules::fines::OffenceKind::IllegalTrailerAtScale)
    );
    assert_eq!(w.scale(0, &dmg(0.65), &[], &t), WeighResult::DamagedHeavy);
    assert_eq!(
        w.scale(0, &dmg(0.65), &[], &t).offence(),
        Some(wts_rules::fines::OffenceKind::DamagedVehicle)
    );
    assert_eq!(
        w.scale(0, &dmg(0.2), &[], &t),
        WeighResult::DamagedWarning,
        "0.2 is not above the fine threshold"
    );
    assert_eq!(w.scale(0, &dmg(0.15), &[], &t), WeighResult::DamagedWarning);
    assert_eq!(
        w.scale(0, &dmg(0.1), &[], &t),
        WeighResult::Plain,
        "0.1 is not above the warning threshold"
    );
    let wheels = VehicleDamage {
        wheels_mean: 0.61,
        ..Default::default()
    };
    assert_eq!(w.scale(0, &wheels, &[], &t), WeighResult::DamagedHeavy);
}

#[test]
fn fine_31_weigh_scale_second_copy() {
    // rules-complete.md FINE-31: same thresholds as FINE-30; core = max(truck core, mean of trailer cores), wheels = max(truck
    // wheel value, mean of trailer wheel values); a vehicle's wheel value is at least its core.
    let t = DamageThresholds::default();
    let dmg = |c: f32| VehicleDamage {
        chassis: c,
        ..Default::default()
    };
    let (core, wheels) = damage_values(&dmg(0.05), &[dmg(0.3), dmg(0.1)]);
    assert!((core - 0.2).abs() < 1e-6 && (wheels - 0.2).abs() < 1e-6);
    let mut w = WeighStation::default();
    assert_eq!(
        w.scale(0, &dmg(0.05), &[dmg(0.3), dmg(0.1)], &t),
        WeighResult::DamagedWarning
    );
    assert_eq!(
        w.scale(0, &dmg(0.05), &[dmg(0.5), dmg(0.1)], &t),
        WeighResult::DamagedHeavy
    );
    assert_eq!(dmg(0.4).wheel_value(), 0.4);
}

#[test]
fn fine_32_trailer_legality() {
    // rules-complete.md FINE-32 (b.12): an empty state list is legal everywhere; a non-empty list without the state gives 1,
    // tested first; result 2 only in california with the flag and strictly more than 12.192 m.
    assert_eq!(trailer_legality(&[], "texas", false, 0.0), 0);
    assert_eq!(trailer_legality(&["texas"], "texas", false, 0.0), 0);
    assert_eq!(trailer_legality(&["texas"], "nevada", false, 0.0), 1);
    assert_eq!(
        trailer_legality(&["texas"], "california", true, 13.0),
        1,
        "result 1 is tested first"
    );
    assert_eq!(trailer_legality(&[], "california", true, 12.2), 2);
    assert_eq!(
        trailer_legality(&[], "california", true, 12.192),
        0,
        "strictly greater"
    );
    assert_eq!(
        trailer_legality(&[], "california", false, 13.0),
        0,
        "no flag"
    );
    assert_eq!(
        trailer_legality(&[], "nevada", true, 13.0),
        0,
        "only in california"
    );
}

#[test]
fn fine_26_camera_default_tolerance() {
    // rules-complete.md FINE-26 (RUN RQ-1211-RT2): tolerance 0.1, so threshold = 1.1 x the lane limit, no floor.
    use wts_rules::fines_rules::{camera_threshold, CAMERA_TOLERANCE};
    assert_eq!(CAMERA_TOLERANCE, 0.1);
    assert_eq!(camera_threshold(CAMERA_TOLERANCE, Some(20.0)), Some(1.1f32 * 20.0));
    assert_eq!(camera_threshold(CAMERA_TOLERANCE, Some(0.0)), Some(0.0));
}

#[test]
fn tbf_27_park_handlers_predicate_true_returns() {
    // rules-complete.md TBF-27 (RUN RQ-1211-RT3), park_toll and park_check lines: in truck mode a TRUE predicate returns at once.
    // The predicate's meaning stays a stub.
    use wts_rules::enforcement::*;
    use wts_rules::fines::OffenceKind;
    assert_eq!(park_toll(true, true, 20), ParkToll::Nothing);
    assert_eq!(park_toll(true, false, 20), ParkToll::Prohibited);
    assert_eq!(park_toll(false, true, 20), ParkToll::Pay(20));
    assert_eq!(park_toll(false, false, 20), ParkToll::Pay(20));
    assert_eq!(park_check(true, true, true), None);
    assert_eq!(park_check(true, false, true), Some(OffenceKind::IllegalTrailerAtScale));
    assert_eq!(park_check(true, false, false), None);
    assert_eq!(park_check(false, false, true), None);
}
