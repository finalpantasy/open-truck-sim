//! The driver's eye locator lookup: a name-prefix match, not an exact one.
//! cameras-complete.md ICAM-1 (N <= 11: the locator's first N chars equal the wanted name; N = 12: whole name),
//! ICAM-2 (first match in file order wins), ICAM-4 (`interior` matches `interior_0`, `interior1`; not `interio`).

/// True when locator `name` matches `wanted` under ICAM-1.
pub(crate) fn matches(name: &str, wanted: &str) -> bool {
    let n = wanted.chars().count();
    if n == 12 { name == wanted } else { n <= 11 && name.starts_with(wanted) }
}

/// The first locator in `order` (file order, ICAM-2) that matches `wanted`.
pub(crate) fn first_match<'a>(order: &'a [String], wanted: &str) -> Option<&'a String> {
    order.iter().find(|n| matches(n, wanted))
}

/// ICAM-2: the first match in file order wins (no preference for the exact name); returns its stored value.
pub(crate) fn first_hit<T: Copy>(order: &[(String, T)], wanted: &str) -> Option<T> {
    order.iter().find(|(n, _)| matches(n, wanted)).map(|(_, v)| *v)
}

/// 4.1 / 4.1b B2, B6: the locator term plus `head_offset`, a plain vehicle-space sum; a miss is a zero locator term.
pub(crate) fn eye_sum(locator: Option<glam::Vec3>, head_offset: glam::Vec3) -> glam::Vec3 {
    locator.unwrap_or(glam::Vec3::ZERO) + head_offset
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    // cameras-mirrors-complete R14
    fn icam_oracle_table() {
        for (loc, want, hit) in [("interior", "interior", true), ("interior_0", "interior", true), ("interior1", "interior", true), ("interior_12", "interior", true), ("interio", "interior", false), ("interiox", "interior", false), ("xinterior", "interior", false), ("exterior", "interior", false), ("cam_cabin_1", "cam_cabin", true), ("cam_cabi", "cam_cabin", false), ("interior", "interior_0", false)] {
            assert_eq!(matches(loc, want), hit, "{loc} vs {want}");
        }
        assert!(matches("abcdefghijkl", "abcdefghijkl") && !matches("abcdefghijklm", "abcdefghijkl"));
    }
    #[test]
    // cameras-mirrors-complete R14
    fn file_order_wins() {
        let o = vec!["x".to_string(), "interior_0".to_string(), "interior".to_string()];
        assert_eq!(first_match(&o, "interior").map(String::as_str), Some("interior_0"));
    }
    #[test]
    // ICAM-2 (A8): two interior-prefixed locators, file order decides, not the exact name
    fn first_hit_is_file_order() {
        let o = vec![("interior_0".to_string(), 1), ("interior".to_string(), 2)];
        assert_eq!(first_hit(&o, "interior"), Some(1));
        assert_eq!(first_hit(&o, "cam_cabin"), None);
    }
    #[test]
    // 4.1b Fallback rule (a) B2, 4.1 B6: miss = zero locator term; plain sum locator + head_offset
    fn miss_is_zero_term_and_sum_is_plain() {
        use glam::Vec3;
        assert_eq!(eye_sum(None, Vec3::new(0.0, -0.05, 0.0)), Vec3::new(0.0, -0.05, 0.0));
        assert_eq!(eye_sum(Some(Vec3::new(1.0, 2.0, 3.0)), Vec3::new(0.5, 0.0, 0.0)), Vec3::new(1.5, 2.0, 3.0));
    }
}

// ---- cameras-complete IC-P1c, IC-P1d, IC-P1e: the driver-body solver ---------------------------------------------------------

/// Derivative of (theta, h, theta_rate, h_rate) with the pitch and height forcing held constant over the step
/// (cameras-complete IC-P1c.1): linear pitch spring, quadratic height spring (|h| * h); no mass, g, lean or limit inside.
fn body_derivative(y: [f64; 4], k: [f64; 4], f: [f64; 2]) -> [f64; 4] {
    let [kp, kh, cp, ch] = k;
    [y[2], y[3], -(kp * y[0] + cp * y[2] + f[0]), -(kh * y[1].abs() * y[1] + ch * y[3] + f[1])]
}

/// One classic RK4 step of length `h` seconds (cameras-complete IC-P1c.2). `k` = (kp, kh, cp, ch) of `cam_look::body_constants`,
/// `f` = (pitch forcing, height forcing) of IC-P1a.5. The step length is `BODY_STEP` (IC-P1d: the physics world fixed step, inverse 60); the fade gain and
/// lean are not applied here (IC-P1c.4), they scale the output (IC-P1e: `body_output`).
/// The limits (IC-P1a.8, `cam_look::clamp_body`) run after the step.
pub(crate) fn body_step(y: [f64; 4], k: [f64; 4], f: [f64; 2], h: f64) -> [f64; 4] {
    let add = |a: [f64; 4], b: [f64; 4], s: f64| [a[0] + s * b[0], a[1] + s * b[1], a[2] + s * b[2], a[3] + s * b[3]];
    let k1 = body_derivative(y, k, f);
    let k2 = body_derivative(add(y, k1, h / 2.0), k, f);
    let k3 = body_derivative(add(y, k2, h / 2.0), k, f);
    let k4 = body_derivative(add(y, k3, h), k, f);
    let mut o = y;
    for i in 0..4 {
        o[i] += h / 6.0 * (k1[i] + 2.0 * k2[i] + 2.0 * k3[i] + k4[i]);
    }
    o
}

/// Fixed step of the driver-body solver (cameras-complete IC-P1d): the physics world step, 0.016666 s (inverse 60).
pub(crate) const BODY_STEP: f64 = 0.016_666;

/// Fade gain per physics update (cameras-complete IC-P1e, IC-P1a.4): +0.2 x step while below 1, so full after 301 updates.
pub(crate) fn body_fade(g: f64) -> f64 {
    if g < 1.0 { g + 0.2 * BODY_STEP } else { g }
}

/// Lean (cameras-complete IC-P1e, IC-P1a.6; the function is a sine): sin(mean steer) x v^2 x (0.00005 / L) x factor.
/// `steer` in radians (front wheel steer angles, left and right), `v_fwd` m/s, `l` the characteristic length.
pub(crate) fn body_lean(steer: (f64, f64), v_fwd: f64, l: f64, factor: f64) -> f64 {
    ((steer.0 + steer.1) / 2.0).sin() * v_fwd * v_fwd * (0.00005 / l) * factor
}

/// Scale of the roll, pitch and height outputs (cameras-complete IC-P1e): `g_cam_physics_value` x fade gain. The camera
/// rotation is roll only; pitch and height move the head (see `cam_look::head_physics`).
pub(crate) fn body_output_scale(physics_value: f64, fade: f64) -> f64 {
    physics_value * fade
}

#[cfg(test)]
mod body_tests {
    use super::*;

    #[test]
    fn rk4_solver_follows_the_derivative_form() {
        // cameras-complete IC-P1c, IC-P1d, IC-P1e
        let k = [200.0, 2750.0, 20.0, 8.0];
        // Pitch only is linear: a constant forcing settles at theta = -Fp / kp.
        let mut y = [0.0; 4];
        for _ in 0..6000 {
            y = body_step(y, k, [1.0, 0.0], 1.0 / 600.0);
        }
        assert!((y[0] + 1.0 / 200.0).abs() < 1e-6 && y[2].abs() < 1e-6, "{y:?}");
        // The height spring is quadratic: h settles where kh * |h| * h = -Fh, h = -sqrt(Fh / kh).
        let mut y = [0.0; 4];
        for _ in 0..20000 {
            y = body_step(y, k, [0.0, 2.75], 1.0 / 600.0);
        }
        assert!((y[1] + 0.03162).abs() < 1e-4, "{y:?}");
        // cameras-complete IC-P1d, IC-P1e
        assert!(BODY_STEP == 0.016_666);
        let (mut g, mut n) = (0.0, 0);
        while g < 1.0 {
            g = body_fade(g);
            n += 1;
        }
        assert_eq!(n, 301, "fade full after 301 updates");
        assert!((body_lean((0.1, 0.1), 20.0, 0.2, 1.0) - 0.1f64.sin() * 0.1).abs() < 1e-3, "stock example 0.1 x f(steer)");
        assert_eq!(body_output_scale(0.5, 0.4), 0.2);
        // One step against the closed form of an undamped linear pitch spring: theta = cos(w t) with w = sqrt(kp).
        let y = body_step([1.0, 0.0, 0.0, 0.0], [100.0, 0.0, 0.0, 0.0], [0.0, 0.0], 0.001);
        assert!((y[0] - (10.0f64 * 0.001).cos()).abs() < 1e-12);
    }
}
