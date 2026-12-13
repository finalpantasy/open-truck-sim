//! The truck, following the M2 drivetrain behavior spec (a plain-language
//! document kept outside the repo; section numbers below are its sections).
//!
//! Stepping (2.1 to 2.3): a fixed step of 16,666 microseconds (60 Hz), at most
//! seven steps a frame ([`FrameClock`]), and three explicit vehicle sub-steps
//! a step. Each sub-step: steering, ground probes, suspension, powertrain
//! (engine torque from the last sub-step's engine speed, brakes, wheel spin
//! solved together with the tire bristles, gearbox speed, engine speed through
//! the clutch), drag, gravity, then the chassis velocity and pose.
//!
//! The chassis is one rigid body integrated here. The wheels are not bodies:
//! each is a suspension force plus a spin state (section 6). There is no
//! constraint pass yet, because nothing is jointed to the chassis (no cabin
//! body, no trailer); `rapier3d` supplies the math types and, through
//! `parry`, the ground ray casts.
//!
//! No wall clock, no threads, no hash-map order and no heap use in a tick:
//! the same inputs give the same states bit for bit.
//!
//! Every value the game files give is read by [`crate::data`]. Every value
//! that is a working value (a player setting's default, an open question
//! of the spec's section 9, or something the spec does not cover) is a field
//! of [`Tuning`], with the section and the spec's confidence mark.

use rapier3d::math::{Rotation as Quat, Vector as Vec3};
use wts_input::Controls;

use crate::collision::CollisionView;
use crate::data::{SuspensionClass, TrailerSpec, TruckSpec};
use crate::drivetrain_ctl;
use crate::air_brake;
use crate::mass;
use crate::drivetrain_engine::{self, Kind as EngineKind};
use crate::drivetrain_search::{self, SearchIn};
use crate::drivetrain_stall::{self, StallIn};
use crate::drivetrain_window::{self, WindowIn, WindowSpec};
use crate::state::{MAX_WHEELS, ReplayHash, TrailerState, TruckState};
use crate::trailer::{self, Body, Trailer};
use crate::translated::{self, spring_curve};
use crate::wheels::{self, DT, Forces, G, H, Pose, RPM, Wheel, WheelConsts, WheelInput, approach, sign};

pub mod contact; // collision hook: the truck against world obstacles (truck/contact.rs)
pub use crate::wheels::{STEP_US, SUBSTEPS};

/// Simulation steps per second (2.1).
/// The live speed-limiter speed, km/h (truck-drivetrain GBX-1 [code], `ocv-gb-lim`).
const SPEED_LIMITER_KMH: f32 = 104.607;

pub const TICK_HZ: u32 = 60;
/// The most frame time one frame may add, microseconds (2.1).
pub const MAX_FRAME_US: i64 = 100_000;
/// Most steps one frame runs (what the clamp above allows).
pub const MAX_STEPS_PER_FRAME: u32 = 7;

/// The physics frame is moved when the truck is this far from its origin, metres.
/// Seconds the starter cranks before the engine catches: an estimate (the engine def has no cranking time).
pub const CRANK_SECONDS: f32 = 1.2;
const REBASE_AT: f32 = 256.0;
/// The ground-item test runs each time this much simulated time has passed, seconds (gps-complete.md 15.1, read from
/// game memory and the executable).
pub const GROUND_PERIOD: f32 = 0.1;
/// Length of the ground-item ray, metres (15.1).
pub const GROUND_RAY_M: f32 = 4.0;
/// The ground-item ray starts this far above the truck origin along its own up axis, metres (15.1 pass 15).
pub const GROUND_RAY_UP_M: f32 = 1.0;
/// Most entries of a steering table: -70 to 70 degrees.
const STEER_TABLE: usize = 141;

/// Frame time to step count (2.1): frame time is clamped to 100 ms and added
/// to an accumulator; steps run while it is above zero. It may end below
/// zero, so the simulation can be up to one step ahead of real time.
#[derive(Debug, Clone, Copy, Default)]
pub struct FrameClock {
    accumulator_us: i64,
}

impl FrameClock {
    /// How many steps to run for a frame that took `frame_us` microseconds.
    pub fn steps(&mut self, frame_us: u64) -> u32 {
        self.accumulator_us += (frame_us.min(MAX_FRAME_US as u64)) as i64;
        let mut n = 0;
        while self.accumulator_us > 0 {
            self.accumulator_us -= STEP_US;
            n += 1;
        }
        n
    }
}

/// Where the steering command comes from (7.3, 7.4).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SteeringMode {
    /// Keyboard or gamepad: the command is a rate, with self-centering.
    Relative,
    /// Steering wheel: the command is the steering value itself.
    Absolute,
}

/// Working values. Nothing here is read from the game files. Marks are
/// the spec's: `[code]` seen in the game, `[inferred]` not confirmed; "ours"
/// means the spec does not cover it at all.
#[derive(Debug, Clone, PartialEq)]
pub struct Tuning {
    /// Share of `tank_size` on board. 6.7 gives 0.832 kg a liter `[code]`. 0.72 is the bench truck's
    /// fill as the mass spec reads it from stock's parked spring travel (`mass-and-centre` 5, `[measured]`).
    pub fuel_fraction: f32,
    /// `g_truck_stability`. Default 0.5 (truck-physics GA-2 [code]: the cvar's constructor default; profiles [data]).
    pub truck_stability: f32,
    /// `g_suspension_stiffness`. 6.2 `[code]`: default 1.
    pub suspension_stiffness: f32,
    /// Ground friction, longitudinal then lateral: static (`pt_static_friction`), then kinetic
    /// (`pt_dynamic_friction`). The compiled defaults every paved `game_substance` of
    /// `/material/material.db` uses (`tire-slip` 1 `[code]`, `[data]`): 0.9 and 0.85, 0.75 and 0.79.
    pub mu_static: [f32; 2],
    pub mu_kinetic: [f32; 2],
    /// The one tuning value for a stock behavior the specs do not explain (`tire-slip` 7 and 8.1):
    /// a stock tire that rolls carries 1.2 to 1.4 times its spring load along the wheel without
    /// breaking away, and breaks away by 1.7, while a sliding tire follows the law as read (0.9 static).
    /// Up to this ratio of bristle force over load a tire that has not broken away is treated as having
    /// no longitudinal slip (its bristle is a plain spring); past it the tire slides by the spec's law
    /// until its bristle carries less than the kinetic coefficient. At or under the static coefficient
    /// (0.9) it is off and the tire is the spec's alone. 0 (off) is the default: solved as 5.4 writes
    /// them, the spec's equations already keep a braked wheel rolling at 1.3 to 1.4 times its load
    /// (the bristle damping in the wheel's own equation lets the deflection pass the friction curve),
    /// and 1.2 to 1.7 here leaves 100 to 101 rows of 336 outside where off leaves 96
    /// (`docs/bench-drive.md`, "Pass 4").
    pub rolling_hold: f32,
    /// Ground rolling resistance over the reference road's: `crr / crr_ref`, `crr_ref` the road substance's (0.02), so 1 on road (GA-2, SP-4 [code]).
    pub crr_ratio: f32,
    /// Road wetness 0..1 at the start (5.2, GA-7.5): the one world rain wetness `w` (`Truck::set_wetness`). The app sets it each simulation step from the weather's
    /// rain and ceiling (`wts-app` `weather_feed.rs`, SW-9 closed); a caller with none leaves it 0 (dry). The tire wear value `X` is 0 for new tires [code].
    pub wetness: f32,
    /// The weather's air temperature, degrees C: the brakes start at it and cool toward it
    /// (behavior spec `brake-torque` 3.1, 3.2 `[code]`), and the engine temperature starts at it (N4). Its source is the weather sample's `temperature`
    /// (climate-env T3, T4; truck-physics GA-8 item 1), which the app gives each step (`weather_feed.rs`). `None` without one: brake fade is off (P = 1), the brake and engine
    /// temperatures are not stepped and the cold-idle boost is off, until a caller gives it (`Truck::set_air_temperature`).
    pub ambient_c: Option<f32>,
    /// `g_brake_intensity`. 5.7 `[code]`: default 1.
    pub brake_intensity: f32,
    /// `g_abs`. Default 1 (truck-physics GA-2 [code]; a fresh global config holds `g_abs "1"` [data]).
    pub abs: bool,
    /// `g_adaptive_shift`, the adaptive-shift setting `Q` (4.9.5 identity, GA-2 [code]): default 0.0.
    pub adaptive_shift: f32,
    /// `g_pedal_clutch_range`, the clutch range setting `q` (4.9.5 identity, GA-2 [code]): default 1.0.
    pub clutch_range: f32,
    /// `g_hill_brake_assist` (driving-controls-complete 2.2 [code]): stock default on.
    pub hill_brake_assist: bool,
    /// `g_use_speed_limiter` (truck-drivetrain GB-D2 [code]): the box upshifts near the limiter speed. Default 0:
    /// 522 of 529 stock profiles hold "0" (GA-2 [data]).
    pub speed_limiter: bool,
    /// `g_clutch_brake` (driving-controls-complete 8.4a DRV-02 [code]): stock default 0.
    pub clutch_brake: f32,
    /// Starting gear (brakes-shifts-coupling 2.5): the highest gear whose acceleration at full torque
    /// (half the engine's peak torque through the gear and final drive, over the rig's mass) is above
    /// this, m/s2, with a trailer coupled.
    pub start_accel_trailer: f32,
    /// The same without a trailer.
    pub start_accel_bobtail: f32,
    /// Brake torque over the spec's (5.7: 21000 N m times the balance factor, a wheel). 1: with no
    /// lag of our own the first 0.25 s of stock's `brake_full` and `brake_half` rise as ours does
    /// (about 1.2 m/s2 a frame at full pedal), at every brake intensity setting.
    pub brake_torque: f32,
    /// Time constant of each wheel's brake following its input upward, s; 0 for none. 0: stock's
    /// onset in `brake_full` needs no lag beyond what the tire model gives by itself.
    pub brake_rise: f32,
    /// The truck's brake fade also acts on the trailer's wheels (`brake-torque` 2: the torque product applies to every braked wheel). Off: the trailer's fade is 1 (`brakes-shifts-coupling` 1.3).
    pub trailer_brake_fade: bool,
    /// The fifth wheel's velocity solve runs once a physics step, after the three sub-steps (`brakes-shifts-coupling` 3.3; the slot sawtooth of `tire-slip` sixth pass 1).
    pub joint_per_step: bool,
    /// The automatic clutch (the controller moves the clutch): stock default `g_trans` 0, the simple automatic
    /// (driving-controls-complete 2.1 defaults, 8.1). Off only for a pedal-clutch gearbox, where 3.7 stall rules run.
    pub auto_clutch: bool,
    /// Engine wear `d` (the engine's two damage values summed; transmission damage does not enter, 3.6). 0 for M2.
    pub wear: f32,
    /// Steering sensitivity option `S` (7.3): the game's `c_rsteersens`, 0.4 in a fresh profile.
    /// Checked by the `turn` and `steer_*` scripts: the steering value rises as the stock curve does.
    pub steer_sensitivity: f32,
    /// `g_steer_autocenter` (GA-2 [code]): the steering controller's autocenter flag, set when the cvar is not 0; default 1.
    pub autocenter: bool,
    /// Rate limit `R` of wheel steering, steering units a second: the profile control constant `c_asteersens`,
    /// 2.4 in 461 of 462 stock profiles (GA-2, 7.4 [code]+[data]).
    pub wheel_rate: f32,
    /// `g_trailer_stability`: metres the trailer's centre of mass is lowered. 8.4; default 0.5 (GA-2 [code]).
    pub trailer_stability: f32,
    /// `g_anti_slip`: stock default is on (GA-2 [code]); slip and yaw requests and the throttle limit per GA-7.1 (`anti_slip::step`).
    pub anti_slip: bool,
    /// `g_auto_diff_lock` (N2, default 0): the lock engages itself after 1 s of spin from a standstill.
    pub auto_diff_lock: bool,
    /// `g_cabin_suspension_stiffness`. 6.6 `[code]`: default 1. Kept for callers: the cabin's own springs are not simulated, so it changes nothing yet.
    pub cabin_suspension_stiffness: f32,
    /// `g_bumps`. 6.4 `[code]`: default 1. Kept for callers: the road bump value is 0 here, so it changes nothing yet.
    pub bumps: f32,
    /// Nominal air pressure of the chassis (`brake-torque` 9.5); 0 (the default) leaves the air model off. `TruckSpec` does not carry it yet.
    pub air_nominal: f32,
}

impl Default for Tuning {
    fn default() -> Self {
        Tuning {
            fuel_fraction: 0.72,
            truck_stability: 0.5,
            suspension_stiffness: 1.0,
            mu_static: [0.9, 0.85],
            mu_kinetic: [0.75, 0.79],
            rolling_hold: 0.0,
            crr_ratio: 1.0,
            wetness: 0.0,
            ambient_c: None,
            brake_intensity: 1.0,
            abs: true,
            adaptive_shift: 0.0,
            clutch_range: 1.0,
            hill_brake_assist: true,
            speed_limiter: false,
            clutch_brake: 0.0,
            start_accel_trailer: 3.0,
            start_accel_bobtail: 5.0,

            brake_torque: 1.0,
            brake_rise: 0.0,

            trailer_brake_fade: false,
            joint_per_step: true,

            auto_clutch: true,
            wear: 0.0,
            steer_sensitivity: 0.4,
            autocenter: true,
            wheel_rate: 2.4,

            trailer_stability: 0.5,
            anti_slip: true,
            auto_diff_lock: false,
            cabin_suspension_stiffness: 1.0,
            bumps: 1.0,
            air_nominal: 0.0,
        }
    }
}

/// Seconds from the pedal to the pull-away gear (see `Phase::Opening`).
const PULL_AWAY_WAIT: f32 = 14.0 / 60.0;
/// Electric engine-brake helper `X` of 3.8: open, stubbed (no invented value).
const ELECTRIC_BRAKE_X: f32 = 0.0;

/// `K_b` of brake-torque.md section 2: `max(0, g_brake_intensity)`.
fn brake_k_b(intensity: f32) -> f32 {
    intensity.max(0.0)
}

/// D, N, R of the automatic.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Range {
    Reverse,
    Neutral,
    #[default]
    Drive,
}

/// Dynamic & drivetrain state needed to resume a truck mid-drive (`save` hook).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ResumeState {
    pub orientation: [f32; 4],
    pub velocity: [f32; 3],
    pub angular_velocity: [f32; 3],
    pub gear: i32,
    pub range: Range,
    pub rpm: f32,
    pub stalled: bool,
    pub brake_temp: f32,
    pub steer: f32,
}

impl Default for ResumeState {
    fn default() -> Self {
        Self {
            orientation: [0.0, 0.0, 0.0, 1.0],
            velocity: [0.0; 3],
            angular_velocity: [0.0; 3],
            gear: 0,
            range: Range::Drive,
            rpm: 600.0,
            stalled: false,
            brake_temp: 30.0,
            steer: 0.0,
        }
    }
}

/// Where an automatic shift is (4.8).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    /// No shift: the clutch closes (in gear) or stays open (neutral).
    Steady,
    /// The clutch is opening.
    Opening,
    /// Clutch open, old ratio still selected.
    Waiting,
}


/// Constants worked out once from the spec and the tuning.
#[derive(Debug, Clone, Copy)]
struct Consts {
    /// Chassis body: kerb weights plus fuel. This is what rests on the wheel springs.
    mass: f32,
    /// The cabin's mass: moved by the chassis along and across it, not carried by the wheel springs.
    cabin: f32,
    /// Where the cabin joint holds the chassis, chassis frame.
    cabin_joint: Vec3,
    com: Vec3,
    inv_inertia: Vec3,
    drag: f32,
    // Engine.
    t_max: f32,
    resistance: f32,
    idle: f32,
    i_engine: f32,
    i_trans: f32,
    k_neutral: f32,
    k_gear: f32,
    /// Shift hold throttle `h` of GB-T: the zero-torque throttle at the mean of the four low/high gear range values, found at load.
    hold_throttle: f32,
    turbo_rate: f32,
    // Driveline.
    final_drive: f32,
    driven: f32,
    c_trans: f32,
    c_retarder: f32,
    /// Tires, dampers, brake curve.
    wheel: WheelConsts,
    /// Working point of the springs (6.2).
    work: f32,
    // Steering.
    lock_deg: f32,
    /// Wheelbase (`TruckSpec::chassis_wheelbase`), metres: the anti-slip yaw reference.
    wheelbase: f32,
    table_n: usize,
}

/// Engine (oil) temperature and the cold-idle boost it drives (A 3.4, N4, N6.3): seeded from the air temperature only when this is on.
/// open: RUN ENGINE-TEMP-READY. The rows are tagged code and TP-03 is closed, but none is a [READY] row of the GA passes, so the air
/// temperature feeds the brakes alone and the engine temperature stays unset (idle stays at its plain value).
pub const ENGINE_TEMP_FROM_AIR: bool = false;

/// One truck in the simulation.
pub struct Truck {
    spec: TruckSpec,
    tuning: Tuning,
    c: Consts,
    /// Absolute forward gear ratios, worked out once at load so the gear search (GB-S) does not allocate in the step.
    ratios_abs: Vec<f32>,
    /// Torque fraction every 100 rev/min (3.1).
    torque_table: Vec<f32>,
    steer_table: [[f32; STEER_TABLE]; MAX_WHEELS],
    /// World position of the physics frame's origin.
    frame_origin: [f64; 3],
    /// Chassis origin in the physics frame.
    pos: Vec3,
    rot: Quat,
    linvel: Vec3,
    angvel: Vec3,
    wheels: [Wheel; MAX_WHEELS],
    wheel_count: usize,
    /// Chassis-frame points that may touch the ground.
    body_points: [Vec3; 8],
    // Engine.
    engine_omega: f32,
    throttle_eff: f32,
    /// The pedal as the engine sees it: filtered, and 0 through an automatic gear change.
    pedal: f32,
    /// A gear-to-gear change is under way: set when it begins, cleared once the clutch is closed again.
    shifting: bool,
    limiter_cut: bool,
    /// The driver switched the engine off (key): it does not restart by itself.
    key_off: bool,
    /// Seconds of cranking left after the driver asked for the engine on; 0 when not cranking.
    crank: f32,
    stalled: bool,
    /// Pulling away from rest: set when the gearbox leaves neutral at a standstill, cleared when
    /// the clutch has closed.
    launching: bool,
    /// Seconds the pull-away has sat with the engine under 0.8 x idle and the truck not moving forward.
    bogged: f32,
    /// Clutch output-side speed and its filtered copy (3.7).
    w_c: f32,
    w_cf: f32,
    drive_torque: f32,
    engine_brake_level: f32,
    /// The engine-brake level that counts this tick: `engine_brake_level` when the throttle, clutch and gear tests pass (driving-controls-complete 5), else 0.
    engine_brake_eff: f32,
    /// Hill-brake latch `H` (driving-controls-complete 2.2).
    hill_latch: f32,
    /// H-shifter clutch input `c` and clutch-brake input `u` of this tick (driving-controls-complete 8.4a, DRV-02).
    clutch_c: f32,
    clutch_u: f32,
    retarder_level: f32,
    // Gearbox.
    range: Range,
    gear: i32,
    target_gear: i32,
    phase: Phase,
    wait: f32,
    /// Clutch pedal value the controller holds: 1 is open.
    clutch: f32,
    lockout: f32,
    /// Controller throttle and its hold timer (4.6).
    ctl_throttle: f32,
    ctl_hold: f32,
    kick_armed: bool,
    /// Engine speed of the last frame and whether it fell this frame (GB-C5).
    rpm_last: f32,
    rpm_falling: bool,
    /// The kickdown flag (GB-K3): set when armed and f > 0.99, cleared by the next gear search.
    kickdown: bool,
    /// The brake pedal of the last two ticks, newest first: the brakes get the oldest.
    brake_line: f32,
    brake_now: f32,
    prev_speed: f32,
    accel: f32,
    // Brakes and steering.
    brake_temp: f32,
    steer: f32,
    steering_mode: SteeringMode,
    body_touched: bool,
    /// Index of the running sub-step in the physics step.
    sub: u32,
    tick: u64,
    hash: ReplayHash,
    /// Time since the last ground-item test, seconds ([`GROUND_PERIOD`]).
    ground_clock: f32,
    ground_checks: u32,
    ground_item: u64,
    ground_hit: bool,
    /// Fifth-wheel point, chassis frame (8.3).
    fifth_wheel: Vec3,
    trailer: Option<Trailer>,
    /// Brake air pressure (`brake-torque` 9.5).
    air: air_brake::AirState,
    /// Differential lock (4.5).
    diff_lock: bool,
    /// The automatic lock's timer and the engine (oil) temperature (`truck_heat`).
    heat: crate::truck_heat::Heat,
    // Anti-slip (5.7, GA-7.1): the persistent brake request `q` per wheel and the throttle limit `m`.
    slip_extra: [f32; MAX_WHEELS],
    throttle_limit: f32,
    /// truck-physics-complete N8.1 rest anchors, one per wheel; nothing consumes them yet (the solver joint is RUN TP-25).
    anchors: [crate::rest_anchor::RestAnchor; MAX_WHEELS],
    /// Drive torque the driven wheels got in the last sub-step, after the anti-slip limit (the anti-slip step reads it).
    torque_sent: f32,
    /// Road wetness `w` (GA-7.5) and the weather grip factor `W` from it (5.2), stepped once a step.
    wetness: f32,
    weather: f32,
}

/// Engine torque at effective throttle `u` and lookup speed `w` (3.6), before wear: `drivetrain_engine::engine_torque`
/// (`resistance` already carries `k_tv`).
fn engine_torque(table: &[f32], t_max: f32, resistance: f32, u: f32, w: f32) -> f32 {
    drivetrain_engine::engine_torque(table, t_max, resistance, 1.0, u, w, 0.0, false, 0.0)
}

/// The Tracy zone of a tick. Tracy builds a zone's source location on the heap
/// the first time its call site runs, so the one call site lives here and
/// [`Truck::new`] runs it once: no tick allocates, the first included.
fn tick_zone() -> wts_trace::tracy_client::Span {
    wts_trace::tracy_client::span!("truck_tick")
}

impl Truck {
    /// Puts a truck with its origin at `position` (world), facing `heading`
    /// (a direction on the ground plane, x and z), standing still in Drive.
    pub fn new(spec: TruckSpec, tuning: Tuning, position: [f64; 3], heading: [f64; 2]) -> Truck {
        translated::log_path();
        let frame_origin = position.map(f64::floor);
        let pos = Vec3::new((position[0] - frame_origin[0]) as f32, (position[1] - frame_origin[1]) as f32, (position[2] - frame_origin[2]) as f32);
        // The chassis looks along -Z: a yaw of `a` turns that to (-sin a, 0, -cos a).
        let yaw = (-heading[0] as f32).atan2(-heading[1] as f32);
        let rot = Quat::from_scaled_axis(Vec3::new(0.0, yaw, 0.0));
        let ph = spec.physics;
        let e = &spec.engine;

        // Mass, centre of mass and inertia of the chassis body (behavior spec `mass-and-centre`
        // 2 to 4, which replaces 6.7's centre of mass): the kerb weights plus fuel in whole 2 kg,
        // the centre of mass where the axles carry exactly their kerb weights, at height
        // `cog_height / 2` at the default stability setting. The cabin's mass is not part of it.
        // `mass-and-centre` 11.3 (fuel), 11.4 (z_cg), 11.5 (k_cls, y_cg), 11.7 (inertia): through `mass.rs`.
        let k_cls = mass::k_cls(matches!(spec.suspension_class, SuspensionClass::Standard | SuspensionClass::Sport));
        let kind = if e.electric { mass::FuelKind::Electric } else { mass::FuelKind::Diesel };
        let fuel = mass::fuel_mass_for(kind, spec.tank_liters, tuning.fuel_fraction.clamp(0.0, 1.0), 0.0, 0.0);
        let mass = spec.mass_kg + fuel;
        let t = tuning.truck_stability;
        let cog = mass::truck_y_cg(spec.cog_height, k_cls, t);
        let kerb: Vec<f32> = spec.axles.iter().map(|x| x.kerb_load_kg).collect();
        let axle_z: Vec<f32> = spec.axles.iter().map(|x| x.z).collect();
        let z_cg = translated::z_cg(&kerb, &axle_z, 2 * spec.axles.len()).filter(|z| z.is_finite()).unwrap_or(0.0);
        let a = ((t - 0.5) * k_cls * spec.cog_height).abs();
        // ocv-mass-inertia-length: first wheel to last wheel; axles carry one z, so the axle span for stock trucks.
        let len = translated::inertia_length(&axle_z);
        let inertia = mass::chassis_inertia(mass, len, a, z_cg);
        let inertia = Vec3::new(inertia[0], inertia[1], inertia[2]);

        // Engine table, 3.1: one sample every 100 rev/min, scaled by the drivetrain loss.
        let last_point = e.curve.last().map_or(0.0, |p| p.0);
        let reach = (1.1 * e.rpm_limit).max(3000.0).max(last_point);
        let loss = drivetrain_engine::loss_scale(e.torque_nm, e.drivetrain_loss);
        let torque_table: Vec<f32> = drivetrain_engine::fill_curve(&e.curve, (reach / 100.0).ceil() as usize + 1).into_iter().map(|f| f * loss).collect();
        let resistance = e.resistance_torque * ph.thrust_characteristic_viscosity_factor;
        let idle = e.rpm_idle / RPM;
        let i_engine = e.flywheel_inertia * ph.inertia_scaling_const;

        // Driveline.
        let driven = spec.axles.iter().take(MAX_WHEELS / 2).filter(|x| x.powered).count() as f32 * 2.0;
        let c_trans = 0.18 * ph.transmission_viscosity_factor;
        let rolling = (0.001 * spec.tires.roll_resistance).clamp(0.001, 0.02);
        let wheel_viscous = 0.1 * ph.wheel_viscosity_factor;

        // Holding throttles of the idle governor: truck-physics-complete 3.5 step 1 `[code]` (Ridders search in
        // [0.0001, 0.8], `drivetrain_engine::holding_throttle_*`). The search runs at `rpm_idle` (the setup-time
        // effective idle is not read: warm value). `m` of the load estimate is the truck's own mass: the spec says
        // the helper value "a vehicle mass" was not read (stub; truck-drivetrain Round 3).
        let ktv = ph.thrust_characteristic_viscosity_factor;
        let k_neutral = drivetrain_engine::holding_throttle_neutral(&torque_table, e.torque_nm, e.resistance_torque, ktv, e.rpm_idle);
        let wheels_all = spec.axles.len().min(MAX_WHEELS / 2) as f32 * 2.0;
        let g1 = spec.gearbox.forward[0].min(-spec.gearbox.reverse.first().copied().unwrap_or(-spec.gearbox.forward[0]));
        let load = drivetrain_engine::in_gear_load(idle, spec.gearbox.final_drive, g1, ph.wheel_viscosity_factor, wheels_all, 5.5, spec.mass_kg, rolling);
        let k_gear = drivetrain_engine::holding_throttle_gear(&torque_table, e.torque_nm, e.resistance_torque, ktv, e.rpm_idle, load, g1);
        let range_mean = 0.25 * (e.rpm_range_low_gear.0 + e.rpm_range_low_gear.1 + e.rpm_range_high_gear.0 + e.rpm_range_high_gear.1);
        let hold_throttle = drivetrain_engine::holding_throttle_neutral(&torque_table, e.torque_nm, resistance, 1.0, range_mean);

        // Weather factor `W` (5.2, GA-7.5): stepped from the road wetness each step (`Truck::weather`); the grip, viscous and brake
        // values here are the dry ones (W = 1) and the sub-steps scale them.
        let grip = spec.tires.grip_factor;

        let (rebound, high_speed) = match spec.suspension_class {
            SuspensionClass::Standard => (0.4, 0.7),
            SuspensionClass::Sport => (0.5, 0.5),
            SuspensionClass::Bus => (0.4, 0.8),
            SuspensionClass::Heavy => (1.0, 1.0),
        };
        // 7.6: `N_deg` is `max_steering_angle` as given; the table runs over whole degrees out to
        // the first one at or past it, so a fractional lock reads between its last two entries.
        let lock_deg = spec.max_steering_angle.clamp(1.0, ((STEER_TABLE - 1) / 2) as f32);
        let table_n = (lock_deg.ceil() as usize).clamp(1, (STEER_TABLE - 1) / 2);
        let w0 = (0.5 + 4.5e-9 * spec.mass_kg).min(0.68);
        let work = ((1.0 - tuning.suspension_stiffness) * k_cls * (w0 - 0.5) + 0.5).clamp(0.01, 0.99);
        let c = Consts {
            mass,
            cabin: ph.cabin_mass.max(0.0),
            cabin_joint: Vec3::from(spec.cabin_joint),
            com: Vec3::new(0.0, cog, z_cg),
            inv_inertia: Vec3::new(1.0 / inertia.x, 1.0 / inertia.y, 1.0 / inertia.z),
            drag: spec.air_resistance.unwrap_or(ph.air_resistance),
            t_max: e.torque_nm,
            resistance,
            idle,
            i_engine,
            i_trans: i_engine * ph.transmission_rel_flywheel_inertia,
            k_neutral,
            k_gear,
            hold_throttle,
            turbo_rate: if e.turbo { (12.0 / e.volume).clamp(1.0, 5.0) } else { 0.0 },
            final_drive: spec.gearbox.final_drive,
            driven,
            c_trans,
            c_retarder: 30.0 * ph.transmission_viscosity_retarder_factor,
            wheel: WheelConsts {
                stiffness: [247.0 * ph.bristle_stiffness[0], 250.0 * ph.bristle_stiffness[1]],
                damping: [80.0 * ph.bristle_damping[0], 80.0 * ph.bristle_damping[1]],
                viscous: [0.1 * ph.slip[0], 0.1 * ph.slip[1]],
                mu_k: tuning.mu_kinetic.map(|m| m * grip),
                mu_s: tuning.mu_static.map(|m| m * grip),
                rolling,
                crr_ratio: tuning.crr_ratio,
                wheel_viscous,
                rebound,
                high_speed,
                sway: spec.sway_bar_stiffness * ph.sway_bar_stiffness_factor,
                contact_hold: 0,
                curve_peak: ph.braking_curve_peak_rel,
                curve_rpm: ph.brake_characteristic_rpm,
            },
            lock_deg,
            wheelbase: spec.chassis_wheelbase,
            table_n,
            work,
        };

        // Suspension and brakes per wheel, 6.2 and 5.7.
        let any_fixed = spec.axles.iter().any(|x| !x.steered);
        let mut wheels = [Wheel::default(); MAX_WHEELS];
        let mut n = 0;
        for axle in spec.axles.iter().take(MAX_WHEELS / 2) {
            let f0 = axle.kerb_load_kg * 4.905;
            let l_free = axle.residual_travel / (1.0 - work);
            let spring = f0 / spring_curve(work);
            let scale = axle.damping_factor.unwrap_or(if axle.steered { ph.damping_scaling_front_factor } else { ph.damping_scaling_rear_factor });
            let f_ax = if axle.steered { 0.24 } else { 0.8 } * scale;
            let damper = f_ax * (spring * f0 / (G * (l_free - axle.residual_travel))).sqrt();
            let base = match axle.brake_rotor_diameter {
                Some(d) => 7680.0 * if axle.disc_brake { 0.7 } else { 0.35 } * std::f32::consts::PI * d,
                None => 21000.0,
            };
            let balance = if axle.steered { ph.brake_balance } else { 2.0 - ph.brake_balance };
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
                    brake: ph.brake_torque_factor * base * tuning.brake_torque * brake_k_b(tuning.brake_intensity) * ph.inertia_scaling_const * balance,
                    powered: axle.powered,
                    steered: axle.steered,
                    parking: if any_fixed { !axle.steered } else { axle.powered },
                    right: side > 0.0,
                    x: work,
                    latch: 0.2,
                    abs_open: true,
                    ..Wheel::default()
                };
                n += 1;
            }
        }

        // Ackermann tables, truck-physics-complete 7.6 steps 3 to 6 `[code]`: each steered wheel's angle at every whole
        // degree of the centerline angle, built by `steering::build_truck_tables`. Right is positive here, so the
        // wheel's x enters with its sign flipped (the wheel-position source and `neg` are `[RUN TP-18]`: stub).
        let mut steer_table = [[0.0f32; STEER_TABLE]; MAX_WHEELS];
        let positions: Vec<crate::steering::WheelPos> = wheels[..n].iter().map(|w| crate::steering::WheelPos { x: -w.mount.x, z: w.mount.z, steered: w.steered }).collect();
        if let Some(tables) = crate::steering::build_truck_tables(table_n as u32, &positions) {
            let rows = wheels[..n].iter().zip(steer_table.iter_mut()).filter(|(w, _)| w.steered);
            for ((_, row), table) in rows.zip(tables) {
                for (out, deg) in row.iter_mut().zip(table) {
                    *out = deg.to_radians();
                }
            }
        }

        let half_w = spec.body_max[0].min(1.25);
        let (z0, z1, top) = (spec.body_min[2], spec.body_max[2], spec.body_max[1]);
        let mut body_points = [Vec3::ZERO; 8];
        let mut k = 0;
        for y in [0.45, top] {
            for z in [z0, z1] {
                for x in [-half_w, half_w] {
                    body_points[k] = Vec3::new(x, y, z);
                    k += 1;
                }
            }
        }
        let ambient = tuning.ambient_c;
        if wts_trace::tracy_client::Client::running().is_some() {
            drop(tick_zone());
        }
        let ratios_abs: Vec<f32> = spec.gearbox.forward.iter().map(|r| r.abs()).collect();
        Truck {
            // `brakes-shifts-coupling` 3.2: the anchor is the locator's height and length, lateral x forced to 0.
            fifth_wheel: Vec3::new(0.0, spec.fifth_wheel[1], spec.fifth_wheel[2]),
            trailer: None,
            air: air_brake::AirState { p: 1.05, peak: 1.05, compressor_on: false, applied: 0.0, park_latch: 0.0, trailer_p: 1.05, held_app: 0.0 },
            diff_lock: false,
            heat: crate::truck_heat::Heat::new(ambient.filter(|_| ENGINE_TEMP_FROM_AIR)),
            slip_extra: [0.0; MAX_WHEELS],
            throttle_limit: 1.0,
            anchors: [crate::rest_anchor::RestAnchor::default(); MAX_WHEELS],
            torque_sent: 0.0,
            wetness: tuning.wetness,
            weather: crate::translated::weather_grip(tuning.wetness, 0.0, spec.tires.wet_grip),
            spec,
            tuning,
            c,
            ratios_abs,
            torque_table,
            steer_table,
            frame_origin,
            pos,
            rot,
            linvel: Vec3::ZERO,
            angvel: Vec3::ZERO,
            wheels,
            wheel_count: n,
            body_points,
            engine_omega: idle,
            throttle_eff: 0.0,
            pedal: 0.0,
            shifting: false,
            limiter_cut: false,
            key_off: false,
            crank: 0.0,
            stalled: false,
            launching: false,
            bogged: 0.0,
            w_c: 0.0,
            w_cf: 0.0,
            drive_torque: 0.0,
            engine_brake_level: 0.0,
            engine_brake_eff: 0.0,
            hill_latch: 0.0,
            clutch_c: 0.0,
            clutch_u: 0.0,
            retarder_level: 0.0,
            range: Range::Drive,
            gear: 0,
            target_gear: 0,
            phase: Phase::Steady,
            wait: 0.0,
            clutch: 1.0,
            lockout: 0.0,
            ctl_throttle: 0.0,
            ctl_hold: 0.0,
            kick_armed: false,
            kickdown: false,
            rpm_last: 0.0,
            rpm_falling: false,
            brake_line: 0.0,
            sub: 0,
            brake_now: 0.0,
            prev_speed: 0.0,
            accel: 0.0,
            // off: brake heat is not stepped until the brake-fade source is read; this start value is never used.
            brake_temp: ambient.unwrap_or(0.0),
            steer: 0.0,
            steering_mode: SteeringMode::Relative,
            body_touched: false,
            tick: 0,
            hash: ReplayHash::default(),
            // Due at once: placement runs the test (gps-complete.md 15.1).
            ground_clock: GROUND_PERIOD,
            ground_checks: 0,
            ground_item: 0,
            ground_hit: false,
        }
    }

    /// Couples a semi-trailer carrying `cargo_kg` to the fifth wheel (8.3):
    /// the trailer is put level behind the truck, turned like it, with its
    /// coupling point on the truck's, and the truck's springs are resized for
    /// the fifth-wheel load (6.7). A trailer already coupled is replaced.
    /// Not for use inside a frame: it sets the trailer up.
    pub fn attach_trailer(&mut self, spec: TrailerSpec, cargo_kg: f32) {
        self.attach_trailer_turned(spec, cargo_kg, self.rot.to_array());
    }

    /// [`Truck::attach_trailer`] for a trailer that already stands somewhere:
    /// it keeps its own `orientation` (quaternion x, y, z, w) and is moved so
    /// that its coupling point is on the truck's.
    pub fn attach_trailer_turned(&mut self, spec: TrailerSpec, cargo_kg: f32, orientation: [f32; 4]) {
        let setup = trailer::Setup {
            physics: &self.spec.physics,
            wheel: self.c.wheel,
            stability: self.tuning.trailer_stability,
            stiffness: self.tuning.suspension_stiffness,
            brake_intensity: self.tuning.brake_intensity,
            weather: self.weather,
            body: (0.0, 0.0),
        };
        let pivot = self.pos + self.rot * self.fifth_wheel;
        let t = Trailer::new(spec, cargo_kg, &setup, pivot, Quat::from_array(orientation).normalize(), self.linvel);
        self.size_springs(t.pin_load_kg);
        self.trailer = Some(t);
    }

    /// Uncouples the trailer and gives its data back; the truck's springs
    /// return to their kerb-weight size.
    pub fn detach_trailer(&mut self) -> Option<TrailerSpec> {
        let t = self.trailer.take()?;
        self.size_springs(0.0);
        Some(t.spec)
    }

    /// The coupled trailer's data.
    pub fn trailer_spec(&self) -> Option<&TrailerSpec> {
        self.trailer.as_ref().map(|t| &t.spec)
    }

    /// The coupled trailer as it is now.
    pub fn trailer_state(&self) -> Option<TrailerState> {
        self.trailer.as_ref().map(|t| t.state(&self.frame_origin, self.rot, self.pos + self.rot * self.fifth_wheel))
    }

    /// Mass of the coupled trailer with its cargo, kg (0 with none).
    pub fn trailer_mass(&self) -> f32 {
        self.trailer.as_ref().map_or(0.0, |t| t.mass)
    }

    /// Static load the coupled trailer puts on the fifth wheel, kg (6.7).
    pub fn fifth_wheel_load(&self) -> f32 {
        self.trailer.as_ref().map_or(0.0, |t| t.pin_load_kg)
    }

    /// The coupled trailer's lift axles, once a step: the player's request (`Some(true)` raise, `Some(false)` lower).
    /// Returns how far each axle is raised and whether the raise was refused (trailer too heavy). `None` with no trailer or none
    /// with a liftable axle. (Spec paint-and-lift-axle 6.)
    pub fn trailer_lift(&mut self, request: Option<bool>, dt: f32) -> Option<([f32; MAX_WHEELS / 2], bool)> {
        let speed = self.linvel.length();
        let t = self.trailer.as_mut()?;
        if !t.spec.axles.iter().any(|a| a.liftable) {
            return None;
        }
        let pin = t.pin_load_kg;
        let refused = t.lift_step(request, speed, dt);
        let new_pin = t.pin_load_kg;
        let lift = t.lift();
        // A lifted axle hands its load on, the kingpin share included (spec 8.7): the truck resizes its springs for it.
        if new_pin != pin {
            self.size_springs(new_pin);
        }
        Some((lift, refused))
    }

    /// Lowest and highest suspension compression of trailer wheel `i`, metres.
    pub fn trailer_suspension_limits(&self, i: usize) -> Option<(f32, f32)> {
        self.trailer.as_ref().map(|t| t.suspension_limits(i))
    }

    /// The differential lock (4.5): on, every driven wheel turns at the mean
    /// driven speed.
    pub fn set_diff_lock(&mut self, on: bool) {
        self.diff_lock = on;
        self.heat.manual_lock();
    }

    /// Engine (oil) temperature, degrees C (N4, N6.3): the ambient air at creation, then warming while it runs.
    /// None while the air temperature is unread (`Tuning::ambient_c`).
    pub fn engine_temperature(&self) -> Option<f32> {
        self.heat.engine_temp
    }

    pub fn set_engine_temperature(&mut self, t: f32) {
        self.heat.engine_temp = Some(t);
    }

    pub fn diff_lock(&self) -> bool {
        self.diff_lock
    }

    /// Resizes the springs and dampers for a fifth-wheel load of `pin_kg`
    /// (6.7): every rear axle takes the same share, the front axle the rest.
    fn size_springs(&mut self, pin_kg: f32) {
        let ph = &self.spec.physics;
        let axles = &self.spec.axles;
        let count = axles.len().min(MAX_WHEELS / 2);
        let z0 = axles[0].z;
        let rear: f32 = axles[1..count].iter().map(|a| z0 - a.z).sum();
        let p = if rear != 0.0 { pin_kg * (z0 - self.fifth_wheel.z) / rear } else { 0.0 };
        for (i, axle) in axles[..count].iter().enumerate() {
            let share = if i == 0 { pin_kg - (count as f32 - 1.0) * p } else { p };
            let f0 = (axle.kerb_load_kg + share).max(0.05 * axle.kerb_load_kg) * 4.905;
            let l_free = axle.residual_travel / (1.0 - self.c.work);
            let spring = f0 / spring_curve(self.c.work);
            let scale = axle.damping_factor.unwrap_or(if axle.steered { ph.damping_scaling_front_factor } else { ph.damping_scaling_rear_factor });
            let f_ax = if axle.steered { 0.24 } else { 0.8 } * scale;
            let damper = f_ax * (spring * f0 / (G * (l_free - axle.residual_travel))).sqrt();
            for w in &mut self.wheels[2 * i..2 * i + 2] {
                w.spring = spring;
                w.damper = damper;
            }
        }
    }

    pub fn spec(&self) -> &TruckSpec {
        &self.spec
    }

    pub fn tuning(&self) -> &Tuning {
        &self.tuning
    }

    pub fn range(&self) -> Range {
        self.range
    }

    /// Snapshots kinematic, gearbox, and engine state for saving (`save` hook).
    pub fn resume_state(&self) -> ResumeState {
        ResumeState {
            orientation: self.rot.to_array(),
            velocity: self.linvel.to_array(),
            angular_velocity: self.angvel.to_array(),
            gear: self.gear,
            range: self.range,
            rpm: self.engine_omega * RPM,
            stalled: self.stalled,
            brake_temp: self.brake_temp,
            steer: self.steer,
        }
    }

    /// Restores speed, gear, range, engine RPM/stalled state, wheel spin, and
    /// brake temperature onto a freshly placed `Truck` (`save` hook).
    pub fn restore(&mut self, s: &ResumeState) {
        let q = Quat::from_array(s.orientation);
        if q.is_finite() && q.length_squared() > 1e-4 {
            self.rot = q.normalize();
        }
        // A damaged save can hold NaN or infinity: one such value would spread through every body
        // and wheel state for good, so each one falls back to the fresh truck's value.
        let finite3 = |v: [f32; 3]| if v.iter().all(|x| x.is_finite()) { Vec3::from(v) } else { Vec3::ZERO };
        self.linvel = finite3(s.velocity);
        self.angvel = finite3(s.angular_velocity);
        let v_fwd = self.linvel.dot(self.rot * Vec3::NEG_Z);
        self.prev_speed = v_fwd;
        for w in &mut self.wheels[..self.wheel_count] {
            w.omega = v_fwd / w.radius.max(0.1);
        }
        let lo = -(self.spec.gearbox.reverse.len() as i32);
        let hi = self.spec.gearbox.forward.len() as i32;
        self.gear = s.gear.clamp(lo, hi);
        self.target_gear = self.gear;
        self.range = s.range;
        self.phase = Phase::Steady;
        self.wait = 0.0;
        self.shifting = false;
        self.launching = false;
        self.bogged = 0.0;
        self.clutch = if self.gear == 0 { 1.0 } else { 0.0 };
        self.stalled = s.stalled;
        self.engine_omega = if s.stalled {
            0.0
        } else if !s.rpm.is_finite() {
            self.c.idle
        } else {
            (s.rpm / RPM).clamp(0.0, self.spec.engine.rpm_limit * 1.1 / RPM)
        };
        let w_c = self.ratio(self.gear) * self.spec.gearbox.final_drive * self.driven_omega();
        self.w_c = w_c;
        self.w_cf = w_c;
        if s.brake_temp.is_finite() {
            self.set_brake_temperature(s.brake_temp);
        }
        if s.steer.is_finite() {
            self.steer = s.steer.clamp(-1.0, 1.0);
        }
    }

    /// Chassis mass with fuel and cabin, kg.
    pub fn mass(&self) -> f32 {
        self.c.mass + self.c.cabin
    }

    /// The steering value in use, -1 left to 1 right (section 7): what the mode made of the command.
    pub fn steering(&self) -> f32 {
        self.steer
    }

    /// Keyboard and gamepad (the default) or steering wheel.
    pub fn set_steering_mode(&mut self, mode: SteeringMode) {
        self.steering_mode = mode;
    }

    /// The engine key: false switches the engine off (it runs down, the truck coasts; no throttle, no engine torque,
    /// no restart by itself); true cranks it for [`CRANK_SECONDS`], then it idles. Nothing happens if it already runs.
    pub fn set_engine(&mut self, on: bool) {
        if !on {
            self.key_off = true;
            self.crank = 0.0;
            self.stalled = true;
        } else if self.key_off {
            self.key_off = false;
            self.crank = CRANK_SECONDS;
        }
    }

    /// The engine is running (not off, stalled or cranking).
    pub fn engine_running(&self) -> bool {
        !self.stalled
    }

    /// Torque the cylinders make before friction at this effective throttle and speed, N m
    /// (read by the rules crate for the fuel rate).
    pub fn gross_engine_torque(&self) -> f32 {
        if self.stalled {
            return 0.0;
        }
        let w = self.engine_omega.max(self.c.idle);
        let t = engine_torque(&self.torque_table, self.c.t_max, self.c.resistance, self.throttle_eff, w);
        let t = t * (1.0 - 0.4 * self.tuning.wear.clamp(0.0, 1.0));
        t + (0.0015 * w.max(0.0) + 0.66) * self.c.resistance
    }

    /// The effective throttle after the idle governor, limiter and turbo lag (3.5): the value the engine sound's
    /// `load` follows (`sound-rules` 1.3, `[code]`).
    pub fn effective_throttle(&self) -> f32 {
        self.throttle_eff
    }

    /// The neutral holding throttle `k_N` (3.5 step 1): the engine sound's zero-load level `A` (`sound-rules` 1.3).
    pub fn holding_throttle_neutral(&self) -> f32 {
        self.c.k_neutral
    }

    /// The starter is turning the engine.
    pub fn cranking(&self) -> bool {
        self.crank > 0.0
    }

    /// Engine brake level 0..1 (3.8, GA-3 [code]): position over position count, or the `auxiliary_brakes` entry; the hold control gives 1.
    pub fn set_engine_brake(&mut self, level: f32) {
        self.engine_brake_level = level.clamp(0.0, 1.0);
    }

    /// Retarder level 0..1 (3.9, GA-3 [code]): level over level count, or the transmission's `auxiliary_brakes` entry. Zero without a retarder.
    pub fn set_retarder(&mut self, level: f32) {
        self.retarder_level = if self.spec.gearbox.retarder > 0 { level.clamp(0.0, 1.0) } else { 0.0 };
    }

    /// Brake fade `P` (brake-torque 3.3 `[code]`): it needs the brake temperature, whose ambient (the air temperature) is
    /// unread, so it is 1 until a caller gives the air temperature.
    fn brake_fade(&self) -> f32 {
        if self.tuning.ambient_c.is_some() { translated::brake_fade(self.brake_temp, self.spec.physics.max_brake_temperature) } else { 1.0 }
    }

    /// Brake temperature, degrees C (5.6).
    pub fn brake_temperature(&self) -> f32 {
        self.brake_temp
    }

    /// Sets the brake temperature, for a truck that takes over from one that has braked.
    pub fn set_brake_temperature(&mut self, t: f32) {
        let ambient = self.ambient().unwrap_or(0.0);
        self.brake_temp = t.clamp(ambient, self.spec.physics.max_brake_temperature.max(ambient));
    }

    /// Sets the road wetness `w` 0..1 (GA-7.5: the weather's rain wetness, `sky-weather-complete` R2), for a caller that has it.
    pub fn set_wetness(&mut self, w: f32) {
        self.wetness = w;
    }

    /// Whether an air temperature has been given (`set_air_temperature`).
    pub fn has_air_temperature(&self) -> bool {
        self.tuning.ambient_c.is_some()
    }

    /// Sets the weather's air temperature, degrees C (`Tuning::ambient_c`), for a caller that has it.
    pub fn set_air_temperature(&mut self, t: f32) {
        self.tuning.ambient_c = Some(t);
        if ENGINE_TEMP_FROM_AIR {
            self.heat.engine_temp.get_or_insert(t);
        }
    }

    /// Ambient temperature of the brakes (`brake-torque` 3.1): the air temperature, less 6
    /// degrees per 1000 m above 250 m of real height. The map's height unit is 1/19 of that.
    fn ambient(&self) -> Option<f32> {
        let y = (self.frame_origin[1] + f64::from(self.pos.y)) as f32;
        self.tuning.ambient_c.map(|air| crate::brake_torque::ambient_temperature(air, y))
    }

    /// The hash of every state produced so far.
    pub fn replay_hash(&self) -> ReplayHash {
        self.hash
    }

    /// World position of the chassis origin.
    pub fn position(&self) -> [f64; 3] {
        [self.frame_origin[0] + f64::from(self.pos.x), self.frame_origin[1] + f64::from(self.pos.y), self.frame_origin[2] + f64::from(self.pos.z)]
    }

    /// Suspension compression of wheel `i`, metres from full extension: (at its design load, fully compressed).
    pub fn suspension_limits(&self, i: usize) -> (f32, f32) {
        let w = &self.wheels[i];
        (w.l_free - w.travel, w.l_free)
    }

    /// The centerline road-wheel angle at full steering, radians (7.6). It
    /// does not change with speed; the argument is kept for callers.
    pub fn steer_limit(&self, _speed: f32) -> f32 {
        (self.c.lock_deg - 0.001).to_radians()
    }

    /// Signed ratio of a gear: 0 in neutral, negative in reverse.
    fn ratio(&self, gear: i32) -> f32 {
        let g = &self.spec.gearbox;
        match gear {
            0 => 0.0,
            n if n > 0 => g.forward.get(n as usize - 1).copied().unwrap_or(0.0),
            n => g.reverse.get((-n) as usize - 1).copied().unwrap_or(0.0),
        }
    }

    /// The shift window (down, up) of forward gear `n`, rev/min (4.6, GB-W). The engine-brake raise
    /// of the upper end belongs to the trigger only (GB-D1), never to the window.
    fn window(&self, n: i32, f: f32, grade_deg: f32) -> (f32, f32) {
        let e = &self.spec.engine;
        let n_max = self.spec.gearbox.forward.len() as i32;
        let spec = WindowSpec { rpm_range_low_gear: e.rpm_range_low_gear, rpm_range_high_gear: e.rpm_range_high_gear, rpm_range_power: e.rpm_range_power, rpm_limit: e.rpm_limit };
        // GB-W3: `s_n` is the larger of the steps to the next and the previous gear (0 where there is none).
        let next = if n < n_max { self.ratio(n) / self.ratio(n + 1) } else { 0.0 };
        let prev = if n > 1 { self.ratio(n - 1) / self.ratio(n) } else { 0.0 };
        let step = next.max(prev);
        // GB-W2 load push: its two load-time torque values have no known origin (open, 4.6 "T_a, T_b"), so it is
        // not applied; the engine-brake downshift window (4.6 step 1) has no flag source yet (open, B3).
        drivetrain_window::window(&spec, &WindowIn { n, n_max, q: self.tuning.adaptive_shift, f, grade_deg, step, load_accel: None })
    }

    fn ctl_kind(&self) -> drivetrain_ctl::Kind {
        drivetrain_ctl::Kind { electric: self.spec.engine.electric, converter: self.spec.gearbox.stall_torque_ratio > 0.0 }
    }

    /// Controller state 0 (idle): no shift running and the clutch closed (GB-O, GB-C).
    fn ctl_idle(&self) -> bool {
        self.phase == Phase::Steady && self.clutch <= 0.0
    }

    /// `r` of GB-D3: 0.5 m for class heavy, else the first driven wheel's radius.
    fn ctl_radius(&self) -> f32 {
        if self.spec.gearbox.standard_class { self.wheels[..self.wheel_count].iter().find(|w| w.powered).map_or(0.5, |w| w.radius) } else { 0.5 }
    }

    /// Mass of the truck and every coupled trailer (GB-D3).
    fn ctl_mass(&self) -> f32 {
        self.c.mass + self.c.cabin + self.trailer.as_ref().map_or(0.0, |t| t.mass)
    }

    /// GB-D3 "can accelerate" in gear `n`; no drag term, no torque curve.
    fn can_accelerate(&self, n: i32, f: f32, sin_grade: f32) -> bool {
        (self.c.final_drive / self.ctl_radius()) * self.ratio(n).abs() * 0.5 * self.c.t_max * f / self.ctl_mass() - 0.04905 > G * sin_grade
    }

    /// The gear search of GB-S (see `drivetrain_search`), returning the raw result (GB-S8).
    fn find_gear(&self, kickdown: bool, limiter_flag: bool, f: f32, grade: (f32, f32), speed: f32) -> i32 {
        let n_max = self.spec.gearbox.forward.len() as i32;
        let n = self.gear.max(1);
        let ratios = self.ratios_abs.as_slice();
        let rpm_c = (self.c.final_drive * self.driven_omega() * self.ratio(n) * RPM).abs();
        let adaptive = self.tuning.adaptive_shift > 0.0;
        let hi = drivetrain_search::highest_allowed(n_max, 0.0);
        let input = SearchIn {
            ratios,
            n,
            rpm_e: self.engine_omega * RPM,
            rpm_c,
            v: speed,
            a_v: self.accel,
            sin_grade: grade.0,
            shift_time: self.spec.gearbox.shift_time,
            kickdown,
            limiter_flag,
            lowest: self.g_acc(grade.0).min(n),
            // The truck is the simple automatic (`g_trans` 0): c = 0.1 m/s (GB-S4).
            predict_c: drivetrain_search::predict_threshold(true, !self.spec.gearbox.standard_class),
            // Transmission wear is not a tuning input yet (GB-S7, which two values is open).
            highest: hi,
        };
        let (r, m, t, e_eff, d) = (self.ctl_radius(), self.ctl_mass(), self.c.t_max, self.throttle_eff, self.c.final_drive);
        let has_trailer = self.trailer.is_some();
        let g_n = self.ratio(n).abs();
        // GB-S6: the uphill stop ends an upshift search; adaptive without a trailer scores the candidate as usual (read only, RUN GBX-3).
        let stop = |j: i32| {
            if adaptive && !has_trailer {
                return false;
            }
            drivetrain_search::uphill_stop(self.ratio(j).abs() / g_n, g_n, d, r, t, e_eff, m, grade.0)
        };
        let found = drivetrain_search::gear_search(&input, |j| self.window(j, f, grade.1), stop);
        drivetrain_search::limit_result(n, found, self.spec.gearbox.standard_class, self.tuning.adaptive_shift, kickdown)
    }

    /// `G_acc` of GB-G2 / 4.9.1: the last gear whose `A_j` exceeds the threshold with every lower gear
    /// also above it; the walk covers gears below `hi`; at least 1.
    fn g_acc(&self, sin_grade: f32) -> i32 {
        let standard = self.spec.gearbox.standard_class;
        let n_max = self.spec.gearbox.forward.len() as i32;
        let hi = drivetrain_search::highest_allowed(n_max, 0.0);
        let own = self.spec.mass_kg;
        let mass = match &self.trailer {
            Some(t) if sin_grade > 0.0 => own + t.mass,
            Some(_) => 32_000.0,
            None => own,
        };
        let mut thr = if self.trailer.is_some() { self.tuning.start_accel_trailer } else { self.tuning.start_accel_bobtail };
        let q = self.tuning.adaptive_shift;
        if standard && q > 0.0 {
            // Cruise control is off (no cruise state in the truck yet).
            thr *= if q < 2.5 { 1.2 } else { 0.8 };
        }
        let c_roll = if standard { 0.0 } else { 0.04905 };
        let grade_term = if sin_grade > 0.0 { G * sin_grade } else { 0.0 };
        let per_ratio = 0.5 * self.c.t_max * self.c.final_drive / self.ctl_radius() / mass;
        let mut gear = 1;
        for j in 1..hi {
            if self.ratio(j) * per_ratio - c_roll - grade_term > thr {
                gear = j;
            } else {
                break;
            }
        }
        gear
    }

    /// `G_rpm` of GB-G3: the gear whose output speed sits nearest the geometric mean of its window; 0 (neutral)
    /// when the shaft turns against the requested direction.
    fn g_rpm(&self, f: f32, grade_deg: f32) -> i32 {
        let shaft = self.c.final_drive * self.driven_omega() * RPM;
        if shaft < 0.0 {
            return 0;
        }
        let hi = drivetrain_search::highest_allowed(self.spec.gearbox.forward.len() as i32, 0.0);
        let (mut best, mut best_d) = (1, f32::MAX);
        for j in 1..=hi {
            let rpm_j = self.ratio(j).abs() * shaft.abs();
            if rpm_j < 150.0 && j > 1 {
                break;
            }
            let (down, up) = self.window(j, f, grade_deg);
            let d = (rpm_j - (down * up).sqrt()).abs();
            if d < best_d {
                (best, best_d) = (j, d);
            }
        }
        best
    }

    /// Start gear of GB-G1: `max(G_rpm, G_acc)`.
    fn start_gear(&self, f: f32, sin_grade: f32) -> i32 {
        self.g_rpm(f, sin_grade.clamp(-1.0, 1.0).asin().to_degrees()).max(self.g_acc(sin_grade))
    }

    fn driven_omega(&self) -> f32 {
        let mut sum = 0.0;
        for w in self.wheels[..self.wheel_count].iter().filter(|w| w.powered) {
            sum += w.omega;
        }
        if self.c.driven > 0.0 { sum / self.c.driven } else { 0.0 }
    }

    fn begin_shift(&mut self, target: i32) {
        // The launch flag belongs to the pull-away from neutral (ours, see `launching`).
        if self.gear != 0 && target != 0 {
            self.launching = false;
        }
        self.shifting = target != 0 && self.gear != 0;
        self.target_gear = target;
        self.phase = Phase::Opening;
    }

    /// Range selection and the automatic gearbox's controller (GB-O), once a step.
    fn controller(&mut self, input: &Controls, speed: f32, sin_grade: f32) {
        let slow = speed.abs() < 1.0;
        if input.gear_up {
            self.range = match self.range {
                Range::Reverse => Range::Neutral,
                Range::Neutral if slow || speed > 0.0 => Range::Drive,
                r => r,
            };
        }
        if input.gear_down {
            self.range = match self.range {
                Range::Drive => Range::Neutral,
                Range::Neutral if slow => Range::Reverse,
                r => r,
            };
        }
        self.accel += 0.2 * ((speed - self.prev_speed) / DT - self.accel);
        self.prev_speed = speed;
        let rpm_now = self.engine_omega * RPM;
        self.rpm_falling = rpm_now < self.rpm_last;
        self.rpm_last = rpm_now;

        // GB-O: 3 kickdown, 4 decision (sees the `f` of the previous frame), 5 timer, 6 `f`.
        let idle = self.ctl_idle();
        let adaptive = self.tuning.adaptive_shift > 0.0;
        // GB-K2: kickdown exists only when adaptive; otherwise armed and the flag stay as they are (oracle table, spec silent).
        (self.kick_armed, self.kickdown) = drivetrain_ctl::kickdown_step(adaptive, self.ctl_throttle, self.kick_armed, self.kickdown);
        self.decide(input, speed, sin_grade);
        // GB-O5: no lower limit; "expired" is below 0.
        self.lockout -= DT;
        // GB-K1.
        (self.ctl_throttle, self.ctl_hold) =
            drivetrain_ctl::throttle_step(adaptive, self.tuning.adaptive_shift, input.throttle, self.ctl_throttle, self.ctl_hold, idle, DT);
    }

    /// Direction, stop-to-neutral and the decision (GB-N, GB-D).
    fn decide(&mut self, input: &Controls, speed: f32, sin_grade: f32) {
        let f = self.ctl_throttle;
        let want = match self.range {
            Range::Drive => 1,
            Range::Reverse => -1,
            Range::Neutral => 0,
        };
        if self.gear != 0 && self.target_gear != 0 && self.gear.signum() != want {
            self.begin_shift(0);
            return;
        }
        let grade = (sin_grade, sin_grade.clamp(-1.0, 1.0).asin().to_degrees());
        let rpm = self.engine_omega * RPM;
        let e = &self.spec.engine;
        // GB-N2a, b: no pulling-away exception. `launching` stands for the launch flag (3.7: its rule for a
        // truck without a converter is not read). N2c needs the hill-start latch, which the truck lacks.
        if self.gear != 0 && self.target_gear != 0 {
            let stop = drivetrain_ctl::StopIn {
                gear: self.gear,
                rpm_e: rpm,
                idle: self.c.idle * RPM,
                clutch: self.clutch,
                brake: input.brake.clamp(0.0, 1.0),
                launch: self.launching,
                // GB-N2c: the hill-start latch (set in `driver_inputs` from pitch = asin(forward.y), nose up positive, reader round
                // 12-11) with the accelerator input of the travel direction.
                hill_latch: self.hill_latch,
                travel_accel: input.throttle.clamp(0.0, 1.0),
                // GB-N1: only a real automatic (`g_trans` 3) with a crawl transmission skips the test; the truck is the simple
                // automatic, which always tests.
                crawl_exempt: false,
            };
            if drivetrain_ctl::stop_to_neutral(&stop) {
                self.begin_shift(0);
                return;
            }
        }
        if want == 0 || self.phase != Phase::Steady {
            return;
        }
        if self.gear == 0 {
            // GB-C3: leaving neutral needs the pedal above 0 (the crawl exception needs `torque_converter_crawl`, not loaded).
            if input.throttle > 0.0 && !self.stalled {
                let g = if want < 0 { -1 } else { self.start_gear(self.ctl_throttle, sin_grade) };
                self.begin_shift(g);
                // Rolling back on a slope is still a pull-away.
                self.launching = speed.abs() < 1.0 || speed < 0.0;
                self.bogged = 0.0;
            }
            return;
        }
        if !self.ctl_idle() || self.target_gear == 0 {
            return;
        }
        // A gear the engine cannot pull (ours, no stock counterpart): after a second of full pedal, idle rpm and
        // no gain in speed, one gear lower.
        if self.gear > 1 && input.throttle > 0.5 && input.brake <= 0.0 && rpm < e.rpm_idle + 100.0 && self.accel < 0.2 {
            self.bogged += DT;
            if self.bogged > 1.0 {
                self.bogged = 0.0;
                self.begin_shift(self.gear - 1);
                return;
            }
        } else {
            self.bogged = 0.0;
        }
        if self.gear < 0 {
            return;
        }
        let n = self.gear;
        let n_max = self.spec.gearbox.forward.len() as i32;
        let hi = drivetrain_search::highest_allowed(n_max, 0.0);
        let q = self.tuning.adaptive_shift;
        let adaptive = q > 0.0;
        let standard = self.spec.gearbox.standard_class;
        let converter = self.spec.gearbox.stall_torque_ratio > 0.0;
        let (down, mut up) = self.window(n, f, grade.1);
        // GB-D1: the raise applies to the trigger only.
        if self.engine_brake_eff > 0.0 {
            up = up.max(e.rpm_range_engine_brake.1);
        }
        let can_acc = self.can_accelerate(n, f, sin_grade);
        let expired = self.lockout < 0.0;
        // GB-D4: what starts a search (D2, the speed-limiter flag, above).
        // GB-D2: the speed-limiter upshift flag, rebuilt every frame.
        let limiter = drivetrain_search::limiter_upshift(self.tuning.speed_limiter, n, hi, speed, SPEED_LIMITER_KMH);
        let trigger = self.kickdown
            || limiter
            || (converter && adaptive && expired && n != hi && f < 0.4)
            || (rpm > up && can_acc)
            || (rpm > up && !can_acc && standard)
            || (rpm < down && n >= 2 && (self.engine_brake_eff > 0.0 || self.accel < 0.0 || (standard && expired)));
        if !trigger {
            return;
        }
        // GB-S1: no search while the driven wheels slip by more than 10 % of road speed.
        let radius = self.wheels[..self.wheel_count].iter().find(|w| w.powered).map_or(0.5, |w| w.radius);
        let slipping = drivetrain_search::slip_blocks(speed, self.driven_omega() * radius - speed);
        let kick = self.kickdown;
        let found = if slipping { n } else { self.find_gear(kick, limiter, f, grade, speed) };
        // GB-K3: the search clears the kickdown flag.
        self.kickdown = false;
        // GB-D6: a standard-class upshift is dropped while the lockout runs, unless above `up'` with f > 0.4.
        if standard && q < 3.0 && !kick && found > n && !expired && !(rpm > up && f > 0.4) {
            return;
        }
        // GB-D7: an accepted result restarts the lockout, also when the gear stays.
        self.lockout = 1.5;
        if found != n {
            self.begin_shift(found);
        }
    }

    /// Driver-side control rules, once a tick before the controller (`controls`, driving-controls-complete): the clutch inputs
    /// `c` and `u` of 8.4a from the clutch axis, the engine-brake candidate test of 5, and the hill-brake latch of 2.2 (stub, RUN DRV-06 pitch;
    /// rule: it fires nose up, but the angle source is unread).
    /// Open: the W/S role exchange (truck-physics 4.10) is not applied to the throttle and brake given here; `c` and `u` have no
    /// reader yet because the H-shifter gearbox is not built (RUN DRV-02 for the input mode).
    fn driver_inputs(&mut self, input: &mut Controls, speed: f32, fwd_y: f32) {
        let a = input.clutch.clamp(0.0, 1.0);
        let range = self.tuning.clutch_range;
        self.clutch_c = crate::controls::hshifter_clutch_input(a, range);
        self.clutch_u = crate::controls::hshifter_clutch_brake_input(a, self.tuning.clutch_brake);
        self.engine_brake_eff = if crate::controls::engine_brake_candidate(input.throttle, a, range, self.gear) { self.engine_brake_level } else { 0.0 };
        // Hill-brake latch (driving-controls-complete 2.2, DRV-06 [measured]: nose up is positive pitch, uphill stops only).
        // Pitch is asin(forward.y) in degrees; the stock Euler order is still an open reader question ("12-10 DRV-06 pitch"),
        // as is the unrun 0.5 trailer value ([code] only). The W/S exchange is not applied here (see above); the second brake
        // value of the assist-off hold flag has no source, so the one brake input stands in for both.
        let assist = self.tuning.hill_brake_assist;
        let hold = crate::controls::standstill_hold(speed, assist, input.throttle, input.brake, input.brake);
        let pitch_deg = fwd_y.clamp(-1.0, 1.0).asin().to_degrees();
        self.hill_latch = crate::controls::hill_latch_step(self.hill_latch, assist, hold, input.brake, pitch_deg, DT);
        input.brake = crate::controls::latched_service_level(input.brake, self.hill_latch, assist, self.trailer.is_some());
    }

    /// Hill-brake latch `H` (driving-controls-complete 2.2), for logs and tests.
    pub fn hill_latch(&self) -> f32 {
        self.hill_latch
    }

    /// The H-shifter clutch inputs `(c, u)` of the last tick (driving-controls-complete 8.4a), for logs and tests.
    pub fn clutch_inputs(&self) -> (f32, f32) {
        (self.clutch_c, self.clutch_u)
    }

    /// The engine-brake level that counted in the last tick (driving-controls-complete 5), for logs and tests.
    pub fn engine_brake_effective(&self) -> f32 {
        self.engine_brake_eff
    }

    /// Advances one step with `input` against the ground in `view`.
    pub fn tick(&mut self, input: Controls, view: &CollisionView) -> TruckState {
        let _zone = tick_zone();
        let mut input = input;
        // Air pressure, once a tick and before the trailer (`brake-torque` 9.5; `brakes-shifts-coupling` 1.4): at or under 0.24
        // the parking brake applies by itself. Off while the chassis nominal pressure is 0.
        if self.tuning.air_nominal > 0.0 {
            let running = self.engine_running();
            air_brake::step(&mut self.air, &air_brake::AirInput {
                nominal: self.tuning.air_nominal,
                engine_running: running,
                electric: self.spec.engine.electric,
                engine_w: self.engine_omega,
                engine_damage: 0.0,
                leak_damage: 0.0,
                service: self.brake_now.clamp(0.0, 1.0),
                manual_trailer: 0.0,
                trailer_state: if self.trailer.is_some() { 5 } else { 0 },
                dt: DT,
                time_factor: 1.0,
                parking_level: if input.parking_brake { 1.0 } else { 0.0 },
            });
            if self.air.p <= air_brake::LOW_PRESSURE_PARK_APPLY {
                input.parking_brake = true;
            }
        }
        let fwd = self.rot * Vec3::NEG_Z;
        let speed = self.linvel.dot(fwd);
        self.driver_inputs(&mut input, speed, fwd.y);
        self.controller(&input, speed, fwd.y);
        // N2, N6.1, N6.3: the automatic lock and the engine temperature, once a tick.
        {
            let n = self.wheel_count;
            let driven = self.wheels[..n].iter().filter(|w| w.powered).map(|w| w.omega);
            let (running, rpm) = (self.engine_running(), self.engine_omega * RPM);
            let (auto, wear, amb, pedal) = (self.tuning.auto_diff_lock, self.tuning.wear, self.ambient(), self.pedal);
            let mut locked = self.diff_lock;
            self.heat.tick(auto, input.throttle, driven, speed, &mut locked, running, wear, pedal, rpm, amb, DT);
            self.diff_lock = locked;
        }
        // The throttle the engine sees. Stock takes it to 0 for the whole of an automatic gear
        // change (from the decision until the clutch is closed again) and filters the pedal;
        // both measured in `accel`, where the spec (4.8) had "no throttle cut" as `[inferred]`.
        if self.shifting && self.phase == Phase::Steady && self.clutch <= 0.0 {
            self.shifting = false;
        }
        // GB-T: the throttle given to the engine, by controller state; then the 0.5 filter (electric: at once).
        let a = input.throttle.clamp(0.0, 1.0);
        let kind = self.ctl_kind();
        let h = self.c.hold_throttle;
        let n_s = self.c.final_drive * self.driven_omega() * RPM;
        let rpm_e = self.engine_omega * RPM;
        let upshift = self.target_gear.abs() > self.gear.abs();
        let converter = kind.converter;
        let (asked, _at_once) = if !self.tuning.auto_clutch || self.gear == 0 && self.phase == Phase::Steady {
            (a, false)
        } else {
            match self.phase {
                // T2.
                Phase::Opening => (if converter { if upshift { a.min(h) } else { a.min(0.25) } } else { 0.0 }, false),
                // T3: to or from neutral the engine throttle is 0 at once.
                Phase::Waiting if self.gear == 0 || self.target_gear == 0 => (0.0, true),
                Phase::Waiting if converter => (if upshift { a.min(h) } else { a.min(0.25) }, false),
                Phase::Waiting if kind.electric => (0.0, false),
                Phase::Waiting => {
                    let total = drivetrain_ctl::neutral_wait(kind, self.spec.gearbox.shift_time.max(0.05)).max(1e-6);
                    let g_t = n_s * self.ratio(self.target_gear);
                    let r = if upshift { g_t } else { let frac = (1.0 - self.wait / total).clamp(0.0, 1.0); n_s * self.ratio(self.gear) * (1.0 - frac) + g_t * frac };
                    ((0.01 * (r - rpm_e) + h).clamp(0.0, 0.2), false)
                }
                // T1, T4: state 0 passes the pedal; state 3 depends on the launch flag.
                Phase::Steady if self.ctl_idle() => (a, false),
                Phase::Steady if self.launching => (a, false),
                Phase::Steady if converter || kind.electric => (a.min(0.25), false),
                Phase::Steady => ((0.01 * (n_s * self.ratio(self.gear) - rpm_e) + h).clamp(0.0, 0.2), false),
            }
        };
        self.pedal = asked;
        let pose = Pose::new(self.frame_origin, self.pos, self.rot, self.linvel, self.angvel, self.c.com);
        wheels::abs_gates(&mut self.wheels[..self.wheel_count], &pose, self.tuning.abs);
        self.rest_anchors(&pose);
        let ground = wheels::body_ground(&self.body_points, &self.frame_origin, self.pos, self.rot, view);
        if let Some(t) = self.trailer.as_mut() {
            t.begin_step(&self.frame_origin, view, self.tuning.abs);
        }
        // Weather grip factor `W` (5.2, GA-7.5) from the road wetness, the speed and the tires (wear X = 0), once a step.
        self.weather = crate::translated::weather_grip(self.wetness, self.linvel.dot(pose.fwd), self.spec.tires.wet_grip);
        // Anti-slip, one evaluation a step (5.7, GA-7.1, N1; `anti_slip::step`): slip and yaw requests per wheel and the
        // throttle limit, from the last sub-step's tire torques and drive torque.
        if self.tuning.anti_slip && !self.diff_lock {
            let n = self.wheel_count;
            let fade = self.brake_fade();
            let mut asr = [crate::anti_slip::AsrWheel::default(); MAX_WHEELS];
            let mut contact = [crate::translated::AsrContact::default(); MAX_WHEELS];
            for ((w, a), c) in self.wheels[..n].iter().zip(&mut asr).zip(&mut contact) {
                let v = pose.vel_at(pose.pos + pose.rot * w.mount - pose.up * w.radius);
                let v_f = v.dot(pose.fwd * w.angle.cos() + pose.right * w.angle.sin());
                *c = crate::translated::AsrContact { across: v.dot(pose.right * w.angle.cos() - pose.fwd * w.angle.sin()), along: v_f, omega: w.omega, radius: w.radius };
                *a = crate::anti_slip::AsrWheel {
                    rho: if v_f.abs() < 0.5 { 1.0 } else { w.omega * w.radius / v_f },
                    powered: w.powered,
                    // GA-7.1 step 2: the rear group of mass-and-centre 11.4 at setup (axle z at or behind the model origin, 0 counts).
                    rear: w.mount.z >= 0.0,
                    brake_full: w.brake * self.weather * fade * crate::brake_torque::curve_factor(self.c.wheel.curve_peak, self.c.wheel.curve_rpm, w.omega),
                    tire_torque: w.tire_torque,
                };
            }
            let i = crate::anti_slip::AsrIn {
                speed: self.linvel.dot(pose.fwd),
                steer: self.steer,
                lock_deg: self.c.lock_deg,
                wheelbase: self.c.wheelbase,
                yaw_rate: pose.angvel.dot(pose.up),
                drive: self.torque_sent,
                m: self.throttle_limit,
                player: true,
            };
            self.throttle_limit = crate::translated::anti_slip_step(&i, &asr[..n], &contact[..n], &mut self.slip_extra[..n]);
        } else {
            self.slip_extra = [0.0; MAX_WHEELS];
            self.throttle_limit = 1.0;
        }
        // Stock has no brake line (spec brakes-shifts-coupling F3): only the one-frame hand-over, the
        // pedal read at the start of a step and its torque in the next step's sub-steps.
        self.brake_now = self.brake_line;
        self.brake_line = input.brake;
        self.body_touched = false;
        for s in 0..SUBSTEPS {
            self.sub = s;
            self.substep(&input, view, &ground);
        }
        self.lock_fifth_wheel();
        // Truck-trailer body collision switch (`item-collision-and-curves` 1.3), through `Trailer::update_articulation`.
        let truck_rot = self.rot;
        if let Some(tr) = self.trailer.as_mut() {
            tr.update_articulation(truck_rot);
        }

        // Brake temperature (5.6; behavior spec `brake-torque` 3.1): one explicit step a frame,
        // here a tick. Chassis speed times the brake level before the ABS gates, at the data
        // file's rate (4 degrees a metre at full pedal), cooling toward the ambient value.
        let ph = &self.spec.physics;
        if let Some(ambient) = self.ambient() {
            self.brake_temp = translated::brake_temperature_step(self.brake_temp, self.linvel.length(), self.brake_now.clamp(0.0, 1.0), DT, ambient, ph.max_brake_temperature, ph.brake_cooling_rate, ph.brake_friction_warming_rate);
        }

        // Keep the physics frame near the truck: whole metres, so nothing is lost.
        let t = self.pos;
        if t.x.abs() > REBASE_AT || t.z.abs() > REBASE_AT || t.y.abs() > REBASE_AT {
            let shift = t.floor();
            for k in 0..3 {
                self.frame_origin[k] += f64::from(shift.to_array()[k]);
            }
            self.pos = t - shift;
            if let Some(trailer) = self.trailer.as_mut() {
                trailer.pos -= shift;
            }
        }
        self.tick += 1;
        self.ground_test(view);
        let state = self.state(&input);
        self.hash.push(&state);
        if let Some(t) = &self.trailer {
            self.hash.push_trailer(&t.state(&self.frame_origin, self.rot, self.pos + self.rot * self.fifth_wheel));
        }
        state
    }

    /// gps-complete.md 15.1: every [`GROUND_PERIOD`] of simulated time (and at once after placement) one ray against the
    /// static ground of map items. Pass 15: it starts [`GROUND_RAY_UP_M`] above the origin along the truck's own up axis
    /// and runs [`GROUND_RAY_M`] along its own down axis, so it tilts with the truck. The hit's road or prefab item is
    /// [`TruckState::ground_item`] (0 for other ground), [`TruckState::ground_hit`] says whether anything was hit.
    /// Vehicles are never in `view`, as stock's filter leaves them out.
    fn ground_test(&mut self, view: &CollisionView) {
        self.ground_clock += DT;
        if self.ground_clock < GROUND_PERIOD {
            return;
        }
        self.ground_clock -= GROUND_PERIOD;
        self.ground_checks = self.ground_checks.wrapping_add(1);
        let up = self.rot * Vec3::new(0.0, 1.0, 0.0);
        let o = self.position();
        let start = [o[0] + f64::from(up.x * GROUND_RAY_UP_M), o[1] + f64::from(up.y * GROUND_RAY_UP_M), o[2] + f64::from(up.z * GROUND_RAY_UP_M)];
        let hit = view.cast(start, [-up.x, -up.y, -up.z], GROUND_RAY_M);
        self.ground_hit = hit.is_some();
        self.ground_item = hit.map_or(0, |h| h.item);
    }

    /// truck-physics-complete N8.1 (world step, vehicle pre-step, 2.2 step 1): every wheel steps its rest anchor. The vehicle flag that
    /// drops all anchors at once is not read (`false`), and the order of the contact axes in the stored offset is open (reader
    /// question tp-b7 N8.1 (4)): forward, up, right as given.
    fn rest_anchors(&mut self, pose: &Pose) {
        for (w, a) in self.wheels[..self.wheel_count].iter().zip(self.anchors.iter_mut()) {
            let point = pose.pos + pose.rot * w.mount - pose.up * w.radius;
            let v = pose.vel_at(point);
            let (long, lat) = (pose.fwd * w.angle.cos() + pose.right * w.angle.sin(), pose.right * w.angle.cos() - pose.fwd * w.angle.sin());
            a.step(
                &crate::rest_anchor::AnchorInput {
                    in_contact: w.contact,
                    spin_speed: w.omega * w.radius,
                    contact_vel_long: v.dot(long),
                    contact_vel_lat: v.dot(lat),
                    contact_point: point.to_array(),
                    axes: [long.to_array(), pose.up.to_array(), lat.to_array()],
                },
                DT,
                false,
            );
        }
    }

    /// The rest anchor of wheel `i` (N8.1), `None` while it is not set.
    pub fn rest_anchor(&self, i: usize) -> Option<crate::rest_anchor::Anchor> {
        self.anchors.get(i).and_then(|a| a.anchor)
    }

    /// Spec 3.3: the fifth wheel is a hard lock solved once a step, after the sub-steps.
    fn lock_fifth_wheel(&mut self) {
        let c = self.c;
        let Some(t) = self.trailer.as_mut() else { return };
        let mut a = Body { rot: self.rot, linvel: self.linvel, angvel: self.angvel, com_w: self.pos + self.rot * c.com, inv_mass: 1.0 / (c.mass + c.cabin), inv_mass_up: 1.0 / c.mass - 1.0 / (c.mass + c.cabin), inv_inertia: c.inv_inertia };
        let mut b = t.body();
        trailer::project(&mut a, &mut b, self.fifth_wheel - c.com, t.kingpin - t.com);
        self.rot = a.rot;
        self.pos = a.com_w - a.rot * c.com;
        t.rot = b.rot;
        t.pos = b.com_w - b.rot * t.com;
    }

    fn substep(&mut self, input: &Controls, view: &CollisionView, ground: &[Option<(Vec3, Vec3)>; 8]) {
        let c = self.c;
        let n = self.wheel_count;
        let (pos, rot, linvel, angvel) = (self.pos, self.rot, self.linvel, self.angvel);
        let pose = Pose::new(self.frame_origin, pos, rot, linvel, angvel, c.com);
        let (up, fwd, right, com_w) = (pose.up, pose.fwd, pose.right, pose.com_w);
        let vel_at = |p: Vec3| pose.vel_at(p);
        let speed = linvel.dot(fwd);

        let mut acc = Forces { force: Vec3::ZERO, torque: Vec3::ZERO, com: com_w };

        // 1. Steering (section 7).
        let lock = c.lock_deg;
        match self.steering_mode {
            SteeringMode::Absolute => {
                self.steer = approach(self.steer, input.steer.clamp(-1.0, 1.0), self.tuning.wheel_rate * H);
            }
            SteeringMode::Relative => {
                let u = if input.steer.abs() < 0.01 { 0.0 } else { input.steer.clamp(-1.0, 1.0) };
                let v_kmh = speed.abs() * 3.6;
                let s = self.spec.physics.steering_sensitivity;
                let m = (s[0] + v_kmh / 100.0 * (s[1] - s[0])).clamp(s[2], s[3]);
                // Trucks are heavier than 4000 kg, so the light-vehicle factor is 1 (7.2).
                let r_c = m * self.tuning.steer_sensitivity;
                let r_p = r_c * u.abs();
                if self.tuning.autocenter {
                    // 7.5, with the angle taken in the wheel's own frame
                    // (GA-5 [code]: the contact velocity is rotated into the steered wheel frame and not back): the error is the
                    // steering value plus how far the front wheels point away
                    // from where they travel. Right is positive here.
                    let (mut sum, mut count) = (0.0f32, 0.0f32);
                    for w in self.wheels[..n].iter().take(2).filter(|w| w.steered) {
                        let v = vel_at(pos + rot * w.mount - up * w.radius);
                        let (v_f, v_s) = (v.dot(fwd * w.angle.cos() + right * w.angle.sin()), v.dot(right * w.angle.cos() - fwd * w.angle.sin()));
                        sum += if v_f.abs() <= 0.01 { 0.0 } else { (v_s / v_f).atan().to_degrees() };
                        count += 1.0;
                    }
                    let travel = if count > 0.0 { (sum / count / lock).clamp(-1.0, 1.0) } else { 0.0 };
                    let err = self.steer - travel;
                    let ph = &self.spec.physics;
                    let k_s = ph.steering_speed_coef * (v_kmh / 100.0) * ph.steering_angle_coef * err.abs();
                    let center = (-sign(err) * k_s).clamp(-ph.steering_ratio_coef, ph.steering_ratio_coef);
                    self.steer = (self.steer + H * (sign(u) * r_p + center * r_c)).clamp(-1.0, 1.0);
                } else if u != 0.0 {
                    self.steer = approach(self.steer, sign(u), r_p * H);
                }
            }
        }
        let at = self.steer * (lock - 0.001) + c.table_n as f32;
        let ti = (at as usize).min(2 * c.table_n - 1);
        for (w, row) in self.wheels[..n].iter_mut().zip(&self.steer_table) {
            if w.steered {
                w.angle = row[ti] + (row[ti + 1] - row[ti]) * (at - ti as f32);
            }
        }

        // 2. and 3. Ground probes and suspension (5.8, section 6).
        let normal = wheels::suspension(&mut self.wheels[..n], &pose, view, &c.wheel, &mut acc);

        // 4a. Engine torque from last sub-step's engine speed (3.5, 3.6, 3.8).
        let e = &self.spec.engine;
        let g = self.ratio(self.gear);
        let in_gear = g != 0.0;
        let p = self.clutch;
        let rpm_e = self.engine_omega * RPM;
        let idle_eff = self.heat.engine_temp.map_or(e.rpm_idle, |t| crate::truck_heat::idle_rpm_eff(e.rpm_idle, e.cold_start_rpm, t));
        let asked = self.pedal;
        // truck-physics-complete 3.5: the six steps in order (`translated::effective_throttle`: stock, or our
        // `drivetrain_engine::effective_throttle` without a game). AdBlue is not
        // modelled (tank full, limit 1: stub, RUN TP-04). A stalled engine does not run, so the governor adds nothing.
        let (throttle_eff, cut) = crate::translated::effective_throttle(
            &drivetrain_engine::ThrottleEngine {
                electric: e.electric,
                turbo: c.turbo_rate > 0.0,
                volume: e.volume,
                rpm_limit: e.rpm_limit,
                rpm_limit_neutral: e.rpm_limit_neutral,
                hysteresis: e.rpm_limit_hysteresis,
                hysteresis_neutral: e.rpm_limit_neutral_hysteresis,
                no_adblue_power_limit: 1.0,
            },
            &drivetrain_engine::ThrottleIn {
                gear: self.gear,
                speed_ms: speed,
                pedal: if self.stalled { 0.0 } else { asked },
                rpm: rpm_e,
                idle_eff,
                k_neutral: c.k_neutral,
                k_gear: c.k_gear,
                cut: self.limiter_cut,
                prev: self.throttle_eff,
                clutch_pedal: p,
                adblue_left: 1.0,
                running: !self.stalled,
                h: H,
            },
            self.engine_omega,
            &self.torque_table,
        );
        self.limiter_cut = cut;
        self.throttle_eff = throttle_eff;
        // Automatic clutch: the lookup speed never drops under idle (3.7).
        let mut t_engine = engine_torque(&self.torque_table, c.t_max, c.resistance, self.throttle_eff, self.engine_omega.max(c.idle));
        t_engine *= 1.0 - 0.4 * self.tuning.wear.clamp(0.0, 1.0);
        // truck-physics-complete N1 `[code]` (3.6 "one more multiplier"): the engine torque is multiplied by the anti-slip limit `m`
        // (1 when anti-slip is off, the lock is engaged or no driven wheel spins).
        let m_limit = if self.tuning.anti_slip && !self.diff_lock { self.throttle_limit } else { 1.0 };
        t_engine *= m_limit;
        if self.stalled {
            t_engine = 0.0;
        }
        // Electric engines brake too (3.8) but the helper value `X` is not read (open item: electric engine-brake helper): stubbed at 0, so no electric engine brake as before.
        let kind = if e.electric { EngineKind::Electric } else { EngineKind::Diesel };
        // `brake-torque` BT-8: 0 when the clutch pedal is above 0 (p > 0 here). Gaps: the cold boost needs an engine temperature the truck lacks (0 now), and
        // the electric helper `T_e` is open (9.3). Fade is unclamped, K_b is max(0, intensity) and the ambient floor is in the tick: already in.
        let t_brake = translated::engine_brake(kind, self.engine_omega, p, self.engine_brake_eff, e.rpm_idle, 0.0, c.t_max, e.engine_brake, ELECTRIC_BRAKE_X);
        let t_net = t_engine - t_brake;

        // 4.4: what the driven wheels get. The guard of 4.4 (first reading,
        // section 9 row 5) drops engine braking while the gearbox side of the
        // clutch is more than 10 rad/s slower than the engine; it is applied
        // to the engine-side torque so that it also holds in reverse.
        let engage = (10.0 * (1.0 - p)).min(1.0).max(0.0).sqrt();
        let t_drive = if self.w_c < self.engine_omega - 10.0 { t_net.max(0.0) } else { t_net };
        let fd = c.final_drive;
        let (t_wheel, i_add, b_add) = if c.driven > 0.0 {
            (
                g * fd * engage * t_drive / c.driven,
                (engage * c.i_engine * g * g + c.i_trans) * fd * fd / c.driven,
                fd * fd / c.driven * (c.c_trans + air_brake::retarder_coefficient(self.spec.physics.transmission_viscosity_retarder_factor, self.retarder_level)),
            )
        } else {
            (0.0, 0.0, 0.0)
        };
        self.drive_torque = engage * t_drive;

        // 4b and 4c. Brakes, tire coefficients, wheel spin with the bristles (section 5).
        let pedal = self.brake_now.clamp(0.0, 1.0);
        let rise = if self.tuning.brake_rise > 0.0 { 1.0 - (-H / self.tuning.brake_rise).exp() } else { 1.0 };
        // Brake fade (brake-torque 3.3 [code]) needs the brake temperature, whose ambient (the air temperature) is unread: off (P = 1).
        let fade = self.brake_fade();
        let wheel_in = WheelInput { pedal, parking: input.parking_brake, fade, weather: self.weather, drive: (t_wheel, i_add, b_add), extra: self.slip_extra, rise };
        wheels::tires(&mut self.wheels[..n], &pose, &c.wheel, &wheel_in, &normal, &mut acc);
        self.torque_sent = if c.driven > 0.0 { g * fd * engage * t_drive } else { 0.0 };

        // Differential (4.5): locked, every driven wheel takes the mean speed;
        // open, the guard.
        if self.diff_lock && c.driven > 0.0 {
            let mean = self.driven_omega();
            for w in self.wheels[..n].iter_mut().filter(|w| w.powered) {
                w.omega = mean;
            }
        } else if c.driven > 0.0 {
            let sum: f32 = self.wheels[..n].iter().filter(|w| w.powered).map(|w| w.omega).sum();
            if sum.abs() > 1.0 && self.wheels[..n].iter().any(|w| w.powered && w.omega.abs() < 0.1) {
                let floor = 0.1 * sign(sum);
                let mut after = 0.0;
                for w in self.wheels[..n].iter_mut().filter(|w| w.powered) {
                    if w.omega.abs() < 0.1 {
                        w.omega = floor;
                    }
                    after += w.omega;
                }
                if after.abs() > 1e-6 {
                    for w in self.wheels[..n].iter_mut().filter(|w| w.powered) {
                        w.omega *= sum / after;
                    }
                }
            }
        }

        // 4d and 4e. Gearbox speed, then engine speed through the automatic clutch (4.1, 4.2 path B).
        let w_ds = fd * self.driven_omega();
        self.w_c = g * w_ds;
        if self.stalled && !(in_gear && p <= 0.9) {
            self.engine_omega = approach(self.engine_omega, 0.0, 100.0 * H);
        } else {
            let ph = &self.spec.physics;
            let mut v_c = ph.clutch_viscosity_factor + (ph.clutch_connected_viscosity_factor - ph.clutch_viscosity_factor) * (1.0 - p);
            v_c = v_c.min((1.0 + 9.0 * ((0.002 * (rpm_e - e.rpm_idle)).exp() - 1.0)).max(1.0));
            let x = (0.833333 * rpm_e / e.rpm_idle).clamp(0.2, 1.0);
            let k = x.powf(2.5 - 0.4 * self.tuning.clutch_range.clamp(0.1, 1.0)) * v_c * 0.04 * c.t_max;
            let ke = if in_gear { k * (1.0 - p) } else { 0.0 };
            self.engine_omega = (self.engine_omega + H * (t_net / c.i_engine + ke * self.w_c)) / (1.0 + H * ke);
        }
        // Stall (3.7): our gearbox has the automatic clutch, so the pedal-clutch rules do not run;
        // controller state 1 (waiting) skips the test as well. A stall zeroes the filtered speed.
        // Open: the consumers of the start flag and of the 4.0, 0.4 and 2.0 s stall timers.
        let out = drivetrain_stall::stall_step(&StallIn {
            gear: self.gear,
            stalled: self.stalled,
            auto_clutch: self.tuning.auto_clutch,
            ctl_state: 0, // the driver-input mode of 3.7 / "Skipping the pedal-clutch rule" (snapshot sweep), not the controller state; no clutch binding yet
            p,
            w_c: self.w_c,
            w_cf: self.w_cf,
            w_e: self.engine_omega,
            w_idle_eff: c.idle,
            volume: e.volume,
            electric: e.electric,
        });
        self.stalled = out.stalled;
        self.w_cf = if in_gear { out.w_cf } else { self.w_c };
        if self.crank > 0.0 {
            // The starter turns the engine at a fifth of idle speed until it catches.
            self.engine_omega = approach(self.engine_omega, 0.2 * c.idle, 4.0 * c.idle * H);
            self.crank -= H;
            if self.crank <= 0.0 {
                self.crank = 0.0;
                self.stalled = false;
                self.engine_omega = c.idle;
            }
        }

        // Shift execution (4.8, GB-C): the rates are `drivetrain_ctl`'s.
        let shift_time = self.spec.gearbox.shift_time.max(0.05);
        let kind = self.ctl_kind();
        match self.phase {
            Phase::Opening => {
                let rate = drivetrain_ctl::open_rate(kind, shift_time, self.gear, self.target_gear);
                self.clutch = (self.clutch + rate * H).min(1.0);
                if self.clutch >= 1.0 {
                    self.phase = Phase::Waiting;
                    // Out of neutral stock takes 14 frames from the pedal to the gear, the same in every
                    // `accel` recording, and keeps the throttle at 0 until then; the spec's half shift
                    // time (4.8) would be 30 frames with this gearbox.
                    self.wait = if self.target_gear == 0 { 0.0 } else if self.gear == 0 { PULL_AWAY_WAIT } else { drivetrain_ctl::neutral_wait(kind, shift_time) };
                }
            }
            Phase::Waiting => {
                self.wait -= H;
                if self.wait <= 0.0 {
                    self.gear = self.target_gear;
                    self.phase = Phase::Steady;
                }
            }
            Phase::Steady => {
                if self.gear == 0 {
                    self.clutch = 1.0;
                } else {
                    let rpm = self.engine_omega * RPM;
                    // GB-C4: 0.2 while the launch flag is set and the clutch side is at or under the gear's lower
                    // window end; above it the flag is ignored. `launching` stands for the flag (3.7: its rule
                    // without a converter is not read).
                    let rpm_c = (c.final_drive * self.driven_omega() * self.ratio(self.gear) * RPM).abs();
                    let down_n = self.window(self.gear.abs().max(1), self.ctl_throttle, 0.0).0;
                    let rate = drivetrain_ctl::engage_rate(kind, shift_time, self.launching, rpm_c, down_n, self.tuning.auto_clutch, rpm, e.rpm_idle);
                    // GB-C5: with the launch flag set (automatic clutch, no converter) the clutch moves only while
                    // the engine is above the lower window end and not falling.
                    let rpm_prev = if self.rpm_falling { rpm + 1.0 } else { rpm };
                    self.clutch = drivetrain_ctl::clutch_move(self.clutch, 0.0, rate, H, self.tuning.auto_clutch, kind.converter, self.launching, rpm, rpm_prev, down_n);
                    if self.clutch <= 0.0 {
                        self.launching = false;
                    }
                }
            }
        }

        // 5. Drag at the centre of mass (8.1), 6. gravity.
        let v_len = linvel.length();
        if v_len > 1e-5 {
            acc.force += linvel * (-c.drag * (speed * speed - 0.1).max(0.0) / v_len);
        }
        acc.force += Vec3::new(0.0, -c.mass * G, 0.0);

        // 7. Body corners against the ground: off (our own rule, no spec; owner order 12-13).
        let _ = ground;

        // 8. Velocity, then pose, explicitly (2.3). The cabin (`mass-and-centre` 5) is a second
        // body whose weight its own springs carry without pushing back on the chassis, so it
        // does not load the wheel springs, but the chassis has to move it along and across
        // through the cabin joint. In place of the cabin body and joint (`mass-and-centre` 9.3,
        // "without a cabin body"): along its up axis the chassis moves its own mass, in the other
        // two directions its mass plus the cabin's, with the cabin's weight down a slope added.
        // What the joint then puts on the chassis, the cabin's weight along the slope less its
        // mass times that acceleration, acts at the joint point, so a stop tips the nose down by
        // the joint's height over the centre of mass. The cabin's own turning is left out.
        let f_up = up * acc.force.dot(up);
        let cabin_g = Vec3::new(0.0, -c.cabin * G, 0.0);
        let cabin_g_flat = cabin_g - up * cabin_g.dot(up);
        let f_flat = acc.force - f_up + cabin_g_flat;
        let accel_flat = f_flat / (c.mass + c.cabin);
        self.linvel = linvel + f_up * (H / c.mass) + accel_flat * H;
        acc.torque += (pos + rot * c.cabin_joint - com_w).cross(cabin_g_flat - accel_flat * c.cabin);
        let local = rot.inverse() * acc.torque;
        self.angvel = angvel + rot * (local * c.inv_inertia) * H;
        // The trailer's own forces, then the fifth wheel on both bodies'
        // velocities, before either pose moves (8.3).
        if let Some(t) = self.trailer.as_mut() {
            t.substep(&self.frame_origin, view, pedal, input.parking_brake, if self.tuning.trailer_brake_fade { fade } else { 1.0 });
            let mut a = Body { rot, linvel: self.linvel, angvel: self.angvel, com_w, inv_mass: 1.0 / (c.mass + c.cabin), inv_mass_up: 1.0 / c.mass - 1.0 / (c.mass + c.cabin), inv_inertia: c.inv_inertia };
            let mut b = t.body();
            if self.sub + 1 == SUBSTEPS || !self.tuning.joint_per_step {
                trailer::couple(&mut a, &mut b, rot * (self.fifth_wheel - c.com), t.rot * (t.kingpin - t.com), &t.limits);
            }
            (self.linvel, self.angvel) = (a.linvel, a.angvel);
            (t.linvel, t.angvel) = (b.linvel, b.angvel);
            t.integrate();
        }
        let com_new = com_w + self.linvel * H;
        self.rot = (Quat::from_scaled_axis(self.angvel * H) * rot).normalize();
        self.pos = com_new - self.rot * c.com;
    }

    fn state(&self, input: &Controls) -> TruckState {
        let mut s = TruckState {
            tick: self.tick,
            position: self.position(),
            orientation: self.rot.to_array(),
            velocity: self.linvel.to_array(),
            angular_velocity: self.angvel.to_array(),
            wheel_count: self.wheel_count as u32,
            gear: self.gear,
            rpm: self.engine_omega * RPM,
            speed: self.linvel.dot(self.rot * Vec3::NEG_Z),
            throttle: input.throttle,
            brake: input.brake,
            steer: input.steer,
            steer_angle: (self.steer * (self.c.lock_deg - 0.001)).to_radians(),
            clutch_torque: self.drive_torque,
            flags: u32::from(self.phase != Phase::Steady) | u32::from(input.parking_brake) << 1 | u32::from(self.body_touched) << 2,
            ground_checks: self.ground_checks,
            ground_item: self.ground_item,
            ground_hit: self.ground_hit,
            shaft_omega: self.c.final_drive * self.driven_omega(),
            ..TruckState::default()
        };
        for (i, w) in self.wheels[..self.wheel_count].iter().enumerate() {
            s.wheel_speed[i] = w.omega;
            s.suspension[i] = (w.x * w.l_free).max(0.0);
            s.wheel_load[i] = w.load;
        }
        s
    }
}

#[cfg(test)]
mod sweep_tests;

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::collision::{CollisionView, SectorCollision};
    use crate::data::{AxleSpec, EngineSpec, GearboxSpec, PhysicsSii, TireSpec, TrailerSpec};
    use wts_stream::SectorId;

    pub(super) fn sample_spec() -> TruckSpec {
        TruckSpec {
            truck: "test.truck".into(),
            chassis: "6x4".into(),
            mass_kg: 9250.0,
            axles: vec![
                AxleSpec { z: -2.6, y: 0.51, half_track: 1.0, radius: 0.51, width: 0.3, dual: false, powered: false, steered: true, kerb_load_kg: 4500.0, residual_travel: 0.12, liftable: false, damping_factor: None, brake_rotor_diameter: None, disc_brake: true },
                AxleSpec { z: 1.4, y: 0.51, half_track: 1.0, radius: 0.51, width: 0.55, dual: true, powered: true, steered: false, kerb_load_kg: 2375.0, residual_travel: 0.12, liftable: false, damping_factor: None, brake_rotor_diameter: None, disc_brake: true },
                AxleSpec { z: 2.7, y: 0.51, half_track: 1.0, radius: 0.51, width: 0.55, dual: true, powered: true, steered: false, kerb_load_kg: 2375.0, residual_travel: 0.12, liftable: false, damping_factor: None, brake_rotor_diameter: None, disc_brake: true },
            ],
            engine: EngineSpec {
                name: "test".into(),
                torque_nm: 2500.0,
                curve: vec![(600.0, 0.55), (1000.0, 0.95), (1400.0, 1.0), (1900.0, 0.8), (2100.0, 0.0)],
                volume: 15.0,
                resistance_torque: 150.0,
                rpm_idle: 600.0,
                cold_start_rpm: 600.0,
                rpm_limit: 2100.0,
                rpm_limit_hysteresis: 50.0,
                rpm_limit_neutral: 2100.0,
                rpm_limit_neutral_hysteresis: 50.0,
                rpm_range_low_gear: (950.0, 1450.0),
                rpm_range_high_gear: (1100.0, 1550.0),
                rpm_range_power: (1250.0, 1750.0),
                rpm_range_engine_brake: (1300.0, 1900.0),
                engine_brake: 1.0,
                engine_brake_positions: 3,
                flywheel_inertia: 1.5,
                drivetrain_loss: 0.0,
                turbo: true,
                electric: false,
            },
            gearbox: GearboxSpec {
                name: "test_18".into(),
                forward: vec![14.4, 12.3, 10.4, 8.9, 7.5, 6.4, 5.4, 4.6, 3.9, 3.3, 2.8, 2.4, 2.0, 1.7, 1.4, 1.2, 1.0, 0.85],
                reverse: vec![-12.0, -3.5],
                final_drive: 3.36,
                shift_time: 0.7,
                retarder: 3,
                aux_brakes: Vec::new(),
                standard_class: false,
                stall_torque_ratio: 0.0,
            },
            physics: PhysicsSii {
                steering_speed_coef: 4.0,
                steering_angle_coef: 2.0,
                steering_ratio_coef: 0.95,
                steering_sensitivity: [1.0, 0.4, 0.2, 10.0],
                brake_torque_factor: 1.0,
                braking_curve_peak_rel: 1.5,
                brake_characteristic_rpm: 250.0,
                brake_balance: 1.1,
                max_brake_temperature: 200.0,
                brake_cooling_rate: 0.01,
                brake_friction_warming_rate: 4.0,
                cabin_mass: 650.0,
                cabin_suspension_travel: 0.05,
                damping_scaling_front_factor: 0.68,
                damping_scaling_rear_factor: 1.25,
                damping_scaling_trailer_factor: 0.35,
                fifth_wheel_pitch: 20.0,
                fifth_wheel_roll: 3.0,
                sway_bar_stiffness_factor: 2.0,
                thrust_characteristic_viscosity_factor: 1.0,
                transmission_viscosity_factor: 1.0,
                transmission_viscosity_retarder_factor: 1.0,
                wheel_viscosity_factor: 1.0,
                clutch_viscosity_factor: 1.0,
                clutch_connected_viscosity_factor: 10.0,
                inertia_scaling_const: 1.0,
                transmission_rel_flywheel_inertia: 0.5,
                air_resistance: 3.0,
                bristle_stiffness: [1.0, 1.0],
                bristle_damping: [1.0, 1.0],
                slip: [1.0, 1.0],
            },
            tires: TireSpec { roll_resistance: 0.006, grip_factor: 1.0, wet_grip: 0.9 },
            cog_height: 0.9,
            air_resistance: None,
            max_steering_angle: 40.0,
            chassis_wheelbase: 4.65,
            sway_bar_stiffness: 1.0,
            suspension_class: SuspensionClass::Heavy,
            tank_liters: 800.0,
            body_min: [-1.25, 0.4, -4.0],
            body_max: [1.25, 3.6, 3.5],
            fifth_wheel: [0.0, 1.1, 1.9],
            cabin_joint: [0.0, 1.2, -1.8],
            notes: Vec::new(),
        }
    }

    #[test]
    fn s15_1_the_ray_starts_a_metre_above_the_origin_and_hits_the_ground_the_truck_rests_on() {
        // Our origin settles about 1 cm under its ground (15.1 pass 15): a ray from the origin itself would miss.
        let view = flat_view();
        let mut truck = Truck::new(sample_spec(), Tuning::default(), [2000.0, 0.02, 2500.0], [0.0, -1.0]);
        let mut s = TruckState::default();
        for _ in 0..90 {
            s = truck.tick(Controls { parking_brake: true, ..Controls::default() }, &view);
        }
        assert!(s.position[1] < 0.0, "origin rests under the ground: {}", s.position[1]);
        assert!(s.ground_hit, "the ray from 1.0 m above the origin hits the ground");
        assert_eq!(s.ground_item, 0, "plain test ground has no item");
    }

    #[test]
    fn s15_1_ground_test_runs_on_placement_then_every_tenth_of_a_second() {
        let view = flat_view();
        let mut truck = Truck::new(sample_spec(), Tuning::default(), [2000.0, 0.02, 2500.0], [0.0, -1.0]);
        let checks: Vec<u32> = (0..13).map(|_| truck.tick(Controls::default(), &view).ground_checks).collect();
        // Placement: the first tick tests. Then each time 0.1 s of 1/60 s steps has added up in f32: every 6 steps.
        assert_eq!(checks, [1, 1, 1, 1, 1, 1, 2, 2, 2, 2, 2, 2, 3]);
        assert_eq!(truck.tick(Controls::default(), &view).ground_item, 0, "plain test ground has no item");
    }


    fn slope_view(rise_per_m_toward_neg_z: f32) -> CollisionView {
        // Ground height 0 at z = 4000 falling to ... rising toward -z: y = k * (4000 - z).
        let k = rise_per_m_toward_neg_z;
        let v = [[0.0, k * 4000.0, 0.0], [4000.0, k * 4000.0, 0.0], [4000.0, 0.0, 4000.0], [0.0, 0.0, 4000.0]];
        let col = Arc::new(SectorCollision::from_triangles(SectorId::new(0, 0), [0.0, 0.0, 0.0], &v, &[[0, 2, 1], [0, 3, 2]]));
        CollisionView::of(&[col])
    }

    /// driving-controls-complete 2.2 / DRV-06 [measured]: the latch fires on a stop facing uphill only (6.4 % grade).
    fn hill_latch_after_brake_press(heading: [f64; 2], y0: f64) -> (f32, f32) {
        let view = slope_view(0.064);
        let mut truck = Truck::new(sample_spec(), Tuning::default(), [2000.0, y0, 2500.0], heading);
        for _ in 0..240 {
            truck.tick(Controls { brake: 1.0, parking_brake: true, ..Controls::default() }, &view);
        }
        truck.tick(Controls { brake: 0.7, ..Controls::default() }, &view);
        let held = truck.hill_latch();
        truck.tick(Controls::default(), &view);
        (held, truck.hill_latch())
    }

    #[test]
    fn drv06_truck_latches_facing_uphill_only() {
        let (up, up_after) = hill_latch_after_brake_press([0.0, -1.0], 0.02 + 0.064 * 1500.0);
        assert_eq!(up, 1.0, "uphill stop with brake 0.7 sets the latch");
        assert!(up_after > 0.9 && up_after < 1.0, "decays 1 per s once the brake is off: {up_after}");
        let (down, _) = hill_latch_after_brake_press([0.0, 1.0], 0.02 + 0.064 * 1500.0);
        assert_eq!(down, 0.0, "downhill stop: no latch");
    }

    /// GB-N2c: with the hill latch set and the pedal at 0 the box drops to neutral; the same drive facing downhill (no latch) keeps its gear.
    fn gear_after_hill_brake(heading: [f64; 2]) -> (f32, i32) {
        let view = slope_view(0.064);
        let mut truck = Truck::new(sample_spec(), Tuning::default(), [2000.0, 0.02 + 0.064 * 1500.0, 2500.0], heading);
        for _ in 0..90 {
            truck.tick(Controls { throttle: 1.0, parking_brake: true, ..Controls::default() }, &view);
        }
        let in_gear = truck.gear;
        truck.tick(Controls { brake: 0.7, parking_brake: true, ..Controls::default() }, &view);
        let latch = truck.hill_latch();
        for _ in 0..3 {
            truck.tick(Controls { brake: 0.7, parking_brake: true, ..Controls::default() }, &view);
        }
        assert!(in_gear != 0, "in gear before the brake");
        (latch, truck.target_gear)
    }

    #[test]
    fn gbx_n2c_hill_latch_drops_the_box_to_neutral() {
        let (latch, target) = gear_after_hill_brake([0.0, -1.0]);
        assert!(latch > 0.0 && target == 0, "uphill: latch {latch}, target {target}");
        let (latch, target) = gear_after_hill_brake([0.0, 1.0]);
        assert!(latch == 0.0 && target != 0, "downhill: latch {latch}, target {target}");
    }
    pub(super) fn flat_view() -> CollisionView {
        let v = [[0.0, 0.0, 0.0], [4000.0, 0.0, 0.0], [4000.0, 0.0, 4000.0], [0.0, 0.0, 4000.0]];
        let col = Arc::new(SectorCollision::from_triangles(SectorId::new(0, 0), [0.0, 0.0, 0.0], &v, &[[0, 2, 1], [0, 3, 2]]));
        CollisionView::of(&[col])
    }

    #[test]
    fn engine_key_runs_the_engine_down_cranks_and_catches() {
        let view = flat_view();
        let mut truck = Truck::new(sample_spec(), Tuning::default(), [2000.0, 0.02, 2500.0], [0.0, -1.0]);
        for _ in 0..120 {
            truck.tick(Controls::default(), &view);
        }
        assert!(truck.engine_running());
        truck.set_engine(false);
        let mut s = TruckState::default();
        for _ in 0..600 {
            s = truck.tick(Controls { throttle: 1.0, ..Controls::default() }, &view);
        }
        assert!(!truck.engine_running() && s.rpm < 1.0, "off with a pedal down: rpm {}", s.rpm);
        assert!(!truck.cranking());
        truck.set_engine(true);
        assert!(truck.cranking());
        for _ in 0..30 {
            s = truck.tick(Controls::default(), &view);
        }
        assert!(truck.cranking() && s.rpm > 50.0 && s.rpm < 400.0, "cranking rpm {}", s.rpm);
        for _ in 0..240 {
            s = truck.tick(Controls::default(), &view);
        }
        assert!(truck.engine_running() && s.rpm > 500.0, "caught: rpm {}", s.rpm);
    }

    /// Spec 7.6: `N_deg` is the chassis `max_steering_angle` as given, and the centerline angle is
    /// `s * (N_deg - 0.001)`. A lock of 42.5 degrees must not become 43 (the table is read between
    /// whole degrees, so its last entry may lie past `N_deg`).
    #[test]
    fn steering_lock_keeps_a_fractional_max_steering_angle() {
        let view = flat_view();
        let spec = TruckSpec { max_steering_angle: 42.5, ..sample_spec() };
        let mut truck = Truck::new(spec, Tuning { wheel_rate: f32::INFINITY, ..Tuning::default() }, [2000.0, 0.02, 2500.0], [0.0, -1.0]);
        truck.set_steering_mode(SteeringMode::Absolute);
        let s = truck.tick(Controls { steer: 1.0, ..Controls::default() }, &view);
        let delta = 42.499f32;
        assert!((s.steer_angle.to_degrees() - delta).abs() < 1e-3, "centerline {} deg", s.steer_angle.to_degrees());
        // The inner (right) front wheel against exact Ackermann about the rear axles' mean (7.6 step 5).
        let w = &truck.wheels[1];
        let base = 0.5 * (1.4 + 2.7) - (-2.6);
        let radius = base / delta.to_radians().tan();
        let want = ((0.5 * (1.4 + 2.7) - w.mount.z) / (radius - w.mount.x)).atan().to_degrees();
        assert!((w.angle.to_degrees() - want).abs() < 0.05, "inner wheel {} deg, Ackermann {} deg", w.angle.to_degrees(), want);
    }

    pub(super) fn sample_trailer() -> TrailerSpec {
        let axle = |z: f32| AxleSpec { z, y: 0.5, half_track: 1.0, radius: 0.5, width: 0.55, dual: true, powered: false, steered: false, kerb_load_kg: 0.0, residual_travel: 0.12, liftable: false, damping_factor: None, brake_rotor_diameter: None, disc_brake: false };
        TrailerSpec {
            chassis: "test.trailer".into(),
            collision_z: None,
            wheel_parts: Vec::new(),
            mass_kg: 6000.0,
            gross_limit_kg: 36_000.0,
            axles: vec![axle(5.0), axle(6.3)],
            kingpin: [-0.2, 1.15, -6.0],
            cog_height: 1.0,
            cog_cargo_mass: (0.0, 20_000.0),
            cog_cargo_offset: ([0.0; 3], [0.0, 0.6, 0.0]),
            weight_distribution: 1,
            joint_limits: [None; 3],
            suspension_class: SuspensionClass::Heavy,
            body_min: [-1.3, 0.0, -7.0],
            body_max: [1.3, 4.0, 7.0],
            notes: Vec::new(),
        }
    }

    /// `brakes-shifts-coupling` 3.2: both coupling anchors come from model locators with the
    /// lateral x forced to 0. Locators a little off the centerline must not put the trailer beside the truck.
    #[test]
    fn coupling_anchors_sit_on_the_centerline() {
        let spec = TruckSpec { fifth_wheel: [0.3, 1.1, 1.9], ..sample_spec() };
        let mut truck = Truck::new(spec, Tuning::default(), [2000.0, 0.02, 2500.0], [0.0, -1.0]);
        truck.attach_trailer(sample_trailer(), 10_000.0);
        let t = truck.trailer_state().expect("coupled");
        // Heading -Z: the truck's and the trailer's model origins share x.
        assert!((t.position[0] - truck.position()[0]).abs() < 1e-4, "trailer x {} against truck x {}", t.position[0], truck.position()[0]);
    }

    /// A saved state with non-finite numbers (a damaged save) must not turn the whole simulation into NaN.
    #[test]
    fn restore_ignores_non_finite_numbers() {
        let view = flat_view();
        let mut truck = Truck::new(sample_spec(), Tuning::default(), [2000.0, 0.02, 2500.0], [0.0, -1.0]);
        let bad = ResumeState { velocity: [f32::NAN, 0.0, 1.0], angular_velocity: [0.0, f32::INFINITY, 0.0], rpm: f32::NAN, brake_temp: f32::NAN, steer: f32::NAN, gear: 3, ..ResumeState::default() };
        truck.restore(&bad);
        let mut s = TruckState::default();
        for _ in 0..30 {
            s = truck.tick(Controls::default(), &view);
        }
        let finite = s.position.iter().all(|v| v.is_finite()) && s.velocity.iter().chain(&s.angular_velocity).chain(&[s.rpm, s.steer_angle]).all(|v| v.is_finite());
        assert!(finite && truck.brake_temperature().is_finite(), "{s:?}, brake {}", truck.brake_temperature());
    }

    #[test]
    fn resume_keeps_speed_gear_and_engine_state() {
        let view = flat_view();
        let spec = sample_spec();
        let mut truck = Truck::new(spec.clone(), Tuning::default(), [2000.0, 0.02, 2500.0], [0.0, -1.0]);
        let drive_in = Controls { throttle: 0.85, ..Controls::default() };
        let mut last = TruckState::default();
        for _ in 0..360 {
            last = truck.tick(drive_in, &view);
        }
        assert!(last.speed > 10.0, "expected truck to accelerate past 10 m/s, got {}", last.speed);
        assert!(last.gear > 0, "expected forward gear, got {}", last.gear);
        let saved = truck.resume_state();

        let mut resumed = Truck::new(spec.clone(), Tuning::default(), last.position, [0.0, -1.0]);
        resumed.restore(&saved);
        let rs = resumed.resume_state();
        assert_eq!(rs.gear, saved.gear);
        assert_eq!(rs.range, saved.range);
        assert!((rs.rpm - saved.rpm).abs() < 1e-2);
        let mut after = resumed.tick(drive_in, &view);
        for _ in 0..9 {
            after = resumed.tick(drive_in, &view);
        }
        assert!((after.speed - last.speed).abs() < 2.0, "speed collapsed on resume: saved {}, got {}", last.speed, after.speed);
        assert!(after.gear > 0 && after.rpm > 650.0);

        // Stalled engine restores at 0 RPM when saved stalled.
        let stalled_in = ResumeState { stalled: true, gear: 0, rpm: 0.0, ..saved };
        let mut stopped = Truck::new(spec, Tuning::default(), last.position, [0.0, -1.0]);
        stopped.restore(&stalled_in);
        let st = stopped.tick(Controls::default(), &view);
        assert_eq!(st.rpm, 0.0);
    }

    #[test]
    fn bt4_fade_rows_unclamped() {
        // ocv-brk-fade rows with T_max 200: 37 -> 0.9075, 152 -> 0.62, 200 -> 0.5, -10 -> 1.025 (above 1 below 0 C).
        for (t, p) in [(37.0, 0.9075), (152.0, 0.62), (200.0, 0.5), (-10.0, 1.025)] {
            assert!((crate::brake_torque::fade_factor(t, 200.0) - p).abs() < 1e-5, "T {t}");
        }
    }

    #[test]
    fn bt_k_b_floors_brake_intensity_at_zero() {
        assert_eq!(brake_k_b(-0.5), 0.0);
        assert_eq!(brake_k_b(1.0), 1.0);
        assert_eq!(brake_k_b(1.5), 1.5);
    }
}

#[cfg(test)]
mod batch9_tests {
    use super::tests::{flat_view, sample_spec};
    use super::*;

    fn truck() -> Truck {
        Truck::new(sample_spec(), Tuning::default(), [2000.0, 0.02, 2500.0], [0.0, -1.0])
    }

    /// truck-physics-complete 3.5 step 1: `k_N` is the throttle where the 3.6 torque is zero at idle speed.
    #[test]
    fn s3_5_neutral_holding_throttle_zeroes_the_torque_at_idle() {
        let t = truck();
        let e = &t.spec.engine;
        let ktv = t.spec.physics.thrust_characteristic_viscosity_factor;
        let at = |u: f32| drivetrain_engine::engine_torque(&t.torque_table, e.torque_nm, e.resistance_torque, ktv, u, t.c.idle, 0.0, false, 0.0);
        let k = t.c.k_neutral;
        assert!((0.0001..=0.8).contains(&k));
        // The search tolerance is 0.01 in throttle: the sign changes inside one tolerance of k.
        assert!(at((k - 0.01).max(0.0001)) <= 0.0 && at(k + 0.01) >= 0.0, "torque at k-0.01 {} and k+0.01 {}", at(k - 0.01), at(k + 0.01));
    }

    /// 3.5 step 1 and 2: the governor holds the engine near idle in neutral with no pedal.
    #[test]
    fn s3_5_idle_governor_holds_idle_in_neutral() {
        let view = flat_view();
        let mut t = truck();
        let mut s = TruckState::default();
        for _ in 0..90 {
            s = t.tick(Controls::default(), &view);
        }
        let idle = t.spec.engine.rpm_idle;
        assert!(t.engine_running() && (s.rpm - idle).abs() < 0.1 * idle, "rpm {} idle {idle}", s.rpm);
    }

    /// 3.5 step 3: the neutral rev limit (hysteresis cut or soft fade) holds the engine at full pedal in neutral.
    #[test]
    fn s3_5_rev_limit_holds_in_neutral_at_full_pedal() {
        let view = flat_view();
        let mut t = truck();
        let limit = t.spec.engine.rpm_limit_neutral.max(t.spec.engine.rpm_limit);
        let mut top = 0.0f32;
        for _ in 0..90 {
            top = top.max(t.tick(Controls { throttle: 1.0, ..Controls::default() }, &view).rpm);
        }
        assert!(top < limit + 200.0, "peak {top} limit {limit}");
    }

    /// truck-physics-complete 7.6: the steered wheels' tables are `steering::build_truck_tables` (x sign flipped for
    /// right-positive), in radians. Entry at the centerline 0 is 0; a right turn turns the inner (right) wheel more.
    #[test]
    fn s7_6_steer_tables_come_from_the_batch_builder() {
        let t = truck();
        let n = t.wheel_count;
        let pos: Vec<crate::steering::WheelPos> = t.wheels[..n].iter().map(|w| crate::steering::WheelPos { x: -w.mount.x, z: w.mount.z, steered: w.steered }).collect();
        let built = crate::steering::build_truck_tables(t.c.table_n as u32, &pos).expect("the sample truck steers its first axle");
        let steered: Vec<usize> = (0..n).filter(|&i| t.wheels[i].steered).collect();
        assert_eq!(built.len(), steered.len());
        for (row, table) in steered.iter().zip(&built) {
            for (k, deg) in table.iter().enumerate() {
                assert!((t.steer_table[*row][k] - deg.to_radians()).abs() < 1e-7, "wheel {row} entry {k}");
            }
        }
        let mid = t.c.table_n;
        assert_eq!(t.steer_table[steered[0]][mid], 0.0);
        let right = steered.iter().copied().max_by(|&a, &b| t.wheels[a].mount.x.total_cmp(&t.wheels[b].mount.x)).unwrap();
        let left = steered.iter().copied().min_by(|&a, &b| t.wheels[a].mount.x.total_cmp(&t.wheels[b].mount.x)).unwrap();
        assert!(t.steer_table[right][mid + 10] > t.steer_table[left][mid + 10], "inner wheel of a right turn turns more");
    }

    fn drive_torque_after_one_tick(m: f32, lock: bool) -> f32 {
        let view = flat_view();
        let mut t = Truck::new(sample_spec(), Tuning { anti_slip: true, ..Tuning::default() }, [2000.0, 0.02, 2500.0], [0.0, -1.0]);
        for _ in 0..60 {
            t.tick(Controls::default(), &view);
        }
        t.set_diff_lock(lock);
        t.gear = 1;
        t.target_gear = 1;
        t.clutch = 0.0;
        t.throttle_limit = m;
        t.tick(Controls { throttle: 1.0, ..Controls::default() }, &view);
        t.drive_torque
    }

    /// truck-physics-complete N1 (3.6 "one more multiplier"): the engine torque is scaled by the limit `m`, and not
    /// while the differential lock is engaged.
    #[test]
    fn n1_the_limit_scales_engine_torque_and_the_lock_skips_it() {
        let free = drive_torque_after_one_tick(1.0, false);
        let limited = drive_torque_after_one_tick(0.3, false);
        let locked = drive_torque_after_one_tick(0.3, true);
        assert!(free.abs() > 1.0, "the free torque {free} is a real number");
        assert!(limited.abs() < 0.6 * free.abs(), "limited {limited} against free {free}");
        assert!((locked - free).abs() <= 1e-3 * free.abs().max(1.0), "locked {locked} against free {free}");
    }

    /// truck-physics-complete 4.5: with the lock engaged every driven wheel takes the mean speed after the wheel solve.
    #[test]
    fn s4_5_locked_differential_gives_the_driven_wheels_one_speed() {
        let view = flat_view();
        let mut t = truck();
        t.set_diff_lock(true);
        for _ in 0..90 {
            t.tick(Controls { throttle: 0.5, steer: 0.3, ..Controls::default() }, &view);
        }
        let n = t.wheel_count;
        let speeds: Vec<f32> = t.wheels[..n].iter().filter(|w| w.powered).map(|w| w.omega).collect();
        assert!(speeds.len() >= 2);
        assert!(speeds.iter().all(|w| (w - speeds[0]).abs() < 1e-4), "{speeds:?}");
    }

    /// truck-physics-complete 2.1, 2.3: a world step is 16666 us and the vehicle runs 3 sub-steps of a third of it.
    #[test]
    fn s2_3_three_substeps_of_a_third_of_the_world_step() {
        assert_eq!(STEP_US, 16_666);
        assert_eq!(SUBSTEPS, 3);
        assert!((H * SUBSTEPS as f32 - DT).abs() < 1e-7);
    }

    /// truck-physics-complete N8.1: a wheel in contact and at rest for 1 s sets its anchor; before that there is none.
    #[test]
    fn n8_1_a_resting_wheel_sets_its_anchor_after_one_second() {
        let view = flat_view();
        let mut t = truck();
        t.set_engine(false);
        for _ in 0..20 {
            t.tick(Controls { parking_brake: true, ..Controls::default() }, &view);
        }
        assert!((0..t.wheel_count).all(|i| t.rest_anchor(i).is_none()), "no anchor in the first second");
        for _ in 0..150 {
            t.tick(Controls { parking_brake: true, ..Controls::default() }, &view);
        }
        let set = (0..t.wheel_count).filter_map(|i| t.rest_anchor(i)).count();
        assert!(set > 0, "after 2.8 s of rest no wheel has an anchor");
    }

    /// Hook of GB-K1/K2 through `drivetrain_ctl`: not adaptive the armed flag is left as it is and `f` follows the pedal; adaptive it arms.
    #[test]
    fn gbx_hook_kickdown_and_throttle_steps() {
        let mut t = truck();
        t.tuning.adaptive_shift = 0.0;
        t.kick_armed = true;
        t.controller(&Controls { throttle: 0.5, ..Controls::default() }, 0.0, 0.0);
        assert!(t.kick_armed && !t.kickdown, "not adaptive: armed stays");
        assert_eq!(t.ctl_throttle, 0.5);
        t.tuning.adaptive_shift = 2.0;
        t.kick_armed = false;
        t.controller(&Controls { throttle: 0.5, ..Controls::default() }, 0.0, 0.0);
        assert!(t.kick_armed, "adaptive: f < 0.7 arms");
    }
}
