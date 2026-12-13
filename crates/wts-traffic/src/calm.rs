//! "Crash calm": the spawn pause after a gridlock at a junction (spec `traffic.md` 3.5 and 18.16.2).
//!
//! The name is stock's; a collision never starts it. The timer `s` (seconds) counts down 0.1 per 0.1 s manager tick.
//! While `s > 0` the global spawn limit is multiplied by [`scale`], so no new vehicles appear for about 25 s.
//!
//! Who calls it: the junction-slot code ([`Calm::slot_report`], from the step when a conflict map is installed; without a map nothing reports and the timer stays at 0). The two reports are
//! [`Calm::stuck_at_slot`] (case A) and [`Calm::moving_at_slot`] (case B); the conditions in front of them (the
//! conflict mode, once per vehicle, standing over 10 s, the obstacle or route-chunk test) belong to the slot code.

/// The once-only mark of a vehicle that started a calm: its writers are unread (27.91 item 4), so it is never set.
const MARK_WRITERS_READ: bool = false;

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

    /// One vehicle's report from the junction-slot rule (traffic.md 18.16.2; traffic-complete 9.2). Runs for a vehicle
    /// registered in a slot of an object in mode 0, 1, 3 or 5 (not 2, queue-only, not 4, same class). `marked` is the
    /// vehicle's once-only mark; the return value is its new mark. INFERRED (open): the mark is set by a start only,
    /// `waited` is the vehicle's standing time and `slot_blocked` the slot's own blocked time.
    pub fn slot_report(&mut self, r: &SlotReport, marked: bool) -> bool {
        if !matches!(r.mode, 0 | 1 | 3 | 5) {
            return marked;
        }
        if scale(self.s) >= 1.0 {
            if !marked && r.waited > 10.0 && (r.slot_blocked > 10.0 || r.obstacle_ahead_m < 10.0) {
                self.stuck_at_slot();
                // 27.91 item 4 (TF8, open RT-CALM-MARK): the once-only mark's writers are unread, so no mark is set and each crash calms.
                return MARK_WRITERS_READ;
            }
        } else {
            self.moving_at_slot(r.speed);
        }
        marked
    }
}

/// What the slot rule tells the calm timer about one vehicle.
#[derive(Clone, Copy, Debug)]
pub struct SlotReport {
    /// The conflict mode of the slot's object.
    pub mode: u32,
    /// Seconds the vehicle has waited.
    pub waited: f32,
    /// Seconds the slot has been blocked.
    pub slot_blocked: f32,
    /// Distance to the nearest object found by a lane query up to 30 m ahead (infinite when none).
    pub obstacle_ahead_m: f32,
    pub speed: f32,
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

    fn report(mode: u32, waited: f32, blocked: f32, ahead: f32, speed: f32) -> SlotReport {
        SlotReport { mode, waited, slot_blocked: blocked, obstacle_ahead_m: ahead, speed }
    }

    #[test]
    fn slot_report_starts_a_calm_in_modes_0_1_3_5_and_sets_no_mark() {
        let mut c = Calm::default();
        assert!(!c.slot_report(&report(3, 5.0, 20.0, 1.0, 0.0), false), "waited under 10 s");
        assert!(!c.slot_report(&report(3, 12.0, 5.0, 20.0, 0.0), false), "neither blocked nor an object near");
        assert!(!c.slot_report(&report(4, 12.0, 20.0, 1.0, 0.0), false) && c.s == 0.0, "mode 4 never");
        assert!(!c.slot_report(&report(2, 12.0, 20.0, 1.0, 0.0), false) && c.s == 0.0, "mode 2 never");
        assert!(!c.slot_report(&report(1, 12.0, 11.0, 50.0, 0.0), false), "27.91 item 4: no mark is set");
        assert!(near(c.s, 45.0));
        let mut d = Calm::default();
        d.slot_report(&report(5, 12.0, 0.0, 9.0, 0.0), false);
        assert!(near(d.s, 45.0), "an object within 10 m ahead");
        let mut e = Calm::default();
        assert!(e.slot_report(&report(0, 12.0, 11.0, 50.0, 0.0), true), "a marked vehicle keeps its mark (a caller that holds one)");
        assert!(e.s == 0.0, "and starts nothing");
    }

    #[test]
    fn slot_report_release_while_running() {
        let mut c = Calm { s: 30.0 };
        c.slot_report(&report(3, 0.0, 0.0, 99.0, 6.0), false);
        assert!(near(c.s, 10.0));
    }
}
