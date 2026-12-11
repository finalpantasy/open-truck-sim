//! Fatigue, break timer, clock and time-skip menu as pure functions, after rules-complete.md section 4 (rules FAT-xx).
//! Counters are game minutes. F fatigue, D driving time since the last break, R rest time, Z minutes slept today,
//! M maximum driving time (840 in stock), S sleeping time (600 in stock).

/// The counters the time-pass function (FAT-01) works on.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Counters {
    pub f: u32,
    pub z: u32,
    pub d: u32,
    pub r: u32,
}

/// Limits and options a pass reads.
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub m: u32,
    pub s: u32,
    pub fatigue_option: bool,
    /// The break option for the player's mode (false in car mode and in bus mode with a bus job; FAT-30, FAT-31).
    pub break_applies: bool,
    pub car_mode: bool,
}

/// rules-complete.md FAT-01 and FAT-02: pass `m` minutes of `kind` (0 car sleep, 1 truck sleep, 2 and 3 other time,
/// 4 ferry or train, 5 and 6 counters unchanged).
pub fn pass_minutes(c: &mut Counters, l: &Limits, kind: u8, m: u32) {
    match kind {
        0 | 1 => {
            // Rule 3: F = min(F, M); d = trunc(M / S * m); F -= d when d < F and m < F and m < S, else 0.
            c.f = c.f.min(l.m);
            let d = (l.m as f64 / l.s.max(1) as f64 * m as f64) as u32;
            c.f = if d < c.f && m < c.f && m < l.s { c.f - d } else { 0 };
            if kind == 0 {
                c.r += m;
                if c.r >= l.s {
                    c.d = 0;
                }
            } else if c.r + m < l.s {
                c.d += m;
                c.r = 0;
            } else {
                c.d = 0;
                c.r = 0;
            }
        }
        4 => {
            // Rule 4: F and D reduced by m (floor 0); car mode R += m and D = 0 once R > S, else R = 0.
            c.f = c.f.saturating_sub(m);
            c.d = c.d.saturating_sub(m);
            if l.car_mode {
                c.r += m;
                if c.r > l.s {
                    c.d = 0;
                }
            } else {
                c.r = 0;
            }
        }
        5 | 6 => {}
        _ => {
            // Rule 6: F += m unless the fatigue option is off and F > 120; F > 120 gives Z = 0.
            if l.fatigue_option || c.f <= 120 {
                c.f += m;
            }
            if c.f > 120 {
                c.z = 0;
            }
            if l.car_mode || !l.break_applies {
                c.r += m;
                if c.r > l.s && c.d != 0 {
                    c.d = 0;
                }
            } else {
                c.d += m;
                c.r = 0;
            }
        }
    }
}

/// rules-complete.md FAT-03: the clock tick. Seconds accumulator `acc += dt * scale`, clamped 0..600; at 60 the clock moves
/// `floor(acc / 60)` minutes. Returns `(new accumulator, minutes passed)`. No speed or engine test.
pub fn clock_tick(acc: f32, dt: f32, scale: f32) -> (f32, u32) {
    let acc = (acc + dt * scale).clamp(0.0, 600.0);
    if acc >= 60.0 {
        let m = (acc / 60.0) as u32;
        (acc - 60.0 * m as f32, m)
    } else {
        (acc, 0)
    }
}

/// rules-complete.md FAT-03: the tick is skipped in replay and while the top screen pauses (FAT-22).
pub fn tick_runs(replay: bool, pausing_screen: bool) -> bool {
    !replay && !pausing_screen
}

/// rules-complete.md FAT-04 and FAT-28: the break message applies when the break option is on, the mode is not car and
/// `M - D <= 120`. Returns `Some(overdue)` when a message is due (overdue below 0).
pub fn break_message(break_applies: bool, car_mode: bool, m: u32, d: u32) -> Option<bool> {
    let y = i64::from(m) - i64::from(d);
    if break_applies && !car_mode && y <= 120 { Some(y < 0) } else { None }
}

/// Which tired message a ratio asks for (FAT-05).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TiredLevel {
    None,
    GettingTired,
    Tired,
}

/// rules-complete.md FAT-05: `r = F / M`: above 0.85 the tired timer runs; `r <= 1.0` shows "getting tired", above shows "tired".
pub fn tired_level(f: u32, m: u32) -> TiredLevel {
    if m == 0 {
        return TiredLevel::None;
    }
    let r = f as f32 / m as f32;
    if r > 1.0 {
        TiredLevel::Tired
    } else if r > 0.85 {
        TiredLevel::GettingTired
    } else {
        TiredLevel::None
    }
}

/// rules-complete.md FAT-05: `r >= 1.2` starts the dozing timer (initial 60.0 s).
pub fn dozing_starts(f: u32, m: u32) -> bool {
    m > 0 && f as f32 / m as f32 >= 1.2
}

/// rules-complete.md FAT-05 and FAT-42: a timer reset is `60 + 30 * rand` seconds; initial tired timer 0, dozing 60.0, break message 0.
pub fn timer_reset_s(rand01: f32) -> f32 {
    60.0 + 30.0 * rand01
}

/// rules-complete.md FAT-42: the initial timers `(tired, dozing, break message)`.
pub const INITIAL_TIMERS: (f32, f32, f32) = (0.0, 60.0, 0.0);

/// rules-complete.md FAT-05: each tired message plays a sound half the time, otherwise a blink effect (id 10 with a camera
/// that is not held, else 9) (FAT-45).
pub fn tired_effect(sound_draw: f32, camera_held: bool) -> Result<(), u8> {
    if sound_draw < 0.5 { Ok(()) } else { Err(if camera_held { 9 } else { 10 }) }
}

/// rules-complete.md FAT-06: the parking prompt. Minutes slept above 1380 shows "park not allowed now"; with the engine on
/// it asks to stop the engine.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ParkingPrompt {
    NotAllowed,
    StopEngine,
    Park,
}

pub fn parking_prompt(z: u32, engine_on: bool) -> ParkingPrompt {
    if z > 1380 {
        ParkingPrompt::NotAllowed
    } else if engine_on {
        ParkingPrompt::StopEngine
    } else {
        ParkingPrompt::Park
    }
}

/// What the sleep key does (FAT-08).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SleepKey {
    NoEngineOff,
    StopVehicle,
    NotAllowed,
    Cutscene,
    FadeScreen,
}

/// rules-complete.md FAT-08: the key works with the engine off. `|speed| <= 0.1 m/s` and `Z <= 1380`: single player starts the
/// cutscene, connected multiplayer opens the fade screen with S minutes. Faster: "stop vehicle". `Z > 1380`: not allowed.
/// rules-complete.md FAT-23 multiplayer connected test (the multiplayer flag).
pub fn sleep_key(engine_on: bool, speed_mps: f32, z: u32, multiplayer: bool) -> SleepKey {
    if engine_on {
        SleepKey::NoEngineOff
    } else if speed_mps.abs() > 0.1 {
        SleepKey::StopVehicle
    } else if z > 1380 {
        SleepKey::NotAllowed
    } else if multiplayer {
        SleepKey::FadeScreen
    } else {
        SleepKey::Cutscene
    }
}

/// rules-complete.md FAT-15 and FAT-16: the special-job rest stop: refuel to full (charged), `F = 0`, `D = 0`, then S minutes of kind 1.
pub fn special_rest(c: &mut Counters, l: &Limits) {
    c.f = 0;
    c.d = 0;
    pass_minutes(c, l, 1, l.s);
}

/// rules-complete.md FAT-18 and FAT-41: oversize start with the refill cvar on: 240 minutes of kind 5, then `F = 0`, `D = 0`.
pub fn oversize_start(c: &mut Counters, l: &Limits, refill_cvar: bool) -> (bool, u32) {
    pass_minutes(c, l, 5, 240);
    c.f = 0;
    c.d = 0;
    (refill_cvar, 240)
}

/// rules-complete.md FAT-19: `g_set_time` passes kind 3; FAT-39: replay time set the same.
pub fn set_time_pass(c: &mut Counters, l: &Limits, minutes: u32) {
    pass_minutes(c, l, 3, minutes);
}

/// rules-complete.md FAT-12: the fade screen passes kind 1 for a truck and kind 0 for a car, and `Z += minutes`.
pub fn fade_screen_pass(c: &mut Counters, l: &Limits, truck: bool, minutes: u32) {
    pass_minutes(c, l, if truck { 1 } else { 0 }, minutes);
    c.z += minutes;
}

/// rules-complete.md FAT-13 and FAT-14: the kind 6 fade screen leaves the counters unchanged.
pub fn fade_screen_kind6(c: &mut Counters, l: &Limits, minutes: u32) {
    pass_minutes(c, l, 6, minutes);
}

/// rules-complete.md FAT-20: the time-scale setter: multiplayer 15; no screen and moving 20 (map header normal in ATS);
/// else 3.
pub fn time_scale_setter(multiplayer: bool, screen_active: bool, moving_and_free: bool, previous: f32, normal: f32) -> f32 {
    if multiplayer {
        15.0
    } else if screen_active {
        previous
    } else if moving_and_free {
        normal
    } else {
        3.0
    }
}

/// rules-complete.md FAT-21: the value for the item under the truck: item flag bit 25 gives 3.0; the Europe node case gives
/// 15.0; else the map header normal value.
pub fn time_scale_value(item_flags: u32, europe_node_case: bool, normal: f32) -> f32 {
    if item_flags & (1 << 25) != 0 {
        3.0
    } else if europe_node_case {
        15.0
    } else {
        normal
    }
}

/// rules-complete.md FAT-23 (RUN RQ-1211-RT4): true when the session object exists, its type byte is 8 or 9, its sub-object exists
/// and that sub-object state byte is 5. `session` is `(type byte, sub-object state byte if the sub-object exists)`. What type
/// 8/9 and state 5 mean by name was not read.
pub fn mp_connected_test(session: Option<(u8, Option<u8>)>) -> bool {
    matches!(session, Some((8 | 9, Some(5))))
}

/// rules-complete.md FAT-24 (RUN RQ-1211-RT4): the class bit of one list token: truck 0, bus 1, car 2, none matches no bit.
/// `None` for an unrecognised token.
pub fn hud_class_token_bit(token: &str) -> Option<u32> {
    match token {
        "truck" => Some(1),
        "bus" => Some(2),
        "car" => Some(4),
        "none" => Some(0),
        _ => None,
    }
}

/// rules-complete.md FAT-24: the action mask from its class list: an empty list is bit 0 only; a non-empty list with no
/// recognised token means the action is not registered (`None`).
pub fn hud_action_mask(tokens: &[&str]) -> Option<u32> {
    if tokens.is_empty() {
        return Some(1);
    }
    let mut m = 0;
    let mut any = false;
    for t in tokens {
        if let Some(b) = hud_class_token_bit(t) {
            m |= b;
            any = true;
        }
    }
    any.then_some(m)
}

/// rules-complete.md FAT-24: the player mask is `1 << kind` for kinds 0 to 2 and 7 for kind 3 (none).
pub fn hud_player_mask(kind: u32) -> u32 {
    if kind == 3 { 7 } else { 1 << kind }
}

/// rules-complete.md FAT-24: parameter 0 deactivates the HUD activity; a non-zero parameter activates it only if the HUD
/// accepts that activity (else a log line and no change, `None`). The action applies only when `action_mask & player_mask != 0`.
pub fn hud_activate(parameter: u32, action_mask: u32, kind: u32, hud_accepts: bool) -> Option<bool> {
    if action_mask & hud_player_mask(kind) == 0 {
        return None;
    }
    match parameter {
        0 => Some(false),
        _ if hud_accepts => Some(true),
        _ => None,
    }
}

/// rules-complete.md FAT-25: the adviser readout `max(0, M - D)` as `(hours, minutes)`.
pub fn adviser_break_readout(m: u32, d: u32) -> (u32, u32) {
    let y = m.saturating_sub(d);
    (y / 60, y % 60)
}

/// rules-complete.md FAT-27: telemetry `rest.stop = M - F`.
pub fn rest_stop(m: u32, f: u32) -> i64 {
    i64::from(m) - i64::from(f)
}

/// rules-complete.md FAT-28: telemetry `mandatory.break = M - D`, signed.
pub fn mandatory_break(m: u32, d: u32) -> i64 {
    i64::from(m) - i64::from(d)
}

/// rules-complete.md FAT-29: the offence report counts ids 0 and 5 (crash and red light); the fatigue offence is id 1.
pub fn offence_counts(id: u32) -> bool {
    id == 0 || id == 5
}

/// rules-complete.md FAT-30 and FAT-31: the fatigue option is `g_fatigue != 0`, false in bus mode with a bus job; the break
/// applies with `g_mandatory_break != 0` with the same bus exception and never in car mode. FAT-32: player mode 0 truck, 1 bus,
/// 2 car, 3 none; the getter gives truck for none.
pub fn options(g_fatigue: i32, g_break: i32, bus_mode_with_job: bool, car_mode: bool) -> (bool, bool) {
    let f = g_fatigue != 0 && !bus_mode_with_job;
    (f, g_break != 0 && !bus_mode_with_job && !car_mode)
}

/// rules-complete.md FAT-32: the player-mode getter returns 0 (truck) when the stored mode is none (3).
pub fn player_mode(stored: u32) -> u32 {
    if stored == 3 { 0 } else { stored }
}

/// rules-complete.md FAT-33 and FAT-40: the compiled economy defaults `M = 660`, `S = 540`; stock def files give 840 and 600.
pub const COMPILED_M: u32 = 660;
pub const COMPILED_S: u32 = 540;

/// rules-complete.md FAT-46: the time-skip menu maximum `floor((1440 - Z) / 60) * 60`, below 60 it uses 60. The default
/// selection is `min(S, maximum)`; FAT-48 steps by 60 with a minimum of 60.
pub fn time_skip_maximum(z: u32) -> u32 {
    (1440u32.saturating_sub(z) / 60 * 60).max(60)
}

pub fn time_skip_default(s: u32, z: u32) -> u32 {
    s.min(time_skip_maximum(z))
}

/// rules-complete.md FAT-47 and FAT-48: one input step of the menu, minutes clamped to 60..maximum.
pub fn time_skip_step(minutes: u32, up: bool, maximum: u32) -> u32 {
    if up { (minutes + 60).min(maximum) } else { minutes.saturating_sub(60).max(60) }
}

/// rules-complete.md FAT-50 and FAT-49: the time-skip bar. `a = clamp(1 - F/M, 0, 1)`, `b = clamp(minutes/S, 0, 1 - a)`, `t = a + b`;
/// `t < 0.3` "tired", `< 0.99` "rested", else "fully rested".
pub fn time_skip_text(f: u32, m: u32, minutes: u32, s: u32) -> (f32, &'static str) {
    let a = (1.0 - f as f32 / m.max(1) as f32).clamp(0.0, 1.0);
    let b = (minutes as f32 / s.max(1) as f32).clamp(0.0, 1.0 - a);
    let t = a + b;
    (t, if t < 0.3 { "time_skip_rest_tired" } else if t < 0.99 { "time_skip_rest_ok" } else { "time_skip_rest_full" })
}

/// rules-complete.md FAT-51 and FAT-52: the timed kind 2 methods pass `trunc(stored seconds / 60)` minutes.
pub fn timed_pass_minutes(seconds: f32) -> u32 {
    (seconds / 60.0) as u32
}

/// rules-complete.md FAT-55: the end-of-tick truck effects refresh runs only when `minutes < 2`, not electric, a player
/// vehicle exists and the mode is not 3.
pub fn effects_refresh(minutes: u32, electric: bool, player_vehicle: bool, mode: u32) -> bool {
    minutes < 2 && !electric && player_vehicle && mode != 3
}

/// rules-complete.md FAT-54: the dozing overlay: its HUD file and the message posted with it.
pub const DOZING_UI: &str = "/ui/dozing.sii";
pub const DOZING_MESSAGE: &str = "@@dozing@@";

/// rules-complete.md FAT-53: the widget event push has no rule state; the prompt and message keys of FAT-17 and rule 18.
pub const MESSAGE_KEYS: [&str; 12] = [
    "park_nf", "parking", "stop_engine", "stop_vehicle_short", "you_are_getting_tired", "you_are_tired", "dozing",
    "mandatory_break_soon", "mandatory_break_overdue", "special_job_offer", "special_job_sleep", "portal_transport",
];

/// rules-complete.md FAT-17: the portal travel prompt: engine running shows `stop_engine`, else `portal_transport`; an
/// override text wins.
pub fn portal_prompt(engine_on: bool, override_text: Option<&'static str>) -> &'static str {
    override_text.unwrap_or(if engine_on { "stop_engine" } else { "portal_transport" })
}

/// rules-complete.md FAT-34 and FAT-35: the cheat time N: `N > 0` passes N minutes of kind 3; `N < 0` sets the clock back
/// by `min(|N|, clock)` and then 1 minute passes. Returns `(clock after, minutes passed)`.
pub fn cheat_time(clock: u64, n: i64) -> (u64, u32) {
    if n > 0 {
        (clock + n as u64, n as u32)
    } else {
        (clock - (n.unsigned_abs()).min(clock), 1)
    }
}

/// rules-complete.md FAT-43: the new profile starts with `F = Z = D = R = 0`; FAT-44 and FAT-09 carry no rule state.
pub fn new_profile() -> Counters {
    Counters::default()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lim() -> Limits {
        Limits { m: 840, s: 600, fatigue_option: true, break_applies: true, car_mode: false }
    }

    #[test]
    fn fat_01_02_kinds() {
        // rules-complete.md FAT-01, FAT-02: kind 1 sleep of S minutes clears F and D; R reset.
        let mut c = Counters { f: 900, z: 0, d: 700, r: 5 };
        pass_minutes(&mut c, &lim(), 1, 600);
        assert_eq!(c, Counters { f: 0, z: 0, d: 0, r: 0 });
        // kind 1 short pass: d = trunc(840/600 * 60) = 84.
        let mut c = Counters { f: 500, z: 0, d: 10, r: 3 };
        pass_minutes(&mut c, &lim(), 1, 60);
        assert_eq!((c.f, c.d, c.r), (416, 70, 0));
        // kind 0 (car): R += m, D = 0 at R >= S.
        let mut c = Counters { f: 100, z: 0, d: 50, r: 0 };
        pass_minutes(&mut c, &lim(), 0, 600);
        assert_eq!((c.d, c.r), (0, 600));
        // kind 4: F and D reduced, R = 0 outside car mode.
        let mut c = Counters { f: 100, z: 0, d: 50, r: 9 };
        pass_minutes(&mut c, &lim(), 4, 70);
        assert_eq!(c, Counters { f: 30, z: 0, d: 0, r: 0 });
        // kinds 5 and 6: unchanged.
        let before = Counters { f: 1, z: 2, d: 3, r: 4 };
        let mut c = before;
        pass_minutes(&mut c, &lim(), 5, 240);
        pass_minutes(&mut c, &lim(), 6, 240);
        assert_eq!(c, before);
        // kinds 2 and 3: F += m, F > 120 clears Z, D += m, R = 0.
        let mut c = Counters { f: 100, z: 300, d: 0, r: 9 };
        pass_minutes(&mut c, &lim(), 3, 30);
        assert_eq!(c, Counters { f: 130, z: 0, d: 30, r: 0 });
        // option off and F > 120: F does not grow.
        let mut c = Counters { f: 200, z: 0, d: 0, r: 0 };
        let mut l = lim();
        l.fatigue_option = false;
        pass_minutes(&mut c, &l, 2, 10);
        assert_eq!(c.f, 200);
    }

    #[test]
    fn fat_03_tick() {
        // rules-complete.md FAT-03 clock tick and replay skip, FAT-22 pausing screen skip, FAT-39 replay time
        assert_eq!(clock_tick(0.0, 1.0, 20.0), (20.0, 0));
        let (acc, m) = clock_tick(50.0, 1.0, 20.0);
        assert_eq!(m, 1);
        assert!((acc - 10.0).abs() < 1e-4);
        assert_eq!(clock_tick(0.0, 100.0, 20.0).1, 10, "clamped to 600");
        assert!(tick_runs(false, false) && !tick_runs(true, false) && !tick_runs(false, true));
    }

    #[test]
    fn fat_04_05_06_messages() {
        // rules-complete.md FAT-04 break message, FAT-05 tired and dozing levels, FAT-06 parking prompt, FAT-28 break message gate
        // rules-complete.md FAT-42 initial timers, FAT-45 blink effect ids
        assert_eq!(break_message(true, false, 840, 730), Some(false));
        assert_eq!(break_message(true, false, 840, 900), Some(true));
        assert_eq!(break_message(true, false, 840, 100), None);
        assert_eq!(break_message(true, true, 840, 900), None);
        assert_eq!(tired_level(714, 840), TiredLevel::None);
        assert_eq!(tired_level(715, 840), TiredLevel::GettingTired);
        assert_eq!(tired_level(841, 840), TiredLevel::Tired);
        assert!(dozing_starts(1008, 840) && !dozing_starts(1007, 840));
        assert_eq!(timer_reset_s(0.5), 75.0);
        assert_eq!(INITIAL_TIMERS, (0.0, 60.0, 0.0));
        assert_eq!(tired_effect(0.1, false), Ok(()));
        assert_eq!(tired_effect(0.9, false), Err(10));
        assert_eq!(tired_effect(0.9, true), Err(9));
        assert_eq!(parking_prompt(1381, false), ParkingPrompt::NotAllowed);
        assert_eq!(parking_prompt(0, true), ParkingPrompt::StopEngine);
    }

    #[test]
    fn fat_07_to_16_sleep_flows() {
        // rules-complete.md FAT-08 sleep key, FAT-12 fade screen pass, FAT-13 kind 6 fade, FAT-14 kind 6 frame
        // rules-complete.md FAT-15 special rest, FAT-18 oversize start, FAT-19 set time pass, FAT-44 cutscene start, FAT-41 refill cvar
        assert_eq!(sleep_key(true, 0.0, 0, false), SleepKey::NoEngineOff);
        assert_eq!(sleep_key(false, 1.0, 0, false), SleepKey::StopVehicle);
        assert_eq!(sleep_key(false, 0.0, 1381, false), SleepKey::NotAllowed);
        assert_eq!(sleep_key(false, 0.0, 0, true), SleepKey::FadeScreen);
        assert_eq!(sleep_key(false, 0.0, 0, false), SleepKey::Cutscene);
        let mut c = Counters { f: 800, z: 0, d: 500, r: 0 };
        special_rest(&mut c, &lim());
        assert_eq!((c.f, c.d), (0, 0));
        let mut c = Counters { f: 5, z: 7, d: 9, r: 1 };
        assert_eq!(oversize_start(&mut c, &lim(), true), (true, 240));
        assert_eq!((c.f, c.d, c.r), (0, 0, 1));
        let mut c = Counters::default();
        fade_screen_pass(&mut c, &lim(), true, 120);
        assert_eq!(c.z, 120);
        fade_screen_kind6(&mut c, &lim(), 30);
        assert_eq!(c.z, 120);
        set_time_pass(&mut c, &lim(), 10);
        assert_eq!(c.f, 10);
    }

    #[test]
    fn fat_19_to_25_scale_and_telemetry() {
        // rules-complete.md FAT-20 time scale setter, FAT-21 time scale value, FAT-24 hud activate trigger
        // rules-complete.md FAT-25 adviser readout, FAT-27 rest stop, FAT-28 mandatory break
        assert_eq!(time_scale_setter(true, false, true, 3.0, 20.0), 15.0);
        assert_eq!(time_scale_setter(false, true, true, 7.0, 20.0), 7.0);
        assert_eq!(time_scale_setter(false, false, true, 3.0, 20.0), 20.0);
        assert_eq!(time_scale_setter(false, false, false, 20.0, 20.0), 3.0);
        assert_eq!(time_scale_value(1 << 25, false, 20.0), 3.0);
        assert_eq!(time_scale_value(0, true, 20.0), 15.0);
        assert_eq!(time_scale_value(0, false, 20.0), 20.0);
        assert_eq!(hud_activate(3, 0b01, 0, true), Some(true));
        assert_eq!(hud_activate(0, 0b01, 0, true), Some(false));
        assert_eq!(hud_activate(3, 0b10, 0, true), None);
        assert_eq!(adviser_break_readout(840, 780), (1, 0));
        assert_eq!(adviser_break_readout(840, 900), (0, 0));
        assert_eq!(rest_stop(840, 100), 740);
        assert_eq!(mandatory_break(840, 900), -60);
    }

    #[test]
    fn fat_29_to_34_options_and_defaults() {
        // rules-complete.md FAT-29 offence counts, FAT-30 fatigue option, FAT-31 break applies, FAT-32 player mode
        // rules-complete.md FAT-33 job timers default, FAT-34 cheat time, FAT-40 compiled economy defaults, FAT-43 new profile
        assert!(offence_counts(0) && offence_counts(5) && !offence_counts(1));
        assert_eq!(options(1, 1, false, false), (true, true));
        assert_eq!(options(1, 1, true, false), (false, false));
        assert_eq!(options(1, 1, false, true), (true, false));
        assert_eq!(player_mode(3), 0);
        assert_eq!(player_mode(2), 2);
        assert_eq!((COMPILED_M, COMPILED_S), (660, 540));
        assert_eq!(new_profile(), Counters::default());
        assert_eq!(cheat_time(100, 30), (130, 30));
        assert_eq!(cheat_time(100, -500), (0, 1));
    }

    #[test]
    fn fat_39_to_55_menu_and_prompts() {
        // rules-complete.md FAT-46 menu maximum and default, FAT-47 FAT-48 step, FAT-49 FAT-50 text, FAT-51 FAT-52 timed pass
        // rules-complete.md FAT-53 message keys, FAT-54 dozing ui, FAT-55 effects refresh, FAT-17 portal prompt
        assert_eq!(time_skip_maximum(0), 1440);
        assert_eq!(time_skip_maximum(1380), 60);
        assert_eq!(time_skip_maximum(1430), 60, "below 60 uses 60");
        assert_eq!(time_skip_default(600, 1000), 420);
        assert_eq!(time_skip_step(60, false, 600), 60);
        assert_eq!(time_skip_step(540, true, 600), 600);
        assert_eq!(time_skip_text(840, 840, 0, 600).1, "time_skip_rest_tired");
        assert_eq!(time_skip_text(420, 840, 60, 600).1, "time_skip_rest_ok");
        assert_eq!(time_skip_text(840, 840, 600, 600).1, "time_skip_rest_full");
        assert_eq!(timed_pass_minutes(1800.0), 30);
        assert!(effects_refresh(1, false, true, 0) && !effects_refresh(2, false, true, 0) && !effects_refresh(0, true, true, 0) && !effects_refresh(0, false, true, 3));
        assert_eq!(DOZING_UI, "/ui/dozing.sii");
        assert_eq!(DOZING_MESSAGE, "@@dozing@@");
        assert_eq!(MESSAGE_KEYS.len(), 12);
        assert_eq!(portal_prompt(true, None), "stop_engine");
        assert_eq!(portal_prompt(false, Some("x")), "x");
    }
}
