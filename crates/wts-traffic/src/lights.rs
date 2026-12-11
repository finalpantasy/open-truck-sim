//! Low-visibility headlight rule. Source: `A:/dev/wts-re/specs/parts/traffic-b-speed.md` section 5 [code, oracle
//! 3,640 rows]. The rule belongs to the player's tutorial hint (correction 12-10): AI headlights must not be driven from it.

fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

/// Lights may stay off only when `Lf >= lerp(0.2, 0.95, s)`, `Ff <= lerp(0.2, 0.02, s)` and `Rf <= lerp(0.5, 0.0, s)`.
/// Returns true when all three hold.
pub fn lights_may_stay_off(s: f32, lf: f32, ff: f32, rf: f32) -> bool {
    lf >= lerp(0.2, 0.95, s) && ff <= lerp(0.2, 0.02, s) && rf <= lerp(0.5, 0.0, s)
}
