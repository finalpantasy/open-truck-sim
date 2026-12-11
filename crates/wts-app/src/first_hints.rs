//! The tutorial hints of the first job (firstjob-complete D 2.7 R27-R31), run from the install's own data.
//!
//! The hints (`def/tutorial_hints.sii`), their conditions (`def/tutorial_hint_conditions.sii`) and texts (`locale/en_us/tutorial_hints.sui`)
//! are read by [`init`]; `tutorial_hints.rs` runs the start, dismiss, complete and cancel rules; [`tick`] feeds it the game state each frame
//! and `hud_notice.rs` draws the card it names. `hint.engine.a` and `hint.ignition.a` are the first segment's pair (R28).
//!
//! Gap: which trucks are `engine_ele.without` is code in the stock game (R27); the spec gives a measured proxy, [`needs_ignition`], and the
//! caller passes the result as the condition `can_start_engine_without_electronics`.
//! Not fed yet (no producer in our truck, their conditions read false): lights and wipers state, low visibility, speed, the gearbox kind,
//! distance to the delivery point and the delivery difficulty, so lights, driv_auto and depot_deliv (R29, R30) never start.

use std::sync::atomic::{AtomicBool, Ordering};

/// `cond.engine_ele.without` is the negation of "needs ignition" (D 2.7 R27: `g_engine_start_auto` != 0 AND NOT the model has one
/// unidentified element). INTERIM PROXY (D 2.7 R27, accepted): the element is unknown, so an electric engine (`type: electric`) stands
/// for "has the element" (no ignition step, engine hint) and every other engine needs the ignition. Replace when the element is read.
pub fn needs_ignition(start_auto: bool, electric_engine: bool) -> bool {
    start_auto && !electric_engine
}

static START_AUTO: AtomicBool = AtomicBool::new(true);
static ELECTRIC: AtomicBool = AtomicBool::new(false);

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

// ---- the card's driver: the install's hint data run by tutorial_hints.rs (D 2.7 R27-R31) ------------------------------------------

use crate::tutorial_hints::{Ctx, Data, Evaluator, HintSet, JobKind};

/// The install's hints, their conditions and the running state; one per process (`init` from the play loop).
struct Driver {
    ev: Evaluator,
    set: HintSet,
    ctx: Ctx,
    /// Card (title, body) of every hint, by index in `set.defs`; empty where the locale has no key.
    cards: Vec<(String, String)>,
    /// The hint showing, or the one that just completed and waits out `complete_fadeout_delay`.
    shown: Option<usize>,
    linger: f64,
}

static DRIVER: std::sync::Mutex<Option<Driver>> = std::sync::Mutex::new(None);

/// Replaces `$KEY_a|KEY_b$` by the first bound key. Only the two controls the spec measured have a default key here (`engine` and
/// `engineelect`, both E: "Use E to start the engine." and the ignition card, D 2.7 R27); any other control shows its name.
fn keys(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(a) = rest.find('$') {
        out.push_str(&rest[..a]);
        let after = &rest[a + 1..];
        let Some(b) = after.find('$') else {
            out.push_str(&rest[a..]);
            return out;
        };
        let first = after[..b].split('|').next().unwrap_or("").trim_start_matches("KEY_");
        out.push_str(match first {
            "engine" | "engineelect" => "E",
            other => other,
        });
        rest = &after[b + 1..];
    }
    out.push_str(rest);
    out
}

impl Driver {
    fn build(data: &Data, text: &dyn Fn(&str) -> Option<String>) -> Option<Driver> {
        if data.hints.is_empty() || data.conditions.is_empty() {
            return None;
        }
        let set = HintSet::new(&data.hints);
        let cards = set.defs.iter().map(|h| h.text_keys().map(|(t, b)| (text(&t).unwrap_or_default(), keys(&text(&b).unwrap_or_default()))).unwrap_or_default()).collect();
        Some(Driver { ev: Evaluator::new(&data.conditions), set, ctx: Ctx::default(), cards, shown: None, linger: 0.0 })
    }

    fn index(&self) -> Option<usize> {
        self.set.active().and_then(|n| self.set.defs.iter().position(|h| h.name == n))
    }

    /// One frame; see [`tick`].
    fn step(&mut self, dt: f64, engine: bool, job: bool, enabled: bool, without_electrics: bool) -> Option<usize> {
        if self.ctx.on.is_empty() == engine {
            self.ctx.on = if engine { vec!["engine".into(), "engine_electricity".into()] } else { Vec::new() };
        }
        self.ctx.now += dt;
        self.ctx.job = if job { JobKind::Truck } else { JobKind::None };
        self.ctx.engine_without_electrics = without_electrics;
        self.set.enabled = enabled;
        let was = self.index();
        self.set.tick(&mut self.ev, &self.ctx);
        let now = self.index();
        if now.is_some() {
            self.shown = now;
            self.linger = 0.0;
        } else if let Some(i) = was {
            // it ended this frame: a completed hint stays up for `complete_fadeout_delay`, a cancelled or dismissed one goes at once
            let done = self.set.states.get(&self.set.defs[i].name).is_some_and(|s| s.state == 2 && s.completed_at == self.ctx.now);
            self.linger = if done { self.set.defs[i].complete_fadeout_delay } else { 0.0 };
            if self.linger <= 0.0 {
                self.shown = None;
            }
        } else if self.shown.is_some() {
            self.linger -= dt;
            if self.linger <= 0.0 {
                self.shown = None;
            }
        }
        self.shown
    }
}

/// Reads the install's hint data (once). Without it no card shows.
pub fn init(vfs: &wts_formats::vfs::Vfs) {
    let mut d = DRIVER.lock().unwrap_or_else(|e| e.into_inner());
    if d.is_none() {
        let locale = crate::ui::screen::Locale::load(vfs);
        *d = Driver::build(&Data::load(vfs), &|k| locale.get(k).map(str::to_string));
    }
}

/// One frame. `engine` is the engine running, `job` any job is active, `enabled` is `g_show_tutorial_hints`. Our truck has no separate
/// electrics state, so `engine_electricity` follows the engine. Returns the index of the card to show, if any.
pub fn tick(dt: f64, engine: bool, job: bool, enabled: bool) -> Option<usize> {
    let without = !needs_ignition(START_AUTO.load(Ordering::Relaxed), ELECTRIC.load(Ordering::Relaxed));
    DRIVER.lock().unwrap_or_else(|e| e.into_inner()).as_mut()?.step(dt, engine, job, enabled, without)
}

/// The (title, body) of card `i`.
pub fn card(i: usize) -> Option<(String, String)> {
    DRIVER.lock().unwrap_or_else(|e| e.into_inner()).as_ref()?.cards.get(i).filter(|c| !c.0.is_empty()).cloned()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The install's data and texts; None when the game is not installed (the test then has nothing to read).
    fn install() -> Option<Driver> {
        let game = std::env::var("OTS_GAME").unwrap_or_else(|_| "F:/Steam/steamapps/common/American Truck Simulator".into());
        let vfs = wts_formats::vfs::Vfs::open(std::path::Path::new(&game)).ok()?;
        let locale = crate::ui::screen::Locale::load(&vfs);
        Driver::build(&Data::load(&vfs), &|k| locale.get(k).map(str::to_string))
    }

    fn title(d: &Driver, i: Option<usize>) -> Option<String> {
        i.map(|i| format!("{} | {}", d.cards[i].0, d.cards[i].1))
    }

    /// D R27, R28, R31: M0 (engine without electrics) shows "Start the engine", h1 (needs the ignition) "Start the ignition";
    /// no job, no card; the hint shows once and goes when it completes (engine.a has no `complete_fadeout_delay`, so 0).
    /// firstjob-complete D 2.7 R27 R28 R31.
    #[test]
    fn the_install_data_drives_the_card() {
        let Some(mut d) = install() else { return };
        assert_eq!(d.step(0.1, false, false, true, true), None, "no job, no hint");
        let i = d.step(0.1, false, true, true, true);
        assert_eq!(title(&d, i).as_deref(), Some("Start the engine | Use E to start the engine."));
        assert!(d.step(1.0, false, true, true, true).is_some(), "stays up while the engine is off");
        assert_eq!(d.step(0.1, true, true, true, true), None, "completed: the data gives no fade-out delay");
        assert_eq!(d.step(0.1, false, true, true, true), None, "max_show_count 1");

        let mut h1 = install().unwrap();
        let i = h1.step(0.1, false, true, true, false);
        assert_eq!(title(&h1, i).as_deref(), Some("Start the ignition | Use E to start the ignition."));
        assert_eq!(install().unwrap().step(0.1, false, true, false, false), None, "g_show_tutorial_hints 0");
    }

    #[test]
    fn key_names_are_filled_in() {
        assert_eq!(keys("Use $KEY_engineelect|KEY_engine$ to start."), "Use E to start.");
        assert_eq!(keys("Use $KEY_engine$."), "Use E.");
        assert_eq!(keys("no keys"), "no keys");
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
    }
}

#[cfg(test)]
mod alloc_tests {
    use super::*;

    /// The driver runs every frame: once the first frame has set it up, a step allocates nothing (no per-frame heap allocation, AGENTS.md).
    #[test]
    fn a_frame_allocates_nothing() {
        let game = std::env::var("OTS_GAME").unwrap_or_else(|_| "F:/Steam/steamapps/common/American Truck Simulator".into());
        let Ok(vfs) = wts_formats::vfs::Vfs::open(std::path::Path::new(&game)) else { return };
        let locale = crate::ui::screen::Locale::load(&vfs);
        let Some(mut d) = Driver::build(&Data::load(&vfs), &|k| locale.get(k).map(str::to_string)) else { return };
        // A condition that starts holding for a duration copies its name once (the timer key), so each input set is warmed up first.
        for (engine, job, without) in [(false, false, false), (false, true, false), (true, true, false), (false, true, true), (true, true, true)] {
            for _ in 0..800 {
                d.step(0.016, engine, job, true, without);
            }
            let a = crate::alloc_free_tests::allocs(|| {
                for _ in 0..2000 {
                    std::hint::black_box(d.step(0.016, engine, job, true, without));
                }
            });
            assert_eq!(a, 0, "the hint driver allocated (engine {engine}, job {job}, without {without})");
        }
    }
}
