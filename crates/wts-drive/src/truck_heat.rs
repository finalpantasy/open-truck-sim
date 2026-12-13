//! Truck state for the automatic differential lock and the engine (oil) temperature, with the cold-idle consumer
//! Parity: truck-physics-complete 3.4.
//! (truck-physics-complete.md A 3.4, N2, N4, N6.1, N6.3; driving-controls-complete.md 6). The rules themselves are in
//! `phys_partial.rs`; this file holds the state `Truck` carries and the one function that reads it.

use crate::phys_partial::{AutoDiffLock, AutoLockEvent, diff_lock_spin, engine_temp_step};

/// A 3.4 `[code]`: `rpm_idle_eff = rpm_idle + c (cold_start_rpm - rpm_idle)`, `c = clamp((90 - T_eng) 0.014, 0, 1)`,
/// used only when `cold_start_rpm > rpm_idle`.
pub fn idle_rpm_eff(rpm_idle: f32, cold_start_rpm: f32, engine_temp: f32) -> f32 {
    if cold_start_rpm > rpm_idle {
        rpm_idle + ((90.0 - engine_temp) * 0.014).clamp(0.0, 1.0) * (cold_start_rpm - rpm_idle)
    } else {
        rpm_idle
    }
}

/// What `Truck` keeps: the automatic lock's timer, the engine temperature (N4: starts at the ambient air).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Heat {
    pub auto_lock: AutoDiffLock,
    /// None while the air temperature is unread.
    pub engine_temp: Option<f32>,
}

impl Heat {
    pub fn new(ambient: Option<f32>) -> Heat {
        Heat { auto_lock: AutoDiffLock::default(), engine_temp: ambient }
    }

    /// One tick (N2, N6.1, N6.3). `driven` holds the driven wheels' angular speeds; `dt` is the tick times the
    /// time factor for the temperature. Returns what the automatic lock did.
    #[allow(clippy::too_many_arguments)]
    pub fn tick(&mut self, auto_enabled: bool, accel: f32, driven: impl Iterator<Item = f32>, speed_ms: f32, locked: &mut bool, running: bool, engine_damage: f32, throttle: f32, rpm: f32, ambient: Option<f32>, dt: f32) -> AutoLockEvent {
        let (fast, slow) = driven.fold((f32::NEG_INFINITY, f32::INFINITY), |(f, s), w| (f.max(w), s.min(w)));
        let spin = fast.is_finite() && diff_lock_spin(speed_ms, fast, slow);
        let ev = self.auto_lock.step(auto_enabled, accel, spin, speed_ms, dt, locked);
        if let (Some(t), Some(ambient)) = (self.engine_temp, ambient) {
            self.engine_temp = Some(engine_temp_step(t, running, engine_damage, throttle, rpm, ambient, dt));
        }
        ev
    }

    /// A manual toggle (`controls::diff_lock_key`) takes the lock out of the automatic one's hands.
    pub fn manual_lock(&mut self) {
        self.auto_lock.engaged_by_auto = false;
        self.auto_lock.timer = 0.0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // truck-physics-complete 3.4
    #[test]
    fn cold_idle_follows_a_3_4() {
        // truck-physics-complete 3.4, TP3
        // c = (90 - 20) 0.014 = 0.98; warm engine and a default cold_start_rpm leave the idle alone
        assert!((idle_rpm_eff(600.0, 1000.0, 20.0) - 992.0).abs() < 0.01);
        assert_eq!(idle_rpm_eff(600.0, 1000.0, 90.0), 600.0);
        assert_eq!(idle_rpm_eff(600.0, 600.0, -10.0), 600.0);
        assert_eq!(idle_rpm_eff(600.0, 1000.0, -50.0), 1000.0);
    }

    #[test]
    fn auto_lock_engages_after_a_second_of_spin_and_releases_above_50_kmh() {
        // truck-physics-complete 4.5, TP8
        // N2, N6.1
        let mut h = Heat::new(Some(20.0));
        let mut locked = false;
        let wheels = [8.0f32, 2.0];
        let mut ev = AutoLockEvent::None;
        for _ in 0..70 {
            ev = h.tick(true, 1.0, wheels.iter().copied(), 0.1, &mut locked, true, 0.0, 1.0, 800.0, Some(20.0), 1.0 / 60.0);
            if locked {
                break;
            }
        }
        assert!(locked && ev == AutoLockEvent::Engaged);
        let ev = h.tick(true, 1.0, wheels.iter().copied(), 15.0, &mut locked, true, 0.0, 1.0, 800.0, Some(20.0), 1.0 / 60.0);
        assert!(!locked && ev == AutoLockEvent::Disengaged);
        // disabled: never engages
        let mut h = Heat::new(Some(20.0));
        let mut locked = false;
        for _ in 0..200 {
            h.tick(false, 1.0, wheels.iter().copied(), 0.1, &mut locked, true, 0.0, 1.0, 800.0, Some(20.0), 1.0 / 60.0);
        }
        assert!(!locked);
    }

    #[test]
    fn engine_temperature_starts_at_ambient_and_warms() {
        // N4, N6.3
        let mut h = Heat::new(Some(-10.0));
        assert_eq!(h.engine_temp, Some(-10.0));
        let mut locked = false;
        for _ in 0..60 * 3600 {
            h.tick(false, 0.0, std::iter::empty(), 0.0, &mut locked, true, 0.0, 0.0, 700.0, Some(-10.0), 1.0 / 60.0);
        }
        let t = h.engine_temp.unwrap();
        assert!(t > 89.5 && t <= 90.0, "{t}");
    }

    // RQ-GA-BRKAMB: with the air temperature unread nothing is stepped and the cold-idle boost stays off.
    #[test]
    fn unread_air_temperature_leaves_the_engine_temperature_unset() {
        let mut h = Heat::new(None);
        let mut locked = false;
        h.tick(false, 0.0, std::iter::empty(), 0.0, &mut locked, true, 0.0, 0.0, 700.0, None, 1.0);
        assert_eq!(h.engine_temp, None);
    }
}
