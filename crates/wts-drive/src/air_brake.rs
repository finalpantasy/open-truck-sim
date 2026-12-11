//! Brake air pressure and the retarder level (spec `brake-torque.md` 9.5 and
//! Parity: truck-physics-complete 3.9.
//! `brakes-shifts-coupling.md` 1.4/1.5).
//!
//! Air pressure never scales or delays service-brake torque; it only drives the
//! gauge, the low-pressure parking apply (decided in the driver update, see
//! [`LOW_PRESSURE_PARK_APPLY`]) and the compressor. Pedal-to-service-level and the
//! trailer service share stay open (game check BT-9): callers pass the demand in.
//!
//! Open: `pf` (parking flag byte) is never read for latch or pressure; its forwarding to the trailer is
//! not modeled (not visible in the oracle).

/// Relative pressure the compressor switches on below (strict).
pub const COMPRESSOR_ON: f32 = 0.84;
/// Relative pressure the compressor switches off above (strict).
pub const COMPRESSOR_OFF: f32 = 1.0;
/// Pressure the compressor fills toward.
pub const FILL_TARGET: f32 = 1.05;
/// Pressure cost per unit of application rise, and per parking release.
pub const USE_COST: f32 = 0.071;
/// `1 / 0.071`: the most application a pressure `p` can pay for in one step is `p` times this.
pub const USE_PER_PRESSURE: f32 = 14.084507;
/// At or below this pressure (air setting on, air-brake class) the driver update sets the
/// parking brake. The gate lives in the key/driver update (`driving-controls-complete.md` 3.2).
pub const LOW_PRESSURE_PARK_APPLY: f32 = 0.24;
/// Leak divisor: `L = d_L * dt / 2880`.
pub const LEAK_DIVISOR: f32 = 2880.0;
/// Trailer and truck pressures move this share of their difference toward each other per step.
pub const TRAILER_EQUALIZE: f32 = 0.25;
/// rad/s to rpm.
pub const RAD_S_TO_RPM: f32 = 9.549296;

/// Air state of the truck (and the trailer pressure when a trailer is on air).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AirState {
    /// Relative pressure, 1 = full tank.
    pub p: f32,
    /// Largest pressure seen.
    pub peak: f32,
    /// Compressor switched on.
    pub compressor_on: bool,
    /// Stored application (what the service demand has already been paid for).
    pub applied: f32,
    /// Parking-release latch (0 or 1).
    pub park_latch: f32,
    /// Trailer pressure.
    pub trailer_p: f32,
    /// Held stored application ("released" memory): the old application when demand fell to 0, 1.0
    /// after a parking apply cleared the latch. Nothing in this function reads it.
    pub held_app: f32,
}

/// Inputs of one step.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AirInput {
    /// Nominal tank pressure of the chassis; the model runs only when positive.
    pub nominal: f32,
    pub engine_running: bool,
    pub electric: bool,
    /// Engine speed, rad/s.
    pub engine_w: f32,
    /// Engine damage (clamped 0..1 here).
    pub engine_damage: f32,
    /// Leak damage `d_L` (clamped 0..1 here).
    pub leak_damage: f32,
    /// Service demand `V`.
    pub service: f32,
    /// Manual trailer share (used when a trailer is on air).
    pub manual_trailer: f32,
    /// Trailer state; 5 = coupled and on air.
    pub trailer_state: u32,
    /// Frame time.
    pub dt: f32,
    /// Global time factor.
    pub time_factor: f32,
    /// Parking level.
    pub parking_level: f32,
}


/// One pressure update, in the order of the spec (compressor, leak, brake use, parking, trailer).
pub fn step(s: &mut AirState, i: &AirInput) {
    if i.nominal <= 0.0 {
        return;
    }
    let dt = i.dt * i.time_factor;
    // 1. Compressor.
    if s.p < COMPRESSOR_ON {
        s.compressor_on = true;
    } else if s.p > COMPRESSOR_OFF {
        s.compressor_on = false;
    }
    if s.compressor_on && i.engine_running {
        let rate = if i.electric {
            1.0 / 240.0
        } else {
            i.engine_w * RAD_S_TO_RPM * (1.0 - i.engine_damage.clamp(0.0, 1.0)) / 240000.0
        };
        let np = s.p + rate * dt;
        s.p = if s.p < FILL_TARGET && np > FILL_TARGET { FILL_TARGET } else { np };
        if s.p > s.peak {
            s.peak = s.p;
        }
    }
    // 2. Leak.
    let l = i.leak_damage.clamp(0.0, 1.0) * dt / LEAK_DIVISOR;
    if l < s.p {
        s.p -= l;
    } else {
        s.p = 0.0;
    }
    if l < s.peak {
        s.peak -= l;
    } else {
        s.peak = 0.0;
    }
    // 3. Brake use.
    let on_air = i.trailer_state == 5;
    let v = if on_air { i.service.max(i.manual_trailer) } else { i.service };
    let mut cost = 0.0;
    if v <= 0.0 {
        if s.applied > 0.0 {
            s.held_app = s.applied;
        }
        s.applied = 0.0;
    } else if s.applied < v {
        let r = (v - s.applied).min(USE_PER_PRESSURE * s.p);
        s.applied += r;
        cost += USE_COST * r;
    }
    s.p -= cost;
    // 4. Parking release / apply.
    if i.parking_level <= 0.0 && s.park_latch <= 0.0 && s.p > USE_COST {
        s.p -= USE_COST;
        cost += USE_COST;
        s.park_latch = 1.0;
    }
    if i.parking_level > 0.5 && s.park_latch > 0.5 {
        s.park_latch = 0.0;
        s.held_app = 1.0;
    }
    // 5. Trailer on air.
    if on_air {
        s.trailer_p -= cost;
        let d = (s.trailer_p - s.p) * TRAILER_EQUALIZE;
        s.p += d;
        s.trailer_p -= d;
    }
}

/// Retarder level `r` as a float in 0..1 (never an integer index): the larger of the manual
/// level and the automatic level. Automatic (`g_retarder_auto`, default off) is the brake pedal 0..1.
pub fn retarder_level(manual: f32, auto_on: bool, pedal: f32) -> f32 {
    let auto = if auto_on { pedal.clamp(0.0, 1.0) } else { 0.0 };
    manual.max(auto)
}

/// Retarder level of position `pos` of `count` positions (`pos / count`; 3 positions give
/// 1/3, 2/3, 1 and, through `r^1.3`, the coefficients 0.24, 0.59, 1.00).
pub fn retarder_position_level(pos: u32, count: u32) -> f32 {
    if count == 0 {
        0.0
    } else {
        pos.min(count) as f32 / count as f32
    }
}

/// Retarder drag coefficient `c_r = 30 * factor * r^1.3` (the base is the float level itself).
pub fn retarder_coefficient(factor: f32, r: f32) -> f32 {
    30.0 * factor * r.powf(1.3)
}

#[cfg(test)]
mod tests {
    use super::*;

    const AIR: &str = include_str!("../tests/data/ocv-brk-air.tsv");
    const RET: &str = include_str!("../tests/data/ocv-brk-retarder.tsv");
    const RET_LIVE: &str = include_str!("../tests/data/snapphys-retarder.tsv");

    fn rows(t: &str) -> Vec<Vec<f32>> {
        t.lines().skip(1).map(|l| l.split('\t').map(|c| c.parse().unwrap()).collect()).collect()
    }

    fn run_row(c: &[f32]) -> AirState {
        let mut s = AirState {
            p: c[1], peak: c[2], compressor_on: c[3] != 0.0, applied: c[4], park_latch: c[5],
            trailer_p: c[17], held_app: 0.0,
        };
        let i = AirInput {
            nominal: c[0], engine_running: c[7] != 0.0, electric: c[8] != 0.0, engine_w: c[9],
            engine_damage: c[10], leak_damage: c[11], service: c[12], time_factor: c[13],
            dt: c[14], parking_level: c[15], manual_trailer: c[18],
            trailer_state: if c[6] == 5.0 { 5 } else { 0 },
        };
        step(&mut s, &i);
        s
    }

    // The table writes the compressor flag as a 16-bit read: 256 (low byte 0) appears when the step
    // switches it off. Only the low byte is the flag; the stray high byte is not in the spec.
    fn matches(s: &AirState, c: &[f32]) -> bool {
        let ok = |a: f32, b: f32| (a - b).abs() <= 1e-6 * b.abs().max(1.0);
        ok(s.p, c[19]) && ok(s.peak, c[20]) && (s.compressor_on as u32) == (c[21] as u32 & 0xff)
            && ok(s.applied, c[22]) && s.park_latch == c[23] && ok(s.trailer_p, c[25]) && ok(s.held_app, c[24])
    }

    // truck-physics-complete 3.9
    #[test]
    fn s9_5_air_pressure_update_oracle_rows() {
        let r = rows(AIR);
        assert_eq!(r.len(), 14976);
        let (mut n, mut bad) = (0, 0);
        for c in r.iter() {
            n += 1;
            let s = run_row(c);
            if !matches(&s, c) {
                if bad < 5 { eprintln!("row {c:?} -> {s:?}"); }
                bad += 1;
            }
        }
        assert_eq!(n, 14976);
        assert_eq!(bad, 0, "rows differing");
    }

    #[test]
    fn s9_5_trailer_on_air_oracle_rows() {
        let t = rows(include_str!("../tests/data/ocv-air2-trailer.tsv"));
        assert_eq!(t.len(), 576);
        let mut bad = 0;
        for c in &t {
            let mut s = AirState { p: c[1], peak: c[2], compressor_on: c[3] != 0.0, applied: c[4], park_latch: c[5], trailer_p: c[17], held_app: 0.0 };
            let i = AirInput { nominal: c[0], engine_running: c[7] != 0.0, electric: c[8] != 0.0, engine_w: c[9], engine_damage: c[10], leak_damage: c[11], service: c[12], time_factor: c[13], dt: c[14], parking_level: c[15], manual_trailer: c[18], trailer_state: 5 };
            step(&mut s, &i);
            let ok = |a: f32, b: f32| (a - b).abs() <= 1e-6 * b.abs().max(1.0);
            if !(ok(s.p, c[19]) && ok(s.applied, c[20]) && s.park_latch == c[21] && ok(s.trailer_p, c[22])) {
                if bad < 5 { eprintln!("row {c:?} -> {s:?}"); }
                bad += 1;
            }
        }
        assert_eq!(bad, 0, "rows differing");
    }

    #[test]
    fn s9_5_held_application_memory() {
        let (mut s, mut i) = base();
        i.engine_running = false;
        s.applied = 0.5;
        step(&mut s, &i);
        assert_eq!((s.held_app, s.applied), (0.5, 0.0));
        step(&mut s, &i); // application already 0: keeps the value
        assert_eq!(s.held_app, 0.5);
        i.parking_level = 1.0;
        step(&mut s, &i);
        assert_eq!(s.held_app, 1.0);
    }

    fn base() -> (AirState, AirInput) {
        (
            AirState { p: 0.5, peak: 1.0, compressor_on: true, applied: 0.0, park_latch: 1.0, trailer_p: 0.5, held_app: 0.0 },
            AirInput { nominal: 8.5, engine_running: true, electric: false, engine_w: 100.0, engine_damage: 0.0,
                leak_damage: 0.0, service: 0.0, manual_trailer: 0.0, trailer_state: 0, dt: 1.0,
                time_factor: 1.0, parking_level: 0.0 },
        )
    }

    #[test]
    fn s9_5_compressor_rate_rpm_and_engine_damage() {
        let (mut s, i) = base();
        step(&mut s, &i);
        let rate = 100.0 * 9.549296 / 240000.0;
        assert!((s.p - (0.5 + rate)).abs() < 1e-6);
        let (mut s, mut i) = base();
        i.engine_damage = 0.5;
        step(&mut s, &i);
        assert!((s.p - (0.5 + rate * 0.5)).abs() < 1e-6);
        i.engine_damage = 7.0; // clamped to 1: no fill
        let (mut s2, _) = base();
        step(&mut s2, &i);
        assert_eq!(s2.p, 0.5);
        let (mut s3, mut i3) = base();
        i3.engine_running = false;
        step(&mut s3, &i3);
        assert_eq!(s3.p, 0.5);
    }

    #[test]
    fn s9_5_compressor_electric_and_cap() {
        let (mut s, mut i) = base();
        i.electric = true;
        i.engine_running = true;
        step(&mut s, &i);
        assert!((s.p - (0.5 + 1.0 / 240.0)).abs() < 1e-6);
        let (mut s, mut i) = base();
        i.electric = true;
        i.dt = 1000.0; // would pass 1.05
        step(&mut s, &i);
        assert_eq!(s.p, 1.05);
        assert_eq!(s.peak, 1.05);
    }

    #[test]
    fn s9_5_compressor_hysteresis() {
        let (mut s, mut i) = base();
        i.engine_running = false;
        s.compressor_on = false;
        s.p = 0.83;
        step(&mut s, &i);
        assert!(s.compressor_on);
        s.p = 1.0; // not strictly above 1.0: stays on
        step(&mut s, &i);
        assert!(s.compressor_on);
        s.p = 1.02;
        step(&mut s, &i);
        assert!(!s.compressor_on);
    }

    #[test]
    fn s9_5_time_factor_scales_dt() {
        let (mut a, i) = base();
        let (mut b, mut j) = base();
        j.time_factor = 2.0;
        step(&mut a, &i);
        step(&mut b, &j);
        let rate = 100.0 * 9.549296 / 240000.0;
        assert!((b.p - (0.5 + 2.0 * rate)).abs() < 1e-6);
        // leak uses the same scaled dt
        let (mut s, mut k) = base();
        k.engine_running = false;
        k.leak_damage = 1.0;
        k.time_factor = 2.0;
        step(&mut s, &k);
        assert!((s.p - (0.5 - 2.0 / 2880.0)).abs() < 1e-6);
    }

    #[test]
    fn s9_5_leak_clamps_and_empties() {
        let (mut s, mut i) = base();
        i.engine_running = false;
        i.leak_damage = 3.0; // clamped to 1
        step(&mut s, &i);
        assert!((s.p - (0.5 - 1.0 / 2880.0)).abs() < 1e-6);
        let (mut s, mut i) = base();
        i.engine_running = false;
        i.leak_damage = 1.0;
        i.dt = 5000.0;
        step(&mut s, &i);
        assert_eq!(s.p, 0.0);
        assert_eq!(s.peak, 0.0);
    }

    #[test]
    fn s9_5_brake_use_cost_and_clear() {
        let (mut s, mut i) = base();
        i.engine_running = false;
        i.service = 0.5;
        step(&mut s, &i);
        assert!((s.applied - 0.5).abs() < 1e-6);
        assert!((s.p - (0.5 - 0.071 * 0.5)).abs() < 1e-6);
        let p = s.p;
        step(&mut s, &i); // already applied: free
        assert_eq!(s.p, p);
        i.service = 0.0;
        step(&mut s, &i); // clearing is free
        assert_eq!((s.p, s.applied), (p, 0.0));
        // rise limited by 14.084507 * p
        let (mut s, mut i) = base();
        i.engine_running = false;
        i.service = 1.0;
        s.p = 0.01;
        s.park_latch = 1.0;
        step(&mut s, &i);
        assert!((s.applied - 0.14084507).abs() < 1e-6);
    }

    #[test]
    fn s9_5_manual_trailer_share_only_with_trailer_on_air() {
        let (mut s, mut i) = base();
        i.engine_running = false;
        i.manual_trailer = 0.8;
        step(&mut s, &i);
        assert_eq!(s.applied, 0.0);
        let (mut s, mut i) = base();
        i.engine_running = false;
        i.manual_trailer = 0.8;
        i.trailer_state = 5;
        step(&mut s, &i);
        assert!((s.applied - 0.8).abs() < 1e-6);
        // trailer pays the same cost, then both move a quarter toward each other
        let cost = 0.071 * 0.8;
        let (p, t) = (0.5 - cost, 0.5 - cost);
        assert!((s.p - p).abs() < 1e-6 && (s.trailer_p - t).abs() < 1e-6);
    }

    #[test]
    fn s9_5_parking_release_and_apply() {
        // driving-controls-complete 3, 3.1, 3.2: release costs 0.071 (needs more than that); apply happens at pressure 0.24 or less.
        let (mut s, mut i) = base();
        i.engine_running = false;
        s.park_latch = 0.0;
        step(&mut s, &i);
        assert_eq!(s.park_latch, 1.0);
        assert!((s.p - 0.429).abs() < 1e-6);
        i.parking_level = 1.0;
        step(&mut s, &i);
        assert_eq!(s.park_latch, 0.0);
        // too little air to release
        let (mut s, mut i) = base();
        i.engine_running = false;
        s.park_latch = 0.0;
        s.p = 0.07;
        step(&mut s, &i);
        assert_eq!(s.park_latch, 0.0);
    }

    #[test]
    fn s9_5_trailer_equalizes_a_quarter() {
        let (mut s, mut i) = base();
        i.engine_running = false;
        i.trailer_state = 5;
        s.trailer_p = 0.9;
        step(&mut s, &i);
        assert!((s.p - 0.6).abs() < 1e-6 && (s.trailer_p - 0.8).abs() < 1e-6);
    }

    #[test]
    fn s9_5_no_tank_no_update() {
        let (mut s, mut i) = base();
        i.nominal = 0.0;
        i.leak_damage = 1.0;
        i.service = 1.0;
        let before = s;
        step(&mut s, &i);
        assert_eq!(s, before);
    }

    #[test]
    fn s9_5_retarder_level_is_float_max_of_manual_and_auto() {
        assert_eq!(retarder_level(0.25, false, 1.0), 0.25);
        assert_eq!(retarder_level(0.25, true, 0.6), 0.6);
        assert_eq!(retarder_level(0.5, true, 0.2), 0.5);
        assert_eq!(retarder_position_level(2, 3), 2.0 / 3.0);
        let c = [1, 2, 3].map(|p| retarder_coefficient(1.0, retarder_position_level(p, 3)) / 30.0);
        assert!((c[0] - 0.24).abs() < 0.005 && (c[1] - 0.59).abs() < 0.005 && (c[2] - 1.0).abs() < 1e-6);
    }

    #[test]
    fn s9_5_retarder_coefficient_is_r_pow_1_3() {
        // The oracle's `pw` column is r^1.3 (6 significant digits, so a relative 1e-4 bound).
        for t in [RET, RET_LIVE] {
            for c in rows(t) {
                let (r, pw) = (c[0], c[1]);
                let want = 30.0 * pw;
                let got = retarder_coefficient(1.0, r);
                assert!((got - want).abs() <= 1e-4 * want.max(1e-3), "r {r} pw {pw} got {got}");
            }
        }
        assert_eq!(retarder_coefficient(1.0, 0.0), 0.0);
        assert!((retarder_coefficient(2.0, 1.0) - 2.0 * retarder_coefficient(1.0, 1.0)).abs() < 1e-6);
    }
}
