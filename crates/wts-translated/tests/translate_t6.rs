//! translate-t6 functions against the stock function in the emulator (bit for bit over the oracle sweeps), and the
//! native routines they bind (`tanf`) against the stock routine. Every test skips with a message when the game
//! (ROADWRIGHT_GAME_DIR) or the emulator is absent; with `WTS_ORACLE_REQUIRED=1` a missing emulator fails.

use wts_oracle::{Oracle, Row, Val};
use wts_translated::live::{self, AntiSlipCall, AntiSlipWheel};
use wts_translated::*;

fn skip() -> bool {
    if !available() {
        eprintln!("SKIPPED translate-t6 tests: {STATUS}");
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

#[test]
fn tanf_matches_stock() {
    if skip() {
        return;
    }
    // The anti-slip step takes the tangent of the steering lock angle: |x| well under 2.
    let mut xs: Vec<f32> = (0..=4000).map(|i| (i as f32 / 2000.0 - 1.0) * 2.0).collect();
    xs.extend([0.0, -0.0, 1e-5, -1e-5, 0.7853982, 1.5707963, -1.5707963, 3.0, 10.0, 100.0, 1e4]);
    let rows: Vec<_> = xs.iter().map(|&x| vec![("x", Val::F32(x))]).collect();
    if let Some(out) = emulate("hle-tanf", &rows) {
        let mut differ = 0;
        for (&x, r) in xs.iter().zip(&out) {
            assert!(r.error.is_none(), "tanf {x}: {:?}", r.error);
            differ += !exact(wts_translate::rt::hle::tanf(x), f(r, "y")) as u32;
        }
        println!("tanf: {} inputs, {differ} differ", xs.len());
        assert_eq!(differ, 0, "native tanf differs from stock");
    }
}

// ---- anti-slip and ABS step (5.7, GA-7.1) ----

#[derive(Clone, Copy, Debug)]
struct AsrRow {
    abs: bool,
    notplayer: bool,
    gate: f32,
    vx: f32,
    w: f32,
    u: f32,
    extra: f32,
    spd: f32,
    steer: f32,
    yaw: f32,
    lock: u32,
    wb: f32,
    trq: f32,
    bk: f32,
    lim: f32,
}

/// The sweep of oracle case ocv-drt-antislip (its defaults and value lists), plus the ABS gate and settings off.
fn asr_rows() -> Vec<AsrRow> {
    let base = AsrRow { abs: true, notplayer: false, gate: 1.0, vx: 20.0, w: -40.0, u: 0.0, extra: 0.0, spd: 10.0, steer: 0.5, yaw: 0.0, lock: 40, wb: 4.0, trq: 0.1, bk: 0.0, lim: 1.0 };
    let mut v = Vec::new();
    for spd in [0.5, 5.0, 10.0, 20.0] {
        for steer in [0.5, -0.5, 0.0] {
            for yaw in [0.0, 0.05, -0.1, 0.3, -0.3] {
                for w in [-40.0, -41.6, -42.0, -50.0] {
                    for extra in [0.0, 0.2] {
                        for trq in [0.0, 0.1, 0.5] {
                            for bk in [0.0, 0.1, 0.5] {
                                for lim in [1.0, 0.6] {
                                    for notplayer in [false, true] {
                                        v.push(AsrRow { spd, steer, yaw, w, extra, trq, bk, lim, notplayer, ..base });
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    for abs in [false, true] {
        for gate in [0.0, 0.05, 0.5, 0.95] {
            for u in [0.0, 0.4, 1.0] {
                for w in [-40.0, -30.0, -45.0] {
                    v.push(AsrRow { abs, gate, u, w, extra: 0.1, yaw: 0.05, ..base });
                }
            }
        }
    }
    v
}

fn ours_asr(r: &AsrRow) -> Option<([f32; 6], [f32; 6], f32)> {
    let call = AntiSlipCall {
        anti_slip_enabled: r.abs,
        abs_enabled: r.abs,
        player: !r.notplayer,
        speed: r.spd,
        steer: r.steer,
        pedal: r.u,
        yaw_rate: r.yaw,
        lock_deg: r.lock,
        wheelbase: r.wb,
        rear_mask: 7,
        abs_mask: 0,
        drive: [1.0; 3],
        limit: r.lim,
    };
    let w = AntiSlipWheel { velocity: [0.0, r.vx], omega: r.w, radius: 0.5, tire_force: [r.bk, 0.0], force_scale: 1.0, gate: r.gate, full_brake_torque: r.trq, request: r.extra };
    let mut wheels = [w; 6];
    let mut brake = [0.0; 6];
    let m = live::anti_slip_step(&call, &mut wheels, &[true; 3], &mut brake)?;
    Some((wheels.map(|w| w.request), brake, m))
}

#[test]
fn anti_slip_step_bit_exact_with_stock() {
    if skip() {
        return;
    }
    let input = asr_rows();
    let rows: Vec<_> = input
        .iter()
        .map(|r| {
            vec![
                ("abs", Val::Int(r.abs as i64)),
                ("notplayer", Val::Int(r.notplayer as i64)),
                ("gate", Val::F32(r.gate)),
                ("vx", Val::F32(r.vx)),
                ("w", Val::F32(r.w)),
                ("u", Val::F32(r.u)),
                ("extra", Val::F32(r.extra)),
                ("spd", Val::F32(r.spd)),
                ("steer", Val::F32(r.steer)),
                ("yaw", Val::F32(r.yaw)),
                ("lock", Val::Int(r.lock as i64)),
                ("wb", Val::F32(r.wb)),
                ("trq", Val::F32(r.trq)),
                ("bk", Val::F32(r.bk)),
                ("lim", Val::F32(r.lim)),
            ]
        })
        .collect();
    let Some(out) = emulate("ocv-drt-antislip", &rows) else { return };
    for (r, o) in input.iter().zip(&out) {
        assert!(o.error.is_none(), "{r:?}: {:?}", o.error);
        let (req, brake, m) = ours_asr(r).unwrap_or_else(|| panic!("{r:?}: translated call stopped"));
        for k in 0..6 {
            assert!(exact(req[k], f(o, &format!("e{k}"))), "{r:?}: request {k} ours {}, stock {}", req[k], o.cols[&format!("e{k}")]);
        }
        for k in 0..2 {
            assert!(exact(brake[k], f(o, &format!("u{k}"))), "{r:?}: brake {k} ours {}, stock {}", brake[k], o.cols[&format!("u{k}")]);
        }
        assert!(exact(m, f(o, "lim_after")), "{r:?}: limit ours {m}, stock {}", o.cols["lim_after"]);
    }
    println!("anti_slip_step: {} rows bit exact (6 requests, 2 brake levels, throttle limit)", input.len());
}

// ---- weather grip (tire-slip Round 4 section 2) ----

/// The sweeps of oracle cases ocv-wdrv-grip and ocv-dmg-grip: (wet, spd, wg, xa, xb).
fn grip_rows(wet: &[f32], spd: &[f32], wg: &[f32], xa: &[f32], xb: &[f32]) -> Vec<[f32; 5]> {
    let mut v = Vec::new();
    for &a in wet {
        for &b in spd {
            for &c in wg {
                for &d in xa {
                    for &e in xb {
                        v.push([a, b, c, d, e]);
                    }
                }
            }
        }
    }
    v
}

#[test]
fn weather_grip_bit_exact_with_stock() {
    if skip() {
        return;
    }
    let cases = [
        ("ocv-wdrv-grip", grip_rows(&[0.0, 0.1, 0.25, 0.5, 0.75, 1.0], &[0.0, 10.0, 25.0], &[0.6, 1.0, 1.3, 1.7], &[0.0, 0.2], &[0.0, 0.3])),
        ("ocv-dmg-grip", grip_rows(&[0.0, 0.25, 0.5, 1.0], &[0.0, 5.0, 10.0, 26.8, 40.0], &[0.3, 0.6, 1.0, 1.5, 2.0], &[0.0, 0.1, 0.25, 0.5], &[0.0, 0.1, 0.25, 0.5])),
    ];
    for (case, input) in cases {
        let names = ["wet", "spd", "wg", "xa", "xb"];
        let rows: Vec<_> = input.iter().map(|r| names.iter().zip(r).map(|(&n, &x)| (n, Val::F32(x))).collect()).collect();
        let Some(out) = emulate(case, &rows) else { return };
        let mut distinct = std::collections::BTreeSet::new();
        for (r, o) in input.iter().zip(&out) {
            assert!(o.error.is_none(), "{case} {r:?}: {:?}", o.error);
            let ours = live::weather_grip(r[0], r[1], &[r[2]], &[r[3]], &[r[4]]).unwrap_or_else(|| panic!("{case} {r:?}: translated call stopped"));
            assert!(exact(ours, f(o, "W")), "{case} {r:?}: ours {ours}, stock {}", o.cols["W"]);
            // Two equal tires, and empty wear lists for zero wear, give the same bits.
            assert!(exact(live::weather_grip(r[0], r[1], &[r[2]; 2], &[r[3]], &[r[4]]).unwrap(), ours), "{case} {r:?}: two tires");
            if r[3] == 0.0 && r[4] == 0.0 {
                assert!(exact(live::weather_grip(r[0], r[1], &[r[2]], &[], &[]).unwrap(), ours), "{case} {r:?}: empty wear lists");
            }
            distinct.insert(ours.to_bits());
        }
        println!("weather_grip {case}: {} rows bit exact ({} distinct W)", input.len(), distinct.len());
    }
}

// ---- road wetness step (weather-driving 1.2) ----

#[test]
fn road_wetness_step_bit_exact_with_stock() {
    if skip() {
        return;
    }
    let base = live::WetnessCall { wetness: 0.0, rain: 0.2, wet_max: 0.49, step: 0.01, wet_rate: 0.4, dry_rate: 0.01, next_wet_rate: 0.4, next_dry_rate: 0.01, transition: 0, crossfade: 0.0 };
    // ocv-wdrv-wet: wetness, rain, ceiling and frame length.
    let mut wet = Vec::new();
    for w0 in [-0.2, 0.0, 0.25, 0.49, 1.0, 1.5] {
        for r in [0.0, 0.12, 0.2, 0.314, 0.607, 0.94, 1.0] {
            for m in [0.0, 0.15, 0.49, 1.0] {
                for dt in [0.0, 0.01, 0.1, 1.0, 10.0] {
                    wet.push(live::WetnessCall { wetness: w0, rain: r, wet_max: m, step: dt, ..base });
                }
            }
        }
    }
    // ocv-wdrv-wetxf: the climate transition states and the crossfade to the next profile.
    let mut xf = Vec::new();
    for state in [0, 1, 2] {
        for f in [0.0, 0.25, 0.5, 1.0] {
            for kw2 in [0.4, 0.8] {
                for kd2 in [0.01, 0.05] {
                    for r in [0.0, 0.2] {
                        xf.push(live::WetnessCall { wetness: 0.3, rain: r, wet_max: 1.0, step: 1.0, transition: state, crossfade: f, next_wet_rate: kw2, next_dry_rate: kd2, ..base });
                    }
                }
            }
        }
    }
    for (case, input) in [("ocv-wdrv-wet", wet), ("ocv-wdrv-wetxf", xf)] {
        let rows: Vec<_> = input
            .iter()
            .map(|v| {
                vec![
                    ("w0", Val::F32(v.wetness)),
                    ("r", Val::F32(v.rain)),
                    ("m", Val::F32(v.wet_max)),
                    ("dt", Val::F32(v.step)),
                    ("kw", Val::F32(v.wet_rate)),
                    ("kd", Val::F32(v.dry_rate)),
                    ("kw2", Val::F32(v.next_wet_rate)),
                    ("kd2", Val::F32(v.next_dry_rate)),
                    ("state", Val::Int(v.transition as i64)),
                    ("xf", Val::F32(v.crossfade)),
                ]
            })
            .collect();
        let Some(out) = emulate(case, &rows) else { return };
        let mut distinct = std::collections::BTreeSet::new();
        for (v, o) in input.iter().zip(&out) {
            assert!(o.error.is_none(), "{case} {v:?}: {:?}", o.error);
            let ours = live::road_wetness_step(v).unwrap_or_else(|| panic!("{case} {v:?}: translated call stopped"));
            assert!(exact(ours, f(o, "w")), "{case} {v:?}: ours {ours}, stock {}", o.cols["w"]);
            distinct.insert(ours.to_bits());
        }
        println!("road_wetness_step {case}: {} rows bit exact ({} distinct w)", input.len(), distinct.len());
    }
}
