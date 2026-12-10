//! The parts of the sound state that need more than a field copy: the torque scale of the stock `load`
//! parameter and the stalk and switch positions for the click sounds (`docs/sound.md`, spec
//! `sound-rules.md` sections 6.2, 7 and 8). `play.rs` calls [`state`] once a frame (sound hook 4) and [`listener`] after the camera.

use wts_audio::truck_sound::TruckSoundState;

thread_local! {
    /// The listener from the cab eye point in truck axes, set by [`listener`] after the camera is placed (so the sound
    /// uses last frame's camera).
    static LISTENER: std::cell::Cell<[f32; 3]> = const { std::cell::Cell::new([0.0; 3]) };
}

/// Records where the camera `cam` is against the truck at `pos`, `rot` with the driver's eye `eye` (chassis frame,
/// -z forward): the listener for the next frame's distance roll-off (`sound-rules` 6.2). `play.rs` calls it once a
/// frame after the camera (sound hook 5).
pub fn listener(cam: [f64; 3], pos: glam::DVec3, rot: glam::Quat, eye: glam::Vec3) {
    let local = rot.inverse() * (glam::DVec3::from(cam) - pos).as_vec3() - eye;
    LISTENER.set(local.to_array());
}

/// Engine numbers the torque scale needs, from the truck's spec.
#[derive(Clone, Copy)]
pub struct Engine {
    /// Peak torque, N m.
    pub peak: f32,
    /// `resistance_torque`, N m at 2000 rev/min.
    pub resistance: f32,
    /// Engine definition `rpm_limit`: the wobble value and the turbo rule's reference rpm (`sound-rules` 1.3).
    pub rpm_limit: f32,
}

/// The extra fields: normalized torque `x` and the zero-torque level `A` (`[inferred]` scale: 0 at the engine's own
/// friction torque, 1 at the peak torque, so a free-running engine is at `A`), the stalk and switch positions.
pub fn state(engine: Engine, rpm: f32, torque: f32, lights: &crate::truck_lights::Frame, lights_on: bool, wiper_mode: u8) -> TruckSoundState {
    // The engine's friction torque at this speed, the term of the drive model's own friction line (a magnitude).
    let w = rpm.max(0.0) / 9.5493;
    let friction = (0.0015 * w + 0.66) * engine.resistance;
    let span = (engine.peak + friction).max(1.0);
    let level = crate::brakes::retarder_level().0;
    TruckSoundState {
        torque_x: ((torque + friction) / span).clamp(0.0, 1.0),
        torque_zero: (friction / span).clamp(0.0, 1.0),
        stalk: lights.stalk,
        hazard_switch: lights.hazard,
        wiper_mode,
        retarder_level: level,
        rpm_limit: engine.rpm_limit, // sound-rules 1.3: the def value, not the 2500 default
        lights_stage: if !lights_on { 0 } else if crate::truck_lights::low_beam() > 0.0 { 2 } else { 1 },
        high_beam: lights.high_beam,
        flash_to_pass: false, // no flash-to-pass key in `ots play` yet
        listener: LISTENER.get(),
        ..Default::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_engine_def_rpm_limit_reaches_the_sound_state() {
        // sound-rules 1.3: wobble value and turbo reference are the def's rpm_limit, not the 2500 default.
        let frame = crate::truck_lights::Frame { signal: wts_audio::truck_sound::TurnSignal::Off, stalk: wts_audio::truck_sound::TurnSignal::Off, left: false, right: false, hazard: false, high_beam: false, horn: false, air_horn: false };
        let s = state(Engine { peak: 2000.0, resistance: 100.0, rpm_limit: 2100.0 }, 1000.0, 0.0, &frame, false, 0);
        assert_eq!(s.rpm_limit, 2100.0);
    }
}
