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
    ("engine/engine", 6.75, 200.0), // min measured from the stock runtime (RQ-SND-RO1, LV-27)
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

/// The spatializer roll-off curves of the banks (`sound-rules` E6-4, FMOD's public documentation).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rolloff {
    /// Type 0: `(1 - (d - min) / (max - min))^2` between the distances.
    LinearSquared,
    /// Type 3: the quieter of the inverse curve (`min / d`) and the linear-squared curve; silent at the maximum.
    InverseTapered,
}

impl Rolloff {
    /// From the bank's roll-off number: 0 is linear-squared; every other number the banks use (3) is inverse-tapered.
    pub fn from_bank(kind: u32) -> Rolloff {
        if kind == 0 { Rolloff::LinearSquared } else { Rolloff::InverseTapered }
    }
}

/// Gain at `distance` meters from the source for the roll-off `kind` between `min` and `max`: full level inside the
/// minimum distance, silent from the maximum on. A distance of 0 (the listener at the source) is full level.
pub fn rolloff(min: f32, max: f32, distance: f32, kind: Rolloff) -> f32 {
    if distance <= min {
        return 1.0;
    }
    if distance >= max {
        return 0.0;
    }
    let linear_squared = (1.0 - (distance - min) / (max - min)).powi(2);
    match kind {
        Rolloff::LinearSquared => linear_squared,
        Rolloff::InverseTapered => (min / distance).min(linear_squared),
    }
}

/// sound-complete SC-32 (one listener from the camera, sources at the 6.2 offsets).
/// Where an event's emitter sits, meters from the cab eye point in truck axes (x right, y up, z back), from
/// `sound-rules` 6.2 `[measured]` on a left-hand-drive Volvo VNL (applied to every truck: `[inferred]`). Engine,
/// exhaust and turbo share one emitter; tires sit at the trailer axles. An event the spec did not place (interior
/// clicks, gear and other effects) is at the eye point.
/// A tire event sits at its own wheel: `wheel` is that wheel's offset from the eye (`sound-rules` E6-2, [`crate::truck_sound::WheelSet`]);
/// without one (the synth fallback) it keeps the old single point.
pub fn source_offset(path: &str, wheel: Option<[f32; 3]>) -> [f32; 3] {
    let p = path.strip_prefix("event:/").unwrap_or(path);
    let (group, name) = p.split_once('/').unwrap_or((p, ""));
    match (group, name) {
        ("engine", "engine" | "exhaust" | "turbo" | "start_bad") => [0.56, -1.43, -1.46],
        ("horn_air", _) => [0.56, -1.42, -0.50],
        ("horn", _) => [0.56, -2.42, -0.50],
        ("effects", n) if n.starts_with("air_brake") => [0.56, -2.42, 1.43],
        ("noise", "aero_noise") => wheel.unwrap_or(aero_offset(0)),
        ("interior", "window_move") => [-0.44, -0.92, -0.50],
        ("tires", _) => wheel.unwrap_or([0.0, -1.89, 13.0]),
        _ => [0.0; 3],
    }
}

/// Emitter of aero-noise instance `k` (`sound-rules` E6-3b `[measured]`): the two instances sit 2.00 m apart along the truck's
/// right axis. Pass it as the `wheel` argument of [`source_offset`] to place that instance.
pub fn aero_offset(k: usize) -> [f32; 3] {
    [[-0.44, -0.91, -0.50], [1.57, -0.91, -0.50]][k.min(1)]
}

/// Distance from a listener at `listener` (same axes as [`source_offset`]) to `path`'s emitter.
pub fn source_distance(path: &str, wheel: Option<[f32; 3]>, listener: [f32; 3]) -> f32 {
    let o = source_offset(path, wheel);
    let d = [o[0] - listener[0], o[1] - listener[1], o[2] - listener[2]];
    (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt()
}

/// Roll-off type of an event without bank settings: the interior events use type 0 (`sound-rules` E6-4), the rest type 3.
fn table_kind(path: &str) -> Rolloff {
    if path.strip_prefix("event:/").unwrap_or(path).starts_with("interior/") { Rolloff::LinearSquared } else { Rolloff::InverseTapered }
}

/// `rolloff` for a named event; 1 for an event without a distance row.
pub fn event_rolloff(path: &str, distance: f32) -> f32 {
    distance_range(path).map_or(1.0, |(min, max)| rolloff(min, max, distance, table_kind(path)))
}

/// The engine event's inverse-law minimum distance as measured from the shipped FMOD Studio runtime (`sound-rules`
/// LV-27: 6.75 / d above 12 m, level flat to about 6 m). The bank header reads 8 m, 1.2 to 1.5 dB too loud from 12 m on.
const ENGINE_EVENT_MIN: f32 = 6.75;

/// Roll-off of `path` heard from `listener`, with the event's own distances from its bank (`min`, `max`; 0 or
/// less: not read, the [`DISTANCE`] row is used).
pub fn listener_rolloff(path: &str, wheel: Option<[f32; 3]>, min: f32, max: f32, kind: Rolloff, listener: [f32; 3]) -> f32 {
    let d = source_distance(path, wheel, listener);
    let min = if max > min && path.strip_prefix("event:/").unwrap_or(path) == "engine/engine" { ENGINE_EVENT_MIN } else { min };
    if max > 0.0 && max > min { rolloff(min, max, d, kind) } else { event_rolloff(path, d) }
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
    // sound-complete SC-32, `sound-rules` E6-2 (one emitter per wheel) and E6-4 (the banks' roll-off types)
    #[test]
    fn two_aero_emitters_sit_at_the_stock_offsets() {
        // sound-rules E6-3b: instance 0 at (-0.44, -0.91, -0.50), instance 1 at (+1.57, -0.91, -0.50) from the eye.
        let (a, b) = (aero_offset(0), aero_offset(1));
        assert_eq!(a, [-0.44, -0.91, -0.50]);
        assert_eq!(b, [1.57, -0.91, -0.50]);
        let eye = [0.0; 3];
        let (da, db) = (source_distance("noise/aero_noise", Some(a), eye), source_distance("noise/aero_noise", Some(b), eye));
        assert!((da - 1.13).abs() < 0.01, "{da}");
        assert!((db - 1.89).abs() < 0.01, "{db}");
        let t = Rolloff::InverseTapered;
        assert_eq!(listener_rolloff("noise/aero_noise", Some(a), 4.0, 8.4, t, eye), 1.0);
        assert_eq!(listener_rolloff("noise/aero_noise", Some(b), 4.0, 8.4, t, eye), 1.0);
        // A listener 6 m right of the eye is 4.4 m from instance 1 and 6.4 m from instance 0.
        let right = [6.0, 0.0, 0.0];
        let ga = listener_rolloff("noise/aero_noise", Some(a), 4.0, 8.4, t, right);
        let gb = listener_rolloff("noise/aero_noise", Some(b), 4.0, 8.4, t, right);
        assert!(gb > ga + 0.05, "{ga} {gb}");
    }

    #[test]
    fn emitters_roll_off_from_the_spec_offsets() {
        // `sound-rules` 6.1: engine 1.46 ahead, 1.43 below, 0.56 inward of the eye, 7.5..300 m.
        let eye = [0.0; 3];
        let tapered = Rolloff::InverseTapered;
        assert!((source_distance("engine/engine", None, eye) - 4.4901f32.sqrt()).abs() < 1e-4);
        assert_eq!(listener_rolloff("engine/engine", None, 7.5, 300.0, tapered, eye), 1.0);
        // A tire event sits at its own wheel: the Volvo's right front wheel (E6-2: 1.70 right, 1.91 below, 1.43 ahead of the
        // cab-eye point; z is back here) is 2.97 m from the eye, inside the 4 m minimum.
        let front_right = [1.70, -1.91, -1.43];
        assert_eq!(source_offset("tires/asphalt", Some(front_right)), front_right);
        assert_eq!(listener_rolloff("tires/asphalt", Some(front_right), 4.0, 55.0, tapered, eye), 1.0);
        // The rear drive axle's left wheel, 4.86 m behind: 5.2 m from the eye, past the minimum.
        let drive_left = [-0.39, -1.90, 4.86];
        let d = source_distance("tires/asphalt", Some(drive_left), eye);
        assert!((d - (0.39f32 * 0.39 + 1.9 * 1.9 + 4.86 * 4.86).sqrt()).abs() < 1e-4);
        let g = listener_rolloff("tires/asphalt", Some(drive_left), 4.0, 55.0, tapered, eye);
        assert!((g - 4.0 / d).abs() < 1e-4, "{g}");
        // A camera 20 m behind the eye: engine 21.46 m, inverse 6.75 / d (RQ-SND-RO1, measured stock).
        let behind = [0.0, 0.0, 20.0];
        let engine = listener_rolloff("event:/engine/engine", None, 7.5, 300.0, tapered, behind);
        assert!((engine - 6.75 / (0.3136f32 + 2.0449 + 21.46 * 21.46).sqrt()).abs() < 1e-4, "{engine}");
        // No bank distances: the table row (engine 7.5..200).
        assert!((listener_rolloff("engine/engine", None, 0.0, 0.0, tapered, behind) - engine).abs() < 1e-6);
    }

    #[test]
    /// RQ-SND-RO1 (LV-27, LV-28), stock FMOD Studio 2.03.11 measured: event-only level relative to the level at 3 m.
    #[test]
    fn engine_and_exhaust_events_roll_off_like_the_measured_stock_events() {
        let tapered = Rolloff::InverseTapered;
        let at = |path: &str, min: f32, max: f32, d: f32| 20.0 * listener_rolloff(path, None, min, max, if path.ends_with("exhaust") { Rolloff::LinearSquared } else { tapered }, [0.56, -1.43, -1.46 + d]).log10();
        // Engine bank header 8..200 m; the listener is d m from the emitter (the listener sits d m behind the emitter, on its z axis).
        let near = at("event:/engine/engine", 8.0, 200.0, 3.0);
        for (d, stock) in [(12.0, -5.0), (18.9, -9.0), (27.5, -12.3), (40.0, -15.6), (80.0, -21.6)] {
            let got = at("event:/engine/engine", 8.0, 200.0, d) - near;
            assert!((got - stock).abs() <= 0.7, "engine {d} m: ours {got}, stock {stock}");
        }
        // Exhaust, relative to 6 m: nearly flat to 12 m, then steep.
        let near = at("event:/engine/exhaust", 8.0, 150.0, 6.0);
        for (d, stock) in [(12.0, -0.5), (18.9, -1.4), (27.5, -2.6), (40.0, -4.5), (80.0, -12.4)] {
            let got = at("event:/engine/exhaust", 8.0, 150.0, d) - near;
            assert!((got - stock).abs() <= 0.7, "exhaust {d} m: ours {got}, stock {stock}");
        }
    }

    #[test]
    fn rolloff_types_follow_the_spatializer() {
        // 4..55 m: at 10 m inverse is 0.4 and linear-squared 0.7785, at 40 m inverse 0.1 and linear-squared 0.0865.
        let lin = |d: f32| (1.0 - (d - 4.0) / 51.0).powi(2);
        assert!((rolloff(4.0, 55.0, 10.0, Rolloff::LinearSquared) - lin(10.0)).abs() < 1e-5);
        assert!((rolloff(4.0, 55.0, 10.0, Rolloff::InverseTapered) - 0.4).abs() < 1e-5);
        assert!((rolloff(4.0, 55.0, 40.0, Rolloff::InverseTapered) - lin(40.0)).abs() < 1e-5);
        assert!(rolloff(4.0, 55.0, 40.0, Rolloff::InverseTapered) < 0.1);
        assert_eq!(rolloff(4.0, 55.0, 55.0, Rolloff::InverseTapered), 0.0);
        assert_eq!(rolloff(4.0, 55.0, 3.0, Rolloff::LinearSquared), 1.0);
        assert_eq!(Rolloff::from_bank(0), Rolloff::LinearSquared);
        assert_eq!(Rolloff::from_bank(3), Rolloff::InverseTapered);
    }

    // E6-7 (measured through FMOD): the range is the event header's, the type the 3D panner's.
    #[test]
    fn e6_7_check_rows() {
        let db = |g: f32| 20.0 * g.log10();
        assert!((db(rolloff(8.0, 150.0, 24.8, Rolloff::LinearSquared)) + 2.19).abs() < 0.01);
        assert!((db(rolloff(8.0, 150.0, 149.0, Rolloff::LinearSquared)) + 86.1).abs() < 0.1);
        assert_eq!(rolloff(8.0, 150.0, 200.0, Rolloff::LinearSquared), 0.0);
        assert!((db(rolloff(4.0, 75.0, 60.0, Rolloff::InverseTapered)) + 27.01).abs() < 0.01);
        assert!((db(rolloff(8.0, 300.0, 24.8, Rolloff::InverseTapered)) + 9.83).abs() < 0.01);
    }

    #[test]
    fn aero_is_silent_outside_the_cab() {
        // aero_noise 4..8.4 m, type 3: the listener at the eye hears it in full, a chase camera not at all (E6-4); even 7.5 m
        // out the tapered curve is far below the inverse level.
        let aero = |at: f32| listener_rolloff("noise/aero_noise", None, 4.0, 8.4, Rolloff::InverseTapered, [0.0, 0.0, at]);
        assert_eq!(aero(0.0), 1.0);
        assert!(aero(7.5) < 0.1, "{}", aero(7.5));
        assert_eq!(aero(23.8), 0.0);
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
    let o = source_offset(path, None);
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
