//! One test per rules-complete.md fuel rule (the parity scanner credits at most two ids per test). Every number
//! below is stated in the spec text (b5, b6, b8, b10, b11); no value is chosen to make a test pass.

use wts_rules::fuel_rules::*;

#[test]
fn fuel_03_capacity_refresh() {
    // rules-complete.md FUEL-03: accessory tank sum replaces the chassis size; AdBlue the same when the sum is above 0;
    // adblue_consumption <= 0 sets the AdBlue capacity to 0.
    assert_eq!(
        capacities(100.0, &[150.0, 100.0], 80.0, &[], 0.05),
        (250.0, 80.0)
    );
    assert_eq!(
        capacities(100.0, &[], 80.0, &[40.0, 10.0], 0.05),
        (100.0, 50.0)
    );
    assert_eq!(capacities(100.0, &[], 80.0, &[40.0], 0.0).1, 0.0);
}

#[test]
fn fuel_15_simple_idle_drain() {
    // rules-complete.md FUEL-15: option off, engine on, speed <= 1 km/h; one hour of diesel idle (2.1 L/h) on C = 100.
    assert!((simple_idle_drain(0.5, 2.1, 100.0, 60.0, true, 0.0) - 0.479).abs() < 1e-6);
    assert_eq!(simple_idle_drain(0.5, 2.1, 100.0, 60.0, true, 5.0), 0.5);
    assert_eq!(simple_idle_drain(0.5, 2.1, 100.0, 60.0, false, 0.0), 0.5);
}

#[test]
fn fuel_46_ecodriving_factor() {
    // rules-complete.md FUEL-46: e = (1 - v(rank)) / (1 - 0.35), 1.5385 at rank 0 and 1.0 at rank 6; no profile 1.
    let table = [0.10, 0.15, 0.20, 0.25, 0.30, 0.35];
    assert!((ecodriving_factor(&table, Some(0)) - 1.5385).abs() < 1e-4);
    assert!((ecodriving_factor(&table, Some(6)) - 1.0).abs() < 1e-6);
    assert_eq!(ecodriving_factor(&table, None), 1.0);
}

#[test]
fn fuel_47_garage_discount() {
    // rules-complete.md FUEL-47: item kind 35 pays x (1 - 0.15); any other kind pays the plain price.
    assert!((station_price(2.0, 35, 0.15) - 1.7).abs() < 1e-6);
    assert_eq!(station_price(2.0, 1, 0.15), 2.0);
}

#[test]
fn fuel_32_refuel_to_full_charge() {
    // rules-complete.md FUEL-32: money = trunc(price * (1 - f_old) * C).
    assert_eq!(refuel_to_full_cost(2.0, 0.5, 100.0), 100);
    assert_eq!(refuel_to_full_cost(1.542, 0.25, 400.0), 462);
}

#[test]
fn fuel_53_assistance_minutes() {
    // rules-complete.md FUEL-53: the time pass is seconds / 60 minutes, truncated.
    assert_eq!(assistance_minutes(1800.0), 30);
    assert_eq!(assistance_minutes(119.0), 1);
}

#[test]
fn fuel_49_service_mode_selector() {
    // rules-complete.md FUEL-49: services trigger item types 0 (refuel, not electric), 1, 2, 5, 7, 8 select modes 24, 1, 7, 11, 6, 15.
    let want = [
        (0u8, Some(24u32)),
        (1, Some(1)),
        (2, Some(7)),
        (5, Some(11)),
        (7, Some(6)),
        (8, Some(15)),
        (3, None),
    ];
    for (t, m) in want {
        assert_eq!(service_mode(t, false), m, "type {t}");
    }
    assert_eq!(service_mode(0, true), None);
}

#[test]
fn fuel_28_counter_before_test() {
    // rules-complete.md FUEL-28 (RUN RQ-1211-RT1): the counter is incremented first, then tested "< 10": counters 1 to 9 are
    // the 9 slow steps (0.618034 L whatever the capacity), 10 and up the fast step (16.18034 L at C >= 100, else 1.618034 L).
    let mut counter = 0;
    let mut slow = 0;
    for _ in 0..12 {
        counter = refuel_counter_next(counter, true);
        let l = refuel_step(counter, 400.0, 1000.0, 1.0).0;
        if l == 0.618034 {
            slow += 1;
        } else {
            assert_eq!(l, 16.18034);
        }
    }
    assert_eq!(slow, 9);
    assert_eq!(refuel_step(9, 50.0, 1000.0, 1.0).0, 0.618034);
    assert_eq!(refuel_step(10, 50.0, 1000.0, 1.0).0, 1.618034);
    assert_eq!(refuel_step(10, 100.0, 1000.0, 1.0).0, 16.18034);
    assert_eq!(refuel_counter_next(7, false), 0);
}
