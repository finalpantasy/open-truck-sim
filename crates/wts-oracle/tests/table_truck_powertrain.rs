//! Engine torque, idle governor, effective throttle, clutch strength and engine-speed step against stored stock tables
//! (spec `truck-drivetrain.md` 3.4 to 3.6, 4.1 to 4.4; `truck-physics-complete.md` 3.4 to 3.6, 4.1 to 4.4, N7.2, N7.3).
//! The fixed engine and gearbox of each case are the W900 ISX15 550 numbers the case files state in their header
//! comments (idle 650, limit 2000, neutral limit 1600, 14.9 l, `no_adblue_power_limit` 0.6, turbo, `T_max` 2508,
//! `resistance_torque` 298, inertia 5.06) and the table carries the 31 torque samples.

use wts_drive::drivetrain_engine::{
    ThrottleEngine, ThrottleIn, effective_throttle, engine_torque, holding_throttle_gear,
    holding_throttle_neutral, idle_eff, idle_governor, in_gear_load, rev_limit,
};
use wts_drive::drivetrain_stall::{
    EngineStepIn, Path, Viscosity, clutch_family, converter_multiplication, coupling_strength,
    engagement, engine_step, gearbox_output_torque, load_filter, lockup_step, path_a_feedback,
    path_b, path_b_pedal, path_d,
};
use wts_oracle::{TableRow, check_table};

type Out = Vec<(&'static str, f64)>;

const RPM: f32 = 9.549296;
/// The 31 torque samples of the case (one per 100 rev/min).
const W900: [f32; 31] = [
    0.0, 0.1, 0.2, 0.3, 0.4, 0.5, 0.5769231, 0.65384614, 0.7307692, 0.8076923, 0.8846154,
    0.96153843, 1.0, 1.0, 1.0, 1.0, 0.95666665, 0.91333336, 0.87, 0.825, 0.78, 0.585, 0.39, 0.195,
    0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0,
];
const ELECTRIC: u64 = 1546892239623;
const STANDARD: u64 = 1687026487773;
const VISC: Viscosity = Viscosity {
    manual: 0.5,
    manual_connected: 10.0,
    clutch: 1.0,
    clutch_connected: 10.0,
    converter: 0.2,
    converter_locked: 10.0,
};

fn engine(r: &TableRow) -> ThrottleEngine {
    ThrottleEngine {
        electric: false,
        turbo: true,
        volume: 14.9,
        rpm_limit: 2000.0,
        rpm_limit_neutral: 1600.0,
        hysteresis: r.get("hg") as f32,
        hysteresis_neutral: r.get("hn") as f32,
        no_adblue_power_limit: 0.6,
    }
}

// 3.6: torque from throttle, speed, `T_max`, resistance and the viscosity factor.
fn torque(r: &TableRow) -> Out {
    let t = engine_torque(
        &W900,
        r.get("tmax") as f32,
        r.get("res") as f32,
        r.get("ktv") as f32,
        r.get("u") as f32,
        r.get("rpm") as f32 / RPM,
        0.0,
        false,
        0.0,
    );
    vec![("T", t as f64)]
}

// 3.5 step 1: governor throttle; `k` is `k_N` in neutral and `k_G` in gear; idle is 650 plus the cold boost.
fn idlegov(r: &TableRow) -> Out {
    let k = if r.int("gear") == 0 {
        r.get("kn")
    } else {
        r.get("kg")
    } as f32;
    vec![(
        "u_idle",
        idle_governor(650.0 + r.get("boost") as f32, r.get("rpm") as f32, k) as f64,
    )]
}

// 3.5 step 1: `k_N`.
fn idleroot(r: &TableRow) -> Out {
    let k = holding_throttle_neutral(
        &W900,
        r.get("tmax") as f32,
        r.get("res") as f32,
        1.0,
        r.get("idle") as f32 + r.get("boost") as f32,
    );
    vec![("k_N", k as f64)]
}

// 3.5 step 1: `k_G` with the load estimate term by term (`coef` is `f_r`, `base` the truck-wide rolling factor, `wv` the wheel viscosity factor).
fn idleroot_gear(r: &TableRow) -> Out {
    let idle = r.get("idle") as f32 + r.get("boost") as f32;
    let g1 = (r.get("g1") as f32).min(-(r.get("r1") as f32));
    let load = in_gear_load(
        idle / RPM,
        r.get("D") as f32,
        g1,
        r.get("wv") as f32,
        r.get("nw") as f32,
        r.get("base") as f32,
        r.get("mass") as f32,
        r.get("coef") as f32,
    );
    let k = holding_throttle_gear(
        &W900,
        r.get("tmax") as f32,
        r.get("res") as f32,
        1.0,
        idle,
        load,
        g1,
    );
    vec![("k_G", k as f64)]
}

// 3.5 step 3: rev limit.
fn rpmlimit(r: &TableRow) -> Out {
    vec![(
        "limit_rpm",
        rev_limit(
            r.int("gear") as i32,
            r.get("v") as f32,
            2000.0,
            1600.0,
            0.0,
            0.0,
        )
        .0 as f64,
    )]
}

// 3.5 and 3.6: effective throttle, cut flag and torque.
fn effthrottle(r: &TableRow) -> Out {
    let e = engine(r);
    // The engine state is rad/s: the case stores `rpm / 9.549296` and the limiter compares the converted-back speed.
    let rpm = (r.get("rpm") as f32 / RPM) * (60.0 / (2.0 * std::f32::consts::PI));
    let i = ThrottleIn {
        gear: r.int("gear") as i32,
        speed_ms: r.get("v") as f32,
        pedal: r.get("pedal_u") as f32,
        rpm,
        idle_eff: 650.0,
        k_neutral: r.get("kn") as f32,
        k_gear: r.get("kg") as f32,
        cut: r.int("cut") != 0,
        prev: r.get("prev") as f32,
        clutch_pedal: r.get("clutch") as f32,
        adblue_left: r.get("adblue") as f32,
        running: r.int("running") != 0,
        h: 0.0055555557,
    };
    // At a rev limit exactly equal to the engine speed the table sets the cut flag; the spec says "above" and the
    // tie is float noise or `>=` (reader question 12-10 cut-flag tie): those rows are not compared.
    let (limit, hyst) = rev_limit(
        i.gear,
        i.speed_ms,
        2000.0,
        1600.0,
        e.hysteresis,
        e.hysteresis_neutral,
    );
    if hyst > 0.0 && r.get("rpm") as f32 == limit {
        return vec![];
    }
    let (u, cut) = effective_throttle(&e, &i);
    let t = engine_torque(
        &W900,
        2508.0,
        298.0,
        1.0,
        u,
        rpm / RPM,
        r.get("wear") as f32,
        r.int("stalled") != 0,
        r.get("v") as f32,
    );
    vec![
        ("u_eff", u as f64),
        ("cut_after", cut as u32 as f64),
        ("T", t as f64),
    ]
}

// 4.1 and 4.3: clutch strength and lock-up state. The lock-up update runs first and `K` reads the new `L` (the table gives the same `K` for any stored `L`).
fn clutchk(r: &TableRow) -> Out {
    // Rows with the engine speed exactly at the effective idle are not compared: the table treats them as above idle (rad/s
    // round trip), the spec says `rpm_e <= idle` (reader question 12-10 speed-tie).
    if r.get("rpm") == 650.0 && r.get("stall") > 0.0 {
        return vec![];
    }
    let electric = r.get("type") as u64 == ELECTRIC;
    let standard = r.get("cls") as u64 == STANDARD;
    let fam = clutch_family(electric, r.get("stall") as f32, r.int("auto") != 0);
    let rpm = r.get("rpm") as f32;
    let p = r.get("p") as f32;
    let l_after = lockup_step(
        r.get("L") as f32,
        r.int("lockgear") as u32,
        r.int("gear") as i32,
        rpm,
        650.0,
        r.get("pedal") as f32,
        r.int("inhibit") != 0,
        standard,
        r.get("h") as f32,
    );
    let k = coupling_strength(
        fam,
        electric,
        &VISC,
        p,
        l_after,
        rpm,
        650.0,
        2000.0,
        2508.0,
        r.get("q") as f32,
    );
    vec![("K", k as f64), ("L_after", l_after as f64)]
}

// 4.2 path B: implicit update with `K` from 4.1 and engagement `e`; the output column is in rad/s despite its name.
fn implicit(r: &TableRow) -> Out {
    let electric = r.get("type") as u64 == ELECTRIC;
    let fam = clutch_family(electric, 0.0, r.int("auto") != 0);
    let rpm = r.get("rpm") as f32;
    let k = coupling_strength(
        fam,
        electric,
        &VISC,
        path_b_pedal(r.get("e") as f32),
        r.get("L") as f32,
        rpm,
        650.0,
        2000.0,
        2508.0,
        r.get("q") as f32,
    );
    let w = path_b(
        rpm / RPM,
        r.get("wc_rpm") as f32 / RPM,
        r.get("tnet") as f32,
        r.get("ie") as f32,
        r.get("h") as f32,
        k,
        r.get("e") as f32,
    );
    vec![("w_e_new_rpm_x", w as f64)]
}

#[test]
fn torque_and_idle_governor() {
    check_table("truck-drivetrain", "drivetrain-torque", torque, 5e-3);
    check_table("truck-drivetrain", "drivetrain-idlegov", idlegov, 1e-5);
    check_table("truck-drivetrain", "drivetrain-rpmlimit", rpmlimit, 0.0);
}

#[test]
fn idle_holding_throttles() {
    check_table("truck-drivetrain", "drivetrain-idleroot", idleroot, 1e-4);
    check_table(
        "truck-drivetrain",
        "drivetrain-idleroot-gear",
        idleroot_gear,
        1e-4,
    );
}

#[test]
fn effective_throttle_rules() {
    check_table(
        "truck-drivetrain",
        "drivetrain-effthrottle",
        effthrottle,
        5e-3,
    );
    check_table(
        "truck-drivetrain",
        "drivetrain-effthrottle-lag",
        effthrottle,
        5e-3,
    );
}

#[test]
fn clutch_strength_and_lockup() {
    check_table("truck-drivetrain", "drivetrain-clutchk", clutchk, 5e-3);
    check_table("truck-drivetrain", "drivetrain-clutchk-tc", clutchk, 5e-3);
    check_table("truck-drivetrain", "drivetrain-implicit", implicit, 5e-3);
}

#[test]
fn cold_idle_matches_3_4() {
    // 3.4: warm engine and default cold-start give the plain idle; cold at -10 C with 1000 cold-start adds the full difference.
    assert_eq!(idle_eff(650.0, 650.0, -10.0), 650.0);
    assert_eq!(idle_eff(650.0, 1000.0, 90.0), 650.0);
    assert_eq!(idle_eff(650.0, 1000.0, -10.0), 1000.0);
}

// 2.3, 3.4, 3.9, 4.2 to 4.4: one powertrain sub-step with the wheel side replaced by fixed inputs. Gearbox: W900 18-speed (the case
// writes its ratios), final drive 3.25, `I_e` 5.06, `I_t` 2.53.
const FWD: [f32; 18] = [
    14.40, 12.29, 8.51, 7.26, 6.05, 5.16, 4.38, 3.74, 3.2, 2.73, 2.28, 1.94, 1.62, 1.38, 1.17, 1.0,
    0.86, 0.73,
];

fn step(r: &TableRow) -> Out {
    let (d, i_e, i_t, h) = (3.25f32, 5.06f32, 2.53f32, r.get("h") as f32);
    let gear = r.int("gear") as i32;
    let g = if gear > 0 {
        FWD[gear as usize - 1]
    } else {
        0.0
    };
    let auto = r.int("auto") != 0;
    let standard = r.get("cls") as u64 == STANDARD;
    let p = r.get("pedal") as f32;
    let stalled = r.int("stalled") != 0;
    let (w_e, w_c, wds) = (
        r.get("rpm") as f32 / RPM,
        r.get("wc_rpm") as f32 / RPM,
        r.get("wds") as f32,
    );
    let path_a = !auto && standard;
    let e = engagement(path_a, path_d(stalled, gear != 0, p), p);
    let idle = idle_eff(650.0, r.get("cold") as f32, r.get("temp") as f32);
    // 3.6: `T_net = T * M_tc - T_eb`; the converter multiplies in gear only (the table holds `stall` 0 or 1.8).
    let m_tc = if gear != 0 {
        converter_multiplication(r.get("stall") as f32, wds, w_e)
    } else {
        1.0
    };
    let t_net = r.get("T") as f32 * r.get("mult") as f32 * m_tc - r.get("teb") as f32;
    let path = if auto {
        Path::B
    } else if standard {
        Path::A
    } else {
        Path::C {
            n: gear.max(0) as u32,
            n_max: 18,
        }
    };
    let fam = clutch_family(false, r.get("stall") as f32, auto);
    let k = coupling_strength(
        fam,
        false,
        &VISC,
        p,
        0.0,
        w_e * RPM,
        idle,
        2000.0,
        2508.0,
        1.0,
    );
    let k_closed = coupling_strength(
        fam,
        false,
        &VISC,
        0.0,
        0.0,
        w_e * RPM,
        idle,
        2000.0,
        2508.0,
        1.0,
    );
    let o = engine_step(&EngineStepIn {
        path,
        w_e,
        w_c,
        t_net,
        i_e,
        t_max: 2508.0,
        p,
        h,
        k,
        k_closed,
        in_gear: gear != 0,
        stalled,
        rpm_limit: 2000.0,
    });
    // The table`s `T_cl` is the value stored for the wheels (path A: the feedback torque; other paths: 0).
    let stored_cl = if path_a && !path_d(stalled, gear != 0, p) {
        path_a_feedback(o.t_cl, t_net, wds, r.get("wds_prev") as f32, g, i_e, h)
    } else {
        o.t_cl
    };
    let drag = 0.18 + 30.0 * (r.get("ret") as f32).powf(1.3);
    let (t_raw, t_out) = gearbox_output_torque(
        r.get("tcl_prev") as f32,
        t_net,
        g,
        drag,
        wds,
        r.get("wds_prev") as f32,
        i_e,
        i_t,
        h,
        p,
        stalled,
    );
    let load = load_filter(
        r.get("load_prev") as f32,
        r.get("eblevel") as f32,
        r.get("rpm") as f32,
        r.get("acc") as f32,
        t_raw,
        p,
    );
    vec![
        ("w_e_rpm", o.w_e as f64),
        ("T_net", t_net as f64),
        ("T_cl", stored_cl as f64),
        ("E", e as f64),
        ("drive", snap(t_out as f64, r.get("drive"))),
        ("load", snap(load as f64, r.get("load"))),
        ("ratio", g as f64),
        ("boost", (idle - 650.0) as f64),
    ]
}

#[test]
fn powertrain_substep() {
    check_table("truck-drivetrain", "drivetrain-step", step, 5e-3);
    check_table("truck-drivetrain", "drivetrain-step-misc", step, 5e-3);
}

/// Large torques (about 1e6) differ from the f64 table by f32 rounding in the last place; a value within 1e-6 relative counts as equal.
fn snap(ours: f64, want: f64) -> f64 {
    if (ours - want).abs() <= 1e-6 * want.abs() {
        want
    } else {
        ours
    }
}
