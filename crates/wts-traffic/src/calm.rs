//! "Crash calm": the spawn pause after a gridlock at a junction (spec `traffic.md` 3.5 and 18.16.2).
//!
//! The name is stock's; a collision never starts it. The timer `s` (seconds) counts down 0.1 per 0.1 s manager tick.
//! While `s > 0` the global spawn limit is multiplied by [`scale`], so no new vehicles appear for about 25 s.
//!
//! Who calls it: the junction-slot code, when a vehicle reports its wait at a slot (18.16.2). Ours has no junction
//! slots yet (spec 10, right of way), so nothing reports and the timer stays at 0. The two reports are
//! [`Calm::stuck_at_slot`] (case A) and [`Calm::moving_at_slot`] (case B); the conditions in front of them (the
//! conflict mode, once per vehicle, standing over 10 s, the obstacle or route-chunk test) belong to the slot code.

/// traffic-complete 9.2 (f_calm).
/// The limit multiplier for timer value `s`: clamp(1 - 0.1 s, 0, 1) for s <= 35, clamp(0.1 (s - 35), 0, 1) above.
pub fn scale(s: f32) -> f32 {
    if s <= 35.0 { (1.0 - 0.1 * s).clamp(0.0, 1.0) } else { (0.1 * (s - 35.0)).clamp(0.0, 1.0) }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Calm {
    pub s: f32,
}

impl Calm {
    /// One manager tick of `step` seconds (0.1).
    pub fn tick(&mut self, step: f32) {
        if self.s > 0.0 {
            self.s = (self.s - step).max(0.0);
        }
    }

    /// The global spawn limit's multiplier now.
    pub fn limit_scale(&self) -> f32 {
        if self.s > 0.0 { scale(self.s) } else { 1.0 }
    }

    /// Case A: a vehicle that passed the slot code's stuck test. If s < 10, s = scale(s) x 10 + 35 (45 from rest).
    pub fn stuck_at_slot(&mut self) {
        if self.s < 10.0 {
            self.s = scale(self.s) * 10.0 + 35.0;
        }
    }

    /// Case B: a vehicle faster than 5 m/s at a slot. While s > 10, s = (1 - scale(s)) x 10.
    pub fn moving_at_slot(&mut self, speed: f32) {
        if speed > 5.0 && self.s > 10.0 {
            self.s = (1.0 - scale(self.s)) * 10.0;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn near(a: f32, b: f32) -> bool {
        (a - b).abs() < 1e-4
    }

    #[test]
    fn stuck_from_rest_starts_at_45_and_blocks_spawns_for_about_25_s() {
        // traffic-complete 9.2: a trigger from rest sets s to 45.
        let mut c = Calm::default();
        c.stuck_at_slot();
        assert!(near(c.s, 45.0));
        assert!(near(c.limit_scale(), 1.0));
        let mut zero = 0;
        for _ in 0..460 {
            c.tick(0.1);
            zero += usize::from(c.limit_scale() == 0.0);
        }
        assert!(near(c.s, 0.0));
        // Scale 0 from s = 35 down to s = 10: 25 s of ticks.
        assert!((249..=251).contains(&zero), "{zero}");
        assert!(near(c.limit_scale(), 1.0));
    }

    #[test]
    fn stuck_during_the_tail_restarts_at_45_minus_s() {
        let mut c = Calm { s: 4.0 };
        c.stuck_at_slot();
        assert!(near(c.s, 41.0));
        let mut c = Calm { s: 20.0 };
        c.stuck_at_slot();
        assert!(near(c.s, 20.0));
    }

    #[test]
    fn moving_cuts_the_pause_short() {
        let mut c = Calm { s: 30.0 };
        c.moving_at_slot(6.0);
        assert!(near(c.s, 10.0));
        let mut c = Calm { s: 40.0 };
        c.moving_at_slot(6.0);
        assert!(near(c.s, 5.0));
        let mut c = Calm { s: 30.0 };
        c.moving_at_slot(4.0);
        assert!(near(c.s, 30.0));
    }
}
