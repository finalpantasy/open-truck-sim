//! The truck's signal lights and horn as the driver sets them: turn signals with auto-cancel,
//! hazard lights, high beam, horn. One state behind a lock; `controls.rs` changes it from keys
//! and the gamepad, the frame loop steps it, and the dashboard and the sound read it.
//!
//! Stock keys (the install's `/def/default_input_setup.sii`): `[` left signal, `]` right signal,
//! F hazards, K high beam, H horn (held). Stock lamp ids in the route advisor's lamp layout are
//! in `docs/ui.md`.
//!
//! Flash rate: stock `blinker_delay` 0.4 s on, 0.4 s off (lamp-wiring.md 5). Not measured against stock: the
//! two steering shares of the auto-cancel.

use std::sync::Mutex;

use wts_audio::truck_sound::TurnSignal;

/// Seconds of one flash, on and off: twice the stock `blinker_delay`.
const PERIOD: f32 = 2.0 * crate::lamp_wiring::BLINKER_DELAY; // on 0.4 s, off 0.4 s (lamp-wiring 5)
/// Steering share (of full lock) past which a signal is armed to cancel.
const ARM: f32 = 0.30;
/// Steering share under which an armed signal cancels.
const CANCEL: f32 = 0.08;

struct State {
    /// The signal stalk: off, left or right.
    side: TurnSignal,
    hazard: bool,
    high_beam: bool,
    /// Horn sources held down (keyboard, gamepad).
    horn: [bool; 2],
    /// The air horn key (N) is down.
    air_horn: bool,
    /// The wheel went past [`ARM`] toward the signalled side.
    armed: bool,
    /// Seconds into the flash.
    phase: f32,
    /// What the last [`frame`] gave, for the dashboard.
    last: Frame,
}

static STATE: Mutex<State> = Mutex::new(State {
    side: TurnSignal::Off,
    hazard: false,
    high_beam: false,
    horn: [false; 2],
    air_horn: false,
    armed: false,
    phase: 0.0,
    last: Frame { signal: TurnSignal::Off, stalk: TurnSignal::Off, left: false, right: false, hazard: false, high_beam: false, horn: false, air_horn: false },
});

fn state() -> std::sync::MutexGuard<'static, State> {
    STATE.lock().unwrap_or_else(|e| e.into_inner())
}

/// One frame of the lights.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Frame {
    /// What the sound plays: the stalk's side, or hazard.
    pub signal: TurnSignal,
    /// The stalk's own side (not hazard), for the stalk click.
    pub stalk: TurnSignal,
    /// The left and right arrows are lit this frame (they flash).
    pub left: bool,
    pub right: bool,
    /// The hazard switch is on (its lamp flashes with the arrows).
    pub hazard: bool,
    /// The high beam is on (only with the lights on).
    pub high_beam: bool,
    pub horn: bool,
    /// The air horn key is down (stock: N; H is the plain horn).
    pub air_horn: bool,
}

/// A signal light key by number: 0 left signal, 1 right signal, 2 hazards, 3 high beam.
pub fn key(k: u8) {
    match k {
        0 => signal(false),
        1 => signal(true),
        2 => hazard(),
        3 => high_beam(),
        _ => {}
    }
}

/// The left (`false`) or right (`true`) signal key: on, or off when that side is already on.
pub fn signal(right: bool) {
    let mut s = state();
    let side = if right { TurnSignal::Right } else { TurnSignal::Left };
    s.side = if s.side == side { TurnSignal::Off } else { side };
    s.armed = false;
    if !s.hazard {
        s.phase = 0.0;
    }
}

/// The hazard key.
pub fn hazard() {
    let mut s = state();
    s.hazard = !s.hazard;
    s.phase = 0.0;
}

/// The high beam key.
pub fn high_beam() {
    let mut s = state();
    s.high_beam = !s.high_beam;
}

/// The horn key or button went down or up. `source`: 0 keyboard, 1 gamepad.
/// The air horn key (N) went down or up.
pub fn air_horn(down: bool) {
    state().air_horn = down;
}

pub fn horn(source: usize, down: bool) {
    state().horn[source.min(1)] = down;
}

/// Steps the lights by `dt` seconds. `steer` is the wheel, -1 full left to 1 full right;
/// `lights` is the light switch (the high beam needs it).
pub fn frame(dt: f32, steer: f32, lights: bool) -> Frame {
    // `OTS_SIGNALS=hazard,high,left,right`: the keys pressed once at the first frame, for a still
    // picture of the lamps.
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        for k in std::env::var("OTS_SIGNALS").unwrap_or_default().split(',') {
            match k.trim() {
                "left" => key(0),
                "right" => key(1),
                "hazard" => key(2),
                "high" => key(3),
                "parking" => PARKING_ONLY.store(true, std::sync::atomic::Ordering::Relaxed),
                _ => {}
            }
        }
    });
    let mut s = state();
    // Auto-cancel: the wheel goes toward the signalled side, then comes back to the middle.
    let toward = match s.side {
        TurnSignal::Left => -steer,
        TurnSignal::Right => steer,
        _ => 0.0,
    };
    if s.side != TurnSignal::Off {
        if toward > ARM {
            s.armed = true;
        } else if s.armed && toward < CANCEL {
            s.side = TurnSignal::Off;
            s.armed = false;
        }
    }
    let flashing = s.hazard || s.side != TurnSignal::Off;
    s.phase = if flashing { (s.phase + dt) % PERIOD } else { 0.0 };
    // `OTS_SIGNALS=steady` holds the arrows lit, for a still picture.
    // Read once: this runs every frame, and `var_os` and `to_string_lossy` allocate.
    static STEADY: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    let steady = *STEADY.get_or_init(|| std::env::var_os("OTS_SIGNALS").is_some_and(|v| v.to_string_lossy().contains("steady")));
    let lit = flashing && (steady || s.phase < PERIOD * 0.5);
    let f = Frame {
        signal: if s.hazard { TurnSignal::Hazard } else { s.side },
        stalk: s.side,
        left: lit && (s.hazard || s.side == TurnSignal::Left),
        right: lit && (s.hazard || s.side == TurnSignal::Right),
        hazard: s.hazard,
        high_beam: s.high_beam && lights && low_beam() > 0.0,
        horn: s.horn[0] || s.horn[1],
        air_horn: s.air_horn,
    };
    s.last = f;
    f
}

/// The last frame's lights, for the dashboard.
pub fn last() -> Frame {
    state().last
}

/// A dashboard lamp of the route advisor by its stock id: lit or not; `None` for a lamp that is
/// not one of these. 2401 left arrow, 2405 right arrow, 2404 high beam, 1080 hazard.
pub fn lamp(id: i32) -> Option<bool> {
    let f = last();
    match id {
        2401 => Some(f.left),
        2405 => Some(f.right),
        2404 => Some(f.high_beam),
        1080 => Some(f.hazard && (f.left || f.right)),
        _ => None,
    }
}

/// The light switch's stage after parking lights: 1 while only the parking lights are on.
static PARKING_ONLY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// The light switch key (stock L): off, parking lights, low beam, off. `on` is whether the
/// lights are on now; gives whether they are on after the press.
pub fn switch(on: bool) -> bool {
    use std::sync::atomic::Ordering::Relaxed;
    let parking = PARKING_ONLY.load(Relaxed);
    let (next_on, next_parking, name) = match (on, parking) {
        (false, _) => (true, true, "parking lights"),
        (true, true) => (true, false, "low beam"),
        (true, false) => (false, false, "off"),
    };
    PARKING_ONLY.store(next_parking, Relaxed);
    println!("light switch: {name}");
    next_on
}

/// 1 when the low beam is lit with the lights on, 0 on parking lights only.
pub fn low_beam() -> f32 {
    f32::from(u8::from(!PARKING_ONLY.load(std::sync::atomic::Ordering::Relaxed)))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One test: the state is one global.
    #[test]
    fn signals_flash_cancel_and_hazard() {
        signal(false);
        let f = frame(0.01, 0.0, false);
        assert_eq!((f.signal, f.left, f.right), (TurnSignal::Left, true, false));
        // Half a period on: the arrow is dark.
        assert!(!frame(PERIOD * 0.5, 0.0, false).left);
        // Turning left arms it; back to the middle cancels it.
        assert_eq!(frame(0.01, -0.5, false).signal, TurnSignal::Left);
        assert_eq!(frame(0.01, -0.2, false).signal, TurnSignal::Left);
        assert_eq!(frame(0.01, 0.0, false).signal, TurnSignal::Off);
        // A right turn does not cancel a left signal that was never turned into.
        signal(false);
        assert_eq!(frame(0.01, 0.5, false).signal, TurnSignal::Left);
        assert_eq!(frame(0.01, 0.0, false).signal, TurnSignal::Left);
        // The same key again turns it off.
        signal(false);
        assert_eq!(frame(0.01, 0.0, false).signal, TurnSignal::Off);
        // Hazards flash both sides and win over the stalk for the sound.
        signal(true);
        hazard();
        let f = frame(0.01, 0.0, false);
        assert_eq!((f.signal, f.left, f.right, f.hazard), (TurnSignal::Hazard, true, true, true));
        assert_eq!(lamp(1080), Some(true));
        hazard();
        signal(true);
        // High beam needs the light switch.
        high_beam();
        assert!(!frame(0.01, 0.0, false).high_beam);
        assert!(frame(0.01, 0.0, true).high_beam);
        assert_eq!(lamp(2404), Some(true));
        high_beam();
        horn(1, true);
        assert!(frame(0.01, 0.0, false).horn);
        horn(1, false);
        assert!(!frame(0.01, 0.0, false).horn);
        // A frame allocates nothing (goal rule 5). Here and not in alloc_free_tests: the state
        // is one global, and a second test running in parallel broke the flash checks above.
        let n = crate::alloc_free_tests::allocs(|| {
            for i in 0..2000 {
                let f = frame(0.016, ((i % 100) as f32 - 50.0) / 50.0, i % 3 == 0);
                std::hint::black_box((f, last(), lamp(2401), low_beam()));
            }
        });
        assert_eq!(n, 0, "truck_lights::frame allocated");
    }
}
