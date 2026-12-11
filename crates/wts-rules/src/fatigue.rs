//! Fatigue, sleep and the break timer, after `rules-complete.md` section 10 (round 5, rules R5F-1 to R5F-7).
//! Counters are whole game minutes; the limits are `maximum_driving_time` and `sleeping_time`.
//!
//! Open, stubbed: R5F-8 (dozing overlay timing in the running game: the timers here follow the code reading, the
//! first overlay 60 s of frame time after the first frame with F/M >= 1.2) and R5F-9 (the camera flag that picks
//! the woman yawn, id 10, over the man yawn, id 9: `WarnCue::Yawn` does not say which). No blur or blink
//! picture exists in the game; the only picture is the dozing overlay.

use crate::defs::RulesDefs;
use crate::events::RulesEvent;
use crate::input::RulesInput;

/// Counter kinds (rules-complete.md 10.2 R5F-1). Kinds 2 and 3 are the same tick.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// 0: car sleep.
    CarSleep = 0,
    /// 1: truck sleep and hired-driver waits.
    TruckSleep = 1,
    /// 2: tick alias.
    Tick2 = 2,
    /// 3: the clock tick, driving or idle.
    Tick = 3,
    /// 4: ferry, train.
    Ferry = 4,
    /// 5 and 6: no change.
    None5 = 5,
    None6 = 6,
}

impl Kind {
    pub fn from_index(k: u32) -> Option<Kind> {
        Some(match k {
            0 => Kind::CarSleep,
            1 => Kind::TruckSleep,
            2 => Kind::Tick2,
            3 => Kind::Tick,
            4 => Kind::Ferry,
            5 => Kind::None5,
            6 => Kind::None6,
            _ => return None,
        })
    }
}

/// The player's counters, whole game minutes: F fatigue, Z last sleep, D break timer, R rest.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Counters {
    pub f: u32,
    pub z: u32,
    pub d: u32,
    pub r: u32,
}

/// What the rules read besides the counters.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CounterRules {
    /// `M`, `maximum_driving_time`.
    pub max: u32,
    /// `S`, `sleeping_time`.
    pub sleep: u32,
    pub car_mode: bool,
    /// The fatigue option (`g_fatigue`; a bus job in bus mode counts as off).
    pub fatigue_option: bool,
    /// The break rule applies (truck mode).
    pub break_rule: bool,
}

/// Passes `m` minutes of one kind (R5F-1; 86,016 oracle rows).
pub fn counters(c: Counters, m: u32, kind: Kind, r: &CounterRules) -> Counters {
    let Counters { mut f, mut z, mut d, r: mut rest } = c;
    let (mx, s) = (r.max, r.sleep);
    match kind {
        Kind::Tick | Kind::Tick2 => {
            if r.fatigue_option || f <= 120 {
                f = f.saturating_add(m);
            }
            // Z is tested after the add, also when the option skipped it.
            if f > 120 && z != 0 {
                z = 0;
            }
            if !r.car_mode && r.break_rule {
                d = d.saturating_add(m);
                rest = 0;
            } else {
                rest = rest.saturating_add(m);
                if rest > s && d != 0 {
                    d = 0;
                }
            }
        }
        Kind::TruckSleep | Kind::CarSleep => {
            f = f.min(mx);
            // Single precision: M / S = 1.4f32, d = trunc(1.4f32 * m).
            let ratio = mx as f32 / s as f32;
            let dec = (ratio * m as f32) as u32;
            f = if dec < f && m < f && m < s { f - dec } else { 0 };
            if kind == Kind::CarSleep {
                rest = rest.saturating_add(m);
                if rest >= s {
                    d = 0;
                }
            } else if rest.saturating_add(m) < s {
                d = d.saturating_add(m);
                rest = 0;
            } else {
                d = 0;
                rest = 0;
            }
        }
        Kind::Ferry => {
            f = f.saturating_sub(m);
            d = d.saturating_sub(m);
            if r.car_mode {
                rest = rest.saturating_add(m);
                if rest > s {
                    d = 0;
                }
            } else {
                rest = 0;
            }
        }
        Kind::None5 | Kind::None6 => {}
    }
    Counters { f, z, d, r: rest }
}

/// Which message a tired frame posts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TiredMsg {
    GettingTired,
    Tired,
}

/// The sound drawn with each tired message: u >= 0.5 the HUD warning sound, below it a yawn (R5F-3).
/// There is no blur or blink picture.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WarnCue {
    WarningSound,
    Yawn,
}

/// A timer reset, seconds: `rand x 0.0009155553 + 60.0` in single precision (R5F-3), `rand` 0..=32767.
pub fn timer_reset(rnd: u32) -> f32 {
    rnd as f32 * 0.000_915_555_3 + 60.0
}

/// First value of the dozing timer; the tired timer starts at 0.
pub const DOZE_TIMER_START: f32 = 60.0;
const RAND_MAX: u32 = 32767;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TiredOut {
    pub t1: f32,
    pub t2: f32,
    pub msg: Option<TiredMsg>,
    pub cue: Option<WarnCue>,
    /// The dozing overlay opens (it was not already up).
    pub doze_overlay: bool,
    /// `@@dozing@@` is posted (with the overlay).
    pub doze_msg: bool,
}

/// One frame of the tired and dozing routine (R5F-2, R5F-3). `blocked`: pause-like flag, world helper test or a
/// cutscene. `dt` is real frame time. `rand` returns 0..=32767.
pub fn tired_frame(f: u32, m: u32, t1: f32, t2: f32, dt: f32, blocked: bool, overlay_up: bool, rand: &mut dyn FnMut() -> u32) -> TiredOut {
    let mut o = TiredOut { t1, t2, msg: None, cue: None, doze_overlay: false, doze_msg: false };
    if blocked || m == 0 {
        return o;
    }
    let r = f as f32 / m as f32;
    if r <= 0.85f32 {
        return o;
    }
    o.t1 -= dt;
    let dozing = r >= 1.2f32;
    if o.t1 <= 0.0 {
        o.msg = Some(if r <= 1.0f32 { TiredMsg::GettingTired } else { TiredMsg::Tired });
        o.t1 = timer_reset(rand());
        o.cue = Some(if rand() as f32 / RAND_MAX as f32 >= 0.5 { WarnCue::WarningSound } else { WarnCue::Yawn });
    } else if !dozing {
        return o;
    }
    if dozing {
        o.t2 -= dt;
        if o.t2 <= 0.0 {
            o.t2 = timer_reset(rand());
            if !overlay_up {
                o.doze_overlay = true;
                o.doze_msg = true;
            }
        }
    }
    o
}

/// The game-time scale (R5F-6, 768 oracle rows): game seconds per real second.
/// `mp_session`: connected multiplayer (session type 8 or 9). `screen_open`: the old value is kept. `held`: truck held (parked, brake).
/// `item_scale`: the scale of the item under the truck (None: no item under the truck).
pub fn time_scale_setter(mp_session: bool, screen_open: bool, held: bool, speed_mps: f32, item_scale: Option<f32>, old: f32) -> f32 {
    if mp_session {
        return 15.0;
    }
    if screen_open {
        return old;
    }
    match item_scale {
        Some(v) if !held && speed_mps.abs() * 3.6 >= 0.1 => v,
        _ => 3.0,
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Fatigue {
    pub fatigue: u32,
    /// Z, minutes slept (the time-skip offer reads it).
    pub slept: u32,
    /// D, the break timer.
    pub drive: u32,
    /// R, rest.
    pub rest: u32,
    pub car_mode: bool,
    pub fatigue_option: bool,
    pub break_rule: bool,
    /// The dozing overlay is up; the host sets and clears it.
    pub overlay_up: bool,
    /// The sound drawn with the last tired message this frame.
    pub cue: Option<WarnCue>,
    max: u32,
    sleep: u32,
    /// Part of a game minute not yet passed.
    carry: f32,
    /// The skipped-break check, taken once per game minute.
    pub break_due: bool,
    /// The tired timer T1, real seconds; starts at 0.
    pub t1: f32,
    /// The dozing timer T2, real seconds; starts at 60.
    pub t2: f32,
    /// The break-message timer T3 (R5F-4); starts at 0.
    pub t3: f32,
    seed: u64,
}

impl Fatigue {
    pub fn new(d: &RulesDefs) -> Self {
        Fatigue {
            fatigue: 0,
            slept: 0,
            drive: 0,
            rest: 0,
            car_mode: false,
            fatigue_option: true,
            break_rule: true,
            overlay_up: false,
            cue: None,
            max: d.economy.maximum_driving_time as u32,
            sleep: d.economy.sleeping_time as u32,
            carry: 0.0,
            break_due: false,
            t1: 0.0,
            t2: DOZE_TIMER_START,
            t3: 0.0,
            seed: 0x2545_F491_4F6C_DD1D,
        }
    }

    pub fn minutes_until_break(&self) -> u32 {
        self.max.saturating_sub(self.drive)
    }

    /// What the time-skip screen offers, minutes (R5F-5): 60 to floor((1440 - Z) / 60) x 60.
    pub fn skip_offer_minutes(&self) -> u32 {
        1440u32.saturating_sub(self.slept) / 60 * 60
    }

    fn rules(&self) -> CounterRules {
        CounterRules { max: self.max, sleep: self.sleep, car_mode: self.car_mode, fatigue_option: self.fatigue_option, break_rule: self.break_rule }
    }

    /// Passes `m` game minutes of one kind (R5F-1).
    pub fn pass(&mut self, m: u32, kind: Kind) {
        let c = counters(Counters { f: self.fatigue, z: self.slept, d: self.drive, r: self.rest }, m, kind, &self.rules());
        (self.fatigue, self.slept, self.drive, self.rest) = (c.f, c.z, c.d, c.r);
    }

    /// The sleep option: the whole sleeping time at once, Z grows by the minutes (R5F-5). The caller moves the
    /// game clock by the minutes returned.
    pub fn sleep(&mut self, events: &mut Vec<RulesEvent>) -> u32 {
        let m = self.sleep;
        self.pass(m, if self.car_mode { Kind::CarSleep } else { Kind::TruckSleep });
        self.slept += m;
        self.break_due = false;
        events.push(RulesEvent::SleepEnded { game_minutes_slept: m });
        m
    }

    fn seed_rand(&mut self) -> u32 {
        let mut x = self.seed;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.seed = x;
        ((x >> 40) as u32) & RAND_MAX
    }

    pub fn step(&mut self, i: &RulesInput, events: &mut Vec<RulesEvent>) {
        self.carry += i.dt * i.time_scale / 60.0;
        // A frame cannot add more than 10 minutes.
        let m = (self.carry as u32).min(10);
        if m > 0 {
            self.carry = (self.carry - m as f32).clamp(0.0, 10.0);
            self.pass(m, Kind::Tick);
            self.break_due = i.break_checked_here && self.max > 0 && self.drive >= self.max;
        }
        let mut seed = self.seed;
        let mut rng = || {
            let mut x = seed;
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            seed = x;
            ((x >> 40) as u32) & RAND_MAX
        };
        let o = tired_frame(self.fatigue, self.max, self.t1, self.t2, i.dt, false, self.overlay_up, &mut rng);
        self.seed = seed;
        (self.t1, self.t2, self.cue) = (o.t1, o.t2, o.cue);
        match o.msg {
            Some(TiredMsg::GettingTired) => events.push(RulesEvent::Message("@@you_are_getting_tired@@")),
            Some(TiredMsg::Tired) => events.push(RulesEvent::Message("@@you_are_tired@@")),
            None => {}
        }
        if o.doze_msg {
            events.push(RulesEvent::Message("@@dozing@@"));
        }
        // Break messages (rules-complete R5F-4): the break rule applies (not car mode), no cutscene, not paused; y = M - D signed minutes.
        if !self.car_mode && !i.car_mode && self.break_rule && !i.cutscene && !i.paused {
            let y = i64::from(self.max) - i64::from(self.drive);
            if y <= 120 {
                self.t3 -= i.dt;
                if self.t3 <= 0.0 {
                    let rnd = self.seed_rand();
                    self.t3 = timer_reset(rnd);                    events.push(RulesEvent::Message(if y >= 0 { "@@mandatory_break_soon@@" } else { "@@mandatory_break_overdue@@" }));
                }
            }
        }
    }
}

/// The parking and sleep prompt (spec 4.3): a map trigger with the action `hud_activate`. Parameter 3
/// switches it on for the vehicle classes the trigger lists (`truck bus` or `car`), 0 switches it off.
/// Returns what the prompt becomes, or None when the trigger says nothing about it.
pub fn parking_trigger(parameter: u32, classes: &str, vehicle_class: &str) -> Option<bool> {
    match parameter {
        0 => Some(false),
        3 if classes.split_whitespace().any(|c| c == vehicle_class) => Some(true),
        _ => None,
    }
}


/// The map header's `time_compression_normal` in ATS (R5F-6).
pub const TIME_COMPRESSION_NORMAL: f32 = 20.0;
/// Slow-time items, standing, held and item-less cases (the header's city value in ATS).
pub const TIME_COMPRESSION_SLOW: f32 = 3.0;
/// Connected multiplayer.
pub const TIME_COMPRESSION_MULTIPLAYER: f32 = 15.0;

/// What the truck is doing this frame, for the game-time scale (R5F-6).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ScaleSituation {
    /// Parked or braked.
    pub held: bool,
    pub speed_mps: f32,
    /// A map item lies under the truck.
    pub on_item: bool,
    /// That item has the slow-time flag (bit 25).
    pub slow_item: bool,
    pub multiplayer: bool,
    /// A menu, map, GPS or job screen is open: the old value stays.
    pub screen_open: bool,
}

/// The live game-time scale, rewritten every frame (R5F-6, `time_scale_setter`). Fatigue, fuel burn and the clock all read it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TimeScaleSetter {
    pub value: f32,
    /// The map header's `time_compression_normal`.
    pub normal: f32,
}

impl TimeScaleSetter {
    pub fn new(normal: f32) -> Self {
        TimeScaleSetter { value: normal, normal }
    }

    pub fn update(&mut self, s: &ScaleSituation) -> f32 {
        if s.screen_open {
            return self.value;
        }
        self.value = if s.multiplayer {
            TIME_COMPRESSION_MULTIPLAYER
        } else if s.held || s.speed_mps.abs() * 3.6 < 0.1 || !s.on_item || s.slow_item {
            TIME_COMPRESSION_SLOW
        } else {
            self.normal
        };
        self.value
    }
}


#[cfg(test)]
mod tests {
    use super::*;
    use crate::defs::fixture::defs;

    fn rules(car: bool, fopt: bool, brk: bool) -> CounterRules {
        CounterRules { max: 840, sleep: 600, car_mode: car, fatigue_option: fopt, break_rule: brk }
    }
    fn c(f: u32, z: u32, d: u32, r: u32) -> Counters {
        Counters { f, z, d, r }
    }
    fn no_rand() -> impl FnMut() -> u32 {
        || 0
    }

    #[test]
    fn spec_worked_examples() {
        let t = rules(false, true, true);
        assert_eq!(counters(c(20, 0, 20, 0), 1, Kind::Tick, &t), c(21, 0, 21, 0));
        assert_eq!(counters(c(500, 0, 41, 100), 5, Kind::Tick, &t), c(505, 0, 46, 0));
        assert_eq!(counters(c(500, 0, 41, 100), 5, Kind::Tick, &rules(false, true, false)), c(505, 0, 41, 105));
        assert_eq!(counters(c(100, 600, 0, 0), 5, Kind::Tick, &t).z, 600);
        assert_eq!(counters(c(121, 600, 41, 0), 1, Kind::Tick, &rules(false, false, true)), c(121, 0, 42, 0));
        assert_eq!(counters(c(840, 0, 41, 0), 100, Kind::TruckSleep, &t), c(700, 0, 141, 0));
        assert_eq!(counters(c(500, 0, 41, 0), 600, Kind::TruckSleep, &t), c(0, 0, 0, 0));
        assert_eq!(counters(c(21, 0, 21, 0), 18, Kind::Ferry, &t), c(3, 0, 3, 0));
        assert_eq!(counters(c(500, 0, 41, 599), 100, Kind::Ferry, &rules(true, true, true)), c(400, 0, 0, 699));
        assert_eq!(counters(c(500, 7, 41, 9), 5, Kind::None5, &t), c(500, 7, 41, 9));
    }

    #[test]
    fn warning_thresholds_are_single_precision() {
        let mut r = no_rand();
        let o = |f| tired_frame(f, 840, 0.0, 5.0, 0.016667, false, false, &mut no_rand()).msg;
        assert_eq!(o(714), None, "F/M = 0.85 exactly does not warn");
        assert_eq!(o(715), Some(TiredMsg::GettingTired));
        assert_eq!(o(840), Some(TiredMsg::GettingTired));
        assert_eq!(o(841), Some(TiredMsg::Tired));
        let d = tired_frame(1008, 840, 0.01, 0.01, 0.016667, false, false, &mut r);
        assert!(d.doze_overlay && d.doze_msg && d.t2 == 60.0);
        let up = tired_frame(1008, 840, 0.01, 0.01, 0.016667, false, true, &mut r);
        assert!(!up.doze_overlay && up.t2 == 60.0);
    }

    #[test]
    fn timers_start_at_0_and_60_and_reset_60_to_90() {
        let f = Fatigue::new(&defs());
        assert_eq!((f.t1, f.t2, f.t3), (0.0, 60.0, 0.0));
        assert_eq!(timer_reset(0), 60.0);
        assert!((timer_reset(32767) - 90.0).abs() < 1e-3);
        assert!((timer_reset(16383) - 74.99954).abs() < 1e-3);
        // 60 s of frame time after the first frame with r >= 1.2 before the first overlay.
        let mut f = Fatigue::new(&defs());
        f.fatigue = 1100;
        let mut ev = Vec::new();
        let i = RulesInput { dt: 1.0, ..Default::default() };
        for _ in 0..59 {
            f.step(&i, &mut ev);
        }
        assert!(!ev.contains(&RulesEvent::Message("@@dozing@@")));
        f.step(&i, &mut ev);
        assert!(ev.contains(&RulesEvent::Message("@@dozing@@")));
    }

    #[test]
    fn time_scale_by_situation() {
        assert_eq!(time_scale_setter(false, false, false, 20.0, Some(20.0), 7.0), 20.0);
        assert_eq!(time_scale_setter(false, false, false, 20.0, Some(3.0), 7.0), 3.0);
        assert_eq!(time_scale_setter(false, false, false, 0.0277, Some(20.0), 7.0), 3.0);
        assert_eq!(time_scale_setter(false, false, false, -0.0278, Some(20.0), 7.0), 20.0);
        assert_eq!(time_scale_setter(false, false, false, 20.0, None, 7.0), 3.0);
        assert_eq!(time_scale_setter(true, false, false, 20.0, Some(20.0), 7.0), 15.0);
        assert_eq!(time_scale_setter(false, true, false, 20.0, Some(20.0), 7.0), 7.0);
        assert_eq!(time_scale_setter(false, false, true, 20.0, Some(20.0), 7.0), 3.0);
    }

    #[test]
    fn a_full_sleep_clears_fatigue_and_break_and_grows_z() {
        let mut f = Fatigue::new(&defs());
        f.fatigue = 800;
        f.drive = 800;
        f.pass(100, Kind::TruckSleep);
        assert_eq!((f.fatigue, f.drive), (660, 900));
        let mut ev = Vec::new();
        assert_eq!(f.sleep(&mut ev), 600);
        assert_eq!((f.fatigue, f.drive, f.slept), (0, 0, 600));
        assert_eq!(f.skip_offer_minutes(), 840);
        // Driving 121 fatigue minutes clears Z again.
        f.pass(121, Kind::Tick);
        assert_eq!(f.slept, 0);
    }

    #[test]
    fn the_break_timer_runs_parked_or_driving_in_truck_mode() {
        let mut f = Fatigue::new(&defs());
        let parked = RulesInput { dt: 1.0, time_scale: 60.0, ..Default::default() };
        for _ in 0..30 {
            f.step(&parked, &mut Vec::new());
        }
        assert_eq!((f.drive, f.rest), (30, 0));
    }

    #[test]
    fn the_break_check_needs_the_country_flag() {
        let mut f = Fatigue::new(&defs());
        f.drive = 839;
        let drive = RulesInput { dt: 1.0, time_scale: 60.0, engine_running: true, speed_mps: 20.0, ..Default::default() };
        f.step(&drive, &mut Vec::new());
        assert!(!f.break_due);
        f.step(&RulesInput { break_checked_here: true, ..drive }, &mut Vec::new());
        assert!(f.break_due);
    }

    #[test]
    fn the_parking_prompt_follows_the_trigger_and_the_vehicle_class() {
        assert_eq!(parking_trigger(3, "truck bus", "truck"), Some(true));
        assert_eq!(parking_trigger(3, "car", "truck"), None);
        assert_eq!(parking_trigger(0, "truck bus", "truck"), Some(false));
    }

    fn msgs(ev: &[RulesEvent]) -> Vec<&'static str> {
        ev.iter().filter_map(|e| if let RulesEvent::Message(m) = e { Some(*m) } else { None }).collect()
    }

    #[test]
    fn break_messages_soon_then_overdue_every_60_to_90_seconds() {
        let still = RulesInput { dt: 1.0, engine_running: true, ..Default::default() };
        let mut f = Fatigue::new(&defs());
        let mut ev = Vec::new();
        f.drive = 840 - 121;
        f.step(&still, &mut ev);
        assert!(msgs(&ev).is_empty());
        f.drive = 720;
        f.step(&still, &mut ev);
        assert_eq!(msgs(&ev), vec!["@@mandatory_break_soon@@"]);
        for _ in 0..59 {
            f.step(&still, &mut ev);
        }
        assert_eq!(msgs(&ev).len(), 1);
        for _ in 0..31 {
            f.step(&still, &mut ev);
        }
        assert_eq!(msgs(&ev).len(), 2);
        let mut g = Fatigue::new(&defs());
        g.drive = 841;
        let mut ev = Vec::new();
        g.step(&still, &mut ev);
        assert_eq!(msgs(&ev), vec!["@@mandatory_break_overdue@@"]);
        let mut h = Fatigue::new(&defs());
        h.drive = 840;
        let mut ev = Vec::new();
        h.step(&still, &mut ev);
        assert_eq!(msgs(&ev), vec!["@@mandatory_break_soon@@"]);
    }


    #[test]
    fn no_break_messages_in_car_mode_cutscene_or_pause() {
        for blocked in [
            RulesInput { car_mode: true, ..Default::default() },
            RulesInput { cutscene: true, ..Default::default() },
            RulesInput { paused: true, ..Default::default() },
        ] {
            let mut f = Fatigue::new(&defs());
            f.drive = 800;
            let mut ev = Vec::new();
            f.step(&RulesInput { dt: 1.0, ..blocked }, &mut ev);
            assert!(msgs(&ev).is_empty());
        }
    }


    #[test]
    fn setter_struct_by_situation() {
        let mut t = TimeScaleSetter::new(20.0);
        let road = ScaleSituation { speed_mps: 20.0, on_item: true, ..Default::default() };
        assert_eq!(t.update(&road), 20.0);
        assert_eq!(t.update(&ScaleSituation { held: true, ..road }), 3.0);
        assert_eq!(t.update(&ScaleSituation { on_item: false, ..road }), 3.0);
        assert_eq!(t.update(&ScaleSituation { slow_item: true, ..road }), 3.0);
        assert_eq!(t.update(&ScaleSituation { speed_mps: 0.0277, ..road }), 3.0);
        assert_eq!(t.update(&ScaleSituation { speed_mps: -0.0278, ..road }), 20.0);
        assert_eq!(t.update(&ScaleSituation { multiplayer: true, ..road }), 15.0);
        assert_eq!(t.update(&ScaleSituation { screen_open: true, speed_mps: 0.0, ..road }), 15.0);
    }
}
