//! Pure forms of settled truck-physics rules (spec truck-physics-complete 6.1 to 6.5, 8.1), so
//! oracle tables can test them without building a truck. `truck.rs` and `trailer.rs` carry the
//! same arithmetic inline; `tests/phys_oracle.rs` pins both to the proof tables.

use crate::data::SuspensionClass;

/// 6.2: the spring class factor `k_cls`: 0.3 for standard and sport, 1 otherwise.
pub fn spring_class_factor(class: SuspensionClass) -> f32 {
    if matches!(class, SuspensionClass::Standard | SuspensionClass::Sport) { 0.3 } else { 1.0 }
}

/// 6.2: spring working point `w` (fraction of travel) for a vehicle of `mass_kg`, with
/// `stiffness` = `g_suspension_stiffness` (default 1).
pub fn spring_working_point(mass_kg: f32, stiffness: f32, class: SuspensionClass) -> f32 {
    let w0 = (0.5 + 4.5e-9 * mass_kg).min(0.68);
    ((1.0 - stiffness) * spring_class_factor(class) * (w0 - 0.5) + 0.5).clamp(0.01, 0.99)
}

/// 6.2: free spring length `T / (1 - w)`.
pub fn spring_free_length(travel: f32, working_point: f32) -> f32 {
    travel / (1.0 - working_point)
}

/// 6.2: spring scale `k = F0 / C(w)`.
pub fn spring_scale(static_load_n: f32, working_point: f32) -> f32 {
    static_load_n / crate::wheels::spring_curve(working_point)
}

/// 6.2: damper rebound ratio and high-speed slope by class.
pub fn damper_shape(class: SuspensionClass) -> (f32, f32) {
    match class {
        SuspensionClass::Standard => (0.4, 0.7),
        SuspensionClass::Sport => (0.5, 0.5),
        SuspensionClass::Bus => (0.4, 0.8),
        SuspensionClass::Heavy => (1.0, 1.0),
    }
}

/// 8.1: the drag coefficient in force: the chassis value when it is 0 or more (0 counts as
/// set), else the global one.
pub fn drag_coefficient(chassis: f32, global: f32) -> f32 {
    if chassis >= 0.0 { chassis } else { global }
}

/// 8.1: drag magnitude `A * max(v_f^2 - 0.1, 0)`; `v_f` is the signed forward speed and is the
/// only speed read (before the 1e-4 constant of `drag_force`).
pub fn drag_magnitude(chassis_a: f32, global_a: f32, forward_speed: f32) -> f32 {
    drag_coefficient(chassis_a, global_a) * (forward_speed * forward_speed - 0.1).max(0.0)
}

/// 6.2: damper coefficient `c = f_ax * sqrt(k * F_axle / (9.81 * (L_free - T)))`, with
/// `f_ax = 0.24 * g` on a steered axle and `0.8 * g` otherwise. `g` is the chassis per-axle
/// damping factor when it gives one, else the global front (steered) or rear factor.
pub fn damper_coefficient(
    steered: bool,
    chassis_factor: Option<f32>,
    global_front: f32,
    global_rear: f32,
    k: f32,
    axle_load_n: f32,
    l_free: f32,
    travel: f32,
) -> f32 {
    let g = chassis_factor.unwrap_or(if steered { global_front } else { global_rear });
    let f_ax = if steered { 0.24 * g } else { 0.8 * g };
    f_ax * (k * axle_load_n / (9.81 * (l_free - travel))).sqrt()
}

/// 8.1: `u_v`, the unit vector of the velocity; zero below 0.00001 m/s.
pub fn unit_velocity(velocity: [f32; 3]) -> [f32; 3] {
    let len = (velocity[0] * velocity[0] + velocity[1] * velocity[1] + velocity[2] * velocity[2]).sqrt();
    if len <= 1e-5 {
        return [0.0; 3];
    }
    [velocity[0] / len, velocity[1] / len, velocity[2] / len]
}

/// 8.1: `out = -1e-4 * A * max(v_f^2 - 0.1, 0) * dir`, `dir` the stored direction as given (not
/// normalized here). The 1e-4 is a constant of this function; how the caller scales the result
/// into the solver's force unit is open (game check TPC-DRAG-SCALE).
pub fn drag_force(chassis_a: f32, global_a: f32, forward_speed: f32, dir: [f32; 3]) -> [f32; 3] {
    let m = -1e-4 * drag_magnitude(chassis_a, global_a, forward_speed);
    [dir[0] * m, dir[1] * m, dir[2] * m]
}

// ---- Suspension force pieces (truck-physics-complete 6.1, 6.3, 6.4, 6.5 and SP-1, SP-3). ----

/// 6.1: the normalized spring curve `C(x)`, 21 samples linear between, odd, `2.159 * x` beyond `|x| = 0.999`.
pub fn spring_curve(x: f32) -> f32 {
    crate::wheels::spring_curve(x)
}

/// 6.3 and SP-1 `[measured]`: damper force `F_d = c * v'` from the compression rate `v_c` (positive is compression).
/// Above `|v_c| = 0.05` the excess is scaled by `s_hi`; extension (`v_c < 0`) is multiplied by `r_reb`; `v'` is
/// limited to 5.
pub fn damper_force(c: f32, v_c: f32, r_reb: f32, s_hi: f32) -> f32 {
    let mut v = v_c.abs();
    if v > 0.05 {
        v = 0.05 + (v - 0.05) * s_hi;
    }
    if v_c < 0.0 {
        v *= r_reb;
    }
    c * v.min(5.0).copysign(v_c)
}

/// 6.4: spring part `F_s = C(x) * k * S_end * (1 + 2 * b_g * B)`. `S_end` is held within 0.5..2. The caller passes
/// `S_end = 1` and `B = 0` until the ride-height factor and the road bump value are built (N8.5, `[RUN TP-15]`).
pub fn spring_part(x: f32, k: f32, s_end: f32, bumps_setting: f32, road_bump: f32) -> f32 {
    crate::translated::spring_curve(x) * k * s_end.clamp(0.5, 2.0) * (1.0 + 2.0 * bumps_setting * road_bump)
}

/// 6.5: anti-roll ratio `min(5 * |x_L - x_R| * sway_bar_stiffness * sway_bar_stiffness_factor, 0.6)`.
pub fn anti_roll_ratio(x_left: f32, x_right: f32, sway_bar_stiffness: f32, sway_bar_factor: f32) -> f32 {
    (5.0 * (x_left - x_right).abs() * sway_bar_stiffness * sway_bar_factor).min(0.6)
}

/// 6.5: the share `ratio` of the smaller spring force moves to the other side; returns `(F_L, F_R)`.
pub fn anti_roll_transfer(f_left: f32, f_right: f32, ratio: f32) -> (f32, f32) {
    if f_right <= f_left {
        let delta = ratio * f_right;
        (f_left + delta, f_right - delta)
    } else {
        let delta = ratio * f_left;
        (f_left - delta, f_right + delta)
    }
}

/// 6.4 with SP-3 `[code]`: bump-stop boost `(1 + 2.5 * (0.2 - d))^2` for `d < 0.2` when the wheel point's body-frame
/// vertical velocity is strictly below 0 (no cap: the 2.25 of the older text is never reached), else 1.
pub fn bump_stop_boost(d: f32, point_vertical_velocity: f32) -> f32 {
    if d < 0.2 && point_vertical_velocity < 0.0 { (1.0 + 2.5 * (0.2 - d)).powi(2) } else { 1.0 }
}

/// 6.4 tilt fade of the suspension force handed to the body: 1 up to 50 degrees, then
/// `max(0, 1 - (angle - 50) / 30)`.
pub fn suspension_tilt_fade(theta_deg: f32) -> f32 {
    (1.0 - (theta_deg - 50.0) / 30.0).clamp(0.0, 1.0)
}

/// Result of one wheel's suspension force (6.4, SP-3).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WheelForce {
    /// Stored wheel load for the tire model: `F` after boost and lift cut, without the tilt fade.
    pub stored_load: f32,
    /// Force along the contact normal applied to the body: `F` times the tilt fade.
    pub body_force: f32,
}

/// 6.4 and SP-3: `F = max(F_s + F_d, 0)`, times the bump-stop boost, zero when the lift fraction is above 0.9.
/// `spring` is the spring part after the anti-roll transfer.
pub fn wheel_force(spring: f32, damper: f32, d: f32, point_vertical_velocity: f32, lift_fraction: f32, tilt_deg: f32) -> WheelForce {
    let mut f = (spring + damper).max(0.0) * bump_stop_boost(d, point_vertical_velocity);
    if lift_fraction > 0.9 {
        f = 0.0;
    }
    WheelForce { stored_load: f, body_force: f * suspension_tilt_fade(tilt_deg) }
}

/// 5.4: wheel inertia `I_w = 55 * pi * b * r^4` (formula `[code]`; that the second tire size is the width `b` is
/// open, `[RUN TP-13]`, so no caller uses this yet).
pub fn wheel_inertia(second_size: f32, radius: f32) -> f32 {
    55.0 * std::f32::consts::PI * second_size * radius.powi(4)
}
