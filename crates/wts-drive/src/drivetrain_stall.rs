//! Stall detection, engine lookup speed and the engine start flag (truck-drivetrain 3.7, Correction 12-10 ocv-dt).
//! Parity: truck-physics-complete 3.7, 4.1, 4.2, 4.3, 4.4, 4.5.
//!
//! The "mode" of the oracle is the driver-input mode (clutch binding), not the gearbox controller
//! state. Open: the consumers of the start flag and of the three timers a stall starts (4.0, 0.4, 2.0 s).


const RPM: f32 = 9.549296;

/// Seconds of the three timers a stall starts.
pub const STALL_TIMERS: [f32; 3] = [4.0, 0.4, 2.0];

#[derive(Debug, Clone, Copy)]
pub struct StallIn {
    /// Selected gear (0 neutral).
    pub gear: i32,
    pub stalled: bool,
    /// Automatic clutch flag.
    pub auto_clutch: bool,
    /// Gearbox controller state.
    pub ctl_state: u8,
    /// Clutch pedal value `p`.
    pub p: f32,
    /// Clutch output side `w_c` and its filtered copy `w_cf`, rad/s.
    pub w_c: f32,
    pub w_cf: f32,
    /// Engine speed, rad/s.
    pub w_e: f32,
    /// Effective idle `w_idle_eff` (idle plus cold addition), rad/s.
    pub w_idle_eff: f32,
    /// Engine volume, liters.
    pub volume: f32,
    /// Electric engines never stall.
    pub electric: bool,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct StallOut {
    pub stalled: bool,
    /// `w_cf` after the step: zero on a stall, else the filtered follow.
    pub w_cf: f32,
    /// Torque lookup speed, rad/s.
    pub lookup: f32,
    /// Timers started by a stall (zero otherwise).
    pub timers: [f32; 3],
}

/// One stall step (3.7, Correction 12-10 ocv-dt (1), `snapphys-stall`, 51,840 rows). In gear and not
/// stalled, both wheel-side clauses run first for every clutch type and driver-input mode. Only when
/// the engine is still running does the split apply: automatic clutch or mode 1 gives lookup speed
/// `max(w_e, w_idle_eff)` with no pedal-clutch test; otherwise the pedal-clutch test runs (in neutral
/// too). A stall leaves the lookup speed at `w_e`. `ctl_state` is the driver-input mode, not the
/// gearbox controller state.
pub fn stall_step(i: &StallIn) -> StallOut {
    let keep = |stalled, w_cf, lookup| StallOut { stalled, w_cf, lookup, timers: [0.0; 3] };
    if i.stalled || i.electric {
        return keep(i.stalled, i.w_cf, i.w_e);
    }
    let stall = |_: ()| StallOut { stalled: true, w_cf: 0.0, lookup: i.w_e, timers: STALL_TIMERS };
    let in_gear = i.gear != 0;
    if in_gear {
        let lag = (i.w_c * RPM - i.w_cf * RPM) * (1.0 - i.p);
        if (lag < -450.0 && (i.w_c * RPM).abs() < 150.0) || (1.0 - i.p).powi(2) * i.w_cf * RPM < -300.0 {
            return stall(());
        }
    }
    let w_cf = if in_gear { i.w_cf + 0.2 * (i.w_c - i.w_cf) } else { i.w_cf };
    if i.auto_clutch || i.ctl_state == 1 {
        return keep(false, w_cf, i.w_e.max(i.w_idle_eff));
    }
    // Pedal clutch: the engine itself stalls under a fraction of idle.
    if i.w_e < (0.8 - 0.0291667 * i.volume).max(0.45) * i.w_idle_eff {
        return stall(());
    }
    keep(false, w_cf, i.w_e)
}

/// The engine start flag (3.7, Correction 12-10 ocv-dt (2)). Set when `thr * idle > |rpm(w_c)|` and
/// ((mode 3 and `thr` above 0) or the converter ratio is above 0). Not set: cleared when (mode 0 and
/// `idle - 20 < |rpm(w_c)|`) or the brake level is above 0, else unchanged.
pub fn start_flag(flag: bool, mode: u8, thr: f32, brake: f32, w_c_rpm: f32, idle_rpm: f32, converter_ratio: f32) -> bool {
    let c = w_c_rpm.abs();
    if thr * idle_rpm > c && ((mode == 3 && thr > 0.0) || converter_ratio > 0.0) {
        return true;
    }
    if (mode == 0 && idle_rpm - 20.0 < c) || brake > 0.0 {
        return false;
    }
    flag
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::drivetrain_tsv::{Table, near};

    // truck-physics-complete 3.7
    #[test]
    fn s3_7_stall_oracle_rows() {
        let t = Table::parse(include_str!("../tests/data/snapphys-stall.tsv"));
        assert_eq!(t.rows.len(), 51840);
        let c = |n: &str| t.col(n);
        let (mut bad_stall, mut bad_cf, mut bad_look, mut bad_timer, mut bad_flag) = (Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new());
        for r in &t.rows {
            let idle = (650.0 + r[c("idle_add")]) / RPM;
            let i = StallIn { gear: r[c("gear")] as i32, stalled: r[c("stalled")] != 0.0, auto_clutch: r[c("auto")] != 0.0, ctl_state: r[c("mode")] as u8, p: r[c("p")], w_c: r[c("wc")] / RPM, w_cf: r[c("wcf")] / RPM, w_e: r[c("we")] / RPM, w_idle_eff: idle, volume: 14.9, electric: false };
            let o = stall_step(&i);
            if o.stalled != (r[c("p345")] != 0.0) {
                bad_stall.push(r.clone());
            }
            if !near(o.w_cf, r[c("p2cc")], 1e-4) {
                bad_cf.push(r.clone());
            }
            if !near(o.lookup, r[c("p2e0")], 1e-4) {
                bad_look.push(r.clone());
            }
            if o.timers != [r[c("p34c")], r[c("p350")], r[c("p354")]] {
                bad_timer.push(r.clone());
            }
            let flag = start_flag(r[c("s344")] != 0.0, r[c("mode")] as u8, r[c("thr")], r[c("brk")], r[c("wc")], 650.0 + r[c("idle_add")], r[c("strat")]);
            if flag != (r[c("p344")] != 0.0) {
                bad_flag.push(r.clone());
            }
        }
        let report = |n: &str, v: &Vec<Vec<f32>>| assert!(v.is_empty(), "{n}: {} rows differ, first {:?}", v.len(), v.first());
        report("stalled", &bad_stall);
        report("w_cf", &bad_cf);
        report("lookup", &bad_look);
        report("timers", &bad_timer);
        report("start flag", &bad_flag);
    }
}

// ---------------------------------------------------------------------------------------------------------------
// 4.1 to 4.5: clutch strength, engine speed update, converter, hand-off to the wheels, differential. Pure forms of
// truck-physics-complete 4.1 to 4.5 (`[code]`); the truck calls them, nothing here reads a data file.
// Open (stubs, not built): converter lock-inhibit rule `RUN TP-07`; that `q` is `g_pedal_clutch_range` `RUN TP-07`;
// which reading of the 4.4 drive-torque guard holds live `RUN TP-07` (check 10.9).
// ---------------------------------------------------------------------------------------------------------------

/// The six viscosity factors of `physics_data` (1.7): manual clutch open and connected, automatic clutch open and
/// connected, converter unlocked and locked.
#[derive(Debug, Clone, Copy)]
pub struct Viscosity {
    pub manual: f32,
    pub manual_connected: f32,
    pub clutch: f32,
    pub clutch_connected: f32,
    pub converter: f32,
    pub converter_locked: f32,
}

/// Which clutch the viscous strength of 4.1 describes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClutchFamily {
    Pedal,
    Automatic,
    Converter,
    Electric,
}

/// Family for 4.1: a pedal clutch (not the automatic clutch) uses the pedal viscosity whatever the engine (the
/// oracle `drivetrain-clutchk` shows an electric engine with a pedal clutch on the pedal formula); with the automatic
/// clutch: electric `t1`, a converter (`stall_torque_ratio > 0`), else the automatic clutch.
pub fn clutch_family(electric: bool, stall_torque_ratio: f32, auto_clutch: bool) -> ClutchFamily {
    if !auto_clutch {
        ClutchFamily::Pedal
    } else if electric {
        ClutchFamily::Electric
    } else if stall_torque_ratio > 0.0 {
        ClutchFamily::Converter
    } else {
        ClutchFamily::Automatic
    }
}

/// Coupling strength `K = M * V_c * S * T_max` (4.1). `p` clutch pedal 0..1, `lock` the converter lock-up state `L`,
/// `q` the pedal-clutch-range setting (clamped 0.1..1 here).
/// Parity: truck-physics-complete 4.1.
pub fn coupling_strength(
    fam: ClutchFamily,
    electric: bool,
    v: &Viscosity,
    p: f32,
    lock: f32,
    rpm_e: f32,
    idle_eff: f32,
    rpm_limit: f32,
    t_max: f32,
    q: f32,
) -> f32 {
    let vc = match fam {
        ClutchFamily::Pedal => v.manual + (v.manual_connected - v.manual) * (1.0 - p) * (1.0 - p),
        ClutchFamily::Automatic => v.clutch + (v.clutch_connected - v.clutch) * (1.0 - p),
        ClutchFamily::Converter => v.converter + (v.converter_locked - v.converter) * lock * lock,
        ClutchFamily::Electric => v.converter_locked,
    };
    let vc = vc.min((1.0 + 9.0 * ((0.002 * (rpm_e - idle_eff)).exp() - 1.0)).max(1.0));
    let s = if fam == ClutchFamily::Converter {
        0.04 + 0.4 * ((rpm_e - 1.5 * idle_eff) / (rpm_limit - 1.5 * idle_eff)).max(0.0)
    } else {
        0.04
    };
    let m = if electric {
        1.0
    } else {
        let x = (0.833333 * rpm_e / idle_eff).clamp(0.2, 1.0);
        x.powf(2.5 - 0.4 * q.clamp(0.1, 1.0))
    };
    m * vc * s * t_max
}

/// Pedal-axis mapping of 4.1: `p = clamp((axis - 0.2) / q + 0.2, 0, 1)`, `q` clamped 0.1..1.
pub fn clutch_axis(axis: f32, q: f32) -> f32 {
    ((axis - 0.2) / q.clamp(0.1, 1.0) + 0.2).clamp(0.0, 1.0)
}

/// Lock-up state `L` after one sub-step (4.3): zero with no lock gear, below the lock gear (the gear number is the
/// magnitude: the oracle `drivetrain-clutchk-tc` rises in reverse 2 with lock gear 2; reverse 1 has no row), at or under idle, with
/// the pedal above 0, or while the inhibit flag is set; else rising 1 per second (2 for class `standard`) up to 1.
/// The inhibit rule itself is `RUN TP-07`.
/// Parity: truck-physics-complete 4.3.
pub fn lockup_step(
    l: f32,
    lock_gear: u32,
    gear: i32,
    rpm_e: f32,
    idle_eff: f32,
    p: f32,
    inhibit: bool,
    standard: bool,
    h: f32,
) -> f32 {
    if lock_gear == 0 || gear.unsigned_abs() < lock_gear || rpm_e <= idle_eff || p > 0.0 || inhibit
    {
        0.0
    } else {
        (l + h * if standard { 2.0 } else { 1.0 }).min(1.0)
    }
}

/// Torque multiplication in gear (4.3): `max(1, 1 + (1 - s) * (max(stall_torque_ratio, 1) - 1))`,
/// `s = clamp(w_ds / w_e, 0, 1)`. Without a converter it is 1. With `w_e <= 0` the ratio is taken as 0 (the
/// spec states no divide-by-zero case).
/// Parity: truck-physics-complete 4.3.
pub fn converter_multiplication(stall_torque_ratio: f32, w_ds: f32, w_e: f32) -> f32 {
    if stall_torque_ratio <= 0.0 {
        return 1.0;
    }
    let s = if w_e > 0.0 {
        (w_ds / w_e).clamp(0.0, 1.0)
    } else {
        0.0
    };
    (1.0 + (1.0 - s) * (stall_torque_ratio.max(1.0) - 1.0)).max(1.0)
}

/// Engagement passed to the wheels (4.2): `sqrt(min(1, 10 * (1 - p)))` for paths B and C; 1 for path A. A stalled engine
/// (path D) of a pedal clutch with class `standard` (`path_a_class`) takes `min(1, 10 * (1 - p))` without the root: the oracle
/// `drivetrain-step` gives 0.5 at `p` 0.95 there, 0.7071 for the other classes and for the automatic clutch, where the spec
/// text gives the root for all of paths B, C and D (reader question 12-10 engagement-D).
pub fn engagement(path_a_class: bool, path_d: bool, p: f32) -> f32 {
    let x = (10.0 * (1.0 - p)).clamp(0.0, 1.0);
    if path_a_class {
        if path_d { x } else { 1.0 }
    } else {
        x.sqrt()
    }
}

/// Engine-speed paths of 4.2.
#[derive(Debug, Clone, Copy)]
pub enum Path {
    /// Pedal clutch, class `standard`: friction clutch with a torque cap.
    A,
    /// Automatic clutch: viscous, implicit.
    B,
    /// Pedal clutch of another class: a blend; `n` forward gear number (0 in reverse), `n_max` the forward gear count.
    C { n: u32, n_max: u32 },
}

/// Inputs of one engine-speed update (4.2).
#[derive(Debug, Clone, Copy)]
pub struct EngineStepIn {
    pub path: Path,
    /// Engine speed and clutch output-side speed, rad/s.
    pub w_e: f32,
    pub w_c: f32,
    pub t_net: f32,
    pub i_e: f32,
    pub t_max: f32,
    pub p: f32,
    pub h: f32,
    pub k: f32,
    /// `K` evaluated at `p = 0` (clutch fully closed), used by path C for `w_A`.
    pub k_closed: f32,
    pub in_gear: bool,
    pub stalled: bool,
    pub rpm_limit: f32,
}

/// Result of one engine-speed update: new engine speed and the clutch torque (path A only, else 0).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct EngineStepOut {
    pub w_e: f32,
    pub t_cl: f32,
}

/// The pedal value the oracle `drivetrain-implicit` evaluates `K` at for path B: `1 - e` (the table's `K` of the pedal clutch
/// changes with `e`, and its other pedal inputs are inert). Reader question 12-10 implicit-p.
pub fn path_b_pedal(e: f32) -> f32 {
    1.0 - e
}

/// Path B update with the clutch closure `e` (4.2; `e = 1 - p` in [`engine_step`], and `K` of 4.1 is evaluated at the same `p`): `(w_e + h * (T_net / I_e + K * e * w_c)) / (1 + h * K * e)`.
pub fn path_b(w_e: f32, w_c: f32, t_net: f32, i_e: f32, h: f32, k: f32, e: f32) -> f32 {
    (w_e + h * (t_net / i_e + k * e * w_c)) / (1.0 + h * k * e)
}

/// One engine-speed update (4.2). Path D (stalled engine, unless in gear with `p <= 0.9`) runs first: the speed
/// goes toward zero by `100 * h` and is set to 0 when closer than that.
/// Parity: truck-physics-complete 4.2.
/// Path D applies (4.2): a stalled engine, unless in gear with `p <= 0.9`.
pub fn path_d(stalled: bool, in_gear: bool, p: f32) -> bool {
    stalled && !(in_gear && p <= 0.9)
}

pub fn engine_step(i: &EngineStepIn) -> EngineStepOut {
    if path_d(i.stalled, i.in_gear, i.p) {
        let d = 100.0 * i.h;
        let w = if i.w_e.abs() < d {
            0.0
        } else {
            i.w_e - d * i.w_e.signum()
        };
        return EngineStepOut { w_e: w, t_cl: 0.0 };
    }
    match i.path {
        Path::A => {
            let cap = if i.in_gear {
                2.0 * (1.0 - i.p).powi(4) * i.t_max
            } else {
                0.0
            };
            let free = i.w_e + i.h * i.t_net / i.i_e;
            let req = (free - i.w_c) * i.i_e / i.h;
            let t_cl = req.clamp(-cap, cap);
            EngineStepOut {
                w_e: free - i.h * t_cl / i.i_e,
                t_cl,
            }
        }
        // Neutral: the engine runs free (the oracle `drivetrain-step` shows the free speed for the automatic clutch in neutral).
        Path::B if !i.in_gear => EngineStepOut {
            w_e: i.w_e + i.h * i.t_net / i.i_e,
            t_cl: 0.0,
        },
        Path::B => EngineStepOut {
            w_e: path_b(i.w_e, i.w_c, i.t_net, i.i_e, i.h, i.k, 1.0 - i.p),
            t_cl: 0.0,
        },
        Path::C { n, n_max } => {
            let w_b = i.w_e + i.h * i.t_net / i.i_e;
            if !i.in_gear {
                return EngineStepOut {
                    w_e: w_b,
                    t_cl: 0.0,
                };
            }
            let w_a = path_b(i.w_e, i.w_c, i.t_net, i.i_e, i.h, i.k_closed, 1.0);
            let lo = if n > 0 {
                0.05 + 0.4 * (n - 1) as f32 / n_max as f32
            } else {
                0.05
            };
            let dr = (i.w_c - i.w_e) * RPM / i.rpm_limit;
            let beta = (1.2 - 10.0 * dr * dr).clamp(lo, 1.0);
            EngineStepOut {
                w_e: w_b + beta * (1.0 - i.p).powi(3) * (w_a - w_b),
                t_cl: 0.0,
            }
        }
    }
}

/// Drive torque per driven wheel (4.4): `g * D * (E * T_net + T_cl) / N`; path A: `g * D * T_cl / N`. The SP-6
/// guard: outside path A, when the gearbox side `w_c` turns more than 10 rad/s slower than the engine, the sum is
/// limited to at least 0.
/// Parity: truck-physics-complete 4.4 (SP-6).
pub fn wheel_drive_torque(
    path_a: bool,
    g: f32,
    d: f32,
    n_wheels: f32,
    e: f32,
    t_net: f32,
    t_cl: f32,
    w_c: f32,
    w_e: f32,
) -> f32 {
    if path_a {
        return g * d * t_cl / n_wheels;
    }
    let mut t = e * t_net + t_cl;
    if w_c < w_e - 10.0 {
        t = t.max(0.0);
    }
    g * d * t / n_wheels
}

/// Inertia added to each driven wheel (4.4): `(E * I_e * g^2 + I_t) * D^2 / N`.
pub fn wheel_added_inertia(e: f32, i_e: f32, i_t: f32, g: f32, d: f32, n_wheels: f32) -> f32 {
    (e * i_e * g * g + i_t) * d * d / n_wheels
}

/// Gearbox output speed `w_ds = D * mean(driven wheel speeds)` and clutch output-side speed `w_c = g * w_ds` (4.4).
pub fn gearbox_speeds(driven: &[f32], d: f32, g: f32) -> (f32, f32) {
    let mean = if driven.is_empty() {
        0.0
    } else {
        driven.iter().sum::<f32>() / driven.len() as f32
    };
    (d * mean, g * d * mean)
}

/// Differential after the wheel solve (4.5). Locked: every driven wheel takes the mean. Open with the guard: when
/// some wheel has `|w| < 0.1` while `|sum| > 1`, those wheels are set to `0.1 * sign(w_ds)` and all driven wheels
/// are scaled so the sum is unchanged. `sign_ds` is the sign of the gearbox output speed.
/// Parity: truck-physics-complete 4.5.
pub fn differential(wheels: &mut [f32], locked: bool, sign_ds: f32) {
    if wheels.is_empty() {
        return;
    }
    let sum: f32 = wheels.iter().sum();
    if locked {
        let m = sum / wheels.len() as f32;
        wheels.iter_mut().for_each(|w| *w = m);
    } else if sum.abs() > 1.0 && wheels.iter().any(|w| w.abs() < 0.1) {
        for w in wheels.iter_mut() {
            if w.abs() < 0.1 {
                *w = 0.1 * sign_ds;
            }
        }
        let new: f32 = wheels.iter().sum();
        if new != 0.0 {
            let k = sum / new;
            wheels.iter_mut().for_each(|w| *w *= k);
        }
    }
}

/// Torque on the gearbox output shaft (4.4, computed before the engine-speed update of the same sub-step):
/// `((T_cl,prev + T_net) * g - (c_t + c_r) * w_ds - (g^2 * I_e + I_t) * (w_ds - w_ds,prev) / h) * (1 - p)`, 0 while
/// the engine is stalled. Returns `(t, t_out)`: the load filter reads `t`, the wheels get `t_out` (0 while stalled).
/// `drag` is `c_t + c_r` of 3.9.
/// Parity: truck-physics-complete 4.4 (truck-drivetrain Round 3).
pub fn gearbox_output_torque(
    t_cl_prev: f32,
    t_net: f32,
    g: f32,
    drag: f32,
    w_ds: f32,
    w_ds_prev: f32,
    i_e: f32,
    i_t: f32,
    h: f32,
    p: f32,
    stalled: bool,
) -> (f32, f32) {
    let t = ((t_cl_prev + t_net) * g - drag * w_ds - (g * g * i_e + i_t) * (w_ds - w_ds_prev) / h)
        * (1.0 - p);
    (t, if stalled { 0.0 } else { t })
}

/// Filtered load that follows the output torque (4.4): `0.9 * load + (b_level + accelerator) * k * |T_out|`,
/// `k = 1.5e-5` with the clutch pedal at 0 and else 0; the engine-brake level `b_level` counts only at 755 rev/min and
/// above. Its use (sound or fuel) is not read.
/// Parity: truck-physics-complete 4.4 (truck-drivetrain Round 3).
pub fn load_filter(
    load: f32,
    b_level: f32,
    rpm_e: f32,
    accelerator: f32,
    t_out: f32,
    p: f32,
) -> f32 {
    let k = if p == 0.0 { 1.5e-5 } else { 0.0 };
    0.9 * load + (if rpm_e >= 755.0 { b_level } else { 0.0 } + accelerator) * k * t_out.abs()
}

/// Path A clutch-feedback torque stored for the wheels (4.2 A, truck-drivetrain Round 3):
/// `T_cl - (T_net - (w_ds - w_ds,prev) * g * I_e / h)`.
pub fn path_a_feedback(
    t_cl: f32,
    t_net: f32,
    w_ds: f32,
    w_ds_prev: f32,
    g: f32,
    i_e: f32,
    h: f32,
) -> f32 {
    t_cl - (t_net - (w_ds - w_ds_prev) * g * i_e / h)
}

#[cfg(test)]
mod powertrain_tests {
    use super::*;

    // truck-physics-complete 4.5: locked, open and the low-speed guard.
    #[test]
    fn s4_5_differential() {
        let mut w = [10.0, 20.0, 30.0, 40.0];
        differential(&mut w, true, 1.0);
        assert_eq!(w, [25.0; 4]);
        let mut w = [10.0, 20.0, 30.0, 40.0];
        differential(&mut w, false, 1.0);
        assert_eq!(w, [10.0, 20.0, 30.0, 40.0]);
        // One wheel nearly stopped while the sum is above 1: it is set to 0.1 and all are scaled to keep the sum.
        let mut w = [0.05, 10.0, 10.0, 10.0];
        let sum: f32 = w.iter().sum();
        differential(&mut w, false, 1.0);
        assert!((w.iter().sum::<f32>() - sum).abs() < 1e-4);
        assert!(w[0] > 0.09 && w[0] < 0.11);
    }

    // truck-physics-complete 4.4: wheel torque with and without the SP-6 guard.
    #[test]
    fn s4_4_wheel_torque_guard() {
        let free = wheel_drive_torque(false, 14.4, 3.25, 4.0, 1.0, -100.0, 0.0, 50.0, 100.0);
        assert_eq!(
            free, 0.0,
            "gearbox side 50 rad/s below the engine drops negative drive torque"
        );
        let kept = wheel_drive_torque(false, 14.4, 3.25, 4.0, 1.0, -100.0, 0.0, 95.0, 100.0);
        assert!(kept < 0.0, "within 10 rad/s the negative torque stays");
        assert_eq!(
            wheel_drive_torque(true, 14.4, 3.25, 4.0, 1.0, -100.0, 200.0, 50.0, 100.0),
            14.4 * 3.25 * 200.0 / 4.0
        );
        let (w_ds, w_c) = gearbox_speeds(&[10.0, 20.0], 3.25, 14.4);
        assert_eq!((w_ds, w_c), (3.25 * 15.0, 14.4 * 3.25 * 15.0));
        assert_eq!(
            wheel_added_inertia(1.0, 5.06, 2.53, 14.4, 3.25, 4.0),
            (5.06 * 14.4 * 14.4 + 2.53) * 3.25 * 3.25 / 4.0
        );
    }

    // truck-physics-complete 4.2 path B: W900, automatic, e = 1, engine 1200 rev/min, gearbox side 1500, no torque: 1454 rev/min.
    #[test]
    fn s4_2_path_b_w900_check() {
        let v = Viscosity {
            manual: 0.5,
            manual_connected: 10.0,
            clutch: 1.0,
            clutch_connected: 10.0,
            converter: 0.2,
            converter_locked: 10.0,
        };
        let k = coupling_strength(
            ClutchFamily::Automatic,
            false,
            &v,
            0.0,
            0.0,
            1200.0,
            650.0,
            2000.0,
            2508.0,
            1.0,
        );
        let w = path_b(1200.0 / RPM, 1500.0 / RPM, 0.0, 5.06, 1.0 / 180.0, k, 1.0);
        assert!((w * RPM - 1454.0).abs() < 1.0, "{}", w * RPM);
    }

    #[test]
    fn s4_1_axis_and_s4_3_converter() {
        assert_eq!(clutch_axis(0.2, 0.5), 0.2);
        assert_eq!(clutch_axis(1.0, 1.0), 1.0);
        assert_eq!(converter_multiplication(2.42, 0.0, 100.0), 2.42);
        assert_eq!(converter_multiplication(2.42, 100.0, 100.0), 1.0);
        assert_eq!(converter_multiplication(-1.0, 0.0, 100.0), 1.0);
    }
}
