//! Gearbox controller, stall and shift window against stored stock tables (spec `truck-drivetrain.md` 3.7, 4.6, 4.8;
//! `truck-physics-complete.md` 3.7, 4.6, 4.8). Unnamed table columns (`*_c<N>`) are mapped by position to the
//! fields the spec section lists for the same call; the comments name them.

use wts_drive::drivetrain_ctl::{close_rate, ctl_step, neutral_wait, CtlIn, Kind};
use wts_drive::drivetrain_engine::{kind_from_id, Kind as EngineKind};
use wts_drive::drivetrain_stall::{start_flag, stall_step, StallIn};
use wts_drive::drivetrain_window::{window, WindowIn, WindowSpec};
use wts_oracle::{check_table, TableRow};

type Out = Vec<(&'static str, f64)>;

const DIESEL: Kind = Kind { electric: false, converter: false };

fn kind_of(r: &TableRow) -> Kind {
    Kind { electric: kind_from_id(r.get("type") as u64) == EngineKind::Electric, converter: r.get("stall") > 0.0 }
}

fn closerate(r: &TableRow) -> Out {
    let got = close_rate(kind_of(r), r.get("st") as f32, r.int("slow") != 0, r.int("auto") != 0, r.get("rpm") as f32, r.get("idle") as f32);
    vec![("rate_per_s", got as f64)]
}

fn neutralwait(r: &TableRow) -> Out {
    vec![("wait_s", neutral_wait(kind_of(r), r.get("st") as f32) as f64)]
}

// Controller states 0 to 2: rpm 800, start flag off, shift time 1 s (the case's fixed inputs).
// Columns f_c12 and f_c13 are not compared: the spec does not name them (reader question 12-10).
fn gearctl(r: &TableRow) -> Out {
    let i = CtlIn { state: r.int("st") as u8, target: r.int("tgt") as i32, gear: r.int("gear") as i32, pedal: r.get("pedal") as f32, throttle: r.get("thr") as f32, timer: r.get("tmr") as f32, rpm_e: 800.0, start_flag: false, shift_time: 1.0, kind: DIESEL };
    ctl_out(&i)
}

// State 3 (engage): the table carries the engine speed and the start flag (f_c9).
fn gearctl3(r: &TableRow) -> Out {
    let i = CtlIn { state: 3, target: r.int("tgt") as i32, gear: r.int("gear") as i32, pedal: r.get("pedal") as f32, throttle: r.get("thr") as f32, timer: r.get("tmr") as f32, rpm_e: r.get("rpm") as f32, start_flag: r.int("f_c9") != 0, shift_time: 1.0, kind: DIESEL };
    let mut o = ctl_out(&i);
    o.retain(|(n, _)| ["st1", "gear1", "clr_rate", "clr_tgt"].contains(n));
    o
}

fn ctl_out(i: &CtlIn) -> Out {
    let o = ctl_step(i);
    vec![
        ("st1", o.state as f64),
        ("gear1", o.gear as f64),
        ("clr_rate", o.rate as f64),
        ("clr_tgt", o.clutch_target as f64),
        ("tmr1", o.timer as f64),
    ]
}

// 3.7 stall (ignored, reader question 12-10: column positions and fixed inputs are not stated). Output columns by position: p_c14 start flag, p_c15 stalled, p_c16 filtered clutch speed, p_c17 lookup,
// p_c18 / p_c19 / p_c20 the three stall timers; s_c13 is the start flag before the call. Speeds are rev/min in the
// table and rad/s in ours; engine volume 14.9 L, diesel.
fn stall(r: &TableRow) -> Out {
    const RPM: f32 = 9.549296;
    let idle = (650.0 + r.get("idle_add") as f32) / RPM;
    let i = StallIn {
        gear: r.int("gear") as i32,
        stalled: r.int("stalled") != 0,
        auto_clutch: r.int("auto") != 0,
        ctl_state: r.int("mode") as u8,
        p: r.get("p") as f32,
        w_c: r.get("wc") as f32 / RPM,
        w_cf: r.get("wcf") as f32 / RPM,
        w_e: r.get("we") as f32 / RPM,
        w_idle_eff: idle,
        volume: 14.9,
        electric: false,
    };
    let o = stall_step(&i);
    let flag = start_flag(r.int("s_c13") != 0, r.int("mode") as u8, r.get("thr") as f32, r.get("brk") as f32, r.get("wc") as f32, 650.0 + r.get("idle_add") as f32, r.get("strat") as f32);
    vec![
        ("p_c15", o.stalled as u32 as f64),
        ("p_c16", o.w_cf as f64),
        ("p_c17", o.lookup as f64),
        ("p_c18", o.timers[0] as f64),
        ("p_c19", o.timers[1] as f64),
        ("p_c20", o.timers[2] as f64),
        ("p_c14", flag as u32 as f64),
    ]
}

const SPEC: WindowSpec = WindowSpec { rpm_range_low_gear: (800.0, 1500.0), rpm_range_high_gear: (1100.0, 1500.0), rpm_range_power: (1500.0, 2000.0), rpm_limit: 2000.0 };

// 4.6: window of a gear without the load push (none given).
fn shiftwin(r: &TableRow) -> Out {
    let i = WindowIn { n: r.int("n") as i32, n_max: r.int("nmax") as i32, q: r.get("Q") as f32, f: r.get("f") as f32, grade_deg: r.get("grade") as f32, step: r.get("step") as f32, load_accel: None };
    let (down, up) = window(&SPEC, &i);
    vec![("down", down as f64), ("up", up as f64)]
}

#[test]
fn clutch_rates() {
    check_table("truck-drivetrain", "drivetrain-closerate", closerate, 1e-3);
    check_table("truck-drivetrain", "drivetrain-neutralwait", neutralwait, 1e-6);
}

#[test]
fn controller_states() {
    check_table("truck-drivetrain", "snapphys-gearctl", gearctl, 1e-4);
    check_table("truck-drivetrain", "snapphys-gearctl3", gearctl3, 1e-4);
}

#[test]
#[ignore = "reader question 12-10: names of stall columns p_c14..p_c20, and the 14.9 L volume / 650 rpm idle written into the stall case"]
fn stall_and_start_flag() {
    check_table("truck-drivetrain", "snapphys-stall", stall, 1e-3);
}

#[test]
fn shift_window() {
    check_table("truck-drivetrain", "drivetrain-shiftwin", shiftwin, 1e-1);
}
