//! The vehicle steer of an AI wheel (traffic-complete 27.93 item 4, 27.83 item 6, 27.84w item 1), going forward only.
//!
//! The tracked point is the front axle. A trailing point is the previous tracked point moved back by `L` along the previous body heading; the new body
//! heading looks from that trailing point to the new tracked point; the steer is the sine of the yaw from the body heading to the path heading there
//! (`(b x a).y`, used directly as radians). Reversing vehicles keep angle 0 (open W83-REV). The first tick of a vehicle has no previous tracked point
//! (open W83-SEED: the spec does not give the seed), so it draws 0 and starts the state from its own tracked point and path heading.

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
