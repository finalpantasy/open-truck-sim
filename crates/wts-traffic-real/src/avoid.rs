//! Active avoidance of the player (owner 2026-12-10, realistic preset): emergency brake or swerve when the
//! time-to-collision with the player drops below the driver's reaction time, never finish a lane change into
//! the truck's footprint, abort a merge that would hit it. Pure functions; sim applies them.
//!
//! WORKER: fault (same worker as fault.rs). Keep these signatures.

use serde::{Deserialize, Serialize};

use crate::core::{DriverParams, VehClass};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct AvoidParams {
    pub enabled: bool,
    /// Act when TTC < `ttc_factor` x driver reaction + `brake_buildup_s`. Chosen factor 1.0: the driver must
    /// be able to react and still have the brake build up (Green 2000, "How long does it take to stop?").
    pub ttc_factor: f32,
    /// Brake build-up time (s) after the reaction. Chosen about 0.3 s (Green 2000: 0.2 to 0.4 s).
    pub brake_buildup_s: f32,
    /// Lower bound of the action threshold (s), so a zero-reaction driver still acts. Chosen.
    pub ttc_floor: f32,
    /// Fraction of the class emergency deceleration the driver may use (1.0 = all of it).
    pub emergency_use: f32,
    /// Distance (m) kept from the player's rear when computing the needed deceleration. Chosen.
    pub margin: f32,
    /// Lane-change progress below which an overlapping change is aborted. Chosen 0.6. Past it the change is
    /// also aborted while any overlap remains: a vehicle never completes into the truck's footprint.
    pub abort_progress: f32,
}

impl Default for AvoidParams {
    fn default() -> Self {
        Self {
            enabled: true,
            ttc_factor: 1.0,
            brake_buildup_s: 0.3,
            ttc_floor: 1.0,
            emergency_use: 1.0,
            margin: 1.0,
            abort_progress: 0.6,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Avoid {
    None,
    /// Brake at this deceleration (positive m/s²), up to the class emergency limit.
    Brake(f32),
    /// Steer back to the lane it came from (abort a lane change or merge in progress).
    Abort,
}

/// An AI vehicle `gap` m behind (positive) the player's rear, closing at `closing_v` m/s.
pub fn rear_threat(cfg: &AvoidParams, p: &DriverParams, class: VehClass, v: f32, gap: f32, closing_v: f32) -> Avoid {
    let _ = v;
    if !cfg.enabled || closing_v <= 0.0 {
        return Avoid::None;
    }
    let ttc = gap.max(0.0) / closing_v;
    let threshold = (p.reaction * cfg.ttc_factor + cfg.brake_buildup_s).max(cfg.ttc_floor);
    if ttc >= threshold {
        return Avoid::None;
    }
    // Constant deceleration that cancels the closing speed within the usable gap.
    let need = closing_v * closing_v / (2.0 * (gap - cfg.margin).max(0.5));
    Avoid::Brake(need.min(class.emergency_decel() * cfg.emergency_use))
}

/// An AI vehicle mid lane change or merge whose target footprint overlaps the player's footprint
/// (`overlap_m` > 0 means the bodies would overlap along the lane, with the margin).
/// Any overlap aborts, early or late: `progress` (0 to 1) is kept for callers; see `abort_progress`.
pub fn lane_change_threat(cfg: &AvoidParams, overlap_m: f32, progress: f32) -> Avoid {
    let _ = progress;
    if cfg.enabled && overlap_m > 0.0 {
        Avoid::Abort
    } else {
        Avoid::None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn drv() -> DriverParams {
        DriverParams { reaction: 1.0, ..DriverParams::default() }
    }

    #[test]
    fn opening_or_level_is_none() {
        let c = AvoidParams::default();
        assert_eq!(rear_threat(&c, &drv(), VehClass::Car, 20.0, 5.0, 0.0), Avoid::None);
        assert_eq!(rear_threat(&c, &drv(), VehClass::Car, 20.0, 5.0, -3.0), Avoid::None);
    }

    #[test]
    fn far_ttc_is_none_close_ttc_brakes() {
        let c = AvoidParams::default();
        assert_eq!(rear_threat(&c, &drv(), VehClass::Car, 20.0, 50.0, 5.0), Avoid::None);
        match rear_threat(&c, &drv(), VehClass::Car, 20.0, 10.0, 10.0) {
            Avoid::Brake(d) => assert!((d - 100.0 / 18.0).abs() < 1e-3, "{d}"),
            o => panic!("{o:?}"),
        }
    }

    #[test]
    fn brake_monotone_and_clamped() {
        let c = AvoidParams::default();
        let mut last = 0.0;
        for k in 1..=30 {
            let cv = k as f32;
            // gap 1.2 s of closing: always inside the threshold
            if let Avoid::Brake(d) = rear_threat(&c, &drv(), VehClass::Truck, 25.0, cv, cv) {
                assert!(d >= last, "not monotone at {cv}");
                assert!(d <= VehClass::Truck.emergency_decel() + 1e-6);
                last = d;
            }
        }
        assert!(last > 0.0);
        assert_eq!(rear_threat(&c, &drv(), VehClass::Car, 20.0, 0.5, 10.0), Avoid::Brake(9.0));
    }

    #[test]
    fn disabled_is_none() {
        let c = AvoidParams { enabled: false, ..AvoidParams::default() };
        assert_eq!(rear_threat(&c, &drv(), VehClass::Car, 20.0, 2.0, 10.0), Avoid::None);
        assert_eq!(lane_change_threat(&c, 1.0, 0.1), Avoid::None);
    }

    #[test]
    fn lane_change_aborts_on_any_overlap() {
        let c = AvoidParams::default();
        for pr in [0.0, 0.3, 0.59, 0.6, 0.9, 1.0] {
            assert_eq!(lane_change_threat(&c, 0.01, pr), Avoid::Abort);
            assert_eq!(lane_change_threat(&c, 0.0, pr), Avoid::None);
            assert_eq!(lane_change_threat(&c, -2.0, pr), Avoid::None);
        }
    }
}
