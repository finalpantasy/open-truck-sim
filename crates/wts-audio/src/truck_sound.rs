//! The truck's sound, as the game thread sees it.
//!
//! Each frame the game thread fills one [`TruckSoundState`] and hands it to a
//! [`TruckSound`]. The implementation decides what plays and sends voice
//! commands through the mixer's wait-free queue ([`Handle`]); nothing here
//! waits for the audio thread, and an update allocates nothing.
//!
//! Two implementations are planned:
//! - [`crate::truck_synth::SynthTruck`] (works today): synthesized loops, plus
//!   a few real one-shot samples found by name in the player's banks.
//! - the game's own events (rpm and load curves read from the bank's event
//!   data), once that data is understood. It implements the same trait and
//!   reads the same state; `docs/audio.md` says how it plugs in.

use crate::mixer::Handle;

/// What the tires roll on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Surface {
    #[default]
    Asphalt,
    Gravel,
    Grass,
    /// The rumble strip at the road's edge.
    Rumble,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum TurnSignal {
    #[default]
    Off,
    Left,
    Right,
    Hazard,
}

/// One frame of the truck, as sound needs it. Small and `Copy`: it is built on
/// the stack every frame.
///
/// The names follow the parameters the game's own events read (`engine/rpm`,
/// `engine/load`, `engine/brake`, `turbo`, `air_pressure`, `cabin_out`; see
/// `docs/audio.md` section 2), so the real-event implementation maps them one
/// to one.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TruckSoundState {
    /// The engine turns. False plays no engine at all.
    pub engine_on: bool,
    /// Engine speed, rev/min.
    pub rpm: f32,
    /// Pedal, 0 to 1.
    pub throttle: f32,
    /// Share of the torque available at this speed that the engine delivers, 0 to 1.
    pub engine_load: f32,
    /// Engine (exhaust) brake, 0 to 1.
    pub engine_brake: f32,
    /// Turbo boost, 0 to 1. Negative: not simulated, the implementation estimates it.
    pub turbo: f32,
    /// Road speed, m/s (negative in reverse).
    pub speed: f32,
    /// Selected gear: -1 reverse, 0 neutral, 1.. forward. A change of this
    /// number between two updates is the gear change event.
    pub gear: i32,
    /// A shift is in progress.
    pub shifting: bool,
    /// Service brake pressure, 0 to 1. Its release is the air release event.
    pub brake: f32,
    pub parking_brake: bool,
    /// Air tank pressure, 0 to 1 (the game's `air_pressure`).
    pub air_pressure: f32,
    /// Set for one update when a valve lets air go for a reason other than
    /// the two brakes (the dryer's purge, a suspension dump).
    pub air_release: bool,
    pub turn_signal: TurnSignal,
    pub horn: bool,
    /// The air horn key is down.
    pub air_horn: bool,
    pub surface: Surface,
    /// The listener sits in the cab (the game's `cabin_out` is the opposite).
    pub in_cab: bool,
    /// A trailer hangs on the fifth wheel. A change between two updates is the
    /// couple or uncouple event.
    pub trailer_coupled: bool,
    /// The starter is turning (the engine is not running yet). Its start is the starter sound.
    pub cranking: bool,
    /// Wiper sweep: 0 parked, 0.5 at the outer edge, back to 1 then parked again (the game's wiper animation phase).
    pub wiper_phase: f32,
    /// Normalized engine torque for the `load` parameter (`sound-rules` section 7, `[code]` smoothing, `[inferred]`
    /// normalization): 0 at the full engine-brake torque, 1 at the full torque. Negative: not given, `engine_load` is used.
    pub torque_x: f32,
    /// The torque level `A` where the engine delivers no torque (the spec's "zero-load torque level") on the same scale.
    pub torque_zero: f32,
    /// Global parameter `cabin_out`, 0..1 (1 with the windows closed; see `truck_buses::window_gain`).
    pub cabin_out: f32,
    /// Global parameters `wnd_left` and `wnd_right`, 0..1: how far each window is open.
    pub wnd_left: f32,
    pub wnd_right: f32,
    /// Global parameter `cabin_rot`, -pi..pi: camera yaw against the truck. Carried; nothing reads it (the spec gives no use).
    pub cabin_rot: f32,
    /// The engine definition's `rpm_limit` (`sound-rules` 1.3; the def default is 2500, stock values vary): the wobble value and the turbo rule's reference rpm.
    pub rpm_limit: f32,
    /// The listener (the camera) from the cab eye point in truck axes, meters: x right, y up, z back
    /// (`truck_buses::source_offset`). Zeros: at the eye point.
    pub listener: [f32; 3],
    /// Stalk and switch positions, for the click sounds (`sound-rules` section 8): the blinker stalk's side
    /// (not the hazard), the hazard switch, the wiper stalk's mode, the retarder lever's level, the light switch
    /// (0 off, 1 parking, 2 low beam), the high beam and the flash-to-pass.
    pub stalk: TurnSignal,
    pub hazard_switch: bool,
    pub wiper_mode: u8,
    pub retarder_level: u8,
    pub lights_stage: u8,
    pub high_beam: bool,
    pub flash_to_pass: bool,
}

impl Default for TruckSoundState {
    fn default() -> Self {
        TruckSoundState {
            engine_on: true,
            rpm: 0.0,
            throttle: 0.0,
            engine_load: 0.0,
            engine_brake: 0.0,
            turbo: -1.0,
            speed: 0.0,
            gear: 0,
            shifting: false,
            brake: 0.0,
            parking_brake: false,
            air_pressure: 1.0,
            air_release: false,
            turn_signal: TurnSignal::Off,
            horn: false,
            air_horn: false,
            surface: Surface::Asphalt,
            in_cab: false,
            trailer_coupled: false,
            cranking: false,
            wiper_phase: 0.0,
            torque_x: -1.0,
            torque_zero: 0.0,
            cabin_out: 1.0,
            wnd_left: 0.0,
            wnd_right: 0.0,
            cabin_rot: 0.0,
            rpm_limit: 2500.0,
            listener: [0.0; 3],
            stalk: TurnSignal::Off,
            hazard_switch: false,
            wiper_mode: 0,
            retarder_level: 0,
            lights_stage: 0,
            high_beam: false,
            flash_to_pass: false,
        }
    }
}

/// Something that turns truck states into sound.
pub trait TruckSound: Send {
    /// A short name for logs ("synth", "events").
    fn name(&self) -> &'static str;

    /// One frame. `dt` is the time since the last update, seconds. Sends voice
    /// commands through `audio`; must not block or allocate. A full queue is
    /// not an error: the next update sends the newer values.
    fn update(&mut self, audio: &mut Handle, state: &TruckSoundState, dt: f32);

    /// Fades every voice this implementation holds and forgets them.
    fn stop(&mut self, audio: &mut Handle);

    /// The engine event parameters sent in the last update, for the `--sound-wav` trace: rpm, load, brake, turbo,
    /// play and the cab mix (0 outside, 1 in the cab). `None` when this implementation sends no event parameters.
    fn params(&self) -> Option<[f32; 6]> {
        None
    }

    /// One line for the end-of-run log (what played from where). Not called per frame.
    fn report(&self) -> String {
        String::new()
    }
}
