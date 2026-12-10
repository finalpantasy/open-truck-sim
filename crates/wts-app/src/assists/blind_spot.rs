//! Blind spot (spec 6). B4 (the sensor box) is open (RUN GAP5-ASSIST-6): the detection result
//! comes in as bits from the caller.

pub const REFRESH_S: f32 = 0.3;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Bits {
    pub left: bool,
    pub right: bool,
    /// Third bit: blocked / sensor off.
    pub blocked: bool,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct BlindSpot {
    timer: f32,
    pub bits: Bits,
    pub lamp_left: bool,
    pub lamp_right: bool,
    pub warning_sound: bool,
}

impl BlindSpot {
    /// One frame. `equipped` is the vehicle's sensor equipment (B1), `option_on` is `g_blind_spot`.
    /// `detect` runs the sensor when the 0.3 s timer expires (B2).
    pub fn frame(&mut self, dt: f32, equipped: bool, option_on: bool, left_blinker: bool, right_blinker: bool, detect: impl FnOnce() -> Bits) {
        if !(equipped && option_on) {
            *self = Self::default();
            return;
        }
        self.timer -= dt;
        if self.timer < 0.0 {
            self.timer = REFRESH_S;
            self.bits = detect();
        }
        self.lamp_left = self.bits.left;
        self.lamp_right = self.bits.right;
        self.warning_sound = (left_blinker && self.bits.left) || (right_blinker && self.bits.right) || self.bits.blocked;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const L: Bits = Bits { left: true, right: false, blocked: false };

    #[test]
    fn b1_needs_equipment_and_option() {
        let mut b = BlindSpot::default();
        b.frame(0.4, true, true, false, false, || L);
        assert!(b.lamp_left);
        b.frame(0.1, false, true, false, false, || L);
        assert!(!b.lamp_left && !b.warning_sound);
        b.frame(0.4, true, false, false, false, || L);
        assert!(!b.lamp_left);
    }

    #[test]
    fn b2_refresh_every_03s() {
        let mut b = BlindSpot::default();
        let mut calls = 0;
        for _ in 0..100 {
            b.frame(0.01, true, true, false, false, || {
                calls += 1;
                L
            });
        }
        // First frame runs it (timer starts at 0 and goes below 0), then about every 0.3 s.
        assert!((3..=5).contains(&calls), "{calls}");
    }

    #[test]
    fn b3_warning_sound_rules() {
        let mut b = BlindSpot::default();
        b.frame(0.4, true, true, true, false, || L);
        assert!(b.warning_sound, "left blinker with left bit");
        b.frame(0.0, true, true, false, true, || L);
        assert!(!b.warning_sound, "right blinker, left bit");
        let mut c = BlindSpot::default();
        c.frame(0.4, true, true, false, false, || Bits { blocked: true, ..Default::default() });
        assert!(c.warning_sound, "third bit");
    }
}
