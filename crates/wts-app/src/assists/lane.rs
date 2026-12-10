//! Lane assistant (spec 3, L1-L7). Which vehicles use the second gain set is open (L5b, RUN
//! GAP6-ASSIST-3): `other_flavor` is a parameter; the selector is two player options, not a vehicle property.

pub const MIN_SPEED_KMH: f32 = 55.0;
pub const OFF_LANE: f32 = 1.95;
pub const WARN_OFFSET: f32 = 1.25;
pub const REARM_OFFSET: f32 = 0.3;
pub const SUPPORT_LIMIT: f32 = 1.75;
pub const APPLY_OFFSET: f32 = 0.8;
pub const HOLD_OFF_S: f32 = 0.5;

#[derive(Clone, Copy, Debug)]
pub struct Lane {
    /// Warning flag (audible).
    pub warning: bool,
    /// Keeping support toggled on by the player (`o_im_lane_keeping_assist`).
    pub toggled: bool,
    /// Re-arm byte set by `|p| < 0.3` (L4). Nothing reads it (open, GAP5-ASSIST-8): leave unused.
    pub armed: bool,
    /// Hold-off timer T, seconds; rests at 0.5, "running" means T < 0.5 (L6).
    pub timer: f32,
    /// Steering output, -1 to 1.
    pub out: f32,
}

#[derive(Clone, Copy, Debug)]
pub struct LaneIn {
    /// `g_lane_assistant`: 0 off, 1 warning, 2 keeping support.
    pub mode: u8,
    pub speed_kmh: f32,
    /// Lateral offset from the lane reference, m (positive left).
    pub p: f32,
    /// Heading difference.
    pub h: f32,
    /// Mean curvature of the eight samples ahead.
    pub c: f32,
    pub left_blinker: bool,
    pub right_blinker: bool,
    pub other_flavor: bool,
    pub dt: f32,
}

/// What a frame reports.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LaneEvents {
    /// Show "Active lane assistant disabled".
    pub disabled_message: bool,
}

/// L5b (driver-assists.md, gap6-assist 12-10): second gain set only when option B is on and option A is off.
/// STUB: the two options are open (RUN GAP6-ASSIST-3), so callers pass `None` and set 1 is always used.
pub fn other_gain_set(options: Option<(bool, bool)>) -> bool {
    match options {
        Some((a, b)) => b && !a,
        None => false,
    }
}

/// L5 raw output `a*h - b*p - d*c` with the speed-scaled gains.
pub fn raw_output(speed_kmh: f32, h: f32, p: f32, c: f32, other_flavor: bool) -> f32 {
    let (a, b, d) = if other_flavor { (0.075, 0.00275, 0.5) } else { (0.027, 0.00099, 0.18) };
    a * speed_kmh * h - b * speed_kmh * p - d * speed_kmh * c
}

impl Default for Lane {
    fn default() -> Self {
        Lane { warning: false, toggled: false, armed: false, timer: HOLD_OFF_S, out: 0.0 }
    }
}

impl Lane {
    pub fn frame(&mut self, i: &LaneIn) -> LaneEvents {
        let mut ev = LaneEvents::default();
        // L1
        if i.speed_kmh < MIN_SPEED_KMH {
            self.out = 0.0;
            self.warning = false;
            if self.toggled {
                self.toggled = false;
                ev.disabled_message = true;
            }
            return ev;
        }
        // L2
        if i.p.abs() > OFF_LANE {
            return ev;
        }
        // L4
        if i.p.abs() < REARM_OFFSET {
            self.armed = true;
        }
        // L3: the flag is only set here; it is cleared by L1 (below 55 km/h) alone.
        if i.mode >= 1 && !self.toggled && ((i.p > WARN_OFFSET && !i.left_blinker) || (i.p < -WARN_OFFSET && !i.right_blinker)) {
            self.warning = true;
        }
        let support = i.mode >= 2 || self.toggled;
        if !support {
            return ev;
        }
        let blinker_matches = (i.p > 0.0 && i.left_blinker) || (i.p < 0.0 && i.right_blinker);
        let any_blinker = i.left_blinker || i.right_blinker;
        // L7
        if i.p.abs() > SUPPORT_LIMIT && !any_blinker && self.timer >= HOLD_OFF_S {
            self.toggled = false;
            self.warning = true;
            self.timer = HOLD_OFF_S;
            self.out = 0.0;
            ev.disabled_message = true;
            return ev;
        }
        // L5
        let holding = self.timer < HOLD_OFF_S;
        if i.p.abs() < SUPPORT_LIMIT || blinker_matches || holding {
            let hi = if i.right_blinker { 0.0 } else { 1.0 };
            let lo = if i.left_blinker { 0.0 } else { -1.0 };
            let o = raw_output(i.speed_kmh, i.h, i.p, i.c, i.other_flavor).clamp(lo, hi);
            // L6 (a), (b)
            if i.p.abs() > APPLY_OFFSET || self.toggled || holding {
                self.out = o;
                if holding {
                    self.timer -= i.dt;
                }
            } else if self.out != 0.0 {
                self.out = o;
                self.timer -= i.dt;
            }
            // L6 (c)
            if self.timer < 0.0 {
                self.timer = HOLD_OFF_S;
                self.out = 0.0;
            }
        }
        ev
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input(p: f32) -> LaneIn {
        LaneIn { mode: 2, speed_kmh: 80.0, p, h: 0.0, c: 0.0, left_blinker: false, right_blinker: false, other_flavor: false, dt: 0.016 }
    }

    #[test]
    fn l1_below_55_clears_and_disables_toggle() {
        let mut l = Lane { warning: true, toggled: true, out: 0.4, ..Default::default() };
        let mut i = input(0.0);
        i.speed_kmh = 54.9;
        let ev = l.frame(&i);
        assert!(ev.disabled_message);
        assert!(!l.warning && !l.toggled);
        assert_eq!(l.out, 0.0);
    }

    #[test]
    fn l2_off_lane_does_nothing() {
        let mut l = Lane { out: 0.3, ..Default::default() };
        l.frame(&input(1.96));
        assert_eq!((l.out, l.warning), (0.3, false));
    }

    #[test]
    fn l4_rearm_under_03() {
        let mut l = Lane::default();
        l.frame(&input(0.31));
        assert!(!l.armed);
        l.frame(&input(0.29));
        assert!(l.armed);
    }

    #[test]
    fn l5b_gain_set_selector_stub() {
        assert!(!other_gain_set(None), "open (GAP6-ASSIST-3): set 1");
        assert!(!other_gain_set(Some((false, false))));
        assert!(!other_gain_set(Some((true, true))));
        assert!(!other_gain_set(Some((true, false))));
        assert!(other_gain_set(Some((false, true))));
    }

    #[test]
    fn l5_output_formula_gains_and_clamps() {
        // normal: a=0.027*80, b=0.00099*80, d=0.18*80
        let o = raw_output(80.0, 0.1, 1.0, 0.01, false);
        assert!((o - (0.027 * 80.0 * 0.1 - 0.00099 * 80.0 - 0.18 * 80.0 * 0.01)).abs() < 1e-5);
        let o2 = raw_output(80.0, 0.1, 1.0, 0.01, true);
        assert!((o2 - (0.075 * 80.0 * 0.1 - 0.00275 * 80.0 - 0.5 * 80.0 * 0.01)).abs() < 1e-5);
        // clamp: large heading error goes to 1; right blinker makes the top 0.
        let mut l = Lane::default();
        let mut i = input(1.0);
        i.h = 5.0;
        l.frame(&i);
        assert_eq!(l.out, 1.0);
        let mut m = Lane::default();
        i.right_blinker = true;
        m.frame(&i);
        assert_eq!(m.out, 0.0);
    }

    #[test]
    fn l7_past_175_without_blinker_switches_support_off() {
        let mut l = Lane { toggled: true, out: 0.5, ..Default::default() };
        let ev = l.frame(&input(1.8));
        assert!(ev.disabled_message);
        assert!(l.warning && !l.toggled);
        assert_eq!((l.timer, l.out), (HOLD_OFF_S, 0.0));
        // With the matching blinker on it keeps steering.
        let mut m = Lane { toggled: true, ..Default::default() };
        let mut i = input(1.8);
        i.left_blinker = true;
        let ev = m.frame(&i);
        assert!(!ev.disabled_message && m.toggled);
    }
    #[test]
    fn l3_warning_sets_and_is_kept() {
        let mut l = Lane::default();
        let mut i = input(1.3);
        i.mode = 1;
        l.frame(&i);
        assert!(l.warning);
        i.p = 1.0;
        l.frame(&i);
        assert!(l.warning, "not cleared when |p| returns inside 1.25");
        i.p = 2.0;
        l.frame(&i);
        assert!(l.warning, "L2 early return keeps it");
        i.p = 0.0;
        i.speed_kmh = 50.0;
        l.frame(&i);
        assert!(!l.warning, "cleared below 55 km/h");
        // blinker suppresses setting
        let mut m = Lane::default();
        let mut j = input(1.3);
        j.mode = 1;
        j.left_blinker = true;
        m.frame(&j);
        assert!(!m.warning);
        j.left_blinker = false;
        j.p = -1.3;
        j.right_blinker = true;
        m.frame(&j);
        assert!(!m.warning);
        j.right_blinker = false;
        m.frame(&j);
        assert!(m.warning);
    }

    #[test]
    fn l6_holdoff_continues_half_second_under_08() {
        let mut l = Lane::default();
        let mut i = input(0.9);
        i.h = 0.5;
        i.dt = 0.1;
        l.frame(&i);
        assert!(l.out != 0.0 && l.timer == HOLD_OFF_S, "over 0.8: output, T at rest");
        i.p = 0.5;
        // (b): out not 0 -> output computed fresh, T starts running
        let mut steps = 0;
        while l.out != 0.0 && steps < 20 {
            l.frame(&i);
            steps += 1;
        }
        // T: 0.5 -> 0.4 ... after 5 frames 0.0, 6th makes it negative -> reset, out 0
        assert_eq!(steps, 6);
        assert_eq!((l.timer, l.out), (HOLD_OFF_S, 0.0));
        // At rest with out 0 and |p| <= 0.8: nothing.
        l.frame(&i);
        assert_eq!((l.timer, l.out), (HOLD_OFF_S, 0.0));
        // Going back over 0.8 while T runs does not restart it.
        let mut m = Lane { out: 0.2, timer: 0.3, ..Default::default() };
        i.p = 0.9;
        m.frame(&i);
        assert!((m.timer - 0.2).abs() < 1e-6);
        // Toggled: T never runs.
        let mut t = Lane { toggled: true, out: 0.1, ..Default::default() };
        i.p = 0.1;
        t.frame(&i);
        assert_eq!(t.timer, HOLD_OFF_S);
        assert!(t.out != 0.0);
    }
}
