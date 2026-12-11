//! Cab trigger rules of `sound-complete.md` section 3 as pure functions: window motor (SC-13), air brake sample group
//! sound-complete SC-13, SC-24, SC-26, SC-27, SC-28 (implemented below).
//! (SC-24), horn calls (SC-26), indicator lamp edges (SC-27) and the wiper half-sweep period (SC-28). No audio device;
//! callers feed the results to the slot events (`truck_slots`). Values: `[measured]` rows and the oracle tables SC-R5 to SC-R7.

/// Window opening rise per second while the key is held (sound-complete SC-13 `[measured]`).
pub const WINDOW_RATE: f32 = 0.24;

/// One window-motor step (sound-complete SC-13): `dir` is +1 (opening), -1 (closing) or 0 (key up). Returns the new
/// opening (0..1) and `window_stop`: 0 while the motor starts, 2 once the end is reached, else the previous value.
pub fn window_motor_step(open: f32, dir: i8, dt: f32, stop: f32) -> (f32, f32) {
    if dir == 0 {
        return (open, stop);
    }
    let next = (open + f32::from(dir) * WINDOW_RATE * dt).clamp(0.0, 1.0);
    let at_end = (dir > 0 && next >= 1.0) || (dir < 0 && next <= 0.0);
    (
        next,
        if at_end {
            2.0
        } else if open == next {
            stop
        } else {
            0.0
        },
    )
}

/// The four sample groups of the `air_brake_2` event by `air_pressure` (sound-complete SC-24, oracle SC-R5 `[data]`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AirGroup {
    /// 0.995 to 1: one sample, 0 dB.
    A,
    /// 0.65 to 0.995: 10 samples, -3 dB.
    B,
    /// 0.08 to 0.65: 10 samples, -3 dB.
    C,
    /// 0 to 0.08: 16 samples, -8 dB.
    D,
}

impl AirGroup {
    pub fn db(self) -> f32 {
        match self {
            AirGroup::A => 0.0,
            AirGroup::B | AirGroup::C => -3.0,
            AirGroup::D => -8.0,
        }
    }
    pub fn samples(self) -> u32 {
        match self {
            AirGroup::A => 1,
            AirGroup::B | AirGroup::C => 10,
            AirGroup::D => 16,
        }
    }
}

/// Group for an `air_pressure` value (sound-complete SC-24). The table gives ranges only; a value on a boundary goes to the
/// higher group (the oracle rows sit inside the ranges).
pub fn air_group(air_pressure: f32) -> AirGroup {
    let p = air_pressure.clamp(0.0, 1.0);
    if p >= 0.995 {
        AirGroup::A
    } else if p >= 0.65 {
        AirGroup::B
    } else if p >= 0.08 {
        AirGroup::C
    } else {
        AirGroup::D
    }
}

/// One FMOD call a horn press or release makes (sound-complete SC-26 `[measured]`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum HornCall {
    Stop,
    Start,
    /// The event's `play` parameter.
    Play(f32),
    /// Air horn: a fresh instance for this press, started.
    NewInstance,
}

/// Calls for the single-instance horn on a press (stop, start, `play` 1) or release (`play` 0) (sound-complete SC-26).
pub fn horn_calls(pressed: bool) -> &'static [HornCall] {
    if pressed {
        &[HornCall::Stop, HornCall::Start, HornCall::Play(1.0)]
    } else {
        &[HornCall::Play(0.0)]
    }
}

/// The air horn makes a new instance on each press and nothing on release (sound-complete SC-26).
pub fn air_horn_calls(pressed: bool) -> &'static [HornCall] {
    if pressed {
        &[HornCall::NewInstance]
    } else {
        &[]
    }
}

/// Seconds after the on edge at which the lamp goes off (sound-complete SC-27, oracle SC-R7).
pub const BLINK_OFF_AT: f32 = 0.33;
/// Measured period range of the indicator, seconds (sound-complete SC-27).
pub const BLINK_PERIOD: std::ops::RangeInclusive<f32> = 0.67..=0.70;

/// Whether the lamp is on `t` seconds after the first on edge, for an indicator of `period` seconds
/// (sound-complete SC-27): on at 0, off at +0.33 s, on again at +period. The click for each edge is `blinker_on` / `blinker_off`.
pub fn blinker_lamp_on(t: f32, period: f32) -> bool {
    t >= 0.0 && t % period < BLINK_OFF_AT
}

/// Measured spacing of the speed-2 wiper half-sweeps, seconds (sound-complete SC-28): 0.97 to 1.03.
pub const WIPER2_HALF_SWEEP: std::ops::RangeInclusive<f32> = 0.97..=1.03;

/// Whether a spacing between two speed-2 half-sweeps agrees with the measured range (sound-complete SC-28).
pub fn wiper2_spacing_ok(seconds: f32) -> bool {
    WIPER2_HALF_SWEEP.contains(&seconds)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// sound-complete SC-13 (oracle SC-R6): 0.24 at 1 s, 1.00 at 4.2 s, `window_stop` 0 on start and 2 at the end.
    #[test]
    fn sc13_window_motor_rise_and_stop() {
        let (mut open, mut stop) = (0.0, 1.0);
        for i in 1..=1000 {
            (open, stop) = window_motor_step(open, 1, 0.001, stop);
            if i == 1 {
                assert_eq!(stop, 0.0);
            }
            if i == 1000 {
                assert!((open - 0.24).abs() < 1e-3, "{open}");
            }
        }
        for _ in 0..3200 {
            (open, stop) = window_motor_step(open, 1, 0.001, stop);
        }
        assert_eq!((open, stop), (1.0, 2.0));
        assert_eq!(window_motor_step(0.4, 0, 1.0, 0.0), (0.4, 0.0));
        assert_eq!(window_motor_step(0.1, -1, 1.0, 0.0), (0.0, 2.0));
    }

    /// sound-complete SC-24 (oracle SC-R5).
    #[test]
    fn sc24_air_brake_group_table() {
        for (p, g) in [
            (1.0, AirGroup::A),
            (0.8, AirGroup::B),
            (0.3, AirGroup::C),
            (0.05, AirGroup::D),
        ] {
            assert_eq!(air_group(p), g, "{p}");
        }
        assert_eq!(
            (
                AirGroup::A.samples(),
                AirGroup::B.db(),
                AirGroup::D.samples(),
                AirGroup::D.db()
            ),
            (1, -3.0, 16, -8.0)
        );
    }

    /// sound-complete SC-26.
    #[test]
    fn sc26_horn_calls() {
        assert_eq!(
            horn_calls(true),
            [HornCall::Stop, HornCall::Start, HornCall::Play(1.0)]
        );
        assert_eq!(horn_calls(false), [HornCall::Play(0.0)]);
        assert_eq!(air_horn_calls(true), [HornCall::NewInstance]);
        assert!(air_horn_calls(false).is_empty());
    }

    /// sound-complete SC-27 (oracle SC-R7): on at 0, off at +0.33, next on at the period, for both ends of the measured range.
    #[test]
    fn sc27_blinker_edges() {
        for period in [*BLINK_PERIOD.start(), *BLINK_PERIOD.end()] {
            assert!(blinker_lamp_on(0.0, period) && blinker_lamp_on(0.32, period));
            assert!(!blinker_lamp_on(0.34, period) && !blinker_lamp_on(period - 0.01, period));
            assert!(blinker_lamp_on(period + 0.01, period));
        }
        assert!(!blinker_lamp_on(-0.1, 0.68));
    }

    /// sound-complete SC-28.
    #[test]
    fn sc28_wiper_two_spacing() {
        assert!(wiper2_spacing_ok(1.0) && wiper2_spacing_ok(0.97) && !wiper2_spacing_ok(1.2));
    }
}
