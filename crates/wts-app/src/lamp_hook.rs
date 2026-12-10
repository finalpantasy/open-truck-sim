//! Brake and reverse lamp inputs for `play.rs` (lamp-wiring 3 `[code]`, brake lamp rule and reverse rule). Gathers every
//! brake source and applies the cabin-electrics power gate through [`crate::lamp_wiring::brake_lit`] and
//! [`crate::lamp_wiring::reverse_lit`]. The fade (section 2) is the renderer's; section 6 is `lamp_wiring::trailer_word`.

/// What the frame knows about the brake sources.
pub struct Sources {
    /// Truck service brake level (`vb`).
    pub service: f32,
    /// Controller's own brake input (`cb`, the pedal value).
    pub own_input: f32,
    /// Third brake level (`vb2`, `[inferred]` the engine brake level; lights with no option).
    pub third: f32,
    /// Retarder level 0..1 (`vb3`) and the controller retarder flag (`cflag`: no producer yet, always false).
    pub retarder_level: f32,
    pub retarder_flag: bool,
    /// Transmission reports reverse.
    pub reverse: bool,
}

/// Cabin electrics on (lamp-wiring 3 `power`). Stub: the producer of the 0x4000 source is not specified (open), so the
/// engine running or cranking stands in for it.
pub fn power(engine_running: bool, cranking: bool) -> bool {
    engine_running || cranking
}

/// The lamp pair for the renderer: (brake, reverse) as 0 or 1. The retarder-light cvar is stubbed off (its stock
/// value is not in the spec; lamp-wiring 3 open).
pub fn lamps(power: bool, s: &Sources) -> (f32, f32) {
    let brake = crate::lamp_wiring::brake_lit(power, s.service, s.own_input, s.third, false, s.retarder_flag, s.retarder_level);
    (f32::from(u8::from(brake)), f32::from(u8::from(crate::lamp_wiring::reverse_lit(power, s.reverse))))
}

/// Gathers the sources from the frame (`crate::brakes` for the engine brake and retarder).
pub fn frame(power_on: bool, service: f32, own_input: f32, gear: i32) -> (f32, f32) {
    let (level, levels) = crate::brakes::retarder_level();
    lamps(power_on, &Sources {
        service,
        own_input,
        third: crate::brakes::engine_brake_level(),
        retarder_level: if levels == 0 { 0.0 } else { f32::from(level) / f32::from(levels) },
        retarder_flag: false,
        reverse: gear < 0,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s() -> Sources {
        Sources { service: 0.0, own_input: 0.0, third: 0.0, retarder_level: 0.0, retarder_flag: false, reverse: false }
    }

    #[test]
    fn no_power_no_lamps_whatever_the_sources() {
        // lamp-wiring 3: without power 0x20 and 0x100 are cleared.
        let all = Sources { service: 1.0, own_input: 1.0, third: 1.0, retarder_level: 1.0, retarder_flag: true, reverse: true };
        assert_eq!(lamps(false, &all), (0.0, 0.0));
        assert_eq!(lamps(true, &all), (1.0, 1.0));
    }

    #[test]
    fn each_brake_source_lights_with_power_and_the_retarder_needs_its_cvar() {
        // lamp-wiring 3 column map: vb, cb, vb2 light the lamp; vb3 and cflag only with the cvar (stubbed off).
        assert_eq!(lamps(true, &s()), (0.0, 0.0));
        assert_eq!(lamps(true, &Sources { service: 0.1, ..s() }).0, 1.0);
        assert_eq!(lamps(true, &Sources { own_input: 0.1, ..s() }).0, 1.0);
        assert_eq!(lamps(true, &Sources { third: 0.1, ..s() }).0, 1.0);
        assert_eq!(lamps(true, &Sources { retarder_level: 1.0, retarder_flag: true, ..s() }).0, 0.0);
        assert_eq!(lamps(true, &Sources { reverse: true, ..s() }), (0.0, 1.0));
    }

    #[test]
    fn power_follows_the_engine_stub() {
        assert!(!power(false, false));
        assert!(power(true, false) && power(false, true));
    }
}
