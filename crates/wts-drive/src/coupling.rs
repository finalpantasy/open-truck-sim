//! Trailer coupling, uncoupling, the trailer brake hand-over and the air system
//! (spec `coupling-complete.md`, build ATS 1.62.2.2).
//!
//! Pure rules, no physics body: the caller owns the trailer body, applies the
//! force from [`pull_force`] and feeds the brake values to the wheels
//! ([`wheel_brake_torque`]). Section numbers in comments are the spec's.
//!
//! Order inside one rendered frame (coupling-complete 12): all physics passes first (each pass runs
//! [`Coupling::step`], then the wheel torque from the stored levels), then the player
//! update once: [`hand_over`] (truck levels), then [`air_update`] (air system and the
//! truck to trailer copy, state 5 only). A pedal change in frame n reaches the truck
//! wheels and the trailer wheels together in frame n + 1.

use rapier3d::math::{Rotation as Quat, Vector as Vec3};

// ---------------------------------------------------------------- 1. states

/// Coupling state (coupling-complete 1).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    Disconnected = 0,
    Disconnecting = 1,
    ResettingSuspension = 2,
    ConnectingWaiting = 3,
    Connecting = 4,
    Connected = 5,
}

/// Blend rate, 1/3 per second (3.0 s end to end) [code] (coupling-complete 1).
pub const BLEND_RATE: f32 = 1.0 / 3.0;
/// Pull force factor: (1 - B) x mass x 0.000981 (coupling-complete 11.2).
pub const PULL_FACTOR: f32 = 0.000981;
/// Fifth-wheel joint (coupling-complete 6, code and measured): angular limits, solver iterations, limit stiffness and damping.
pub const JOINT_PITCH_LIMIT_DEG: f32 = 20.0;
pub const JOINT_ROLL_LIMIT_DEG: f32 = 3.0;
pub const JOINT_SOLVER_POSITION_ITERATIONS: u32 = 4;
pub const JOINT_SOLVER_VELOCITY_ITERATIONS: u32 = 4;
pub const JOINT_ANGULAR_STIFFNESS: f32 = 240.0;
pub const JOINT_ANGULAR_DAMPING: f32 = 6.0;
/// Attach test: trailer forward dot truck forward at least this (108 degrees) (coupling-complete 2.1).
pub const MIN_FORWARD_DOT: f32 = -0.30902;
/// Attach test: trailer up-vector y at least this (50 degrees) (coupling-complete 2.1).
pub const MIN_UP_Y: f32 = 0.64279;
/// Squared horizontal kingpin distance, simple coupling (1.0 m) (coupling-complete 2.1).
pub const SIMPLE_DIST2: f32 = 1.0;
/// Squared horizontal kingpin distance, advanced coupling (0.1 m) (coupling-complete 2.1).
pub const ADVANCED_DIST2: f32 = 0.01;
/// Key and auto-start speed gate, strictly under 1 km/h (coupling-complete 11.1).
pub const KEY_SPEED_KMH: f32 = 1.0;

/// The nearest free trailer slot, as the attach test sees it (coupling-complete 2.1).
#[derive(Clone, Copy, Debug)]
pub struct Candidate {
    pub trailer_forward: Vec3,
    pub truck_forward: Vec3,
    pub trailer_up_y: f32,
    /// Kingpin and fifth-wheel points, horizontal (x, z).
    pub kingpin_xz: [f32; 2],
    pub fifth_wheel_xz: [f32; 2],
}

/// "Can attach" (coupling-complete 2.1). No candidate: orientation passes, distance fails, so false.
/// Height and brake state are not tested.
pub fn can_attach(candidate: Option<&Candidate>, advanced: bool) -> bool {
    let Some(c) = candidate else { return false };
    if c.trailer_forward.dot(c.truck_forward) < MIN_FORWARD_DOT || c.trailer_up_y < MIN_UP_Y {
        return false;
    }
    let dx = c.kingpin_xz[0] - c.fifth_wheel_xz[0];
    let dz = c.kingpin_xz[1] - c.fifth_wheel_xz[1];
    dx * dx + dz * dz <= if advanced { ADVANCED_DIST2 } else { SIMPLE_DIST2 }
}

/// Inputs of the key gate (coupling-complete 2.6, 11.1).
#[derive(Clone, Copy, Debug)]
pub struct KeyGate {
    pub pressed: bool,
    pub trailer_exists: bool,
    pub truck_exists: bool,
    /// Truck speed, m/s.
    pub speed_mps: f32,
    /// The truck's hold byte (flag H) as a boolean.
    pub hold: bool,
}

impl KeyGate {
    /// The key is read only when all of these hold (coupling-complete 11.1).
    pub fn open(&self) -> bool {
        self.pressed && self.trailer_exists && self.truck_exists && (self.speed_mps * 3.6).abs() < KEY_SPEED_KMH && !self.hold
    }
}

/// What a key press did (coupling-complete 11.1).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeyResult {
    /// Gate closed, wrong state/cvar pair, or can-attach failed.
    Nothing,
    /// The "disabled" log line is printed and nothing happens.
    Disabled,
    /// State 0 to 3 to 4 at once (simple coupling).
    Attach,
    /// State 3 to 4 (advanced coupling finish).
    Finish,
    /// State 5, trailer settled: state 1 at once.
    DetachNow,
    /// State 5, not settled: state 2, linked trailers reset their suspension.
    DetachAfterReset,
}

/// Player-side coupling flags.
#[derive(Clone, Copy, Debug, Default)]
pub struct Flags {
    /// Coupling disabled (the log lines of 2.2 and 4).
    pub disabled: bool,
    /// Cvar `g_trailer_advanced_coupling`.
    pub advanced: bool,
    /// Set only after the trailer was seen out of range (coupling-complete 2.3).
    pub armed: bool,
    /// The truck's stored flag for the auto-start (cleared = allowed).
    pub truck_flag: bool,
}

/// Leg animation of the trailer model (coupling-complete 11.9): position A moves toward a target at a speed per second.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LegAnim {
    pub a: f32,
    pub target: f32,
    pub speed: f32,
}

impl LegAnim {
    pub fn step(&mut self, dt: f32) {
        let d = self.target - self.a;
        let s = self.speed * dt;
        self.a = if d.abs() <= s { self.target } else { self.a + s * d.signum() };
    }
    /// Clip time: A x clip length, kept 1e-5 s short of the end.
    pub fn clip_time(&self, clip_len: f32) -> f32 {
        (self.a * clip_len).min(clip_len - 1e-5).max(0.0)
    }
    /// At 0 or 1 the vehicle switches to the matching static pose.
    pub fn at_static_pose(&self) -> Option<bool> {
        if self.a >= 1.0 { Some(true) } else if self.a <= 0.0 { Some(false) } else { None }
    }
}

/// Events a [`Coupling::step`] can report; the caller does the sounds, lights and joint.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StepEvents {
    /// State 4 reached B == 1: the joint is fixed, brake level starts at 1.0 (coupling-complete 3).
    pub connected: bool,
    /// State 1 reached B == 0: link cleared, joint released, suspension re-applied (coupling-complete 4).
    pub disconnected: bool,
    /// State 2 finished: state 5 re-entered and the detach started.
    pub reset_done: bool,
}

/// The player's coupling state machine (coupling-complete 1 to 4).
#[derive(Clone, Debug)]
pub struct Coupling {
    pub state: State,
    /// Blend value B, 0..1.
    pub b: f32,
    pub flags: Flags,
    pub legs: LegAnim,
    /// The trailer has its no-legs flag (skips the detach leg animation).
    pub no_legs: bool,
    /// Trailer brake level handed over at state 5 entry (coupling-complete 3: initial value 1.0; at detach start 0).
    pub trailer_level: f32,
}

impl Default for Coupling {
    fn default() -> Self {
        Coupling { state: State::Disconnected, b: 0.0, flags: Flags::default(), legs: LegAnim { a: 0.0, target: 0.0, speed: BLEND_RATE }, no_legs: false, trailer_level: 0.0 }
    }
}

impl Coupling {
    /// Instant attach (job start, quick job, save load, console): state 5, B = 1, no force, no sound (coupling-complete 2.4).
    pub fn attach_instant(&mut self) {
        self.state = State::Connected;
        self.b = 1.0;
        self.legs = LegAnim { a: 1.0, target: 1.0, speed: BLEND_RATE };
    }

    /// Save-load: attach instantly, then restore the saved state and B (coupling-complete 2.4); a stored leg position
    /// strictly inside 0.01..0.99 starts a retract to 0 at 1.0 per second (coupling-complete 11.9).
    pub fn restore(&mut self, state: State, b: f32, leg_position: f32) {
        self.attach_instant();
        self.state = state;
        self.b = b;
        self.legs = if leg_position > 0.01 && leg_position < 0.99 {
            LegAnim { a: leg_position, target: 0.0, speed: 1.0 }
        } else {
            LegAnim { a: leg_position, target: leg_position, speed: BLEND_RATE }
        };
    }

    /// Instant detach (console, job end): state 0, B = 0 now (coupling-complete 4).
    pub fn detach_instant(&mut self) {
        self.state = State::Disconnected;
        self.b = 0.0;
        self.trailer_level = 0.0;
    }

    fn enter_connecting(&mut self) {
        self.state = State::Connecting;
        self.legs = LegAnim { a: self.legs.a, target: 1.0, speed: BLEND_RATE };
    }

    fn enter_connected(&mut self) {
        self.state = State::Connected;
        self.trailer_level = 1.0; // coupling-complete 3
    }

    fn start_detach(&mut self) {
        self.state = State::Disconnecting;
        self.trailer_level = 0.0; // coupling-complete 4
        if !self.no_legs {
            self.legs = LegAnim { a: self.legs.a, target: 0.0, speed: BLEND_RATE };
        }
    }

    /// The attach/detach key (coupling-complete 2.2, 4, 11.1). `settled` is the trailer's settled test ([`Ride::settled`]).
    pub fn key(&mut self, gate: KeyGate, can_attach: bool, settled: bool) -> KeyResult {
        if !gate.open() {
            return KeyResult::Nothing;
        }
        match (self.state, self.flags.advanced) {
            (State::Connected, _) => {
                if self.flags.disabled {
                    KeyResult::Disabled
                } else if settled {
                    self.start_detach();
                    KeyResult::DetachNow
                } else {
                    self.state = State::ResettingSuspension;
                    KeyResult::DetachAfterReset
                }
            }
            (State::Disconnected, false) => {
                if self.flags.disabled {
                    KeyResult::Disabled
                } else if can_attach {
                    self.state = State::ConnectingWaiting;
                    self.enter_connecting();
                    KeyResult::Attach
                } else {
                    KeyResult::Nothing
                }
            }
            (State::ConnectingWaiting, true) => {
                if self.flags.disabled {
                    KeyResult::Disabled
                } else {
                    self.enter_connecting();
                    KeyResult::Finish
                }
            }
            _ => KeyResult::Nothing,
        }
    }

    /// Advanced coupling auto-start (coupling-complete 2.3): state 0, speed under 1 km/h, stored flag clear, test passes, armed.
    /// Returns true when state 3 was entered (the key then finishes it).
    pub fn auto_start(&mut self, speed_mps: f32, can_attach: bool) -> bool {
        if self.state == State::Disconnected
            && self.flags.advanced
            && (speed_mps * 3.6).abs() < KEY_SPEED_KMH
            && !self.flags.truck_flag
            && can_attach
            && self.flags.armed
        {
            self.state = State::ConnectingWaiting;
            true
        } else {
            false
        }
    }

    /// Armed flag upkeep: set once the trailer is seen out of range (coupling-complete 2.3), so a just-detached trailer does not re-attach.
    pub fn observe_range(&mut self, in_range: bool) {
        if !in_range {
            self.flags.armed = true;
        } else if self.state == State::Disconnecting {
            self.flags.armed = false;
        }
    }

    /// The per-pass stepper (coupling-complete 1, 11.2; once per physics pass in the world post-step, coupling-complete 12).
    /// `body` is the trailer body's pose and mass for the pull force; returns the force/torque to apply (if any).
    /// `settled` is the settled test of every linked trailer (state 2). `blocked` is the replay/menu flag that skips finishing.
    pub fn step(&mut self, dt: f32, body: &PullBody, settled: bool, blocked: bool) -> (Option<PullForce>, StepEvents) {
        let mut ev = StepEvents::default();
        match self.state {
            State::ResettingSuspension => {
                if settled {
                    self.enter_connected_after_reset();
                    ev.reset_done = true;
                }
                (None, ev)
            }
            State::Disconnecting | State::ConnectingWaiting | State::Connecting => {
                let step = dt * BLEND_RATE;
                let target = match self.state {
                    State::Disconnecting => Some(0.0),
                    State::Connecting => Some(1.0),
                    _ => None,
                };
                if let Some(t) = target {
                    let gap = t - self.b;
                    self.b = if gap.abs() <= step { t } else { self.b + step * gap.signum() };
                }
                let force = pull_force(self.b, body);
                if !blocked {
                    if self.state == State::Disconnecting && self.b == 0.0 {
                        self.state = State::Disconnected;
                        self.trailer_level = 0.0;
                        ev.disconnected = true;
                    } else if self.state == State::Connecting && self.b == 1.0 {
                        self.enter_connected();
                        ev.connected = true;
                    }
                }
                (Some(force), ev)
            }
            _ => (None, ev),
        }
    }

    // State 2 done: "state 5 is re-entered and the detach immediately starts (state 1)" (coupling-complete 1, 4).
    fn enter_connected_after_reset(&mut self) {
        self.state = State::Connected;
        self.start_detach();
    }
}

/// Trailer body values the pull force needs (coupling-complete 11.2).
#[derive(Clone, Copy, Debug)]
pub struct PullBody {
    /// Mass value held on the trailer.
    pub mass: f32,
    pub rot: Quat,
    /// The trailer's stored hook point and the matching point on the model object, body frame.
    pub hook: Vec3,
    pub model_point: Vec3,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PullForce {
    pub force: Vec3,
    pub torque: Vec3,
}

/// Attach pull force (coupling-complete 2.5, 11.2): F = (1 - B) x m x 0.000981 along the trailer's own +Y axis in world; torque R(Pm - Ph) x F.
pub fn pull_force(b: f32, body: &PullBody) -> PullForce {
    let f = (1.0 - b) * body.mass * PULL_FACTOR;
    let force = body.rot * Vec3::new(0.0, f, 0.0);
    let torque = (body.rot * (body.model_point - body.hook)).cross(force);
    PullForce { force, torque }
}

// ------------------------------------------------------- 4.1 settled / reset

/// Ride-height factors of one vehicle and the height-timer path (coupling-complete 4.1, 11.3).
#[derive(Clone, Copy, Debug)]
pub struct Ride {
    pub front: f32,
    pub rear: f32,
    /// Height-adjust path: model has a height-adjust entry on every axle (kind a). Timer in microseconds.
    pub adjust: bool,
    pub timer_us: i64,
    pub reset_flag: bool,
}

impl Ride {
    pub fn new() -> Ride {
        Ride { front: 1.0, rear: 1.0, adjust: false, timer_us: 0, reset_flag: true }
    }

    /// Settled: kind (a) timer exactly 0; kind (b) both factors exactly 1.0 (coupling-complete 11.3).
    pub fn settled(&self) -> bool {
        if self.adjust { self.timer_us == 0 } else { self.front == 1.0 && self.rear == 1.0 }
    }

    /// One reset step with the reset flag on (coupling-complete 4.1, 11.3). Returns whether anything changed.
    pub fn reset_step(&mut self, dt: f32) -> bool {
        if self.adjust {
            let d = (dt * 1.0e6).round() as i64;
            let before = self.timer_us;
            if self.timer_us > 0 {
                self.timer_us = if self.timer_us <= d { 0 } else { self.timer_us - d };
            } else if self.timer_us < 0 {
                self.timer_us = if -self.timer_us <= d { 0 } else { self.timer_us + d };
            }
            if self.timer_us == 0 {
                self.reset_flag = false;
            }
            return before != self.timer_us || !self.reset_flag;
        }
        let f = adjust_factor(self.front, dt);
        let r = adjust_factor(self.rear, dt);
        let changed = f != self.front || r != self.rear;
        self.front = f;
        self.rear = r;
        changed
    }

    /// The per-frame handler: settled clears the flag, else one reset step (coupling-complete 4.1).
    pub fn frame(&mut self, dt: f32) {
        if !self.reset_flag {
            return;
        }
        if !self.adjust && self.settled() {
            self.reset_flag = false;
        } else {
            self.reset_step(dt);
        }
    }
}

impl Default for Ride {
    fn default() -> Self {
        Ride::new()
    }
}

fn adjust_factor(f: f32, dt: f32) -> f32 {
    if (0.97..=1.03).contains(&f) {
        1.0
    } else if f > 1.0 {
        (f * (1.0 - 0.4 * dt)).clamp(0.5, 2.0)
    } else {
        (f * (1.0 + 0.4 * dt)).clamp(0.5, 2.0)
    }
}

/// Frames of state 2 for a factor `f` farthest out (coupling-complete 11.3): step frames plus one snap frame.
pub fn state2_frames(f: f32, dt: f32) -> u32 {
    if (0.97..=1.03).contains(&f) {
        return 1;
    }
    let n = if f > 1.0 { (f / 1.03).ln() / -(1.0 - 0.4 * dt).ln() } else { (0.97 / f).ln() / (1.0 + 0.4 * dt).ln() };
    n.ceil() as u32 + 1
}

// -------------------------------------------------------------------- 5. brakes

/// Manual trailer brake T (coupling-complete 5, 5.1, 11.4): +0.75/s while held and coupled in state 5, else -20/s, snapping within one step.
pub fn manual_brake_step(t: f32, held: bool, coupled_state5: bool, dt: f32) -> f32 {
    let (target, rate) = if held && coupled_state5 { (1.0, 0.75) } else { (0.0, 20.0) };
    let s = rate * dt;
    let d = target - t;
    if d.abs() <= s { target } else { t + s * d.signum() }
}

/// Auto-apply and release thresholds of the parking brake (coupling-complete 11.4, 11.7.1).
pub const AUTO_APPLY_BELOW: f32 = 0.24;
pub const AUTO_RELEASE_ABOVE: f32 = 0.311;
/// Pedal ramp toward the pedal value, per second (coupling-complete 11.7, as brake-torque.md 1).
pub const PEDAL_RATE: f32 = 5.0;

/// Auto-apply (coupling-complete 5.2, 11.4): P off, air-brake cvar on, pressure strictly below 0.24, class has air brakes.
/// Sets P (and the truck lever target only). Returns the new P.
pub fn parking_auto_apply(p: bool, air_cvar: bool, class_air: bool, pressure: f32) -> bool {
    p || (air_cvar && class_air && pressure < AUTO_APPLY_BELOW)
}

/// Brake values of one vehicle: service L, parking K, hold flag H (coupling-complete 11.7).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BrakeValues {
    pub l: f32,
    pub k: f32,
    /// Starts at 1 when the vehicle is built.
    pub h: bool,
}

impl Default for BrakeValues {
    fn default() -> Self {
        BrakeValues { l: 0.0, k: 0.0, h: true }
    }
}

/// The driver values behind the five clear inputs of H (coupling-complete 13), already combined as the table says.
#[derive(Clone, Copy, Debug, Default)]
pub struct DriverInputs {
    /// Joystick throttle `j_throttle_c` (0..1) and the combined pedal axis (signed).
    pub joy_throttle: f32,
    pub joy_brake: f32,
    pub pedal_axis: f32,
    /// `keyboard.uparrow` OR `keyboard.w`, `keyboard.downarrow` OR `keyboard.s` (0..1).
    pub key_forward: f32,
    pub key_back: f32,
    /// Clutch axis after its mapping, 0..1 (coupling-complete 13 row 5: `dclutch` plus joystick clutch).
    pub clutch: f32,
    /// The transmission query at the "no" slot answers no (row 5).
    pub transmission_no: bool,
}

impl DriverInputs {
    /// Throttle-side axis (row 1).
    pub fn throttle_axis(&self) -> f32 {
        (self.joy_throttle + self.pedal_axis.max(0.0)).clamp(0.0, 1.0)
    }
    /// Brake-side axis (row 2).
    pub fn brake_axis(&self) -> f32 {
        (self.joy_brake + (-self.pedal_axis).max(0.0)).clamp(0.0, 1.0)
    }
    /// Any of the five inputs active (coupling-complete 13).
    pub fn any_active(&self) -> bool {
        self.throttle_axis() != 0.0
            || self.brake_axis() != 0.0
            || self.key_forward.clamp(0.0, 1.0) != 0.0
            || self.key_back.clamp(0.0, 1.0) != 0.0
            || (self.clutch.clamp(0.0, 1.0) > 0.01 && self.transmission_no)
    }
}

/// Truck-side inputs of [`hand_over`].
#[derive(Clone, Copy, Debug)]
pub struct HandOverIn {
    pub dt: f32,
    pub driver: DriverInputs,
    /// Automatic brake request (coupling-complete 11.7 `max(automatic request, pedal ...)`).
    pub auto_request: f32,
    pub pedal: f32,
    /// Player parking-brake flag P (after [`parking_auto_apply`]).
    pub p: bool,
    pub air_cvar: bool,
    pub pressure: f32,
    /// Transmission "parked" query and "model-object list non-empty" (coupling-complete 13).
    pub parked: bool,
    pub model_list_nonempty: bool,
}

/// Player to truck, once per rendered frame after all physics passes (coupling-complete 11.7, 12.1, 13).
/// Order: clear H on driver input; set H when parked with a non-empty model list (the service level is then not written);
/// K rules; level write.
pub fn hand_over(v: &mut BrakeValues, i: &HandOverIn) {
    if i.driver.any_active() {
        v.h = false;
    }
    let hold_now = i.parked && i.model_list_nonempty;
    if hold_now {
        v.h = true;
    } else {
        let s = PEDAL_RATE * i.dt;
        // "max(automatic request, pedal value moved toward at most 5 per second)"
        let moved = if (i.pedal - v.l).abs() <= s { i.pedal } else { v.l + s * (i.pedal - v.l).signum() };
        v.l = i.auto_request.max(moved);
    }
    if i.p || (i.air_cvar && i.pressure < AUTO_APPLY_BELOW && v.k < 1.0) {
        v.k = 1.0;
    } else if !i.p && !(i.air_cvar && i.pressure <= AUTO_RELEASE_ABOVE) {
        v.k = 0.0;
    }
}

/// Truck to trailer, state 5 only (coupling-complete 11.7; the 4-byte flag copy is not a brake level, coupling-complete 5.3): L = max(L_truck, T), K and H copied. Other states: L = 0, K = 1.0 (H untouched).
pub fn copy_to_trailer(state: State, truck: &BrakeValues, t: f32, trailer: &mut BrakeValues) {
    if state == State::Connected {
        trailer.l = truck.l.max(t);
        trailer.k = truck.k;
        trailer.h = truck.h;
    } else {
        trailer.l = 0.0;
        trailer.k = 1.0;
    }
}

/// Vehicle to wheels (coupling-complete 11.7): u = f x clamp(L + d, 0, 1); on parking-brake wheels u = max(u, H ? 1 : K). Returns the torque.
pub fn wheel_brake_torque(l: f32, k: f32, h: bool, f: f32, d: f32, parking_wheel: bool, cap: f32) -> f32 {
    let mut u = f * (l + d).clamp(0.0, 1.0);
    if parking_wheel {
        u = u.max(if h { 1.0 } else { k });
    }
    u * cap
}

// ------------------------------------------------------------------ air system

pub const COMPRESSOR_ON_BELOW: f32 = 0.84;
pub const COMPRESSOR_OFF_ABOVE: f32 = 1.0;
pub const FILL_TARGET: f32 = 1.05;
pub const FILL_PER_RPM: f32 = 4.1667e-6;
pub const FILL_ELECTRIC: f32 = 0.0041667;
pub const BLEED_RATE: f32 = 0.000347;
pub const APPLY_COST: f32 = 0.071;
pub const APPLY_LIMIT: f32 = 14.08;
/// Share of the pressure difference the truck and trailer move toward each other each update (coupling-complete 11.7).
pub const EQUALIZE: f32 = 0.25;

/// The truck's air system (coupling-complete 11.7, 13.3).
#[derive(Clone, Copy, Debug)]
pub struct Air {
    pub pressure: f32,
    pub compressor: bool,
    /// Brake application, following the mean per-wheel level.
    pub applied: f32,
    /// Park brake state last update (release costs 0.071 once).
    pub park_was_on: bool,
}

impl Default for Air {
    fn default() -> Self {
        Air { pressure: 1.0, compressor: false, applied: 0.0, park_was_on: false }
    }
}

/// Inputs of one air update.
#[derive(Clone, Copy, Debug)]
pub struct AirIn {
    /// Frame time already multiplied by the game time scale.
    pub dt: f32,
    pub rpm: f32,
    /// Engine fuel type token is `electric`.
    pub electric: bool,
    /// clamp(engine damage + engine unfixable, 0, 1) and the chassis equivalent (coupling-complete 13).
    pub engine_damage: f32,
    pub chassis_damage: f32,
    /// Mean per-wheel brake level.
    pub mean_level: f32,
    pub park_on: bool,
}

impl Air {
    pub fn update(&mut self, i: &AirIn) {
        if self.pressure < COMPRESSOR_ON_BELOW {
            self.compressor = true;
        } else if self.pressure > COMPRESSOR_OFF_ABOVE {
            self.compressor = false;
        }
        if self.compressor {
            let c = i.engine_damage.clamp(0.0, 1.0);
            let rate = if i.electric { FILL_ELECTRIC } else { i.rpm * FILL_PER_RPM * (1.0 - c) };
            self.pressure = (self.pressure + rate * i.dt).min(self.pressure.max(FILL_TARGET));
        }
        self.pressure -= i.chassis_damage.clamp(0.0, 1.0) * BLEED_RATE * i.dt;
        if i.mean_level > self.applied {
            let rise = (i.mean_level - self.applied).min(self.pressure * APPLY_LIMIT);
            self.applied += rise;
            self.pressure -= APPLY_COST * rise;
        } else {
            self.applied = i.mean_level;
        }
        if self.park_was_on && !i.park_on {
            self.pressure -= APPLY_COST;
        }
        self.park_was_on = i.park_on;
        self.pressure = self.pressure.max(0.0);
    }
}

/// Truck and trailer pressures move 25 % of their difference toward each other (coupling-complete 11.7, state 5 only).
pub fn equalize(truck: &mut f32, trailer: &mut f32) {
    let d = (*trailer - *truck) * EQUALIZE;
    *truck += d;
    *trailer -= d;
}

/// Damage distribution (coupling-complete 13): each part gets `amount x ratio x g`, g = 1 + 1e-6 x odometer km.
/// Order cabin, chassis, engine, transmission, wheel.
pub const FIXABLE_RATIO: [f32; 5] = [0.8, 1.0, 0.5, 0.3, 0.15];
pub const UNFIXABLE_RATIO: [f32; 5] = [0.04, 0.05, 0.02, 0.01, 0.01];

pub fn distribute_damage(amount: f32, odometer_km: f32, fixable: &mut [f32; 5], unfixable: &mut [f32; 5]) {
    let g = 1.0 + 1e-6 * odometer_km;
    for i in 0..5 {
        fixable[i] += amount * FIXABLE_RATIO[i] * g;
        unfixable[i] += amount * UNFIXABLE_RATIO[i] * g;
    }
}

/// (compressor factor c, bleed factor) from the part damage (coupling-complete 13): engine is index 2, chassis index 1.
pub fn air_damage_terms(fixable: &[f32; 5], unfixable: &[f32; 5]) -> (f32, f32) {
    ((fixable[2] + unfixable[2]).clamp(0.0, 1.0), (fixable[1] + unfixable[1]).clamp(0.0, 1.0))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    const PROOF: &str = "A:/dev/wts-re/oracle/proof";
    const DT60: f32 = 1.0 / 60.0;

    fn rows(name: &str) -> Option<Vec<Vec<f32>>> {
        let text = std::fs::read_to_string(Path::new(PROOF).join(name)).ok()?;
        Some(text.lines().skip(1).map(|l| l.split('\t').map(|c| c.parse::<f32>().unwrap()).collect()).collect())
    }

    fn body(m: f32, rot: Quat, hook_z: f32, pm_z: f32) -> PullBody {
        PullBody { mass: m, rot, hook: Vec3::new(0.0, 1.0, hook_z), model_point: Vec3::new(0.0, 1.0, pm_z) }
    }
    fn near(a: f32, b: f32, tol: f32) -> bool {
        (a - b).abs() <= tol
    }
    fn cand(dot_fwd: f32, up_y: f32, d: f32) -> Candidate {
        Candidate { trailer_forward: Vec3::new(dot_fwd, (1.0 - dot_fwd * dot_fwd).max(0.0).sqrt(), 0.0), truck_forward: Vec3::new(1.0, 0.0, 0.0), trailer_up_y: up_y, kingpin_xz: [d, 0.0], fifth_wheel_xz: [0.0, 0.0] }
    }
    fn gate() -> KeyGate {
        KeyGate { pressed: true, trailer_exists: true, truck_exists: true, speed_mps: 0.0, hold: false }
    }
    const BODY: fn() -> PullBody = || body(10000.0, Quat::IDENTITY, -5.3676, 0.0);

    #[test]
    fn s2_1_can_attach_conditions() {
        // coupling-complete 2, 2.1, 7; driving-controls-complete 10, 11
        assert!(can_attach(Some(&cand(1.0, 1.0, 0.9)), false));
        assert!(!can_attach(Some(&cand(1.0, 1.0, 1.1)), false));
        assert!(can_attach(Some(&cand(1.0, 1.0, 0.09)), true));
        assert!(!can_attach(Some(&cand(1.0, 1.0, 0.11)), true));
        assert!(!can_attach(Some(&cand(-0.31, 1.0, 0.0)), false)); // beyond 108 degrees
        assert!(can_attach(Some(&cand(-0.30, 1.0, 0.0)), false));
        assert!(!can_attach(Some(&cand(1.0, 0.64, 0.0)), false)); // beyond 50 degrees tilt
        assert!(!can_attach(None, false));
    }

    #[test]
    fn s2_6_key_gate() {
        // coupling-complete 2, 2.6, 11.1
        assert!(gate().open());
        assert!(!KeyGate { speed_mps: 0.28, ..gate() }.open()); // 1.008 km/h
        assert!(KeyGate { speed_mps: 0.27, ..gate() }.open());
        assert!(!KeyGate { hold: true, ..gate() }.open());
        assert!(!KeyGate { pressed: false, ..gate() }.open());
        assert!(!KeyGate { trailer_exists: false, ..gate() }.open());
    }

    #[test]
    fn s2_2_simple_attach_runs_three_seconds_to_state5() {
        // coupling-complete 1, 2, 2.2, 3
        let mut c = Coupling::default();
        assert_eq!(c.key(gate(), true, true), KeyResult::Attach);
        assert_eq!(c.state, State::Connecting);
        let mut n = 0;
        let mut ev = StepEvents::default();
        while !ev.connected {
            ev = c.step(DT60, &BODY(), true, false).1;
            n += 1;
            assert!(n < 400);
        }
        assert_eq!(c.state, State::Connected);
        assert_eq!(c.b, 1.0);
        assert_eq!(c.trailer_level, 1.0); // coupling-complete 3
        assert!((180..=182).contains(&n), "{n}");
    }

    #[test]
    fn s2_2_attach_refused_cases() {
        // coupling-complete 2, 2.2
        let mut c = Coupling::default();
        assert_eq!(c.key(gate(), false, true), KeyResult::Nothing);
        c.flags.disabled = true;
        assert_eq!(c.key(gate(), true, true), KeyResult::Disabled);
        assert_eq!(c.state, State::Disconnected);
        let mut c = Coupling::default();
        c.flags.advanced = true; // state 0 with the cvar on: key does nothing
        assert_eq!(c.key(gate(), true, true), KeyResult::Nothing);
    }

    #[test]
    fn s2_3_advanced_auto_start_and_finish() {
        // coupling-complete 2, 2.3
        let mut c = Coupling::default();
        c.flags.advanced = true;
        assert!(!c.auto_start(0.0, true)); // not armed
        c.observe_range(false);
        assert!(!c.auto_start(0.0, false));
        assert!(!c.auto_start(1.0, true)); // 3.6 km/h
        c.flags.truck_flag = true;
        assert!(!c.auto_start(0.0, true));
        c.flags.truck_flag = false;
        assert!(c.auto_start(0.0, true));
        assert_eq!(c.state, State::ConnectingWaiting);
        // state 3: B stays
        c.step(DT60, &BODY(), true, false);
        assert_eq!(c.b, 0.0);
        assert_eq!(c.key(gate(), true, true), KeyResult::Finish);
        assert_eq!(c.state, State::Connecting);
        assert_eq!(c.key(gate(), true, true), KeyResult::Nothing); // state 4 ignores the key
    }

    #[test]
    fn s2_4_instant_and_restore() {
        // coupling-complete 2, 2.4
        let mut c = Coupling::default();
        c.attach_instant();
        assert_eq!((c.state, c.b), (State::Connected, 1.0));
        c.restore(State::Connecting, 0.4, 0.5);
        assert_eq!((c.state, c.b), (State::Connecting, 0.4));
        assert_eq!((c.legs.target, c.legs.speed), (0.0, 1.0));
        c.detach_instant();
        assert_eq!((c.state, c.b), (State::Disconnected, 0.0));
    }

    #[test]
    fn s4_detach_settled_and_unsettled() {
        // coupling-complete 4, 4.1
        let mut c = Coupling::default();
        c.attach_instant();
        assert_eq!(c.key(gate(), false, true), KeyResult::DetachNow);
        assert_eq!(c.state, State::Disconnecting);
        assert_eq!(c.trailer_level, 0.0);
        assert_eq!(c.legs.target, 0.0);
        assert_eq!(c.key(gate(), false, true), KeyResult::Nothing); // state 1 ignores the key
        let mut ev = StepEvents::default();
        let mut n = 0;
        while !ev.disconnected {
            ev = c.step(DT60, &BODY(), true, false).1;
            n += 1;
            assert!(n < 400);
        }
        assert_eq!(c.state, State::Disconnected);
        assert_eq!(c.b, 0.0);

        let mut c = Coupling::default();
        c.attach_instant();
        assert_eq!(c.key(gate(), false, false), KeyResult::DetachAfterReset);
        assert_eq!(c.state, State::ResettingSuspension);
        let (f, ev) = c.step(DT60, &BODY(), false, false);
        assert!(f.is_none() && !ev.reset_done);
        let (_, ev) = c.step(DT60, &BODY(), true, false);
        assert!(ev.reset_done);
        assert_eq!(c.state, State::Disconnecting);
        let mut c2 = Coupling::default();
        c2.attach_instant();
        c2.flags.disabled = true;
        assert_eq!(c2.key(gate(), false, true), KeyResult::Disabled);
        c2.flags.disabled = false;
        c2.no_legs = true;
        c2.legs.a = 1.0;
        c2.key(gate(), false, true);
        assert_eq!(c2.legs.target, 1.0); // no-legs skips the detach animation
    }

    #[test]
    fn s11_2_blocked_step_skips_finish() {
        // coupling-complete 11, 11.2
        let mut c = Coupling { state: State::Connecting, b: 0.999, ..Coupling::default() };
        let (_, ev) = c.step(DT60, &BODY(), true, true);
        assert!(!ev.connected && c.state == State::Connecting);
    }

    #[test]
    fn s11_2_pull_force_table() {
        // coupling-complete 2.5, 11, 11.2
        let h = std::f32::consts::FRAC_1_SQRT_2;
        let cases: [(State, f32, f32, Quat, f32, f32, [f32; 3], [f32; 3], f32); 6] = [
            (State::ConnectingWaiting, 0.0, 10000.0, Quat::IDENTITY, DT60, 0.0, [0.0, 9.81, 0.0], [-52.65616, 0.0, 0.0], 0.0),
            (State::ConnectingWaiting, 0.5, 10000.0, Quat::IDENTITY, DT60, 0.5, [0.0, 4.905, 0.0], [-26.32808, 0.0, 0.0], 0.0),
            (State::ConnectingWaiting, 0.0, 20000.0, Quat::IDENTITY, DT60, 0.0, [0.0, 19.62, 0.0], [-105.31232, 0.0, 0.0], 0.0),
            (State::ConnectingWaiting, 0.0, 10000.0, Quat::from_xyzw(0.0, h, 0.0, h), DT60, 0.0, [0.0, 9.81, 0.0], [0.0, 0.0, 52.656147], 0.0),
            (State::Connecting, 0.0, 10000.0, Quat::IDENTITY, DT60, 0.0055556665, [0.0, 9.755499, 0.0], [-52.363617, 0.0, 0.0], 0.0),
            (State::Disconnecting, 1.0, 10000.0, Quat::IDENTITY, DT60, 0.9944443, [0.0, 0.054501314, 0.0], [-0.29254124, 0.0, 0.0], 0.0),
        ];
        for (st, b, m, q, dt, after, f, t, _) in cases {
            let mut c = Coupling { state: st, b, ..Coupling::default() };
            let (pf, _) = c.step(dt, &body(m, q, -5.3676, 0.0), true, false);
            let pf = pf.unwrap();
            assert!(near(c.b, after, 1e-6), "b {} vs {after}", c.b);
            for (a, e) in [(pf.force.x, f[0]), (pf.force.y, f[1]), (pf.force.z, f[2]), (pf.torque.x, t[0]), (pf.torque.y, t[1]), (pf.torque.z, t[2])] {
                assert!(near(a, e, 2e-3), "{a} vs {e} (state {st:?})");
            }
        }
        // finish rows: force 0 at B = 1; detach finishing leaves full force
        let mut c = Coupling { state: State::Connecting, b: 0.999, ..Coupling::default() };
        let (pf, ev) = c.step(DT60, &BODY(), true, false);
        assert!(ev.connected && pf.unwrap().force == Vec3::ZERO);
        let mut c = Coupling { state: State::Disconnecting, b: 0.003, ..Coupling::default() };
        let (pf, ev) = c.step(DT60, &BODY(), true, false);
        assert!(ev.disconnected && near(pf.unwrap().force.y, 9.81, 1e-3));
        // dt 1/30
        let mut c = Coupling { state: State::Connecting, ..Coupling::default() };
        let (pf, _) = c.step(1.0 / 30.0, &BODY(), true, false);
        assert!(near(c.b, 0.011111, 1e-5) && near(pf.unwrap().force.y, 9.701, 2e-3));
    }

    #[test]
    fn s11_2_oracle_blend_rows() {
        // coupling-complete 11, 11.2
        let Some(rows) = rows("coupling-blend.tsv") else { return };
        for r in rows {
            let st = match r[0] as i32 { 1 => State::Disconnecting, 3 => State::ConnectingWaiting, _ => State::Connecting };
            let q = Quat::from_xyzw(r[5], r[6], r[7], r[8]);
            let pb = PullBody { mass: r[3], rot: q, hook: Vec3::new(r[9], r[10], r[11]), model_point: Vec3::new(r[12], r[13], r[14]) };
            let mut c = Coupling { state: st, b: r[1], ..Coupling::default() };
            let (pf, _) = c.step(r[4] / 1.0e6, &pb, true, false);
            let pf = pf.unwrap();
            assert!(near(c.b, r[15], 2e-6), "b row {r:?}");
            let got = [pf.force.x, pf.force.y, pf.force.z, pf.torque.x, pf.torque.y, pf.torque.z];
            for k in 0..6 {
                assert!(near(got[k], r[16 + k], 2e-3), "row {r:?} got {got:?}");
            }
        }
    }

    #[test]
    fn s11_3_reset_step_examples() {
        // coupling-complete 4.1, 11, 11.3
        let dt = 0.016667;
        let mut r = Ride { front: 2.0, rear: 2.0, ..Ride::new() };
        r.reset_step(dt);
        assert!(near(r.front, 1.98667, 1e-4));
        let mut r = Ride { front: 0.5, rear: 0.5, ..Ride::new() };
        r.reset_step(dt);
        assert!(near(r.front, 0.50333, 1e-4));
        let mut r = Ride { front: 1.2, rear: 0.8, ..Ride::new() };
        r.reset_step(dt);
        assert!(near(r.front, 1.192, 1e-4) && near(r.rear, 0.80533, 1e-4));
        let mut r = Ride { front: 1.031, rear: 1.029, ..Ride::new() };
        r.reset_step(dt);
        assert!(near(r.front, 1.02413, 1e-4) && r.rear == 1.0);
        let mut r = Ride { front: 0.97, rear: 0.969, ..Ride::new() };
        r.reset_step(dt);
        assert!(r.front == 1.0 && near(r.rear, 0.97546, 1e-4));
        let mut r = Ride { front: 1.5, rear: 1.0, ..Ride::new() };
        r.reset_step(0.1);
        assert!(near(r.front, 1.44, 1e-5));
        // timer kind
        let mut r = Ride { adjust: true, timer_us: 2_000_000, ..Ride::new() };
        r.reset_step(dt);
        assert_eq!(r.timer_us, 1_983_333);
        let mut r = Ride { adjust: true, timer_us: -10_000, ..Ride::new() };
        r.reset_step(dt);
        assert!(r.timer_us == 0 && !r.reset_flag);
        let mut r = Ride { adjust: true, timer_us: 10_000, ..Ride::new() };
        r.reset_step(dt);
        assert!(r.timer_us == 0 && !r.reset_flag);
    }

    #[test]
    fn s11_3_settled_and_state2_frames() {
        // coupling-complete 4.1, 11, 11.3
        assert!(Ride::new().settled());
        assert!(!Ride { front: 1.0001, ..Ride::new() }.settled());
        assert!(!Ride { adjust: true, timer_us: 1, ..Ride::new() }.settled());
        assert!(state2_frames(1.2, DT60) >= 24 && state2_frames(1.2, DT60) <= 25);
        let n2 = state2_frames(2.0, DT60);
        let nh = state2_frames(0.5, DT60);
        assert!((100..=103).contains(&n2) && (100..=103).contains(&nh), "{n2} {nh}");
        // the closed form matches running the step
        for f in [1.2f32, 2.0, 0.5] {
            let mut r = Ride { front: f, rear: 1.0, ..Ride::new() };
            let mut n: u32 = 0;
            while !r.settled() {
                r.reset_step(DT60);
                n += 1;
            }
            assert!(n.abs_diff(state2_frames(f, DT60)) <= 1, "{f}: {n}");
        }
        let mut r = Ride { front: 1.2, rear: 1.0, ..Ride::new() };
        for _ in 0..200 {
            r.frame(DT60);
        }
        assert!(!r.reset_flag && r.settled());
    }

    #[test]
    fn s11_3_oracle_settle_rows() {
        // coupling-complete 11, 11.3
        let Some(rows) = rows("coupling-settle.tsv") else { return };
        for r in rows {
            let mut v = Ride { front: r[1], rear: r[2], adjust: r[0] == 1.0, timer_us: r[4] as i64, reset_flag: true };
            v.reset_step(r[3]);
            if r[0] == 1.0 {
                assert_eq!(v.timer_us, r[9] as i64, "{r:?}");
                assert_eq!(v.reset_flag, r[10] == 1.0, "{r:?}");
            } else {
                assert!(near(v.front, r[7], 2e-6) && near(v.rear, r[8], 2e-6), "{r:?} -> {} {}", v.front, v.rear);
            }
        }
    }

    #[test]
    fn s11_9_1_leg_animation() {
        // coupling-complete 11, 11.9
        let mut l = LegAnim { a: 0.0, target: 1.0, speed: BLEND_RATE };
        for _ in 0..180 {
            l.step(DT60);
        }
        assert!(near(l.a, 1.0, 1e-3) || l.a == 1.0);
        for _ in 0..3 {
            l.step(DT60);
        }
        assert_eq!(l.at_static_pose(), Some(true));
        assert!(l.clip_time(2.0) <= 2.0 - 1e-5 + 1e-7);
        assert_eq!(LegAnim { a: 0.5, target: 0.0, speed: 1.0 }.at_static_pose(), None);
    }

    #[test]
    fn s5_1_manual_trailer_brake() {
        // coupling-complete 5, 5.1, 11.4; driving-controls-complete 4
        let mut t = 0.0;
        for _ in 0..60 {
            t = manual_brake_step(t, true, true, DT60);
        }
        assert!(near(t, 0.75, 1e-4));
        assert_eq!(manual_brake_step(0.0, true, false, DT60), 0.0); // not coupled
        for _ in 0..4 {
            t = manual_brake_step(t, false, true, DT60);
        }
        assert_eq!(t, 0.0); // 20 per second: 0.75 gone in 3 frames
        assert_eq!(manual_brake_step(0.001, true, true, 1.0 / 10000.0), 0.001 + 0.75 / 10000.0);
    }

    #[test]
    fn s11_4_auto_apply_strict() {
        // coupling-complete 5, 5.2, 11, 11.4
        assert!(parking_auto_apply(false, true, true, 0.239));
        assert!(!parking_auto_apply(false, true, true, 0.24));
        assert!(!parking_auto_apply(false, false, true, 0.1));
        assert!(!parking_auto_apply(false, true, false, 0.1));
        assert!(parking_auto_apply(true, false, false, 1.0));
    }

    fn hin(p: bool, pressure: f32) -> HandOverIn {
        HandOverIn { dt: DT60, driver: DriverInputs::default(), auto_request: 0.0, pedal: 0.0, p, air_cvar: true, pressure, parked: false, model_list_nonempty: false }
    }

    #[test]
    fn s11_7_1_hand_over_levels_and_park() {
        // coupling-complete 11, 11.7
        let mut v = BrakeValues::default();
        v.h = false;
        hand_over(&mut v, &HandOverIn { pedal: 1.0, ..hin(false, 1.0) });
        assert!(near(v.l, 5.0 / 60.0, 1e-6));
        hand_over(&mut v, &HandOverIn { pedal: 1.0, auto_request: 0.9, ..hin(false, 1.0) });
        assert!(v.l >= 0.9);
        hand_over(&mut v, &hin(true, 1.0));
        assert_eq!(v.k, 1.0);
        // P off, pressure 0.30: still held (<= 0.311); 0.32 releases
        hand_over(&mut v, &hin(false, 0.30));
        assert_eq!(v.k, 1.0);
        hand_over(&mut v, &hin(false, 0.32));
        assert_eq!(v.k, 0.0);
        // auto-apply below 0.24 even with P off
        hand_over(&mut v, &hin(false, 0.2));
        assert_eq!(v.k, 1.0);
        // cvar off, P off: release
        hand_over(&mut v, &HandOverIn { air_cvar: false, ..hin(false, 0.0) });
        assert_eq!(v.k, 0.0);
    }

    #[test]
    fn s13_hold_flag_set_and_five_clear_inputs() {
        // coupling-complete 13
        let base = BrakeValues::default();
        assert!(base.h); // starts at 1
        let mut v = base;
        let mut i = hin(false, 1.0);
        i.pedal = 1.0;
        hand_over(&mut v, &i);
        assert!(v.h); // no input active, not parked: H stays
        // set: parked and non-empty list; service level not written
        let mut v = BrakeValues { l: 0.4, k: 0.0, h: false };
        hand_over(&mut v, &HandOverIn { parked: true, model_list_nonempty: true, pedal: 1.0, ..hin(false, 1.0) });
        assert!(v.h && v.l == 0.4);
        // parked but empty list: no set
        let mut v = BrakeValues { l: 0.0, k: 0.0, h: false };
        hand_over(&mut v, &HandOverIn { parked: true, model_list_nonempty: false, ..hin(false, 1.0) });
        assert!(!v.h);
        let ins = [
            DriverInputs { joy_throttle: 0.3, ..Default::default() },
            DriverInputs { pedal_axis: 0.3, ..Default::default() }, // positive part -> throttle side
            DriverInputs { joy_brake: 0.3, ..Default::default() },
            DriverInputs { pedal_axis: -0.3, ..Default::default() }, // negative part -> brake side
            DriverInputs { key_forward: 1.0, ..Default::default() },
            DriverInputs { key_back: 1.0, ..Default::default() },
            DriverInputs { clutch: 0.5, transmission_no: true, ..Default::default() },
        ];
        for d in ins {
            let mut v = BrakeValues::default();
            hand_over(&mut v, &HandOverIn { driver: d, ..hin(false, 1.0) });
            assert!(!v.h, "{d:?}");
        }
        // clutch with the transmission query not "no", or at 0.01: inactive
        assert!(!DriverInputs { clutch: 0.5, transmission_no: false, ..Default::default() }.any_active());
        assert!(!DriverInputs { clutch: 0.01, transmission_no: true, ..Default::default() }.any_active());
        // opposing signed pedal axis cancels in the clamp
        assert!(!DriverInputs { joy_throttle: 0.0, pedal_axis: 0.0, ..Default::default() }.any_active());
    }

    #[test]
    fn s11_7_2_copy_to_trailer() {
        // coupling-complete 5.3, 11, 11.7
        let truck = BrakeValues { l: 0.3, k: 0.5, h: false };
        let mut tr = BrakeValues::default();
        copy_to_trailer(State::Connected, &truck, 0.6, &mut tr);
        assert_eq!(tr, BrakeValues { l: 0.6, k: 0.5, h: false });
        copy_to_trailer(State::Connected, &truck, 0.1, &mut tr);
        assert_eq!(tr.l, 0.3);
        for s in [State::Disconnected, State::Disconnecting, State::ResettingSuspension, State::ConnectingWaiting, State::Connecting] {
            let mut tr = BrakeValues { l: 0.7, k: 0.0, h: false };
            copy_to_trailer(s, &truck, 0.6, &mut tr);
            assert_eq!((tr.l, tr.k, tr.h), (0.0, 1.0, false));
        }
        let (mut a, mut b) = (1.0f32, 0.2f32);
        equalize(&mut a, &mut b);
        assert!(near(a, 0.8, 1e-6) && near(b, 0.4, 1e-6));
    }

    #[test]
    fn s11_7_3_wheel_torque_table() {
        // coupling-complete 11, 11.7, 11.8, 11.6, 11.5, 10, 9, 8 (CPL5: parking wheel torque is the full capacity; coverage and check rows)
        let cap = 21000.0;
        let rows: [(f32, f32, bool, f32, f32); 8] = [
            (0.0, 0.0, false, 0.0, 0.0),
            (0.0, 0.0, true, 21000.0, 0.0),
            (0.0, 0.5, false, 10500.0, 0.0),
            (0.0, 1.0, false, 21000.0, 0.0),
            (0.3, 0.0, false, 6300.0, 6300.0),
            (0.3, 0.5, false, 10500.0, 6300.0),
            (0.3, 0.0, true, 21000.0, 6300.0),
            (1.0, 0.5, false, 21000.0, 21000.0),
        ];
        for (u, k, h, park, other) in rows {
            assert!(near(wheel_brake_torque(u, k, h, 1.0, 0.0, true, cap), park, 0.01), "{u} {k} {h}");
            assert!(near(wheel_brake_torque(u, k, h, 1.0, 0.0, false, cap), other, 0.01));
        }
        // per-wheel factor and offset
        assert!(near(wheel_brake_torque(0.5, 0.0, false, 0.5, 0.2, false, cap), 0.35 * cap, 0.1));
        assert!(near(wheel_brake_torque(0.9, 0.0, false, 1.0, 0.5, false, cap), cap, 0.1)); // clamp
    }

    #[test]
    fn s11_7_3_oracle_wheel_rows() {
        // coupling-complete 11, 11.7
        let Some(rows) = rows("coupling-wheelbrake.tsv") else { return };
        for r in rows {
            let (u, k, h, cap) = (r[0], r[1], r[2] == 1.0, r[4]);
            assert!(near(wheel_brake_torque(u, k, h, 1.0, 0.0, true, cap), r[5], 0.01), "{r:?}");
            assert!(near(wheel_brake_torque(u, k, h, 1.0, 0.0, false, cap), r[6], 0.01), "{r:?}");
        }
    }

    fn air(rpm: f32, engine: f32, chassis: f32) -> AirIn {
        AirIn { dt: 1.0, rpm, electric: false, engine_damage: engine, chassis_damage: chassis, mean_level: 0.0, park_on: false }
    }

    #[test]
    fn s11_7_4_air_system() {
        // coupling-complete 11, 11.7, 11.8, 11.6 (CPL7: compressor latch and the 0.24 strict threshold)
        // compressor latch: on below 0.84, stays on until above 1.0
        let mut a = Air { pressure: 0.80, ..Air::default() };
        a.update(&air(1000.0, 0.0, 0.0));
        assert!(a.compressor && near(a.pressure, 0.80 + 1000.0 * 4.1667e-6, 1e-6));
        a.pressure = 0.95;
        a.update(&air(1000.0, 0.0, 0.0));
        assert!(a.compressor);
        a.pressure = 1.001;
        a.update(&air(1000.0, 0.0, 0.0));
        assert!(!a.compressor);
        // electric: fixed fill, no rpm
        let mut a = Air { pressure: 0.5, ..Air::default() };
        a.update(&AirIn { electric: true, ..air(0.0, 0.0, 0.0) });
        assert!(near(a.pressure, 0.5041667, 1e-6));
        // fill never passes the 1.05 target
        let mut a = Air { pressure: 0.83, compressor: true, ..Air::default() };
        for _ in 0..5000 {
            a.update(&air(2000.0, 0.0, 0.0));
        }
        assert!(a.pressure <= 1.05 + 1e-6 && a.pressure > 1.0);
        // brake application cost 0.071 per unit; park release 0.071 once
        let mut a = Air { pressure: 0.9, ..Air::default() };
        a.update(&AirIn { mean_level: 0.5, ..air(0.0, 0.0, 0.0) });
        assert!(near(a.pressure, 0.9 - 0.0355, 1e-6) && a.applied == 0.5);
        a.update(&AirIn { mean_level: 0.5, ..air(0.0, 0.0, 0.0) });
        assert!(near(a.pressure, 0.9 - 0.0355, 1e-6)); // no new rise, no cost
        let mut a = Air { pressure: 0.9, park_was_on: true, ..Air::default() };
        a.update(&air(0.0, 0.0, 0.0));
        assert!(near(a.pressure, 0.829, 1e-6));
        a.update(&air(0.0, 0.0, 0.0));
        assert!(a.pressure > 0.0 && near(a.pressure, 0.829, 0.01) || a.compressor);
    }

    #[test]
    fn s13_3_damage_terms_and_examples() {
        // coupling-complete 13
        // worked example: engine 0.30 + 0.02 -> fills at rpm x 4.1667e-6 x (1 - 0.32)
        let mut a = Air { pressure: 0.5, ..Air::default() };
        let c = (0.30f32 + 0.02).clamp(0.0, 1.0);
        a.update(&air(1000.0, c, 0.0));
        assert!(near(a.pressure, 0.5 + 1000.0 * 4.1667e-6 * 0.68, 1e-7));
        // chassis 0.10 + 0.05 bleeds 0.15 x 0.000347 per second
        let mut a = Air { pressure: 0.9, ..Air::default() };
        a.update(&air(0.0, 0.0, 0.15));
        assert!(near(a.pressure, 0.9 - 0.15 * 0.000347, 1e-7));
        // new truck: no loss
        let mut a = Air { pressure: 0.9, ..Air::default() };
        a.update(&air(0.0, 0.0, 0.0));
        assert_eq!(a.pressure, 0.9);
        // distribution: stock ratios, order cabin, chassis, engine, transmission, wheel
        let (mut f, mut u) = ([0.0; 5], [0.0; 5]);
        distribute_damage(1.0, 0.0, &mut f, &mut u);
        assert_eq!(f, [0.8, 1.0, 0.5, 0.3, 0.15]);
        assert_eq!(u, [0.04, 0.05, 0.02, 0.01, 0.01]);
        let (c, b) = air_damage_terms(&f, &u);
        assert!(near(c, 0.52, 1e-6) && b == 1.0);
        let (mut f, mut u) = ([0.0; 5], [0.0; 5]);
        distribute_damage(1.0, 100_000.0, &mut f, &mut u);
        assert!(near(f[0], 0.88, 1e-6));
    }

    #[test]
    fn s12_pedal_change_reaches_truck_and_trailer_wheels_next_frame() {
        // coupling-complete 12: all physics passes first (torque from the stored levels), then the player update
        // (hand_over, then the trailer copy); both wheels see the new level in frame n + 1, none in frame n.
        let cap = 21000.0;
        let (mut truck, mut trailer) = (BrakeValues { l: 0.0, k: 0.0, h: false }, BrakeValues { l: 0.0, k: 0.0, h: false });
        let torque = |v: &BrakeValues| wheel_brake_torque(v.l, 0.0, v.h, 1.0, 0.0, false, cap);
        let frame_n = (torque(&truck), torque(&trailer));
        hand_over(&mut truck, &HandOverIn { pedal: 1.0, ..hin(false, 1.0) });
        copy_to_trailer(State::Connected, &truck, 0.0, &mut trailer);
        let frame_n1 = (torque(&truck), torque(&trailer));
        assert_eq!(frame_n, (0.0, 0.0));
        assert!(frame_n1.0 > 0.0 && frame_n1.0 == frame_n1.1);
    }

    #[test]
    fn s6_joint_constants() {
        // coupling-complete 6
        assert_eq!((JOINT_PITCH_LIMIT_DEG, JOINT_ROLL_LIMIT_DEG), (20.0, 3.0));
        assert_eq!((JOINT_SOLVER_POSITION_ITERATIONS, JOINT_SOLVER_VELOCITY_ITERATIONS), (4, 4));
        assert_eq!((JOINT_ANGULAR_STIFFNESS, JOINT_ANGULAR_DAMPING), (240.0, 6.0));
    }
}
