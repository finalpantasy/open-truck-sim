//! The scripted drive's progress check: a truck that stands still while the
//! script holds the throttle is stuck against something, whatever its lane
//! distance says. `ots play --script` fails on the longest such stretch.
//! Also remembers where the truck was furthest from its lane, so a lane
//! failure can be looked up by position.

use wts_drive::state::TruckState;

/// Throttle above this counts as "trying to move".
const THROTTLE: f32 = 0.2;
/// Slower than this, m/s, counts as standing.
const STANDING: f32 = 0.5;
/// The longest stretch of standing under throttle a run may have, seconds.
/// A loaded truck pulls away from rest in under two.
pub const LIMIT_S: f64 = 5.0;

#[derive(Default)]
pub struct Stall {
    /// The stretch going on now: seconds, and where and when it began.
    now_s: f64,
    began: ([f64; 3], f64),
    /// The longest stretch of the run.
    worst_s: f64,
    worst: ([f64; 3], f64),
    /// The furthest from the lane centre: metres, where, when, and the lane followed.
    off: (f32, [f64; 3], f64, u32),
}

impl Stall {
    /// Once a frame while the truck is simulated (not while it waits for ground or is being moved).
    /// `off` is the distance from the centre of `lane`, the lane being followed.
    pub fn frame(&mut self, s: &TruckState, dt: f64, time_s: f64, off: f32, lane: u32) {
        if off > self.off.0 {
            self.off = (off, s.position, time_s, lane);
        }
        if s.throttle > THROTTLE && s.speed.abs() < STANDING {
            if self.now_s == 0.0 {
                self.began = (s.position, time_s);
            }
            self.now_s += dt;
            if self.now_s > self.worst_s {
                (self.worst_s, self.worst) = (self.now_s, self.began);
            }
        } else {
            self.now_s = 0.0;
        }
    }

    /// Prints the summary lines and adds the failure when the limit was passed.
    pub fn report(&self, failures: &mut Vec<String>) {
        let (off, [x, y, z], t, lane) = self.off;
        println!("lane: furthest from the centre {off:.2} m at {t:.1} s, at {x:.1}, {y:.1}, {z:.1}, following lane {lane}");
        let ([x, y, z], t) = self.worst;
        if self.worst_s > 0.0 {
            println!("progress: longest stand under throttle {:.1} s, from {t:.1} s at {x:.1}, {y:.1}, {z:.1}", self.worst_s);
        } else {
            println!("progress: the truck never stood under throttle");
        }
        if self.worst_s > LIMIT_S {
            failures.push(format!("the truck stood still under throttle for {:.1} s from {t:.1} s on, at {x:.1}, {y:.1}, {z:.1} (limit {LIMIT_S:.0} s)", self.worst_s));
        }
    }
}

/// Seconds between the scripted run's log lines: `OTS_LOG_EVERY`, else 5.
pub fn log_every() -> f64 {
    static EVERY: std::sync::OnceLock<f64> = std::sync::OnceLock::new();
    *EVERY.get_or_init(|| std::env::var("OTS_LOG_EVERY").ok().and_then(|v| v.parse().ok()).filter(|v| *v > 0.0).unwrap_or(5.0))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state(throttle: f32, speed: f32) -> TruckState {
        TruckState { throttle, speed, ..TruckState::default() }
    }

    #[test]
    fn standing_under_throttle_fails_and_driving_does_not() {
        let mut driving = Stall::default();
        let mut stuck = Stall::default();
        let mut parked = Stall::default();
        for i in 0..600 {
            let t = f64::from(i) / 60.0;
            driving.frame(&state(0.8, if i < 60 { 0.1 } else { 10.0 }), 1.0 / 60.0, t, 0.0, 0);
            stuck.frame(&state(1.0, 0.02), 1.0 / 60.0, t, 0.0, 0);
            parked.frame(&state(0.0, 0.0), 1.0 / 60.0, t, 0.0, 0);
        }
        let mut f = Vec::new();
        driving.report(&mut f);
        parked.report(&mut f);
        assert!(f.is_empty(), "{f:?}");
        stuck.report(&mut f);
        assert_eq!(f.len(), 1);
    }

    #[cfg(not(any(feature = "alloc-guard", feature = "dhat-heap", feature = "mem-sites")))]
    #[test]
    fn stall_frame_allocates_nothing() {
        let mut s = Stall::default();
        let st = state(1.0, 0.1);
        s.frame(&st, 1.0 / 60.0, 0.0, 0.0, 0);
        let n = crate::alloc_free_tests::allocs(|| {
            for i in 0..2000 {
                s.frame(&st, 1.0 / 60.0, f64::from(i) / 60.0, i as f32 * 0.01, 3);
            }
        });
        assert_eq!(n, 0, "Stall::frame allocated");
    }
}
