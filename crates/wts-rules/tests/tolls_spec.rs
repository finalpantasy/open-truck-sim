//! One test per rules-complete.md toll and ferry rule (TBF-xx); the parity scanner credits at most two ids per test.
//! Every value is stated in section 5 of the spec.

use wts_rules::tolls_rules::*;

#[test]
fn tbf_03_trigger_shape() {
    // rules-complete.md TBF-03: a trigger hookup is a circle (radius) or a rectangle (two sizes).
    assert_eq!(shape(Some(3.0), None), Ok(Some(Shape::Circle(3.0))));
    assert_eq!(shape(None, Some((6.0, 4.0))), Ok(Some(Shape::Rect(6.0, 4.0))));
}

#[test]
fn tbf_04_speed_units() {
    // rules-complete.md TBF-04: speeds in the unit file are km/h and are converted to m/s at load.
    assert!((speed_to_mps(36.0) - 10.0).abs() < 1e-5);
    assert!((speed_to_mps(1.0) - 1.0 / 3.6).abs() < 1e-6);
}

#[test]
fn tbf_05_hookup_validator() {
    // rules-complete.md TBF-05: both dimension forms given logs "Badly defined trigger dimensions".
    assert_eq!(shape(Some(3.0), Some((6.0, 4.0))), Err("Badly defined trigger dimensions"));
}

#[test]
fn tbf_06_unknown_gate_type() {
    // rules-complete.md TBF-06: a type outside 0..3 logs "Unknown tollgate type".
    assert_eq!(type_known(-1), Err("Unknown tollgate type"));
    assert_eq!(type_known(4), Err("Unknown tollgate type"));
    assert!((0..=3).all(|t| type_known(t).is_ok()));
}

#[test]
fn tbf_11_gate_message() {
    // rules-complete.md TBF-11: an automatic start also shows "toll_start_automatic".
    assert_eq!(start_message(1, true), Some("toll_start_automatic"));
    assert_eq!(start_message(1, false), None);
    assert_eq!(start_message(0, true), None);
}

#[test]
fn tbf_13_activate_by_type() {
    // rules-complete.md TBF-13: one-time pays the toll with the fraction dropped; start stores the node; end pays the route
    // amount; oversize does nothing; any other type is unknown.
    assert_eq!(activate_by_type(0, 7.9), Activation::Pay(7));
    assert_eq!(activate_by_type(1, 7.9), Activation::StoreStart);
    assert_eq!(activate_by_type(2, 0.066), Activation::PayDistance);
    assert_eq!(activate_by_type(3, 7.9), Activation::Nothing);
    assert_eq!(activate_by_type(-1, 7.9), Activation::Unknown);
}

#[test]
fn tbf_14_pay_step() {
    // rules-complete.md TBF-14: A < 0 pays nothing; an employer-paid job moves no money; A = 0 still runs the paid branch.
    assert_eq!(pay_step(-1, false), Pay::Refused);
    assert_eq!(pay_step(5, true), Pay::ByEmployer);
    assert_eq!(pay_step(5, false), Pay::Expense(5));
    assert_eq!(pay_step(0, false), Pay::Expense(0));
}

#[test]
fn tbf_15_toll_amount() {
    // rules-complete.md TBF-15: A = ceil(D x rate / 1000) for the route length D in meters and the rate 0.066 USD/km; no stored
    // start gives 0.
    assert_eq!(distance_toll(20.0, 0.066, true), 2);
    assert_eq!(distance_toll(10.0, 0.066, true), 1);
    assert_eq!(distance_toll(0.0, 0.066, true), 0);
    assert_eq!(distance_toll(20.0, 0.066, false), 0);
}

#[test]
fn tbf_16_override_from_trigger() {
    // rules-complete.md TBF-16: toll_onetime / toll_start / toll_end set type 0 / 1 / 2 and the toll to the first number (0 if
    // none); a negative value is rejected; an oversize gate is never overridden.
    assert_eq!(override_gate((-1, 0.0), "toll_onetime", Some(5.0)), (0, 5.0));
    assert_eq!(override_gate((-1, 0.0), "toll_start", None), (1, 0.0));
    assert_eq!(override_gate((-1, 0.0), "toll_end", Some(0.066)), (2, 0.066));
    assert_eq!(override_gate((1, 2.0), "toll_end", Some(-1.0)), (1, 2.0));
    assert_eq!(override_gate((3, 0.0), "toll_onetime", Some(5.0)), (3, 0.0));
}

#[test]
fn tbf_21_route_task() {
    // rules-complete.md TBF-21: the end gate asks the route planner for a route from the stored start node, planner mode 3.
    assert_eq!(ROUTE_MODE, 3);
}

#[test]
fn tbf_22_toll_prompt_pending() {
    // rules-complete.md TBF-22: while the route is pending the end prompt shows "Calculating toll"; an automatic start shows
    // "toll_start_automatic".
    assert_eq!(prompt_key(2, false, true), "Calculating toll");
    assert_eq!(prompt_key(1, true, false), "toll_start_automatic");
}

#[test]
fn tbf_25_trigger_action_names() {
    // rules-complete.md TBF-25: the handler takes toll_*, _pay_toll, _park_toll, _park_check and check_and.
    for a in ["toll_onetime", "toll_start", "toll_end", "_pay_toll", "_park_toll", "_park_check", "check_and"] {
        assert!(toll_action_known(a), "{a}");
    }
    assert!(!toll_action_known("offence"));
}

#[test]
fn tbf_26_statistics_hook() {
    // rules-complete.md TBF-26: the statistics hook counts kinds 0 and 5 only.
    let counted: Vec<u32> = (0..14).filter(|k| counts_for_statistics(*k)).collect();
    assert_eq!(counted, [0, 5]);
}

#[test]
fn tbf_41_ferry_train_telemetry() {
    // rules-complete.md TBF-41: telemetry player.use.ferry or player.use.train.
    assert_eq!(ferry_event(false), "player.use.ferry");
    assert_eq!(ferry_event(true), "player.use.train");
}

#[test]
fn tbf_42_job_sync_queue() {
    // rules-complete.md TBF-42: only a valid-cargo job enters the queue.
    assert!(queues_job_sync(true));
    assert!(!queues_job_sync(false));
}

#[test]
fn tbf_57_trailer_count() {
    // rules-complete.md TBF-57: trailer_count is bobtail 0, one trailer 1, a double 2.
    assert_eq!([trailer_count(0), trailer_count(1), trailer_count(2)], [0, 1, 2]);
}

#[test]
fn tbf_60_safe_places() {
    // rules-complete.md TBF-60: the player safe-place sampler stores up to 4 places.
    assert_eq!(SAFE_PLACES_MAX, 4);
}

#[test]
fn tbf_27_truck_mode_is_kind_zero() {
    // rules-complete.md TBF-27 and R5-3 (RUN RQ-1211-RT3): kinds 0 truck, 1 bus, 2 car, 3 none; truck mode is kind 0 or no vehicle.
    assert!(is_truck_mode(Some(0)) && is_truck_mode(None));
    assert!(!is_truck_mode(Some(1)) && !is_truck_mode(Some(2)));
}
