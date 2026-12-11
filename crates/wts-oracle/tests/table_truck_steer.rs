//! Steering against stored stock tables (spec `truck-physics-complete.md` 7.1 to 7.7, SP-2; tables of the parts
//! spec `steering-drag-coupling` 1.4b: `phys-steerctl`, `phys-steerA`, `phys-steerB`, `phys-ackermann`).

use wts_drive::steering::*;
use wts_oracle::{check_table, TableRow};

type Out = Vec<(&'static str, f64)>;

fn f(x: f32) -> f64 {
    x as f64
}

fn table_for(m0: f64) -> SpeedTable {
    // The table rows run the stock set (1.25, 0.5, 0.25) and the compiled set (1.0, 0.4, 0.2); m_max is 10.
    if m0 == 1.25 { SpeedTable { m0: 1.25, m100: 0.5, m_min: 0.25, m_max: 10.0 } } else { SpeedTable { m0: 1.0, m100: 0.4, m_min: 0.2, m_max: 10.0 } }
}

fn ctl_of(r: &TableRow) -> CtlOut {
    controller(&CtlIn {
        speed_ms: r.get("v") as f32,
        mass_kg: r.get("M") as f32,
        relative: r.int("d88") != 0,
        raw_axis: r.int("d89") != 0,
        autocenter: r.int("ac") != 0,
        sensitivity: r.get("S") as f32,
        u: r.get("u") as f32,
        u2: r.get("u2") as f32,
        abs_rate: r.get("R") as f32,
        c_v: r.get("cv") as f32,
        table: table_for(r.get("m0")),
    })
}

// 7.1 to 7.4: the controller (`phys-steerctl`).
fn steerctl(r: &TableRow) -> Out {
    let o = ctl_of(r);
    vec![
        ("trg", f(o.target)),
        ("rate", f(o.rate)),
        ("rc", f(o.centering_weight)),
        ("auxs", f(o.aux)),
        ("aux2o", f(o.aux_rate)),
        ("mo", f(o.m)),
        ("uo", f(o.u_stored)),
    ]
}

// 7.3 to 7.5 as coded: one step (`phys-steerA`, `phys-steerB`). Column `aux` is `u2` after its dead band and
// `aux2` the aux rate; `rate` is `R_s`, `ac` the centering weight, `mm` the multiplier `m`.
fn steer_step_row(r: &TableRow) -> Out {
    let c = CtlOut {
        target: r.get("trg") as f32,
        rate: r.get("rate") as f32,
        centering_weight: r.get("ac") as f32,
        aux: r.get("aux") as f32,
        aux_rate: r.get("aux2") as f32,
        m: r.get("mm") as f32,
        u_stored: 0.0,
    };
    let i = StepIn {
        speed_ms: r.get("v") as f32,
        mass_kg: r.get("M") as f32,
        dt: r.get("dt") as f32,
        n_deg: r.get("N") as f32,
        wheel_vel: [(r.get("a1") as f32, r.get("b1") as f32), (r.get("a2") as f32, r.get("b2") as f32)],
        ctl: c,
        flag_a: r.get("fA") as f32,
        flag_b: r.get("fB") as f32,
        k: CenteringK { k_speed: r.get("ks") as f32, k_angle: r.get("ka") as f32, k_cap: r.get("kr") as f32 },
    };
    let o = steer_step(SteerState { s: r.get("s") as f32, off: r.get("off") as f32 }, &i);
    vec![("s_out", f(o.s)), ("off_out", f(o.off))]
}

// SP-2 inputs the oracle case supplied (the two 81-entry wheel tables, degrees; `L` 4.2, `N` 40).
const TB0: [f32; 81] = [
    -32.64000, -31.90590, -31.16760, -30.42510, -29.67840, -28.92750, -28.17240, -27.41310, -26.64960, -25.88190, -25.11000, -24.33390, -23.55360, -22.76910, -21.98040, -21.18750,
    -20.39040, -19.58910, -18.78360, -17.97390, -17.16000, -16.34190, -15.51960, -14.69310, -13.86240, -13.02750, -12.18840, -11.34510, -10.49760, -9.64590, -8.79000, -7.92990,
    -7.06560, -6.19710, -5.32440, -4.44750, -3.56640, -2.68110, -1.79160, -0.89790, 0.00000, 0.89790, 1.79160, 2.68110, 3.56640, 4.44750, 5.32440, 6.19710, 7.06560, 7.92990,
    8.79000, 9.64590, 10.49760, 11.34510, 12.18840, 13.02750, 13.86240, 14.69310, 15.51960, 16.34190, 17.16000, 17.97390, 18.78360, 19.58910, 20.39040, 21.18750, 21.98040,
    22.76910, 23.55360, 24.33390, 25.11000, 25.88190, 26.64960, 27.41310, 28.17240, 28.92750, 29.67840, 30.42510, 31.16760, 31.90590, 32.64000,
];
const TB1: [f32; 81] = [
    -45.36000, -44.14410, -42.93240, -41.72490, -40.52160, -39.32250, -38.12760, -36.93690, -35.75040, -34.56810, -33.39000, -32.21610, -31.04640, -29.88090, -28.71960, -27.56250,
    -26.40960, -25.26090, -24.11640, -22.97610, -21.84000, -20.70810, -19.58040, -18.45690, -17.33760, -16.22250, -15.11160, -14.00490, -12.90240, -11.80410, -10.71000, -9.62010,
    -8.53440, -7.45290, -6.37560, -5.30250, -4.23360, -3.16890, -2.10840, -1.05210, 0.00000, 1.05210, 2.10840, 3.16890, 4.23360, 5.30250, 6.37560, 7.45290, 8.53440, 9.62010,
    10.71000, 11.80410, 12.90240, 14.00490, 15.11160, 16.22250, 17.33760, 18.45690, 19.58040, 20.70810, 21.84000, 22.97610, 24.11640, 25.26090, 26.40960, 27.56250, 28.71960,
    29.88090, 31.04640, 32.21610, 33.39000, 34.56810, 35.75040, 36.93690, 38.12760, 39.32250, 40.52160, 41.72490, 42.93240, 44.14410, 45.36000,
];

fn ackermann(r: &TableRow) -> Out {
    let (s, n, neg) = (r.get("s") as f32, r.int("N") as u32, r.int("neg") != 0);
    vec![("a0", f(lookup_angle(&TB0, n, s, neg))), ("a1", f(lookup_angle(&TB1, n, s, neg)))]
}

fn ackermann_radius(r: &TableRow) -> Out {
    vec![("Rref", f(reference_radius(r.get("L") as f32, r.get("s") as f32, r.int("N") as f32)))]
}

#[test]
fn steering_controller() {
    check_table("truck-physics-complete", "phys-steerctl", steerctl, 2e-6);
}

#[test]
fn steering_step() {
    check_table("parts-steering-drag-coupling", "phys-steerA", steer_step_row, 2e-6);
    check_table("parts-steering-drag-coupling", "phys-steerB", steer_step_row, 2e-6);
}

#[test]
fn steering_table_lookup() {
    check_table("parts-steering-drag-coupling", "phys-ackermann", ackermann, 2e-5);
    // Radii reach 6e4: the tolerance is one f32 step at that size.
    check_table("parts-steering-drag-coupling", "phys-ackermann", ackermann_radius, 0.01);
}
