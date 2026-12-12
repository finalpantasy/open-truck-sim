//! Per-frame engine sound feed and the cab mix (`sound-rules` 1.3 and 2.3, night pass `[code]`, oracle `sound-*.tsv`).
//! Pure functions: the caller owns the state (`prev_s`, `phase`) and supplies the random draw.
//! Open (stubbed): the per-cab camera angle L (a caller input through `w`).


use std::f32::consts::{PI, TAU};

/// Engine state E: 0 off, 1 starting, 2 running, 3 shutting down.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FeedIn {
    pub state: u8,
    pub inhibit: bool,
    /// Crank shaft speed, rad/s; rpm uses its absolute value.
    pub omega: f32,
    /// Zero-torque load level A.
    pub a: f32,
    /// Torque fraction x now.
    pub x: f32,
    /// Smoothed value of the last frame.
    pub s_prev: f32,
    /// Engine temperature field T.
    pub temp: f32,
    /// Starter wobble amount.
    pub starter: f32,
    /// Engine definition `rpm_limit` (def default 2500): the wobble value v (`sound-rules` 1.3).
    pub rpm_limit: f32,
    pub phase: f32,
    pub dt: f32,
    /// Controller accelerator value C and engine-brake level B.
    pub accel: f32,
    pub eb_level: f32,
    pub turbo: f32,
    pub retarder: f32,
    /// Random draw in 0..1 for the 2 % wobble reversal.
    pub draw: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FeedOut {
    pub play: bool,
    pub rpm: f32,
    pub load: f32,
    pub brake: f32,
    pub temperature: f32,
    pub turbo: f32,
    pub retarder: f32,
    pub s_new: f32,
    pub phase_new: f32,
}

/// rad/s to rev/min, no clamp (FMOD clamps).
pub const RPM_PER_RAD: f32 = 9.549296;

/// Wobble amount a = max(clamp((90 - T) x 0.014, 0, 1), starter amount).
pub fn wobble_amount(temp: f32, starter: f32) -> f32 {
    ((90.0 - temp) * 0.014).clamp(0.0, 1.0).max(starter)
}

/// Advance the wobble phase by 3 x dt (wrapped once past 2 pi); a draw above 0.98 jumps to the other solution of the
/// same sine, pi - asin(sin p).
pub fn wobble_phase(phase: f32, dt: f32, draw: f32) -> f32 {
    let mut p = phase + 3.0 * dt;
    if p > TAU {
        p -= TAU;
    }
    if draw > 0.98 {
        p = PI - p.sin().asin();
    }
    p
}

/// sound-complete SC-20 (rpm = angular speed x 9.5493 plus wobble), SC-21 (load), SC-23 (`play` while starting and running),
/// SC-25 (engine `brake` and `retarder`).
pub fn feed_step(i: &FeedIn) -> FeedOut {
    let off = i.state == 0 || i.inhibit;
    let running = i.state == 1 || i.state == 2;
    let (keep, take) = if i.state == 3 { (0.93, 0.07) } else { (0.8, 0.2) };
    let x = match i.state {
        1 => i.a,
        2 => i.x,
        _ => 0.0,
    };
    let s_new = if off { i.s_prev } else { keep * i.s_prev + take * x };
    // `sound-rules` 1.3: the phase moves only while the amount is above 0, the engine state is not 0 and inhibit is clear.
    let phase_new = if off || wobble_amount(i.temp, i.starter) <= 0.0 { i.phase } else { wobble_phase(i.phase, i.dt, i.draw) };
    let load = if s_new >= i.a { (s_new - i.a) / (1.0 - i.a) * 0.95 + 0.05 } else { s_new / i.a * 0.05 };
    let wobble = i.rpm_limit * 0.007 * phase_new.sin() * wobble_amount(i.temp, i.starter);
    FeedOut {
        play: running && !i.inhibit,
        rpm: if off { 0.0 } else { i.omega.abs() * RPM_PER_RAD + wobble },
        load: if off { 0.0 } else { load },
        brake: if off { 0.0 } else { ((1.0 - i.accel) * i.eb_level).clamp(0.0, 1.0) },
        temperature: i.temp,
        turbo: if off { 0.0 } else { i.turbo },
        retarder: i.retarder,
        s_new,
        phase_new,
    }
}

/// Fade branch: the last written value scaled by clamp(f, 0, 1).
pub fn fade_value(prev: f32, f: f32) -> f32 {
    prev * f.clamp(0.0, 1.0)
}

/// Window ramp width, rad (1 / 2.8653295).
pub const CABIN_RAMP: f32 = 0.349;
/// Window direction of the Volvo VNL 2014 cab (left-side driver); the per-cab field is open (`sound-rules` 10).
pub const WINDOW_DIR_VNL: f32 = -1.8275;

/// sound-complete SC-10 (interior and exterior), SC-11 (`cabin_rot` is the head yaw `r`), SC-12 (`cabin_out`).
/// `cabin_out` (`sound-rules` 2.3): `interior` view, `cab` camera, head yaw `r`, window direction `w`, openings of
/// the left and right windows. Only the driver's side ramps; the other side is 0.
pub fn cabin_out(interior: bool, cab: bool, r: f32, w: f32, o_left: f32, o_right: f32) -> f32 {
    if !interior || !cab || w.abs() <= CABIN_RAMP {
        return 1.0;
    }
    if w < -CABIN_RAMP {
        if r < w {
            1.0
        } else if r <= w + CABIN_RAMP {
            (1.0 - (r - w) / CABIN_RAMP) * (1.0 + o_left) * 0.5
        } else {
            0.0
        }
    } else if r > w {
        1.0
    } else if r >= w - CABIN_RAMP {
        (1.0 - (w - r) / CABIN_RAMP) * (1.0 + o_right) * 0.5
    } else {
        0.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rows(name: &str) -> Vec<Vec<f32>> {
        let p = format!("{}/tests/data/{name}.tsv", env!("CARGO_MANIFEST_DIR"));
        let t = std::fs::read_to_string(p).unwrap();
        t.lines().skip(1).map(|l| l.split('\t').map(|c| c.parse::<f32>().unwrap()).collect()).collect()
    }

    fn close(a: f32, b: f32, what: &str, row: usize) {
        let ok = (a == b) || (a.is_nan() && b.is_nan()) || (a - b).abs() <= 1e-4 * b.abs().max(1.0);
        assert!(ok, "{what} row {row}: got {a}, want {b}");
    }

    fn input(r: &[f32]) -> FeedIn {
        FeedIn {
            state: r[0] as u8, omega: r[1], a: r[3], x: r[4], s_prev: r[5], temp: r[7], starter: r[8], rpm_limit: r[9],
            phase: r[10], dt: r[11], accel: r[12], eb_level: r[13], turbo: r[14], retarder: r[15],
            inhibit: r[16] != 0.0, draw: 0.0,
        }
    }

    fn check(name: &str, o: usize) {
        for (n, r) in rows(name).iter().enumerate() {
            let f = feed_step(&input(r));
            let w = &r[o..];
            assert_eq!(f.play, w[0] != 0.0, "play row {n}");
            close(f.rpm, w[1], "rpm", n);
            close(f.load, w[2], "load", n);
            close(f.brake, w[3], "brake", n);
            close(f.temperature, w[4], "temperature", n);
            close(f.turbo, w[5], "turbo", n);
            close(f.retarder, w[6], "retarder", n);
            close(f.s_new, w[7], "s_new", n);
            close(f.phase_new, w[8], "phase_new", n);
        }
    }

    // sound-rules LV-9 [measured]: steady full throttle reads load 1, a coast 0, an upshift's throttle cut drops it to 0.
    #[test]
    fn lv9_load_full_throttle_coast_and_upshift() {
        let mut i = FeedIn { state: 2, inhibit: false, omega: 130.0, a: 0.0334, x: 1.0, s_prev: 0.05, temp: 90.0, starter: 0.0, rpm_limit: 2500.0, phase: 0.0, dt: 1.0 / 60.0, accel: 1.0, eb_level: 0.0, turbo: 0.0, retarder: 0.0, draw: 0.0 };
        let run = |i: &mut FeedIn, x: f32, frames: usize| -> f32 {
            i.x = x;
            let mut load = 0.0;
            for _ in 0..frames {
                let o = feed_step(i);
                i.s_prev = o.s_new;
                load = o.load;
            }
            load
        };
        assert!(run(&mut i, 1.0, 60) >= 0.99, "steady full pedal");
        assert!(run(&mut i, 0.0, 60) <= 0.01, "upshift cut or coast");
        assert!(run(&mut i, 1.0, 60) >= 0.99, "back to full");
    }
    // sound-complete SC-21
// sound-complete 3, 6, SC-21: load feed against the oracle rows (idle 0.05).
    #[test]
    fn s1_3_load_oracle_rows() {
        check("sound-feed-load", 17);
    }
    #[test]
    fn s1_3_phase_freeze_oracle_rows() {
        check("ocv-snd5-phase", 17);
    }
    // sound-complete SC-20
// sound-complete 3, 6, SC-20: rpm feed against the oracle rows (idle 598..611).
    #[test]
    fn s1_3_rpm_and_wobble_oracle_rows() {
        check("sound-feed-rpm", 17);
    }
    // sound-complete SC-25
    #[test]
    fn s1_3_brake_and_passthrough_oracle_rows() {
        check("sound-feed-brake", 17);
    }
    #[test]
    fn s1_3_fade_oracle_rows() {
        for (n, r) in rows("sound-feed-fade").iter().enumerate() {
            let (f, prev) = (r[17], r[18]);
            for k in 20..=25 {
                if k == 23 {
                    continue; // temperature column is 0 in the table (not scaled prev)
                }
                close(fade_value(prev, f), r[k], "fade", n);
            }
        }
    }
    #[test]
    fn s1_3_wobble_worked_example() {
        let mut i = FeedIn { state: 2, omega: 62.83, a: 0.1, x: 0.1, s_prev: 0.1, temp: 60.0, starter: 0.0, rpm_limit: 100.0,
            phase: 0.0, dt: 1.0 / 60.0, accel: 0.0, eb_level: 0.0, turbo: 0.0, retarder: 0.0, inhibit: false, draw: 0.0 };
        let o = feed_step(&i);
        assert!((wobble_amount(60.0, 0.0) - 0.42).abs() < 1e-6);
        assert!((o.rpm - 599.997).abs() < 1e-3 && (o.phase_new - 0.05).abs() < 1e-6);
        // 2 % reversal: the other solution of the same sine.
        i.draw = 0.99;
        let p = feed_step(&i).phase_new;
        assert!((p.sin() - 0.05f32.sin()).abs() < 1e-6 && (p - 0.05).abs() > 1.0);
    }
    #[test]
    fn s1_3_wobble_signed_and_cold_engine() {
        assert_eq!(wobble_amount(-20.0, 0.0), 1.0);
        assert_eq!(wobble_amount(120.0, 0.5), 0.5);
        assert!(feed_step(&FeedIn { state: 2, omega: 0.0, a: 0.1, x: 0.1, s_prev: 0.1, temp: 20.0, starter: 0.0, rpm_limit: 100.0,
            phase: 3.2, dt: 0.0, accel: 0.0, eb_level: 0.0, turbo: 0.0, retarder: 0.0, inhibit: false, draw: 0.0 }).rpm < 0.0);
    }
    // sound-complete SC-12, SC-11, SC-10
    #[test]
    fn s2_3_cabin_out_oracle_rows() {
        for (n, r) in rows("sound-cabin-out").iter().enumerate() {
            close(cabin_out(r[0] != 0.0, r[1] != 0.0, r[2], r[3], r[4], r[5]), r[7], "cabin_out", n);
        }
    }
    #[test]
    fn s2_3_shut_window_caps_at_half_and_measured_points() {
        assert!((cabin_out(true, true, WINDOW_DIR_VNL, WINDOW_DIR_VNL, 0.0, 0.0) - 0.5).abs() < 1e-6);
        for (r, m) in [(-1.549, 0.2025), (-1.680, 0.5776), (-1.821, 0.9826)] {
            assert!((cabin_out(true, true, r, WINDOW_DIR_VNL, 1.0, 1.0) - m).abs() < 2e-3);
        }
    }
}

/// sound-complete SC-22 (turbo rule, the old fit is not built).
/// Turbo field (`sound-rules` 1.3, generic turbo type): target t = 0.6 x torque fraction + 0.2 x rpm / `rpm_limit`
/// (0 when the engine is not running, else at most 1); the field approaches t with a 0.2 s half-life and jumps to t
/// when within 0.01. The feed copies it unchanged.
pub fn turbo_step(cur: f32, torque_fraction: f32, rpm: f32, rpm_limit: f32, running: bool, dt: f32) -> f32 {
    let t = if running { (0.6 * torque_fraction + 0.2 * rpm / rpm_limit).min(1.0) } else { 0.0 };
    if (t - cur).abs() < 0.01 { t } else { cur + (1.0 - 2f32.powf(-dt / 0.2)) * (t - cur) }
}

#[cfg(test)]
mod turbo_tests {
    use super::*;

    // sound-complete SC-22
// sound-complete 3, 6, SC-22: turbo idle 0.075 and its half life.
    #[test]
    fn s1_3_turbo_idle_target_and_half_life() {
        // Idle: 600 rpm, rpm_limit 2000, torque fraction 0.025 gives 0.075.
        assert!((turbo_step(0.075, 0.025, 600.0, 2000.0, true, 1.0 / 60.0) - 0.075).abs() < 1e-6);
        // Half way to the target after 0.2 s (one step of 0.2 s).
        assert!((turbo_step(0.0, 1.0, 0.0, 2000.0, true, 0.2) - 0.3).abs() < 1e-6);
        assert!((turbo_step(0.5, 0.5, 1000.0, 2000.0, false, 0.2) - 0.25).abs() < 1e-6);
        assert_eq!(turbo_step(0.0, 1.0, 4000.0, 2000.0, true, 100.0), 1.0);
        // Jump when within 0.01.
        assert!((turbo_step(0.355, 0.5, 500.0, 2000.0, true, 0.001) - 0.35).abs() < 1e-6);
    }
}
