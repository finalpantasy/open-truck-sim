//! Pure forms of settled truck-physics rules (spec `truck-physics-complete`, 6.2 and 8.1), so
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
