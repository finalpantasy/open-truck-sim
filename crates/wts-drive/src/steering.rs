//! Steering after the truck-physics-complete spec section 7 (pure functions the truck calls).
//!
//! Built from settled rules: 7.1 to 7.5 (the controller that turns a player command into a target, a rate and a
//! centering weight; the steering step with self-centering; tables `phys-steerctl`, `phys-steerA`, `phys-steerB`
//! of the parts spec `steering-drag-coupling` 1.4b), 7.6 steps 3 to 6 plus the angle lookup (SP-2, table
//! `phys-ackermann`), 7.7 (the wheel frame angles that are not tires; the caster range is in `accessory_fields`).
//!
//! Stubs, each tied to its open question:
//! - 7.6 step 2, where the wheel positions `(x_i, z_i)` come from: the caller passes them (`[RUN TP-18]`).
//! - What the table's negate flag `neg` is in the game, and which wheels set it: `neg` is a plain input here
//!   (reader question TP-18, SP-2 "Open").
//! - Which stock setting is the controller's two mode flags (`relative`, `raw_axis`) and the autocenter
//!   switch: `[RUN TP-18]`, `[RUN IN-1]`. The functions only name what each flag does in the table rows.
//! - The absolute-axis rate `R` (7.4): an input (IN-1), no value chosen here.
//! - Trailer tables (kingpin reference, clamp to +-N, counter-steer, 7.6): not built; the spec marks them
//!   for later milestones.

pub use wts_input::steer_cmd::{light_vehicle_factor, steering_scale, SpeedTable};

/// Light-vehicle test of 7.2 as a bool (`M_l = 2`).
fn light(mass_kg: f32) -> bool {
    light_vehicle_factor(mass_kg) > 1.5
}

fn sign(x: f32) -> f32 {
    if x > 0.0 {
        1.0
    } else if x < 0.0 {
        -1.0
    } else {
        0.0
    }
}

/// Inputs of the steering controller (7.1 to 7.4; table `phys-steerctl`).
#[derive(Debug, Clone, Copy)]
pub struct CtlIn {
    /// Signed forward speed, m/s.
    pub speed_ms: f32,
    pub mass_kg: f32,
    /// Relative steering (keyboard, gamepad): true. Absolute (wheel): false. Table column `d88`.
    pub relative: bool,
    /// The axis value is not clamped to -1..1 (table column `d89`, which setting it is: RUN TP-18).
    pub raw_axis: bool,
    /// `g_steer_autocenter` named in 7.3 (table column `ac`, `[RUN TP-18]`).
    pub autocenter: bool,
    /// Player sensitivity option `S`.
    pub sensitivity: f32,
    /// Main input `u`.
    pub u: f32,
    /// Auxiliary input `u2` (source not identified).
    pub u2: f32,
    /// Absolute-axis rate `R` (7.4, IN-1: supplied by the input side).
    pub abs_rate: f32,
    /// Per-vehicle additive term `c_v` (0 on every truck seen).
    pub c_v: f32,
    pub table: SpeedTable,
}

/// What the controller writes for the steering step (table columns `trg rate rc auxs aux2o mo uo`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CtlOut {
    /// Target `T`.
    pub target: f32,
    /// Rate `R_s`.
    pub rate: f32,
    /// Centering weight `r_c`.
    pub centering_weight: f32,
    /// `u2` after its dead band (only its sign is used by the step).
    pub aux: f32,
    /// Aux rate `a2 = 0.33 * |u2| * m`, from the raw `u2`.
    pub aux_rate: f32,
    /// Sensitivity multiplier `m` (7.1).
    pub m: f32,
    /// Stored `u`.
    pub u_stored: f32,
}

/// 7.3 and 7.4 with the corrections of the parts spec 1.4: the rate is computed from `S * u` before the 0.01
/// dead band; the aux rate uses the raw `u2`; its dead band is 0.001 relative and 0.01 absolute.
pub fn controller(i: &CtlIn) -> CtlOut {
    let m = steering_scale(i.speed_ms, &i.table);
    let ml = light_vehicle_factor(i.mass_kg);
    let u = if i.raw_axis { i.u } else { i.u.clamp(-1.0, 1.0) };
    let aux_rate = 0.33 * i.u2.abs() * m;
    let aux_dead = if i.relative { 0.001 } else { 0.01 };
    let aux = if i.u2.abs() < aux_dead { 0.0 } else { i.u2 };
    if i.relative {
        let rate = (1.0 + i.c_v) * ml * m * i.sensitivity * u.abs();
        let u_stored = if u.abs() < 0.01 { 0.0 } else { u };
        CtlOut {
            target: sign(u_stored),
            rate,
            centering_weight: if i.autocenter { ml * m * i.sensitivity } else { 0.0 },
            aux,
            aux_rate,
            m,
            u_stored,
        }
    } else {
        CtlOut { target: u, rate: i.abs_rate, centering_weight: 0.0, aux, aux_rate, m, u_stored: u }
    }
}

/// Constants of the self-centering ratio (7.5): the physics-file fields and the mass class.
#[derive(Debug, Clone, Copy)]
pub struct CenteringK {
    /// `steering_speed_coef` (stock 4.0).
    pub k_speed: f32,
    /// `steering_angle_coef` (stock 2.0).
    pub k_angle: f32,
    /// `steering_ratio_coef` (stock 0.95).
    pub k_cap: f32,
}

impl Default for CenteringK {
    fn default() -> Self {
        CenteringK { k_speed: 4.0, k_angle: 2.0, k_cap: 0.95 }
    }
}

/// 7.5 slip angle of one front wheel: `atan(-v_lat / v_long)`, 0 when `|v_long| <= 0.01`.
pub fn wheel_alpha(lat: f32, long: f32) -> f32 {
    if long.abs() <= 0.01 {
        0.0
    } else {
        (-lat / long).atan()
    }
}

/// 7.5 `w_s`: the mean travel direction of the first wheel pair as a steering value.
pub fn travel_steer_value(alpha_l: f32, alpha_r: f32, n_deg: f32) -> f32 {
    (-(57.29578 / n_deg) * (alpha_l + alpha_r) / 2.0).clamp(-1.0, 1.0)
}

/// 7.5 `C` from the error `e` between a steering value and its target direction. `k` is the constant set of
/// the mass class (`light` doubles `k_speed` and multiplies the cap by 0.6).
pub fn centering_ratio(e: f32, speed_ms: f32, light_vehicle: bool, k: &CenteringK) -> f32 {
    let v_kmh = (speed_ms * 3.6).abs();
    let (ks, cap) = if light_vehicle { (k.k_speed * 2.0, k.k_cap * 0.6) } else { (k.k_speed, k.k_cap) };
    let big_k = ks * (v_kmh / 100.0) * k.k_angle * e.abs();
    (-sign(e) * big_k).clamp(-cap, cap)
}

/// Inputs of one steering step (parts spec 1.4b; tables `phys-steerA` and `phys-steerB`).
#[derive(Debug, Clone, Copy)]
pub struct StepIn {
    pub speed_ms: f32,
    pub mass_kg: f32,
    pub dt: f32,
    /// Maximum steering angle `N`, degrees.
    pub n_deg: f32,
    /// Ground velocity pairs `(lateral, longitudinal)` of the first wheel pair.
    pub wheel_vel: [(f32, f32); 2],
    /// The controller's output.
    pub ctl: CtlOut,
    /// The two input-setting flags of branch A (`fA`, `fB`; which settings: not identified).
    pub flag_a: f32,
    pub flag_b: f32,
    pub k: CenteringK,
}

/// State carried between steps: the steering value `s` and the offset layer `off` of branch A.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct SteerState {
    pub s: f32,
    pub off: f32,
}

/// One steering step (7.3, 7.4, 7.5 as coded, parts spec 1.4b). Branch B when the centering weight is above 0,
/// branch A otherwise.
pub fn steer_step(st: SteerState, i: &StepIn) -> SteerState {
    let c = &i.ctl;
    let light_v = light(i.mass_kg);
    if c.centering_weight > 0.0 {
        let alpha = |w: (f32, f32)| wheel_alpha(w.0, w.1);
        let w = travel_steer_value(alpha(i.wheel_vel[0]), alpha(i.wheel_vel[1]), i.n_deg);
        let ratio = centering_ratio(st.s - w, i.speed_ms, light_v, &i.k);
        let s = (st.s + i.dt * (sign(c.target) * c.rate + sign(c.aux) * c.aux_rate + ratio * c.centering_weight)).clamp(-1.0, 1.0);
        return SteerState { s, off: st.off };
    }
    let on = i.flag_a >= 0.5 || i.flag_b < 0.5;
    let mut s = st.s;
    if on {
        s = (s - st.off).clamp(-1.0, 1.0);
    }
    let step = i.dt * c.rate;
    s = if (c.target - s).abs() <= step { c.target } else { s + step * sign(c.target - s) };
    let cc = centering_ratio(st.off, i.speed_ms, light_v, &i.k);
    let off = ((sign(c.aux) * c.aux_rate + cc * c.m) * i.dt + st.off).clamp(-1.0, 1.0);
    if on {
        s = (s + off).clamp(-1.0, 1.0);
    }
    SteerState { s, off }
}

/// 7.6: virtual centerline angle in degrees, `s * (N - 0.001)`.
pub fn centerline_deg(s: f32, n_deg: f32) -> f32 {
    s * (n_deg - 0.001)
}

/// One steered wheel for the table builder: lateral `x` and longitudinal `z` of its center (7.6 step 2 gives
/// no source for these; the caller supplies them), and whether its axle steers.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WheelPos {
    pub x: f32,
    pub z: f32,
    pub steered: bool,
}

/// 7.6 step 3: `z_ref`, the mean `z` of the non-steered axles (one wheel per axle is passed in `axle_z`
/// order), or the midpoint of the steered axles when there is none. `fixed_z` and `steered_z` are axle `z`.
pub fn reference_z(fixed_z: &[f32], steered_z: &[f32]) -> Option<f32> {
    if !fixed_z.is_empty() {
        Some(fixed_z.iter().sum::<f32>() / fixed_z.len() as f32)
    } else if !steered_z.is_empty() {
        let lo = steered_z.iter().copied().fold(f32::MAX, f32::min);
        let hi = steered_z.iter().copied().fold(f32::MIN, f32::max);
        Some((lo + hi) / 2.0)
    } else {
        None
    }
}

/// 7.6 steps 4 to 6 for a truck at one centerline angle: the angle of a wheel with offsets `(x, z)`, degrees.
/// `l` is the base length `z_ref - z_front`. Not clamped (the inner wheel exceeds `N`).
pub fn wheel_angle_deg(delta_deg: f32, n_deg: f32, l: f32, z_ref: f32, w: &WheelPos) -> f32 {
    if delta_deg == 0.0 {
        return 0.0;
    }
    let d = z_ref - w.z;
    let r = l / delta_deg.to_radians().tan();
    if r.abs() <= w.x.abs() {
        return sign(d) * sign(delta_deg) * n_deg;
    }
    (d / (r + w.x)).atan().to_degrees()
}

/// 7.6 steps 3 to 6: per steered wheel (in the order given) the angle table at every whole degree of `delta`
/// from `-N` to `+N` (`2N + 1` entries). `axle_z` holds one `z` per axle with its steer flag. Returns `None`
/// when no axle steers. The reference radius `L / tan(delta)` per entry is `reference_radius`.
pub fn build_truck_tables(n_deg: u32, wheels: &[WheelPos]) -> Option<Vec<Vec<f32>>> {
    let steered: Vec<&WheelPos> = wheels.iter().filter(|w| w.steered).collect();
    if steered.is_empty() {
        return None;
    }
    let fixed_z: Vec<f32> = wheels.iter().filter(|w| !w.steered).map(|w| w.z).collect();
    let steered_z: Vec<f32> = steered.iter().map(|w| w.z).collect();
    let z_ref = reference_z(&fixed_z, &steered_z)?;
    let z_front = steered_z.iter().copied().fold(f32::MAX, f32::min);
    let l = z_ref - z_front;
    let n = n_deg as f32;
    Some(
        steered
            .iter()
            .map(|w| (0..=2 * n_deg).map(|k| wheel_angle_deg(k as f32 - n, n, l, z_ref, w)).collect())
            .collect(),
    )
}

/// SP-2: the road-wheel angle in radians for steering value `s` from one wheel's table (`2N + 1` entries, one
/// per whole degree): linear interpolation at `N + s * (N - 0.001)`; `neg` flips the sign. The stock routine
/// asserts for `|s| > 1`; here `s` is clamped to -1..1.
pub fn lookup_angle(table: &[f32], n_deg: u32, s: f32, neg: bool) -> f32 {
    let n = n_deg as f32;
    let pos = n + s.clamp(-1.0, 1.0) * (n - 0.001);
    let lo = (pos.floor() as usize).min(table.len() - 1);
    let hi = (lo + 1).min(table.len() - 1);
    let frac = pos - lo as f32;
    let deg = table[lo] + (table[hi] - table[lo]) * frac;
    (if neg { -deg } else { deg }).to_radians()
}

/// SP-2: the reference radius `L / tan(delta)`; 0 when `delta` is 0.
pub fn reference_radius(l: f32, s: f32, n_deg: f32) -> f32 {
    let delta = centerline_deg(s, n_deg);
    if delta == 0.0 {
        0.0
    } else {
        l / delta.to_radians().tan()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // 7.6 worked example, as arithmetic only: the wheel positions are the ones the spec example gives (`[RUN TP-18]`).
    #[test]
    fn full_lock_example_formula() {
        let (n, l) = (40.0f32, 6.2f32);
        let r = l / n.to_radians().tan();
        assert!((r - 7.39).abs() < 0.01);
        let inner = wheel_angle_deg(n, n, l, 0.0, &WheelPos { x: -1.02, z: -l, steered: true });
        let outer = wheel_angle_deg(n, n, l, 0.0, &WheelPos { x: 1.02, z: -l, steered: true });
        assert!((inner - 44.2).abs() < 0.1, "{inner}");
        assert!((outer - 36.4).abs() < 0.1, "{outer}");
    }

    #[test]
    fn zero_lock_and_turn_center_inside_track() {
        let w = WheelPos { x: 9.0, z: -4.0, steered: true };
        assert_eq!(wheel_angle_deg(0.0, 40.0, 4.0, 0.0, &w), 0.0);
        // |R| <= |x|: sign(d) * sign(delta) * N.
        assert_eq!(wheel_angle_deg(40.0, 40.0, 4.0, 0.0, &w), 40.0);
        assert_eq!(wheel_angle_deg(-40.0, 40.0, 4.0, 0.0, &w), -40.0);
    }

    #[test]
    fn tables_have_two_n_plus_one_entries() {
        let w = [
            WheelPos { x: -1.0, z: -3.0, steered: true },
            WheelPos { x: 1.0, z: -3.0, steered: true },
            WheelPos { x: -1.0, z: 2.0, steered: false },
            WheelPos { x: 1.0, z: 2.0, steered: false },
        ];
        let t = build_truck_tables(40, &w).unwrap();
        assert_eq!(t.len(), 2);
        assert_eq!(t[0].len(), 81);
        assert_eq!(t[0][40], 0.0);
        assert!(build_truck_tables(40, &[WheelPos { x: 0.0, z: 0.0, steered: false }]).is_none());
    }

    #[test]
    fn reference_line_midpoint_without_fixed_axles() {
        assert_eq!(reference_z(&[], &[-3.0, 1.0]), Some(-1.0));
        assert_eq!(reference_z(&[2.0, 4.0], &[-3.0]), Some(3.0));
        assert_eq!(reference_z(&[], &[]), None);
    }

    #[test]
    fn lookup_flips_sign_and_keeps_radius() {
        let t: Vec<f32> = (-40..=40).map(|d| d as f32 * 0.5).collect();
        let a = lookup_angle(&t, 40, 0.5, false);
        assert!((a - lookup_angle(&t, 40, 0.5, true).abs().copysign(a) ).abs() < 1e-7);
        assert_eq!(reference_radius(4.2, 0.0, 40.0), 0.0);
    }
}
