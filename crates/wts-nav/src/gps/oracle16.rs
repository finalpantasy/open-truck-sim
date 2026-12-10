//! Oracle test vectors of `gps-complete.md` 16.1 (tables gps-time, gps-edgecost, gps-ferrycost, gps-paneltime/dist),
//! run against our cost and shown functions. Rows are values the stock function printed in the CPU oracle.

use super::cost::*;

fn near(a: f32, b: f32, what: &str) {
    assert!((a - b).abs() <= 2e-4 * b.abs().max(1.0), "{what}: got {a}, want {b}");
}

/// v0 for the "class 0" rows: country rural limit 24.5872, vmax 30.6.
fn rural() -> f32 {
    base_speed(true, Some(24.5872), None, 30.6)
}

#[test]
fn s16_1_driving_time_rows_both_sets() {
    // gps-complete 16.1 (gps-time.tsv), truck, D = 100.
    let d = 100.0;
    let all = flag::SEMAPHORE | flag::STOP | flag::OWN_TURN | flag::OPP_TURN;
    for (flags, time, routing, what) in [
        (0, 4.519_063_5, 4.519_063_5, "none"),
        (all, 134.519_06, 214.519_06, "all four events"),
        (flag::SLOW, 5.316_545, 18.076_254, "slow-time, rural limit"),
        (flag::NARROW, 5.083_946, 5.083_946, "narrow"),
    ] {
        near(drive_time(d, rural(), flags, &TIME), time, what);
        near(drive_time(d, rural(), flags, &ROUTING), routing, what);
    }
    // semaphore / stop / own / opposite: waits added after the division.
    for (f, t, r) in [(flag::SEMAPHORE, 60.0, 90.0), (flag::STOP, 30.0, 60.0), (flag::OWN_TURN, 10.0, 15.0), (flag::OPP_TURN, 30.0, 45.0)] {
        near(drive_time(d, rural(), f, &TIME) - 4.519_063_5, t, "time wait");
        near(drive_time(d, rural(), f, &ROUTING) - 4.519_063_5, r, "routing wait");
    }
}

#[test]
fn s16_1_slow_in_city_uses_the_urban_limit_and_one_factor() {
    let urban = base_speed(true, Some(15.6464), None, 30.6);
    // The table row is flag word 0x5000005 of gps-time.tsv: city, slow and narrow together (x 0.8 x 0.85 once).
    let f = flag::SLOW | flag::CITY | flag::NARROW;
    near(drive_time(100.0, urban, f, &TIME), 9.398_891, "time");
    near(drive_time(100.0, urban, f, &ROUTING), 31.956_232, "routing");
}

#[test]
fn s16_1_limit_floor_clamp_and_missing_limits() {
    let t = |v0: f32| drive_time(100.0, v0, 0, &TIME);
    near(t(base_speed(true, Some(1.0), None, 30.6)), 40.0, "limit 1.0 floors at 2.777778");
    near(t(base_speed(true, Some(40.0), None, 30.6)), 3.631_082_3, "limit 40 clamps to 30.6");
    near(t(base_speed(true, Some(0.0), None, 30.6)), 3.631_082_3, "limit 0.0 runs at vmax (16.3 O4)");
    near(t(base_speed(true, None, None, 30.6)), 13.333_332, "class absent from the country");
    near(100.0 / V_NO_ITEM, 5.813_953_4, "no item info: D / 17.2");
}

#[test]
fn s16_1_prefab_edge_cost_rows() {
    // gps-complete 16.1 (gps-edgecost.tsv): mode 0, truck, L = 100, unknown class with lowest limit 1.0 -> V_MIN.
    let p = Params::default();
    let v0 = base_speed(false, None, Some(1.0), 30.6);
    near(v0, V_MIN, "prefab lowest limit floors");
    near(ground(&p, 100.0, 20.0, v0, 0).cost, 8_160.000_5, "plain");
    near(ground(&p, 100.0, 20.0, v0, flag::ROUNDABOUT).cost, 16_320.001, "roundabout");
    near(ground_mode(&p, 3, 100.0, 20.0, v0, 0), 666.666_7, "mode 3 plain");
    near(ground_mode(&p, 3, 100.0, 20.0, v0, flag::ROUNDABOUT), 1_333.333_4, "mode 3 roundabout");
    near(ground_mode(&p, 4, 100.0, 20.0, v0, 0), 666.666_7, "mode 4 plain");
    near(ground(&p, 100.0, 20.0, v0, flag::GPS_AVOID).cost, 14_826.667, "nav-mode avoid, roundabout multiplier not applied");
    near(ground(&p, 100.0, 20.0, v0, flag::GPS_AVOID | flag::ROUNDABOUT).cost, 14_826.667, "avoid + roundabout (16.3 O5)");
}

#[test]
fn s16_1_ferry_cost_rows() {
    // gps-complete 16.1 (gps-ferrycost.tsv), mode 0, vmax 30.6.
    let p = Params::default();
    near(ferry(&p, 0, 81.503_654, 35.0), 21_419.998, "612 T");
    near(ferry(&p, 0, 1_000.0, 10.0), 6_666.666_5, "20 L / 3 over 612 T");
    near(ferry(&p, 0, 5_000.0, 35.0), 33_333.332, "20 L / 3");
    near(ferry(&p, 3, 81.503_654, 35.0), 543.357_7, "mode 3, T unused");
    near(ferry(&p, 4, 81.503_654, 10.0), 543.357_7, "mode 4, T unused");
    near(land_ferry(&p, 0, 81.503_654, 3.0, 3.0), 897.844_24, "land-ferry both slow");
    near(land_ferry(&p, 0, 81.503_654, 20.0, 3.0), 5_985.628_4, "either item tc 20");
    near(land_ferry(&p, 4, 1_000.0, 3.0, 3.0), 1_000.0, "mode 4, tc 3");
}
