//! translate-t8 functions (clutch coupling strength and lock-up state 4.1/4.3, the implicit engine-speed update 4.2
//! path B, the automatic-shift closing rate 4.8) against the stock function in the emulator, bit for bit over the
//! sweeps of the oracle cases `drivetrain-clutchk`, `drivetrain-clutchk-tc`, `drivetrain-implicit` and
//! `drivetrain-closerate`. Every test skips with a message when the game (ROADWRIGHT_GAME_DIR) or the emulator is
//! absent; with `WTS_ORACLE_REQUIRED=1` a missing emulator fails.
//!
//! Constants of the oracle fixture, passed the same way here: engine torque 2508, idle 650, limit 2000 and the six
//! clutch viscosities 1, 10, 0.5, 10, 0.2, 10 (the case files carry them as fixed engine and physics-data values).

use wts_oracle::{Oracle, Row, Val};
use wts_translated::live::{self, ClutchIn};
use wts_translated::*;

fn skip() -> bool {
    if !available() {
        eprintln!("SKIPPED translate-t8 tests: {STATUS}");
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

/// The case files print `rpm / 9.549296` in double precision and store the single-precision result.
fn rad(rpm: f32) -> f32 {
    (f64::from(rpm) / 9.549296) as f32
}

#[derive(Clone, Copy, Debug)]
struct R {
    p: f32,
    auto: i64,
    rpm: f32,
    stall: f32,
    lockgear: i64,
    gear: i64,
    cls: i64,
    pedal: f32,
    inhibit: i64,
    l: f32,
    kind: i64,
    q: f32,
}

const BASE: R = R { p: 0.0, auto: 1, rpm: 1150.0, stall: 0.0, lockgear: 0, gear: 3, cls: 0, pedal: 0.0, inhibit: 0, l: 0.0, kind: 1776064420, q: 1.0 };
const STEP: f32 = 0.0055555557;
const DIESEL_ELECTRIC: [i64; 2] = [1776064420, 1546892239623];
const VISCOSITY: [f32; 6] = [1.0, 10.0, 0.5, 10.0, 0.2, 10.0];

fn clutch_in(r: &R) -> ClutchIn {
    ClutchIn {
        pedal_value: r.p,
        step: STEP,
        cold_boost: 0.0,
        omega: rad(r.rpm),
        pedal: r.pedal,
        lockup: r.l,
        inhibit: r.inhibit != 0,
        gear: r.gear as i32,
        stall_torque_ratio: r.stall,
        lock_gear: r.lockgear as u32,
        class: r.cls as u64,
        kind: r.kind as u64,
        torque: 2508.0,
        idle_rpm: 650.0,
        limit_rpm: 2000.0,
        viscosity: VISCOSITY,
        auto_clutch: r.auto != 0,
        pedal_range: r.q,
    }
}

fn clutch_vals(r: &R) -> Vec<(&'static str, Val)> {
    vec![
        ("p", Val::F32(r.p)),
        ("auto", Val::Int(r.auto)),
        ("rpm", Val::F32(r.rpm)),
        ("stall", Val::F32(r.stall)),
        ("lockgear", Val::Int(r.lockgear)),
        ("gear", Val::Int(r.gear)),
        ("cls", Val::Int(r.cls)),
        ("pedal", Val::F32(r.pedal)),
        ("inhibit", Val::Int(r.inhibit)),
        ("L", Val::F32(r.l)),
        ("type", Val::Int(r.kind)),
        ("q", Val::F32(r.q)),
    ]
}

fn clutchk_rows() -> Vec<R> {
    let mut v = Vec::new();
    for auto in [0, 1] {
        for p in [0.0, 0.5, 1.0] {
            for rpm in [100.0, 400.0, 650.0, 780.0, 1150.0, 2000.0] {
                for q in [0.1, 1.0] {
                    for kind in DIESEL_ELECTRIC {
                        v.push(R { auto, p, rpm, q, kind, ..BASE });
                    }
                }
            }
        }
    }
    v
}

fn tc_rows() -> Vec<R> {
    let mut v = Vec::new();
    for lockgear in [0, 2] {
        for gear in [1, 2, -2, 5] {
            for cls in [0, 1687026487773] {
                for rpm in [600.0, 650.0, 700.0, 1500.0, 2000.0] {
                    for pedal in [0.0, 0.5] {
                        for inhibit in [0, 1] {
                            for l in [0.0, 0.5, 0.999] {
                                v.push(R { stall: 1.8, auto: 1, lockgear, gear, cls, rpm, pedal, inhibit, l, ..BASE });
                            }
                        }
                    }
                }
            }
        }
    }
    v
}

fn check_clutch(case: &str, input: Vec<R>) {
    let rows: Vec<_> = input.iter().map(clutch_vals).collect();
    let Some(out) = emulate(case, &rows) else { return };
    for (r, o) in input.iter().zip(&out) {
        assert!(o.error.is_none(), "{r:?}: {:?}", o.error);
        let (k, l) = live::clutch_strength(&clutch_in(r)).unwrap_or_else(|| panic!("{r:?}: translated call stopped"));
        assert!(exact(k, f(o, "K")), "{r:?}: K translated {k}, stock {}", o.cols["K"]);
        assert!(exact(l, f(o, "L_after")), "{r:?}: lock-up translated {l}, stock {}", o.cols["L_after"]);
    }
    println!("clutch_strength ({case}): {} rows bit exact (K and lock-up state after)", input.len());
}

#[test]
fn clutch_strength_bit_exact_with_stock() {
    if skip() {
        return;
    }
    check_clutch("drivetrain-clutchk", clutchk_rows());
}

#[test]
fn clutch_strength_converter_bit_exact_with_stock() {
    if skip() {
        return;
    }
    check_clutch("drivetrain-clutchk-tc", tc_rows());
}

#[test]
fn clutch_engine_speed_bit_exact_with_stock() {
    if skip() {
        return;
    }
    let mut input = Vec::new();
    for e in [0.0, 0.1, 0.5, 1.0] {
        for rpm in [650.0, 1200.0, 1800.0] {
            for wc_rpm in [0.0, 1200.0, 1500.0] {
                for tnet in [-300.0, 0.0, 1500.0] {
                    for auto in [0, 1] {
                        input.push((e, rpm, wc_rpm, tnet, auto));
                    }
                }
            }
        }
    }
    let rows: Vec<_> = input
        .iter()
        .map(|&(e, rpm, wc_rpm, tnet, auto)| {
            vec![("e", Val::F32(e)), ("rpm", Val::F32(rpm)), ("wc_rpm", Val::F32(wc_rpm)), ("tnet", Val::F32(tnet)), ("auto", Val::Int(auto))]
        })
        .collect();
    let Some(out) = emulate("drivetrain-implicit", &rows) else { return };
    for (&(e, rpm, wc_rpm, tnet, auto), o) in input.iter().zip(&out) {
        assert!(o.error.is_none(), "{:?}: {:?}", (e, rpm, wc_rpm, tnet, auto), o.error);
        let i = clutch_in(&R { rpm, auto, ..BASE });
        let w = live::clutch_engine_speed(&i, e, 5.06, rad(wc_rpm), tnet).unwrap_or_else(|| panic!("{:?}: translated call stopped", (e, rpm, wc_rpm, tnet, auto)));
        assert!(exact(w, f(o, "w_e_new_rpm_x")), "{:?}: translated {w}, stock {}", (e, rpm, wc_rpm, tnet, auto), o.cols["w_e_new_rpm_x"]);
    }
    println!("clutch_engine_speed: {} rows bit exact", input.len());
}

#[test]
fn clutch_close_rate_bit_exact_with_stock() {
    if skip() {
        return;
    }
    let petrol = wts_formats::token("petrol") as i64;
    let mut input = Vec::new();
    for slow in [0, 1] {
        for kind in [DIESEL_ELECTRIC[0], DIESEL_ELECTRIC[1], petrol] {
            for stall in [0.0, 1.8] {
                for st in [0.5, 1.0] {
                    for auto in [0, 1] {
                        for rpm in [0.0, 450.0, 500.0, 650.0, 700.0, 800.0, 1000.0] {
                            for boost in [0.0, 100.0] {
                                input.push((slow, kind, stall, st, auto, rpm, boost));
                            }
                        }
                    }
                }
            }
        }
    }
    let rows: Vec<_> = input
        .iter()
        .map(|&(slow, kind, stall, st, auto, rpm, boost)| {
            vec![("slow", Val::Int(slow)), ("type", Val::Int(kind)), ("stall", Val::F32(stall)), ("st", Val::F32(st)), ("auto", Val::Int(auto)), ("rpm", Val::F32(rpm)), ("boost", Val::F32(boost))]
        })
        .collect();
    let Some(out) = emulate("drivetrain-closerate", &rows) else { return };
    let (mut switched, mut boosted) = (0, 0);
    for (&(slow, kind, stall, st, auto, rpm, boost), o) in input.iter().zip(&out) {
        let id = (slow, kind, stall, st, auto, rpm, boost);
        assert!(o.error.is_none(), "{id:?}: {:?}", o.error);
        let want = f(o, "rate_per_s");
        let r = live::clutch_close_rate(slow != 0, auto != 0, kind as u64, rad(rpm), boost, 650.0, stall, st).unwrap_or_else(|| panic!("{id:?}: translated call stopped"));
        assert!(exact(r, want), "{id:?}: translated {r}, stock {}", o.cols["rate_per_s"]);
        boosted += usize::from(boost > 0.0);
        // The switch the truck calls (no cold boost, diesel token for every engine but electric, launch flag from the
        // controller): rows with no boost and a diesel or electric engine, or petrol answered by the diesel token.
        if boost == 0.0 {
            let k = wts_drive::drivetrain_ctl::Kind { electric: kind == DIESEL_ELECTRIC[1], converter: stall > 0.0 };
            // down_n 0 and rpm_c 1 make the launch flag false; rpm_c 0 with launch makes it true.
            let s = wts_drive::translated::engage_rate(k, stall, st, slow != 0, 0.0, 0.0, auto != 0, rad(rpm), 650.0);
            assert!(exact(s, want), "{id:?}: switch {s}, stock {}", o.cols["rate_per_s"]);
            switched += 1;
        }
    }
    println!("clutch_close_rate: {} rows bit exact (diesel, electric, petrol; boost 0 and 100), {switched} through the wts-drive switch, {boosted} with a boost", input.len());
}

#[test]
fn clutch_strength_switch_vs_stock() {
    if skip() {
        return;
    }
    use wts_drive::drivetrain_engine::Kind;
    let input = clutchk_rows();
    let rows: Vec<_> = input.iter().map(clutch_vals).collect();
    let Some(out) = emulate("drivetrain-clutchk", &rows) else { return };
    let v = wts_drive::drivetrain_stall::Viscosity { manual: VISCOSITY[0], manual_connected: VISCOSITY[1], clutch: VISCOSITY[2], clutch_connected: VISCOSITY[3], converter: VISCOSITY[4], converter_locked: VISCOSITY[5] };
    let (mut same, mut near, mut worst) = (0, 0, 0.0f32);
    for (r, o) in input.iter().zip(&out) {
        let i = wts_drive::translated::ClutchIn {
            kind: if r.kind == DIESEL_ELECTRIC[1] { Kind::Electric } else { Kind::Diesel },
            stall_ratio: r.stall,
            auto_clutch: r.auto != 0,
            p: r.p,
            lock: r.l,
            inhibit: false,
            gear: r.gear as i32,
            lock_gear: 0,
            standard: false,
            omega_e: rad(r.rpm),
            idle: 650.0,
            rpm_limit: 2000.0,
            t_max: 2508.0,
            viscosity: v,
            pedal_range: r.q,
            h: STEP,
        };
        let (k, _) = wts_drive::translated::clutch_strength(&i);
        let want = f(o, "K");
        if exact(k, want) {
            same += 1;
        } else {
            near += 1;
            worst = worst.max(((k - want) / want).abs());
        }
    }
    println!("clutch_strength switch: {same} of {} rows bit equal to stock", input.len());
    assert_eq!(near, 0, "switch differs from stock (worst relative {worst:e})");
}

#[test]
fn powf_matches_stock() {
    if skip() {
        return;
    }
    // The clutch strength raises the clamped speed ratio (0.2 to 1) to 2.5 - 0.4 q, q in 0.1 to 1; a sweep beyond it.
    let mut pairs = Vec::new();
    for i in 0..=800 {
        let x = 0.2 + 0.8 * i as f32 / 800.0;
        for q in [0.1f32, 0.25, 0.5, 0.75, 1.0] {
            pairs.push((x, 2.5 - 0.4 * q));
        }
    }
    for x in [0.0f32, 0.1, 1.5, 2.0, 7.0] {
        for y in [0.5f32, 1.0, 2.1, 3.0] {
            pairs.push((x, y));
        }
    }
    let rows: Vec<_> = pairs.iter().map(|&(x, y)| vec![("x", Val::F32(x)), ("y", Val::F32(y))]).collect();
    if let Some(out) = emulate("hle-powf", &rows) {
        let mut differ = 0;
        for (&(x, y), r) in pairs.iter().zip(&out) {
            assert!(r.error.is_none(), "powf {x} {y}: {:?}", r.error);
            differ += !exact(wts_translate::rt::hle::powf(x, y), f(r, "r")) as u32;
        }
        println!("powf: {} inputs, {differ} differ", pairs.len());
        assert_eq!(differ, 0, "native powf differs from stock");
    }
}
