//! Hill start assist (driving-controls-complete 2.2, DRV-06 [measured]). Option `g_hill_brake_assist` (default on).
//! One implementation: the rules live in `wts_drive::controls` (`hill_latch_step`, `standstill_hold`,
//! `latched_service_level`) with their tests; this struct only keeps the latch between frames.
//! The 0.5 trailer value is [code] only; RUN DRV-06 did not measure it.

use wts_drive::controls::{hill_latch_step, latched_service_level, standstill_hold};

#[derive(Clone, Copy, Debug, Default)]
pub struct HillStart {
    pub latch: f32,
}

impl HillStart {
    /// One frame. `speed` m/s, `throttle` after the W/S exchange, `brake_a`/`brake_b` the two brake values (hold flag
    /// with the option off), `pitch_deg` nose up positive. Returns the service level to send.
    #[allow(clippy::too_many_arguments)]
    pub fn frame(&mut self, dt: f32, option_on: bool, speed: f32, throttle: f32, brake: f32, brake_b: f32, pitch_deg: f32, trailer: bool) -> f32 {
        let hold = standstill_hold(speed, option_on, throttle, brake, brake_b);
        self.latch = hill_latch_step(self.latch, option_on, hold, brake, pitch_deg, dt);
        latched_service_level(brake, self.latch, option_on, trailer)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wrapper_latches_uphill_holds_then_runs_down() {
        let mut h = HillStart::default();
        assert_eq!(h.frame(0.0, true, 0.0, 0.0, 0.7, 0.0, 6.0, false), 0.7);
        assert_eq!(h.latch, 1.0);
        assert_eq!(h.frame(0.0, true, 0.0, 0.0, 0.0, 0.0, 6.0, false), 0.3);
        assert_eq!(h.frame(0.0, true, 0.0, 0.0, 0.0, 0.0, 6.0, true), 0.5);
        h.frame(1.0, true, 0.0, 0.0, 0.0, 0.0, 6.0, false);
        assert_eq!(h.frame(0.0, true, 0.0, 0.0, 0.0, 0.0, 6.0, false), 0.0);
        let mut d = HillStart::default();
        assert_eq!(d.frame(0.0, true, 0.0, 0.0, 0.7, 0.0, -6.0, false), 0.7);
        assert_eq!(d.latch, 0.0, "downhill: no latch");
    }
}
