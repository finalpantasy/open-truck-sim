//! Stock AI driving tables (traffic-complete 21 and 22): engine acceleration, mover, collision time, reach helper.
//! Column meanings are read from the spec lines named at each test (traffic-complete.md 21.2, 21.3, 21.5, 22.2).

use wts_traffic::aidrive::{collision_time, mover_step, MoverState};
use wts_traffic::lane_change::{a_eng, reach};

const SPEC: &str = "traffic-complete";

/// 22.2: grid v x power x mass; table columns v, pw, m -> a.
#[test]
fn aidrive_aeng() {
    wts_oracle::check_table(SPEC, "aidrive-aeng", |r| vec![("a", a_eng(r.get("pw") as f32, r.get("m") as f32, r.get("v") as f32) as f64)], 1e-3);
}

fn mover(r: &wts_oracle::TableRow, aev: impl Fn(f32) -> f32) -> Vec<(&'static str, f64)> {
    // 21.2: h = 2 (x y - w z) with x = y = 0, slope coef 1, deceleration_limit dl.
    let h = 2.0 * (0.0 * 0.0 - r.get("qw") as f32 * r.get("qz") as f32);
    let o = mover_step(MoverState { v: r.get("v") as f32, a: r.get("prev") as f32 }, r.get("dt") as f32, r.get("acc") as f32, r.get("ts") as f32, r.get("dl") as f32, aev, h, 1.0);
    vec![("v2", o.v as f64), ("a2", o.a as f64)]
}

/// 21.2 with a_eng(v) = aev and a_eng(10) = a_c7 given per row.
#[test]
#[ignore = "reader question 12-10 aidrive a_c7"]
fn aidrive_mover() {
    wts_oracle::check_table(SPEC, "aidrive-mover", |r| {
        let (aev, a10) = (r.get("aev") as f32, r.get("a_c7") as f32);
        // The table fixes a_eng(v) and a_eng(10) as independent inputs; mover_step asks for a_eng(v) first, then a_eng(10).
        let n = std::cell::Cell::new(0);
        mover(r, move |_| { n.set(n.get() + 1); if n.get() % 2 == 1 { aev } else { a10 } })
    }, 1e-3);
}

/// 21.2 rerun with the real a_eng (22.2): power pw, mass m.
#[test]
fn aidrive_mover2() {
    wts_oracle::check_table(SPEC, "aidrive-mover2", |r| {
        let (p, m) = (r.get("pw") as f32, r.get("m") as f32);
        mover(r, move |v| a_eng(p, m, v))
    }, 1e-3);
}

/// 21.3: columns ao, v, al, vl, gap -> t.
#[test]
fn aidrive_ttc() {
    wts_oracle::check_table(SPEC, "aidrive-ttc", |r| vec![("t", collision_time(r.get("ao") as f32, r.get("v") as f32, r.get("al") as f32, r.get("vl") as f32, r.get("gap") as f32) as f64)], 1e-3);
}

/// 21.5: dist, v0, v1, ae (engine acceleration used as given), s, dl -> t, vend. FLT_MAX rows compare as stored.
#[test]
fn aidrive_reach() {
    wts_oracle::check_table(SPEC, "aidrive-reach", |r| {
        let ae = r.get("ae") as f32;
        let s = r.get("s") as f32;
        let brake = (0.25 + (0.10 - 0.25) * s) * r.get("dl") as f32;
        let o = reach(r.get("dist") as f32, r.get("v0") as f32, r.get("v1") as f32, move |_| ae, brake);
        let t = if o.t == f32::MAX { 3.4028235e38 } else { o.t as f64 };
        vec![("t", t), ("vend", o.v_end as f64)]
    }, 2e-3);
}
