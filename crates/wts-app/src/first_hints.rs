//! The tutorial hints of the first job's first segment (firstjob-complete D 2.7, DELTA row 39), as data conditions.
//!
//! `hint.engine.a`: the truck starts its engine without the electrics (`engine_ele.without`), the engine is off, any job;
//! done when the engine runs. `hint.ignition.a`: the truck needs the ignition first (`engine_ele.with`), the electrics are
//! off, any job; done when the electrics are on. Each shows once (`max_show_count 1`). Not built: `.b` and `.d`, lights, auto
//! gearbox, cameras (their timers are in the spec, the segment's first control does not reach them).
//!
//! Gap: which trucks are `engine_ele.without` is code in the stock game (the condition `can_start_engine_without_electronics`);
//! the spec measures two trucks (Volvo VNR Electric: without; Kenworth T680: with) and gives no rule. The caller passes the flag.

/// The two hints of the segment.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hint {
    Engine,
    Ignition,
}

impl Hint {
    /// The corner card's title (measured: "Start the engine", "Start the ignition").
    pub fn title(self) -> &'static str {
        match self {
            Hint::Engine => "Start the engine",
            Hint::Ignition => "Start the ignition",
        }
    }
}


use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};

/// `cond.engine_ele.without` is the negation of "needs ignition" (D 2.7 R27: `g_engine_start_auto` != 0 AND NOT the model has one
/// unidentified element). INTERIM PROXY (D 2.7 R27, accepted): the element is unknown, so an electric engine (`type: electric`) stands
/// for "has the element" (no ignition step, engine hint) and every other engine needs the ignition. Replace when the element is read.
pub fn needs_ignition(start_auto: bool, electric_engine: bool) -> bool {
    start_auto && !electric_engine
}

static START_AUTO: AtomicBool = AtomicBool::new(true);
static ELECTRIC: AtomicBool = AtomicBool::new(false);
static CURRENT: AtomicU8 = AtomicU8::new(0);

/// Play hooks: `g_engine_start_auto` of the profile (default 1) and the player's engine type.
pub fn set_start_auto(on: bool) {
    START_AUTO.store(on, Ordering::Relaxed);
}

/// The player's engine is electric (also the fuel type of the results fallback).
pub fn electric() -> bool {
    ELECTRIC.load(Ordering::Relaxed)
}

pub fn set_truck(electric_engine: bool) {
    ELECTRIC.store(electric_engine, Ordering::Relaxed);
}

/// `g_engine_start_auto` of the profile's `config.cfg` (default 1 when absent).
pub fn start_auto_of(config_text: &str) -> bool {
    crate::hud_stock::cvar(config_text, "g_engine_start_auto").is_none_or(|v| v != "0")
}

/// The hint the corner card shows for this truck.
pub fn card_hint() -> Hint {
    if needs_ignition(START_AUTO.load(Ordering::Relaxed), ELECTRIC.load(Ordering::Relaxed)) { Hint::Ignition } else { Hint::Engine }
}

impl Hint {
    /// The card's body text with the key written as the default binding (`$KEY_engine$` is bound to E).
    pub fn body(self) -> &'static str {
        match self {
            Hint::Engine => "Use E to start the engine.",
            Hint::Ignition => "Use E to start the ignition.",
        }
    }
}
/// What the conditions read.
#[derive(Clone, Copy, Debug, Default)]
pub struct Inputs {
    /// `cond.engine_ele.without`: the truck can start its engine without switching the electrics on first.
    pub engine_ele_without: bool,
    pub engine_on: bool,
    pub electrics_on: bool,
    /// Any job (truck, bus or car) is active.
    pub job: bool,
}

/// The hint whose conditions hold now, if any.
pub fn wanted(i: &Inputs) -> Option<Hint> {
    if !i.job {
        return None;
    }
    if i.engine_ele_without {
        (!i.engine_on).then_some(Hint::Engine)
    } else {
        (!i.electrics_on).then_some(Hint::Ignition)
    }
}

/// Whether the hint has completed (its completion condition holds).
pub fn complete(h: Hint, i: &Inputs) -> bool {
    match h {
        Hint::Engine => i.engine_on,
        Hint::Ignition => i.electrics_on,
    }
}

/// The hint's run: shows once, stays until complete.
#[derive(Default)]
pub struct Run {
    shown: Option<Hint>,
    used: bool,
}

impl Run {
    /// One step: the hint to show now (`None` when none, or after the single show completed).
    pub fn update(&mut self, i: &Inputs) -> Option<Hint> {
        if let Some(h) = self.shown {
            if complete(h, i) {
                self.shown = None;
            }
            return self.shown;
        }
        if !self.used && let Some(h) = wanted(i) {
            self.used = true;
            self.shown = Some(h);
        }
        self.shown
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// D R28, R31: M0 (engine without electrics) shows engine.a; h1 (needs the ignition) shows ignition.a; no job, no hint.
    /// firstjob-complete D49.
    #[test]
    fn the_truck_decides_which_hint() {
        let m0 = Inputs { engine_ele_without: true, job: true, ..Inputs::default() };
        let h1 = Inputs { engine_ele_without: false, job: true, ..Inputs::default() };
        assert_eq!(wanted(&m0), Some(Hint::Engine));
        assert_eq!(wanted(&h1), Some(Hint::Ignition));
        assert_eq!(wanted(&Inputs { job: false, ..m0 }), None);
    }

    /// Each hint completes on its own condition and shows once.
    /// firstjob-complete D49.
    #[test]
    fn shows_once_and_completes() {
        let mut r = Run::default();
        let off = Inputs { job: true, ..Inputs::default() };
        assert_eq!(r.update(&off), Some(Hint::Ignition));
        assert_eq!(r.update(&Inputs { electrics_on: true, ..off }), None);
        assert_eq!(r.update(&off), None, "max_show_count 1");
    }
}

#[cfg(test)]
mod proxy_tests {
    use super::*;

    /// D 2.7 R27 proxy: electric -> engine hint; diesel -> ignition; option off -> nobody needs ignition (engine hint).
    #[test]
    fn ignition_proxy() {
        assert!(!needs_ignition(true, true), "Volvo VNR Electric: engine.a");
        assert!(needs_ignition(true, false), "Kenworth T680, Volvo VNL: ignition.a");
        assert!(!needs_ignition(false, false), "g_engine_start_auto 0: engine.a");
        assert!(start_auto_of("") && !start_auto_of("uset g_engine_start_auto \"0\"\n"));
        set_start_auto(true);
        set_truck(true);
        assert_eq!(card_hint(), Hint::Engine);
        set_truck(false);
        assert_eq!(card_hint(), Hint::Ignition);
        assert_eq!(Hint::Engine.title(), "Start the engine");
    }
}
