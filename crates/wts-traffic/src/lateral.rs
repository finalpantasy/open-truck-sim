//! Random lateral offset of an AI vehicle in its lane (spec `traffic.md` 14 and 18.14.2).
//!
//! Positive is to the right of the lane's driving direction. The target is drawn at spawn and moved now and then;
//! the applied offset eases toward it. `displacement_limit` (the vehicle's .sui, -1 when left out) gates it: 0 turns
//! the offset off, a positive value clamps the target to [-limit, +limit].
//!
//! Not in here: the curve offset (14, needs curvature and the lane's lateral room), the zeroing at a light (18.14.2,
//! [inferred] in the spec) and the gap term `5 |offset x curvature|` (6).

/// The first target and timer: y = lerp(-0.6, 1.4, u)(1 - s), timer = (u2 + 1 + s) x 20 s.
pub fn lateral_start(u: f32, u2: f32, s: f32, limit: f32) -> (f32, f32) {
    if limit == 0.0 {
        return (0.0, f32::INFINITY);
    }
    (clamp_limit((-0.6 + 2.0 * u) * (1.0 - s), limit), (u2 + 1.0 + s) * 20.0)
}

/// A timer expiry: target += N(0, 1)(1 - s) x 0.35, clamped to [min(-0.6 + w/2, 0), max(1.4 - w/2, 0)] for body width
/// `w`. New timer = max(1, 0.1 v) x 20 x (u + 1 + s). `normal` is the N(0, 1) draw.
pub fn lateral_retarget(target: f32, normal: f32, u: f32, s: f32, width: f32, speed: f32, limit: f32) -> (f32, f32) {
    if limit == 0.0 {
        return (0.0, f32::INFINITY);
    }
    let lo = (-0.6 + width / 2.0).min(0.0);
    let hi = (1.4 - width / 2.0).max(0.0);
    let t = (target + normal * (1.0 - s) * 0.35).clamp(lo, hi);
    (clamp_limit(t, limit), (0.1 * speed).max(1.0) * 20.0 * (u + 1.0 + s))
}

/// One update of the applied offset: toward `target` by at most min(dt, 0.13) x 0.08, times min(1, 2 / v) while the
/// target is non-zero.
pub fn lateral_ease(applied: f32, target: f32, dt: f32, speed: f32) -> f32 {
    let mut step = dt.min(0.13) * 0.08;
    if target != 0.0 && speed > 2.0 {
        step *= 2.0 / speed;
    }
    applied + (target - applied).clamp(-step, step)
}

/// A normal N(0, 1) draw from two uniforms in [0, 1) (Box-Muller; the stock generator is not in the spec).
pub fn normal(u1: f32, u2: f32) -> f32 {
    let r = (-2.0 * (1.0 - u1).ln()).sqrt();
    r * (std::f32::consts::TAU * u2).cos()
}

fn clamp_limit(v: f32, limit: f32) -> f32 {
    if limit > 0.0 { v.clamp(-limit, limit) } else { v }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn start_spans_minus_point_six_to_one_point_four_scaled_by_one_minus_s() {
        assert!((lateral_start(0.0, 0.0, 0.0, -1.0).0 + 0.6).abs() < 1e-6);
        assert!((lateral_start(1.0, 0.0, 0.5, -1.0).0 - 0.7).abs() < 1e-6);
        assert!((lateral_start(0.5, 0.5, 0.5, -1.0).1 - 40.0).abs() < 1e-4);
        assert_eq!(lateral_start(1.0, 0.0, 0.0, 0.0).0, 0.0);
        assert!((lateral_start(1.0, 0.0, 0.0, 0.3).0 - 0.3).abs() < 1e-6);
    }

    #[test]
    fn retarget_clamps_to_the_room_of_the_body() {
        // A 2 m wide car: [-0.6 + 1, 1.4 - 1] = [0.4 -> min 0, 0.4].
        let (t, timer) = lateral_retarget(0.0, 10.0, 0.0, 0.0, 2.0, 30.0, -1.0);
        assert!((t - 0.4).abs() < 1e-6);
        assert!((timer - 60.0).abs() < 1e-4);
        assert_eq!(lateral_retarget(0.0, -10.0, 0.0, 0.0, 2.0, 0.0, -1.0).0, 0.0);
    }

    #[test]
    fn ease_moves_slowly_and_stops_at_the_target() {
        let a = lateral_ease(0.0, 1.0, 1.0 / 60.0, 1.0);
        assert!((a - 0.08 / 60.0).abs() < 1e-7);
        let fast = lateral_ease(0.0, 1.0, 1.0 / 60.0, 20.0);
        assert!((fast - 0.008 / 60.0).abs() < 1e-7);
        assert_eq!(lateral_ease(0.9999, 1.0, 1.0, 0.0), 1.0);
    }

    #[test]
    fn normal_draw_is_centred() {
        let n = 2000;
        let mean: f32 = (0..n).map(|i| normal((i as f32 + 0.5) / n as f32, ((i * 7919) % n) as f32 / n as f32)).sum::<f32>() / n as f32;
        assert!(mean.abs() < 0.05, "{mean}");
    }
}
