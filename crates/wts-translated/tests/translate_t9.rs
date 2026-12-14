//! translate-t9 functions (collision time 21.3, engine acceleration 22.2, area climate blend 4.1) against the stock
//! function in the emulator, bit for bit over the sweeps of the oracle cases `aidrive-ttc`, `aidrive-aeng` and
//! `climate-areablend`; the clean rules of the owning crates are held to the same rows. Every test skips with a
//! message when the game (ROADWRIGHT_GAME_DIR) or the emulator is absent; with `WTS_ORACLE_REQUIRED=1` a missing
//! emulator fails.
//!
//! Fixed inputs of the oracle fixtures, passed the same way here: the area blend has no vehicle (`target` null in the
//! case, camera mode 0 here, so the speed term is skipped on both sides), no area-list `last` other than 5.

use wts_oracle::{Oracle, Row, Val};
use wts_translated::live::{self, AreaBlendState};
use wts_translated::*;

fn skip() -> bool {
    if !available() {
        eprintln!("SKIPPED translate-t9 tests: {STATUS}");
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
fn collision_time_bit_exact_with_stock() {
    if skip() {
        return;
    }
    let mut input = Vec::new();
    for ao in [0.0, 1.0, -2.0] {
        for v in [5.0, 20.0, 30.0] {
            for al in [0.0, 1.0, -2.0, -5.0] {
                for vl in [0.0, 10.0, 20.0, 35.0] {
                    for gap in [-3.0, 0.0, 0.5, 6.0, 20.0, 50.0, 200.0] {
                        input.push((ao, v, al, vl, gap));
                    }
                }
            }
        }
    }
    let rows: Vec<_> = input
        .iter()
        .map(|&(ao, v, al, vl, gap)| vec![("ao", Val::F32(ao)), ("v", Val::F32(v)), ("al", Val::F32(al)), ("vl", Val::F32(vl)), ("gap", Val::F32(gap))])
        .collect();
    let Some(out) = emulate("aidrive-ttc", &rows) else { return };
    for (&(ao, v, al, vl, gap), o) in input.iter().zip(&out) {
        assert!(o.error.is_none(), "{:?}: {:?}", (ao, v, al, vl, gap), o.error);
        let stock = f(o, "t");
        let t = live::collision_time(ao, v, al, vl, gap).unwrap_or_else(|| panic!("{:?}: translated call stopped", (ao, v, al, vl, gap)));
        assert!(exact(t, stock), "{:?}: translated {t}, stock {stock}", (ao, v, al, vl, gap));
        let clean = wts_traffic::aidrive::collision_time_clean(ao, v, al, vl, gap);
        assert!(exact(clean, stock), "{:?}: clean {clean}, stock {stock}", (ao, v, al, vl, gap));
    }
    println!("collision_time: {} rows bit exact (translated and clean)", input.len());
}

#[test]
fn engine_acceleration_bit_exact_with_stock() {
    if skip() {
        return;
    }
    let mut input = Vec::new();
    for v in [0.0, 0.05, 0.1, 1.0, 5.0, 10.0, 25.0, 40.0] {
        for pw in [70.0, 200.0, 330.0, 450.0] {
            for m in [1500.0, 10500.0, 36000.0] {
                input.push((v, pw, m));
            }
        }
    }
    let rows: Vec<_> = input.iter().map(|&(v, pw, m)| vec![("v", Val::F32(v)), ("pw", Val::F32(pw)), ("m", Val::F32(m))]).collect();
    let Some(out) = emulate("aidrive-aeng", &rows) else { return };
    for (&(v, pw, m), o) in input.iter().zip(&out) {
        assert!(o.error.is_none(), "{:?}: {:?}", (v, pw, m), o.error);
        let stock = f(o, "a");
        let a = live::engine_acceleration(pw, m, v).unwrap_or_else(|| panic!("{:?}: translated call stopped", (v, pw, m)));
        assert!(exact(a, stock), "{:?}: translated {a}, stock {stock}", (v, pw, m));
        let clean = wts_traffic::lane_change::a_eng_clean(pw, m, v);
        assert!(exact(clean, stock), "{:?}: clean {clean}, stock {stock}", (v, pw, m));
    }
    println!("engine_acceleration: {} rows bit exact (translated and clean)", input.len());
}

#[test]
fn area_blend_bit_exact_with_stock() {
    if skip() {
        return;
    }
    let mut input = Vec::new();
    for dist in [0.0, 1.0, 15.0, 100.0, 1000.0] {
        for dt in [0.016, 0.5] {
            for cov in [0, 1] {
                for tok in [0, 5, 7] {
                    for blend in [0.0, 0.5, 1.0] {
                        for ramp in [0.0, 0.6, 1.0] {
                            input.push((dist, dt, cov, tok, blend, ramp));
                        }
                    }
                }
            }
        }
    }
    let rows: Vec<_> = input
        .iter()
        .map(|&(dist, dt, cov, tok, blend, ramp)| {
            vec![("dist", Val::F32(dist)), ("dt", Val::F32(dt)), ("cov", Val::Int(cov)), ("tok", Val::Int(tok)), ("b9ac", Val::F32(blend)), ("b9a8", Val::F32(ramp))]
        })
        .collect();
    let Some(out) = emulate("climate-areablend", &rows) else { return };
    for (&(dist, dt, cov, tok, blend, ramp), o) in input.iter().zip(&out) {
        let id = (dist, dt, cov, tok, blend, ramp);
        assert!(o.error.is_none(), "{id:?}: {:?}", o.error);
        let stock = AreaBlendState {
            covered_ramp: f(o, "o9a8"),
            blend: f(o, "o9ac"),
            tracked: o.cols["o9b0"].parse().unwrap(),
            travel: f(o, "o9b8"),
        };
        let start = AreaBlendState { covered_ramp: ramp, blend, tracked: 5, travel: 0.0 };
        let mut t = start;
        live::area_blend_step(&mut t, dist, dt, cov != 0, tok as u64).unwrap_or_else(|| panic!("{id:?}: translated call stopped"));
        let same = |a: &AreaBlendState| exact(a.covered_ramp, stock.covered_ramp) && exact(a.blend, stock.blend) && a.tracked == stock.tracked && exact(a.travel, stock.travel);
        assert!(same(&t), "{id:?}: translated {t:?}, stock {stock:?}");
        let mut c = wts_world::area_blend::AreaBlend { covered_ramp: ramp, blend, tracked: 5, travel: 0.0 };
        c.step_clean(dist, dt, cov != 0, tok as u64);
        let c = AreaBlendState { covered_ramp: c.covered_ramp, blend: c.blend, tracked: c.tracked, travel: c.travel };
        assert!(same(&c), "{id:?}: clean {c:?}, stock {stock:?}");
    }
    println!("area_blend_step: {} rows bit exact (translated and clean)", input.len());
}
