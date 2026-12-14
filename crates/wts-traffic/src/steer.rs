//! The vehicle steer of an AI wheel (traffic-complete 27.93 item 4, 27.83 item 6, 27.84w item 1), going forward only.
//!
//! The tracked point is the front axle. A trailing point is the previous tracked point moved back by `L` along the previous body heading; the new body
//! heading looks from that trailing point to the new tracked point; the steer is the sine of the yaw from the body heading to the path heading there
//! (`(b x a).y`, used directly as radians). The first tick has no special case (27.94 item 2): the state is seeded at spawn from the path pose at the spawn
//! distance, the tracked point shifted to the front axle along that pose's forward axis and the body heading the pose's orientation (27.94 item 3), so a
//! straight spawn draws 0 and a spawn on a curve settles over the first `L` of travel. Road bank roll and the lateral-offset slope term of the path pose
//! are not in our path pose (open: RUN W83-SEED-POSE-EXTRAS); neither moves the heading used here at zero offset.
//! Crash-revived vehicles on a flipped reverse segment keep the last steer (27.94 item 4); this sim has no crash-revive reverse path, so every vehicle runs
//! the forward block.

/// Pitch beyond this magnitude (rad) is dropped from the look-at (27.93 item 4).
const PITCH_LIMIT: f32 = 1.569_051;

/// The previous tick's tracked point and body heading.
#[derive(Clone, Copy, Debug)]
pub struct Steer {
    pub tracked: [f64; 3],
    pub body: [f32; 3],
}

/// `L` of 27.84w item 1. `rearmost` and `front` are the largest and the front pair's wheel z (model space, forward is -z), `virtual_rear` the vehicle's
/// `virtual_rear_wheels_offset`, `displacement_limit` its `displacement_limit` and `drag_cap` element 0 of `ai_drag_length_limits`.
pub fn drag_length(rearmost: f32, front: f32, virtual_rear: f32, displacement_limit: f32, drag_cap: Option<f32>) -> f32 {
    let mut l = rearmost.max(0.0) - front;
    if l > 0.0 {
        l += virtual_rear;
    }
    match drag_cap {
        Some(cap) if displacement_limit < 0.0 => l.min(cap),
        _ => l,
    }
}

fn unit(v: [f32; 3]) -> Option<[f32; 3]> {
    let n = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    (n > 1e-9).then(|| v.map(|x| x / n))
}

impl Steer {
    /// The seed at spawn (27.94 items 2 and 3): `pos` and `dir` are the path pose at the spawn distance, `front` the stored front-axle offset.
    pub fn seed(pos: [f64; 3], dir: [f32; 3], front: f32) -> Steer {
        let d = unit(dir).unwrap_or([0.0, 0.0, -1.0]);
        Steer { tracked: [0, 1, 2].map(|k| pos[k] + f64::from(front * d[k])), body: d }
    }

    pub fn start(tracked: [f64; 3], path: [f32; 3]) -> Steer {
        Steer { tracked, body: unit(path).unwrap_or([0.0, 0.0, -1.0]) }
    }

    /// One forward tick: the new tracked point and the path tangent there. Returns the steer and keeps the new body heading.
    pub fn step(&mut self, tracked: [f64; 3], path: [f32; 3], len: f32) -> f32 {
        let rear = [0, 1, 2].map(|k| self.tracked[k] - f64::from(len * self.body[k]));
        let mut b = unit([0, 1, 2].map(|k| (tracked[k] - rear[k]) as f32)).unwrap_or(self.body);
        if b[1].asin().abs() >= PITCH_LIMIT {
            b = unit([b[0], 0.0, b[2]]).unwrap_or(self.body);
        }
        let a = unit(path).unwrap_or(b);
        self.tracked = tracked;
        self.body = b;
        b[2] * a[0] - b[0] * a[2]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 27.93 item 4 worked check: a steady circle of radius 100 m with L = 5 m gives S = L / rho = 0.05.
    #[test]
    fn a_steady_circle_gives_l_over_rho() {
        let (rho, l, ds) = (100.0f64, 5.0f32, 0.2f64);
        let at = |theta: f64| ([rho * theta.sin(), 0.0, -rho * (1.0 - theta.cos())], [theta.cos() as f32, 0.0, -(theta.sin() as f32)]);
        let (p0, t0) = at(0.0);
        let mut s = Steer::start(p0, t0);
        let mut last = 0.0;
        for i in 1..4000 {
            let (p, t) = at(f64::from(i) * ds / rho);
            last = s.step(p, t, l);
        }
        assert!((last - 0.05).abs() < 1e-3, "S = {last}, want 0.05");
    }

    /// 27.94 item 2: a straight spawn gives S = 0 on the first tick, seeded at the pose shifted to the front axle.
    #[test]
    fn a_straight_spawn_gives_zero_on_the_first_tick() {
        let mut s = Steer::seed([10.0, 0.0, 0.0], [1.0, 0.0, 0.0], 2.5);
        assert_eq!(s.tracked, [12.5, 0.0, 0.0]);
        assert!(s.step([13.0, 0.0, 0.0], [1.0, 0.0, 0.0], 5.0).abs() < 1e-6);
    }

    /// 27.94 item 3: seeded at the path pose on a 100 m circle, the steer settles to L / rho over the first L of travel.
    #[test]
    fn a_curve_spawn_settles_to_l_over_rho() {
        let (rho, l, ds, front) = (100.0f64, 5.0f32, 0.2f64, 2.5f32);
        let at = |theta: f64| ([rho * theta.sin(), 0.0, -rho * (1.0 - theta.cos())], [theta.cos() as f32, 0.0, -(theta.sin() as f32)]);
        let (p, t) = at(0.0);
        let mut s = Steer::seed(p, t, front);
        let mut last = 0.0;
        for i in 1..4000 {
            let (p, t) = at(f64::from(i) * ds / rho + f64::from(front) / rho);
            last = s.step(p, t, l);
        }
        assert!((last - 0.05).abs() < 1e-3, "S = {last}, want 0.05");
    }

    /// A straight path keeps the steer at 0.
    #[test]
    fn a_straight_path_does_not_steer() {
        let mut s = Steer::start([0.0; 3], [0.0, 0.0, -1.0]);
        for i in 1..50 {
            assert!(s.step([0.0, 0.0, -f64::from(i) * 0.5], [0.0, 0.0, -1.0], 5.0).abs() < 1e-6);
        }
    }

    /// 27.84w item 1: T680 AI 2.042 - (-2.956) = 4.998 m plus the definition's offset, capped at 6 m when displacement_limit is negative.
    #[test]
    fn the_drag_length_follows_27_84w() {
        assert!((drag_length(2.042, -2.956, 0.0, 0.0, Some(6.0)) - 4.998).abs() < 1e-5);
        assert_eq!(drag_length(2.042, -2.956, 3.0, -1.0, Some(6.0)), 6.0);
        assert!((drag_length(2.042, -2.956, 3.0, 0.0, Some(6.0)) - 7.998).abs() < 1e-5);
        assert_eq!(drag_length(-1.0, 0.0, 3.0, -1.0, Some(6.0)), 0.0);
    }
}
