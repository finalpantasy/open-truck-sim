//! Settled rules of `truck-physics-complete.md` N5, N7.2, N7.6, N8.1 and N8.6 as pure functions with tests
//! (partial build: only `[code]` rules; open ones stay out, each cited by its RUN id below).
//! Parity: truck-physics-complete N5, N7, N8, 3.5, 6.8, 4.9.5, N7.3.
//!
//! Every number that comes from a definition file or a setting is an argument; nothing here copies stock data.
//! N7.1 (simplified drive) is not built: the player truck never sets it, `RUN TP-07`. N7.4 air pressure is in
//! `air_brake`. N8.2 paved-surface value: what its inputs are is `RUN TP-25`, not built.

/// Open: which damage parts drive the air leak and the reverse-gear limit (N7.4, N7.5).
pub const TP_24: &str = "RUN TP-24";

/// N5 / A 4.9.5: `g_adaptive_shift` default; the caller passes the setting read from the config.
pub const ADAPTIVE_SHIFT_DEFAULT: f32 = 0.0;

/// N7.2: AdBlue left = `tank - fuel_capacity * (1 - f) * consumption`, floored at 0; `f` is the fuel fraction
/// including the fuel burned this frame and not yet booked.
pub fn adblue_left(
    tank_size: f32,
    fuel_capacity: f32,
    fuel_fraction: f32,
    consumption: f32,
) -> f32 {
    (tank_size - fuel_capacity * (1.0 - fuel_fraction) * consumption).max(0.0)
}

/// N7.2 / A 3.5: with no AdBlue left the throttle `u` is capped at `no_adblue_power_limit`.
pub fn adblue_cap(u: f32, adblue_left: f32, no_adblue_power_limit: f32) -> f32 {
    if adblue_left <= 0.0 {
        u.min(no_adblue_power_limit)
    } else {
        u
    }
}

/// N7.6: ride-height factor step: `x *= 1 + 0.4 s` raising, `1 - 0.4 s` lowering, clamped 0.5..2.
pub fn ride_height_step(x: f32, s: f32, raising: bool) -> f32 {
    let k = if raising {
        1.0 + 0.4 * s
    } else {
        1.0 - 0.4 * s
    };
    (x * k).clamp(0.5, 2.0)
}

/// N7.6 / A 6.8: a liftable axle position moves `0.2` per second toward 0 (lowering) or 1 (raising), at once
/// when forced. Returns the new position and whether it arrived this call (mass properties and the driven-wheel
/// set are rebuilt then).
pub fn lift_axle_step(pos: f32, dt: f32, raising: bool, forced: bool) -> (f32, bool) {
    let target = if raising { 1.0 } else { 0.0 };
    if forced {
        return (target, pos != target);
    }
    let step = 0.2 * dt;
    let next = if pos < target {
        (pos + step).min(target)
    } else {
        (pos - step).max(target)
    };
    (next, next == target && pos != target)
}

/// N8.6: cruise feedforward, one call per frame. `e = c - y`, `d = (e - e_p) / dt` when `dt > 0.0001` else 0,
/// `o = clamp(o + (0.2 d + 0.1 e) dt M, 0, M)`. Returns `(o, e)`; the caller stores `e` as the next `e_p`.
pub fn cruise_feedforward(
    target: f32,
    current: f32,
    limit: f32,
    dt: f32,
    out: f32,
    prev_err: f32,
) -> (f32, f32) {
    let e = target - current;
    let d = if dt > 0.0001 {
        (e - prev_err) / dt
    } else {
        0.0
    };
    (
        (out + (0.2 * d + 0.1 * e) * dt * limit).clamp(0.0, limit),
        e,
    )
}

/// N8.1: force hand-off per body: `v += F / m h`, `w += R diag(1/I) R^T T h` (`R` row-major rotation of the
/// body times its principal-axes rotation, `I` the principal inertia). The caller then zeroes `F` and `T`.
pub fn force_handoff(
    v: [f32; 3],
    w: [f32; 3],
    f: [f32; 3],
    t: [f32; 3],
    mass: f32,
    inertia: [f32; 3],
    r: [[f32; 3]; 3],
    h: f32,
) -> ([f32; 3], [f32; 3]) {
    let mut v2 = v;
    for i in 0..3 {
        v2[i] += f[i] / mass * h;
    }
    // local torque = R^T T, scaled by 1/I, back to world by R.
    let mut local = [0.0f32; 3];
    for (j, l) in local.iter_mut().enumerate() {
        *l = (0..3).map(|i| r[i][j] * t[i]).sum::<f32>() / inertia[j];
    }
    let mut w2 = w;
    for i in 0..3 {
        w2[i] += (0..3).map(|j| r[i][j] * local[j]).sum::<f32>() * h;
    }
    (v2, w2)
}

/// N7.3: full-throttle torque at `rpm`: from the secondary map (`secondary` = its table and `T_max`) while the
/// secondary torque exists and the current gear ratio satisfies `0 < g <= secondary_torque_gear_ratio` (inclusive),
/// else from the main map. Both tables already carry the drivetrain-loss scale (3.1).
/// Parity: truck-physics-complete N7.3.
pub fn full_throttle_torque(
    main: (&[f32], f32),
    secondary: Option<(&[f32], f32)>,
    g: f32,
    secondary_gear_ratio: f32,
    rpm: f32,
) -> f32 {
    let (table, t_max) = match secondary {
        Some(s) if crate::drivetrain_engine::secondary_active(g, secondary_gear_ratio) => s,
        _ => main,
    };
    t_max * crate::drivetrain_engine::table_fraction(table, rpm)
}

#[cfg(test)]
mod tests {
    use super::*;

    // truck-physics-complete N7.3: the secondary map while 0 < g <= its gear ratio (inclusive), else the main map.
    #[test]
    fn n7_3_full_throttle_torque_map_choice() {
        let main = [0.0, 1.0, 1.0];
        let sec = [0.0, 0.5, 0.5];
        let at = |g: f32| full_throttle_torque((&main, 2000.0), Some((&sec, 3000.0)), g, 3.74, 150.0);
        assert_eq!(at(3.74), 3000.0 * 0.5);
        assert_eq!(at(3.75), 2000.0);
        assert_eq!(at(0.0), 2000.0);
        assert_eq!(at(-1.0), 2000.0);
        assert_eq!(full_throttle_torque((&main, 2000.0), None, 1.0, 3.74, 150.0), 2000.0);
    }

    // truck-physics-complete N5, N7, N8, 3.5, 6.8, 4.9.5
    #[test]
    fn adblue_follows_fuel_used_and_caps_throttle() {
        // truck-physics-complete TP4
        assert_eq!(adblue_left(100.0, 1000.0, 1.0, 0.05), 100.0);
        assert!((adblue_left(100.0, 1000.0, 0.5, 0.05) - 75.0).abs() < 1e-3);
        assert_eq!(adblue_left(100.0, 1000.0, 0.0, 0.05), 50.0);
        assert_eq!(adblue_left(10.0, 1000.0, 0.0, 0.05), 0.0);
        assert_eq!(adblue_cap(1.0, 0.0, 0.4), 0.4);
        assert_eq!(adblue_cap(0.3, 0.0, 0.4), 0.3);
        assert_eq!(adblue_cap(1.0, 5.0, 0.4), 1.0);
        assert_eq!(ADAPTIVE_SHIFT_DEFAULT, 0.0);
    }

    #[test]
    fn ride_height_and_lift_axle() {
        // truck-physics-complete TP17
        assert!((ride_height_step(1.0, 0.5, true) - 1.2).abs() < 1e-6);
        assert!((ride_height_step(1.0, 0.5, false) - 0.8).abs() < 1e-6);
        assert_eq!(ride_height_step(1.9, 1.0, true), 2.0);
        assert_eq!(ride_height_step(0.6, 1.0, false), 0.5);
        let (p, arrived) = lift_axle_step(0.0, 1.0, true, false);
        assert!((p - 0.2).abs() < 1e-6 && !arrived);
        let (p, arrived) = lift_axle_step(0.95, 1.0, true, false);
        assert_eq!((p, arrived), (1.0, true));
        assert_eq!(lift_axle_step(0.5, 0.0, false, true), (0.0, true));
        assert_eq!(lift_axle_step(0.0, 1.0, false, false), (0.0, false));
    }

    #[test]
    fn cruise_feedforward_is_pi_increment_and_never_negative() {
        let (o, e) = cruise_feedforward(10.0, 8.0, 1.0, 0.1, 0.0, 2.0);
        assert_eq!(e, 2.0);
        assert!(
            (o - 0.1 * 0.1 * 2.0).abs() < 1e-6,
            "proportional only: d is 0"
        );
        assert_eq!(cruise_feedforward(0.0, 5.0, 1.0, 0.1, 0.0, -5.0).0, 0.0);
        assert_eq!(
            cruise_feedforward(10.0, 0.0, 1.0, 0.00005, 0.5, 0.0).0,
            0.5 + 0.1 * 10.0 * 0.00005
        );
        assert_eq!(cruise_feedforward(1e6, 0.0, 1.0, 1.0, 0.0, 0.0).0, 1.0);
    }

    #[test]
    fn force_handoff_identity_and_rotated() {
        let id = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
        let (v, w) = force_handoff(
            [1.0, 0.0, 0.0],
            [0.0; 3],
            [2.0, 4.0, 0.0],
            [0.0, 0.0, 6.0],
            2.0,
            [1.0, 2.0, 3.0],
            id,
            0.5,
        );
        assert_eq!(v, [1.5, 1.0, 0.0]);
        assert_eq!(w, [0.0, 0.0, 1.0]);
        // 90 degrees about y: world x torque acts on the body's z axis (inertia 3).
        let ry = [[0.0, 0.0, 1.0], [0.0, 1.0, 0.0], [-1.0, 0.0, 0.0]];
        let (_, w) = force_handoff(
            [0.0; 3],
            [0.0; 3],
            [0.0; 3],
            [3.0, 0.0, 0.0],
            1.0,
            [1.0, 2.0, 3.0],
            ry,
            1.0,
        );
        assert!((w[0] - 1.0).abs() < 1e-6 && w[1].abs() < 1e-6 && w[2].abs() < 1e-6);
    }
}
