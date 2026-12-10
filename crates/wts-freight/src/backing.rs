//! The scripted driver's way into an unloading place: turn round, line the rig
//! up on the place's axis nose out, then reverse the trailer's tail onto the
//! node. Plain numbers in and controls out, no game types, so a test can drive
//! it against a model or the truck simulation.
//!
//! The method is the textbook one for backing a semi-trailer, from the
//! kinematics of a hitched rig (no source is needed beyond that; the gains are
//! ours and were tuned on the simulation, see `docs/jobs.md`):
//! - The tail moves along the trailer's own axis, backwards. Measured against
//!   the place's axis (`u` along the way the node faces, `v` to its right) a
//!   trailer whose nose is turned `psi` to the right moves its tail
//!   `-s sin(psi)` sideways, so a tail standing right of the axis wants
//!   `psi > 0`: `psi_want = atan2(v, look)`, capped.
//! - Backing at speed `s`, the trailer turns at `-(s / L) sin(phi)` where
//!   `phi` is the truck's heading minus the trailer's. So the trailer's turn
//!   comes from the angle between truck and trailer: `phi_want` follows the
//!   error of `psi`, capped well inside a jackknife.
//! - Backing, the truck's own heading turns at `-s tan(delta) / W` (steer
//!   `delta` to the right is positive), so `delta` follows the error of `phi`.

/// What the driver knows about the truck.
#[derive(Clone, Copy, Debug)]
pub struct Params {
    /// Metres between the steered axle and the drive axles.
    pub wheelbase: f64,
    /// The road wheels' lock, radians; the controls' steer of 1.0.
    pub max_steer: f64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    /// Forward at full lock until the truck points out of the place.
    Turn,
    /// Forward along the axis until the trailer has straightened behind the truck.
    Align,
    Reverse,
    /// Forward again after the rig folded too far or the way was blocked.
    Recover,
    /// Forward along the axis after the tail reached the node with the trailer turned off it:
    /// straighten the rig, then back again.
    PullUp,
    /// The tail is on the node.
    Hold,
}

/// One frame's facts. Positions are map (x, z) in metres; directions are unit vectors.
#[derive(Clone, Copy, Debug)]
pub struct Input {
    pub truck: [f64; 2],
    pub heading: [f64; 2],
    /// Along the truck's heading, m/s (negative backing).
    pub speed: f32,
    /// The gear now: negative reverse.
    pub gear: i32,
    /// The middle of the trailer's rear end.
    pub tail: [f64; 2],
    /// From the trailer's tail towards its front.
    pub nose: [f64; 2],
    pub dt: f64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Cmd {
    /// -1 (left) to 1 (right) of the road wheels' lock.
    pub steer: f32,
    pub throttle: f32,
    pub brake: f32,
    /// The gear wanted (informational: the pulses below do the shifting).
    pub reverse: bool,
    /// One-frame presses of the gearbox's range buttons.
    pub gear_up: bool,
    pub gear_down: bool,
}

pub struct Backing {
    pub phase: Phase,
    pulses: u32,
    wait: f64,
    p: Params,
    origin: [f64; 2],
    axis: [f64; 2],
    right_turn: Option<bool>,
    /// The line the rig straightens on before backing: metres to the right of the axis.
    lane: f64,
    /// A gap the rig backs through beside the axis: (metres to the right, how far out the nearest
    /// thing beside the axis stands).
    gate: Option<(f64, f64)>,
    /// A short lot's bend onto the place's axis: (its slope against the backing's axis, where it crosses, half its length).
    bend: Option<(f64, f64, f64)>,
    since: f64,
    travelled: f64,
    stalled_s: f64,
    folds: u32,
    pull_ups: u32,
    pub log: Option<String>,
}

/// Where the tail should stop: this far short of the node, metres (the parked test, `trailer-parking.md` 0.1.2,
/// is a 1.2 m circle round the node).
const STOP_U: f64 = 0.8;
/// The tail on the node with the trailer more than this off the axis (radians; the parked test, 0.1.3, allows
/// 10 degrees) or the tail more than `SQUARE_SIDE` beside it (metres; with `STOP_U` inside the 1.2 m circle
/// of 0.1.2): pull up. Both keep a margin under the limits for the rig rolling on after the brake.
const SQUARE_NOSE: f64 = 0.12;
const SQUARE_SIDE: f64 = 0.8;
/// Pull-ups at most; after them the rig holds where it stands.
const PULL_UPS: u32 = 3;
/// A pull-up drives forward at least this far, metres, and gives up straightening after `PULL_MAX_M`.
const PULL_M: f64 = 14.0;
const PULL_MAX_M: f64 = 36.0;
/// Backing speed, m/s, far and near.
const BACK_FAST: f64 = 2.1;
const BACK_SLOW: f64 = 0.7;
/// Forward speed turning round, m/s.
const TURN_SPEED: f64 = 2.2;
/// The trailer's turn the tail's error asks for, at most, radians.
const PSI_MAX: f64 = 0.62;
/// The articulation the driver asks for, at most, radians.
const PHI_MAX: f64 = 0.7;
/// Beyond this articulation the rig is folding up: pull forward, radians.
const PHI_FOLD: f64 = 1.1;
/// Beyond this angle between the trailer and the place's axis backing is given up, radians.
/// A lot too short to straighten the rig in leaves the trailer up to about 70 degrees off.
const NOSE_MAX: f64 = 1.35;

fn wrap(a: f64) -> f64 {
    let t = std::f64::consts::TAU;
    (a + std::f64::consts::PI).rem_euclid(t) - std::f64::consts::PI
}

impl Backing {
    /// `origin` is the node, `axis` the way it faces (out over the lot).
    pub fn new(origin: [f64; 2], axis: [f64; 2], p: Params) -> Backing {
        Backing { phase: Phase::Turn, pulses: 0, wait: 0.0, p, origin, axis, right_turn: None, lane: 0.0, gate: None, bend: None, since: 0.0, travelled: 0.0, stalled_s: 0.0, folds: 0, pull_ups: 0, log: None }
    }

    fn v_axis(&self) -> [f64; 2] {
        [-self.axis[1], self.axis[0]]
    }

    /// Angle of a direction against the axis, positive towards the axis's right.
    fn ang(&self, d: [f64; 2]) -> f64 {
        let v = self.v_axis();
        (d[0] * v[0] + d[1] * v[1]).atan2(d[0] * self.axis[0] + d[1] * self.axis[1])
    }

    /// (u, v) of a point: metres along the axis from the node, and to its right.
    pub fn uv(&self, p: [f64; 2]) -> (f64, f64) {
        let (dx, dz) = (p[0] - self.origin[0], p[1] - self.origin[1]);
        let v = self.v_axis();
        (dx * self.axis[0] + dz * self.axis[1], dx * v[0] + dz * v[1])
    }

    pub fn done(&self) -> bool {
        self.phase == Phase::Hold
    }

    /// Reverses the chosen turn direction when a forward turn is blocked.
    pub fn flip_turn(&mut self) {
        self.right_turn = Some(!self.right_turn.unwrap_or(true));
        self.since = 0.0;
    }

    /// Sets the turn direction explicitly (e.g. from an obstacle-clearance check).
    /// Straighten the rig on a line `v` metres to the right of the axis (the axis itself is not free far enough out).
    pub fn set_lane(&mut self, v: f64) {
        self.lane = v;
    }

    /// Back on a line `v` metres to the right of the axis until the truck is past the nearest thing
    /// beside the axis, `u_near` metres out, then onto the axis: the axis passes too close to
    /// something for the truck, the line beside it does not.
    pub fn set_gate(&mut self, v: f64, u_near: f64) {
        self.gate = Some((v, u_near));
    }

    /// The line the tail is backed onto with the truck `u_truck` out: the gate's line until the truck
    /// is 5 m past the nearest thing, then over 8 m onto the axis.
    fn v_ref(&self, u_truck: f64) -> f64 {
        self.gate.map_or(0.0, |(v, u_near)| v * ((u_truck - (u_near - 13.0)) / 8.0).clamp(0.0, 1.0))
    }

    /// The gate's line, if one is set.
    pub fn gate_line(&self) -> Option<(f64, f64)> {
        self.gate
    }

    /// A short lot: the backing's own axis leans off the place's `true_axis` and crosses it `knee_m`
    /// out. The rig straightens on the leaning line (the lane), and the tail's path bends onto the
    /// place's axis round the crossing, at no more than about 2.9 degrees a metre.
    pub fn set_bend(&mut self, true_axis: [f64; 2], knee_m: f64) {
        let r = self.v_axis();
        let (tu, tv) = (true_axis[0] * self.axis[0] + true_axis[1] * self.axis[1], true_axis[0] * r[0] + true_axis[1] * r[1]);
        let m = tv / tu.max(0.3);
        let uk = knee_m * tu;
        let w = (m.abs() / (2.0 * 0.05)).clamp(3.0, 0.6 * uk);
        self.bend = Some((m, uk, w));
        self.lane = knee_m * tv;
    }

    /// The tail's path at `u` out: (metres right of the backing's axis, slope). Without a bend the axis.
    fn path(&self, u: f64) -> (f64, f64) {
        let Some((m, uk, w)) = self.bend else { return (0.0, 0.0) };
        let d = u - uk;
        if d >= w {
            (m * uk, 0.0)
        } else if d <= -w {
            (m * u, m)
        } else {
            (m * uk - m * (d - w) * (d - w) / (4.0 * w), -m * (d - w) / (2.0 * w))
        }
    }

    /// The trailer's angle and the tail's offset against the place's own axis at the node.
    fn square_err(&self, nose: f64, u_tail: f64, v_tail: f64) -> (f64, f64) {
        match self.bend {
            Some((m, _, _)) => (wrap(nose - m.atan()), (v_tail - m * u_tail) * m.atan().cos()),
            None => (nose, v_tail),
        }
    }

    /// The turn round the backing takes when nothing says otherwise: right (`true`) or left.
    pub fn preferred_turn(&self, i: &Input) -> bool {
        let head = self.ang(i.heading);
        // The side on which the turn ends nearer to the axis: a turn changes the lane by about two turning radii.
        let r = 12.0;
        let rr = [-i.heading[1], i.heading[0]];
        let end = |s: f64| self.uv([i.truck[0] + rr[0] * s * 2.0 * r, i.truck[1] + rr[1] * s * 2.0 * r]).1.abs();
        // Up to about three quarters of a half turn the short way round is the way; a truck that
        // faces the place turns to the side that brings it to the axis.
        if head.abs() < 2.4 { head < 0.0 } else { end(1.0) <= end(-1.0) }
    }

    /// Whether the turn round is still to be chosen.
    pub fn turn_open(&self) -> bool {
        self.phase == Phase::Turn && self.right_turn.is_none()
    }

    pub fn set_turn(&mut self, right: bool) {
        if self.right_turn.is_none() {
            self.right_turn = Some(right);
        }
    }

    /// Transitions from `Align` to `Reverse` early when the way ahead is blocked
    /// and the trailer is already straight enough to back.
    pub fn try_reverse_early(&mut self, i: &Input) -> bool {
        if self.phase != Phase::Align {
            return false;
        }
        let (u_tail, v_tail) = self.uv(i.tail);
        let head = self.ang(i.heading);
        let nose = self.ang(i.nose);
        let phi = wrap(head - nose);
        if u_tail > 12.0 && v_tail.abs() < 1.0 && phi.abs() < 0.65 && head.abs() < 0.75 && nose.abs() < 0.65 {
            self.enter(Phase::Reverse, "obstacle ahead, backing early", i);
            true
        } else {
            false
        }
    }

    /// Transitions to `Reverse` after `Unstick` backed away from a forward stall in `Align`/`Recover`.
    pub fn reverse_after_unstick(&mut self, i: &Input) -> bool {
        if matches!(self.phase, Phase::Align | Phase::Recover) && self.uv(i.tail).0 > 10.0 {
            self.enter(Phase::Reverse, "reversing after unstick", i);
            true
        } else {
            false
        }
    }

    /// Transitions to `Reverse` when there is no more room ahead, if the truck points out of
    /// the place and the rig is not folded; lining up further is not possible.
    pub fn reverse_out_of_room(&mut self, i: &Input) -> bool {
        let (head, nose) = (self.ang(i.heading), self.ang(i.nose));
        if matches!(self.phase, Phase::Align | Phase::Recover) && self.uv(i.tail).0 > 10.0 && head.abs() < 0.5 && wrap(head - nose).abs() < 0.9 && nose.abs() < NOSE_MAX - 0.1 {
            self.enter(Phase::Reverse, "no more room ahead", i);
            true
        } else {
            false
        }
    }

    /// Ends a pull-up early when the way ahead is closed: back in from where the rig stands.
    pub fn end_pull_up(&mut self, i: &Input) {
        if self.phase == Phase::PullUp {
            self.enter(Phase::Reverse, "no room to pull up further", i);
        }
    }

    fn enter(&mut self, phase: Phase, note: &str, i: &Input) {
        if self.phase != phase {
            let (u, v) = self.uv(i.tail);
            self.log = Some(format!("backing: {:?} -> {:?} ({note}); tail {u:.1} m out, {v:+.1} m right of the axis, trailer {:+.0} degrees off it", self.phase, phase, self.ang(i.nose).to_degrees()));
            self.phase = phase;
            self.since = 0.0;
            self.travelled = 0.0;
        }
    }

    /// Pure pursuit of a point, forward: steer for the controls.
    fn pursue(&self, i: &Input, target: [f64; 2]) -> f32 {
        let right = [-i.heading[1], i.heading[0]];
        let (dx, dz) = (target[0] - i.truck[0], target[1] - i.truck[1]);
        let (x, z) = (dx * right[0] + dz * right[1], dx * i.heading[0] + dz * i.heading[1]);
        let angle = if z <= 0.5 { self.p.max_steer.copysign(x) } else { (self.p.wheelbase * 2.0 * x / (x * x + z * z).max(1.0)).atan() };
        (angle / self.p.max_steer).clamp(-1.0, 1.0) as f32
    }

    fn speed_to(i: &Input, target: f64, forward: bool) -> (f32, f32) {
        // `target` is a speed in the direction of travel; `have` the same.
        let have = if forward { f64::from(i.speed) } else { -f64::from(i.speed) };
        if have > target + 0.25 {
            (0.0, ((have - target) * 0.5).clamp(0.15, 0.8) as f32)
        } else {
            (((target - have) * 0.35).clamp(0.0, 0.5) as f32, 0.0)
        }
    }

    pub fn step(&mut self, i: &Input) -> Cmd {
        self.since += i.dt;
        let (u_tail, v_tail) = self.uv(i.tail);
        let head = self.ang(i.heading);
        let nose = self.ang(i.nose);
        let phi = wrap(head - nose);
        // Standing on the throttle and not moving: something is in the way.
        let want_forward = self.phase != Phase::Reverse && self.phase != Phase::Hold;
        let _ = want_forward;
        match self.phase {
            Phase::Turn => {
                if self.right_turn.is_none() {
                    self.right_turn = Some(self.preferred_turn(i));
                }
                let right = self.right_turn.unwrap_or(true);
                if head.abs() < 0.35 {
                    self.enter(Phase::Align, "pointing out of the place", i);
                    return self.step(i);
                }
                let steer = if right { 1.0 } else { -1.0 } * 0.95;
                let (throttle, brake) = Self::speed_to(i, TURN_SPEED, true);
                self.gear_gate(i, false, Cmd { steer, throttle, brake, reverse: false, ..Cmd::default() })
            }
            Phase::Align => {
                self.travelled += f64::from(i.speed.max(0.0)) * i.dt;
                // Along the axis, drifting towards it.
                let (u_truck, v_truck) = self.uv(i.truck);
                let aim_u = u_truck + 12.0;
                let lane = if self.lane == 0.0 { self.v_ref(u_truck) } else { self.lane };
                let aim_v = lane + (v_truck - lane) * 0.2;
                let v = self.v_axis();
                let target = [self.origin[0] + self.axis[0] * aim_u + v[0] * aim_v, self.origin[1] + self.axis[1] * aim_u + v[1] * aim_v];
                let steer = self.pursue(i, target);
                let (throttle, brake) = Self::speed_to(i, 2.0, true);
                // Straight, and the tail near enough to the axis for the backing to take out the rest.
                let near = (v_tail - self.lane).abs() < 0.15 * u_tail && (self.bend.is_some() || v_tail.abs() < 0.3 * u_tail);
                let straight = (phi.abs() < 0.12 && head.abs() < 0.25 && nose.abs() < 0.3 && near)
                    || (u_tail > 26.0 && phi.abs() < 0.22 && head.abs() < 0.35 && nose.abs() < 0.4 && near);
                if self.travelled > 8.0 && straight && u_tail > 12.0 {
                    // Stand still, then shift to reverse.
                    if i.speed.abs() > 0.25 {
                        return Cmd { brake: 0.6, reverse: false, ..Cmd::default() };
                    }
                    self.enter(Phase::Reverse, "rig straight", i);
                    return self.step(i);
                }
                self.gear_gate(i, false, Cmd { steer, throttle, brake, reverse: false, ..Cmd::default() })
            }
            Phase::Reverse => {
                if u_tail <= STOP_U {
                    let (sq_nose, sq_side) = self.square_err(nose, u_tail, v_tail);
                    if (sq_nose.abs() > SQUARE_NOSE || sq_side.abs() > SQUARE_SIDE) && self.pull_ups < PULL_UPS {
                        self.pull_ups += 1;
                        self.enter(Phase::PullUp, "tail on the node, trailer not square", i);
                        return Cmd { brake: 1.0, reverse: true, ..Cmd::default() };
                    }
                    self.enter(Phase::Hold, "tail on the node", i);
                    return Cmd { brake: 1.0, reverse: true, ..Cmd::default() };
                }
                if phi.abs() > PHI_FOLD || nose.abs() > NOSE_MAX {
                    self.folds += 1;
                    self.enter(Phase::Recover, "the rig folded", i);
                    return self.step(i);
                }
                // Not moving while backing: blocked.
                let backing = -f64::from(i.speed);
                if self.since > 3.0 && backing < 0.1 && i.gear < 0 {
                    self.stalled_s += i.dt;
                } else {
                    self.stalled_s = 0.0;
                }
                if self.stalled_s > 2.5 {
                    self.stalled_s = 0.0;
                    self.enter(Phase::Recover, "blocked", i);
                    return self.step(i);
                }
                let look = (u_tail * 0.6 + 4.0).clamp(6.0, 22.0);
                let v_ref = self.v_ref(self.uv(i.truck).0);
                // Along the tail's path: its slope, and back onto it (without a bend the path is the axis).
                // The slope is taken 4 m on, where the tail is going: the trailer turns a few degrees a metre.
                let pv = self.path(u_tail).0;
                let ps = self.path((u_tail - 4.0).max(0.0)).1;
                let psi_want = ps.atan() + (v_tail - v_ref - pv).atan2(look).clamp(-PSI_MAX, PSI_MAX);
                let phi_want = (-2.0 * (psi_want - nose)).clamp(-PHI_MAX, PHI_MAX);
                let delta = (1.6 * (phi - phi_want)).clamp(-self.p.max_steer, self.p.max_steer);
                let target = if u_tail < 6.0 { BACK_SLOW } else { BACK_FAST };
                let (throttle, brake) = Self::speed_to(i, target, false);
                self.gear_gate(i, true, Cmd { steer: (delta / self.p.max_steer) as f32, throttle, brake, reverse: true, ..Cmd::default() })
            }
            Phase::Recover => {
                // Forward, the truck turning towards the trailer's line to unfold the rig.
                self.travelled += f64::from(i.speed.max(0.0)) * i.dt;
                let delta = (-1.2 * phi).clamp(-self.p.max_steer, self.p.max_steer);
                let (throttle, brake) = Self::speed_to(i, 1.6, true);
                if self.travelled > 10.0 || self.since > 14.0 {
                    if i.speed.abs() > 0.25 {
                        return Cmd { brake: 0.6, reverse: false, ..Cmd::default() };
                    }
                    if self.folds > 4 {
                        // Gave up: stay.
                        return Cmd { brake: 1.0, ..Cmd::default() };
                    }
                    self.enter(Phase::Align, "unfolded", i);
                    return self.step(i);
                }
                self.gear_gate(i, false, Cmd { steer: (delta / self.p.max_steer) as f32, throttle, brake, reverse: false, ..Cmd::default() })
            }
            Phase::PullUp => {
                // Forward on the axis itself: a rig pulled straight ahead straightens behind the truck
                // within about a trailer's length, and backing in again from straight takes little turning.
                self.travelled += f64::from(i.speed.max(0.0)) * i.dt;
                let (u_truck, v_truck) = self.uv(i.truck);
                let v = self.v_axis();
                // On a short lot, out along the tail's path (the bend, then the leaning line).
                let aim_u = u_truck + 12.0;
                let aim_v = self.path(aim_u).0 + (v_truck - self.path(u_truck).0) * 0.2;
                let target = [self.origin[0] + self.axis[0] * aim_u + v[0] * aim_v, self.origin[1] + self.axis[1] * aim_u + v[1] * aim_v];
                let steer = self.pursue(i, target);
                let (throttle, brake) = Self::speed_to(i, 1.6, true);
                let (pv, ps) = self.path(u_tail);
                let square = phi.abs() < 0.02 && wrap(nose - ps.atan()).abs() < 0.02 && wrap(head - self.path(u_truck).1.atan()).abs() < 0.03 && (v_tail - pv).abs() < 0.3;
                // Not moving forward: the way ahead is closed; back in from here.
                if self.since > 4.0 && i.speed < 0.1 && i.gear > 0 {
                    self.stalled_s += i.dt;
                } else {
                    self.stalled_s = 0.0;
                }
                if (self.travelled > PULL_M && square) || self.travelled > PULL_MAX_M || self.stalled_s > 2.5 {
                    if i.speed.abs() > 0.25 {
                        return Cmd { brake: 0.6, reverse: false, ..Cmd::default() };
                    }
                    self.stalled_s = 0.0;
                    self.enter(Phase::Reverse, "pulled up straight", i);
                    return self.step(i);
                }
                self.gear_gate(i, false, Cmd { steer, throttle, brake, reverse: false, ..Cmd::default() })
            }
            Phase::Hold => Cmd { brake: 1.0, reverse: true, ..Cmd::default() },
        }
    }

    /// While the gear is not the one wanted: stop, press the range button twice
    /// (Drive, Neutral, Reverse and back), then a little throttle takes the
    /// gearbox out of neutral into the range chosen.
    fn gear_gate(&mut self, i: &Input, reverse: bool, c: Cmd) -> Cmd {
        let right = if reverse { i.gear < 0 } else { i.gear > 0 };
        if right {
            self.pulses = 0;
            self.wait = 0.0;
            return c;
        }
        let mut out = Cmd { reverse, brake: 0.7, ..Cmd::default() };
        if i.speed.abs() > 0.4 {
            return out;
        }
        self.wait -= i.dt;
        if self.pulses < 2 {
            if self.wait <= 0.0 {
                out.gear_up = !reverse;
                out.gear_down = reverse;
                self.pulses += 1;
                self.wait = 0.6;
            }
        } else if self.wait < -0.8 {
            // The range did not take: start over.
            self.pulses = 0;
        } else {
            out.brake = 0.0;
            out.throttle = 0.15;
            out.steer = c.steer;
        }
        out
    }
}
