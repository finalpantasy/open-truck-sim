//! Braking-room and speed-window test of the yield-to-follower rule. Source: `A:/dev/wts-re/specs/parts/traffic-d-junctions.md`
//! section 5 [code, oracle 2,016 rows]. The follower search and the pull-over distance `d` are inputs.

/// Stock speed window upper bound is `lerp(18, 26, p)`, lower bound 2 m/s; `s = v^2 / deceleration_limit` must satisfy
/// `0.75 d <= s <= d`.
pub fn yield_room_ok(v: f32, deceleration_limit: f32, d: f32, p: f32) -> bool {
    let hi = 18.0 + (26.0 - 18.0) * p;
    let s = v * v / deceleration_limit;
    v >= 2.0 && v <= hi && 0.75 * d <= s && s <= d
}
