//! Hill start assist (spec 5, H1-H3). Option `g_hill_brake_assist` (default on).

/// Pitch above which the latch arms, degrees, nose up (H1).
pub const ARM_PITCH_DEG: f32 = 2.0;
/// Brake input above which the latch arms (H1).
pub const ARM_BRAKE: f32 = 0.3;
/// Brake input below which the latch runs down (H3).
pub const RUN_DOWN_BRAKE: f32 = 0.1;

#[derive(Clone, Copy, Debug, Default)]
pub struct HillStart {
    pub latch: f32,
}

impl HillStart {
    /// One frame. `standstill_like` is the internal vehicle state of H1b (open: RUN GAP5-ASSIST-5;
    /// pass true when the truck is stopped). `trailer` is whether a trailer link is set.
    /// Returns the service brake level to send (H2): `max(brake, level * latch)` while the latch is positive.
    pub fn frame(&mut self, dt: f32, option_on: bool, standstill_like: bool, pitch_deg: f32, brake: f32, trailer: bool) -> f32 {
        if option_on {
            if standstill_like && self.latch <= 0.0 && brake > ARM_BRAKE && pitch_deg > ARM_PITCH_DEG {
                self.latch = 1.0;
            }
        } else if self.latch > 0.0 {
            self.latch = -1.0;
        }
        if self.latch > 0.0 {
            if brake < RUN_DOWN_BRAKE {
                self.latch -= dt;
            }
            let level = if trailer { 0.5 } else { 0.3 };
            brake.max(level * self.latch.max(0.0))
        } else {
            brake
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn h1_arm_needs_brake_pitch_and_option() {
        let mut h = HillStart::default();
        h.frame(0.016, true, true, 1.9, 0.5, false);
        assert_eq!(h.latch, 0.0, "pitch 1.9");
        h.frame(0.016, true, true, 3.0, 0.3, false);
        assert_eq!(h.latch, 0.0, "brake exactly 0.3");
        h.frame(0.016, false, true, 3.0, 0.5, false);
        assert_eq!(h.latch, 0.0, "option off");
        h.frame(0.016, true, true, 3.0, 0.5, false);
        assert_eq!(h.latch, 1.0);
        h.frame(0.016, false, true, 3.0, 0.5, false);
        assert_eq!(h.latch, -1.0, "option off while latched");
    }

    #[test]
    fn h2_level_is_max_of_pedal_and_latch_term() {
        let mut h = HillStart { latch: 1.0 };
        assert_eq!(h.frame(0.0, true, true, 0.0, 0.0, false), 0.3);
        assert_eq!(h.frame(0.0, true, true, 0.0, 0.0, true), 0.5);
        assert_eq!(h.frame(0.0, true, true, 0.0, 0.8, true), 0.8);
        let mut g = HillStart { latch: 0.5 };
        assert!((g.frame(0.0, true, true, 0.0, 0.0, false) - 0.15).abs() < 1e-6);
    }

    #[test]
    fn h2_option_off_uses_normal_brake_path() {
        let mut h = HillStart { latch: 1.0 };
        assert_eq!(h.frame(0.0, false, true, 0.0, 0.2, true), 0.2);
        assert_eq!(h.latch, -1.0);
        assert_eq!(h.frame(0.0, true, true, 0.0, 0.2, true), 0.2, "latch <= 0: normal path");
    }

    #[test]
    fn h3_latch_runs_down_one_per_second_when_brake_low() {
        let mut h = HillStart { latch: 1.0 };
        for _ in 0..50 {
            h.frame(0.01, true, true, 0.0, 0.05, false);
        }
        assert!((h.latch - 0.5).abs() < 1e-4);
        let mut k = HillStart { latch: 1.0 };
        k.frame(0.5, true, true, 0.0, 0.1, false);
        assert_eq!(k.latch, 1.0, "brake 0.1 does not run it down");
        let mut m = HillStart { latch: 1.0 };
        for _ in 0..101 {
            m.frame(0.01, true, true, 0.0, 0.0, false);
        }
        assert!(m.latch <= 0.0);
        assert_eq!(m.frame(0.01, true, true, 0.0, 0.0, false), 0.0);
    }
}
