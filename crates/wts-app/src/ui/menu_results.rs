//! The delivery results screen, "JOB COMPLETED" (`/ui/delivery.sii`, spec `first-job.md` 4). The layout, looks
//! and fixed texts come from the game's script; the reward table rows, the medal, the totals and the level bar
//! are filled from [`wts_economy`]'s [`DeliveryResult`]. [`rows`] and [`bar_fraction`] are the numbers (tested);
//! [`Results`] draws them. Continue is the caller's: it adds the XP and unlocks Quick Jobs
//! (`Economy` and `Access::results_closed`), the screen only reports the press.

#![allow(dead_code)] // menus part 2 wires it into front_end.rs

use wts_economy::delivery::{opens_skills, Delivered, DeliveryResult};
use wts_economy::{level, results, EconomyDefs, Skills};
use wts_formats::vfs::Vfs;
use wts_render::Renderer;
use wts_render::overlay::Overlay;

use super::Assets;
use super::screen::{Fit, Locale, Screen, Templates};

// Item ids of the script (`delivery.sii`).
const JOB_TEXT: i32 = 50;
const DISTANCE: i32 = 51;
const TIME: i32 = 52;
const FUEL: i32 = 53;
const ONLINE_JOBS: i32 = 55;
const MEDAL_TEXT: i32 = 110;
const LEVEL_LOW: i32 = 405;
const LEVEL_HIGH: i32 = 410;
const BAR_FULL: i32 = 415;
const BAR_UP: i32 = 416;
const BAR_TEXT: i32 = 420;
const NAME_LOW: i32 = 425;
const NAME_HIGH: i32 = 426;
const TOTAL_MONEY: i32 = 230;
const TOTAL_XP: i32 = 231;
/// Buttons the script's button row makes (`id_list` 1010; the row is not loaded by `Screen`).
pub const OFFERS: i32 = 1010;
pub const CONTINUE: i32 = 1011;
/// First id of the reward table texts: `ROW_ID + row * 10 + column`.
const ROW_ID: i32 = 9100;

// The reward table (`ui::table_row_list_common` id 210): rows from y 493, 30 high, 2 apart; the columns follow
// `col_widths` "0|223|250|154|154|0" with 3 between them, from x 321.
const ROW_TOP: f32 = 493.0;
const ROW_PITCH: f32 = 32.0;
const ROW_HEIGHT: f32 = 30.0;
const COLS: [[f32; 2]; 4] = [[324.0, 547.0], [550.0, 800.0], [803.0, 957.0], [960.0, 1114.0]];
/// The level bar's span (`level.bar` id 415).
const BAR: [f32; 2] = [458.0, 982.0];

/// One row of the reward table: label key, sub-label, money and XP cells (0 is an empty cell).
#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    pub label: &'static str,
    pub sub: String,
    pub money: i64,
    pub xp: i64,
}

/// What the screen shows about the finished job.
pub struct View<'a> {
    pub defs: &'a EconomyDefs,
    pub delivered: &'a Delivered,
    pub result: &'a DeliveryResult,
    /// The player's level and XP before the job (the screen keeps the level it was built with, 4.3).
    pub level: u32,
    pub xp: u64,
    pub cargo: &'a str,
    pub origin: &'a str,
    pub destination: &'a str,
    /// "12.4 mi" and "3.1 gal": already in the player's units.
    pub distance: String,
    pub fuel: String,
    pub minutes_taken: u32,
    /// The deadline was missed: medal `delivery0` and title `late_t` instead of the damage band.
    pub late: bool,
    pub level_name: &'a str,
    pub next_level_name: &'a str,
    /// The skill ranks, shown in the sub-labels of the skill rows.
    pub skills: Skills,
}

/// The reward rows in the order of `economy-complete.md` C 3, only the ones that are shown. Money cells come
/// from the pay parts, XP cells from the XP parts; damage and late are deductions (negative).
pub fn rows(v: &View) -> Vec<Row> {
    let (p, x) = (&v.result.parts, &v.result.xp);
    let sub = |key: &str, n: u32| format!("{key} {n}");
    let s = &v.delivered;
    let mut out = vec![Row { label: "base_reward", sub: v.distance.clone(), money: p.fixed + p.base, xp: x.base }];
    if p.level > 0 {
        out.push(Row { label: "level_bonus", sub: sub("@@profile_level@@", v.level), money: p.level, xp: 0 });
    }
    if x.adr > 0 {
        out.push(Row { label: "adr_bonus", sub: sub("@@adr_class@@", s.job.cargo.adr_class), money: 0, xp: x.adr });
    }
    let k = &v.skills;
    let skill_rows = [("long_dist_bonus", k.long_distance, p.long_distance, x.long_distance), ("heavy_bonus", k.valuable, p.valuable, x.valuable), ("fragile_bonus", k.fragile, p.fragile, x.fragile), ("urgent_bonus", k.urgent, p.urgent, x.urgent)];
    for (label, rank, money, xp) in skill_rows {
        if money > 0 || xp > 0 {
            out.push(Row { label, sub: sub("@@skill_level@@", rank), money, xp });
        }
    }
    if x.parking > 0 {
        out.push(Row { label: "park_bonus", sub: String::new(), money: 0, xp: x.parking });
    }
    if v.result.damage_deduction != 0 || x.damage != 0 {
        out.push(Row { label: "damage_penalty", sub: format!("{:.1} %", s.cargo_damage_pct), money: -v.result.damage_deduction, xp: -x.damage });
    }
    if v.result.late {
        out.push(Row { label: "late_penalty", sub: time_text("@@hours_short@@", "@@minutes_short@@", s.minutes_late.max(0.0) as u32), money: -v.result.late_deduction, xp: -x.late });
    }
    out
}

/// How full the level bar is: XP into the level over the level's cost, 0 to 1 (4.1 level bar "x/y XP").
pub fn bar_fraction(level_xp: &[u32], level: u32, xp: u64) -> (f32, u64, u64) {
    let start = level::xp_for(level_xp, level);
    let cost = level::xp_for(level_xp, level + 1) - start;
    let into = xp.saturating_sub(start);
    ((into as f32 / cost.max(1) as f32).clamp(0.0, 1.0), into, cost)
}

/// `1,234` style grouping.
pub fn grouped(n: i64) -> String {
    let digits = n.unsigned_abs().to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    if n < 0 { format!("-{out}") } else { out }
}

/// A money cell: "$494", "-$40"; empty for 0.
pub fn money_cell(n: i64) -> String {
    match n {
        0 => String::new(),
        n if n < 0 => format!("-${}", grouped(-n)),
        n => format!("${}", grouped(n)),
    }
}

/// A row's money cell. The late row shows its deduction even when it is 0 (C 3 row 10).
pub fn row_money(row: &Row) -> String {
    if row.money == 0 && row.label == "late_penalty" { "$0".into() } else { money_cell(row.money) }
}

/// An XP cell: "48 XP", "-62 XP"; empty for 0.
pub fn xp_cell(n: i64, xp_word: &str) -> String {
    if n == 0 { String::new() } else { format!("{} {xp_word}", grouped(n)) }
}

/// "10 h 45 min" from the locale's short suffixes.
pub fn time_text(hours: &str, minutes: &str, total_min: u32) -> String {
    // firstjob-complete E R7: the hours only when not 0; en-US "1 h 5 min", no periods (measured).
    if total_min < 60 { format!("{total_min} {minutes}") } else { format!("{} {hours} {} {minutes}", total_min / 60, total_min % 60) }
}

/// Where Continue goes (`economy-complete.md` C 2.7 steps 7 and 8). The caller adds the XP first.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Next {
    Desktop,
    Skills,
    /// The first delivery: Company Branding, then the HQ intro and the garage menu (first-job.md round 8).
    Branding,
}

/// The one hook for Continue's route. `start` is the start router's answer for the profile as Continue leaves
/// it (flags bit 3 set): the first delivery's route takes over before the skills screen. `ranks` is the sum of
/// the applied skill ranks, `max_ranks` the sum of their max ranks.
pub fn next_screen(level_before: u32, level_after: u32, ranks: u32, max_ranks: u32, start: wts_economy::newgame::Start) -> Next {
    use wts_economy::newgame::Start;
    if start == Start::CompanyBranding {
        Next::Branding
    } else if opens_skills(level_before, level_after, ranks, max_ranks) {
        Next::Skills
    } else {
        Next::Desktop
    }
}

/// The press the screen reports.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Continue,
    /// "Current company job offers".
    Offers,
}

pub struct Results {
    assets: Assets,
    screen: Screen,
}

impl Results {
    pub fn new(vfs: &Vfs, o: &mut Overlay, r: &mut Renderer, v: &View) -> anyhow::Result<Results> {
        let mut assets = Assets::new(vfs)?;
        super::screen::fix_text_templates(vfs, &mut assets);
        let (locale, templates) = (Locale::load(vfs), Templates::load(vfs));
        let mut screen = Screen::load(vfs, "/ui/delivery.sii", &mut assets, &locale, &templates, o, r)?;
        let xp_word = locale.get("xp").unwrap_or("XP").to_string();
        let (h, m) = (locale.get("hours_short").unwrap_or("h").to_string(), locale.get("minutes_short").unwrap_or("min").to_string());

        let line = locale.get("job_done_desc").unwrap_or("$CARGO$ delivered from $ORIGIN$ to $DESTINATION$.").replace("$CARGO$", v.cargo).replace("$ORIGIN$", v.origin).replace("$DESTINATION$", v.destination);
        screen.set_label(JOB_TEXT, &line);
        screen.set_label(DISTANCE, &v.distance);
        screen.set_label(TIME, &time_text(&h, &m, v.minutes_taken));
        screen.set_label(FUEL, &v.fuel);
        screen.show(ONLINE_JOBS, false); // World of Trucks contracts: online jobs only
        screen.show_under("_nameless._.online.job.count", false);

        let (medal, title) = if v.late {
            ("delivery0".to_string(), locale.get("late_t").unwrap_or("LATE").to_string())
        } else {
            let i = v.result.reward;
            (v.defs.reward_medal.get(i).cloned().unwrap_or_else(|| "delivery2".into()), locale.expand(v.defs.reward_title.get(i).map(String::as_str).unwrap_or("")))
        };
        screen.set_value(vfs, &mut assets, o, r, MEDAL_TEXT, &[&medal, &title]);

        let table = rows(v);
        let ids = Layout::ids();
        for (n, row) in table.iter().enumerate() {
            let (top, bottom) = (ROW_TOP - n as f32 * ROW_PITCH, ROW_TOP - n as f32 * ROW_PITCH - ROW_HEIGHT);
            let label = locale.get(row.label).unwrap_or(row.label).to_string();
            let cells: [(String, &str); 4] =
                [(label, "txt.normal.left"), (locale.expand(&row.sub), "txt.normal.left"), (row_money(row), "txt.normal.center"), (xp_cell(row.xp, &xp_word), "txt.normal.center")];
            for (c, (text, look)) in cells.iter().enumerate() {
                if !text.is_empty() {
                    screen.add_text(vfs, &mut assets, &locale, o, r, ids.row + n as i32 * 10 + c as i32, look, &[text], [COLS[c][0], COLS[c][1], top, bottom], 6);
                }
            }
        }
        let green = "<color value=@@clr_green@@>";
        screen.set_value(vfs, &mut assets, o, r, TOTAL_MONEY, &[&format!("{green}{}", money_cell(v.result.payout.max(0)))]);
        let gained = v.result.xp.gained();
        let xp_color = if gained < 0 { "<color value=@@clr_red@@>" } else { green };
        screen.set_value(vfs, &mut assets, o, r, TOTAL_XP, &[&format!("{xp_color}{}{}", if gained <= 0 { "" } else { "+ " }, if gained == 0 { format!("0 {xp_word}") } else { xp_cell(gained, &xp_word) })]); // E 4.1 measured "0 XP"

        let level_word = locale.get("profile_level").unwrap_or("Level").to_string();
        // firstjob-complete E 3 (measured: "Level 1", 200 / 700 XP, right "Level 2"), economy-complete C 2.5: the bar shows the
        // level L of XP + X, from the first XP of L to the first XP of L + 1; the text is the XP after the job over that end.
        let bar = results::level_bar(&v.defs.level_xp, v.xp, v.result.xp.gained());
        screen.set_value(vfs, &mut assets, o, r, LEVEL_LOW, &[&format!("{level_word} <color value=@@clr_white@@>{}", bar.level)]);
        screen.set_value(vfs, &mut assets, o, r, LEVEL_HIGH, &[&format!("{level_word} <color value=@@clr_white@@>{}", bar.level + 1)]);
        screen.set_args(NAME_LOW, &[v.level_name]);
        screen.set_args(NAME_HIGH, &[v.next_level_name]);
        let span = (bar.to - bar.from).max(1) as f32;
        let at = |x: u64| (x.saturating_sub(bar.from) as f32 / span).clamp(0.0, 1.0);
        let (frac, frac_after) = (at(bar.earned_from), at(bar.earned_to));
        screen.set_args(BAR_TEXT, &[&format!("{}/{} {xp_word}", grouped(bar.earned_to as i64), grouped(bar.to as i64))]);
        // The blue bar (id 416) is the XP this job adds on top of the full bar's colour: it spans the level's
        // progress after the job; the 415 bar underneath is the empty-track colour.
        if let Some(i) = screen.item_mut(BAR_UP) {
            i.coords[1] = BAR[0] + (BAR[1] - BAR[0]) * frac_after;
        }
        if let Some(i) = screen.item_mut(BAR_FULL) {
            i.coords[1] = BAR[0] + (BAR[1] - BAR[0]) * frac;
        }

        screen.add_button(vfs, &mut assets, &locale, &templates, o, r, OFFERS, "btn.normal", "@@view_current_spedition_offer@@", [443.0, 783.0, 90.0, 60.0], 3);
        screen.add_button(vfs, &mut assets, &locale, &templates, o, r, CONTINUE, "btn.normal", "@@continue@@", [788.0, 948.0, 90.0, 60.0], 3);
        Ok(Results { assets, screen })
    }

    /// Draws the screen over a dimmed picture; `selected` is the button under the pointer.
    /// The first delivery (bit 3 still clear): the second button "view_current_spedition_offer" stays hidden
    /// (firstjob-complete E R17).
    pub fn hide_offers(&mut self) {
        self.screen.show(OFFERS, false);
    }

    pub fn draw(&self, o: &mut Overlay, window: (u32, u32), selected: Option<Action>) {
        let (w, h) = (window.0 as f32, window.1 as f32);
        o.rect(0.0, 0.0, w, h, [0, 0, 0, 150]);
        let fit = Fit::new((w, h));
        let id = selected.map(|a| match a {
            Action::Continue => CONTINUE,
            Action::Offers => OFFERS,
        });
        self.screen.draw(o, &self.assets, fit, id, None);
    }

    /// Escape on the results screen (desktop-jobs-complete.md R16, 2.7): it presses Continue.
    pub fn escape_action() -> Action {
        match super::desktop_rules::results_escape() {
            super::desktop_rules::ResultsAction::Continue => Action::Continue,
        }
    }

    /// The button under a window point.
    pub fn action_at(&self, window: (u32, u32), p: [f32; 2]) -> Option<Action> {
        let fit = Fit::new((window.0 as f32, window.1 as f32));
        match self.screen.hit(fit.design(p))? {
            CONTINUE => Some(Action::Continue),
            OFFERS => Some(Action::Offers),
            _ => None,
        }
    }
}

struct Layout {
    row: i32,
}

impl Layout {
    fn ids() -> Layout {
        Layout { row: ROW_ID }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    /// Round numbers of our own, not the game's.
    fn defs() -> EconomyDefs {
        EconomyDefs {
            fixed_revenue: 600.0,
            revenue_coef_per_km: 0.9,
            reward_bonus_level: 0.01,
            late_delivery_max_overtime: vec![2880.0, 720.0, 240.0],
            cargo_damage_cost: 5.0,
            cargo_damage_cost_factor: 0.04,
            exp_cargo_delivery: 1.0,
            exp_park_bonus: [15.0, 40.0, 90.0],
            exp_damaged_cargo: 5.0,
            exp_damaged_cargo_factor: 0.04,
            reward_damage_level: vec![0.5, 2.0, 5.0],
            level_xp: vec![200, 500, 700],
            ..Default::default()
        }
    }
    use wts_economy::delivery::{deliver, Parked};
    use wts_economy::pay::{CargoPay, JobInputs, JobKind, Skills};

    fn view<'a>(d: &'a EconomyDefs, de: &'a Delivered, r: &'a DeliveryResult) -> View<'a> {
        View { defs: d, delivered: de, result: r, level: 0, xp: 0, cargo: "Stones", origin: "A", destination: "B", distance: "12 mi".into(), fuel: "3 gal".into(), minutes_taken: 645, late: false, level_name: "", next_level_name: "", skills: Skills::default() }
    }

    fn first_job() -> Delivered {
        Delivered {
            job: JobInputs { kind: JobKind::FreightMarket, units: 7, distance_km: 41, urgency: 0, ferry_price: 0, cargo: CargoPay { unit_reward_per_km: 1.0, ..Default::default() } },
            distance_xp_km: 41.0,
            minutes_late: 0.0,
            cargo_damage_pct: 0.0,
            parked: None,
            double_trailer: false,
            parked_at_load: false,
        }
    }

    /// Spec 4.2, expected first job: the skip choice shows the base row only.
    /// firstjob-complete E2, E 2.5.
    #[test]
    fn skipped_parking_shows_the_base_row_only() {
        let d = defs();
        let de = first_job();
        let r = deliver(&d, &de, 0, &Skills::default());
        let t = rows(&view(&d, &de, &r));
        assert_eq!(t.len(), 1);
        assert_eq!(t[0].label, "base_reward");
        assert_eq!((t[0].money, t[0].xp), (r.parts.fixed + r.parts.base, r.xp.base));
        assert_eq!(t[0].xp, 41);
    }

    /// Parked by hand on the medium spot: the maneuvering row adds its XP (spec 4.2, 4.3 note).
    /// firstjob-complete E2, E 2.5.
    #[test]
    fn parking_adds_its_row_after_the_base() {
        let d = defs();
        let mut de = first_job();
        de.parked = Some(Parked::Medium);
        let r = deliver(&d, &de, 0, &Skills::default());
        let t = rows(&view(&d, &de, &r));
        assert_eq!(t.iter().map(|r| r.label).collect::<Vec<_>>(), ["base_reward", "park_bonus"]);
        assert_eq!(t[1].xp, 40);
        assert_eq!(r.xp.gained(), 41 + 40);
    }

    /// firstjob-complete E 2.4, E 2.5.
    #[test]
    fn damage_and_late_rows_are_negative_and_come_last() {
        let d = defs();
        let mut de = first_job();
        de.cargo_damage_pct = 2.5;
        de.minutes_late = 120.0;
        de.job.urgency = 1;
        let r = deliver(&d, &de, 0, &Skills::default());
        let t = rows(&view(&d, &de, &r));
        let labels: Vec<_> = t.iter().map(|r| r.label).collect();
        assert_eq!(labels, ["base_reward", "damage_penalty", "late_penalty"]);
        assert!(t[1].money < 0 && t[2].money < 0);
        assert_eq!(t[1].sub, "2.5 %");
        // the table adds up to the payout
        assert_eq!(t.iter().map(|r| r.money).sum::<i64>(), r.payout);
    }

    /// firstjob-complete E R14 rows 1 and 7, E 4.3: the base row's sub-label is the driven distance, the late row's the time over
    /// (1401 min = "23 h 21 min", measured); the XP total shows "0 XP" at zero (E 4.1) and the bar counts XP + X (E 3: 199 + 1 = 200 / 700).
    #[test]
    fn e_r14_sub_labels_and_the_bar_after_the_job() {
        let d = defs();
        let mut de = first_job();
        de.minutes_late = 1401.0;
        let r = deliver(&d, &de, 0, &Skills::default());
        let t = rows(&view(&d, &de, &r));
        assert_eq!(t[0].sub, "12 mi");
        assert_eq!(t[1].sub, "23 @@hours_short@@ 21 @@minutes_short@@");
        let bar = results::level_bar(&d.level_xp, 199, 1);
        assert_eq!((bar.level, bar.earned_to, bar.to), (1, 200, 700));
        assert_eq!(results::level_bar(&d.level_xp, 0, 0).to, 200);
    }

    /// first-job.md 4.2 worked example: the Bakersfield first job (stones, 7 units, 0.75 per km, 41 km planned,
    /// 47.3 km driven), parked by hand on the medium spot: Base reward $494 / 48 XP, maneuvering 40 XP,
    /// Total $494 / 88 XP. The numbers are the spec's own inputs; the defs are ours with the same values.
    fn worked_defs() -> EconomyDefs {
        EconomyDefs { minimal_driver_salary: 350.0, driver_revenue_coef_per_km: 0.67, exp_park_bonus: [15.0, 40.0, 90.0], ..defs() }
    }

    fn bakersfield() -> Delivered {
        Delivered {
            job: JobInputs { kind: JobKind::Quick, units: 7, distance_km: 41, urgency: 0, ferry_price: 0, cargo: CargoPay { unit_reward_per_km: 0.75, ..Default::default() } },
            distance_xp_km: 47.3,
            minutes_late: 0.0,
            cargo_damage_pct: 0.0,
            parked: Some(Parked::Medium),
            double_trailer: false,
            parked_at_load: false,
        }
    }

    /// first-job.md round 8 (check 11-2, measured in the game): a first job with parking skipped. Base reward
    /// 1,093 yd +$647 +1 XP; damage penalty 2.7 % -$83 -13 XP; Total $564 and 0 XP (gained XP clamps at 0).
    /// 647 = 350 + 297: the pay of a 1,093 yd (1 km driven) job with our own defs reaching it.
    /// firstjob-complete E2, E 2.4, E 4.2.
    #[test]
    fn measured_first_job_shows_base_and_damage_rows_and_no_level_row() {
        let d = EconomyDefs { fixed_revenue: 350.0, revenue_coef_per_km: 1.0, ..defs() };
        let mut de = first_job();
        de.job.units = 1;
        de.job.distance_km = 297;
        de.job.cargo.unit_reward_per_km = 1.0;
        de.distance_xp_km = 1.0;
        de.cargo_damage_pct = 2.7;
        // A first job is delivered at level 0, so there is no Proficiency bonus part.
        let r = deliver(&d, &de, 0, &Skills::default());
        let t = rows(&view(&d, &de, &r));
        assert_eq!(t.iter().map(|r| r.label).collect::<Vec<_>>(), ["base_reward", "damage_penalty"]);
        assert_eq!((t[0].money, t[0].xp), (647, 1));
        assert_eq!((t[1].money, t[1].xp), (-83, -13));
        assert_eq!((r.payout, r.xp.gained()), (564, 0));
    }

    #[test]
    fn bakersfield_hand_parked_is_494_dollars_and_88_xp() {
        let d = worked_defs();
        let de = bakersfield();
        let r = deliver(&d, &de, 0, &Skills::default());
        let t = rows(&view(&d, &de, &r));
        assert_eq!(t.iter().map(|r| r.label).collect::<Vec<_>>(), ["base_reward", "park_bonus"]);
        assert_eq!((t[0].money, t[0].xp), (494, 48));
        assert_eq!((t[1].money, t[1].xp), (0, 40));
        assert_eq!((r.payout, r.xp.gained()), (494, 88));
    }

    /// The same job with 1.2 % damage and 30 game minutes late: damage $30 / 10 XP, late $5 / 0 XP, Total $459 / 78 XP.
    /// firstjob-complete E 4.3.
    #[test]
    fn bakersfield_damaged_and_late_is_459_dollars_and_78_xp() {
        let d = worked_defs();
        let mut de = bakersfield();
        de.cargo_damage_pct = 1.2;
        de.minutes_late = 30.0;
        let r = deliver(&d, &de, 0, &Skills::default());
        let t = rows(&view(&d, &de, &r));
        let (dmg, late) = (t.iter().find(|r| r.label == "damage_penalty").unwrap(), t.iter().find(|r| r.label == "late_penalty").unwrap());
        assert_eq!((dmg.money, dmg.xp), (-30, -10));
        assert_eq!((late.money, late.xp), (-5, 0));
        assert_eq!((r.payout, r.xp.gained()), (459, 78));
    }

    #[test]
    fn the_bar_counts_xp_into_the_level() {
        assert_eq!(bar_fraction(&[200, 500], 0, 88), (0.44, 88, 200));
        assert_eq!(bar_fraction(&[200, 500], 1, 250).1, 50);
    }

    /// C 3 row 2: the Proficiency bonus row follows the base row at level 1 or more, and is absent at level 0.
    #[test]
    fn c3_the_proficiency_bonus_row_shows_when_the_level_part_is_above_zero() {
        let d = defs();
        let mut de = first_job();
        de.job.distance_km = 400;
        let r = deliver(&d, &de, 3, &Skills::default());
        let v = View { level: 3, ..view(&d, &de, &r) };
        let t = rows(&v);
        assert_eq!(t.iter().map(|r| r.label).collect::<Vec<_>>(), ["base_reward", "level_bonus"]);
        assert!(r.parts.level > 0);
        assert_eq!((t[1].money, t[1].xp, t[1].sub.as_str()), (r.parts.level, 0, "@@profile_level@@ 3"));
        assert_eq!(t.iter().map(|r| r.money).sum::<i64>(), r.payout);
        let r = deliver(&d, &de, 0, &Skills::default());
        assert_eq!(rows(&view(&d, &de, &r)).len(), 1);
    }

    /// C 3 row 10: past the deadline the late row shows even when it takes $0; on time it does not.
    #[test]
    fn c3_the_late_row_shows_even_at_zero_dollars() {
        let d = defs();
        let mut de = first_job();
        de.minutes_late = 0.1;
        let r = deliver(&d, &de, 0, &Skills::default());
        assert_eq!(r.late_deduction, 0);
        let t = rows(&view(&d, &de, &r));
        let late = t.iter().find(|r| r.label == "late_penalty").expect("a late row");
        assert_eq!(row_money(late), "$0");
        de.minutes_late = 0.0;
        let r = deliver(&d, &de, 0, &Skills::default());
        assert!(rows(&view(&d, &de, &r)).iter().all(|r| r.label != "late_penalty"));
    }

    /// C 2.7 step 8: the skills screen opens when the level changed and not every skill is at its max rank.
    /// firstjob-complete E19, E 2.8, E29, E31.
    /// firstjob-complete E 2.7.
    #[test]
    fn c2_continue_opens_the_skills_screen_on_a_level_change_unless_all_are_maxed() {
        use wts_economy::newgame::Start;
        assert_eq!(next_screen(0, 0, 0, 36, Start::Enter), Next::Desktop);
        assert_eq!(next_screen(0, 1, 0, 36, Start::Enter), Next::Skills);
        assert_eq!(next_screen(40, 41, 36, 36, Start::Enter), Next::Desktop);
    }

    /// C 2.7 step 7: the first delivery's route (Company Branding) takes over before the skills screen.
    /// firstjob-complete E19, E28, E 2.8.
    /// firstjob-complete E 2.7.
    #[test]
    fn c2_the_first_delivery_continues_to_company_branding() {
        use wts_economy::newgame::Start;
        assert_eq!(next_screen(0, 0, 0, 36, Start::CompanyBranding), Next::Branding);
        assert_eq!(next_screen(0, 1, 0, 36, Start::CompanyBranding), Next::Branding);
    }

    /// desktop-jobs-complete.md R16: Escape is Continue.
    #[test]
    fn r16_escape_is_continue() {
        assert_eq!(Results::escape_action(), Action::Continue);
    }

    #[test]
    fn cells_are_formatted_like_the_game() {
        assert_eq!(money_cell(494), "$494");
        assert_eq!(money_cell(-1234), "-$1,234");
        assert_eq!(money_cell(0), "");
        assert_eq!(xp_cell(88, "XP"), "88 XP");
        assert_eq!(time_text("h", "min", 645), "10 h 45 min");
        assert_eq!(time_text("h", "min", 65), "1 h 5 min");
        assert_eq!(time_text("h", "min", 7), "7 min");
    }
}
