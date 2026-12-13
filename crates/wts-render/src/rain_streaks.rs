//! Rain streak particle system state: live count and accumulated fall.
//!
//! Spec: `A:/dev/wts-re/specs/sky-weather-complete.md` section 5b, rules P2 to P6.
//! The positions themselves are computed in `shaders/rain.vert` from the particle index
//! (box wrap in camera space), so the CPU only keeps the two things that depend on history:
//! the live count (P2) and the accumulated fall along the direction `d` (P4).
//!
//! Stubs (reader questions SW-11a/b/c, RUN SW-11): the tilt of `d` (P6, world down for now),
//! the vertex colour (P7), the unpack scale of the 16-bit offset (P5), and the exact random
//! generators (the spec gives the distributions and the start seed, not the algorithm).

/// Whether the streaks are drawn. Off: their unpack size, tilt and colour are unread (sky-weather-complete SW-11a/b/c, render-frame.md RA4-O2).
pub const STREAKS_READ: bool = false;

/// Particle capacity (P2).
pub const MAX_PARTICLES: u32 = 3000;
/// Box half-sizes x, y, z in metres (P3).
pub const HALF: [f32; 3] = [10.0, 6.0, 10.0];
/// Streak length (P5).
pub const LENGTH: f32 = 2.0;
/// Nominal fall per second (P4).
pub const FALL: f64 = 120.0;
/// Frame time clamp in seconds (P4).
pub const DT_MAX: f64 = 3.0;

/// State of the rain particle system.
#[derive(Debug, Clone)]
pub struct RainStreaks {
    /// Accumulated fall, wrapped by the box height (a whole number of box sizes changes nothing).
    fall: f64,
    /// Last accepted rain intensity (P2 update rule).
    r: f32,
    last_time: Option<f32>,
    rng: u32,
}

impl Default for RainStreaks {
    fn default() -> Self {
        Self { fall: 0.0, r: 0.0, last_time: None, rng: 0x1dcff5 }
    }
}

impl RainStreaks {
    /// Takes the mixed intensity as a new value only when it moved by 0.01 or more or fell to
    /// 0.001 or below (then 0) (P2).
    pub fn accept(&mut self, r: f32) {
        if (r - self.r).abs() >= 0.01 {
            self.r = r;
        }
        if r <= 0.001 {
            self.r = 0.0;
        }
    }

    /// Live particle count: `floor(3000 r)` limited to 3000; none below 0.01 (P2).
    pub fn count(&self) -> u32 {
        if self.r < 0.01 {
            return 0;
        }
        ((MAX_PARTICLES as f32 * self.r).floor() as u32).min(MAX_PARTICLES)
    }

    /// Advances the fall by one frame (P4): `120 x dt x factor` along `d`, `dt` clamped to 3.0 and
    /// `factor` = 0.6 + (rand32 >> 9) x 8.94e-8, the same for every particle.
    pub fn step(&mut self, dt: f64) {
        let dt = dt.clamp(0.0, DT_MAX);
        let factor = 0.6 + f64::from(self.next() >> 9) * 8.94e-8;
        self.fall = (self.fall + FALL * dt * factor).rem_euclid(f64::from(2.0 * HALF[1]));
    }

    /// Steps by the difference of the simulation clock (a clock that went backwards or wrapped counts as 0).
    pub fn step_clock(&mut self, time_s: f32) {
        let dt = self.last_time.map_or(0.0, |t| f64::from(time_s - t).max(0.0));
        self.last_time = Some(time_s);
        self.step(dt);
    }

    /// Fall distance along `d`, wrapped by the box height, for the shader.
    pub fn fall(&self) -> f32 {
        self.fall as f32
    }

    // xorshift32: the spec fixes the distribution, not the generator.
    fn next(&mut self) -> u32 {
        let mut x = self.rng;
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        self.rng = x;
        x
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn count_follows_p2() {
        let mut s = RainStreaks::default();
        s.accept(0.31);
        assert_eq!(s.count(), 930);
        s.accept(0.315); // moved by less than 0.01: keeps 0.31
        assert_eq!(s.count(), 930);
        s.accept(1.0);
        assert_eq!(s.count(), 3000);
        s.accept(0.0005);
        assert_eq!(s.count(), 0);
        s.accept(0.005);
        assert_eq!(s.count(), 0);
    }

    #[test]
    fn fall_is_120_per_second_scaled_by_factor() {
        let mut s = RainStreaks::default();
        s.step(0.05); // 120 x 0.05 = 6 nominal, factor 0.6 to 1.35, below the 12 wrap
        assert!((3.6..=8.1).contains(&s.fall), "{}", s.fall);
    }

    #[test]
    fn dt_clamped_to_three_seconds() {
        let (mut a, mut b) = (RainStreaks::default(), RainStreaks::default());
        a.step(3.0);
        b.step(500.0);
        assert_eq!(a.fall, b.fall);
    }
}
