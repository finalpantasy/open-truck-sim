//! translate-t5 functions against the stock function in the emulator (bit for bit over the oracle sweeps) and the
//! native routines they bind (`modff`, `sinf`) against the stock routines. Every test skips with a message when the
//! game (ROADWRIGHT_GAME_DIR) or the emulator is absent; with `WTS_ORACLE_REQUIRED=1` a missing emulator fails.

use wts_oracle::{Oracle, Row, Val};
use wts_translated::live::{self, ThrottleCall};
use wts_translated::*;

fn skip() -> bool {
    if !available() {
        eprintln!("SKIPPED translate-t5 tests: {STATUS}");
    }
    !available()
}

fn exact(a: f32, b: f32) -> bool {
    a.to_bits() == b.to_bits() || (a.is_nan() && b.is_nan())
}

fn f(r: &Row, col: &str) -> f32 {
    r.cols[col].parse().unwrap_or_else(|_| panic!("{col}: {}", r.cols[col]))
}

fn emulate(case: &str, rows: &[Vec<(&'static str, Val)>]) -> Option<Vec<Row>> {
    let o = Oracle::for_test(case)?;
    Some(o.run(case, rows).expect("emulator run"))
}

// ---- native routines ----

#[test]
fn modff_and_sinf_match_stock() {
    if skip() {
        return;
    }
    let mut xs: Vec<f32> = (0..=4000).map(|i| ((i as f32 / 2000.0 - 1.0).powi(3)) * 3.0e3).collect();
    xs.extend([0.0, -0.0, 1.0, -1.0, 2.5, -2.5, 8388607.5, 8388608.0, -8388609.0, 1e30, -1e30, 1e-40, -1e-40]); // the emulator takes finite inputs only
    let rows: Vec<_> = xs.iter().map(|&x| vec![("x", Val::F32(x))]).collect();
    if let Some(out) = emulate("hle-modff", &rows) {
        for (&x, r) in xs.iter().zip(&out) {
            assert!(r.error.is_none(), "modff {x}: {:?}", r.error);
            let (fr, i) = wts_translate::rt::hle::modff(x);
            assert!(exact(fr, f(r, "y")) && exact(i, f(r, "i")), "modff {x}: ours ({fr}, {i}), stock ({}, {})", r.cols["y"], r.cols["i"]);
        }
        println!("modff: {} inputs bit exact", xs.len());
    }
    // sinf: the torque lookup's argument is (throttle - curve) times a constant, |x| well under 10.
    let xs: Vec<f32> = (0..=4000).map(|i| (i as f32 / 4000.0 * 2.0 - 1.0) * 10.0).collect();
    let rows: Vec<_> = xs.iter().map(|&x| vec![("x", Val::F32(x))]).collect();
    if let Some(out) = emulate("hle-sinf", &rows) {
        let mut differ = 0;
        for (&x, r) in xs.iter().zip(&out) {
            assert!(r.error.is_none(), "sinf {x}: {:?}", r.error);
            differ += !exact(wts_translate::rt::hle::sinf(x), f(r, "y")) as u32;
        }
        println!("sinf: {} inputs, {differ} differ", xs.len());
        assert_eq!(differ, 0, "native sinf differs from stock");
    }
}

// ---- effective throttle (3.5) and engine torque (3.6) ----

const TURBO: u64 = 0x5e0d_2cd5_7ef0_2938;

fn turbo_token() -> u64 {
    wts_formats::token("turbocharger")
}

/// A made-up torque curve (31 samples rising to 1 and falling to 0).
fn curve() -> Vec<f32> {
    (0..31).map(|i| if i < 12 { i as f32 / 12.0 } else if i < 16 { 1.0 } else { ((30 - i) as f32 / 14.0).max(0.0) }).collect()
}

#[derive(Clone, Copy, Debug)]
struct ThrRow {
    gear: u32,
    v: f32,
    pedal: f32,
    rpm: f32,
    hg: f32,
    hn: f32,
    cut: bool,
    prev: f32,
    clutch: f32,
    adblue: f32,
    wear: f32,
    stalled: bool,
}

fn thr_rows() -> Vec<ThrRow> {
    let base = ThrRow { gear: 1, v: 10.0, pedal: 1.0, rpm: 1500.0, hg: 0.0, hn: 0.0, cut: false, prev: 0.0, clutch: 0.0, adblue: 1.0, wear: 0.0, stalled: false };
    let mut v = Vec::new();
    // Governor, rev limit and cut (oracle sweep ocv-eng-effthrottle).
    for gear in [0, 1] {
        for sp in [0.0, 3.0] {
            for pedal in [0.0, 0.5, 1.0] {
                for rpm in [600.0, 1500.0, 1590.0, 1650.0, 1700.0, 1950.0, 2000.0, 2050.0, 2100.0] {
                    for hg in [0.0, 100.0] {
                        for hn in [0.0, 100.0] {
                            for cut in [false, true] {
                                v.push(ThrRow { gear, v: sp, pedal, rpm, hg, hn, cut, prev: 1.0, ..base });
                            }
                        }
                    }
                }
            }
        }
    }
    // Turbo lag, AdBlue cap, wear, stalled (ocv-eng-effthrottle-lag).
    for pedal in [0.3, 1.0] {
        for prev in [0.0, 0.5] {
            for rpm in [650.0, 1000.0, 1500.0] {
                for clutch in [0.0, 0.5] {
                    for adblue in [0.0, 1.0] {
                        for wear in [0.0, 0.5, 1.5] {
                            for stalled in [false, true] {
                                v.push(ThrRow { pedal, prev, rpm, clutch, adblue, wear, stalled, ..base });
                            }
                        }
                    }
                }
            }
        }
    }
    v
}

fn omega(rpm: f32) -> f32 {
    rpm / 9.549296
}

fn ours_thr(r: &ThrRow, c: &[f32]) -> Option<(f32, f32, bool)> {
    live::effective_throttle(&ThrottleCall {
        step: 0.0055555557,
        omega: omega(r.rpm),
        engine_speed: omega(r.rpm),
        k_neutral: 0.05,
        k_gear: 0.1,
        clutch: r.clutch,
        throttle: r.prev,
        stalled: r.stalled,
        cut: r.cut,
        running: true,
        gear: r.gear,
        speed: r.v,
        pedal: r.pedal,
        wear: [r.wear, 0.0],
        adblue: r.adblue,
        kind: wts_formats::token("diesel"),
        turbo: turbo_token(),
        idle_rpm: 650.0,
        limit_rpm: 2000.0,
        limit_hyst: r.hg,
        neutral_limit_rpm: 1600.0,
        neutral_hyst: r.hn,
        volume: 14.9,
        no_adblue_limit: 0.6,
        max_torque: 2508.0,
        friction: 298.0,
        curve: c,
        friction_scale: 1.0,
        ..Default::default()
    })
}

#[test]
fn effective_throttle_bit_exact_with_stock() {
    if skip() {
        return;
    }
    assert_eq!(turbo_token(), TURBO, "the stock code compares the turbocharger token");
    let input = thr_rows();
    let c = curve();
    let rows: Vec<_> = input
        .iter()
        .map(|r| {
            let mut v = vec![
                ("gear", Val::Int(r.gear as i64)),
                ("v", Val::F32(r.v)),
                ("pedal_u", Val::F32(r.pedal)),
                ("w", Val::F32(omega(r.rpm))),
                ("hg", Val::F32(r.hg)),
                ("hn", Val::F32(r.hn)),
                ("cut", Val::Int(r.cut as i64)),
                ("prev", Val::F32(r.prev)),
                ("clutch", Val::F32(r.clutch)),
                ("adblue", Val::F32(r.adblue)),
                ("wear", Val::F32(r.wear)),
                ("stalled", Val::Int(r.stalled as i64)),
            ];
            for (i, x) in c.iter().enumerate() {
                v.push((CURVE_VARS[i], Val::F32(*x)));
            }
            v
        })
        .collect();
    let Some(out) = emulate("translate-effthrottle", &rows) else { return };
    for (r, o) in input.iter().zip(&out) {
        assert!(o.error.is_none(), "{r:?}: {:?}", o.error);
        let (t, u, cut) = ours_thr(r, &c).unwrap_or_else(|| panic!("{r:?}: translated call stopped"));
        assert!(exact(t, f(o, "T")) && exact(u, f(o, "u_eff")) && cut == (f(o, "cut_after") != 0.0), "{r:?}: ours ({t}, {u}, {cut}), stock {:?}", o.cols);
    }
    println!("effective_throttle: {} rows bit exact (torque, effective throttle, cut)", input.len());
}

const CURVE_VARS: [&str; 31] = [
    "c0", "c1", "c2", "c3", "c4", "c5", "c6", "c7", "c8", "c9", "c10", "c11", "c12", "c13", "c14", "c15", "c16", "c17", "c18", "c19", "c20",
    "c21", "c22", "c23", "c24", "c25", "c26", "c27", "c28", "c29", "c30",
];

/// Where our clean 3.5 rule differs from the translated stock function over the same rows (reported, not asserted:
/// the stock function is the reference).
#[test]
fn effective_throttle_vs_ours() {
    if skip() {
        return;
    }
    use wts_drive::drivetrain_engine::{effective_throttle, ThrottleEngine, ThrottleIn};
    let c = curve();
    let (mut n, mut differ, mut worst, mut first) = (0, 0, 0.0f32, Vec::new());
    for r in thr_rows().iter().filter(|r| !r.stalled) {
        let (_, u, cut) = ours_thr(r, &c).unwrap();
        let e = ThrottleEngine {
            electric: false,
            turbo: true,
            volume: 14.9,
            rpm_limit: 2000.0,
            rpm_limit_neutral: 1600.0,
            hysteresis: r.hg,
            hysteresis_neutral: r.hn,
            no_adblue_power_limit: 0.6,
        };
        let i = ThrottleIn {
            gear: r.gear as i32,
            speed_ms: r.v,
            pedal: r.pedal,
            rpm: omega(r.rpm) * 9.549296,
            idle_eff: 650.0,
            k_neutral: 0.05,
            k_gear: 0.1,
            cut: r.cut,
            prev: r.prev,
            clutch_pedal: r.clutch,
            adblue_left: r.adblue,
            running: true,
            h: 0.0055555557,
        };
        let (uc, cutc) = effective_throttle(&e, &i);
        n += 1;
        let d = (u - uc).abs();
        if d > 0.0 || cut != cutc {
            differ += 1;
            worst = worst.max(d);
            if first.len() < 5 {
                first.push(format!("{r:?}: stock ({u}, {cut}), ours ({uc}, {cutc})"));
            }
        }
    }
    println!("effective_throttle: ours differs from the translated stock function on {differ} of {n} rows (max {worst})");
    for l in first {
        println!("  {l}");
    }
}

// ---- brake temperature step (BT-5) ----

fn btemp_rows() -> Vec<[f32; 8]> {
    let mut v = Vec::new();
    for t0 in [37.0, 100.0, 199.0, 250.0, 0.0] {
        for sp in [0.0, 13.4, 26.8, -26.8] {
            for u in [0.0, 0.5, 1.0] {
                for dt in [0.0, 0.0166667, 1.0, 100.0] {
                    for amb in [20.0, 37.0, -10.0] {
                        v.push([t0, sp, u, dt, amb, 200.0, 0.01, 4.0]);
                    }
                }
            }
        }
    }
    for (tmax, cool, warm) in [(100.0, 0.05, 2.0), (650.0, 0.002, 9.0)] {
        for t0 in [37.0, 90.0, 400.0] {
            v.push([t0, 20.0, 0.7, 0.0166667, 25.0, tmax, cool, warm]);
        }
    }
    v
}

#[test]
fn brake_temperature_step_bit_exact_with_stock() {
    if skip() {
        return;
    }
    let input = btemp_rows();
    let names = ["T0", "v", "u", "dt", "amb", "tmax", "cool", "warm"];
    let rows: Vec<_> = input.iter().map(|r| names.iter().zip(r).map(|(n, x)| (*n, Val::F32(*x))).collect()).collect();
    let Some(out) = emulate("ocv-brk-temp", &rows) else { return };
    for (r, o) in input.iter().zip(&out) {
        assert!(o.error.is_none(), "{r:?}: {:?}", o.error);
        let [t, sp, u, dt, amb, tmax, cool, warm] = *r;
        let ours = live::brake_temperature_step(t, sp, u, dt, amb, tmax, cool, warm).unwrap_or_else(|| panic!("{r:?}: stopped"));
        assert!(exact(ours, f(o, "T1")), "{r:?}: ours {ours}, stock {}", o.cols["T1"]);
    }
    println!("brake_temperature_step: {} rows bit exact", input.len());
}

#[test]
fn brake_temperature_step_vs_ours() {
    if skip() {
        return;
    }
    let (mut differ, mut worst, mut n) = (0, 0.0f32, 0);
    for [t, sp, u, dt, amb, tmax, cool, warm] in btemp_rows() {
        let s = live::brake_temperature_step(t, sp, u, dt, amb, tmax, cool, warm).unwrap();
        let c = wts_drive::brake_torque::temperature_step(t, sp, u, dt, amb, tmax, cool, warm);
        n += 1;
        if s.to_bits() != c.to_bits() {
            differ += 1;
            worst = worst.max((s - c).abs() / s.abs().max(1.0));
        }
    }
    println!("brake_temperature_step: ours differs from the translated stock function on {differ} of {n} rows (max relative {worst:e})");
}
