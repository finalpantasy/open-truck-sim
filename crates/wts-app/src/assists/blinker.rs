//! Blinker auto off (spec 7, K1). The structure is settled; the arm and release thresholds are open
//! (K1b, RUN GAP5-ASSIST-7), so they are parameters with no default.
//! K2: the hazard lights never auto-off (not handled here).

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Blinker {
    pub left: bool,
    pub right: bool,
    armed_left: bool,
    armed_right: bool,
}

/// The two thresholds, steering value units (K1b open).
#[derive(Clone, Copy, Debug)]
pub struct Thresholds {
    pub arm: f32,
    pub release: f32,
}

impl Blinker {
    /// One frame. `steer` positive is left (K1). Returns true when a blinker was switched off
    /// (play the indicator-stalk reset sound). Does nothing when `option_on` is false.
    pub fn frame(&mut self, option_on: bool, steer: f32, t: Thresholds) -> bool {
        if !option_on {
            self.armed_left = false;
            self.armed_right = false;
            return false;
        }
        let mut off = false;
        if self.left {
            if steer > t.arm {
                self.armed_left = true;
            } else if self.armed_left && steer <= t.release {
                self.left = false;
                self.armed_left = false;
                off = true;
            }
        } else {
            self.armed_left = false;
        }
        if self.right {
            if steer < -t.arm {
                self.armed_right = true;
            } else if self.armed_right && steer >= -t.release {
                self.right = false;
                self.armed_right = false;
                off = true;
            }
        } else {
            self.armed_right = false;
        }
        off
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Placeholder thresholds for the structure test only: the real numbers are open (K1b).
    const T: Thresholds = Thresholds { arm: 0.5, release: 0.1 };

    #[test]
    fn k1_arm_then_release_turns_left_blinker_off() {
        let mut b = Blinker { left: true, ..Default::default() };
        assert!(!b.frame(true, 0.05, T), "not armed yet: stays on");
        assert!(b.left);
        b.frame(true, 0.8, T);
        assert!(b.left, "armed, still turning");
        assert!(b.frame(true, 0.1, T));
        assert!(!b.left);
    }

    #[test]
    fn k1_right_mirrors_and_option_off_does_nothing() {
        let mut b = Blinker { right: true, ..Default::default() };
        b.frame(true, -0.8, T);
        assert!(b.right);
        assert!(b.frame(true, -0.1, T));
        assert!(!b.right);
        let mut c = Blinker { left: true, ..Default::default() };
        c.frame(false, 0.8, T);
        assert!(!c.frame(false, 0.0, T));
        assert!(c.left);
    }
}
