//! Gate (barrier) object state machine, one tick. Source: `A:/dev/wts-re/specs/traffic.md` 20.14a (ocv-traf7) and
//! traffic-complete D-09 [code, oracle 1,920 of 1,920]. Pure function; registration and requests live elsewhere.

/// Gate object: state (1, 2, 4, 8; 0 idle), frozen flag, timer, the four profile durations D_a..D_d, present count P and
/// request count Q (traffic.md 20.14a "Fields").
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Gate {
    pub state: i32,
    pub frozen: bool,
    pub timer: f32,
    pub d: [f32; 4],
    pub present: i32,
    pub asked: i32,
}

impl Gate {
    /// One tick (traffic.md 20.14a "Tick"): skipped when frozen or idle; timer -= dt; while timer < 0 the states chain.
    pub fn tick(&mut self, dt: f32) {
        if self.frozen || self.state == 0 {
            return;
        }
        self.timer -= dt;
        // A bounded loop: every pass either leaves the loop or adds a duration; guard against zero durations.
        let mut guard = 0;
        while self.timer < 0.0 && guard < 64 {
            guard += 1;
            match self.state {
                1 => {
                    self.state = 2;
                    self.timer += self.d[2];
                }
                2 => {
                    if self.asked == 0 {
                        self.timer = 0.0;
                        break;
                    }
                    self.state = 4;
                    self.timer += self.d[3];
                }
                4 => {
                    if self.asked == 0 {
                        self.state = 1;
                        self.timer = 0.0;
                    } else {
                        self.state = 8;
                        self.timer += self.d[0];
                    }
                }
                8 => {
                    if self.present > 0 || self.asked > 0 {
                        self.timer = 0.0;
                        break;
                    }
                    self.state = 1;
                    self.timer += self.d[1];
                }
                _ => break,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn waits_in_state_two_without_requests() {
        let mut g = Gate { state: 2, frozen: false, timer: 0.1, d: [1.0; 4], present: 0, asked: 0 };
        g.tick(0.25);
        assert_eq!((g.state, g.timer), (2, 0.0));
    }
}
