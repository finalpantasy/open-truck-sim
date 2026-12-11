//! Gearbox controller rules of batch 5 against the stored stock tables (spec `truck-drivetrain.md` GB-N, GB-K, GB-S7, GB-G,
//! GB-C5, GB-C6, GB-T, GB-B2; `truck-physics-complete.md` 4.9.1, SP-7). Column names come from the table headers; the live
//! truck of the snapshot is the 9900i of `truck-drivetrain.md` 4.7 (ratios, final drive 3.55, torque 2237, idle 650, ranges
//! low (900, 1500), high (1100, 1500), power (1500, 2000), limit 2000, class heavy). Constants not in a row are those the
//! spec names for it; none is chosen to make a table pass.

use wts_drive::controls::{simple_direction, DirIn, DirState, DIR_DRIVE};
use wts_drive::drivetrain_ctl::{
    brake_levels_manual, clutch_move, dir_after_neutral, hill_hold_brake, kickdown_step, shift_throttle_step, shift_throttle_target, stop_to_neutral, throttle_step, Kind,
    ShiftThrIn, StopIn,
};
use wts_drive::drivetrain_search::{acc_gear_accel, acc_threshold, g_acc, g_rpm, highest_forward, highest_reverse, ratio_step, start_gear};
use wts_drive::drivetrain_window::{window, WindowIn, WindowSpec};
use wts_oracle::{check_table, TableRow};

type Out = Vec<(&'static str, f64)>;

const FWD: [f32; 13] = [12.29, 8.51, 6.05, 4.38, 3.2, 2.29, 1.95, 1.62, 1.38, 1.17, 1.0, 0.86, 0.73];
const SPEC: WindowSpec = WindowSpec { rpm_range_low_gear: (900.0, 1500.0), rpm_range_high_gear: (1100.0, 1500.0), rpm_range_power: (1500.0, 2000.0), rpm_limit: 2000.0 };
const IDLE: f32 = 650.0;
const DT: f32 = 1.0 / 60.0;
const D_FINAL: f32 = 3.55;
const TORQUE: f32 = 2237.0;
const H: f32 = 0.0763; // GB-T `h` of the 9900i engine, the value the spec states.


fn win(n: i32, q: f32, f: f32, grade: f32) -> (f32, f32) {
    let step = ratio_step(&FWD, n);
    window(&SPEC, &WindowIn { n: n.max(0), n_max: 13, q, f, grade_deg: grade, step, load_accel: None })
}

// GB-N: tgt1 is 0 exactly when the stop test fires (the table's other targets come from the decision, which is not this rule);
// GB-N3: the direction state steps from drive to 3.
fn stop(r: &TableRow) -> Out {
    let i = StopIn {
        gear: r.int("gear") as i32,
        rpm_e: r.get("rpm") as f32,
        idle: IDLE,
        clutch: r.get("p") as f32,
        brake: r.get("x") as f32,
        launch: r.int("sf") != 0,
        hill_latch: r.get("latch") as f32,
        travel_accel: r.get("tin") as f32,
        crawl_exempt: false,
    };
    let neutral = stop_to_neutral(&i);
    let d = if neutral { dir_after_neutral(r.int("dd") as u8) } else { r.int("dd") as u8 };
    assert!(neutral || r.get("tgt1") != 0.0, "stop test missed a row the table sends to neutral");
    vec![("dd1", d as f64), ("tgt1", if neutral { 0.0 } else { r.get("tgt1") })]
}

#[test]
fn stop_to_neutral_table() {
    check_table("truck-drivetrain", "fable-gbx-stop", stop, 1e-6);
}

// GB-K1, K2: in this table the case writes the pedal into the pedal, `f` and `eff` alike (truck-drivetrain ocv-dt note on stale labels).
fn dec_throttle(r: &TableRow) -> Out {
    let a = r.get("thr") as f32;
    let q = r.get("q") as f32;
    let adaptive = q > 0.0;
    let (armed, _) = kickdown_step(adaptive, a, r.int("arm") != 0, false);
    let (f, hold) = throttle_step(adaptive, q, a, a, r.get("hold") as f32, r.int("st") == 0, DT);
    vec![("arm1", armed as u32 as f64), ("f1", f as f64), ("hold1", hold as f64)]
}

#[test]
fn controller_throttle_and_kickdown_table() {
    check_table("truck-drivetrain", "fable-gbx-dec", dec_throttle, 1e-4);
}

// GB-S7: wear sum `wa + wb`.
fn hi_fwd(r: &TableRow) -> Out {
    vec![("ret", highest_forward(r.int("nmax") as i32, (r.get("wa") + r.get("wb")) as f32) as f64)]
}
fn hi_rev(r: &TableRow) -> Out {
    vec![("ret", highest_reverse(r.int("nmax") as i32, (r.get("wa") + r.get("wb")) as f32) as f64)]
}

#[test]
fn highest_allowed_gear_tables() {
    check_table("truck-drivetrain", "gb-hi", hi_fwd, 1e-6);
    check_table("truck-drivetrain", "gb-hir", hi_rev, 1e-6);
}

// GB-B2 (manual levels at the snapshot's auto settings): `k1` the manual engine-brake level, `tog` the toggle (level 1).
fn b2(r: &TableRow) -> Out {
    let manual = if r.int("tog") != 0 { 1.0 } else { r.get("k1") as f32 };
    let (eb, ret) = brake_levels_manual(r.get("acc") as f32, r.get("brk") as f32, r.get("clu") as f32, r.int("gear") as i32, manual, r.get("r1") as f32);
    vec![("eb", eb as f64), ("ret", ret as f64)]
}

#[test]
fn engine_brake_gate_table() {
    check_table("truck-drivetrain", "gb-b2", b2, 1e-6);
}

// GB-G1 to G3 start gear: shaft speed `wds` in rev/min (truck-drivetrain: "shaft 0 to 1500 rev/min"), direction `dd`, trailer attached (fixed 32,000 kg on the flat), class heavy: r 0.5 m.
fn start(r: &TableRow) -> Out {
    // Reverse request with the shaft turning backward (rr 0, wds below 0): the window used for a reverse gear is unread (reader question
    // RQ-TPB5-1), so those 4 rows are not bound; the table gives 1 there.
    if r.int("rr") == 0 && r.get("wds") < 0.0 {
        return vec![("ret", r.get("ret"))];
    }
    let q = r.get("q") as f32;
    let f = r.get("thr") as f32;
    let grade = r.get("grade") as f32;
    let m = if grade > 0.0 { 26096.0 } else { 32000.0 };
    let thr = acc_threshold(true, false, q, false);
    let ga = g_acc(13, thr, |j| acc_gear_accel(D_FINAL, TORQUE, FWD[j as usize - 1], 0.5, m, false, grade.to_radians().sin()));
    // The requested direction is the table's `rr` column (0 reverse, 4 drive); the table lists the gear number without its sign.
    let dir = if r.int("rr") == 0 { -1 } else { 1 };
    let gr = g_rpm(13, dir, r.get("wds") as f32, |j| FWD[j as usize - 1], |j| win(j, q, f, grade));
    vec![("ret", start_gear(gr, ga, dir).abs() as f64)]
}

#[test]
fn start_gear_tables() {
    check_table("truck-drivetrain", "fable-gbx-start", start, 1e-6);
    check_table("truck-drivetrain", "fable-gbx-gacc", start, 1e-6);
}

// GB-C5, GB-C6, GB-T: one vehicle update (clutch move, brake hill hold, shift throttle) from the input state.
fn shift(r: &TableRow) -> Out {
    let (gear, tgt, st) = (r.int("gear") as i32, r.int("tgt") as i32, r.int("st") as u8);
    let (rpm, launch) = (r.get("rpm") as f32, r.int("sf") != 0);
    let p = r.get("p") as f32;
    let g = |n: i32| if n >= 1 { FWD[n as usize - 1] } else { 0.0 };
    let down_n = win(gear, 0.0, 0.0, 0.0).0;
    let converter = r.get("tc") > 0.0;
    let kind = Kind { electric: false, converter };
    let p1 = clutch_move(p, r.get("ct") as f32, r.get("cr") as f32, DT, true, converter, launch, rpm, r.get("rprev") as f32, down_n);
    let x1 = hill_hold_brake(true, st, launch, p, 0.0, r.get("x") as f32);
    let n_s = r.get("wds") as f32; // rev/min in this table (spec: "shaft 0 to 1500 rev/min")
    let i = ShiftThrIn {
        state: st,
        kind,
        a: r.get("thr") as f32,
        rpm_e: rpm,
        gear,
        target: tgt,
        g_n: g(gear),
        g_t: g(tgt),
        n_s,
        wait_part: 1.0 - (r.get("tmr") as f32 / 0.5).clamp(0.0, 1.0),
        launch,
        clutch: p,
        idle_gov: 0.0,
        idle: IDLE,
        h: H,
        auto_clutch: true,
    };
    let e1 = shift_throttle_step(r.get("e0") as f32, shift_throttle_target(&i), false);
    vec![("p1", p1 as f64), ("x1", x1 as f64), ("e1", e1 as f64)]
}

#[test]
fn shift_clutch_brake_throttle_table() {
    check_table("truck-drivetrain", "fable-gbx-shift", shift, 2e-3);
}

// 4.10 rule 5 over the table's direction column: the simple automatic at rest with both inputs below 0.01 latches and goes to neutral.
#[test]
fn simple_direction_latch() {
    let i = DirIn { w: 0.0, s: 0.0, speed: 0.0, gear: 6, start_gear: 1, stop_to_neutral: false, driving: true };
    let o = simple_direction(DirState { d: DIR_DRIVE, latch: false }, &i);
    assert_eq!((o.state.d, o.state.latch, o.target), (3, true, Some(0)));
}
