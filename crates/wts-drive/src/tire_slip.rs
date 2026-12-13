//! Tire force under slip as pure functions: the settled rules of `tire-slip.md`.
//! Parity: truck-physics-complete 5.2, 5.3, 5.5.
//!
//! Nothing here touches the truck state. Each function is one rule of the spec with its inputs spelled out, so
//! the wheel step of `wheels.rs` can call them (a later wave wires it in; this round only adds the rules and tests).
//! Open rules stay out: the meaning of the extra along-slip term (8.7), the telemetry offset (8.3, RUN TS-3) and
//! the kingpin share (RUN TS-1). The latch preset below 1 m/s: sign of "pitch" and the driven-wheel form,
//! nose-up are settled in Round 8 (OTIRE-1; live check OTIRE4-PITCH queued): the caller passes `sin(pitch)`, positive nose-up.
//!
//! Axis convention of the spec: `s_x = v_x + r * w` along the wheel, `s_y = v_y` across, both in m/s.

/// Sub-step length of the wheel step, seconds (section 5).
pub const H: f32 = 1.0 / 180.0;
/// Bristle stiffness per metre, along and across (section 4).
/// Stock longitudinal bristle stiffness per metre; the vehicle's `bristle_stiffness_longitudinal_factor` multiplies it (section 1), so
/// the step takes `k_x` as an input.
pub const K_X: f32 = 247.0;
pub const K_Y: f32 = 250.0;
/// Bristle damping, along and across.
pub const D_X: f32 = 80.0;
pub const D_Y: f32 = 80.0;
/// Viscous term, seconds per metre.
pub const C_VISC: f32 = 0.1;

/// Friction coefficients of one wheel: `[along, across]` pairs (section 1).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Friction {
    pub kinetic: [f32; 2],
    pub stat: [f32; 2],
}

/// Ground materials of `material.db`, in the file's order (spec Round 4 section 3).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Substance {
    Static = 0,
    Road = 1,
    RoadSnow = 2,
    Dirt = 3,
    Snow = 4,
    Grass = 5,
    RoadDirt = 6,
    Invis = 7,
    Ice = 8,
    Metal = 9,
    Rubber = 10,
    RumbleStripe = 11,
    Plastic = 12,
    Glass = 13,
    Wood = 14,
    Soft = 15,
    RoadSmooth = 16,
    RoadCoarse = 17,
    Gravel = 18,
    Concrete = 19,
}

impl Substance {
    pub fn from_id(id: u32) -> Option<Substance> {
        use Substance::*;
        Some(match id {
            0 => Static,
            1 => Road,
            2 => RoadSnow,
            3 => Dirt,
            4 => Snow,
            5 => Grass,
            6 => RoadDirt,
            7 => Invis,
            8 => Ice,
            9 => Metal,
            10 => Rubber,
            11 => RumbleStripe,
            12 => Plastic,
            13 => Glass,
            14 => Wood,
            15 => Soft,
            16 => RoadSmooth,
            17 => RoadCoarse,
            18 => Gravel,
            19 => Concrete,
            _ => return None,
        })
    }
}

/// Rolling resistance ratio of `road`, the reference of section 4.
pub const CRR_ROAD: f32 = 0.02;

/// Section 1: `(static [along, across], kinetic [along, across], pt_crr)` of a substance, before any factor.
pub fn substance_values(s: Substance) -> ([f32; 2], [f32; 2], f32) {
    use Substance::*;
    const STAT: [f32; 2] = [0.9, 0.85];
    const KIN: [f32; 2] = [0.75, 0.79];
    match s {
        RumbleStripe => (STAT, KIN, 0.06),
        RoadDirt => ([0.65; 2], [0.55; 2], 0.05),
        Dirt => ([0.55; 2], [0.45; 2], 0.05),
        Gravel => ([0.55; 2], [0.45; 2], 0.15),
        Grass => ([0.5; 2], [0.4; 2], 0.15),
        RoadSnow => ([0.2; 2], [0.15; 2], 0.025),
        Snow => ([0.2; 2], [0.15; 2], 0.037),
        Ice => ([0.1; 2], [0.07; 2], 0.008),
        // Road, smooth, coarse and concrete road, and every substance without friction lines, keep the defaults.
        _ => (STAT, KIN, CRR_ROAD),
    }
}

/// Section 3: per wheel and frame, `f = W * grip_factor` times each substance value.
pub fn friction_for(s: Substance, weather: f32, grip_factor: f32) -> Friction {
    let (stat, kin, _) = substance_values(s);
    let f = weather * grip_factor;
    Friction { kinetic: [kin[0] * f, kin[1] * f], stat: [stat[0] * f, stat[1] * f] }
}

/// Section 3: the wheel's rolling resistance ratio moves 20 % of the way to the substance's value each frame.
pub fn smooth_crr(current: f32, s: Substance) -> f32 {
    let (_, _, target) = substance_values(s);
    current + 0.2 * (target - current)
}

/// Round 4 section 2: weather grip factor `W`. `wet` 0..1, `speed` m/s (sign ignored), `wet_grip` the mean of the tires,
/// `tire_state` the sum of the two tire-state means (clamped to 0..1 here).
pub fn weather_grip(wet: f32, speed: f32, wet_grip: f32, tire_state: f32) -> f32 {
    let kappa = 0.5 - 0.4 * ((wet_grip - 0.6) / 0.7).clamp(0.0, 1.0);
    let x = tire_state.clamp(0.0, 1.0);
    let a = kappa * wet;
    let b = x * wet * speed.abs() * 3.6;
    (1.0 - 0.01 * b - (1.5 * a - 0.015 * a * b)).clamp(0.1, 1.0)
}

/// Round 4 section 4: tire coefficient `C_t` from the mean `roll_resistance` of the vehicle's tires (`None`: no tires).
pub fn rolling_coefficient(mean_roll_resistance: Option<f32>) -> f32 {
    match mean_roll_resistance {
        Some(r) => (0.001 * r).clamp(0.001, 0.02),
        None => 1.0,
    }
}

/// Round 4 section 4: rolling resistance torque `T_rr` of one wheel. `crr_ref` is `pt_crr` of `road`.
pub fn rolling_torque(omega: f32, load: f32, crr: f32, crr_ref: f32, c_t: f32, radius: f32, contact: bool) -> f32 {
    if !contact || omega == 0.0 {
        return 0.0;
    }
    omega.signum() * (100.0 * omega.abs()).min(1.0) * c_t * (crr / crr_ref) * load * radius
}

/// Section B: the combined slip ratio `q` from the two slip speeds and the four coefficients.
pub fn slip_ratio_q(s_x: f32, s_y: f32, fr: &Friction) -> f32 {
    let [ax, ay] = fr.kinetic;
    let [cx, cy] = fr.stat;
    let (sx, sy) = (s_x.abs(), s_y.abs());
    let n = ((ay * ay * sy).powi(2) + (ax * ax * sx).powi(2)).sqrt();
    let (over_x, over_y) = (sx > 0.001, sy > 0.001);
    match (over_x, over_y) {
        (false, false) => 0.0,
        (true, false) => n / ((cx - ax) * (-sx / 4.0).exp() + ax),
        (false, true) => n / ((cy - ay) * (-sy / 4.0).exp() + ay),
        (true, true) => {
            let k = n / ((ay * sy).powi(2) + (ax * sx).powi(2)).sqrt();
            let m = ((cy * cy * sy).powi(2) + (cx * cx * sx).powi(2)).sqrt() / ((cy * sy).powi(2) + (cx * sx).powi(2)).sqrt();
            n / ((m - k) * (-(sx * sx + sy * sy).sqrt() / 4.0).exp() + k)
        }
    }
}

/// Section 4.1 / D2: steady sliding force over load along one axis, `mu_k + (mu_s - mu_k) exp(-|s|/4) + c |s|`.
pub fn steady_slide_force_ratio(slip: f32, mu_k: f32, mu_s: f32, weather: f32) -> f32 {
    let s = slip.abs();
    mu_k + (mu_s - mu_k) * (-s / 4.0).exp() + C_VISC * weather * s
}

/// Input of one longitudinal wheel sub-step (undriven wheel; D1).
#[derive(Clone, Copy, Debug)]
pub struct LongInput {
    /// Wheel speed at step entry, rad/s.
    pub omega: f32,
    /// Longitudinal bristle deflection at entry, m.
    pub z: f32,
    /// Contact velocity along the wheel, m/s.
    pub v: f32,
    /// Normal load, N.
    pub load: f32,
    /// Brake torque magnitude, N m (opposes wheel speed).
    pub brake: f32,
    /// Combined slip ratio `q` of the step (from the slip at entry).
    pub q: f32,
    /// Kinetic coefficient along the wheel.
    pub mu_k: f32,
    /// Longitudinal bristle stiffness per metre (`K_X` times the vehicle's stiffness factor).
    pub k_x: f32,
    pub radius: f32,
    pub inertia: f32,
    /// Rolling resistance torque magnitude, N m (opposes wheel speed).
    pub roll_torque: f32,
    /// Weather factor `W` on the viscous term.
    pub weather: f32,
    /// Sub-step length, seconds.
    pub h: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LongOutput {
    pub omega: f32,
    pub z: f32,
    /// Force on the chassis along the wheel's x axis, N.
    pub force: f32,
}

/// Lateral pair of the surface (kinetic, static), used by the zero-crossing latch preset (section 1 exception).
#[derive(Clone, Copy, Debug)]
pub struct LatchPreset {
    pub kinetic_y: f32,
    pub static_y: f32,
    /// Sine of the body's pitch, positive nose-up (Round 8 section 2; live check OTIRE4-PITCH queued).
    pub sin_pitch: f32,
    /// Driven wheel (player context): `(V, B)`, two vehicle values not yet named: `A = max(0, -0.05 V)`, `B` the smoothed scalar.
    pub driven: Option<(f32, f32)>,
}

/// Round 8 section 2: bristle preset below 1 m/s. Undriven: `sin / k` when `|sin| > 0.05`, else 0. Driven:
/// `(c sin + B A) / k` when `|sin| > 0.05` or `c > 1.2`, else 0, with `c = 2 B + 1`.
pub fn low_speed_preset(sin_pitch: f32, driven: Option<(f32, f32)>, k_x: f32) -> f32 {
    match driven {
        None => if sin_pitch.abs() > 0.05 { sin_pitch / k_x } else { 0.0 },
        Some((v, b)) => {
            let a = (-0.05 * v).max(0.0);
            let c = 2.0 * b + 1.0;
            if sin_pitch.abs() > 0.05 || c > 1.2 { (c * sin_pitch + b * a) / k_x } else { 0.0 }
        }
    }
}

/// Zero-crossing latch timer (Round 8 section 2): armed while the timer is negative; a use sets it to 0.2 s; it counts
/// down by the sub-step while not negative. No hysteresis, and no band on the 1 m/s switch.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ZeroCrossLatch {
    timer: f32,
}

impl ZeroCrossLatch {
    pub fn new() -> Self {
        ZeroCrossLatch { timer: -1.0 }
    }
    pub fn armed(&self) -> bool {
        self.timer < 0.0
    }
    pub fn used(&mut self) {
        self.timer = 0.2;
    }
    pub fn tick(&mut self, h: f32) {
        if self.timer >= 0.0 {
            self.timer -= h;
        }
    }
}

impl Default for ZeroCrossLatch {
    fn default() -> Self {
        Self::new()
    }
}

fn sgn(x: f32) -> f32 {
    if x > 0.0 {
        1.0
    } else if x < 0.0 {
        -1.0
    } else {
        0.0
    }
}

/// D1 and Update 9 item 1: one implicit sub-step of wheel speed `omega` and bristle `z`.
///
/// `z' = (z + h s') / (1 + h k q / mu_k^2)` with the slip after the step `s' = v + r omega'`; the wheel takes
/// `I (omega' - omega) / h = -r N (k z' + d (z' - z) / h + c W s') - brake sgn(omega) - roll sgn(omega)`; the force on the
/// chassis is `-N (k z' + d (z' - z) + c W s')`.
///
/// Brake (OTIRE-2, answered, D1 `[code]`): with `|omega| >= 0.01` rad/s at step entry the brake is explicit,
/// `brake * sign(omega)`, with no clamp, so the wheel may cross zero; below 0.01 (zero included) it is implicit,
/// `100 * brake * omega'`, which always opposes the new wheel speed.
///
/// `latch` is `Some` when the zero-crossing latch timer has run out: a step that crosses zero then ends with wheel speed 0
/// and the bristle preset. Along speed 1 m/s or more (section 1, D1): zero without brake torque, else
/// `sign(v) ((c_y - a_y) exp(-|v|/4) + a_y) / k` with the lateral pair. Under 1 m/s, undriven wheel (Round 6 section 1): brake
/// torque does not enter; `z = sin(pitch) / k` when `|sin(pitch)| > 0.05`, else 0. The force then has no damping term. The
/// caller re-arms the latch 0.2 s after each use.
pub fn longitudinal_step(i: &LongInput, latch: Option<LatchPreset>) -> LongOutput {
    let a = 1.0 / (1.0 + i.h * i.k_x * i.q / (i.mu_k * i.mu_k));
    let a0 = a * i.z + a * i.h * i.v;
    let a1 = a * i.h * i.radius;
    let cw = C_VISC * i.weather;
    let t0 = (i.k_x + D_X / i.h) * a0 - D_X * i.z / i.h + cw * i.v;
    let t1 = (i.k_x + D_X / i.h) * a1 + cw * i.radius;
    let ih = i.inertia / i.h;
    let slow = i.omega.abs() < 0.01;
    let denom = ih + i.radius * i.load * t1 + if slow { 100.0 * i.brake } else { 0.0 };
    let drag = if slow { i.roll_torque * sgn(i.omega) } else { (i.brake + i.roll_torque) * sgn(i.omega) };
    let omega = (ih * i.omega - i.radius * i.load * t0 - drag) / denom;
    let sg0 = sgn(i.omega);
    // The latch tests the unclamped new wheel speed: a strict sign change, so a wheel at rest never latches.
    let crossed = i.omega * omega < 0.0;
    if let Some(p) = latch {
        if sg0 != 0.0 && crossed {
            let z = if i.v.abs() < 1.0 {
                low_speed_preset(p.sin_pitch, p.driven, i.k_x)
            } else if i.brake <= 0.0 {
                0.0
            } else { sgn(i.v) * ((p.static_y - p.kinetic_y) * (-i.v.abs() / 4.0).exp() + p.kinetic_y) / i.k_x };
            return LongOutput { omega: 0.0, z, force: -i.load * (i.k_x * z + cw * i.v) };
        }
    }
    let z = a0 + a1 * omega;
    let s = i.v + i.radius * omega;
    LongOutput { omega, z, force: -i.load * (i.k_x * z + D_X * (z - i.z) + cw * s) }
}

/// D3 step 1: lateral bristle after the step.
pub fn lateral_deflection(z: f32, v_y: f32, q: f32, h: f32, mu_k_y: f32) -> f32 {
    (z + h * v_y) / (1.0 + h * K_Y * q / (mu_k_y * mu_k_y))
}

/// D3 step 2: wheels with an even index form one side, odd the other; on a side with two or more wheels each deflection
/// moves 25 % toward that side's mean. `touching` limits the wheels that count; `mask` (Round 5) is a bit set of wheel
/// indices in the group (wheels on axles whose `steerable_axle` is false, wheel `i` on axle `i/2`); 0 = all wheels.
pub fn side_average(z: &mut [f32], touching: &[bool], mask: u32) {
    let in_group = |i: usize| touching[i] && (mask == 0 || (mask >> i) & 1 == 1);
    for parity in 0..2 {
        let (mut sum, mut n) = (0.0f32, 0.0f32);
        for (i, v) in z.iter().enumerate() {
            if i % 2 == parity && in_group(i) {
                sum += v;
                n += 1.0;
            }
        }
        if n >= 2.0 {
            let mean = sum / n;
            for (i, v) in z.iter_mut().enumerate() {
                if i % 2 == parity && in_group(i) {
                    *v += 0.25 * (mean - *v);
                }
            }
        }
    }
}

/// D3 step 3: stiffness multiplier beyond 2 mm of deflection.
pub fn lateral_stiffness_factor(z_new: f32) -> f32 {
    if z_new.abs() > 0.002 { 1.5 } else { 1.0 }
}

/// D3 step 3: lateral force on the chassis. `scale` is `lateral_scale(..)`.
pub fn lateral_force(load: f32, z_old: f32, z_new: f32, v_y: f32, weather: f32, scale: f32) -> f32 {
    -load * (K_Y * z_new * lateral_stiffness_factor(z_new) + D_Y * (z_new - z_old) + C_VISC * weather * v_y) * scale
}

/// D3 step 3: 2.5 when the chassis type value is 3 and the vehicle has fewer than 3 wheels. There is no zero for vehicles
/// with more than 7 wheels: that branch is guarded by a build-variant gate that is closed in the shipped game, so it never runs
/// in stock (D3 item 3, Round 8 section 1; table `ocv-tire4-nw`). No wheel count may change `F_y` beyond the 2.5 rule.
pub fn lateral_scale(chassis_type: u32, wheels: usize) -> f32 {
    if chassis_type == 3 && wheels < 3 { 2.5 } else { 1.0 }
}

/// D3 step 4: a wheel without ground contact relaxes its lateral bristle.
pub fn lateral_relax_in_air(z: f32) -> f32 {
    z * 0.1
}

/// Round 4 section 6: ratio of wheel to ground speed used by ABS and the lock tests; 1 when `|v| <= 0.5`.
pub fn wheel_ground_ratio(v_along: f32, omega: f32, radius: f32) -> f32 {
    if v_along.abs() <= 0.5 { 1.0 } else { -omega / (v_along / radius) }
}

/// Round 4 section 5: aligning torque from contact velocity `(across, along)` and the lateral force.
pub fn align_torque(across: f32, along: f32, lateral_force: f32, contact: bool) -> f32 {
    if !contact || across.abs() <= 0.0001 || along.abs() <= 0.0001 {
        return 0.0;
    }
    let alpha = if along.abs() <= 0.01 { 0.0 } else { (-across / along).atan() };
    0.1 * lateral_force * (-18.0 * alpha * alpha).exp()
}

/// Round 4 section 7: fade of the forces a wheel applies to the body from the tilt `theta` (degrees) of its up axis.
pub fn tilt_fade(theta_deg: f32) -> f32 {
    if theta_deg <= 70.0 { 1.0 } else { (1.0 - (theta_deg - 70.0) / 15.0).clamp(0.0, 1.0) }
}

/// Tilt in degrees of a unit orientation `(w, x, y, z)` against world up (+y).
pub fn tilt_degrees(w: f32, x: f32, _y: f32, z: f32) -> f32 {
    let _ = w;
    (1.0 - 2.0 * (x * x + z * z)).clamp(-1.0, 1.0).acos().to_degrees()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rows(text: &'static str) -> Vec<std::collections::HashMap<&'static str, f32>> {
        let mut lines = text.lines();
        let head: Vec<&str> = lines.next().unwrap().split('\t').collect();
        lines.filter(|l| !l.is_empty()).map(|l| head.iter().copied().zip(l.split('\t').map(|v| v.parse::<f32>().unwrap())).collect()).collect()
    }

    fn close(a: f32, b: f32, abs: f32, rel: f32) -> bool {
        (a - b).abs() <= abs.max(rel * b.abs())
    }

    const Q: &str = include_str!("../tests/data/tire_slip/tireslip-q.tsv");
    const LAT: &str = include_str!("../tests/data/tire_slip/tireslip-lat.tsv");
    const LONG_I16: &str = include_str!("../tests/data/tire_slip/ocv-tireslip-long-I16.tsv");
    const LONG_I12: &str = include_str!("../tests/data/tire_slip/ocv-tireslip-long-I12.tsv");
    const LONG_I10: &str = include_str!("../tests/data/tire_slip/ocv-tireslip-long-I10.tsv");
    const LONG_I8: &str = include_str!("../tests/data/tire_slip/ocv-tireslip-long-I8.tsv");
    const LONG_I6: &str = include_str!("../tests/data/tire_slip/ocv-tireslip-long-I6.tsv");
    const LONG_I4: &str = include_str!("../tests/data/tire_slip/ocv-tireslip-long-I4.tsv");
    const LONG_I3: &str = include_str!("../tests/data/tire_slip/ocv-tireslip-long-I3.tsv");
    const LONG_I2: &str = include_str!("../tests/data/tire_slip/ocv-tireslip-long-I2.tsv");
    const TIRE4_DRV: &str = include_str!("../tests/data/tire_slip/ocv-tire4-drv.tsv");
    const TIRE4_NW: &str = include_str!("../tests/data/tire_slip/ocv-tire4-nw.tsv");
    const LATCH_THRESHOLD: &str = include_str!("../tests/data/tire_slip/latch-threshold.tsv");
    const LATCH_LOW: &str = include_str!("../tests/data/tire_slip/ocv-slip-latchlow2.tsv");
    const LATCH: &str = include_str!("../tests/data/tire_slip/tireslip-long-latch.tsv");
    const STEADY: &str = include_str!("../tests/data/tire_slip/tireslip-long-steady.tsv");
    const LONG1: &str = include_str!("../tests/data/tire_slip/tireslip-long1.tsv");
    const ALIGN: &str = include_str!("../tests/data/tire_slip/tire-align.tsv");
    const RHO: &str = include_str!("../tests/data/tire_slip/tire-rho.tsv");
    const ROLL: &str = include_str!("../tests/data/tire_slip/tire-rollres.tsv");
    const ROLL_W900: &str = include_str!("../tests/data/tire_slip/tire-w900-roll.tsv");
    const SURFACE: &str = include_str!("../tests/data/tire_slip/tire-surface.tsv");
    const TILT: &str = include_str!("../tests/data/tire_slip/tire-tilt.tsv");
    const WEATHER: &str = include_str!("../tests/data/tire_slip/tire-weather.tsv");

    // truck-physics-complete 5.2, 5.3, 5.5
    #[test]
    fn s_b_combined_slip_ratio_all_oracle_rows() {
        // truck-physics-complete 5.1
        let t = rows(Q);
        assert_eq!(t.len(), 113);
        for r in &t {
            let fr = Friction { kinetic: [r["muk_x"], r["muk_y"]], stat: [r["mus_x"], r["mus_y"]] };
            let q = slip_ratio_q(r["vlong"] + r["r"] * r["w"], r["vlat"], &fr);
            assert!(close(q, r["q"], 1.2e-5, 2e-6), "{r:?} gave {q}");
        }
    }

    #[test]
    fn s1_surface_values_and_s3_grip_product_all_oracle_rows() {
        let t = rows(SURFACE);
        assert_eq!(t.len(), 82);
        for r in &t {
            let s = Substance::from_id(r["sid"] as u32).unwrap();
            let fr = friction_for(s, r["W"], r["grip"]);
            assert!(close(fr.kinetic[0], r["kx"], 1e-6, 1e-6) && close(fr.kinetic[1], r["ky"], 1e-6, 1e-6), "{r:?}");
            assert!(close(fr.stat[0], r["sx"], 1e-6, 1e-6) && close(fr.stat[1], r["sy"], 1e-6, 1e-6), "{r:?}");
            assert!(close(smooth_crr(r["crr0"], s), r["crr"], 1e-6, 1e-6), "{r:?}");
            // The second wheel of the row has the same weather and grip factor.
            let s2 = Substance::from_id(r["sid2"] as u32).unwrap();
            assert!(close(friction_for(s2, r["W"], r["grip"]).kinetic[0], r["kx_w1"], 1e-6, 1e-6), "{r:?}");
            assert!(close(smooth_crr(r["crr0"], s2), r["crr_w1"], 1e-6, 1e-6), "{r:?}");
        }
    }

    #[test]
    fn s3_substance_table_values() {
        let (s, k, c) = substance_values(Substance::Ice);
        assert_eq!((s, k, c), ([0.1, 0.1], [0.07, 0.07], 0.008));
        assert_eq!(substance_values(Substance::Concrete).2, 0.02);
        assert_eq!(substance_values(Substance::RumbleStripe).2, 0.06);
        assert_eq!(Substance::from_id(20), None);
    }

    #[test]
    fn s3_weather_grip_all_oracle_rows() {
        let t = rows(WEATHER);
        assert_eq!(t.len(), 288);
        for r in &t {
            let w = weather_grip(r["wet"], r["spd"], r["wg"], r["xa"] + r["xb"]);
            assert!(close(w, r["W"], 1e-6, 1e-6), "{r:?} gave {w}");
        }
    }

    #[test]
    fn s4_rolling_resistance_all_oracle_rows() {
        // truck-physics-complete TP13, 1.5, 8.2, 5, 8
        for text in [ROLL, ROLL_W900] {
            for r in &rows(text) {
                assert!(close(rolling_coefficient(Some(r["rr"])), r["Ct"], 1e-6, 1e-5), "{r:?}");
                let t = rolling_torque(r["w"], r["N"], r["crr"], r["ref"], r["Ct"], r["rad"], r["contact"] != 0.0);
                assert!(close(t, r["Trr"], 1e-3, 1e-5), "{r:?} gave {t}");
            }
        }
        assert_eq!(rolling_coefficient(None), 1.0);
    }

    #[test]
    fn s5_aligning_torque_all_oracle_rows() {
        // truck-physics-complete TP12
        let t = rows(ALIGN);
        assert_eq!(t.len(), 158);
        for r in &t {
            let m = align_torque(r["vx"], r["vz"], r["F"], r["contact"] != 0.0);
            assert!(close(m, r["Mz"], 1e-3, 1e-5), "{r:?} gave {m}");
        }
    }

    #[test]
    fn s6_wheel_ground_ratio_all_oracle_rows() {
        let t = rows(RHO);
        assert_eq!(t.len(), 84);
        for r in &t {
            let rho = wheel_ground_ratio(r["v"], r["w"], r["r1"]);
            assert!(close(rho, r["rho"], 1e-4, 1e-5), "{r:?} gave {rho}");
        }
    }

    #[test]
    fn s7_tilt_fade_all_oracle_rows() {
        let t = rows(TILT);
        assert_eq!(t.len(), 36);
        for r in &t {
            // Quaternion (w, x, y, z); y is up, so axis 2 turns about up.
            let theta = tilt_degrees(r["a"], r["b"], r["c"], r["d"]);
            assert!(close(tilt_fade(theta), r["fade"], 2e-4, 0.0), "{r:?} theta {theta}");
        }
    }

    #[test]
    fn s_d2_steady_slide_curve_rows() {
        // truck-physics-complete TP20
        // D2 table (4 digits): F_x / N at steady slip.
        for (s, want) in [(0.01, 0.9006), (0.1, 0.9063), (0.5, 0.9324), (1.0, 0.9668), (2.0, 1.0410), (4.0, 1.2052), (6.5, 1.4295), (10.0, 1.7623), (20.0, 2.7510)] {
            let f = steady_slide_force_ratio(s, 0.75, 0.9, 1.0);
            assert!((f - want).abs() < 1.5e-4, "slip {s}: {f} against {want}");
        }
    }

    fn long_input(r: &std::collections::HashMap<&str, f32>) -> LongInput {
        LongInput {
            omega: r["om0"],
            z: r["z0"],
            v: r["v"],
            load: r["N"],
            brake: r["Tb"],
            q: r["q"],
            mu_k: r["ak"],
            k_x: r["k"],
            radius: r["r"],
            inertia: r["I"],
            roll_torque: r["rr"],
            weather: r["W"],
            h: r["h"],
        }
    }

    #[test]
    fn s_d1_single_recorded_row_and_steady_rows() {
        // truck-physics-complete 5.4
        for text in [LONG1, STEADY] {
            for r in &rows(text) {
                let o = longitudinal_step(&long_input(r), None);
                assert!(close(o.force, r["Fx"], 0.002 * r["N"], 0.0), "{r:?} gave {o:?}");
                assert!(close(o.z, r["z1"], 2e-6, 0.0), "{r:?} gave {o:?}");
            }
        }
    }

    /// OTIRE-2 answered: the eight inertia tables (2 to 16 kg m^2, 6,538 rows each, 52,304 in all) match within 0.1 %,
    /// with the brake ramp and no clamp (15 rows per table cross zero).
    #[test]
    fn s_d1_ocv_inertia_tables_all_rows() {
        let mut total = 0;
        for text in [LONG_I2, LONG_I3, LONG_I4, LONG_I6, LONG_I8, LONG_I10, LONG_I12, LONG_I16] {
            let t = rows(text);
            assert_eq!(t.len(), 6538);
            for r in &t {
                let o = longitudinal_step(&long_input(r), None);
                assert!(close(o.force, r["Fx"], 1e-3 * 0.01 * r["N"], 1e-3), "{r:?} gave {o:?}");
                assert!(close(o.z, r["z1"], 1e-6, 1e-3), "{r:?} gave {o:?}");
                assert!(close(o.omega, r["om1"], 1e-4, 1e-3), "{r:?} gave {o:?}");
                total += 1;
            }
        }
        assert_eq!(total, 52_304);
    }

    #[test]
    fn s_d1_zero_crossing_latch_rows() {
        let t = rows(LATCH);
        assert_eq!(t.len(), 18);
        for r in &t {
            let p = LatchPreset { kinetic_y: r["ay"], static_y: r["cy"], sin_pitch: 0.0, driven: None };
            let o = longitudinal_step(&long_input(r), Some(p));
            assert_eq!(o.omega, r["om1"], "{r:?}");
            assert!(close(o.z, r["z1"], 1e-6, 0.0), "{r:?} gave {o:?}");
            assert!(close(o.force, r["Fx"], 1.0, 1e-4), "{r:?} gave {o:?}");
        }
    }

    #[test]
    fn s_d3_lateral_step_all_oracle_rows() {
        let t = rows(LAT);
        assert_eq!(t.len(), 18);
        for r in &t {
            let n = r["nw"] as usize;
            let ctype = r["ctype"] as u32;
            // Wheels 0 and 1 carry the logged speeds; extra wheels repeat wheel 0 (rows 105 and 106).
            let mut v = vec![r["vy"]; n];
            v[1] = r["vy2"];
            let mut z_old = vec![r["zo"]; n];
            z_old[1] = r["zo"];
            let mut z: Vec<f32> = (0..n).map(|i| lateral_deflection(z_old[i], v[i], r["q"], r["h"], r["ay"])).collect();
            side_average(&mut z, &vec![true; n], r["mask"] as u32);
            for (i, (col_z, col_f)) in [("z0new", "Fy0"), ("z1new", "Fy1")].into_iter().enumerate() {
                let f = lateral_force(r["N"], z_old[i], z[i], v[i], r["W"], lateral_scale(ctype, n));
                assert!(close(z[i], r[col_z], 1e-6, 1e-5), "{r:?} wheel {i}: z {}", z[i]);
                assert!(close(f, r[col_f], 1.0, 2e-5), "{r:?} wheel {i}: force {f}");
            }
        }
    }

    #[test]
    fn s_d3_steady_side_slide_grips_1_28_times_load() {
        // Steady side slip of 0.01 m/s: |z| settles above 2 mm, the 1.5 stiffness applies: 1.28, not 0.85.
        let fr = Friction { kinetic: [0.75, 0.79], stat: [0.9, 0.85] };
        let q = slip_ratio_q(0.0, 0.01, &fr);
        let mut z = 0.0034;
        for _ in 0..200 {
            z = lateral_deflection(z, 0.01, q, H, 0.79);
        }
        let f = lateral_force(1.0, z, z, 0.01, 1.0, 1.0);
        assert!((f + 1.2758).abs() < 0.01, "{f}");
    }

    #[test]
    fn s_d3_air_relaxes_lateral_bristle() {
        assert!((lateral_relax_in_air(0.01) - 0.001).abs() < 1e-9);
    }

    /// Round 8 section 2 (OTIRE-1): 65 rows, nose-up positive, undriven and driven forms (rows of the second context flag,
    /// which the spec leaves unbuilt, are not in the table).
    #[test]
    fn s_r8_2_latch_preset_below_1_ms_pitch_and_driven_rows() {
        let t = rows(TIRE4_DRV);
        assert_eq!(t.len(), 65);
        for r in &t {
            // Slots (w, x, y, z) = (qx, qy, qz, qw); pitch about the lateral axis: sin(pitch) = 2 w x.
            let sin_pitch = 2.0 * r["qx"] * r["qy"];
            let driven = if r["drv"] == 1.0 { Some((r["xv"], r["kk"])) } else { None };
            let p = LatchPreset { kinetic_y: r["ay"], static_y: r["cy"], sin_pitch, driven };
            let o = longitudinal_step(&long_input(r), Some(p));
            assert_eq!(o.omega, 0.0, "{r:?}");
            assert!(close(o.z, r["z1"], 2e-7, 1e-4), "{r:?} gave {o:?}");
            assert!(close(o.force, r["Fx"], 0.5, 1e-4), "{r:?} gave {o:?}");
        }
    }

    #[test]
    fn s_r8_2_latch_timer_arms_below_zero_and_rearms_after_0_2_s() {
        let mut l = ZeroCrossLatch::new();
        assert!(l.armed());
        l.used();
        assert!(!l.armed());
        let mut steps = 0;
        while !l.armed() {
            l.tick(H);
            steps += 1;
        }
        // 36 sub-steps bring the 0.2 s timer to about 0 (not yet negative); in f32 the 37th makes it negative.
        assert_eq!(steps, 37);
    }

    /// Round 8 section 1 (OTIRE-3): no wheel count changes `F_y` (rows of the live build).
    #[test]
    fn s_r8_1_no_zero_force_for_many_wheels() {
        let t = rows(TIRE4_NW);
        assert!(!t.is_empty());
        for r in &t {
            let n = r["nw"] as usize;
            let z = lateral_deflection(r["zo"], r["vy"], r["q"], r["h"], r["ay"]);
            let f = lateral_force(r["N"], r["zo"], z, r["vy"], r["W"], lateral_scale(r["ctype"] as u32, n));
            assert!(close(f, r["Fy0"], 1.0, 2e-5) && r["Fy0"] != 0.0, "{r:?} gave {f}");
        }
    }

    /// Round 6 section 1, Round 8 section 2: the preset below 1 m/s is 0 when `|sin(pitch)| <= 0.05`. Rows rotate by 2.5 to 2.9
    /// degrees (`|sin|` 0.0436 to 0.0506). Sign-free check, no sign convention needed: 2.85 degrees gives 0, 2.87 gives `|sin| / k`.
    #[test]
    fn s_r6_1_latch_threshold_2_85_against_2_87_degrees_magnitude() {
        let t = rows(LATCH_THRESHOLD);
        assert_eq!(t.len(), 8);
        for r in &t {
            let sin_abs = 2.0 * (r["qz"] * r["qw"]).abs();
            let p = LatchPreset { kinetic_y: r["ay"], static_y: r["cy"], sin_pitch: sin_abs, driven: None };
            let o = longitudinal_step(&long_input(r), Some(p));
            assert_eq!(o.omega, 0.0, "{r:?}");
            assert!(close(o.z.abs(), r["z1"].abs(), 1e-9, 1e-5), "{r:?} gave {o:?}");
            assert_eq!(o.z != 0.0, r["row"].abs() >= 2.87, "threshold edge: {r:?} gave {o:?}");
        }
    }

    /// Round 6 section 1 (`ocv-slip-latchlow2`, 24 rows): the oracle's quaternion slots are (w, x, y, z), although the case labels
    /// them (x, y, z, w); so `qz` is the y slot, `qw` the z slot, w = x = 0, and `sin(pitch) = 2 (w x - y z) = -2 qz qw`, the
    /// same formula as Round 8 section 2. Only the degrees label has the opposite sign. Threshold `|sin| > 0.05`: 2.5 and 2.85
    /// degrees give 0. All 24 rows run: `k_x` is data (section 1: the stiffness factor of `physics.sii` times 247), so rows at 247 and 200 take it as an input.
    #[test]
    fn s_r6_1_latch_threshold_rows_signed() {
        let t = rows(LATCH_LOW);
        assert_eq!(t.len(), 24);
        let mut run = 0;
        for r in &t {
            let p = LatchPreset { kinetic_y: r["ay"], static_y: r["cy"], sin_pitch: -2.0 * r["qz"] * r["qw"], driven: None };
            let o = longitudinal_step(&long_input(r), Some(p));
            assert_eq!(o.omega, 0.0, "{r:?}");
            assert!(close(o.z, r["z1"], 1e-9, 1e-5), "{r:?} gave {o:?}");
            assert!(close(o.force, r["Fx"], 1.0, 1e-4), "{r:?} gave {o:?}");
            run += 1;
        }
        assert_eq!(run, 24);
    }
}
