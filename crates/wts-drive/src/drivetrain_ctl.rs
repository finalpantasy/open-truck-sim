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
pub fn neutral_wait(k: Kind, shift_time: f32) -> f32 {
    if k.electric || k.converter { 0.0 } else { 0.5 * shift_time }
}

/// Declutch (opening) rate in pedal units per second: `6 / shift_time`, doubled
/// from neutral into first or reverse, times 100 toward neutral; 100 with a
/// converter or electric engine.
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
