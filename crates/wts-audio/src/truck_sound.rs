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

/// Most axle sides the tractor or the trailer sounds can place (four axles).
pub const MAX_SIDES: usize = 8;

/// Meters along z within which wheels count as one axle.
const AXLE_GROUP: f32 = 0.3;

/// Where the tire events sit: one emitter per axle side of the tractor and of the trailer, from the truck's own wheel data
/// (`sound-rules` E6-2). Offsets are from the cab eye point in the same axes as [`TruckSoundState::listener`] (x right,
/// y up, z back).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WheelSet {
    pub tractor: [[f32; 3]; MAX_SIDES],
    pub tractor_n: usize,
    pub trailer: [[f32; 3]; MAX_SIDES],
    pub trailer_n: usize,
    /// Per-emitter surface under each wheel; `None` plays the state's `surface` (`sound-rules` E6-2: each wheel changes alone).
    pub tractor_surface: [Option<Surface>; MAX_SIDES],
    pub trailer_surface: [Option<Surface>; MAX_SIDES],
}

/// Tractor tire emitters sit this far below the eye point, on every axle (`sound-rules` E6-2).
pub const TRACTOR_EMITTER_DROP: f32 = 1.90;

impl Default for WheelSet {
    fn default() -> Self {
        WheelSet { tractor: [[0.0; 3]; MAX_SIDES], tractor_n: 0, trailer: [[0.0; 3]; MAX_SIDES], trailer_n: 0, tractor_surface: [None; MAX_SIDES], trailer_surface: [None; MAX_SIDES] }
    }
}

impl WheelSet {
    /// A set from emitter offsets already relative to the eye (tests and offline measurements); extra offsets past [`MAX_SIDES`] are dropped.
    pub fn from_offsets(tractor: &[[f32; 3]], trailer: &[[f32; 3]]) -> WheelSet {
        let mut w = WheelSet::default();
        w.tractor_n = tractor.len().min(MAX_SIDES);
        w.tractor[..w.tractor_n].copy_from_slice(&tractor[..w.tractor_n]);
        w.trailer_n = trailer.len().min(MAX_SIDES);
        w.trailer[..w.trailer_n].copy_from_slice(&trailer[..w.trailer_n]);
        w
    }

    /// Puts every tractor emitter at the fixed height below the eye (`sound-rules` E6-2).
    pub fn fix_tractor_height(&mut self) {
        for a in &mut self.tractor[..self.tractor_n] {
            a[1] = -TRACTOR_EMITTER_DROP;
        }
    }

    /// One emitter per axle side from wheel centers in the vehicle's frame (x right, y up, z back): wheels within
    /// [`AXLE_GROUP`] meters along z are one axle, and the dual wheels on one side of the centerline (x < 0 is left)
    /// make one side. The emitter is the mean of the group, relative to `eye`. Nearest the front first.
    pub fn axle_sides(centers: &[[f32; 3]], eye: [f32; 3]) -> ([[f32; 3]; MAX_SIDES], usize) {
        Self::axle_sides_placed(centers, |c| c, eye)
    }

    /// [`axle_sides`](Self::axle_sides) for a vehicle that sits turned and moved in the truck's frame (a coupled trailer): wheels
    /// are grouped in the vehicle's own frame, so the sides stay apart however far it articulates, and only each group's mean
    /// goes through `place` into the frame of `eye`.
    pub fn axle_sides_placed(centers: &[[f32; 3]], place: impl Fn([f32; 3]) -> [f32; 3], eye: [f32; 3]) -> ([[f32; 3]; MAX_SIDES], usize) {
        let mut at = [[0.0; 3]; MAX_SIDES];
        // Each group: z of the axle (first wheel), side, sum of the centers, wheels in it.
        let mut groups = [(0.0f32, false, [0.0f32; 3], 0u32); MAX_SIDES];
        let mut n = 0;
        for c in centers {
            let right = c[0] >= 0.0;
            let at_group = groups[..n].iter().position(|g| g.1 == right && (g.0 - c[2]).abs() <= AXLE_GROUP);
            let g = match at_group {
                Some(g) => g,
                None if n < MAX_SIDES => {
                    groups[n] = (c[2], right, [0.0; 3], 0);
                    n += 1;
                    n - 1
                }
                None => continue,
            };
            for k in 0..3 {
                groups[g].2[k] += c[k];
            }
            groups[g].3 += 1;
        }
        // Nearest the front first (the most negative z), left before right.
        groups[..n].sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
        for (o, g) in at.iter_mut().zip(&groups[..n]) {
            let m = g.3 as f32;
            let p = place([g.2[0] / m, g.2[1] / m, g.2[2] / m]);
            *o = [p[0] - eye[0], p[1] - eye[1], p[2] - eye[2]];
        }
        (at, n)
    }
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
    /// Where the tire events sit ([`WheelSet`]); no wheels placed (the default) plays no tire event.
    pub wheels: WheelSet,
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
    /// sound-complete SC-2 sources of the engine-brake level. `Some`: the level is `engine_brake::brake_level` of them
    /// (`engine_brake` is not read); `None`: the caller gives the finished level in `engine_brake`.
    pub eb_inputs: Option<crate::engine_brake::EbInputs>,
    /// sound-complete SC-2 retarder sources. `None`: no retarder value is fed.
    pub retarder_inputs: Option<crate::engine_brake::RetarderInputs>,
}

impl TruckSoundState {
    /// sound-complete SC-2: the engine-brake level B for this frame.
    pub fn brake_level(&self) -> f32 {
        match self.eb_inputs {
            Some(e) => crate::engine_brake::brake_level(e.enabled, e.toggle, e.axis1, e.axis2),
            None => self.engine_brake.clamp(0.0, 1.0),
        }
    }

    /// sound-complete SC-2: the engine `brake` parameter, clamp((1 - throttle) x B, 0, 1).
    pub fn brake_param(&self) -> f32 {
        crate::engine_brake::brake_param(self.throttle.clamp(0.0, 1.0), self.brake_level())
    }

    /// sound-complete SC-2: the retarder value (0 without sources or without a retarder) and its rpm when not 0.
    pub fn retarder(&self) -> (f32, Option<f32>) {
        let Some(r) = self.retarder_inputs else { return (0.0, None) };
        let v = crate::engine_brake::retarder_value(r.count, r.lever1, r.lever2);
        (v, crate::engine_brake::retarder_rpm(v, r.shaft_omega))
    }
}

impl Default for TruckSoundState {
    fn default() -> Self {
        TruckSoundState {
            engine_on: true,
            rpm: 0.0,
            throttle: 0.0,
            engine_load: 0.0,
            engine_brake: 0.0,
            eb_inputs: None,
            retarder_inputs: None,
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
            wheels: WheelSet::default(),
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

#[cfg(test)]
mod sc2_tests {
    use super::*;
    use crate::engine_brake::{EbInputs, RetarderInputs};

    // sound-complete SC-2: the engine `brake` parameter the engine event gets is clamp((1 - throttle) x B, 0, 1), B from the sources.
    #[test]
    fn sc2_engine_event_brake_comes_from_the_sources() {
        let on = EbInputs { enabled: true, toggle: false, axis1: 0.3, axis2: 0.6 };
        let s = TruckSoundState { throttle: 0.25, eb_inputs: Some(on), ..TruckSoundState::default() };
        assert!((s.brake_param() - 0.75 * 0.6).abs() < 1e-6);
        let off = TruckSoundState { eb_inputs: Some(EbInputs { enabled: false, toggle: true, ..on }), ..s };
        assert_eq!(off.brake_param(), 0.0);
        let toggled = TruckSoundState { throttle: 0.0, eb_inputs: Some(EbInputs { toggle: true, ..on }), ..s };
        assert_eq!(toggled.brake_param(), 1.0);
        // No sources: the caller's finished level is used.
        let plain = TruckSoundState { throttle: 0.5, engine_brake: 0.8, ..TruckSoundState::default() };
        assert!((plain.brake_param() - 0.4).abs() < 1e-6);
    }

    // sound-complete SC-2: the retarder value is the larger lever when the transmission has a retarder; its rpm is the shaft omega x 9.549296.
    #[test]
    fn sc2_retarder_value_and_rpm_reach_the_state() {
        let r = RetarderInputs { count: 1, lever1: 0.2, lever2: 0.5, shaft_omega: 100.0 };
        let s = TruckSoundState { retarder_inputs: Some(r), ..TruckSoundState::default() };
        let (v, rpm) = s.retarder();
        assert_eq!(v, 0.5);
        assert!((rpm.unwrap() - 954.9296).abs() < 1e-2);
        let none = TruckSoundState { retarder_inputs: Some(RetarderInputs { count: 0, ..r }), ..s };
        assert_eq!(none.retarder(), (0.0, None));
        assert_eq!(TruckSoundState::default().retarder(), (0.0, None));
    }
}

#[cfg(test)]
mod wheel_tests {
    use super::*;

    /// A 6x4 tractor with the Volvo VNL's numbers (`sound-rules` E6-2) in the chassis frame: eye 0.56 m left of the centerline
    /// and 2.4 m above the wheel centers, steer wheels single, drive wheels dual (centers 0.17 m either side of the axle side).
    #[test]
    fn dual_wheels_make_one_emitter_per_axle_side() {
        let eye = [-0.56, 2.4, 0.0];
        let mut w = Vec::new();
        for (z, dual) in [(-1.43, false), (3.47, true), (4.86, true)] {
            for k in [-1.0f32, 1.0] {
                let x = if dual { 0.97 * k } else { 1.13 * k };
                for d in if dual { vec![-0.17, 0.17] } else { vec![0.0] } {
                    w.push([x + d, 0.5, z]);
                }
            }
        }
        let (at, n) = WheelSet::axle_sides(&w, eye);
        assert_eq!(n, 6);
        // Spec check values, cab-eye x right, y up, z forward, so z here is the negative of the spec's.
        let want = [[-0.57, -1.9, -1.43], [1.69, -1.9, -1.43], [-0.41, -1.9, 3.47], [1.53, -1.9, 3.47], [-0.41, -1.9, 4.86], [1.53, -1.9, 4.86]];
        for (a, b) in at.iter().zip(want) {
            assert!(a.iter().zip(b).all(|(p, q)| (p - q).abs() < 0.02), "{a:?} against {b:?}");
        }
    }

    #[test]
    fn a_trailer_axle_side_count_follows_its_axles() {
        let w: Vec<[f32; 3]> = [6.0f32, 7.3, 8.6].iter().flat_map(|&z| [[-0.9, 0.5, z], [-1.2, 0.5, z], [0.9, 0.5, z], [1.2, 0.5, z]]).collect();
        let (_, n) = WheelSet::axle_sides(&w, [0.0; 3]);
        assert_eq!(n, 6);
        assert_eq!(WheelSet::axle_sides(&[], [0.0; 3]).1, 0);
    }

    #[test]
    fn trailer_sides_stay_four_at_any_articulation() {
        // A 2-axle trailer: wheel rows 9.6 and 12.3 m behind the kingpin, +-0.95 m, kingpin 0.4 m right of the truck's centerline.
        let local = [[-0.95f32, 0.5, 9.6], [0.95, 0.5, 9.6], [-0.95, 0.5, 12.3], [0.95, 0.5, 12.3]];
        for deg in [0.0f32, 8.0, 20.0, 45.0] {
            let (s, c) = deg.to_radians().sin_cos();
            let place = |p: [f32; 3]| [0.4 + p[0] * c + p[2] * s, p[1], -p[0] * s + p[2] * c];
            let (at, n) = WheelSet::axle_sides_placed(&local, place, [0.0; 3]);
            assert_eq!(n, 4, "{deg} deg");
            for (i, l) in local.iter().enumerate() {
                let w = place(*l);
                assert!((at[i][0] - w[0]).abs() < 1e-4 && (at[i][2] - w[2]).abs() < 1e-4, "{deg} deg emitter {i}: {:?} against {w:?}", at[i]);
            }
        }
    }

    #[test]
    fn grouping_after_rotation_merges_sides() {
        // The old order (rotate into the truck frame, then group) loses emitters at 8 degrees: what the fix replaces.
        let local = [[-0.95f32, 0.5, 9.6], [0.95, 0.5, 9.6], [-0.95, 0.5, 12.3], [0.95, 0.5, 12.3]];
        let (s, c) = 8.0f32.to_radians().sin_cos();
        let turned: Vec<[f32; 3]> = local.iter().map(|p| [0.4 + p[0] * c + p[2] * s, p[1], -p[0] * s + p[2] * c]).collect();
        assert!(WheelSet::axle_sides(&turned, [0.0; 3]).1 < 4);
    }

    #[test]
    fn tractor_emitters_sit_1_90_below_the_eye() {
        let mut w = WheelSet::from_offsets(&[[0.0, 0.3, 1.0], [1.0, -4.0, 2.0]], &[]);
        w.fix_tractor_height();
        assert_eq!((w.tractor[0][1], w.tractor[1][1]), (-1.9, -1.9));
    }
}
