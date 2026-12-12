//! The stock mixer's routing, as `A:/dev/wts-re/specs/sound-rules.md` (sections 2 and 3) describes it:
//! which bus each event plays on, how outside sounds reach the cab, and each event's distance range.
//!
//! Marks follow the spec: `[data]` read from the banks, `[code]` read from the game's behavior,
//! `[inferred]` reasoned and not confirmed, `placeholder` ours where the spec found nothing.

use crate::fev::db_to_gain;

/// The buses the events route to (spec section 2, `[data]`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Bus {
    /// `cabin/interior`: stalks, blinkers, wipers, windows, warnings. Heard in the cab view only (`[code]`: the
    /// cabin bus is 1 in an interior view and 0 in an exterior one).
    Interior,
    /// `outside/exterior/truck_effects`: horn, horn_air, retarder, effects/* (air brake, air gear, air cutoff,
    /// reverse, lift axle, hook, trailer cables, gear grind and wrong).
    Effects,
    /// `truck_engine`: engine, start_bad (the start and stop samples belong to the engine event).
    Engine,
    /// `truck_exhaust`.
    Exhaust,
    /// `truck_turbo`.
    Turbo,
    /// `truck_noise`: aero, rain, suspension, brake squeal (the tire banks read as noise too).
    Noise,
}

/// The bus an event plays on, by the event's path in the banks (`event:/` prefix optional).
pub fn event_bus(path: &str) -> Option<Bus> {
    let p = path.strip_prefix("event:/").unwrap_or(path);
    let head = p.split('/').next().unwrap_or(p);
    Some(match head {
        "interior" => Bus::Interior,
        "horn" | "horn_air" | "retarder" | "effects" => Bus::Effects,
        "engine" if p == "engine/exhaust" => Bus::Exhaust,
        "engine" if p == "engine/turbo" => Bus::Turbo,
        "engine" => Bus::Engine,
        "noise" | "asphalt" | "gravel" | "grass" | "rumble" => Bus::Noise,
        _ => return None,
    })
}

/// Minimum and maximum distance in meters per event (spec section 3, `[data]`; the spec's line for brake_squeal is cut
/// after its 2 m minimum, so it has no row here). Paths are without `event:/`.
pub const DISTANCE: &[(&str, f32, f32)] = &[
    ("horn_air/default", 5.6, 400.0),
    ("horn/default", 5.6, 200.0),
    ("horn/volvo", 6.0, 200.0),
    ("engine/engine", 7.5, 200.0),
    ("engine/exhaust", 7.3, 150.0),
    ("engine/turbo", 5.0, 200.0),
    ("engine/start_bad", 5.0, 250.0),
    ("effects/air_brake", 2.0, 50.0),
    ("effects/air_brake_2", 1.8, 40.0),
    ("effects/air_brake_3", 2.0, 40.0),
    ("effects/air_gear", 2.2, 40.0),
    ("effects/air_gear_2", 1.0, 20.0),
    ("effects/air_gear_3", 2.2, 20.0),
    ("effects/air_cutoff", 2.0, 75.0),
    ("effects/reverse", 3.0, 85.0),
    ("effects/lift_axle", 4.0, 100.0),
    ("effects/trailer_cables", 4.0, 100.0),
    ("effects/hook_attach", 4.0, 100.0),
    ("effects/hook_detach", 4.0, 100.0),
    ("effects/gear_grind", 4.0, 100.0),
    ("effects/gear_wrong", 4.0, 100.0),
    ("retarder/retarder", 4.0, 100.0),
    ("noise/aero_noise", 4.0, 8.4),
    ("noise/rain_noise", 2.0, 40.0),
];

/// Distance range of an event, `(min, max)` meters.
pub fn distance_range(path: &str) -> Option<(f32, f32)> {
    let p = path.strip_prefix("event:/").unwrap_or(path);
    DISTANCE.iter().find(|d| d.0 == p).map(|d| (d.1, d.2))
}

/// Gain at `distance` meters from the source. PLACEHOLDER: the bank stores the roll-off curve and the spec did not
/// decode it; this is FMOD's default inverse shape (the spec's `[inferred]`): full level inside the minimum distance,
/// `min / distance` between, silent past the maximum. A distance of 0 (the listener at the source) is full level.
pub fn rolloff(min: f32, max: f32, distance: f32) -> f32 {
    if distance <= min {
        1.0
    } else if distance >= max {
        0.0
    } else {
        min / distance
    }
}

/// sound-complete SC-32 (one listener from the camera, sources at the 6.2 offsets).
/// Where an event's emitter sits, meters from the cab eye point in truck axes (x right, y up, z back), from
/// `sound-rules` 6.2 `[measured]` on a left-hand-drive Volvo VNL (applied to every truck: `[inferred]`). Engine,
/// exhaust and turbo share one emitter; tires sit at the trailer axles. An event the spec did not place (interior
/// clicks, gear and other effects) is at the eye point.
pub fn source_offset(path: &str) -> [f32; 3] {
    let p = path.strip_prefix("event:/").unwrap_or(path);
    let (group, name) = p.split_once('/').unwrap_or((p, ""));
    match (group, name) {
        ("engine", "engine" | "exhaust" | "turbo" | "start_bad") => [0.56, -1.43, -1.46],
        ("horn_air", _) => [0.56, -1.42, -0.50],
        ("horn", _) => [0.56, -2.42, -0.50],
        ("effects", n) if n.starts_with("air_brake") => [0.56, -2.42, 1.43],
        ("noise", "aero_noise") | ("interior", "window_move") => [-0.44, -0.92, -0.50],
        ("tires", _) => [0.0, -1.89, 13.0],
        _ => [0.0; 3],
    }
}

/// Distance from a listener at `listener` (same axes as [`source_offset`]) to `path`'s emitter.
pub fn source_distance(path: &str, listener: [f32; 3]) -> f32 {
    let o = source_offset(path);
    let d = [o[0] - listener[0], o[1] - listener[1], o[2] - listener[2]];
    (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt()
}

/// `rolloff` for a named event; 1 for an event without a distance row.
pub fn event_rolloff(path: &str, distance: f32) -> f32 {
    distance_range(path).map_or(1.0, |(min, max)| rolloff(min, max, distance))
}

/// Roll-off of `path` heard from `listener`, with the event's own distances from its bank (`min`, `max`; 0 or
/// less: not read, the [`DISTANCE`] row is used).
pub fn listener_rolloff(path: &str, min: f32, max: f32, listener: [f32; 3]) -> f32 {
    let d = source_distance(path, listener);
    if max > 0.0 && max > min { rolloff(min, max, d) } else { event_rolloff(path, d) }
}

/// Return-bus level in dB of `window_out` at `cabin_out` (spec section 2, `[data]` end points: -6 dB at 0, +4 dB at 1;
/// a straight line in dB between them is `[inferred]`).
pub(crate) fn window_out_db(cabin_out: f32) -> f32 {
    -6.0 + 10.0 * cabin_out.clamp(0.0, 1.0)
}

/// Return-bus level in dB of `window_left` and `window_right` (`[data]` end points: -7 dB at 0, -42 dB at 1; the line
/// between them is `[inferred]`).
pub(crate) fn window_side_db(cabin_out: f32) -> f32 {
    -7.0 - 35.0 * cabin_out.clamp(0.0, 1.0)
}

/// How loud an outside-bus sound is in the cab through the window return buses, relative to the windows-closed
/// state (`cabin_out` 1, both windows shut), which is 1.0. `[inferred]` mixing: the three returns add as amplitudes
/// and each side return is weighted by how far its window is open (`wnd_left`, `wnd_right`); the spec gives the
/// returns' automation by `cabin_out` only and does not say what `wnd_left` and `wnd_right` do to them.
/// `cabin_rot` has no use in the spec and is not read. The send levels are unknown, so the absolute level is
/// `interior_sound_volume` times this (spec: where stock applies `interior_sound_volume` was not found).
pub fn window_gain(cabin_out: f32, wnd_left: f32, wnd_right: f32) -> f32 {
    let open = db_to_gain(window_out_db(cabin_out)) + (wnd_left.clamp(0.0, 1.0) + wnd_right.clamp(0.0, 1.0)) * db_to_gain(window_side_db(cabin_out));
    open / db_to_gain(window_out_db(1.0))
}

/// Gain of a sound on `bus` for a listener `cab` of the way (0 outside, 1 in the cab view), where `interior_volume`
/// is `interior_sound_volume` (0.25, kept as it was; the spec did not find where stock applies it) and `window` is
/// [`window_gain`].
pub fn bus_gain(bus: Bus, cab: f32, interior_volume: f32, window: f32) -> f32 {
    let cab = cab.clamp(0.0, 1.0);
    match bus {
        // `[code]` exterior view: cabin bus 0. Interior view: 1.
        Bus::Interior => cab,
        // `[code]` interior view: outside bus 0 and the window returns carry the sound in; exterior view: 1.
        _ => 1.0 + (interior_volume * window - 1.0) * cab,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // sound-complete SC-32
    #[test]
    fn emitters_roll_off_from_the_spec_offsets() {
        // `sound-rules` 6.1 and 6.2: engine 1.46 ahead, 1.43 below, 0.56 inward of the eye, 7.5..300 m; tires 13.0 behind,
        // 1.89 below, 4..55 m.
        let eye = [0.0; 3];
        assert!((source_distance("engine/engine", eye) - 4.4901f32.sqrt()).abs() < 1e-4);
        assert_eq!(listener_rolloff("engine/engine", 7.5, 300.0, eye), 1.0);
        let tires = listener_rolloff("tires/asphalt", 4.0, 55.0, eye);
        assert!((tires - 4.0 / 172.5721f32.sqrt()).abs() < 1e-4, "{tires}");
        assert_eq!(listener_rolloff("noise/aero_noise", 4.0, 8.4, eye), 1.0);
        // A camera 20 m behind the eye.
        let behind = [0.0, 0.0, 20.0];
        let engine = listener_rolloff("event:/engine/engine", 7.5, 300.0, behind);
        assert!((engine - 7.5 / (0.3136f32 + 2.0449 + 21.46 * 21.46).sqrt()).abs() < 1e-4, "{engine}");
        // No bank distances: the table row (engine 7.5..200).
        assert!((listener_rolloff("engine/engine", 0.0, 0.0, behind) - engine).abs() < 1e-6);
        // Past the maximum: silent (aero noise 4..8.4 m).
        assert_eq!(listener_rolloff("noise/aero_noise", 4.0, 8.4, behind), 0.0);
    }

    #[test]
    fn closed_windows_keep_the_old_cab_level() {
        assert!((window_gain(1.0, 0.0, 0.0) - 1.0).abs() < 1e-6);
        assert!((bus_gain(Bus::Effects, 1.0, 0.25, 1.0) - 0.25).abs() < 1e-6);
        assert_eq!(bus_gain(Bus::Effects, 0.0, 0.25, 1.0), 1.0);
        assert_eq!(bus_gain(Bus::Interior, 0.0, 0.25, 1.0), 0.0);
        assert_eq!(bus_gain(Bus::Interior, 1.0, 0.25, 1.0), 1.0);
    }

    #[test]
    fn open_windows_let_the_side_returns_in() {
        let shut = window_gain(1.0, 0.0, 0.0);
        let open = window_gain(0.0, 1.0, 1.0);
        assert!(open > 0.5 * shut && open.is_finite());
        assert!(window_gain(0.0, 1.0, 1.0) > window_gain(0.0, 0.0, 0.0));
    }

    #[test]
    fn routing_and_distance_follow_the_spec_table() {
        assert_eq!(event_bus("event:/interior/stick_wipers"), Some(Bus::Interior));
        assert_eq!(event_bus("effects/hook_attach"), Some(Bus::Effects));
        assert_eq!(event_bus("horn_air/default"), Some(Bus::Effects));
        assert_eq!(event_bus("engine/exhaust"), Some(Bus::Exhaust));
        assert_eq!(event_bus("engine/engine"), Some(Bus::Engine));
        assert_eq!(event_bus("noise/aero_noise"), Some(Bus::Noise));
        assert_eq!(distance_range("event:/effects/air_gear_2"), Some((1.0, 20.0)));
        assert_eq!(event_rolloff("horn/default", 0.0), 1.0);
        assert_eq!(event_rolloff("horn/default", 300.0), 0.0);
        assert!((event_rolloff("horn/default", 11.2) - 0.5).abs() < 1e-6);
    }
}

/// "Event Cone Angle" of `path` heard from `listener` (same axes as [`source_offset`]), degrees 0..=180: the angle
/// between the event's forward vector and the direction from the emitter to the listener. The event's forward vector is
/// the truck's forward, -z in these axes (`sound-rules` 6.2 `[measured]`: every source's forward is the truck's
/// forward); the angle's definition is FMOD's documented one, 0 with the listener straight ahead of the event
/// (`[inferred]`, RQ-SND-CONE1: not confirmed against the library).
pub fn cone_angle_deg(path: &str, listener: [f32; 3]) -> f32 {
    let o = source_offset(path);
    let d = [listener[0] - o[0], listener[1] - o[1], listener[2] - o[2]];
    let len = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
    if len < 1e-4 {
        return 0.0;
    }
    (-d[2] / len).clamp(-1.0, 1.0).acos().to_degrees()
}

#[cfg(test)]
mod cone_tests {
    use super::cone_angle_deg;

    #[test]
    fn cone_angle_is_zero_ahead_and_180_behind_and_133_in_the_cab() {
        assert!(cone_angle_deg("event:/engine/engine", [0.56, -1.43, -11.46]) < 0.1);
        assert!((cone_angle_deg("event:/engine/engine", [0.56, -1.43, 8.54]) - 180.0).abs() < 0.1);
        let cab = cone_angle_deg("event:/engine/engine", [0.0; 3]);
        assert!((cab - 133.5).abs() < 0.5, "{cab}");
    }
}
