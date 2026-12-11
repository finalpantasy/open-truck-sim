//! The automatic gearbox controller states and clutch rates (truck-drivetrain 4.8).
//! Parity: truck-physics-complete 4.8.
//!
//! States: 0 idle, 1 wait, 2 declutch, 3 engage. Open: the manual class may
//! differ where a virtual answer enters; the converter lock-inhibit rule (open
//! item 6) is an input here.

/// Which clutch family the truck has.
#[derive(Debug, Clone, Copy, Default)]
pub struct Kind {
    pub electric: bool,
    /// `stall_torque_ratio > 0`.
    pub converter: bool,
}

/// Neutral wait: `0.5 * shift_time`, zero with a converter or an electric engine.
/// truck-physics-complete 4.8.
pub fn neutral_wait(k: Kind, shift_time: f32) -> f32 {
    if k.electric || k.converter { 0.0 } else { 0.5 * shift_time }
}

/// Declutch (opening) rate in pedal units per second: `6 / shift_time`, doubled
/// from neutral into first or reverse, times 100 toward neutral; 100 with a
/// converter or electric engine.
/// truck-physics-complete 4.8.
pub fn open_rate(k: Kind, shift_time: f32, gear: i32, target: i32) -> f32 {
    if k.electric || k.converter {
        return 100.0;
    }
    let mut r = 6.0 / shift_time;
    if gear == 0 && (target == 1 || target == -1) {
        r *= 2.0;
    }
    if target == 0 {
        r *= 100.0;
    }
    r
}

/// Closing rate: `3 / shift_time`, 5 with a converter or electric engine, 0.2
/// while the converter lock is inhibited; with the automatic clutch on a
/// non-electric engine, below `idle + 150` rev/min it is scaled by
/// `clamp((rpm_e - (idle - 200)) / 350, 0, 1)`.
/// truck-physics-complete 4.8.
pub fn close_rate(k: Kind, shift_time: f32, lock_inhibited: bool, auto_clutch: bool, rpm_e: f32, idle: f32) -> f32 {
    let mut r = if lock_inhibited {
        0.2
    } else if k.electric || k.converter {
        5.0
    } else {
        3.0 / shift_time
    };
    if auto_clutch && !k.electric && rpm_e < idle + 150.0 {
        r *= ((rpm_e - (idle - 200.0)) / 350.0).clamp(0.0, 1.0);
    }
    r
}

#[derive(Debug, Clone, Copy)]
pub struct CtlIn {
    pub state: u8,
    pub target: i32,
    pub gear: i32,
    pub pedal: f32,
    pub throttle: f32,
    pub timer: f32,
    /// Engine speed, rev/min, and the engine start flag (3.7).
    pub rpm_e: f32,
    pub start_flag: bool,
    pub shift_time: f32,
    pub kind: Kind,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CtlOut {
    pub state: u8,
    pub gear: i32,
    pub timer: f32,
    /// Clutch rate (pedal units per second) and the clutch target the controller asks for.
    pub rate: f32,
    pub clutch_target: f32,
    /// A change was wanted (state 0 to 2).
    pub change_wanted: bool,
    /// The gear was set (state 1 to 3).
    pub gear_set: bool,
}

/// One controller step of 1/60 s.
/// truck-physics-complete 4.8.
pub fn ctl_step(i: &CtlIn) -> CtlOut {
    let mut o = CtlOut { state: i.state, gear: i.gear, timer: i.timer, rate: 0.0, clutch_target: 0.0, change_wanted: false, gear_set: false };
    match i.state {
        0 => {
            if i.target != i.gear {
                o.change_wanted = true;
                o.state = 2;
            }
        }
        2 => {
            o.clutch_target = 1.0;
            o.rate = open_rate(i.kind, i.shift_time, i.gear, i.target);
            if i.pedal >= 1.0 {
                o.state = 1;
                // truck-drivetrain GB-C2: state 1 starts its wait timer at `0.5 * shift_time` (0 with a converter or electric engine).
                o.timer = neutral_wait(i.kind, i.shift_time);
            }
        }
        1 => {
            o.timer = i.timer - 1.0 / 60.0;
            let both_in_gear = i.gear != 0 && i.target != 0;
            if o.timer > 0.0 && i.gear != i.target && both_in_gear {
                // Keep waiting.
            } else if i.gear == 0 && i.target != 0 && i.throttle <= 0.0 {
                // From neutral the new gear needs throttle (manual class).
            } else {
                o.gear = i.target;
                o.gear_set = true;
                o.state = 3;
            }
        }
        3 => {
            o.clutch_target = 0.0;
            o.rate = if i.rpm_e <= 0.0 {
                0.0
            } else if i.start_flag {
                0.2
            } else {
                3.0 / i.shift_time
            };
            o.state = if i.target != i.gear {
                2
            } else if i.pedal <= 0.0 {
                0
            } else {
                3
            };
        }
        _ => {}
    }
    o
}

// ---- GB-N stop to neutral ----------------------------------------------------------------------------

/// Inputs of the stop-to-neutral test (truck-drivetrain GB-N).
#[derive(Debug, Clone, Copy)]
pub struct StopIn {
    /// Current gear (signed, 0 neutral).
    pub gear: i32,
    pub rpm_e: f32,
    /// `rpm_idle` plus the cold addition.
    pub idle: f32,
    /// Clutch pedal value `p` (1 open).
    pub clutch: f32,
    /// The truck's applied service-brake level `B`.
    pub brake: f32,
    /// The start (launch) flag of 3.7.
    pub launch: bool,
    /// The hill-start-assist latch and the accelerator input along the travel direction.
    pub hill_latch: f32,
    pub travel_accel: f32,
    /// A real automatic with `torque_converter_crawl` while `g_transmission_crawl_ignore` is 0 skips the test (N1).
    pub crawl_exempt: bool,
}

/// GB-N: true when the target gear becomes neutral. Tested every frame in gear (N1); N2 a, b, c.
/// truck-physics-complete 4.8.
pub fn stop_to_neutral(i: &StopIn) -> bool {
    if i.gear == 0 || i.crawl_exempt {
        return false;
    }
    let floor = 0.8 * i.idle;
    i.rpm_e < floor
        || (i.rpm_e < floor + (1.0 - i.clutch) * i.idle * i.brake && !i.launch)
        || (i.hill_latch > 0.0 && i.travel_accel <= 0.0)
}

/// GB-N3: when the target is neutral the direction state steps from drive (4) to 3 and from reverse (0) to 1.
pub fn dir_after_neutral(d: u8) -> u8 {
    match d {
        4 => 3,
        0 => 1,
        d => d,
    }
}

// ---- GB-K controller throttle and kickdown -------------------------------------------------------------

/// GB-K2: `(armed, kickdown)` after one update. Exists only when adaptive (otherwise both are left as they are, as the table `fable-gbx-dec` shows); arms when `f < 0.7`, fires when
/// armed and `f > 0.99`; arming and firing never share a frame. The flag is cleared by a gear search (K3), not here.
pub fn kickdown_step(adaptive: bool, f: f32, armed: bool, flag: bool) -> (bool, bool) {
    if !adaptive {
        return (armed, flag);
    }
    if !armed {
        (f < 0.7, flag)
    } else if f > 0.99 {
        (false, true)
    } else {
        (true, flag)
    }
}

/// GB-K1: `(f, hold)` after one update. Not adaptive: `f = a`. Adaptive (`q` > 0): `f = a` and the hold restarts at
/// `4 / q` when (`f <= a` and the controller is in state 0) or the hold is below 0; else the hold drops by `dt`.
pub fn throttle_step(adaptive: bool, q: f32, a: f32, f: f32, hold: f32, state_idle: bool, dt: f32) -> (f32, f32) {
    if !adaptive {
        return (a, hold);
    }
    if (f <= a && state_idle) || hold < 0.0 {
        (a, 4.0 / q)
    } else {
        (f, hold - dt)
    }
}

// ---- GB-C4 / C5 / C6 clutch movement ---------------------------------------------------------------------

/// GB-C4: the closing rate of state 3. The launch flag lowers it to 0.2 only while `rpm_c <= down_n`
/// (above that the flag is ignored); converter, electric and the anti-stall factor as [`close_rate`].
/// truck-physics-complete 4.8.
#[allow(clippy::too_many_arguments)]
pub fn engage_rate(k: Kind, shift_time: f32, launch: bool, rpm_c: f32, down_n: f32, auto_clutch: bool, rpm_e: f32, idle: f32) -> f32 {
    close_rate(k, shift_time, launch && rpm_c <= down_n, auto_clutch, rpm_e, idle)
}

/// GB-C5: the clutch value `p` after one frame. Exception: automatic clutch, no converter, closing (`p` above
/// the target) with the launch flag set moves only while `rpm_e > down_n` and the engine speed is not falling.
#[allow(clippy::too_many_arguments)]
pub fn clutch_move(p: f32, target: f32, rate: f32, dt: f32, auto_clutch: bool, converter: bool, launch: bool, rpm_e: f32, rpm_prev: f32, down_n: f32) -> f32 {
    if auto_clutch && !converter && p > target && launch && !(rpm_e > down_n && rpm_e >= rpm_prev) {
        return p;
    }
    let step = rate * dt;
    if p < target { (p + step).min(target) } else { (p - step).max(target) }
}

/// GB-C6: hill hold in the launch (simple automatic only): state 2 with the launch flag sets the applied brake
/// level to 1; state 3 with the launch flag, `p > 0.8` and pitch above 1 degree either way raises it to
/// `|pitch| / 45 * p`.
pub fn hill_hold_brake(simple: bool, state: u8, launch: bool, p: f32, pitch_deg: f32, b: f32) -> f32 {
    if !simple || !launch {
        b
    } else if state == 2 {
        1.0
    } else if state == 3 && p > 0.8 && pitch_deg.abs() > 1.0 {
        b.max(pitch_deg.abs() / 45.0 * p)
    } else {
        b
    }
}

// ---- GB-T throttle given to the engine during a shift ------------------------------------------------------

/// Inputs of the shift-throttle target (truck-drivetrain GB-T).
#[derive(Debug, Clone, Copy)]
pub struct ShiftThrIn {
    pub state: u8,
    pub kind: Kind,
    /// The accelerator pedal given to the truck.
    pub a: f32,
    pub rpm_e: f32,
    /// Gear and target (signed) with their signed ratios `g_n`, `g_t` (0 for neutral), and the gearbox output
    /// speed `n_s` (rev/min, signed).
    pub gear: i32,
    pub target: i32,
    pub g_n: f32,
    pub g_t: f32,
    pub n_s: f32,
    /// Elapsed part of the neutral wait, 0..1.
    pub wait_part: f32,
    pub launch: bool,
    /// Clutch value `p`, the idle governor's throttle and the idle speed (T4 converter launch).
    pub clutch: f32,
    pub idle_gov: f32,
    pub idle: f32,
    /// The shift-hold throttle `h` of the engine (found at load).
    pub h: f32,
    /// A gearbox with the automatic clutch (T1).
    pub auto_clutch: bool,
}

/// GB-T: `None` means the throttle drops to 0 at once (T3, neutral); `Some(u)` is the filter target.
/// truck-physics-complete 4.8.
pub fn shift_throttle_target(i: &ShiftThrIn) -> Option<f32> {
    if i.state == 0 || !i.auto_clutch {
        return Some(i.a);
    }
    // State 2 and the converter case compare the SIGNED ratios (neutral is ratio 0: 5 to neutral is an upshift, neutral to 5 is not;
    // reverse -1 to -2 is a downshift). The non-converter rev-match branch compares gear numbers.
    // truck-physics-complete reader round 2026-12-11 RQ-TPB5-2.
    let up = i.g_t < i.g_n;
    let (conv, elec) = (i.kind.converter, i.kind.electric);
    match i.state {
        2 => Some(if !conv { 0.0 } else if up { i.a.min(i.h) } else { i.a.min(0.25) }),
        1 => {
            if i.target == 0 || i.gear == 0 {
                return None;
            }
            if conv {
                return Some(if up { i.a.min(i.h) } else { i.a.min(0.25) });
            }
            if elec {
                return Some(0.0);
            }
            let r = if i.target.abs() > i.gear.abs() { i.n_s * i.g_t } else { i.n_s * (i.g_n + (i.g_t - i.g_n) * i.wait_part) };
            Some((0.01 * (r - i.rpm_e) + i.h).clamp(0.0, 0.2))
        }
        3 => {
            if i.launch {
                if conv && i.clutch > 0.7 {
                    Some(i.a.min((i.idle_gov + 0.01 * (3.0 * i.idle * (i.a + 1.0) - i.rpm_e)).clamp(0.0, 1.0)))
                } else {
                    Some(i.a)
                }
            } else if conv || elec {
                Some(i.a.min(0.25))
            } else {
                Some((0.01 * (i.n_s * i.g_n - i.rpm_e) + i.h).clamp(0.0, 0.2))
            }
        }
        _ => Some(i.a),
    }
}

/// GB-T: the engine's throttle after one update: `E += 0.5 * (u - E)` (electric: `E = u`); `None` target gives 0.
pub fn shift_throttle_step(e: f32, target: Option<f32>, electric: bool) -> f32 {
    match target {
        None => 0.0,
        Some(u) if electric => u,
        Some(u) => e + 0.5 * (u - e),
    }
}

// ---- GB-B engine brake and retarder with the gearbox -----------------------------------------------------------

/// GB-B2 gate on the manual levels: `(engine_brake, retarder)`. Accelerator above 0 and brake 0: both 0; accelerator
/// and brake above 0: retarder only; accelerator 0: engine brake only with the clutch axis at 0 and a gear in, retarder in any gear.
/// truck-physics-complete 4.9.2.
pub fn brake_levels_manual(accel: f32, brake: f32, clutch_axis: f32, gear: i32, eb_manual: f32, ret_manual: f32) -> (f32, f32) {
    if accel > 0.0 {
        if brake > 0.0 { (0.0, ret_manual) } else { (0.0, 0.0) }
    } else {
        (if clutch_axis <= 0.0 && gear != 0 { eb_manual } else { 0.0 }, ret_manual)
    }
}

/// GB-B3 automatic values: `(engine_brake_level, retarder_level, downshift_flag)`. `positions` is the engine's
/// engine-brake position count; the flag needs brake input at or above 0.99 and the engine's `engine_brake_downshift`.
/// truck-physics-complete 4.9.2.
pub fn brake_levels_auto(motor_auto: bool, retarder_auto: bool, brake: f32, positions: u32, eb_downshift: bool) -> (f32, f32, bool) {
    let (mut eb, mut flag) = (0.0, false);
    if motor_auto && brake > 0.0 {
        eb = if positions < 2 { 1.0 } else { brake };
        flag = brake >= 0.99 && eb_downshift;
    }
    (eb, if retarder_auto && brake > 0.0 { brake } else { 0.0 }, flag)
}

/// GB-B5 cruise-control brake request, accelerator 0 (read once, no table).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct CruiseBrake {
    pub engine_brake: f32,
    pub retarder: f32,
    pub downshift: bool,
    pub service_brake: f32,
}

/// GB-B5: over-speed `o = |v| km/h - max(set + s - 0.25, set + 0.25)` with `s` the smart value (1 when adaptive
/// cruise is on and the value is negative). Retarder: `clamp(o, 0, 1)`. Else an engine with engine brake:
/// level `min(o, 1)` for `o >= 0` and the flag when `engine_brake_downshift` and (`o > 5` or already set). Else,
/// with adaptive cruise, service brake `clamp(0.15 * o, 0, 0.15)`.
#[allow(clippy::too_many_arguments)]
pub fn brake_levels_cruise(speed_kmh: f32, set_kmh: f32, smart: f32, adaptive_cruise: bool, has_retarder: bool, has_engine_brake: bool, eb_downshift: bool, flag_was: bool) -> CruiseBrake {
    let s = if adaptive_cruise && smart < 0.0 { 1.0 } else { smart };
    let o = speed_kmh.abs() - (set_kmh + s - 0.25).max(set_kmh + 0.25);
    let mut out = CruiseBrake::default();
    if has_retarder {
        out.retarder = o.clamp(0.0, 1.0);
    } else if has_engine_brake {
        if o >= 0.0 {
            out.engine_brake = o.min(1.0);
        }
        out.downshift = eb_downshift && (o > 5.0 || flag_was);
    } else if adaptive_cruise {
        out.service_brake = (0.15 * o).clamp(0.0, 0.15);
    }
    out
}

/// GB-B6: an electric engine's regeneration level from the brake input.
pub fn regen_level(brake: f32, auto_value: f32) -> f32 {
    if brake > 0.0 { (4.0 * brake).clamp(0.0, 1.0).max(auto_value) } else { auto_value }
}

/// GB-B1: each level is the largest of the manual, automatic and cruise values.
pub fn brake_level(manual: f32, auto: f32, cruise: f32) -> f32 {
    manual.max(auto).max(cruise).clamp(0.0, 1.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::drivetrain_engine::{Kind as EngineKind, kind_from_id};
    use crate::drivetrain_tsv::{Table, near};

    const DIESEL: Kind = Kind { electric: false, converter: false };

    // truck-physics-complete 4.8
    #[test]
    fn s4_8_close_rate_oracle_rows() {
        let t = Table::parse(include_str!("../tests/data/drivetrain-closerate.tsv"));
        assert_eq!(t.rows.len(), 224);
        for (i, r) in t.rows.iter().enumerate() {
            let k = Kind { electric: kind_from_id(t.id(i, t.col("type"))) == EngineKind::Electric, converter: r[t.col("stall")] > 0.0 };
            let got = close_rate(k, r[t.col("st")], r[t.col("slow")] != 0.0, r[t.col("auto")] != 0.0, r[t.col("rpm")], r[t.col("idle")]);
            assert!(near(got, r[t.col("rate_per_s")], 1e-4), "{r:?} gave {got}");
        }
    }

    #[test]
    fn s4_8_neutral_wait_oracle_rows() {
        let t = Table::parse(include_str!("../tests/data/drivetrain-neutralwait.tsv"));
        assert_eq!(t.rows.len(), 24);
        for (i, r) in t.rows.iter().enumerate() {
            let k = Kind { electric: kind_from_id(t.id(i, t.col("type"))) == EngineKind::Electric, converter: r[t.col("stall")] > 0.0 };
            assert!(near(neutral_wait(k, r[t.col("st")]), r[t.col("wait_s")], 1e-6), "{r:?}");
        }
    }

    #[test]
    fn s4_8_controller_states_0_to_2() {
        let t = Table::parse(include_str!("../tests/data/snapphys-gearctl.tsv"));
        let (mut n, mut bad) = (0, Vec::new());
        for r in t.rows.iter().filter(|r| !r[7].is_nan()) {
            let i = CtlIn { state: r[0] as u8, target: r[1] as i32, gear: r[2] as i32, pedal: r[3], throttle: r[4], timer: r[5], rpm_e: 800.0, start_flag: false, shift_time: 1.0, kind: DIESEL };
            let o = ctl_step(&i);
            let want_state = r[7] as u8;
            let ok = o.state == want_state && o.gear == r[8] as i32 && near(o.rate, r[9], 1e-6) && near(o.clutch_target, r[10], 1e-6) && o.gear_set == (r[11] != 0.0) && o.change_wanted == (r[12] != 0.0) && (o.timer - r[13]).abs() < 1e-4;
            n += 1;
            if !ok {
                bad.push(r.clone());
            }
        }
        assert!(n > 1000);
        assert!(bad.is_empty(), "{} of {n} differ, first {:?}", bad.len(), bad.first());
    }

    #[test]
    fn s4_8_controller_state_3_engage() {
        let t = Table::parse(include_str!("../tests/data/snapphys-gearctl3.tsv"));
        assert_eq!(t.rows.len(), 864);
        for r in &t.rows {
            // st tgt gear pedal thr tmr v s345 f344 rpm | st1 gear1 clr_rate clr_tgt f2c f34 tmr1 tgt1
            let i = CtlIn { state: 3, target: r[1] as i32, gear: r[2] as i32, pedal: r[3], throttle: r[4], timer: r[5], rpm_e: r[9], start_flag: r[8] != 0.0, shift_time: 1.0, kind: DIESEL };
            let o = ctl_step(&i);
            assert!(o.state == r[10] as u8 && o.gear == r[11] as i32 && near(o.rate, r[12], 1e-6) && near(o.clutch_target, r[13], 1e-6), "{r:?} gave {o:?}");
        }
    }

    #[test]
    fn s4_8_open_rate_rules() {
        assert_eq!(open_rate(DIESEL, 1.0, 5, 6), 6.0);
        assert_eq!(open_rate(DIESEL, 1.0, 0, 1), 12.0);
        assert_eq!(open_rate(DIESEL, 1.0, 0, -1), 12.0);
        assert_eq!(open_rate(DIESEL, 1.0, 5, 0), 600.0);
        assert_eq!(open_rate(Kind { electric: true, converter: false }, 1.0, 5, 6), 100.0);
    }
}

#[cfg(test)]
mod batch5_tests {
    use super::*;

    const DIESEL: Kind = Kind { electric: false, converter: false };

    fn stop_in() -> StopIn {
        StopIn { gear: 6, rpm_e: 1000.0, idle: 650.0, clutch: 0.0, brake: 0.0, launch: false, hill_latch: 0.0, travel_accel: 1.0, crawl_exempt: false }
    }

    // truck-drivetrain GB-N
    #[test]
    fn gb_n_stop_to_neutral() {
        assert!(!stop_to_neutral(&stop_in()));
        assert!(stop_to_neutral(&StopIn { rpm_e: 500.0, ..stop_in() }), "N2a below 0.8 idle");
        // N2b: clutch closed, brake 0.3: neutral under idle * (0.8 + B) = 715.
        assert!(stop_to_neutral(&StopIn { rpm_e: 700.0, brake: 0.3, ..stop_in() }));
        assert!(!stop_to_neutral(&StopIn { rpm_e: 720.0, brake: 0.3, ..stop_in() }));
        assert!(stop_to_neutral(&StopIn { rpm_e: 1100.0, brake: 1.0, ..stop_in() }), "1170 at full brake");
        assert!(!stop_to_neutral(&StopIn { rpm_e: 1100.0, brake: 1.0, launch: true, ..stop_in() }), "launch flag clears N2b");
        // N2c: hill latch with no accelerator in the travel direction.
        assert!(stop_to_neutral(&StopIn { hill_latch: 0.5, travel_accel: 0.0, ..stop_in() }));
        assert!(!stop_to_neutral(&StopIn { hill_latch: 0.5, travel_accel: 0.2, ..stop_in() }));
        // N1: neutral never tests; a crawl real automatic skips the test.
        assert!(!stop_to_neutral(&StopIn { gear: 0, rpm_e: 100.0, ..stop_in() }));
        assert!(!stop_to_neutral(&StopIn { rpm_e: 100.0, crawl_exempt: true, ..stop_in() }));
        assert_eq!((dir_after_neutral(4), dir_after_neutral(0), dir_after_neutral(2)), (3, 1, 2));
    }

    // truck-drivetrain GB-K1, K2
    #[test]
    fn gb_k_throttle_and_kickdown() {
        // Not adaptive: f = a, no kickdown.
        assert_eq!(throttle_step(false, 0.0, 0.4, 0.9, 1.0, true, 0.1), (0.4, 1.0));
        assert_eq!(kickdown_step(false, 1.0, true, true), (true, true), "untouched when not adaptive");
        // Adaptive: rises with the pedal only in state 0, restarts the hold at 4 / Q.
        assert_eq!(throttle_step(true, 2.0, 0.8, 0.5, 0.3, true, 0.1), (0.8, 2.0));
        assert_eq!(throttle_step(true, 2.0, 0.8, 0.5, 0.3, false, 0.1), (0.5, 0.3 - 0.1), "no rise during a shift");
        // Pedal dropped: f holds, the hold runs down, then follows once below 0.
        let (f, h) = throttle_step(true, 2.0, 0.1, 0.9, 0.05, true, 0.1);
        assert_eq!(f, 0.9);
        assert_eq!(throttle_step(true, 2.0, 0.1, f, h, true, 0.1), (0.1, 2.0));
        // Kickdown: arms below 0.7; fires above 0.99; never both in one frame.
        assert_eq!(kickdown_step(true, 0.5, false, false), (true, false));
        assert_eq!(kickdown_step(true, 1.0, false, false), (false, false), "f above 0.99 while unarmed only fails to arm");
        assert_eq!(kickdown_step(true, 1.0, true, false), (false, true));
        assert_eq!(kickdown_step(true, 0.9, true, false), (true, false));
    }

    // truck-drivetrain GB-C4, C5, C6
    #[test]
    fn gb_c_engage_clutch_and_hill_hold() {
        // C4: the launch flag is ignored above the gear's lower window end.
        assert_eq!(engage_rate(DIESEL, 1.0, true, 1200.0, 983.0, true, 1200.0, 650.0), 3.0);
        assert_eq!(engage_rate(DIESEL, 1.0, true, 900.0, 983.0, true, 1200.0, 650.0), 0.2);
        // C5: launch closing waits for the engine to climb above down_n and not fall.
        assert_eq!(clutch_move(0.5, 0.0, 3.0, 0.1, true, false, true, 900.0, 800.0, 983.0), 0.5);
        assert_eq!(clutch_move(0.5, 0.0, 3.0, 0.1, true, false, true, 1200.0, 1300.0, 983.0), 0.5, "falling");
        assert!((clutch_move(0.5, 0.0, 3.0, 0.1, true, false, true, 1200.0, 1100.0, 983.0) - 0.2).abs() < 1e-6);
        assert!((clutch_move(0.5, 0.0, 3.0, 0.1, true, true, true, 900.0, 800.0, 983.0) - 0.2).abs() < 1e-6, "converter moves");
        assert_eq!(clutch_move(0.95, 1.0, 6.0, 0.1, true, false, true, 0.0, 0.0, 983.0), 1.0, "opening never held");
        // C6.
        assert_eq!(hill_hold_brake(true, 2, true, 0.5, 0.0, 0.0), 1.0);
        assert!((hill_hold_brake(true, 3, true, 0.9, 9.0, 0.0) - 0.18).abs() < 1e-6);
        assert_eq!(hill_hold_brake(true, 3, true, 0.7, 9.0, 0.0), 0.0);
        assert_eq!(hill_hold_brake(false, 2, true, 0.5, 0.0, 0.0), 0.0);
    }

    // truck-drivetrain GB-T
    #[test]
    fn gb_t_shift_throttle() {
        let base = ShiftThrIn {
            state: 1, kind: DIESEL, a: 1.0, rpm_e: 1000.0, gear: 5, target: 6, g_n: 3.2, g_t: 2.29, n_s: 400.0, wait_part: 0.5, launch: false,
            clutch: 1.0, idle_gov: 0.0, idle: 650.0, h: 0.0763, auto_clutch: true,
        };
        // T1: state 0 and no automatic clutch follow the pedal.
        assert_eq!(shift_throttle_target(&ShiftThrIn { state: 0, ..base }), Some(1.0));
        assert_eq!(shift_throttle_target(&ShiftThrIn { auto_clutch: false, ..base }), Some(1.0));
        // T2: no converter: 0; converter upshift min(a, h), downshift min(a, 0.25).
        assert_eq!(shift_throttle_target(&ShiftThrIn { state: 2, ..base }), Some(0.0));
        let conv = Kind { electric: false, converter: true };
        assert_eq!(shift_throttle_target(&ShiftThrIn { state: 2, kind: conv, ..base }), Some(0.0763));
        assert_eq!(shift_throttle_target(&ShiftThrIn { state: 2, kind: conv, target: 4, g_t: 4.38, ..base }), Some(0.25));
        // T3: neutral drops at once; rev-match is clamped to 0.2 and floors at 0.
        assert_eq!(shift_throttle_target(&ShiftThrIn { target: 0, ..base }), None);
        assert_eq!(shift_throttle_step(0.5, None, false), 0.0);
        assert_eq!(shift_throttle_target(&ShiftThrIn { rpm_e: 500.0, ..base }), Some(0.2));
        assert_eq!(shift_throttle_target(&ShiftThrIn { rpm_e: 5000.0, ..base }), Some(0.0));
        assert_eq!(shift_throttle_target(&ShiftThrIn { kind: Kind { electric: true, converter: false }, ..base }), Some(0.0));
        // T4: launch flag follows the pedal; else rev-match on the current ratio.
        assert_eq!(shift_throttle_target(&ShiftThrIn { state: 3, launch: true, ..base }), Some(1.0));
        assert_eq!(shift_throttle_target(&ShiftThrIn { state: 3, kind: conv, ..base }), Some(0.25));
        // The filter: one pole, 0.5 per update; electric follows at once.
        assert_eq!(shift_throttle_step(0.5, Some(0.0), false), 0.25);
        assert_eq!(shift_throttle_step(0.5, Some(0.0), true), 0.0);
    }

    // truck-drivetrain GB-B
    #[test]
    fn gb_b_levels() {
        assert_eq!(brake_levels_manual(0.5, 0.0, 0.0, 6, 1.0, 0.4), (0.0, 0.0));
        assert_eq!(brake_levels_manual(0.5, 0.3, 0.0, 6, 1.0, 0.4), (0.0, 0.4), "retarder only");
        assert_eq!(brake_levels_manual(0.0, 0.0, 0.0, 6, 0.6, 0.4), (0.6, 0.4));
        assert_eq!(brake_levels_manual(0.0, 0.0, 0.0, 0, 0.6, 0.4), (0.0, 0.4), "retarder in any gear");
        assert_eq!(brake_levels_manual(0.0, 0.0, 0.5, 6, 0.6, 0.4), (0.0, 0.4), "clutch axis down");
        // B3: automatic engine brake follows the brake with two or more positions, else 1; flag at 0.99.
        assert_eq!(brake_levels_auto(true, false, 0.5, 3, true), (0.5, 0.0, false));
        assert_eq!(brake_levels_auto(true, false, 0.5, 1, true), (1.0, 0.0, false));
        assert_eq!(brake_levels_auto(true, true, 0.99, 3, true), (0.99, 0.99, true));
        assert_eq!(brake_levels_auto(false, false, 1.0, 3, true), (0.0, 0.0, false));
        // B5: over-speed 3 km/h above set + 0.25 with smart 1.
        let c = brake_levels_cruise(103.0, 100.0, 1.0, false, true, false, false, false);
        assert_eq!(c.retarder, 1.0);
        let c = brake_levels_cruise(107.0, 100.0, 1.0, false, false, true, true, false);
        assert_eq!((c.engine_brake, c.downshift), (1.0, true));
        let c = brake_levels_cruise(101.0, 100.0, 1.0, true, false, false, false, false);
        assert!((c.service_brake - 0.0375).abs() < 1e-6);
        // B6 and B1.
        assert_eq!(regen_level(0.1, 0.0), 0.4);
        assert_eq!(regen_level(0.0, 0.3), 0.3);
        assert_eq!(brake_level(0.2, 0.7, 0.4), 0.7);
    }
}
