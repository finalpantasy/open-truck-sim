//! Tutorial hints, their conditions, the first-job special event and the detour timer, from the install's defs
//! (firstjob-complete.md: D-06 event list data, D-36 + R35 journey timer, D-49 + D 2.7 hints, R42 trailer lock, item 15 game intro).
//!
//! Data read: `def/tutorial_hints.sii` (`tutorial_hint`, 17 fields), `def/tutorial_hint_conditions.sii` (`hcd::*`, 40 fields),
//! `def/special_event_data.sii` (`special_event_data`), `def/world/journey_detour_master.sii` (`journey_events_detour_data`).
//! Pure logic: no game, no GPU. Nothing is drawn here; `HintSet::active()` exposes the id of the hint on the card, and the existing
//! card code (`first_hints.rs`, `hud_notice.rs`) stays the only drawer.
//!
//! Not specified, so not invented (they read as false): condition kinds the spec does not walk (impulse, wheel_slip, weather,
//! items_collected, ...). Saved `state` values measured in profile files: 0 and 2 only; 1 (showing) is never saved by us (a showing
//! hint is written as 0). Cancel counts are not in the save file (fields: state, show_count, complete_count, cooldown_timestamp,
//! cooldown_conditions_active), so `max_cancel_count` is per session.

use std::collections::HashMap;
use wts_formats::sii::Unit;

fn num(u: &Unit, k: &str) -> Option<f64> {
    u.get(k).and_then(|v| v.trim().parse().ok())
}
fn flag(u: &Unit, k: &str) -> Option<bool> {
    u.get(k).map(|v| v.trim() == "true")
}

/// One `tutorial_hint` unit (D 2.7 R28-R30; the 17 fields).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct HintDef {
    pub name: String,
    pub start: Vec<String>,
    pub start_state_transition: bool,
    pub cancel: Vec<String>,
    pub dismiss: Vec<String>,
    pub complete: Vec<String>,
    pub cooldown: Vec<String>,
    pub cancel_timeout: f64,
    pub cancel_cooldown: f64,
    pub complete_cooldown: f64,
    pub complete_fadeout_delay: f64,
    pub max_show: Option<u32>,
    pub max_complete: Option<u32>,
    pub max_cancel: Option<u32>,
    pub introductory: bool,
    pub for_truck: Option<bool>,
    pub for_bus: Option<bool>,
    pub for_car: Option<bool>,
}

impl HintDef {
    pub fn from_unit(u: &Unit) -> Self {
        let list = |k| u.all(k).map(str::to_string).collect::<Vec<_>>();
        HintDef {
            name: u.name.clone(),
            start: list("start_conditions"),
            start_state_transition: flag(u, "start_state_transition").unwrap_or(false),
            cancel: list("cancel_conditions"),
            dismiss: list("dismiss_conditions"),
            complete: list("complete_conditions"),
            cooldown: list("cooldown_conditions"),
            cancel_timeout: num(u, "cancel_timeout").unwrap_or(0.0),
            cancel_cooldown: num(u, "cancel_cooldown").unwrap_or(0.0),
            complete_cooldown: num(u, "complete_cooldown").unwrap_or(0.0),
            complete_fadeout_delay: num(u, "complete_fadeout_delay").unwrap_or(0.0),
            max_show: num(u, "max_show_count").map(|v| v as u32),
            max_complete: num(u, "max_complete_count").map(|v| v as u32),
            max_cancel: num(u, "max_cancel_count").map(|v| v as u32),
            introductory: flag(u, "introductory").unwrap_or(false),
            for_truck: flag(u, "for_truck"),
            for_bus: flag(u, "for_bus"),
            for_car: flag(u, "for_car"),
        }
    }
    /// Text keys of the card (D 2.7 R27): `hint.<name>.<letter>` -> (`hint_<name>_title`, `hint_<name>_text`).
    pub fn text_keys(&self) -> Option<(String, String)> {
        let rest = self.name.strip_prefix("hint.")?;
        let (n, _) = rest.rsplit_once('.')?;
        Some((format!("hint_{n}_title"), format!("hint_{n}_text")))
    }
}

/// What kind of job is running (R30: `hint.depot_deliv.a` is not for bus or car jobs).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum JobKind {
    #[default]
    None,
    Truck,
    Bus,
    Car,
}

/// The game state the conditions read. The caller fills it each frame.
#[derive(Clone, Debug, Default)]
pub struct Ctx {
    pub now: f64,
    pub job: JobKind,
    /// Seconds since a quick job was started, if one was (`on_job` type `quick`, within `duration`).
    pub quick_job_age: Option<f64>,
    /// Vehicle components that are on: `engine`, `engine_electricity`, `lights`, `wipers`, ...
    pub on: Vec<String>,
    /// `can_start_engine_without_electronics` (R27: the negation of "needs ignition").
    pub engine_without_electrics: bool,
    pub cvars: HashMap<String, f64>,
    pub speed: f64,
    pub deliveries: u32,
    pub delivery_difficulty_selected: bool,
    pub dist_delivery: Option<f64>,
    pub low_visibility: bool,
    /// `arcade`, `automatic`, `sequential`, `hshifter`.
    pub transmission: String,
}

/// Evaluates conditions from the `hcd` units, keeping "true for N seconds" timers.
pub struct Evaluator {
    conds: HashMap<String, Unit>,
    since: HashMap<String, f64>,
}

fn cmp(kind: &str, a: f64, b: f64) -> bool {
    match kind {
        "equal" => (a - b).abs() < 1e-9,
        "at_most" => a <= b,
        _ => a >= b, // at_least
    }
}

impl Evaluator {
    pub fn new(units: &[Unit]) -> Self {
        // The shared reader splits a header at its first colon, so `hcd::on_job : cond.x` arrives as kind `hcd`, name `:on_job : cond.x`.
        let conds = units
            .iter()
            .filter(|u| u.kind == "hcd")
            .filter_map(|u| {
                let (sub, name) = u.name.strip_prefix(':')?.split_once(" : ")?;
                Some((name.trim().to_string(), Unit { kind: format!("hcd::{}", sub.trim()), name: name.trim().to_string(), attributes: u.attributes.clone() }))
            })
            .collect();
        Evaluator { conds, since: HashMap::new() }
    }
    pub fn len(&self) -> usize {
        self.conds.len()
    }
    pub fn is_empty(&self) -> bool {
        self.conds.is_empty()
    }

    /// Condition value now, `None` when the kind is not specified (counted as false by `eval`).
    fn instant(&self, u: &Unit, ctx: &Ctx, hints: Option<&HintSet>, depth: u8) -> Option<bool> {
        let k = u.kind.trim_start_matches("hcd::");
        let comparison = u.get("comparison_type").unwrap_or("at_least");
        Some(match k {
            "always_true" => true,
            "on_job" => match u.get("type")? {
                "any" if u.get("value_type").unwrap_or("none") == "none" => ctx.job != JobKind::None,
                "quick" => ctx.job != JobKind::None && ctx.quick_job_age.is_some_and(|a| a <= num(u, "duration").unwrap_or(15.0)),
                _ => return None,
            },
            "vehicle_component" => {
                let c = u.get("component")?;
                ctx.on.iter().any(|x| x == c)
            }
            "can_start_engine_without_electronics" => ctx.engine_without_electrics,
            "cvar_value" => ctx.cvars.get(u.get("name")?).copied().is_some_and(|v| (v - num(u, "value").unwrap_or(0.0)).abs() < 1e-9),
            "completed_delivery_count" => cmp(u.get("comparison_type").unwrap_or("equal"), f64::from(ctx.deliveries), num(u, "count")?),
            "delivery_difficulty" => match u.get("type")? {
                "any" => ctx.delivery_difficulty_selected,
                "none" => !ctx.delivery_difficulty_selected,
                _ => return None,
            },
            "distance_to" if u.get("object")? == "delivery_point" => ctx.dist_delivery.is_some_and(|d| d <= num(u, "value").unwrap_or(0.0)),
            "speed" => cmp(u.get("type").unwrap_or(comparison), ctx.speed, num(u, "value")?),
            "low_visibility" => ctx.low_visibility,
            "transmission" => ctx.transmission == u.get("type")?,
            "condition_and" | "condition_or" => {
                if depth > 8 {
                    return None;
                }
                let mut subs = u.all("conditions").map(|c| self.value_inner(c, ctx, hints, depth + 1)); // no Vec: this runs every frame
                if k == "condition_and" { subs.all(|b| b) } else { subs.any(|b| b) }
            }
            "hint_ref" => {
                let h = hints?.states.get(u.get("target_name")?)?;
                let mut ok = true;
                if flag(u, "check_cooldown").unwrap_or(false) {
                    ok &= h.on_cooldown(ctx.now) == flag(u, "target_on_cooldown").unwrap_or(false);
                }
                if flag(u, "check_show_count").unwrap_or(false) {
                    ok &= cmp(u.get("show_count_comp").unwrap_or("at_least"), f64::from(h.show_count), num(u, "target_show_count")?);
                }
                if flag(u, "check_complete_count").unwrap_or(false) {
                    ok &= cmp(u.get("complete_count_comp").unwrap_or("at_least"), f64::from(h.complete_count), num(u, "target_complete_count")?);
                }
                if flag(u, "check_cancel_count").unwrap_or(false) {
                    ok &= cmp(u.get("cancel_count_comp").unwrap_or("at_least"), f64::from(h.cancel_count), num(u, "target_cancel_count")?);
                }
                ok
            }
            _ => return None,
        })
    }

    fn value_inner(&self, name: &str, ctx: &Ctx, hints: Option<&HintSet>, depth: u8) -> bool {
        let Some(u) = self.conds.get(name) else { return false };
        let Some(mut v) = self.instant(u, ctx, hints, depth) else { return false };
        if flag(u, "negate").unwrap_or(false) {
            v = !v;
        }
        v
    }

    /// Value with `negate` and `duration` (true for at least `duration` s) applied; updates the timer.
    pub fn eval(&mut self, name: &str, ctx: &Ctx, hints: Option<&HintSet>) -> bool {
        let v = self.value_inner(name, ctx, hints, 0);
        // on_job `duration` is the quick-job window (read in `instant`), not a hold time
        let dur = self.conds.get(name).filter(|u| u.kind != "hcd::on_job").and_then(|u| num(u, "duration")).unwrap_or(0.0);
        if dur <= 0.0 {
            return v;
        }
        if !v {
            self.since.remove(name);
            return false;
        }
        if !self.since.contains_key(name) {
            self.since.insert(name.to_string(), ctx.now); // the key is copied once, when the condition first holds
        }
        let t0 = self.since[name];
        ctx.now - t0 >= dur
    }

    /// Whether the condition's kind is one this evaluator reads (the rest read as false).
    pub fn supported(&self, name: &str) -> bool {
        let Some(u) = self.conds.get(name) else { return false };
        matches!(
            u.kind.trim_start_matches("hcd::"),
            "always_true" | "on_job" | "vehicle_component" | "can_start_engine_without_electronics" | "cvar_value" | "completed_delivery_count"
                | "delivery_difficulty" | "distance_to" | "speed" | "low_visibility" | "transmission" | "condition_and" | "condition_or"
                | "hint_ref"
        )
    }
}

/// Saved state of one hint (`tutorial_hint_info`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct HintState {
    /// 0 idle, 1 showing (never saved), 2 completed. `[measured]` values in profile files: 0 and 2.
    pub state: u8,
    pub show_count: u32,
    pub complete_count: u32,
    pub cooldown_until: f64,
    pub cooldown_conditions_active: bool,
    pub cancel_count: u32,
    pub shown_at: f64,
    pub completed_at: f64,
}

impl HintState {
    pub fn on_cooldown(&self, now: f64) -> bool {
        now < self.cooldown_until || self.cooldown_conditions_active
    }
}

/// All hints and their state. `tick` runs the start/dismiss/complete/cancel rules once per frame.
pub struct HintSet {
    pub defs: Vec<HintDef>,
    pub states: HashMap<String, HintState>,
    pub enabled: bool,
    active: Option<usize>,
}

impl HintSet {
    pub fn new(units: &[Unit]) -> Self {
        let defs: Vec<HintDef> = units.iter().filter(|u| u.kind == "tutorial_hint").map(HintDef::from_unit).collect();
        let states = defs.iter().map(|d| (d.name.clone(), HintState::default())).collect();
        HintSet { defs, states, enabled: true, active: None }
    }

    /// The id of the hint on the card, if any (`hint.engine.a`).
    pub fn active(&self) -> Option<&str> {
        self.active.map(|i| self.defs[i].name.as_str())
    }

    fn allowed(d: &HintDef, job: JobKind) -> bool {
        let rule = match job {
            JobKind::Bus => d.for_bus,
            JobKind::Car => d.for_car,
            _ => d.for_truck,
        };
        rule != Some(false)
    }

    /// One step. A hint starts when idle, enabled (`g_show_tutorial_hints`), under its caps, off cooldown and every start condition is true
    /// (R28: "all true"); while showing, dismiss first (no counts), then complete, then cancel (condition or `cancel_timeout`). One card at a time.
    pub fn tick(&mut self, ev: &mut Evaluator, ctx: &Ctx) {
        // The definitions are moved out for the step instead of cloned (this runs every frame); the conditions read only `states`.
        let defs = std::mem::take(&mut self.defs);
        self.tick_with(&defs, ev, ctx);
        self.defs = defs;
    }

    fn tick_with(&mut self, defs: &[HintDef], ev: &mut Evaluator, ctx: &Ctx) {
        if let Some(i) = self.active {
            let d = &defs[i];
            let dismiss = d.dismiss.iter().any(|c| ev.eval(c, ctx, Some(self)));
            let complete = d.complete.iter().any(|c| ev.eval(c, ctx, Some(self)));
            let cancel = d.cancel.iter().any(|c| ev.eval(c, ctx, Some(self)));
            let s = self.states.get_mut(&d.name).unwrap();
            if dismiss {
                s.state = 0;
                self.active = None;
            } else if complete {
                s.state = 2;
                s.complete_count += 1;
                s.completed_at = ctx.now;
                s.cooldown_until = ctx.now + d.complete_cooldown;
                self.active = None;
            } else if cancel || (d.cancel_timeout > 0.0 && ctx.now - s.shown_at >= d.cancel_timeout) {
                s.state = 0;
                s.cancel_count += 1;
                s.cooldown_until = ctx.now + d.cancel_cooldown;
                self.active = None;
            }
            return;
        }
        if !self.enabled {
            return;
        }
        for i in 0..defs.len() {
            let d = &defs[i];
            let s = &self.states[&d.name];
            if !Self::allowed(d, ctx.job)
                || d.max_show.is_some_and(|m| s.show_count >= m)
                || d.max_complete.is_some_and(|m| s.complete_count >= m)
                || d.max_cancel.is_some_and(|m| s.cancel_count >= m)
                || s.on_cooldown(ctx.now)
                || d.start.is_empty()
            {
                continue;
            }
            // every condition is evaluated (no short circuit) so duration timers keep running
            let all = d.start.iter().map(|c| ev.eval(c, ctx, Some(self))).fold(true, |a, b| a && b);
            if all {
                let s = self.states.get_mut(&d.name).unwrap();
                s.state = 1;
                s.show_count += 1;
                s.shown_at = ctx.now;
                self.active = Some(i);
                return;
            }
        }
    }

    /// `tutorial_hint_data.sii` text, in the measured layout (format_version 1, `data[i]` list, one `tutorial_hint_info` per hint).
    pub fn to_sii(&self) -> String {
        let mut o = String::from("SiiNunit\n{\ntutorial_hint_save : _nameless.1bd.7cce.bc98 {\n format_version: 1\n");
        o += &format!(" data: {}\n", self.defs.len());
        for (i, d) in self.defs.iter().enumerate() {
            o += &format!(" data[{i}]: hint_save.{}\n", d.name.trim_start_matches("hint."));
        }
        o += "}\n\n";
        for d in &self.defs {
            let s = &self.states[&d.name];
            let st = if s.state == 2 { 2 } else { 0 };
            o += &format!(
                "tutorial_hint_info : hint_save.{} {{\n hint: {}\n state: {st}\n show_count: {}\n complete_count: {}\n cooldown_timestamp: {}\n cooldown_conditions_active: {}\n}}\n\n",
                d.name.trim_start_matches("hint."),
                d.name,
                s.show_count,
                s.complete_count,
                s.cooldown_until as u64,
                s.cooldown_conditions_active
            );
        }
        o + "}\n"
    }

    /// Reads a saved file; unknown hints are ignored, missing ones stay default.
    pub fn load_sii(&mut self, text: &str) {
        let units = wts_formats::sii::parse(text, &mut |_| None);
        for u in units.iter().filter(|u| u.kind == "tutorial_hint_info") {
            let Some(h) = u.get("hint") else { continue };
            if let Some(s) = self.states.get_mut(h) {
                s.state = num(u, "state").unwrap_or(0.0) as u8;
                s.show_count = num(u, "show_count").unwrap_or(0.0) as u32;
                s.complete_count = num(u, "complete_count").unwrap_or(0.0) as u32;
                s.cooldown_until = num(u, "cooldown_timestamp").unwrap_or(0.0);
                s.cooldown_conditions_active = flag(u, "cooldown_conditions_active").unwrap_or(false);
            }
        }
    }
}

/// `special_event_data` (D-06, item 15, R29, R42).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SpecialEvent {
    pub jobs_before_first_loan: u32,
    pub jobs_before_company_invitation: u32,
    /// (level, credit limit) pairs from `level_for_credit_raise[]` and `credit_limit[]`.
    pub credit_raises: Vec<(u32, u64)>,
    pub first_dealer_unlock_delay: u32,
    pub cutscene_game_intro: String,
    pub cutscene_garage_intro: String,
    pub cutscene_garage_upg1: String,
    pub cutscene_garage_upg2: String,
    pub cutscene_first_truck: String,
    pub first_job_preferred_radius: f64,
    pub trailers_unlock_level: u32,
}

impl SpecialEvent {
    pub fn from_unit(u: &Unit) -> Self {
        let n = |k| num(u, k).unwrap_or(0.0);
        let s = |k| u.get(k).unwrap_or("").to_string();
        let lv: Vec<u32> = u.all("level_for_credit_raise").filter_map(|v| v.trim().parse().ok()).collect();
        let cr: Vec<u64> = u.all("credit_limit").filter_map(|v| v.trim().parse().ok()).collect();
        SpecialEvent {
            jobs_before_first_loan: n("jobs_before_first_loan") as u32,
            jobs_before_company_invitation: n("jobs_before_company_invitation") as u32,
            credit_raises: lv.into_iter().zip(cr).collect(),
            first_dealer_unlock_delay: n("first_dealer_unlock_delay") as u32,
            cutscene_game_intro: s("cutscene_game_intro"),
            cutscene_garage_intro: s("cutscene_garage_intro"),
            cutscene_garage_upg1: s("cutscene_garage_upg1"),
            cutscene_garage_upg2: s("cutscene_garage_upg2"),
            cutscene_first_truck: s("cutscene_first_truck"),
            first_job_preferred_radius: n("first_job_preferred_radius"),
            trailers_unlock_level: n("trailers_unlock_level") as u32,
        }
    }
    /// R42: the trailer lock event is pending while the player's level is below `trailers_unlock_level`.
    pub fn trailers_locked(&self, level: u32) -> bool {
        level < self.trailers_unlock_level
    }
}

/// `journey_events_detour_data` (D-36, R35).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DetourData {
    pub min_game_time_delay: u32,
    pub max_game_time_delay: u32,
    pub minimal_level: u32,
    pub disabled_items: Vec<String>,
}

impl DetourData {
    pub fn from_unit(u: &Unit) -> Self {
        DetourData {
            min_game_time_delay: num(u, "min_game_time_delay").unwrap_or(0.0) as u32,
            max_game_time_delay: num(u, "max_game_time_delay").unwrap_or(0.0) as u32,
            minimal_level: num(u, "minimal_level").unwrap_or(0.0) as u32,
            disabled_items: u.all("disabled_items").map(str::to_string).collect(),
        }
    }
    /// D-36 / R35: at the take, level >= `minimal_level` arms the timer with the minutes left to the deadline; else not armed.
    pub fn arm(&self, level: u32, minutes_to_deadline: u32) -> Option<u32> {
        (level >= self.minimal_level).then_some(minutes_to_deadline)
    }
}

/// Everything read from the install.
pub struct Data {
    pub hints: Vec<Unit>,
    pub conditions: Vec<Unit>,
    pub special: Option<SpecialEvent>,
    pub detour: Option<DetourData>,
}

impl Data {
    pub fn load(vfs: &wts_formats::vfs::Vfs) -> Self {
        use wts_formats::defs::units;
        let special = units(vfs, "/def/special_event_data.sii").iter().find(|u| u.kind == "special_event_data").map(SpecialEvent::from_unit);
        let detour = units(vfs, "/def/world/journey_detour_master.sii").iter().find(|u| u.kind == "journey_events_detour_data").map(DetourData::from_unit);
        Data { hints: units(vfs, "/def/tutorial_hints.sii"), conditions: units(vfs, "/def/tutorial_hint_conditions.sii"), special, detour }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(t: &str) -> Vec<Unit> {
        wts_formats::sii::parse(t, &mut |_| None)
    }

    const CONDS: &str = r#"SiiNunit
{
hcd::on_job : cond.job.on_any {
 type: any
 value_type: none
}
hcd::on_job : cond.job_trans.on_quick15 {
 type: quick
 value_type: none
 duration: 15
}
hcd::vehicle_component : cond.part.engine_off {
 component: engine
 negate: true
}
hcd::vehicle_component : cond.part.engine_off10 {
 component: engine
 negate: true
 duration: 10
}
hcd::vehicle_component : cond.part.engine_on {
 component: engine
}
hcd::vehicle_component : cond.part.elec_off {
 component: engine_electricity
 negate: true
}
hcd::vehicle_component : cond.part.elec_on {
 component: engine_electricity
}
hcd::can_start_engine_without_electronics : cond.engine_ele.without {
}
hcd::can_start_engine_without_electronics : cond.engine_ele.with {
 negate: true
}
hcd::always_true : cond.always.false {
 negate: true
}
hcd::delivery_difficulty : cond.deliv_diff.none {
 type: none
}
hcd::delivery_difficulty : cond.deliv_diff.selected {
 type: any
}
hcd::distance_to : cond.dist.delivery50 {
 object: delivery_point
 value: 50
}
hcd::distance_to : cond.min_dist.delivery100 {
 object: delivery_point
 value: 100
 negate: true
}
}"#;

    const HINTS: &str = r#"SiiNunit
{
tutorial_hint : hint.engine.a {
 start_conditions[]: cond.engine_ele.without
 start_conditions[]: cond.part.engine_off
 start_conditions[]: cond.job.on_any
 cancel_conditions[]: cond.always.false
 dismiss_conditions[]: cond.engine_ele.with
 complete_conditions[]: cond.part.engine_on
 max_show_count: 1
 introductory: true
}
tutorial_hint : hint.ignition.a {
 start_conditions[]: cond.engine_ele.with
 start_conditions[]: cond.part.elec_off
 start_conditions[]: cond.job.on_any
 cancel_conditions[]: cond.always.false
 dismiss_conditions[]: cond.engine_ele.without
 complete_conditions[]: cond.part.elec_on
 max_show_count: 1
 introductory: true
}
tutorial_hint : hint.engine.b {
 start_conditions[]: cond.job_trans.on_quick15
 start_state_transition: true
 start_conditions[]: cond.engine_ele.without
 start_conditions[]: cond.part.engine_off10
 cancel_conditions[]: cond.always.false
 cancel_timeout: 20
 dismiss_conditions[]: cond.engine_ele.with
 complete_conditions[]: cond.part.engine_on
 max_complete_count: 1
}
tutorial_hint : hint.depot_deliv.a {
 start_conditions[]: cond.deliv_diff.none
 start_conditions[]: cond.dist.delivery50
 cancel_conditions[]: cond.min_dist.delivery100
 complete_conditions[]: cond.deliv_diff.selected
 complete_fadeout_delay: 5
 max_complete_count: 1
 for_bus: false
 for_car: false
 introductory: true
}
}"#;

    fn rig() -> (HintSet, Evaluator) {
        (HintSet::new(&parse(HINTS)), Evaluator::new(&parse(CONDS)))
    }

    /// R27/R28/R31: Volvo VNR Electric (engine_ele.without): engine hint with a job and the engine off; completes when the engine runs.
    #[test]
    fn engine_hint_shows_then_completes_once() {
        let (mut h, mut ev) = rig();
        let mut c = Ctx { engine_without_electrics: true, job: JobKind::Truck, ..Default::default() };
        h.tick(&mut ev, &c);
        assert_eq!(h.active(), Some("hint.engine.a"));
        c.on.push("engine".into());
        c.now = 3.0;
        h.tick(&mut ev, &c);
        assert_eq!(h.active(), None);
        let s = &h.states["hint.engine.a"];
        assert_eq!((s.state, s.show_count, s.complete_count), (2, 1, 1));
        c.on.clear();
        c.now = 100.0;
        h.tick(&mut ev, &c);
        assert_eq!(h.active(), None, "max_show_count 1: never again");
    }

    /// R27/R31: Kenworth T680 (needs ignition): ignition hint, completes when the electrics are on; the engine hint never shows.
    #[test]
    fn ignition_hint_for_trucks_that_need_it() {
        let (mut h, mut ev) = rig();
        let mut c = Ctx { engine_without_electrics: false, job: JobKind::Truck, ..Default::default() };
        h.tick(&mut ev, &c);
        assert_eq!(h.active(), Some("hint.ignition.a"));
        c.on.push("engine_electricity".into());
        c.now = 2.0;
        h.tick(&mut ev, &c);
        assert_eq!(h.states["hint.ignition.a"].complete_count, 1);
        assert_eq!(h.states["hint.engine.a"].show_count, 0);
    }

    /// No job: no hint. `g_show_tutorial_hints` 0: no hint (hud-driving 1.1).
    #[test]
    fn no_job_or_disabled_shows_nothing() {
        let (mut h, mut ev) = rig();
        let mut c = Ctx { engine_without_electrics: true, ..Default::default() };
        h.tick(&mut ev, &c);
        assert_eq!(h.active(), None);
        c.job = JobKind::Truck;
        h.enabled = false;
        h.tick(&mut ev, &c);
        assert_eq!(h.active(), None);
    }

    /// R28: engine.b needs a quick job within 15 s and the engine off for 10 s; cancels after cancel_timeout 20 s.
    #[test]
    fn engine_b_waits_ten_seconds_and_cancels_after_twenty() {
        let (mut h, mut ev) = rig();
        h.states.get_mut("hint.engine.a").unwrap().show_count = 1;
        let mut c = Ctx { engine_without_electrics: true, job: JobKind::Truck, ..Default::default() };
        for t in 0..10 {
            c.now = f64::from(t);
            c.quick_job_age = Some(f64::from(t));
            h.tick(&mut ev, &c);
            assert_eq!(h.active(), None, "t={t}");
        }
        c.now = 10.0;
        c.quick_job_age = Some(10.0);
        h.tick(&mut ev, &c);
        assert_eq!(h.active(), Some("hint.engine.b"));
        c.now = 29.9;
        h.tick(&mut ev, &c);
        assert_eq!(h.active(), Some("hint.engine.b"));
        c.now = 30.0;
        h.tick(&mut ev, &c);
        assert_eq!(h.active(), None);
        assert_eq!(h.states["hint.engine.b"].cancel_count, 1);
    }

    /// R30: depot delivery hint: no difficulty chosen + within 50 m; cancelled beyond 100 m; completes on a choice; not for bus or car jobs.
    #[test]
    fn depot_delivery_hint_rules() {
        let (mut h, mut ev) = rig();
        for d in h.defs.iter().map(|d| d.name.clone()).collect::<Vec<_>>() {
            if d != "hint.depot_deliv.a" {
                h.states.get_mut(&d).unwrap().show_count = 99;
                h.states.get_mut(&d).unwrap().complete_count = 99;
            }
        }
        let mut c = Ctx { job: JobKind::Bus, dist_delivery: Some(30.0), ..Default::default() };
        h.tick(&mut ev, &c);
        assert_eq!(h.active(), None, "bus job");
        c.job = JobKind::Truck;
        c.dist_delivery = Some(60.0);
        h.tick(&mut ev, &c);
        assert_eq!(h.active(), None, "beyond 50 m");
        c.dist_delivery = Some(49.0);
        h.tick(&mut ev, &c);
        assert_eq!(h.active(), Some("hint.depot_deliv.a"));
        c.dist_delivery = Some(100.5);
        c.now = 1.0;
        h.tick(&mut ev, &c);
        assert_eq!(h.active(), None, "beyond 100 m cancels");
        assert_eq!(h.states["hint.depot_deliv.a"].cancel_count, 1);
        c.dist_delivery = Some(10.0);
        c.now = 2.0;
        h.tick(&mut ev, &c);
        assert_eq!(h.active(), Some("hint.depot_deliv.a"));
        c.delivery_difficulty_selected = true;
        c.now = 3.0;
        h.tick(&mut ev, &c);
        assert_eq!(h.states["hint.depot_deliv.a"].complete_count, 1);
    }

    /// Text keys (R27): hint.ignition.a -> hint_ignition_title / hint_ignition_text.
    #[test]
    fn text_keys_follow_the_name() {
        let (h, _) = rig();
        let d = h.defs.iter().find(|d| d.name == "hint.ignition.a").unwrap();
        assert_eq!(d.text_keys(), Some(("hint_ignition_title".into(), "hint_ignition_text".into())));
        assert_eq!((d.max_show, d.introductory), (Some(1), true));
    }

    /// Save layout (measured profile files): round trip keeps counts and state 2.
    #[test]
    fn state_file_round_trips() {
        let (mut h, mut ev) = rig();
        let mut c = Ctx { engine_without_electrics: true, job: JobKind::Truck, ..Default::default() };
        h.tick(&mut ev, &c);
        c.on.push("engine".into());
        c.now = 5.0;
        h.tick(&mut ev, &c);
        let text = h.to_sii();
        assert!(text.contains(" data: 4\n") && text.contains("hint_save.engine.a"));
        let (mut h2, _) = rig();
        h2.load_sii(&text);
        assert_eq!(h2.states["hint.engine.a"].complete_count, 1);
        assert_eq!(h2.states["hint.engine.a"].state, 2);
        assert_eq!(h2.states["hint.ignition.a"], HintState::default());
    }

    /// D-36 / R35: minimal_level 2: level 0 (new career) not armed; level 2 armed with the minutes to the deadline.
    #[test]
    fn detour_timer_arming() {
        let t = "SiiNunit\n{\njourney_events_detour_data : .master {\n min_game_time_delay: 2400\n max_game_time_delay: 4800\n minimal_level: 2\n disabled_items[]: 0x3C4D857C10C1000A\n}\n}";
        let d = DetourData::from_unit(&parse(t)[0]);
        assert_eq!((d.min_game_time_delay, d.max_game_time_delay, d.disabled_items.len()), (2400, 4800, 1));
        assert_eq!(d.arm(0, 300), None);
        assert_eq!(d.arm(1, 300), None);
        assert_eq!(d.arm(2, 300), Some(300));
        assert_eq!(d.arm(7, 90), Some(90));
    }

    /// R42 + item 15: trailers_unlock_level 5: level 4 locked, 5 open; game intro cutscene name.
    #[test]
    fn special_event_fields() {
        let t = "SiiNunit\n{\nspecial_event_data: .se_data\n{\n jobs_before_first_loan: 2\n jobs_before_company_invitation: 2\n level_for_credit_raise[]: 0\n credit_limit[]: 130000\n level_for_credit_raise[]: 3\n credit_limit[]: 500000\n first_dealer_unlock_delay: 180\n cutscene_game_intro: \"game_intro\"\n cutscene_garage_intro: \"garage_intro\"\n first_job_preferred_radius: 0\n trailers_unlock_level: 5\n}\n}";
        let s = SpecialEvent::from_unit(&parse(t)[0]);
        assert_eq!(s.credit_raises, vec![(0, 130000), (3, 500000)]);
        assert_eq!((s.cutscene_game_intro.as_str(), s.cutscene_garage_intro.as_str()), ("game_intro", "garage_intro"));
        assert!(s.trailers_locked(0) && s.trailers_locked(4) && !s.trailers_locked(5));
    }

    /// The install's real files: counts from the gap list (58 hints, 172 conditions), spec numbers, every hint's conditions exist.
    #[test]
    fn install_data_matches_the_spec() {
        let game = std::env::var("OTS_GAME").unwrap_or_else(|_| "F:/Steam/steamapps/common/American Truck Simulator".into());
        let Ok(vfs) = wts_formats::vfs::Vfs::open(std::path::Path::new(&game)) else { return };
        let d = Data::load(&vfs);
        if d.hints.is_empty() {
            return;
        }
        let ev = Evaluator::new(&d.conditions);
        let h = HintSet::new(&d.hints);
        assert_eq!(h.defs.len(), 58);
        assert!(ev.len() >= 172, "{} conditions", ev.len()); // the gap list counts 172; the file holds 173 `hcd::` units
        for def in &h.defs {
            for c in def.start.iter().chain(&def.cancel).chain(&def.dismiss).chain(&def.complete).chain(&def.cooldown) {
                assert!(ev.conds.contains_key(c), "{} uses missing {c}", def.name);
            }
        }
        let a = h.defs.iter().find(|x| x.name == "hint.engine.a").unwrap();
        assert_eq!((a.max_show, a.introductory, a.start.len()), (Some(1), true, 3));
        let b = h.defs.iter().find(|x| x.name == "hint.engine.b").unwrap();
        assert_eq!((b.cancel_timeout, b.max_complete, b.start_state_transition), (20.0, Some(1), true));
        assert_eq!(d.detour.as_ref().map(|x| x.minimal_level), Some(2));
        let s = d.special.unwrap();
        assert_eq!((s.trailers_unlock_level, s.cutscene_game_intro.as_str(), s.first_job_preferred_radius), (5, "game_intro", 0.0));
        assert!(ev.supported("cond.part.engine_off") && ev.supported("cond.job.on_any"));
    }
}
