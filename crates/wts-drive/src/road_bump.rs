//! truck-physics-complete N8.5 (road bump value `B` of 6.4), partial build: `B` as a function of injected noise
//! values. The 2-D noise function itself has no oracle table yet (reader question filed 2026-12-10), so it is an
//! argument, never copied here. Not wired: `wheels.rs` keeps `B = 0` until batch 9 (RUN TP-15).
//! Parity: truck-physics-complete N8.5.

/// N8.5: the three substance fields (`bump_granularity` f, `bump_amplitude` a, `bump_perlin_order`), `[data]`
/// from `def/world/substance.sii`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BumpSubstance {
    pub granularity: f32,
    pub amplitude: f32,
    pub order: u32,
}

/// N8.5: noise frequency multipliers of `n2` and `n3`.
pub const N2_FREQ: f32 = 0.214946;
pub const N3_FREQ: f32 = 5.982814;

/// N8.5: speed factor `s(v)`, `v` truck speed in km/h: `min(1, 0.4 v)` when `f >= 1`, else `min(1, 0.65 + 0.005 v)`.
pub fn speed_factor(f: f32, v_kmh: f32) -> f32 {
    if f >= 1.0 { (0.4 * v_kmh).min(1.0) } else { (0.65 + 0.005 * v_kmh).min(1.0) }
}

/// N8.5: noise coordinate. STUB (reader question 2026-12-11 tp-b7 (3)): the spec says "modulo 256" but not whether it
/// applies after the frequency multiply or to the world coordinate before it, so no value is chosen: `None`.
pub fn noise_coord(_world: f64, _freq: f32) -> Option<f32> {
    None
}

/// N8.5: `B = (n1 + 0.25 n3) * clamp(0.5 n2 + 0.35, 0, 1) * a * s(v)`. `noise(freq_multiplier)` returns the 2-D
/// noise at the truck's world `(x, z)` for frequency `f * freq_multiplier`; `n2` is 1 when order < 2 and `n3` is 0
/// when order < 3 (those noise calls are not made).
pub fn road_bump(sub: BumpSubstance, v_kmh: f32, mut noise: impl FnMut(f32) -> f32) -> f32 {
    let f = sub.granularity;
    let n1 = noise(f);
    let n2 = if sub.order >= 2 { noise(N2_FREQ * f) } else { 1.0 };
    let n3 = if sub.order >= 3 { noise(N3_FREQ * f) } else { 0.0 };
    (n1 + 0.25 * n3) * (0.5 * n2 + 0.35).clamp(0.0, 1.0) * sub.amplitude * speed_factor(f, v_kmh)
}

#[cfg(test)]
mod tests {
    use super::*;

    // truck-physics-complete N8.5: formula with injected noise; order gates n2 and n3.
    #[test]
    fn n8_5_bump_value_follows_the_formula_and_order_gates_the_noises() {
        let s = |order| BumpSubstance { granularity: 2.0, amplitude: 0.5, order };
        let noise = |m: f32| if m == 2.0 { 0.4 } else if (m - N2_FREQ * 2.0).abs() < 1e-6 { 0.2 } else { 0.8 };
        // order 3, v = 10: s = 1.
        let b3 = road_bump(s(3), 10.0, noise);
        assert!((b3 - (0.4 + 0.25 * 0.8) * (0.5 * 0.2 + 0.35) * 0.5).abs() < 1e-6);
        // order 1: n2 = 1 -> clamp(0.85), n3 = 0.
        assert!((road_bump(s(1), 10.0, noise) - 0.4 * 0.85 * 0.5).abs() < 1e-6);
        // order 1 makes exactly one noise call, order 2 two.
        let mut n = 0;
        road_bump(s(1), 10.0, |_| { n += 1; 0.0 });
        assert_eq!(n, 1);
        let mut n = 0;
        road_bump(s(2), 10.0, |_| { n += 1; 0.0 });
        assert_eq!(n, 2);
        // clamp: n2 = 2 -> 1.35 clamps to 1; n2 = -1 -> -0.15 clamps to 0.
        assert!((road_bump(s(2), 10.0, |m| if m == 2.0 { 1.0 } else { 2.0 }) - 0.5).abs() < 1e-6);
        assert_eq!(road_bump(s(2), 10.0, |m| if m == 2.0 { 1.0 } else { -1.0 }), 0.0);
    }

    #[test]
    fn n8_5_speed_factor_branches_and_noise_coordinate_wrap() {
        assert_eq!(speed_factor(1.0, 2.0), 0.8);
        assert_eq!(speed_factor(1.0, 3.0), 1.0);
        assert_eq!(speed_factor(0.5, 0.0), 0.65);
        assert_eq!(speed_factor(0.5, 100.0), 1.0);
        // Multiply-then-modulo order is an open reader question (tp-b7 (3)): the stub returns no value.
        assert_eq!(noise_coord(300.0, 1.0), None);
    }
}
