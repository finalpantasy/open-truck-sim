//! Stall detection, engine lookup speed and the engine start flag (truck-drivetrain 3.7, Correction 12-10 ocv-dt).
//! Parity: truck-physics-complete 3.7.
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
