//! The semi-trailer and its fifth-wheel coupling (spec 6.7, 8.3, 8.4).
//! Parity: truck-physics-complete 6.7, 8.3, 8.4.
//!
//! The trailer is one rigid body in the truck's physics frame. Its wheels run
//! the same suspension and tire code as the truck's rear axles ([`crate::wheels`];
//! spec section 9 row 14), with the trailer damping factor, no drive, brake
//! balance 1 and no brake fade (5.7). It adds no drag (8.1).
//!
//! The coupling is a ball joint at the fifth wheel: the three translations are
//! locked, pitch and roll (and yaw, when the chassis sets one) have symmetric
//! hard stops. It is solved on velocities with sequential impulses after both
//! bodies have their new velocities and before their poses move. The spec
//! (2.4, `[inferred]`) says an own solver "can use" one constraint pass per
//! 60 Hz step; this one runs every sub-step, which keeps the pivot error
//! under a millimetre with the stiff explicit suspension on both sides (ours).

use rapier3d::math::{Rotation as Quat, Vector as Vec3};

use crate::collision::CollisionView;
use crate::data::{AxleSpec, PhysicsSii, SuspensionClass, TrailerSpec};
use crate::state::{MAX_WHEELS, TrailerState};
use crate::accessory_fields;
use crate::mass;
use crate::translated::spring_curve;
use crate::wheels::{self, Forces, G, H, Pose, Wheel, WheelConsts, WheelInput};

/// Share of the pivot's position error taken out per sub-step (ours).
const PIVOT_PULL: f32 = 0.2;
/// Share of a limit overshoot taken out per sub-step (ours).
const LIMIT_PULL: f32 = 0.2;
/// Passes over the joint per sub-step (ours).
const PASSES: usize = 4;

/// One side of the joint: a body's velocities and mass properties.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Body {
    pub rot: Quat,
    pub linvel: Vec3,
    pub angvel: Vec3,
    /// Centre of mass, physics frame.
    pub com_w: Vec3,
    pub inv_mass: f32,
    /// Added to the inverse mass along the body's up axis: for a truck that moves its cabin
    /// along and across but does not carry it (`Truck::substep`, step 8). 0 for a plain body.
    pub inv_mass_up: f32,
    /// Inverse inertia about the body's own axes.
    pub inv_inertia: Vec3,
}

impl Body {
    /// Inverse mass applied to a physics-frame impulse.
    fn inv_m(&self, p: Vec3) -> Vec3 {
        let up = self.rot * Vec3::Y;
        p * self.inv_mass + up * (p.dot(up) * self.inv_mass_up)
    }

    /// Inverse inertia applied to a physics-frame vector.
    fn inv_i(&self, v: Vec3) -> Vec3 {
        self.rot * ((self.rot.inverse() * v) * self.inv_inertia)
    }
}

/// Limits of the joint, radians. A negative yaw limit means free.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Limits {
    pub yaw: f32,
    pub pitch: f32,
    pub roll: f32,
}

/// Yaw, pitch and roll of body `b` (the trailer) against body `a` (the
/// truck), with the axis each angle grows about: yaw about the truck's up
/// axis (positive: the trailer's nose to the left), pitch nose-up, roll about
/// the trailer's forward axis.
fn angles(a: Quat, b: Quat) -> [(f32, Vec3); 3] {
    let (u_a, f_a, r_a) = (a * Vec3::Y, a * Vec3::NEG_Z, a * Vec3::X);
    let (u_b, f_b, r_b) = (b * Vec3::Y, b * Vec3::NEG_Z, b * Vec3::X);
    let yaw = (-f_b.dot(r_a)).atan2(f_b.dot(f_a));
    let pitch = f_b.dot(u_a).clamp(-1.0, 1.0).asin();
    let roll = (-r_b.dot(u_a)).atan2(u_b.dot(u_a));
    [(yaw, u_a), (pitch, f_b.cross(u_a).normalize_or_zero()), (roll, f_b)]
}

/// Yaw, pitch, roll of the trailer against the truck, radians.
pub(crate) fn articulation(a: Quat, b: Quat) -> [f32; 3] {
    angles(a, b).map(|v| v.0)
}

/// Solves the ball joint and its limits on the two bodies' velocities.
/// `ra`, `rb` run from each centre of mass to its pivot point (physics frame).
pub(crate) fn couple(a: &mut Body, b: &mut Body, ra: Vec3, rb: Vec3, limits: &Limits) {
    let gap = (b.com_w + rb) - (a.com_w + ra);
    let bias = gap * (PIVOT_PULL / H);
    // The pivot's effective inverse mass, column by column.
    let k = |e: Vec3| a.inv_m(e) + b.inv_m(e) +a.inv_i(ra.cross(e)).cross(ra) + b.inv_i(rb.cross(e)).cross(rb);
    let (c0, c1, c2) = (k(Vec3::X), k(Vec3::Y), k(Vec3::Z));
    let det = c0.dot(c1.cross(c2));
    let turns = angles(a.rot, b.rot);
    let stops = [limits.yaw, limits.pitch, limits.roll];
    let mut held = [0.0f32; 3];
    for _ in 0..PASSES {
        // Translations.
        let dv = (b.linvel + b.angvel.cross(rb)) - (a.linvel + a.angvel.cross(ra));
        let rhs = -(dv + bias);
        let p = Vec3::new(rhs.dot(c1.cross(c2)), c0.dot(rhs.cross(c2)), c0.dot(c1.cross(rhs))) / det;
        a.linvel -= a.inv_m(p);
        a.angvel -= a.inv_i(ra.cross(p));
        b.linvel += b.inv_m(p);
        b.angvel += b.inv_i(rb.cross(p));
        // Hard stops.
        for (i, &(angle, axis)) in turns.iter().enumerate() {
            let stop = stops[i];
            if stop < 0.0 || axis == Vec3::ZERO {
                continue;
            }
            // Work on the side the angle is on: `s` flips the axis.
            let s = if angle >= 0.0 { 1.0 } else { -1.0 };
            let n = axis * s;
            let over = angle * s - stop;
            // Inside the stop the angle may close the rest of the way this
            // sub-step; past it, it is pulled back.
            let most = if over <= 0.0 { -over / H } else { -LIMIT_PULL * over / H };
            let rate = (b.angvel - a.angvel).dot(n);
            let w = n.dot(a.inv_i(n) + b.inv_i(n));
            let was = held[i];
            held[i] = (was + (most - rate) / w).min(0.0);
            let l = held[i] - was;
            a.angvel -= a.inv_i(n) * l;
            b.angvel += b.inv_i(n) * l;
        }
    }
}

/// The hard lock of spec 3.3: after the sub-steps both bodies have moved, and the pivot's
/// position error of the step is taken out once, by direct projection, split by the bodies'
/// effective inverse masses (`Body::inv_m`, `inv_i`; a few passes since the lever arms turn).
/// `la`, `lb`: each body's pivot point from its centre of mass, body frame. Moves `com_w` and `rot`.
pub(crate) fn project(a: &mut Body, b: &mut Body, la: Vec3, lb: Vec3) {
    for _ in 0..PASSES {
        let (ra, rb) = (a.rot * la, b.rot * lb);
        let gap = (b.com_w + rb) - (a.com_w + ra);
        if gap.length_squared() < 1e-12 {
            return;
        }
        let k = |e: Vec3| a.inv_m(e) + b.inv_m(e) + a.inv_i(ra.cross(e)).cross(ra) + b.inv_i(rb.cross(e)).cross(rb);
        let (c0, c1, c2) = (k(Vec3::X), k(Vec3::Y), k(Vec3::Z));
        let det = c0.dot(c1.cross(c2));
        let rhs = -gap;
        let p = Vec3::new(rhs.dot(c1.cross(c2)), c0.dot(rhs.cross(c2)), c0.dot(c1.cross(rhs))) / det;
        a.com_w -= a.inv_m(p);
        a.rot = (Quat::from_scaled_axis(-a.inv_i(ra.cross(p))) * a.rot).normalize();
        b.com_w += b.inv_m(p);
        b.rot = (Quat::from_scaled_axis(b.inv_i(rb.cross(p))) * b.rot).normalize();
    }
}

/// A coupled semi-trailer.
pub(crate) struct Trailer {
    pub spec: TrailerSpec,
    pub mass: f32,
    /// Centre of mass, trailer model frame (8.4).
    pub com: Vec3,
    /// Truck and trailer bodies collide (`item-collision-and-curves` 1.3): on exactly when the articulation angle is over the limit.
    /// Nothing reads it yet: the bodies do not collide with each other here.
    pub bodies_collide: bool,
    inv_inertia: Vec3,
    wheel: WheelConsts,
    /// Trailer origin in the truck's physics frame.
    pub pos: Vec3,
    pub rot: Quat,
    pub linvel: Vec3,
    pub angvel: Vec3,
    wheels: [Wheel; MAX_WHEELS],
    wheel_count: usize,
    /// Lift axles (spec paint-and-lift-axle 6): the fraction raised, 0 down to 1, of each axle; the state the player asked for;
    /// and each wheel's mount height, spring and damper as built.
    lift: [f32; MAX_WHEELS / 2],
    lift_goal: [bool; MAX_WHEELS / 2],
    lift_base: [[f32; 3]; MAX_WHEELS],
    /// Spring sizing inputs kept for the load routine (spec paint-and-lift-axle 8.7): the working point, each axle's damper factor, and which axles carry no load (lift fraction above 0).
    work: f32,
    f_ax: [f32; MAX_WHEELS / 2],
    unloaded: [bool; MAX_WHEELS / 2],
    body_points: [Vec3; 8],
    ground: [Option<(Vec3, Vec3)>; 8],
    /// Coupling point, trailer model frame.
    pub kingpin: Vec3,
    pub limits: Limits,
    /// Static load on the fifth wheel, kg (6.7).
    pub pin_load_kg: f32,
    pub body_touched: bool,
}

/// What the truck's setup gives the trailer.
pub(crate) struct Setup<'a> {
    pub physics: &'a PhysicsSii,
    /// The truck's wheel constants: the trailer's tires use the same road and tire values.
    pub wheel: WheelConsts,
    /// `g_trailer_stability`, `g_suspension_stiffness`, `g_brake_intensity`.
    pub stability: f32,
    pub stiffness: f32,
    pub brake_intensity: f32,
    /// Weather factor on the brakes (5.2).
    pub weather: f32,
    /// Unused: body corners against the ground are off (no spec rule).
    #[allow(dead_code)]
    pub body: (f32, f32),
}

/// Trailer inertia length, truck-physics GA-1 [code]: 1.3 x (z of the last wheel - z of the hook locator).
/// A sliding axle model would add its slider position to the wheel z; no stock trailer read so far has one.
pub fn inertia_length(hook_z: f32, last_wheel_z: f32) -> f32 {
    1.3 * (last_wheel_z - hook_z)
}

/// Pitch, yaw, roll inertia of the trailer box, GA-1 [code].
pub fn box_inertia(mass: f32, a: f32, len: f32) -> Vec3 {
    Vec3::new(mass / 12.0 * (len * len + 1.0) + mass * a * a, mass / 12.0 * (len * len + 6.25), mass / 12.0 * 7.25 + mass * a * a)
}

impl Trailer {
    /// A trailer carrying `cargo_kg`, level, with its coupling point at
    /// `pivot` (physics frame), turned like `rot`, moving at `linvel`.
    pub fn new(spec: TrailerSpec, cargo_kg: f32, setup: &Setup<'_>, pivot: Vec3, rot: Quat, linvel: Vec3) -> Trailer {
        let ph = setup.physics;
        let cargo_kg = cargo_kg.max(0.0);
        let mass = spec.mass_kg + cargo_kg;

        // Centre of mass, 8.4.
        // `mass-and-centre` 11.6 (11.3 and 11.5 of the trailer): through `mass::trailer_com`.
        let (lo, hi) = spec.cog_cargo_mass;
        let o = mass::trailer_com(cargo_kg, lo, hi, spec.cog_cargo_offset.0, spec.cog_cargo_offset.1, spec.cog_height, setup.stability);
        let com = Vec3::new(o[0], o[1], o[2]);

        // Inertia, truck-physics GA-1 [code]: the trailer's own length rule, L = 1.3 (z of the last wheel - z of the hook).
        let a = (com.y - spec.cog_height).abs();
        let inertia = box_inertia(mass, a, inertia_length(spec.kingpin[2], spec.axles[spec.axles.len() - 1].z));

        // Static loads, spec paint-and-lift-axle 8.7: a lever about the centre of mass, the kingpin a front support.
        // `brakes-shifts-coupling` 3.2: the anchor is the locator's height and length, lateral x forced to 0.
        let kingpin = Vec3::new(0.0, spec.kingpin[1], spec.kingpin[2]);
        let axle_count = spec.axles.len().min(MAX_WHEELS / 2);
        let (loads_kg, pin_load_kg) = static_loads(&spec, axle_count, &[false; MAX_WHEELS / 2], com.z, mass);

        // Springs, dampers and brakes: the truck's rear-axle path (6.2, 5.7).
        let k_cls = if matches!(spec.suspension_class, SuspensionClass::Standard | SuspensionClass::Sport) { 0.3 } else { 1.0 };
        let w0 = (0.5 + 4.5e-9 * mass).min(0.68);
        let work = ((1.0 - setup.stiffness) * k_cls * (w0 - 0.5) + 0.5).clamp(0.01, 0.99);
        let mut f_axes = [0.0f32; MAX_WHEELS / 2];
        let mut wheels = [Wheel::default(); MAX_WHEELS];
        let mut n = 0;
        for (k, axle) in spec.axles[..axle_count].iter().enumerate() {
            let l_free = axle.residual_travel / (1.0 - work);
            f_axes[k] = 0.8 * axle.damping_factor.unwrap_or(ph.damping_scaling_trailer_factor);
            let (spring, damper) = size_axle(work, axle, f_axes[k], loads_kg[k]);
            for side in [-1.0f32, 1.0] {
                wheels[n] = Wheel {
                    mount: Vec3::new(side * axle.half_track, axle.y, axle.z),
                    radius: axle.radius,
                    radius_data: axle.radius,
                    l_free,
                    travel: axle.residual_travel,
                    spring,
                    damper,
                    inertia: 55.0 * std::f32::consts::PI * axle.width * axle.radius.powi(4),
                    // Base torque 21000 N m an axle, balance 1 (5.7).
                    brake: ph.brake_torque_factor * 21000.0 * setup.brake_intensity * ph.inertia_scaling_const * setup.weather,
                    powered: false,
                    steered: false,
                    parking: true,
                    right: side > 0.0,
                    x: work,
                    omega: linvel.dot(rot * Vec3::NEG_Z) / axle.radius.max(0.1),
                    latch: 0.2,
                    abs_open: true,
                    ..Wheel::default()
                };
                n += 1;
            }
        }
        let (rebound, high_speed) = match spec.suspension_class {
            SuspensionClass::Standard => (0.4, 0.7),
            SuspensionClass::Sport => (0.5, 0.5),
            SuspensionClass::Bus => (0.4, 0.8),
            SuspensionClass::Heavy => (1.0, 1.0),
        };

        let half_w = spec.body_max[0].min(1.25);
        let (z0, z1, top) = (spec.body_min[2], spec.body_max[2], spec.body_max[1]);
        let mut body_points = [Vec3::ZERO; 8];
        let mut at = 0;
        for y in [0.45, top] {
            for z in [z0, z1] {
                for x in [-half_w, half_w] {
                    body_points[at] = Vec3::new(x, y, z);
                    at += 1;
                }
            }
        }
        let stop = |own: Option<f32>, default: f32| own.unwrap_or(default).to_radians();
        Trailer {
            limits: Limits {
                yaw: spec.joint_limits[0].map_or(-1.0, f32::to_radians),
                pitch: stop(spec.joint_limits[1], ph.fifth_wheel_pitch),
                roll: stop(spec.joint_limits[2], ph.fifth_wheel_roll),
            },
            spec,
            mass,
            com,
            bodies_collide: false,
            inv_inertia: Vec3::new(1.0 / inertia.x, 1.0 / inertia.y, 1.0 / inertia.z),
            wheel: WheelConsts { sway: 0.0, rebound, high_speed, ..setup.wheel },
            pos: pivot - rot * kingpin,
            rot,
            linvel,
            angvel: Vec3::ZERO,
            lift_base: std::array::from_fn(|i| [wheels[i].mount.y, wheels[i].spring, wheels[i].damper]),
            lift: [0.0; MAX_WHEELS / 2],
            lift_goal: [false; MAX_WHEELS / 2],
            work,
            f_ax: f_axes,
            unloaded: [false; MAX_WHEELS / 2],
            wheels,
            wheel_count: n,
            body_points,
            ground: [None; 8],
            kingpin,
            pin_load_kg,

            body_touched: false,
        }
    }

    /// Once a step, before the sub-steps: ABS gates and the ground under the body.
    pub fn begin_step(&mut self, frame_origin: &[f64; 3], view: &CollisionView, abs: bool) {
        let pose = Pose::new(*frame_origin, self.pos, self.rot, self.linvel, self.angvel, self.com);
        wheels::abs_gates(&mut self.wheels[..self.wheel_count], &pose, abs);
        self.ground = wheels::body_ground(&self.body_points, frame_origin, self.pos, self.rot, view);
        self.body_touched = false;
    }

    /// The forces of a sub-step, taken into the velocities. The pose waits
    /// for the joint.
    pub fn substep(&mut self, frame_origin: &[f64; 3], view: &CollisionView, pedal: f32, parking: bool, fade: f32) {
        let n = self.wheel_count;
        let pose = Pose::new(*frame_origin, self.pos, self.rot, self.linvel, self.angvel, self.com);
        let mut acc = Forces { force: Vec3::ZERO, torque: Vec3::ZERO, com: pose.com_w };
        let normal = wheels::suspension(&mut self.wheels[..n], &pose, view, &self.wheel, &mut acc);
        let input = WheelInput { pedal, parking, fade, weather: 1.0, drive: (0.0, 0.0, 0.0), extra: [0.0; MAX_WHEELS], rise: 1.0 };
        wheels::tires(&mut self.wheels[..n], &pose, &self.wheel, &input, &normal, &mut acc);
        acc.force += Vec3::new(0.0, -self.mass * G, 0.0);
        // Body corners against the ground: off (our own rule, no spec; owner order 12-13).
        self.linvel += acc.force * (H / self.mass);
        self.angvel += self.rot * ((self.rot.inverse() * acc.torque) * self.inv_inertia) * H;
    }

    /// Lift axles, once a step (spec paint-and-lift-axle 6): `request` is the player's key (`Some(true)` raise,
    /// `Some(false)` lower). A move takes 5 s (0.2 a second). The automatic rule only lowers: above 21,000 kg, or above
    /// 16,000 kg faster than 20 km/h, a raised axle goes down and a raise is refused (returned `true`). Above 0.9 raised an
    /// axle's spring and damper give no force. The raised height is the axle's `residual_travel` (spec 8.6).
    /// The load moves to the other axles by the lever routine of spec 8.7 (`static_loads`), re-run whenever an axle's lift fraction passes 0 or returns to it. Not called unless a lift axle exists, so a trailer without one is unchanged.
    pub fn lift_step(&mut self, request: Option<bool>, speed: f32, dt: f32) -> bool {
        // driving-controls-complete 9.2: overload test, `g_axle_drop_auto` on (stock default); DRV-05: the mass is this (first) trailer's own body mass.
        let heavy = crate::controls::lift_overload(true, Some(self.mass), speed);
        let mut refused = false;
        if let Some(raise) = request {
            if raise && heavy {
                refused = true;
            } else {
                for (k, a) in self.spec.axles.iter().enumerate().take(MAX_WHEELS / 2) {
                    if a.liftable {
                        self.lift_goal[k] = raise;
                    }
                }
            }
        }
        for k in 0..self.spec.axles.len().min(MAX_WHEELS / 2) {
            if !self.spec.axles[k].liftable {
                continue;
            }
            if heavy {
                self.lift_goal[k] = false;
            }
            let goal = if self.lift_goal[k] { 1.0 } else { 0.0 };
            let step = crate::controls::LIFT_RATE * dt; // driving-controls-complete 9.3
            self.lift[k] += (goal - self.lift[k]).clamp(-step, step);
            let up = self.spec.axles[k].residual_travel * self.lift[k];
            let live = if self.lift[k] > 0.9 { 0.0 } else { 1.0 };
            for w in [2 * k, 2 * k + 1] {
                if w < self.wheel_count {
                    let b = self.lift_base[w];
                    self.wheels[w].mount.y = b[0] + up;
                    self.wheels[w].spring = b[1] * live;
                    self.wheels[w].damper = b[2] * live;
                }
            }
        }
        // Load routine (spec 8.7): an axle with a lift fraction above 0 carries nothing; the routine re-runs while a lift moves, so the
        // load changes in one jump at the start of a raise and at the end of a lowering. The truck re-sizes its own springs for the new pin load.
        let count = self.spec.axles.len().min(MAX_WHEELS / 2);
        let unloaded: [bool; MAX_WHEELS / 2] = std::array::from_fn(|k| k < count && self.lift[k] > 0.0);
        if unloaded != self.unloaded {
            self.unloaded = unloaded;
            let (loads, pin) = static_loads(&self.spec, count, &unloaded, self.com.z, self.mass);
            self.pin_load_kg = pin;
            for k in 0..count {
                let (spring, damper) = size_axle(self.work, &self.spec.axles[k], self.f_ax[k], loads[k]);
                let live = if self.lift[k] > 0.9 { 0.0 } else { 1.0 };
                for w in [2 * k, 2 * k + 1] {
                    if w < self.wheel_count {
                        self.lift_base[w][1] = spring;
                        self.lift_base[w][2] = damper;
                        self.wheels[w].spring = spring * live;
                        self.wheels[w].damper = damper * live;
                    }
                }
            }
        }
        refused
    }

    /// How far each axle is raised, 0 to 1.
    pub fn lift(&self) -> [f32; MAX_WHEELS / 2] {
        self.lift
    }

    /// One frame of the switch (`item-collision-and-curves` 1.3, `accessory_fields::articulation_switch`). The limit is the
    /// `master_collision_angle` default (90 degrees): `TrailerSpec` does not carry the file's value yet (spec gap, data.rs).
    pub(crate) fn update_articulation(&mut self, truck_rot: Quat) {
        let q = truck_rot.inverse() * self.rot;
        let limit = accessory_fields::master_collision_angle(-1.0);
        self.bodies_collide = accessory_fields::articulation_switch(self.bodies_collide, q.w, q.length(), limit).0;
    }

    pub fn body(&self) -> Body {
        Body { rot: self.rot, linvel: self.linvel, angvel: self.angvel, com_w: self.pos + self.rot * self.com, inv_mass: 1.0 / self.mass, inv_mass_up: 0.0, inv_inertia: self.inv_inertia }
    }

    /// Moves the pose with the velocities the joint left (2.3).
    pub fn integrate(&mut self) {
        let com_new = self.pos + self.rot * self.com + self.linvel * H;
        self.rot = (Quat::from_scaled_axis(self.angvel * H) * self.rot).normalize();
        self.pos = com_new - self.rot * self.com;
    }

    pub fn state(&self, frame_origin: &[f64; 3], truck_rot: Quat, truck_pivot: Vec3) -> TrailerState {
        let mut s = TrailerState {
            position: [0, 1, 2].map(|k| frame_origin[k] + f64::from(self.pos.to_array()[k])),
            orientation: self.rot.to_array(),
            velocity: self.linvel.to_array(),
            angular_velocity: self.angvel.to_array(),
            wheel_count: self.wheel_count as u32,
            articulation: articulation(truck_rot, self.rot),
            pivot_gap: (self.pos + self.rot * self.kingpin - truck_pivot).length(),
            flags: u32::from(self.body_touched),
            ..TrailerState::default()
        };
        for (i, w) in self.wheels[..self.wheel_count].iter().enumerate() {
            s.wheel_speed[i] = w.omega;
            s.suspension[i] = (w.x * w.l_free).max(0.0);
            s.wheel_load[i] = w.load;
        }
        s
    }

    /// Lowest and highest suspension compression of wheel `i`, metres, and its design point.
    pub fn suspension_limits(&self, i: usize) -> (f32, f32) {
        let w = &self.wheels[i.min(self.wheel_count.saturating_sub(1))];
        (w.l_free - w.travel, w.l_free)
    }
}

/// Spring and damper of one axle's wheels for a load of `load_kg` on the axle (6.7: the working point equals the load;
/// 4.905 is half of g, one wheel's share).
fn size_axle(work: f32, axle: &AxleSpec, f_ax: f32, load_kg: f32) -> (f32, f32) {
    let f0 = load_kg * 4.905;
    let l_free = axle.residual_travel / (1.0 - work);
    let spring = f0 / spring_curve(work);
    (spring, f_ax * (spring * f0 / (G * (l_free - axle.residual_travel))).sqrt())
}

/// The trailer's static axle loads (spec paint-and-lift-axle 8.7, steps 1 to 4 and 7): kg on each axle, and the load on
/// the kingpin in kg. `unloaded[k]` is true for an axle whose lift fraction is above 0 (it carries nothing). The kingpin is a
/// front support for a semitrailer, spreader and perimeter trailer (the rear coupling support of a perimeter trailer and the
/// load of a trailer coupled behind, steps 3 and 5, are not read from our data: none here).
fn static_loads(spec: &TrailerSpec, count: usize, unloaded: &[bool], z_com: f32, mass: f32) -> ([f32; MAX_WHEELS / 2], f32) {
    let zs: Vec<f32> = spec.axles[..count].iter().map(|a| a.z).collect();
    lever_loads(&zs, unloaded, spec.kingpin[2], spec.weight_distribution, z_com, mass)
}

fn lever_loads(zs: &[f32], unloaded: &[bool], z_k: f32, wd: u8, z_com: f32, mass: f32) -> ([f32; MAX_WHEELS / 2], f32) {
    let count = zs.len();

    let (mut a, mut b, mut c, mut d) = (0.0f32, 0.0f32, 0.0f32, 0.0f32);
    let mut rear = [false; MAX_WHEELS / 2];
    for (k, &z) in zs.iter().enumerate() {
        let w = if unloaded[k] { 0.0 } else { 1.0 };
        rear[k] = z >= z_com || wd == 2;
        if rear[k] {
            a += w;
            b += w * z;
        } else {
            c += w;
            d += w * z;
        }
    }
    if matches!(wd, 1 | 3 | 4) {
        c += 1.0;
        d += z_k;
    }
    let den = c * b - a * d;
    // Spec: "if D = 0" means no front support; a kingpin exactly at z 0 also gives D = 0, so test the support count.
    let (l_f, l_r) = if c == 0.0 || den.abs() < 1e-6 {
        (if c > 0.0 && a == 0.0 { mass / c } else { 0.0 }, if a > 0.0 { mass / a } else { 0.0 })
    } else {
        ((b - a * z_com) * mass / den, (d - c * z_com) * mass / (a * d - c * b))
    };
    let mut out = [0.0f32; MAX_WHEELS / 2];
    for k in 0..count {
        out[k] = if unloaded[k] { 0.0 } else if rear[k] { l_r } else { l_f }.max(0.0);
    }
    (out, if matches!(wd, 1 | 3 | 4) { l_f.clamp(0.0, mass) } else { 0.0 })
}

/// Inputs of the trailer's static-load routine (paint-and-lift-axle 8.7).
pub struct TrailerLoadIn<'a> {
    /// Axle positions z (trailer space, +z toward the rear).
    pub z_axles: &'a [f32],
    /// Lift fraction not exactly 0 (the axle then carries nothing).
    pub lifted: &'a [bool],
    /// `weight_distribution`: 0 truck, 1 semitrailer, 2 trailer, 3 spreader, 4 perimeter.
    pub weight_distribution: u8,
    pub z_com: f32,
    pub mass: f32,
    /// Front support (kingpin) z.
    pub z_k: f32,
    /// Rear coupling point z, used for a perimeter trailer's rear support (step 3). A def with no rear coupling locator
    /// leaves the lookup's zero default: the caller passes 0.0 (paint-and-lift-axle 8.7 step 3 note, RUN TP-b6-3 `[code]`).
    pub z_r: f32,
    /// z of the rear coupling point when a trailer is coupled behind (step 5), else `None` (the load then acts at z 0).
    pub rear_coupling: Option<f32>,
    /// The two stored outputs of the trailer behind (step 5): `P2` first.
    pub p2: f32,
    pub p3: f32,
}

/// Result: load per axle in N per wheel (4.905 per kg of the axle) and the two stored kingpin outputs.
#[derive(Debug, Clone, PartialEq)]
pub struct TrailerLoadOut {
    pub n_per_wheel: Vec<f32>,
    pub out1: f32,
    pub out2: f32,
}

/// The trailer's static axle loads, steps 1 to 7 of paint-and-lift-axle 8.7 (`[code]`, oracle `paintlift-trailerload`).
/// Rear group: axles at or behind `z_com` (all of them for `weight_distribution` 2); the supports that are not wheels
/// join the sums; each group gets a two-support lever about `z_com`; a trailer behind adds its load `P`.
/// Parity: truck-physics-complete 6.7, 8.3.
pub fn trailer_axle_loads(i: &TrailerLoadIn) -> TrailerLoadOut {
    let n = i.z_axles.len();
    let wd = i.weight_distribution;
    let w = |k: usize| if i.lifted.get(k).copied().unwrap_or(false) { 0.0f32 } else { 1.0 };
    let (mut a, mut b, mut c, mut d) = (0.0f32, 0.0f32, 0.0f32, 0.0f32);
    let rear = |k: usize| i.z_axles[k] >= i.z_com || wd == 2;
    for k in 0..n {
        if rear(k) {
            a += w(k);
            b += w(k) * i.z_axles[k];
        } else {
            c += w(k);
            d += w(k) * i.z_axles[k];
        }
    }
    if matches!(wd, 1 | 3 | 4) {
        c += 1.0;
        d += i.z_k;
    }
    if wd == 4 {
        a += 1.0;
        b += i.z_r;
    }
    // Step 5 adjustment, made BEFORE step 4's `D = 0` test and even with no load P (paint-and-lift-axle 8.7 step 5 note,
    // RUN TA1-oracle `[measured]`): with `z_c < z_k`, `D += z_c - z_k`, `z_c = z_k`, and P2/P3 swap roles.
    let (mut p2, mut p3) = (i.p2, i.p3);
    let mut z_c = i.rear_coupling.unwrap_or(0.0);
    let mut swapped = false;
    if z_c < i.z_k {
        d += z_c - i.z_k;
        z_c = i.z_k;
        std::mem::swap(&mut p2, &mut p3);
        swapped = true;
    }
    // Step 4. No guard on `A = 0` or on the lever denominator: stock gives inf/NaN loads there (RUN TA2-oracle `[measured]`:
    // A = 0 with weight distribution 1 returns NaN wheel loads; not reachable in stock data).
    let (mut l_f, mut l_r) = if d == 0.0 {
        (0.0, i.mass / a)
    } else {
        ((b - a * i.z_com) * i.mass / (c * b - a * d), (d - c * i.z_com) * i.mass / (a * d - c * b))
    };
    let p = if p2 > 0.0 { p2 } else if p3 > 0.0 { p3 } else { 0.0 };
    if p > 0.0 {
        // Step 5 with `D = 0` (paint-and-lift-axle 8.7 step 7 note, RUN TP-b6-2 `[code, measured]`): the rear-load term is
        // `P / A` on `L_R` and 0 on `L_F`. The test is `D = 0` only, not `C = 0`. (`D` is the value after the swap adjustment.)
        if d == 0.0 {
            l_r += p / a;
        } else {
            l_f += (b - z_c * a) * p / (c * b - a * d);
            l_r += (d - z_c * c) * p / (a * d - c * b);
        }
    }
    let n_per_wheel = (0..n).map(|k| w(k) * (if rear(k) { l_r } else { l_f }) * 4.905).collect();
    // Step 7 (RUN TP-b6-1 `[code, measured]`): output 1 = `L_F` unclamped, output 2 = `L_R` clamped to >= 0, both applied after
    // step 5 to the stored outputs only (the wheel loads above use the unclamped `L_R`); swapped: output 1 = clamped `L_R`.
    let (mut out1, mut out2) = if matches!(wd, 1 | 3 | 4) { (l_f, l_r.max(0.0)) } else { (0.0, 0.0) };
    if swapped {
        std::mem::swap(&mut out1, &mut out2);
    }
    TrailerLoadOut { n_per_wheel, out1, out2 }
}

#[cfg(test)]
mod tests {
    #[test]
    fn ga1_bottom_dump_inertia_length() {
        // bottom_dump 45 ft: hook z -6.2266, last wheel z 5.5538.
        assert!((super::inertia_length(-6.2266, 5.5538) - 15.315).abs() < 0.001);
    }

    #[test]
    fn ga1_box_inertia_terms() {
        let i = super::box_inertia(12000.0, 0.5, 10.0);
        assert!((i.x - (1000.0 * 101.0 + 3000.0)).abs() < 0.1);
        assert!((i.y - 1000.0 * 106.25).abs() < 0.1);
        assert!((i.z - (1000.0 * 7.25 + 3000.0)).abs() < 0.1);
    }

    use super::{lever_loads, trailer_axle_loads, TrailerLoadIn};

    fn load_in<'a>(z: &'a [f32], lifted: &'a [bool], wd: u8, behind: bool) -> TrailerLoadIn<'a> {
        TrailerLoadIn { z_axles: z, lifted, weight_distribution: wd, z_com: -1.0, mass: 0.0, z_k: -6.2266, z_r: 0.0, rear_coupling: if behind { Some(7.0) } else { None }, p2: 8000.0, p3: 0.0 }
    }

    // paint-and-lift-axle 8.7 step 7 / TP-b6-1: output 1 is L_F unclamped (can be negative), output 2 is clamped L_R.
    #[test]
    fn kingpin_output_one_is_unclamped() {
        let o = trailer_axle_loads(&load_in(&[5.5, 4.1, 2.8], &[false; 3], 1, true));
        assert!(o.out1 < 0.0 && o.out2 >= 0.0, "{o:?}");
    }

    // paint-and-lift-axle 8.7 step 7 / TP-b6-2: wd 2 with a rear load: P / A per axle, outputs 0.
    #[test]
    fn full_trailer_rear_load_is_p_over_a() {
        let o = trailer_axle_loads(&load_in(&[5.5, 4.1, 2.8], &[false; 3], 2, true));
        assert!((o.n_per_wheel[0] - 8000.0 / 3.0 * 4.905).abs() < 1.0 && o.out1 == 0.0 && o.out2 == 0.0, "{o:?}");
    }

    fn lever_in<'a>(z: &'a [f32], wd: u8, z_com: f32, z_k: f32, rear: Option<f32>, p2: f32, p3: f32) -> TrailerLoadIn<'a> {
        TrailerLoadIn { z_axles: z, lifted: &[false; 3], weight_distribution: wd, z_com, mass: 0.0, z_k, z_r: 0.0, rear_coupling: rear, p2, p3 }
    }

    // paint-and-lift-axle 8.7 step 5 note, TA1-oracle: the swap adjustment of D comes before the D = 0 test, even with P = 0.
    // wd 1, z_k 0, z_com 0, axles behind, z_c = -2 < z_k: adjusted D = -2, so the lever form is used (unadjusted D = 0
    // would give M / A on every axle).
    #[test]
    fn swap_adjustment_precedes_the_d_zero_test() {
        let z = [5.5538f32, 4.1575, 2.7829];
        let mut i = lever_in(&z, 1, 0.0, 0.0, Some(-2.0), 0.0, 0.0);
        i.mass = 20000.0;
        let o = trailer_axle_loads(&i);
        let (a, b, c, d) = (3.0f32, z.iter().sum::<f32>(), 1.0f32, -2.0f32);
        let l_r = d * 20000.0 / (a * d - c * b);
        assert!((o.n_per_wheel[0] - l_r * 4.905).abs() < 0.5, "{o:?}");
        assert!((o.n_per_wheel[0] - 20000.0 / 3.0 * 4.905).abs() > 1.0, "unadjusted D = 0 value used: {o:?}");
    }

    // The swap exchanges P2 and P3 (TA1: P2 8000, P3 5000 uses 5000).
    #[test]
    fn swapped_case_uses_p3() {
        let z = [5.5538f32, 4.1575, 2.7829];
        let swapped = trailer_axle_loads(&lever_in(&z, 2, 0.0, 0.0, Some(-2.0), 8000.0, 5000.0));
        assert!((swapped.n_per_wheel[0] - 5000.0 / 3.0 * 4.905).abs() < 0.5, "{swapped:?}");
    }

    // TA2-oracle: A = 0 (every axle in the front group), wd 1: no guard, wheel loads are NaN with or without a load behind;
    // output 2 is 0 for z_c >= z_k and NaN when swapped; output 1 is 0 when swapped.
    #[test]
    fn no_axle_behind_the_centre_of_mass_gives_nan() {
        let z = [5.5538f32, 4.1575, 2.7829];
        for rear in [None, Some(7.0), Some(-2.0)] {
            let mut i = lever_in(&z, 1, 8.0, 0.0, rear, 0.0, 0.0);
            i.mass = 20000.0;
            let o = trailer_axle_loads(&i);
            assert!(o.n_per_wheel.iter().all(|v| v.is_nan()), "{rear:?} {o:?}");
            if rear == Some(-2.0) {
                assert!(o.out1 == 0.0 && o.out2.is_nan(), "{o:?}");
            } else {
                assert!(o.out1.is_nan() && o.out2 == 0.0, "{o:?}");
            }
        }
    }

    // A 53 ft semitrailer: kingpin at z 0, centre of mass at 6 m, three axles at the back (the curtain 53_3 layout).
    const Z: [f32; 3] = [11.0, 12.4, 13.8];

    // truck-physics-complete 8.3, 8.4
    #[test]
    fn down_loads_add_up_and_match_the_kingpin_lever() {
        // truck-physics-complete TP21
        let (l, pin) = lever_loads(&Z, &[false; 3], 0.0, 1, 6.0, 20000.0);
        assert!((l[0] + l[1] + l[2] + pin - 20000.0).abs() < 1.0, "{l:?} {pin}");
        assert!((l[0] - l[1]).abs() < 1e-3 && (l[1] - l[2]).abs() < 1e-3);
        let zbar = (11.0 + 12.4 + 13.8) / 3.0;
        assert!((pin - 20000.0 * (zbar - 6.0) / zbar).abs() < 1.0);
    }

    #[test]
    fn a_lifted_first_axle_hands_its_load_on_and_keeps_the_total() {
        let (down, pin0) = lever_loads(&Z, &[false; 3], 0.0, 1, 6.0, 20000.0);
        let (up, pin1) = lever_loads(&Z, &[true, false, false], 0.0, 1, 6.0, 20000.0);
        assert_eq!(up[0], 0.0);
        assert!(up[1] > down[1] && up[2] > down[2], "{down:?} {up:?}");
        assert!((up[1] + up[2] + pin1 - 20000.0).abs() < 1.0);
        assert!(pin1 > 0.0 && (pin1 - pin0).abs() < 2000.0);
    }

    #[test]
    fn a_lifted_last_axle_too() {
        let (up, pin) = lever_loads(&Z, &[false, false, true], 0.0, 1, 6.0, 20000.0);
        assert_eq!(up[2], 0.0);
        assert!((up[0] + up[1] + pin - 20000.0).abs() < 1.0);
    }
}
