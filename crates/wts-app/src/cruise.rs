//! Cruise control: C holds the speed the truck has when the key is pressed; C again or the
//! brake lets go. Stock key from the install's `/def/default_input_setup.sii` (`cruiectrl`,
//! keyboard C, gamepad B held); stock has no default keys for faster, slower or resume.
//!
//! It works on the driver's pedal, not inside the simulation: each frame it raises the throttle
//! the simulation gets to what holds the set speed. It never brakes, so the truck runs over the
//! set speed downhill.
//!
//! Not measured against stock: the lowest speed it takes (30 km/h here, the figure players
//! report), how hard it pulls back to the set speed, and that only the brake cancels it.

use std::sync::Mutex;

/// Lowest speed cruise control takes, m/s (30 km/h).
const MIN_SPEED: f32 = 30.0 / 3.6;
/// Brake input that cancels it (spec C5, driver-assists.md).
const BRAKE_CANCEL: f32 = 0.01;
/// Throttle per m/s under the set speed.
const GAIN: f32 = 0.6;
/// Default step grid in the player's unit: `g_cruise_control_grid` is 5 in a fresh profile.
const DEFAULT_GRID: f32 = 5.0;
/// Displayed units per km/h (spec 2).
pub const UNIT_KMH: f32 = 1.0;
pub const UNIT_MPH: f32 = 0.6214;
/// Throttle per m/s under the set speed, per second (takes up the load of a hill).
const GAIN_SLOW: f32 = 0.10;
/// Throttle added per second per m/s2 the truck is slowing down: stock's throttle climbs while the truck still
/// runs over the set speed, at about 0.6 per m/s2 per second; 0.8 and an integral gain of 0.10 fit the stock curve of the `cruise` script (docs/controls.md, 2026-12-06).
const GAIN_ACCEL: f32 = 0.8;
/// The most of the pedal at the press that the hold starts from: a steady pedal is the load, a floored one is not.
const HOLD_START_MAX: f32 = 0.35;

/// Spec C2: the set speed (km/h) after one step up. `u` is the unit factor, `grid` is
/// `g_cruise_control_grid` (raised to 1), `limit_kmh` the speed limiter (None when off).
pub fn step_up_kmh(set_kmh: f32, u: f32, grid: f32, limit_kmh: Option<f32>) -> f32 {
    let g = grid.max(1.0);
    let s = u * set_kmh;
    let mut next = (((s + 0.5) / g).floor() + 1.0) * g;
    if let Some(l) = limit_kmh {
        next = next.min((u * l / g).ceil() * g);
    }
    next / u
}

/// Spec C3: the set speed (km/h) after one step down, or None when it falls under 30 km/h (cruise off).
pub fn step_down_kmh(set_kmh: f32, u: f32, grid: f32) -> Option<f32> {
    let g = grid.max(1.0);
    let s = u * set_kmh;
    let next = ((s - 0.5) / g).floor() * g / u;
    (next >= MIN_SPEED * 3.6 - 1e-4).then_some(next)
}

/// Spec C5 flags besides the brake input: what else cancels cruise.
/// C5 (gap6-assist 12-10): parking-brake flag, manual trailer brake level above 0, engine-brake position not 0.
#[derive(Clone, Copy, Default, Debug)]
pub struct Cancels {
    pub clutch: bool,
    pub engine_brake_key: bool,
    pub retarder: bool,
    /// `g_cruise_control_smart < 0` with a retarder set by the player keeps cruise on (C5).
    pub retarder_allowed: bool,
    pub neutral: bool,
    pub vehicle_block: bool,
    pub ai_controlled: bool,
    pub parking_brake: bool,
    /// Manual trailer brake level (key ramp); above 0 cancels.
    pub trailer_brake: f32,
    /// Engine-brake position; non-zero cancels.
    pub engine_brake_pos: i32,
}

impl Cancels {
    const NONE: Cancels = Cancels {
        clutch: false,
        engine_brake_key: false,
        retarder: false,
        retarder_allowed: false,
        neutral: false,
        vehicle_block: false,
        ai_controlled: false,
        parking_brake: false,
        trailer_brake: 0.0,
        engine_brake_pos: 0,
    };

    fn any(&self) -> bool {
        self.clutch
            || self.engine_brake_key
            || (self.retarder && !self.retarder_allowed)
            || self.neutral
            || self.vehicle_block
            || self.ai_controlled
            || self.parking_brake
            || self.trailer_brake > 0.0
            || self.engine_brake_pos != 0
    }
}

/// Player settings the steps read.
#[derive(Clone, Copy, Debug)]
pub struct Settings {
    /// Displayed units per km/h ([`UNIT_KMH`] or [`UNIT_MPH`]).
    pub unit: f32,
    /// `g_cruise_control_grid`, in the displayed unit.
    pub grid: f32,
    /// Speed limiter, km/h, when `g_use_speed_limiter` is on.
    pub limiter_kmh: Option<f32>,
}

struct State {
    /// The key was pressed since the last frame.
    pressed: bool,
    /// Resume key pressed since the last frame (C4).
    resume: bool,
    /// Steps asked for since the last frame: up positive.
    step: i8,
    /// The speed held, m/s.
    set: Option<f32>,
    /// The last set speed, m/s, kept for the resume key (C4).
    stored: f32,
    /// The slow part of the throttle, 0 to 1.
    hold: f32,
    /// The truck's speed the frame before, and its acceleration (filtered), m/s and m/s2.
    last_speed: f32,
    accel: f32,
    settings: Settings,
    cancels: Cancels,
}

const fn fresh() -> State {
    State {
        pressed: false,
        resume: false,
        step: 0,
        set: None,
        stored: 0.0,
        hold: 0.0,
        last_speed: 0.0,
        accel: 0.0,
        settings: Settings { unit: UNIT_KMH, grid: DEFAULT_GRID, limiter_kmh: None },
        cancels: Cancels::NONE,
    }
}

static STATE: Mutex<State> = Mutex::new(fresh());

fn state() -> std::sync::MutexGuard<'static, State> {
    STATE.lock().unwrap_or_else(|e| e.into_inner())
}

/// The cruise control key.
pub fn key() {
    state().pressed = true;
}

/// The resume key (C4). Hook: no key bound yet.
pub fn resume() {
    state().resume = true;
}

/// A set speed step key: up or down one grid step (C2, C3). Up while off acts as the toggle key.
pub fn step(up: bool) {
    state().step += if up { 1 } else { -1 };
}

/// Hook: player options (call when they change).
pub fn set_settings(s: Settings) {
    state().settings = s;
}

/// Hook: cancel flags (C5), set every frame before [`frame`].
pub fn set_cancels(c: Cancels) {
    state().cancels = c;
}

/// The speed held, m/s, while it is on.
pub fn set_speed() -> Option<f32> {
    state().set
}

/// Once a frame, before the pedals go to the simulation: `speed` is the truck's, m/s (forward
/// positive); `throttle` and `brake` are the driver's pedals. Gives the throttle to use.
pub fn frame(dt: f32, speed: f32, throttle: f32, brake: f32) -> f32 {
    state().run(dt, speed, throttle, brake)
}

impl State {
    fn run(&mut self, dt: f32, speed: f32, throttle: f32, brake: f32) -> f32 {
        let s = self;
        // Acceleration from the speed change, smoothed over about 0.15 s.
        let raw = if dt > 0.0 && s.last_speed > 0.0 { (speed - s.last_speed) / dt } else { 0.0 };
        s.last_speed = speed;
        s.accel += (raw - s.accel) * (dt / (dt + 0.15)).min(1.0);
        let mut toggle = std::mem::take(&mut s.pressed);
        let mut step = std::mem::take(&mut s.step);
        // C2: the up key acts as the toggle while cruise is off; C3: the down key does nothing.
        if s.set.is_none() {
            if step > 0 {
                toggle = true;
            }
            step = 0;
        }
        if toggle {
            if s.set.is_some() {
                s.set = None;
                println!("cruise control: off (key) at {:.1} mph", speed * 2.236_94);
            } else if speed >= MIN_SPEED && !s.cancels.engine_brake_key {
                // C1: the set speed is the exact current speed.
                s.set = Some(speed);
                s.stored = speed;
                s.hold = throttle.min(HOLD_START_MAX);
                println!("cruise control: holding {:.1} mph ({:.1} km/h)", speed * 2.236_94, speed * 3.6);
            } else {
                println!("cruise control: not taken under {:.0} km/h (at {:.1} km/h)", MIN_SPEED * 3.6, speed * 3.6);
            }
        }
        // C4: resume restores the stored set when off, stored set and truck at least 30 km/h.
        if std::mem::take(&mut s.resume) && s.set.is_none() && s.stored >= MIN_SPEED && speed >= MIN_SPEED {
            s.set = Some(s.stored);
            s.hold = throttle.min(HOLD_START_MAX);
        }
        if let (Some(set), true) = (s.set, step != 0) {
            let st = s.settings;
            let mut kmh = set * 3.6;
            let mut off = false;
            for _ in 0..step.unsigned_abs() {
                if step > 0 {
                    kmh = step_up_kmh(kmh, st.unit, st.grid, st.limiter_kmh);
                } else if let Some(k) = step_down_kmh(kmh, st.unit, st.grid) {
                    kmh = k;
                } else {
                    off = true;
                    break;
                }
            }
            if off {
                s.set = None;
                s.stored = 0.0;
                println!("cruise control: off (stepped under {:.0} km/h)", MIN_SPEED * 3.6);
            } else {
                s.set = Some(kmh / 3.6);
                s.stored = kmh / 3.6;
                println!("cruise control: set speed {:.1} mph ({:.0} km/h)", kmh / 3.6 * 2.236_94, kmh);
            }
        }
        let Some(set) = s.set else { return throttle };
        if brake > BRAKE_CANCEL || s.cancels.any() {
            s.set = None;
            println!("cruise control: off (brake or cancel) at {:.1} mph", speed * 2.236_94);
            return throttle;
        }
        let under = set - speed;
        s.hold = (s.hold + (under * GAIN_SLOW - s.accel * GAIN_ACCEL) * dt).clamp(0.0, 1.0);
        throttle.max((s.hold + under * GAIN).clamp(0.0, 1.0))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One test: the state is one global.
    #[test]
    fn takes_holds_and_cancels() {
        *state() = fresh();
        // Too slow: not taken.
        key();
        assert_eq!(frame(0.016, 5.0, 0.3, 0.0), 0.3);
        assert_eq!(set_speed(), None);
        // Taken at 20 m/s; under the set speed it adds throttle, over it it adds none.
        key();
        frame(0.016, 20.0, 0.0, 0.0);
        assert_eq!(set_speed(), Some(20.0));
        assert!(frame(0.016, 19.0, 0.0, 0.0) > 0.5);
        assert_eq!(frame(0.016, 23.0, 0.0, 0.0), 0.0);
        // The driver's own pedal still counts.
        assert_eq!(frame(0.016, 23.0, 0.8, 0.0), 0.8);
        // The brake cancels.
        frame(0.016, 20.0, 0.0, 0.5);
        assert_eq!(set_speed(), None);
        // Steps go to the next multiple of 5 km/h, and not under the least speed.
        key();
        frame(0.016, 20.0, 0.0, 0.0);
        step(true);
        frame(0.016, 20.0, 0.0, 0.0);
        assert!((set_speed().unwrap() * 3.6 - 75.0).abs() < 0.01);
        step(false);
        step(false);
        frame(0.016, 20.0, 0.0, 0.0);
        assert!((set_speed().unwrap() * 3.6 - 65.0).abs() < 0.01);
        key();
        frame(0.016, 20.0, 0.0, 0.0);
        // The key cancels.
        key();
        frame(0.016, 20.0, 0.0, 0.0);
        key();
        frame(0.016, 20.0, 0.0, 0.0);
        assert_eq!(set_speed(), None);
    }

    fn on(speed: f32) -> State {
        let mut s = fresh();
        s.pressed = true;
        s.run(0.016, speed, 0.0, 0.0);
        s
    }

    #[test]
    fn c1_exact_set_at_30_and_refused_below() {
        assert_eq!(on(20.0).set, Some(20.0));
        assert_eq!(on(30.0 / 3.6).set, Some(30.0 / 3.6));
        assert_eq!(on(8.0).set, None);
        let mut s = fresh();
        s.cancels.engine_brake_key = true;
        s.pressed = true;
        s.run(0.016, 20.0, 0.0, 0.0);
        assert_eq!(s.set, None);
    }

    #[test]
    fn c2_step_up_grid_and_limiter() {
        assert_eq!(step_up_kmh(72.0, UNIT_KMH, 5.0, None), 75.0);
        assert_eq!(step_up_kmh(75.0, UNIT_KMH, 5.0, None), 80.0);
        let n = step_up_kmh(60.0 / UNIT_MPH, UNIT_MPH, 5.0, None);
        assert!((n * UNIT_MPH - 65.0).abs() < 1e-3);
        assert_eq!(step_up_kmh(72.0, 1.0, 0.2, None), 73.0, "grid under 1 is raised to 1");
        assert_eq!(step_up_kmh(78.0, 1.0, 5.0, Some(77.0)), 80.0, "limiter caps at ceil(77/5)*5");
        assert_eq!(step_up_kmh(80.0, 1.0, 5.0, Some(77.0)), 80.0);
        let mut s = fresh();
        s.step = 1;
        s.run(0.016, 20.0, 0.0, 0.0);
        assert_eq!(s.set, Some(20.0), "off: the up key is the toggle");
    }

    #[test]
    fn c3_step_down_and_floor() {
        assert_eq!(step_down_kmh(75.0, 1.0, 5.0), Some(70.0));
        assert_eq!(step_down_kmh(72.0, 1.0, 5.0), Some(70.0));
        assert_eq!(step_down_kmh(34.0, 1.0, 5.0), Some(30.0));
        assert_eq!(step_down_kmh(30.0, 1.0, 5.0), None);
        let mut s = on(31.0 / 3.6);
        s.step = -1;
        s.run(0.016, 31.0 / 3.6, 0.0, 0.0);
        assert!((s.set.unwrap() * 3.6 - 30.0).abs() < 1e-3, "30 is not under 30");
        s.step = -1;
        s.run(0.016, 31.0 / 3.6, 0.0, 0.0);
        assert_eq!(s.set, None);
        let mut t = fresh();
        t.step = -1;
        t.run(0.016, 20.0, 0.0, 0.0);
        assert_eq!(t.set, None, "off: the down key does nothing");
    }

    #[test]
    fn c4_resume_restores_stored_set() {
        let mut s = on(20.0);
        s.pressed = true;
        s.run(0.016, 20.0, 0.0, 0.0);
        assert_eq!(s.set, None);
        s.resume = true;
        s.run(0.016, 5.0, 0.0, 0.0);
        assert_eq!(s.set, None, "truck under 30 km/h");
        s.resume = true;
        s.run(0.016, 19.0, 0.0, 0.0);
        assert_eq!(s.set, Some(20.0));
    }

    #[test]
    fn c5_cancel_conditions() {
        let cases: [(&str, fn(&mut State, &mut f32)); 10] = [
            ("brake", |_, b| *b = 0.02),
            ("clutch", |s, _| s.cancels.clutch = true),
            ("engine brake key", |s, _| s.cancels.engine_brake_key = true),
            ("retarder", |s, _| s.cancels.retarder = true),
            ("neutral", |s, _| s.cancels.neutral = true),
            ("vehicle block", |s, _| s.cancels.vehicle_block = true),
            ("ai", |s, _| s.cancels.ai_controlled = true),
            ("parking brake", |s, _| s.cancels.parking_brake = true),
            ("trailer brake", |s, _| s.cancels.trailer_brake = 0.01),
            ("engine brake position", |s, _| s.cancels.engine_brake_pos = 2),
        ];
        for (name, f) in cases {
            let mut s = on(20.0);
            let mut b = 0.0;
            f(&mut s, &mut b);
            s.run(0.016, 20.0, 0.0, b);
            assert_eq!(s.set, None, "{name}");
        }
        let mut s = on(20.0);
        s.run(0.016, 20.0, 0.0, 0.01);
        assert!(s.set.is_some(), "brake 0.01 holds");
        s.cancels.retarder = true;
        s.cancels.retarder_allowed = true;
        s.run(0.016, 20.0, 0.0, 0.0);
        assert!(s.set.is_some(), "player retarder with negative smart tolerance holds");
    }
}
