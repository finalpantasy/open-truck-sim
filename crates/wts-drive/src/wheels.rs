//! Wheels, shared by the truck and the trailer: the suspension force and the
//! Parity: truck-physics-complete 5.7, 6.3.
//! spin-and-bristle tire state of each wheel (spec sections 5 and 6), the
//! ABS gates (5.7), and the body corners against the ground (ours).
//!
//! A wheel is not a body. Its vehicle hands in a [`Pose`] (the body's state at
//! the start of the sub-step) and gets forces back in a [`Forces`] sum.

use rapier3d::math::{Rotation as Quat, Vector as Vec3};

use crate::brake_torque;
use crate::collision::CollisionView;
use crate::phys_rules;
use crate::state::MAX_WHEELS;
use crate::tire_slip;
use crate::translated::{self, LateralConsts, LateralWheel};

/// Length of a step, microseconds (2.1).
pub const STEP_US: i64 = 16_666;
/// Vehicle sub-steps per step (2.3).
pub const SUBSTEPS: u32 = 3;
pub(crate) const DT: f32 = STEP_US as f32 * 1e-6;
pub(crate) const H: f32 = DT / SUBSTEPS as f32;
pub(crate) const G: f32 = 9.81;
pub(crate) const RPM: f32 = 30.0 / std::f32::consts::PI;
/// The suspension probe starts this far above the wheel centre at full compression.
const RAY_HEAD: f32 = 0.5;

/// The spring curve of 6.1: 21 samples from 0 to 1, linear between them.
pub(crate) const SPRING_CURVE: [f32; 21] =
    [0.0, 0.05, 0.10, 0.15, 0.20, 0.251, 0.303, 0.361, 0.413, 0.464, 0.523, 0.592, 0.643, 0.696, 0.748, 0.821, 0.896, 0.962, 1.027, 1.593, 2.159];

pub(crate) fn spring_curve(x: f32) -> f32 {
    let a = x.abs();
    let c = if a > 0.999 {
        2.159 * a
    } else {
        let t = a * 20.0;
        let i = (t as usize).min(19);
        SPRING_CURVE[i] + (SPRING_CURVE[i + 1] - SPRING_CURVE[i]) * (t - i as f32)
    };
    // Strictly beyond 0.999 the steep line, negated only for x < 0 (6.1 [code], translated stock function).
    if x < 0.0 { -c } else { c }
}

pub(crate) fn approach(v: f32, target: f32, step: f32) -> f32 {
    if (target - v).abs() <= step { target } else { v + step.copysign(target - v) }
}

/// Sign with zero for zero.
pub(crate) fn sign(v: f32) -> f32 {
    if v > 0.0 {
        1.0
    } else if v < 0.0 {
        -1.0
    } else {
        0.0
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Wheel {
    // Fixed.
    /// Wheel centre at kerb weight, chassis frame ("mount" in the spec; that
    /// it is this point is our reading of 5.3 and 6.4).
    pub mount: Vec3,
    pub radius: f32,
    /// Tire radius as the data gives it: the ABS gate's speed ratio uses this one (`brake-torque` 4.1).
    pub radius_data: f32,
    /// Free length of the spring, metres (6.2).
    pub l_free: f32,
    pub travel: f32,
    /// Spring scale `k`, newtons per unit of the curve (6.2).
    pub spring: f32,
    /// Damper coefficient, newtons per unit of compression rate (6.2).
    pub damper: f32,
    pub inertia: f32,
    /// Base brake torque of the axle times the balance factor (5.6, 5.7).
    pub brake: f32,
    pub powered: bool,
    pub steered: bool,
    pub parking: bool,
    pub right: bool,
    // State.
    pub omega: f32,
    /// Bristle deflection, metres: longitudinal (positive backward), lateral (positive right).
    pub z: [f32; 2],
    /// Spring compression as a fraction of the free length.
    pub x: f32,
    pub rates: [f32; 5],
    pub rate_at: usize,
    /// Normal load the tire sees: the spring part of the wheel force only (`mass-and-centre` 6).
    pub load: f32,
    pub contact: bool,
    /// Sub-steps since the last probe hit.
    pub air: u32,
    /// Zero-crossing latch timer, seconds (5.4).
    pub latch: f32,
    pub abs_open: bool,
    /// Brake input as this wheel's brake has it, 0..1: follows the gated pedal (`WheelInput::rise`).
    pub pressure: f32,
    /// Road-wheel angle, radians, positive right.
    pub angle: f32,
    /// Torque the tire carried in the last sub-step, |F_x * radius|, N m (the anti-slip step reads it).
    pub tire_torque: f32,
}


/// Force and torque on a body, summed over a sub-step.
pub(crate) struct Forces {
    pub force: Vec3,
    pub torque: Vec3,
    pub com: Vec3,
}

impl Forces {
    /// A force acting at a world-frame point.
    pub fn add(&mut self, f: Vec3, at: Vec3) {
        self.force += f;
        self.torque += (at - self.com).cross(f);
    }
}

/// A body's state at the start of a sub-step, in the physics frame.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Pose {
    /// World position of the physics frame's origin.
    pub frame_origin: [f64; 3],
    pub pos: Vec3,
    pub rot: Quat,
    pub linvel: Vec3,
    pub angvel: Vec3,
    /// Centre of mass.
    pub com_w: Vec3,
    pub up: Vec3,
    pub fwd: Vec3,
    pub right: Vec3,
    /// Angle between the body's up axis and the world's, degrees.
    pub tilt_deg: f32,
}

impl Pose {
    /// `com` is the centre of mass in the body's model frame.
    pub fn new(frame_origin: [f64; 3], pos: Vec3, rot: Quat, linvel: Vec3, angvel: Vec3, com: Vec3) -> Pose {
        let (up, fwd, right) = (rot * Vec3::Y, rot * Vec3::NEG_Z, rot * Vec3::X);
        Pose { frame_origin, pos, rot, linvel, angvel, com_w: pos + rot * com, up, fwd, right, tilt_deg: up.y.clamp(-1.0, 1.0).acos().to_degrees() }
    }

    /// Velocity of the body at a physics-frame point.
    pub fn vel_at(&self, p: Vec3) -> Vec3 {
        self.linvel + self.angvel.cross(p - self.com_w)
    }
}

/// Tire, damper and brake-curve constants of a vehicle's wheels.
#[derive(Debug, Clone, Copy)]
pub(crate) struct WheelConsts {
    pub stiffness: [f32; 2],
    pub damping: [f32; 2],
    pub viscous: [f32; 2],
    pub mu_k: [f32; 2],
    pub mu_s: [f32; 2],
    pub rolling: f32,
    pub crr_ratio: f32,
    pub wheel_viscous: f32,
    pub rebound: f32,
    pub high_speed: f32,
    /// Anti-roll bar of the first axle; 0 for none.
    pub sway: f32,
    /// Sub-steps a wheel may lose the ground before its bristles relax.
    pub contact_hold: u32,
    pub curve_peak: f32,
    pub curve_rpm: f32,
}

/// What the vehicle sends its wheels in a sub-step.
#[derive(Debug, Clone, Copy)]
pub(crate) struct WheelInput {
    /// Brake pedal, 0..1.
    pub pedal: f32,
    pub parking: bool,
    /// Brake fade factor (5.7): 1 for a trailer.
    pub fade: f32,
    /// Weather grip factor `W` (5.2) on the tire friction, the viscous term and the brake torque; 1 dry, and 1 for a trailer
    /// (its own setup holds `W` from when it was attached).
    pub weather: f32,
    /// Drive torque, added inertia and added viscous drag of each powered wheel (4.4).
    pub drive: (f32, f32, f32),
    /// Anti-slip brake request per wheel (5.7).
    pub extra: [f32; MAX_WHEELS],
    /// Share of the gap a wheel's brake closes in a sub-step toward a higher input; 1 for no lag.
    pub rise: f32,
}

/// ABS gates (5.7; behavior spec `brake-torque` 4.1, 4.2): one gate a wheel, evaluated once a
/// step before the sub-steps from the state the last step left. An open gate closes when the
/// wheel's speed ratio is under its threshold, a closed one opens above 0.95. The sign of the
/// yaw rate picks the side each step, with no dead band: while the body yaws to the right the
/// left wheels close under 0.4 and the right ones under 0.8, and the other way round (the side
/// is `[measured]` in one stock recording). With ABS off no gate closes.
pub(crate) fn abs_gates(wheels: &mut [Wheel], p: &Pose, enabled: bool) {
    let yaws_right = p.angvel.dot(p.up) < 0.0;
    for w in wheels {
        let at = p.pos + p.rot * w.mount - p.up * w.radius;
        let v = p.linvel + p.angvel.cross(at - p.com_w);
        let v_f = v.dot(p.fwd * w.angle.cos() + p.right * w.angle.sin());
        let rho = brake_torque::speed_ratio(w.omega, w.radius_data, v_f);
        let was_open = w.abs_open;
        // `abs_thresholds` gives (first, second) of a pair for the yaw sign; the right wheel is the second one.
        let (first, second) = brake_torque::abs_thresholds(if yaws_right { -1.0 } else { 0.0 });
        w.abs_open = brake_torque::abs_open_next(was_open, rho, if w.right { second } else { first }, enabled);
        if was_open && enabled {
            // A wheel that has locked fully has its longitudinal bristle zeroed in the step its gate closes (`tire-slip` fourth pass 1).
            if !w.abs_open && rho.abs() < 0.02 {
                w.z[0] = 0.0;
            }
        }
    }
}

/// SP-3: vertical velocity of the boost point (body up axis, see the OPEN note in `suspension`).
fn boost_vertical_velocity(p: &Pose, mount: Vec3) -> f32 {
    p.vel_at(mount).dot(p.up)
}

/// Ground probes and suspension (5.8, section 6). Returns the ground normal
/// under each wheel.
pub(crate) fn suspension(wheels: &mut [Wheel], p: &Pose, view: &CollisionView, c: &WheelConsts, acc: &mut Forces) -> [Vec3; MAX_WHEELS] {
    let n = wheels.len();
    let (pos, rot, up) = (p.pos, p.rot, p.up);
    let mut normal = [Vec3::Y; MAX_WHEELS];
    let mut spring_f = [0.0f32; MAX_WHEELS];
    let mut damper_f = [0.0f32; MAX_WHEELS];
    let mut hit_d = [1.0f32; MAX_WHEELS];
    for i in 0..n {
        let w = &mut wheels[i];
        let from = pos + rot * w.mount + up * (w.travel + RAY_HEAD);
        let from64 = [0, 1, 2].map(|k| p.frame_origin[k] + f64::from(from.to_array()[k]));
        let hit = view.cast(from64, (-up).to_array(), RAY_HEAD + w.l_free + w.radius);
        let was = w.contact;
        w.contact = false;
        if let Some(hit) = hit {
            let d = (hit.distance - RAY_HEAD - w.radius) / w.l_free;
            let x = 1.0 - d;
            w.rates[w.rate_at] = if was { (x - w.x) / H } else { 0.0 };
            w.rate_at = (w.rate_at + 1) % 5;
            w.x = x;
            w.contact = true;
            w.air = 0;
            let v_c = w.rates.iter().sum::<f32>() / 5.0;
            // Damper, 6.3.
            damper_f[i] = crate::translated::damper_force(w.damper, v_c, c.rebound, c.high_speed);
            // `S_end` 1 and `B` 0 until the ride-height factor and the road bump value are built (N8.5, RUN TP-15).
            spring_f[i] = phys_rules::spring_part(x, w.spring, 1.0, 1.0, 0.0);
            normal[i] = Vec3::from(hit.normal);
            hit_d[i] = d;
        } else {
            w.rates = [0.0; 5];
            w.x = 0.0;
            w.air = w.air.saturating_add(1);
        }
    }
    // Anti-roll bar, first axle only (6.5).
    if c.sway != 0.0 && n >= 2 && wheels[0].contact && wheels[1].contact {
        // `c.sway` is the chassis stiffness times the global factor (6.5).
        let ratio = phys_rules::anti_roll_ratio(wheels[0].x, wheels[1].x, c.sway, 1.0);
        (spring_f[0], spring_f[1]) = phys_rules::anti_roll_transfer(spring_f[0], spring_f[1], ratio);
    }
    for i in 0..n {
        let w = &mut wheels[i];
        if w.contact {
            // SP-3 (truck-physics-complete SP-3 [code]): the boost point is the wheel mount relative to the centre of mass;
            // the vertical part of its velocity gates the boost (phys_rules::bump_stop_boost). OPEN (RUN SP-3-pt): the frame
            // of stock's velocity-at-point method was not verified; the spec keeps "body-frame", so the part along the
            // body's up axis is read (equal to world y on level ground). The per-wheel offsets of the wheel-position helper
            // are not in the spec's numbers; the mount is used as given.
            let mount = pos + rot * w.mount;
            let vertical = boost_vertical_velocity(p, mount);
            // A lifted axle has its spring and damper zeroed by its owner, so the lift cut (fraction above 0.9) is 0 here.
            let f = phys_rules::wheel_force(spring_f[i], damper_f[i], hit_d[i], vertical, 0.0, p.tilt_deg);
            acc.add(normal[i] * f.body_force, mount);
            // SP-3: the tire's load is the full F (damper and boost in, tilt fade out).
            w.load = f.stored_load;
        } else {
            w.load = 0.0;
        }
    }
    normal
}

/// Brakes, tire coefficients and wheel spin with the bristles (section 5).
/// Each wheel keeps the torque its tire carried (`Wheel::tire_torque`).
pub(crate) fn tires(wheels: &mut [Wheel], p: &Pose, c: &WheelConsts, inp: &WheelInput, normal: &[Vec3; MAX_WHEELS], acc: &mut Forces) {
    let n = wheels.len();
    let (pos, rot, up, fwd, right) = (p.pos, p.rot, p.up, p.fwd, p.right);
    let (t_wheel, i_add, b_add) = inp.drive;
    let (pedal, fade) = (inp.pedal, inp.fade);
    let tire_fade = (1.0 - (p.tilt_deg - 70.0) / 15.0).clamp(0.0, 1.0);
    let [k_x, k_y] = c.stiffness;
    let [d_x, d_y] = c.damping;
    let wf = inp.weather;
    let [c_x, c_y] = c.viscous.map(|v| v * wf);
    let ([mkx, mky], [msx, msy]) = (c.mu_k.map(|m| m * wf), c.mu_s.map(|m| m * wf));
    let mut zy_new = [0.0f32; MAX_WHEELS];
    let mut slip_y = [0.0f32; MAX_WHEELS];
    let mut speed_x = [0.0f32; MAX_WHEELS];
    let mut lat = [LateralWheel::default(); MAX_WHEELS];
    for i in 0..n {
        let w = &mut wheels[i];
        let r = w.radius;
        let curve = brake_torque::curve_factor(c.curve_peak, c.curve_rpm, w.omega);
        let asked = if w.abs_open { (pedal + inp.extra[i]).clamp(0.0, 1.0) } else { 0.0 };
        w.pressure = if asked > w.pressure { w.pressure + inp.rise * (asked - w.pressure) } else { asked };
        let u_i = brake_torque::wheel_level(w.pressure, w.parking, if inp.parking { 1.0 } else { 0.0 }, inp.parking);
        let t_b = u_i * w.brake * wf * fade * curve;
        let (t_w, inertia, mut b) = if w.powered { (t_wheel, w.inertia + i_add, c.wheel_viscous + b_add) } else { (0.0, w.inertia, c.wheel_viscous) };
        let slow = w.omega.abs() < 0.01;
        if slow {
            b += 100.0 * t_b;
        }
        let t_c = if slow { 0.0 } else { t_b.copysign(w.omega) };
        // Latch timer (`tire-slip` Round 9 item 1): counts down while 0 or more; armed only when strictly negative.
        if w.latch >= 0.0 {
            w.latch -= H;
        }
        if !(w.contact && w.load > 0.0) {
            // Off the ground (5.3, 5.4).
            if w.air > c.contact_hold {
                w.z = [w.z[0] * 0.1, w.z[1] * 0.1];
            }
            let mut w_new = (w.omega + H * (t_w - t_c) / inertia) / (1.0 + H * b / inertia);
            if !w.powered && t_b == 0.0 {
                w_new = approach(w_new, 0.0, H);
            }
            if w.latch < 0.0 && w.omega * w_new < 0.0 {
                w_new = 0.0;
                w.latch = 0.2;
            }
            w.omega = w_new;
            continue;
        }
        let load = w.load;
        let (sin_a, cos_a) = w.angle.sin_cos();
        let along = fwd * cos_a + right * sin_a;
        let side = right * cos_a - fwd * sin_a;
        let at = pos + rot * w.mount - up * r;
        let v = p.vel_at(at);
        // The spec's longitudinal axis points backward: v_x = -(forward speed).
        let (v_x, v_y) = (-v.dot(along), v.dot(side));
        let s_y = v_y;
        // Combined slip ratio (`tire-slip` section B). No rolling-hold or sliding flag (Round 9 item 2).
        let q = translated::slip_q(v_x, v_y, w.omega, r, &tire_slip::Friction { kinetic: [mkx, mky], stat: [msx, msy] });
        let sigma_x = k_x * q / (mkx * mkx);
        lat[i] = LateralWheel { touching: true, slip: s_y, load, q, mu_k_y: mky, z: w.z[1] };
        slip_y[i] = s_y;
        speed_x[i] = v_x;

        // Backward Euler on (wheel speed, longitudinal deflection), 5.4.
        let t_rr = sign(w.omega) * (100.0 * w.omega.abs()).min(1.0) * c.rolling * c.crr_ratio * load * r;
        let cd = c_x + d_x;
        let a11 = 1.0 + H * (r * r * load * cd + b) / inertia;
        let a12 = H * r * load * (k_x - sigma_x * d_x) / inertia;
        let b1 = w.omega + H * (t_w - t_c - t_rr - r * load * v_x * cd) / inertia;
        let (a21, a22) = (-H * r, 1.0 + H * sigma_x);
        let b2 = w.z[0] + H * v_x;
        let det = a11 * a22 - a12 * a21;
        let mut w_new = (b1 * a22 - a12 * b2) / det;
        let mut zx_new = (a11 * b2 - a21 * b1) / det;
        // Zero-crossing latch (`tire-slip` Round 9 items 1 and 4): strict sign change, armed timer. Under 1 m/s the preset is
        // `low_speed_preset` (the driven form's V and B are not named in the spec: `tire-slip` Round 8 item 2, so the undriven
        // form runs); from 1 m/s it is 0 without brake torque, else the lateral pair. The force has no damping term then.
        let mut f_latched = None;
        if w.latch < 0.0 && w.omega * w_new < 0.0 {
            w_new = 0.0;
            w.latch = 0.2;
            zx_new = if v_x.abs() < 1.0 {
                tire_slip::low_speed_preset(fwd.y, None, k_x)
            } else if t_b <= 0.0 {
                0.0
            } else {
                sign(v_x) * ((msy - mky) * (-v_x.abs() / 4.0).exp() + mky) / k_x
            };
            f_latched = Some(-load * (k_x * zx_new + c_x * v_x));
        }
        let f_x = f_latched.unwrap_or_else(|| -load * (k_x * zx_new + d_x * (zx_new - w.z[0]) + c_x * (r * w_new + v_x)));
        w.omega = w_new;
        w.z[0] = zx_new;
        w.tire_torque = (f_x * r).abs();
        acc.add(along * (-f_x * tire_fade), at);
    }
    // Side average (`tire-slip` Round 9 item 5): group = wheels on axles with no steered wheel (wheel i on axle i/2); empty = all.
    let mut mask = 0u32;
    for i in 0..n {
        let steerable = wheels[i & !1].steered || wheels.get(i | 1).map_or(false, |w| w.steered);
        if !steerable {
            mask |= 1 << i;
        }
    }
    // Lateral bristle step of every wheel (`tire-slip` D3), with the side average above. Chassis-type factor (Round 9 item 6): the chassis
    // type is not read from the data yet, so it is type 0; weather grip on the viscous term is not wired here (1). A wheel off the
    // ground keeps the relaxation above (contact-hold timer); only touching wheels take the step's results.
    let consts = LateralConsts {
        step: H,
        stiffness: k_y,
        damping: d_y,
        viscous: c_y,
        grip: 1.0,
        chassis_type: 0,
        side_mask: mask,
    };
    let mut f_lat = [0.0f32; MAX_WHEELS];
    translated::lateral_step(&lat[..n], &consts, &mut zy_new[..n], &mut f_lat[..n]);
    for i in 0..n {
        if !lat[i].touching {
            continue;
        }
        let w = &mut wheels[i];
        let (sin_a, cos_a) = w.angle.sin_cos();
        let side = right * cos_a - fwd * sin_a;
        let f_y = f_lat[i];
        w.z[1] = zy_new[i];
        acc.add(side * (f_y * tire_fade), pos + rot * w.mount - up * w.radius);
        // Self-aligning torque about the contact normal, truck-physics GA-4 [code] (oracle tire-align rows): same sign as the
        // lateral force, slip angle 0 at 0.01 m/s or less along the wheel, no torque at 0.0001 or less either way.
        acc.torque += normal[i] * (translated::align_torque(slip_y[i], speed_x[i], f_y) * tire_fade);
    }
}

/// Ground under a body's corner points, looked up once a step: (point, normal)
/// in the physics frame.
pub(crate) fn body_ground(points: &[Vec3; 8], frame_origin: &[f64; 3], pos: Vec3, rot: Quat, view: &CollisionView) -> [Option<(Vec3, Vec3)>; 8] {
    let mut ground = [None; 8];
    let upright = (rot * Vec3::Y).y > 0.5;
    for (i, (g, p)) in ground.iter_mut().zip(points).enumerate() {
        // The upper corners of an upright body look from only 0.3 m above: a slab or deck 1 m over the
        // roof (an underpass ramp under side ground, Berlin 9716, -9756) is no ground the corner is sunk
        // in. Once the body leans past 60 degrees the roof can meet the ground, so they look from as far
        // up as the lower corners and a deeply sunk corner still finds the surface.
        let (head, reach) = if i < 4 || !upright { (1.5, 2.2) } else { (0.3, 1.0) };
        let at = pos + rot * *p + Vec3::Y * head;
        let from = [0, 1, 2].map(|k| frame_origin[k] + f64::from(at.to_array()[k]));
        *g = view.cast(from, [0.0, -1.0, 0.0], reach).map(|h| (at - Vec3::Y * h.distance, Vec3::from(h.normal)));
    }
    ground
}

/// Body corners against the ground: a stiff spring, damper and friction
/// (ours). Returns whether a corner touched.
#[allow(dead_code)] // off: no spec rule for body corners (owner order 12-13)
pub(crate) fn body_contacts(points: &[Vec3; 8], ground: &[Option<(Vec3, Vec3)>; 8], p: &Pose, mass: f32, stiffness: f32, friction: f32, acc: &mut Forces) -> bool {
    let weight = mass * G;
    let k_body = stiffness * weight;
    let c_body = (k_body * mass).sqrt();
    let mut touched = false;
    for (bp, gr) in points.iter().zip(ground) {
        let Some((gp, gn)) = gr else { continue };
        let at = p.pos + p.rot * *bp;
        let depth = (*gp - at).dot(*gn);
        if depth <= 0.0 {
            continue;
        }
        let v = p.vel_at(at);
        let vn = v.dot(*gn);
        let push = (k_body * depth - c_body * vn).max(0.0);
        let slide = v - *gn * vn;
        acc.add(*gn * push - slide * (friction * push / (slide.length() + 0.1)), at);
        touched = true;
    }
    touched
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::collision::SectorCollision;

    /// Ground at y 0 and a slab at y 5, both 100 m square around the frame origin.
    fn view() -> (CollisionView, [f64; 3]) {
        let quad = |y: f32| [[-50.0, y, -50.0], [-50.0, y, 50.0], [50.0, y, 50.0], [50.0, y, -50.0]];
        let vertices: Vec<[f32; 3]> = quad(0.0).into_iter().chain(quad(5.0)).collect();
        let origin = [2000.0, 0.0, 2000.0];
        let s = SectorCollision::from_triangles(wts_stream::SectorId::new(0, 0), origin, &vertices, &[[0, 1, 2], [0, 2, 3], [4, 5, 6], [4, 6, 7]]);
        (CollisionView::of(&[Arc::new(s)]), origin)
    }

    fn corners() -> [Vec3; 8] {
        let mut p = [Vec3::ZERO; 8];
        for (k, q) in p.iter_mut().enumerate() {
            *q = Vec3::new(if k & 1 == 0 { -1.25 } else { 1.25 }, if k < 4 { 0.45 } else { 4.0 }, if k & 2 == 0 { -3.0 } else { 3.0 });
        }
        p
    }

    /// An upright body under a slab 1 m over its roof: the upper corners are not sunk in the slab.
    // truck-physics-complete 5.7, 6.3
    #[test]
    fn upright_roof_ignores_a_slab_overhead() {
        // truck-physics-complete 5.8
        let (view, origin) = view();
        let ground = body_ground(&corners(), &origin, Vec3::ZERO, Quat::IDENTITY, &view);
        assert!(ground[..4].iter().all(|g| g.is_some_and(|(p, _)| p.y.abs() < 1e-3)));
        assert!(ground[4..].iter().all(Option::is_none), "{:?}", &ground[4..]);
    }

    /// A body on its side with its roof corners 1 m under the ground still finds the ground for them.
    #[test]
    fn rolled_roof_finds_ground_a_metre_above_it() {
        let (view, origin) = view();
        let rot = Quat::from_rotation_z(std::f32::consts::FRAC_PI_2);
        // On its side the roof corners are 4 m to one side of the origin and 1.25 m above or below it.
        let ground = body_ground(&corners(), &origin, Vec3::new(0.0, 0.25, 0.0), rot, &view);
        let low: Vec<_> = (4..8).filter(|&i| (Vec3::new(0.0, 0.25, 0.0) + rot * corners()[i]).y < -0.9).collect();
        assert_eq!(low.len(), 2);
        for i in low {
            let (p, n) = ground[i].expect("roof corner under the ground has no ground");
            assert!(p.y.abs() < 1e-3 && n.y > 0.9, "{p:?} {n:?}");
        }
    }

    fn consts() -> WheelConsts {
        WheelConsts {
            stiffness: [247.0, 250.0],
            damping: [80.0, 80.0],
            viscous: [0.1, 0.1],
            mu_k: [0.75, 0.79],
            mu_s: [0.9, 0.85],
            rolling: 0.0,
            crr_ratio: 1.0,
            wheel_viscous: 0.0,
            rebound: 1.0,
            high_speed: 1.0,
            sway: 0.0,
            contact_hold: 3,
            curve_peak: 1.0,
            curve_rpm: 1.0,
        }
    }

    /// A wheel that holds a steady slip (its inertia is huge) ends with `k z = mu_k^2 |s| / q`, the friction curve
    /// (`tire-slip` third pass, 2), whatever the load, for the same constants on a tractor or a trailer wheel.
    #[test]
    fn steady_slip_gives_the_friction_curve() {
        let c = consts();
        let pose = Pose::new([0.0; 3], Vec3::ZERO, Quat::IDENTITY, Vec3::NEG_Z * 10.0, Vec3::ZERO, Vec3::ZERO);
        for (slip, load) in [(0.05f32, 20_000.0f32), (0.5, 30_000.0), (1.0, 100_000.0), (4.0, 25_000.0)] {
            let mut w = [Wheel { radius: 0.5, radius_data: 0.5, inertia: 1.0e9, contact: true, load, abs_open: true, ..Wheel::default() }];
            // v_x = -10 along the wheel: s_x = -10 + r * omega = -slip.
            w[0].omega = (10.0 - slip) / 0.5;
            let input = WheelInput { pedal: 0.0, parking: false, fade: 1.0, weather: 1.0, drive: (0.0, 0.0, 0.0), extra: [0.0; MAX_WHEELS], rise: 1.0 };
            let mut acc = Forces { force: Vec3::ZERO, torque: Vec3::ZERO, com: Vec3::ZERO };
            for _ in 0..600 {
                tires(&mut w, &pose, &c, &input, &[Vec3::Y; MAX_WHEELS], &mut acc);
            }
            let curve = 0.75 + 0.15 * (-0.25 * slip).exp();
            let kz = 247.0 * w[0].z[0].abs();
            assert!((kz - curve).abs() < 0.01, "slip {slip}: k z {kz} against {curve}");
        }
    }

    /// The ABS gate is all or nothing per wheel: it closes under 0.8 (the yaw side) or 0.4 (the other), and
    /// stays closed until the wheel's speed ratio is back over 0.95 (`tire-slip` third pass, 4).
    #[test]
    fn abs_gate_closes_under_a_threshold_and_reopens_at_095() {
        let pose = Pose::new([0.0; 3], Vec3::ZERO, Quat::IDENTITY, Vec3::NEG_Z * 10.0, Vec3::ZERO, Vec3::ZERO);
        let wheel = |rho: f32, open: bool| Wheel { radius: 0.5, radius_data: 0.5, mount: Vec3::ZERO, abs_open: open, omega: rho * 10.0 / 0.5, ..Wheel::default() };
        let mut w = [wheel(0.85, true)];
        abs_gates(&mut w, &pose, true);
        assert!(w[0].abs_open, "0.85 is over both thresholds");
        // No yaw: the sign test is false, so a wheel on the left (right = false) uses 0.8.
        w[0] = wheel(0.75, true);
        abs_gates(&mut w, &pose, true);
        assert!(!w[0].abs_open, "0.75 closes");
        for rho in [0.5, 0.9, 0.94] {
            w[0] = wheel(rho, false);
            abs_gates(&mut w, &pose, true);
            assert!(!w[0].abs_open, "{rho} stays closed");
        }
        w[0] = wheel(0.96, false);
        abs_gates(&mut w, &pose, true);
        assert!(w[0].abs_open, "0.96 reopens");
        w[0] = wheel(0.0, true);
        abs_gates(&mut w, &pose, false);
        assert!(w[0].abs_open, "ABS off never closes");
    }

    #[test]
    fn sp3_boost_fires_only_when_the_mount_moves_down() {
        let pose = |vy: f32| Pose::new([0.0; 3], Vec3::ZERO, Quat::IDENTITY, Vec3::new(0.0, vy, 0.0), Vec3::ZERO, Vec3::ZERO);
        let (down, up) = (boost_vertical_velocity(&pose(-1.0), Vec3::X), boost_vertical_velocity(&pose(1.0), Vec3::X));
        let f_down = phys_rules::wheel_force(1000.0, 0.0, 0.1, down, 0.0, 0.0);
        let f_up = phys_rules::wheel_force(1000.0, 0.0, 0.1, up, 0.0, 0.0);
        assert!((f_down.stored_load - 1000.0 * 1.25f32.powi(2)).abs() < 1e-2);
        assert_eq!(f_up.stored_load, 1000.0);
    }
}
