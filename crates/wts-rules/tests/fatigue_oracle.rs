//! Oracle tables for fatigue and time (rules-complete.md 10.1), read at test time from the oracle folder
//! (`WTS_ORACLE_TABLES`, default the wts-re checkout); skipped when it is absent. No stock rows live in this repo.
//! Counters sweep 86,016 rows, warnings sweep 29,952 rows, time-scale setter 768 rows.

use wts_oracle::check_table;
use wts_rules::fatigue::{CounterRules, Counters, Kind, counters, time_scale_setter, tired_frame};

#[test]
fn counters_match_the_oracle() {
    check_table(
        "rules-complete",
        "fatigue-counters-sweep",
        |r| {
            let rules = CounterRules { max: r.int("M") as u32, sleep: r.int("S") as u32, car_mode: r.int("mode") != 0, fatigue_option: r.int("fopt") != 0, break_rule: r.int("brk") != 0 };
            let c = Counters { f: r.int("F") as u32, z: r.int("Z") as u32, d: r.int("D") as u32, r: r.int("R") as u32 };
            let out = counters(c, r.int("m") as u32, Kind::from_index(r.int("kind") as u32).unwrap(), &rules);
            vec![("F#2", f64::from(out.f)), ("Z#2", f64::from(out.z)), ("D#2", f64::from(out.d)), ("R#2", f64::from(out.r))]
        },
        0.0,
    );
}

/// Only the two timer columns: the message and cue columns of the sweep are named by call argument, and which cell
/// is the message id is not stated, so they are not compared here (question in reader-questions.md).
#[test]
fn tired_timers_match_the_oracle() {
    check_table(
        "rules-complete",
        "fatigue-tired-sweep",
        |r| {
            let rnd = r.int("rnd") as u32;
            let dt = r.get("dt_us") as f32 * 1e-6;
            let blocked = r.int("cut") != 0 || r.int("b_c8") != 0 || r.int("paused") != 0;
            let o = tired_frame(r.int("F") as u32, r.int("M") as u32, r.get("t1") as f32, r.get("t2") as f32, dt, blocked, r.int("overlay") != 0, &mut || rnd);
            vec![("t1_out", f64::from(o.t1)), ("t2_out", f64::from(o.t2))]
        },
        2e-3,
    );
}

#[test]
fn time_scale_setter_matches_the_oracle() {
    check_table(
        "rules-complete",
        "fatigue-scale-setter",
        |r| {
            let item = if r.int("item") != 0 { Some(r.get("value") as f32) } else { None };
            let got = time_scale_setter(matches!(r.int("mpb"), 8 | 9), r.int("screen") != 0, r.int("held") != 0, r.get("speed") as f32, item, r.get("old") as f32);
            vec![("scale", f64::from(got))]
        },
        0.0,
    );
}
