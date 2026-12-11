//! Rules: economy-complete.md C 2, C 2.1, C 2.2, C 2.5, C 2.6, C 2.7, C 3, C 4, C 4.2, C 5, C03, C13, C14, C15, C16, C17, C19, C21, C22, C23, C25, C26, C27, C28, C36, C37, D26, D27, D28, E08, E09.
//! The results screen of a delivered truck job: inputs of the builder, header, rows, bookkeeping, the
//! `delivery_log` entry and what Continue does (spec `economy-complete.md` C 2 and E08). Money and XP come
//! from [`crate::delivery`]; nothing here draws.

use crate::defs::EconomyDefs;
use crate::delivery::DeliveryResult;
use crate::level;
use crate::pay::Skills;

// ---------------------------------------------------------------- C 2.2 timing

/// An online (World of Trucks) job changes the timing inputs (economy-complete.md C 2.2).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Online {
    /// A normal job.
    No,
    /// Online state 1: never late.
    State1,
    /// Online state 2: late with the online record's fraction (no clamp).
    State2 { late_fraction: f32 },
    /// Any other online state keeps the normal values.
    Other,
}

/// Late, minutes over, margin and the late fraction at the delivery moment (economy-complete.md C 2.2).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Timing {
    pub late: bool,
    /// Whole minutes past `time_upper_limit`; the XP late step runs when this is not 0.
    pub over: u32,
    /// `time_upper_limit - now`, signed (the log's `margin`).
    pub margin: i64,
    pub late_fraction: f32,
    /// `now - start_time` in minutes.
    pub time_taken: u32,
}

/// economy-complete.md C 2.2: `late` is `now > upper` (exactly at the deadline minute is on time); the fraction is
/// `clamp(over / late_delivery_max_overtime[urgency], 0, 1)` in float division, 0 when on time.
pub fn timing(d: &EconomyDefs, now: u32, upper: u32, start: u32, urgency: u32, online: Online) -> Timing {
    let over = now.saturating_sub(upper);
    let late = now > upper;
    let max = d.late_delivery_max_overtime.get(urgency as usize).copied().unwrap_or(0.0);
    let fraction = if late && max > 0.0 { (over as f32 / max).clamp(0.0, 1.0) } else { 0.0 };
    let normal = Timing { late, over, margin: upper as i64 - now as i64, late_fraction: fraction, time_taken: now.wrapping_sub(start) };
    match online {
        Online::State1 => Timing { late: false, over: 0, margin: 1, late_fraction: 0.0, ..normal },
        Online::State2 { late_fraction } => Timing { late: true, over: 10, margin: -1, late_fraction, ..normal },
        Online::No | Online::Other => normal,
    }
}

/// Delivery-log entry type token (economy-complete.md C 2.2 and C 5 #18).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EntryType {
    Cheat,
    Free,
    Quick,
    Company,
    OnlineCompany,
    SpecialOversize,
}

impl EntryType {
    pub fn token(self) -> &'static str {
        ["cheatd", "freerm", "quick", "compn", "on_compn", "spec_oversize"][self as usize]
    }
    /// `cached_jobs_count += 1` for types 2 to 5 (economy-complete.md C 5, C27).
    pub fn counts_cached(self) -> bool {
        self as usize >= 2
    }
}

/// Type from the job: special transport logs 5, an online job 4, a driven own truck 3, else 2 (C 2.2).
pub fn entry_type(own_truck: bool, online: bool, special: bool) -> EntryType {
    if special {
        EntryType::SpecialOversize
    } else if online {
        EntryType::OnlineCompany
    } else if own_truck {
        EntryType::Company
    } else {
        EntryType::Quick
    }
}

/// Delivery-log parameter 12 (economy-complete.md C 5, C28): 1 when the player has a job, does not drive an own
/// truck and the job is not online; 0 for a special-transport job.
pub fn log_flag_12(has_job: bool, own_truck: bool, online: bool, special: bool) -> u32 {
    (has_job && !own_truck && !online && !special) as u32
}

// ---------------------------------------------------------------- C 3 header, rows, labels

/// The medal and title of the header (economy-complete.md C 3, C13).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Header {
    pub medal: String,
    pub title: String,
    /// Index into `reward_color[]`.
    pub color: usize,
}

/// Index of the medal for a damage fraction (economy-complete.md C13, oracle table of 25 rows): the first
/// `reward_damage_level[i]` with `d * 100 < level` in f32, the last level when none, clamped to the medal count;
/// -1 when there are no medals.
pub fn medal_index(levels: &[f32], medals: usize, d: f32) -> i64 {
    if medals == 0 {
        return -1;
    }
    let dp = d * 100.0;
    let i = levels.iter().position(|&l| dp < l).unwrap_or(levels.len().saturating_sub(1));
    i.min(medals - 1) as i64
}

/// economy-complete.md C 3 header: late gives medal `delivery0`, title `late_t` and the last colour; otherwise the
/// first strictly greater damage level (`dp` after the 1 % forgiveness).
pub fn header(d: &EconomyDefs, late: bool, damage_pct: f32) -> Header {
    let last = d.reward_title.len().saturating_sub(1);
    if late {
        return Header { medal: "delivery0".into(), title: "late_t".into(), color: last };
    }
    let i = medal_index(&d.reward_damage_level, d.reward_title.len(), damage_pct / 100.0).max(0) as usize;
    Header { medal: d.reward_medal.get(i).cloned().unwrap_or_default(), title: d.reward_title.get(i).cloned().unwrap_or_default(), color: i }
}

/// One line of the results list; `None` means the cell is empty (economy-complete.md C 3, C15).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    pub key: &'static str,
    pub sub: String,
    pub money: Option<i64>,
    pub xp: Option<i64>,
}

/// What the rows read besides the result itself.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RowInputs {
    pub level: u32,
    pub adr_class: u32,
    pub skills: Skills,
    /// Damage percent after forgiveness.
    pub damage_pct: f32,
    /// Minutes over the deadline.
    pub over_min: u32,
    pub online: bool,
}

/// economy-complete.md C 3, the table: each row with its "shown when" rule. The base row always shows (P0 + P1
/// money, X0 XP); the late row shows its money even when 0.
pub fn rows(r: &DeliveryResult, i: &RowInputs) -> Vec<Row> {
    let (p, x) = (&r.parts, &r.xp);
    let nz = |v: i64| (v != 0).then_some(v);
    let pos = |v: i64| (v > 0).then_some(v);
    let rank = |n: u32| format!("Skill rank {n}");
    let mut out = vec![Row { key: "base_reward", sub: String::new(), money: Some(p.fixed + p.base), xp: Some(x.base) }];
    let mut push = |key, sub: String, money, xp, show: bool| {
        if show {
            out.push(Row { key, sub, money, xp });
        }
    };
    push("level_bonus", format!("Level {}", i.level), Some(p.level), None, p.level > 0);
    push("adr_bonus", format!("Hazard class {}", i.adr_class), None, Some(x.adr), x.adr != 0);
    push("long_dist_bonus", rank(i.skills.long_distance), pos(p.long_distance), nz(x.long_distance), p.long_distance > 0 || x.long_distance != 0);
    push("heavy_bonus", rank(i.skills.valuable), pos(p.valuable), nz(x.valuable), p.valuable > 0 || x.valuable != 0);
    push("fragile_bonus", rank(i.skills.fragile), pos(p.fragile), nz(x.fragile), p.fragile > 0 || x.fragile != 0);
    push("urgent_bonus", rank(i.skills.urgent), pos(p.urgent), nz(x.urgent), p.urgent > 0 || x.urgent != 0);
    push("park_bonus", String::new(), None, Some(x.parking), x.parking != 0);
    let (md, xd) = (r.damage_deduction, x.damage);
    push("damage_penalty", format!("{:.1} %", i.damage_pct), nz(-md), nz(-xd), md != 0 || xd != 0);
    let late_sub = if i.online { String::new() } else { time_hm(i.over_min) };
    push("late_penalty", late_sub, Some(-r.late_deduction), nz(-x.late), r.late);
    out
}

/// "H h M min" with the hours part only above 59 minutes, minutes unpadded (late row, economy-complete.md C 3).
fn time_hm(minutes: u32) -> String {
    if minutes > 59 { format!("{} h {} min", minutes / 60, minutes % 60) } else { format!("{minutes} min") }
}

/// Total row colour: below 0 red, 0 plain, above 0 green (economy-complete.md C 3, C16).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tint {
    Red,
    Plain,
    Green,
}

pub fn tint(v: i64) -> Tint {
    match v.cmp(&0) {
        std::cmp::Ordering::Less => Tint::Red,
        std::cmp::Ordering::Equal => Tint::Plain,
        std::cmp::Ordering::Greater => Tint::Green,
    }
}

/// Signed cell text: `+$647`, `-$83`, `+1 XP` (economy-complete.md C 3, C15). Zero is shown with a plus.
pub fn money_cell(v: i64) -> String {
    format!("{}${}", if v < 0 { "-" } else { "+" }, v.unsigned_abs())
}

pub fn xp_cell(v: i64) -> String {
    format!("{}{} XP", if v < 0 { "-" } else { "+" }, v.unsigned_abs())
}

/// Distance unit shown by the base row sub-label.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DistUnit {
    Metres,
    Km,
    Yards,
    Miles,
}

/// Base-reward sub-label (economy-complete.md C 3 row 1, C14): `trunc(km)` kilometres as metres below 1000 m else
/// km (`trunc(m * 0.001)`); imperial yards `trunc(m * 1.0936133)` below 1610 m, else miles
/// `trunc(m * 0.001 * 0.6213712)`.
pub fn distance_label(km: u32, imperial: bool) -> (u32, DistUnit) {
    let m = km as f32 * 1000.0;
    match (imperial, m < 1000.0, m < 1610.0) {
        (false, true, _) => (m as u32, DistUnit::Metres),
        (false, false, _) => ((m * 0.001) as u32, DistUnit::Km),
        (true, _, true) => ((m * 1.0936133) as u32, DistUnit::Yards),
        (true, _, false) => ((m * 0.001 * 0.6213712) as u32, DistUnit::Miles),
    }
}

/// "Time taken" stat line: `H h. M min.`, hours only when H > 0 (economy-complete.md C 3).
pub fn time_taken_text(minutes: u32) -> String {
    if minutes >= 60 { format!("{} h. {} min.", minutes / 60, minutes % 60) } else { format!("{minutes} min.") }
}

/// "Fuel consumed" in gallons: litres x 0.26417205 (US) or x 0.21996915 (imperial), whole and tenths, truncated
/// (economy-complete.md C 3). `None` when the value is below 0.1: the caller then shows the planned km x the
/// truck's per-km consumption instead (C-R6).
pub fn fuel_gallons(litres: f32, imperial_gallon: bool) -> Option<(u32, u32)> {
    let g = litres * if imperial_gallon { 0.219_969_15 } else { 0.264_172_05 };
    if g < 0.1 {
        return None;
    }
    let whole = g.trunc();
    Some((whole as u32, ((g - whole) * 10.0) as u32))
}

// ---------------------------------------------------------------- E 5 time left

/// Time-left line of the desktop and the driving HUD (economy-complete.md E8, E9): `upper - now` minutes, on time
/// in white, late with a plus sign in red; hours part only above 59 minutes, minutes unpadded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TimeLeft {
    pub late: bool,
    pub hours: Option<u32>,
    pub minutes: u32,
}

pub fn time_left(now: u32, upper: u32) -> TimeLeft {
    let late = now > upper;
    let m = if late { now - upper } else { upper - now };
    TimeLeft { late, hours: (m > 59).then_some(m / 60), minutes: if m > 59 { m % 60 } else { m } }
}

impl TimeLeft {
    /// The element text as the stock game builds it: a colour tag (`W` on time, `R` late), then the number parts
    /// with the short-unit tokens.
    pub fn text(&self) -> String {
        let (c, sign) = if self.late { ('R', "+") } else { ('W', "") };
        match self.hours {
            Some(h) => format!("<color value={c}>{sign}{h} @@hours_short@@ {} @@minutes_short@@", self.minutes),
            None => format!("<color value={c}>{sign}{} @@minutes_short@@", self.minutes),
        }
    }
}

// ---------------------------------------------------------------- C 2.6 bookkeeping

/// `economy.undamaged_cargo_row` after a delivery: damage above 1 % ends the run, else it grows by one
/// (economy-complete.md C 2.6 step 2).
pub fn undamaged_row(previous: u32, damage_fraction: f32) -> u32 {
    if damage_fraction > 0.01 { 0 } else { previous + 1 }
}

/// One `game_progress` bucket (economy-complete.md C 2.6 step 4, C22).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Bucket {
    pub distance: i32,
    pub time: i32,
    pub money: i64,
    pub fines: i32,
    pub count_per_adr: [u32; 4],
    /// `"<company>.<city>"` and its drop count; a new name is appended with count 1.
    pub docks: Vec<(String, u32)>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GameProgress {
    pub generic: Bucket,
    pub undamaged: Bucket,
    pub clean: Bucket,
}

impl GameProgress {
    /// Records one delivery (economy-complete.md C 2.6 step 4, proven on 181 oracle rows): damage above 1 % goes
    /// to `generic_transports`; else no fines to `clean_transports`; else `undamaged_transports`. The bucket takes the
    /// distance, time, money, fines, `count_per_adr[min(adr, 3)]` and the dock count ("" for special jobs).
    pub fn record(&mut self, money: i64, distance: i32, time: i32, adr_class: u32, fines: i32, damage: f32, dock: &str) {
        let b = if damage > 0.01 {
            &mut self.generic
        } else if fines == 0 {
            &mut self.clean
        } else {
            &mut self.undamaged
        };
        b.distance += distance;
        b.time += time;
        b.money += money;
        b.fines += fines;
        b.count_per_adr[adr_class.min(3) as usize] += 1;
        if !dock.is_empty() {
            match b.docks.iter_mut().find(|(n, _)| n == dock) {
                Some((_, c)) => *c += 1,
                None => b.docks.push((dock.to_string(), 1)),
            }
        }
    }
}

// ---------------------------------------------------------------- C 2.5 level bar, C 2.6 bookkeeping

/// The level bar (economy-complete.md C 2.5, C17): `L` is the level from `XP + X`; the bar runs from the first XP of `L`
/// to the first XP of `L + 1`, with the earned part from `XP` to `XP + X`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LevelBar {
    pub level: u32,
    pub from: u64,
    pub to: u64,
    pub earned_from: u64,
    pub earned_to: u64,
}

pub fn level_bar(level_xp: &[u32], xp: u64, gained: i64) -> LevelBar {
    let after = xp.saturating_add(gained.max(0) as u64);
    let level = level::level(level_xp, after);
    LevelBar { level, from: level::xp_for(level_xp, level), to: level::xp_for(level_xp, level + 1), earned_from: xp, earned_to: after }
}

/// A profit-log write (economy-complete.md C 2.6 step 5, C23).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProfitTarget {
    Garage,
    PlayerDriver,
    /// `truck_profit_logs[i]`: the economy `trucks` entry that is the very object in the current-truck slot.
    Truck(usize),
}

/// Where the delivery writes its profit entry: the player's garage and the player driver in it (none without a valid
/// garage), and the truck log when the current truck is a `trucks` entry (first match wins).
pub fn profit_targets(has_garage: bool, current_truck_index: Option<usize>) -> Vec<ProfitTarget> {
    let mut v = Vec::new();
    if has_garage {
        v.extend([ProfitTarget::Garage, ProfitTarget::PlayerDriver]);
        if let Some(i) = current_truck_index {
            v.push(ProfitTarget::Truck(i));
        }
    }
    v
}

/// The profit entry (economy-complete.md C 2.6 step 5): revenue P, whole job km, `distance_on_job`, cargo count = units, day = game minute / 1440.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProfitEntry {
    pub revenue: i64,
    pub distance: u32,
    pub cargo_count: u32,
    pub timestamp_day: u32,
}

pub fn profit_entry(pay: i64, job_distance_km: f32, units: u32, game_min: u32) -> ProfitEntry {
    ProfitEntry { revenue: pay, distance: job_distance_km.trunc() as u32, cargo_count: units, timestamp_day: game_min / 1440 }
}

/// `economy.transported_cargo_types[]` gets the cargo id when absent (economy-complete.md C 2.6 step 8, C25).
pub fn note_transported(list: &mut Vec<String>, cargo: &str) -> bool {
    let new = !list.iter().any(|c| c == cargo);
    if new {
        list.push(cargo.to_string());
    }
    new
}

/// Online jobs add the whole driven km to `total_distances_by_mode[0]` (economy-complete.md C 2.6 step 1, C26).
pub fn online_km(total: u64, job_distance_km: f32) -> u64 {
    total + job_distance_km.trunc() as u64
}

// ---------------------------------------------------------------- C 5 delivery_log entry

/// The values of one `delivery_log` entry (economy-complete.md C 5).
#[derive(Clone, Debug, PartialEq)]
pub struct LogEntry {
    pub now: u32,
    pub source: String,
    pub target: String,
    pub cargo: String,
    pub xp: i64,
    pub pay: i64,
    pub job_distance_km: f32,
    pub damage: f32,
    pub margin: i64,
    pub urgency: u32,
    pub auto_park: bool,
    pub parking_difficulty: u32,
    pub flag12: u32,
    pub total: i64,
    pub fines: i64,
    pub start_time: u32,
    pub truck: String,
    pub planned_km: u32,
    pub kind: EntryType,
    pub special_id: String,
    pub double_trailer: bool,
    pub cargo_mass_kg: f32,
    pub units: u32,
}

impl LogEntry {
    /// The 24 parameters in their stock formats (economy-complete.md C 5): `%u`, `%d`, `%I64d`, `%.3f`, tokens as
    /// text, #20 never written. A special-transport entry logs urgency 0, auto-park 0, difficulty 1, flag 0.
    pub fn params(&self) -> [String; 24] {
        let special = self.kind == EntryType::SpecialOversize;
        let (urgency, auto_park, difficulty) = if special { (0, 0, 1) } else { (self.urgency, self.auto_park as u32, self.parking_difficulty) };
        [
            self.now.to_string(),
            self.source.clone(),
            self.target.clone(),
            self.cargo.clone(),
            self.xp.to_string(),
            self.pay.to_string(),
            (self.job_distance_km.trunc() as u32).to_string(),
            format!("{:.3}", self.damage),
            self.margin.to_string(),
            urgency.to_string(),
            auto_park.to_string(),
            difficulty.to_string(),
            self.flag12.to_string(),
            self.total.to_string(),
            self.fines.to_string(),
            self.start_time.to_string(),
            self.truck.clone(),
            self.planned_km.to_string(),
            self.kind.token().to_string(),
            self.special_id.clone(),
            String::new(),
            (self.double_trailer as u32).to_string(),
            format!("{:.3}", self.cargo_mass_kg),
            self.units.to_string(),
        ]
    }
}

// ---------------------------------------------------------------- C 4.2 / C 2.7 Continue

/// What a level change does (economy-complete.md C 4.2, C36).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LevelChange {
    pub unlock_skills: bool,
    /// Registry key 1 = 1: the new level is an entry of the truck upgrade list.
    pub truck_new: bool,
    /// Registry key 6 = 1: the new level is an entry of the trailer upgrade list.
    pub trailer_new: bool,
    pub truck_upgrades_unlocked: bool,
    pub trailer_upgrades_unlocked: bool,
    pub refresh_special_offers: bool,
}

/// Skill points available (economy-complete.md C 4.2 step 1, C37, D 2.1): `max(0, min(level, sum of max ranks) -
/// sum of ranks)`. Points are not stored.
pub fn skill_points(level: u32, sum_max_ranks: u32, sum_ranks: u32) -> u32 {
    level.min(sum_max_ranks).saturating_sub(sum_ranks)
}

/// economy-complete.md C 4.2: skills unlock when points remain; the "new items" marks test only the exact new level
/// (a jump over levels marks the last one); the upgrade screens unlock when the list is non-empty and the level is
/// at least its smallest entry; special transport refreshes at its level gate.
pub fn level_change(new_level: u32, points: u32, truck_list: &[u32], trailer_list: &[u32], special_gate: u32) -> LevelChange {
    let from = |l: &[u32]| l.iter().min().is_some_and(|&m| new_level >= m);
    LevelChange {
        unlock_skills: points > 0,
        truck_new: truck_list.contains(&new_level),
        trailer_new: trailer_list.contains(&new_level),
        truck_upgrades_unlocked: from(truck_list),
        trailer_upgrades_unlocked: from(trailer_list),
        refresh_special_offers: new_level >= special_gate,
    }
}

/// Experience after Continue (economy-complete.md C 2.7 step 2): `old + X`, raised to the first XP of the old level.
pub fn continue_xp(level_xp: &[u32], old_xp: u64, gained: i64) -> u64 {
    let new = old_xp.saturating_add(gained.max(0) as u64);
    new.max(level::xp_for(level_xp, level::level(level_xp, old_xp)))
}

/// "Current company job offers" shows at animation state 7 when the player has no job, drives an own truck or the
/// job is online, and `player.flags` bit 3 is set (economy-complete.md C 2.7, C19): never on a quick job and never on
/// the first delivery.
pub fn offers_button_shown(animation_done: bool, has_job: bool, own_truck: bool, online: bool, flags: u32) -> bool {
    animation_done && (!has_job || own_truck || online) && flags & 8 != 0
}


#[cfg(test)]
mod tests {
    use super::*;
    use crate::defs::fixture::defs;
    use crate::delivery::Xp;
    use crate::pay::PayParts;

    fn tsv(text: &'static str) -> impl Iterator<Item = Vec<&'static str>> {
        text.lines().skip(1).filter(|l| !l.is_empty()).map(|l| l.split('\t').collect())
    }

    fn stock() -> EconomyDefs {
        let mut d = defs();
        d.reward_damage_level = vec![0.5, 2.0, 5.0, 10.0, 20.0, 40.0, 100.0];
        d.reward_title = ["EXCELLENT", "GOOD WORK", "SATISFACTORY", "d3", "d4", "d5", "RECKLESS"].map(String::from).to_vec();
        d.reward_medal = ["m0", "m1", "m2", "m3", "m4", "m5", "m6"].map(String::from).to_vec();
        d
    }

    /// economy-complete.md C13, C 3, C 4: the medal index of every row of the oracle table (25 rows, medal count and
    /// level count varied).
    #[test]
    fn c13_medal_index_matches_the_oracle_table() {
        let levels = [0.5f32, 2.0, 5.0, 10.0, 20.0, 40.0, 100.0];
        let mut n = 0;
        for c in tsv(include_str!("../tests/data/oracle_medal.tsv")) {
            let (d, nmed, nlev): (f32, usize, usize) = (c[0].parse().unwrap(), c[1].parse().unwrap(), c[2].parse().unwrap());
            let want: i64 = c[3].parse().unwrap();
            assert_eq!(medal_index(&levels[..nlev], nmed, d), want, "row {c:?}");
            n += 1;
        }
        assert_eq!(n, 25);
    }

    /// economy-complete.md C 3 header: late is `delivery0` / `late_t` with the last colour; otherwise EXCELLENT at
    /// no damage, GOOD WORK at 1 < dp < 2, the last index from 40 up.
    #[test]
    fn c3_header_late_and_damage_levels() {
        let d = stock();
        let h = header(&d, true, 0.0);
        assert_eq!((h.medal.as_str(), h.title.as_str(), h.color), ("delivery0", "late_t", 6));
        assert_eq!(header(&d, false, 0.0).title, "EXCELLENT");
        assert_eq!(header(&d, false, 1.5).title, "GOOD WORK");
        assert_eq!(header(&d, false, 2.0).title, "SATISFACTORY");
        assert_eq!(header(&d, false, 40.0).color, 6);
        assert_eq!(header(&d, false, 100.0).color, 6);
    }

    /// economy-complete.md C03 (C 2.2): the oracle's damage over a 1, 2 and 3 trailer chain, 185 rows; the live
    /// bits and mode rows of the one-trailer table (not truck mode or no live trailer: 0).
    #[test]
    fn c03_chain_damage_matches_the_oracle_tables() {
        let mut n = 0;
        for c in tsv(include_str!("../tests/data/oracle_cargodamage_1.tsv")) {
            let (mode, tflag, t1flag): (u32, u32, u32) = (c[0].parse().unwrap(), c[1].parse().unwrap(), c[2].parse().unwrap());
            let (d1, want): (f32, f32) = (c[3].parse().unwrap(), c[4].parse().unwrap());
            let live = mode == 0 && tflag == 1 && t1flag == 1;
            let got = if live { crate::delivery::chain_damage_pct(&[d1]) / 100.0 } else { 0.0 };
            assert!((got - want).abs() < 1e-6, "row {c:?}: {got}");
            n += 1;
        }
        for (text, k) in [(include_str!("../tests/data/oracle_cargodamage_2.tsv"), 2), (include_str!("../tests/data/oracle_cargodamage_3.tsv"), 3)] {
            for c in tsv(text) {
                let ds: Vec<f32> = c[3..3 + k].iter().map(|v| v.parse().unwrap()).collect();
                let want: f32 = c[3 + k].parse().unwrap();
                let got = crate::delivery::chain_damage_pct(&ds) / 100.0;
                assert!((got - want).abs() < 1e-6, "row {c:?}: {got}");
                n += 1;
            }
        }
        assert_eq!(n, 15 + 49 + 120);
    }

    /// economy-complete.md C22, C 2.6 step 4: every row of the oracle's `game_progress` table (181 rows) picks the
    /// same bucket and counts the same ADR and dock slots.
    #[test]
    fn c22_game_progress_matches_the_oracle_table() {
        let key = |k: u32| match k {
            0x6161 => "aa",
            0x6262 => "bb",
            _ => "cc",
        };
        let mut n = 0;
        for c in tsv(include_str!("../tests/data/oracle_progress.tsv")) {
            let v: Vec<f64> = c.iter().map(|x| x.parse().unwrap()).collect();
            let mut g = GameProgress::default();
            for b in [&mut g.generic, &mut g.undamaged, &mut g.clean] {
                b.docks = vec![("aa".into(), 5), ("bb".into(), 9)];
            }
            g.record(v[0] as i64, v[1] as i32, v[2] as i32, v[3] as u32, v[4] as i32, v[5] as f32, key(v[6] as u32));
            assert_eq!((g.generic.money, g.undamaged.money, g.clean.money), (v[7] as i64, v[8] as i64, v[9] as i64), "money, row {c:?}");
            assert_eq!((g.generic.distance, g.generic.time, g.generic.fines), (v[10] as i32, v[11] as i32, v[12] as i32), "damaged, row {c:?}");
            assert_eq!(g.undamaged.fines, v[13] as i32, "fined, row {c:?}");
            let b = if v[7] != 0.0 { &g.generic } else if v[8] != 0.0 { &g.undamaged } else { &g.clean };
            assert_eq!(b.count_per_adr, [v[14] as u32, v[15] as u32, v[16] as u32, v[17] as u32], "adr, row {c:?}");
            let mut counts: Vec<u32> = b.docks.iter().map(|d| d.1).collect();
            counts.resize(3, 0);
            assert_eq!(counts, [v[18] as u32, v[19] as u32, v[20] as u32], "docks, row {c:?}");
            n += 1;
        }
        assert_eq!(n, 181);
    }

    /// economy-complete.md E08, E09 (rule 5): the stock text for every desktop row of the oracle table.
    #[test]
    fn e8_e9_time_left_text_matches_the_oracle_table() {
        let mut n = 0;
        for c in tsv(include_str!("../tests/data/oracle_timeleft.tsv")) {
            let (now, dl): (u32, u32) = (c[0].parse().unwrap(), c[1].parse().unwrap());
            assert_eq!(time_left(now, dl).text(), c[2], "now {now}");
            n += 1;
        }
        assert_eq!(n, 14);
        assert_eq!(time_left(815, 1406).text(), "<color value=W>9 @@hours_short@@ 51 @@minutes_short@@");
    }

    /// economy-complete.md C 2, C 2.1, C 2.2: exactly at the deadline is on time; the late fraction is over / overtime max
    /// clamped; online state 1 is never late and state 2 is late with `over` 10 and margin -1.
    #[test]
    fn c2_2_timing_edges_and_online_states() {
        let d = stock();
        let on = timing(&d, 939, 939, 900, 0, Online::No);
        assert_eq!((on.late, on.over, on.margin, on.late_fraction, on.time_taken), (false, 0, 0, 0.0, 39));
        let late = timing(&d, 939 + 1440, 939, 900, 0, Online::No);
        assert_eq!((late.late, late.over, late.late_fraction), (true, 1440, 0.5));
        assert_eq!(timing(&d, 939 + 9000, 939, 900, 2, Online::No).late_fraction, 1.0);
        let s1 = timing(&d, 5000, 939, 900, 0, Online::State1);
        assert_eq!((s1.late, s1.over, s1.margin, s1.late_fraction), (false, 0, 1, 0.0));
        let s2 = timing(&d, 100, 939, 900, 0, Online::State2 { late_fraction: 1.5 });
        assert_eq!((s2.late, s2.over, s2.margin, s2.late_fraction), (true, 10, -1, 1.5));
    }

    /// economy-complete.md C 2.2, C 5 (#18, #12), C28: type tokens, cached count for types 2 to 5.
    #[test]
    fn c5_entry_types_and_flag_12() {
        assert_eq!(entry_type(false, false, false).token(), "quick");
        assert_eq!(entry_type(true, false, false).token(), "compn");
        assert_eq!(entry_type(true, true, false).token(), "on_compn");
        assert_eq!(entry_type(false, false, true).token(), "spec_oversize");
        assert!(!EntryType::Free.counts_cached() && EntryType::Quick.counts_cached() && EntryType::SpecialOversize.counts_cached());
        assert_eq!(log_flag_12(true, false, false, false), 1);
        assert_eq!((log_flag_12(true, true, false, false), log_flag_12(true, false, true, false), log_flag_12(true, false, false, true)), (0, 0, 0));
    }

    /// economy-complete.md C 5, C27: all 24 parameters in their formats; special jobs log 0 / 0 / 1.
    #[test]
    fn c5_log_entry_formats() {
        let e = LogEntry {
            now: 1010,
            source: "sd_gpw".into(),
            target: "utility_poles".into(),
            cargo: "util_poles".into(),
            xp: 16,
            pay: 4166,
            job_distance_km: 328.7,
            damage: 0.0,
            margin: 396,
            urgency: 1,
            auto_park: false,
            parking_difficulty: 1,
            flag12: 1,
            total: 4166,
            fines: 0,
            start_time: 789,
            truck: "company_truck".into(),
            planned_km: 328,
            kind: EntryType::Quick,
            special_id: String::new(),
            double_trailer: false,
            cargo_mass_kg: 1234.5,
            units: 52,
        };
        let p = e.params();
        assert_eq!(p.len(), 24);
        assert_eq!((p[6].as_str(), p[7].as_str(), p[8].as_str(), p[18].as_str(), p[20].as_str(), p[22].as_str()), ("328", "0.000", "396", "quick", "", "1234.500"));
        assert_eq!((p[9].as_str(), p[10].as_str(), p[11].as_str()), ("1", "0", "1"));
        let s = LogEntry { kind: EntryType::SpecialOversize, urgency: 2, auto_park: true, parking_difficulty: 3, ..e };
        let p = s.params();
        assert_eq!((p[9].as_str(), p[10].as_str(), p[11].as_str(), p[18].as_str()), ("0", "0", "1", "spec_oversize"));
    }

    /// economy-complete.md C 3 rows: San Diego 6.1 shape. Base row shows P0 + P1 money and X0; the late row shows
    /// its money even when 0; a damage row needs a deduction; level and skill rows hide at 0.
    #[test]
    fn c3_rows_shown_when() {
        let mut r = DeliveryResult { parts: PayParts { fixed: 350, base: 3816, ..Default::default() }, xp: Xp { base: 1, parking: 15, ..Default::default() }, ..Default::default() };
        let i = RowInputs { level: 0, adr_class: 0, skills: Skills::default(), damage_pct: 0.0, over_min: 0, online: false };
        let rows0 = rows(&r, &i);
        let keys: Vec<_> = rows0.iter().map(|r| r.key).collect();
        assert_eq!(keys, ["base_reward", "park_bonus"]);
        assert_eq!((rows0[0].money, rows0[0].xp, rows0[1].xp), (Some(4166), Some(1), Some(15)));
        r.late = true;
        r.late_deduction = 0;
        r.damage_deduction = 257;
        r.xp.damage = 8;
        r.parts.level = 41;
        let i = RowInputs { level: 1, damage_pct: 1.5, over_min: 75, ..i };
        let rows1 = rows(&r, &i);
        let keys: Vec<_> = rows1.iter().map(|r| r.key).collect();
        assert_eq!(keys, ["base_reward", "level_bonus", "park_bonus", "damage_penalty", "late_penalty"]);
        assert_eq!(rows1[1].sub, "Level 1");
        assert_eq!((rows1[3].sub.as_str(), rows1[3].money, rows1[3].xp), ("1.5 %", Some(-257), Some(-8)));
        assert_eq!((rows1[4].sub.as_str(), rows1[4].money, rows1[4].xp), ("1 h 15 min", Some(0), None));
        let online = rows(&r, &RowInputs { online: true, ..i });
        assert_eq!(online.last().unwrap().sub, "");
    }

    /// economy-complete.md C 3, C15, C16: signed cells and the three colours.
    #[test]
    fn c3_cells_and_tints() {
        assert_eq!((money_cell(647), money_cell(-83), xp_cell(1), xp_cell(-13)), ("+$647".into(), "-$83".into(), "+1 XP".into(), "-13 XP".into()));
        assert_eq!((tint(-1), tint(0), tint(5)), (Tint::Red, Tint::Plain, Tint::Green));
    }

    /// economy-complete.md C 3 row 1 and stat lines (C14): metric km, imperial miles and yards, time and fuel text.
    #[test]
    fn c14_distance_time_and_fuel_lines() {
        assert_eq!(distance_label(328, false), (328, DistUnit::Km));
        assert_eq!(distance_label(1, true), (1093, DistUnit::Yards));
        assert_eq!(distance_label(328, true), (203, DistUnit::Miles));
        assert_eq!((time_taken_text(45), time_taken_text(125)), ("45 min.".into(), "2 h. 5 min.".into()));
        assert_eq!(fuel_gallons(100.0, false), Some((26, 4)));
        assert_eq!(fuel_gallons(100.0, true), Some((21, 9)));
        assert_eq!(fuel_gallons(0.2, false), None);
    }

    /// economy-complete.md C 2.5, C17: the bar spans the new level; the earned part runs from XP to XP + X.
    #[test]
    fn c2_5_level_bar() {
        let t = [200, 500, 700];
        let b = level_bar(&t, 650, 88);
        assert_eq!((b.level, b.from, b.to, b.earned_from, b.earned_to), (2, 700, 1400, 650, 738));
        let b = level_bar(&t, 650, 40);
        assert_eq!((b.level, b.from, b.to), (1, 200, 700));
    }

    /// economy-complete.md C 2.6 steps 1, 5, 8, C23, C25, C26: profit-log targets, entry fields, cargo list, online km.
    #[test]
    fn c2_6_bookkeeping_targets() {
        assert!(profit_targets(false, Some(0)).is_empty(), "no garage: no profit entries");
        assert_eq!(profit_targets(true, None), [ProfitTarget::Garage, ProfitTarget::PlayerDriver]);
        assert_eq!(profit_targets(true, Some(2)).last(), Some(&ProfitTarget::Truck(2)));
        assert_eq!(profit_entry(4166, 328.9, 52, 3000), ProfitEntry { revenue: 4166, distance: 328, cargo_count: 52, timestamp_day: 2 });
        let mut l = vec!["a".to_string()];
        assert!(note_transported(&mut l, "b") && !note_transported(&mut l, "a") && l.len() == 2);
        assert_eq!(online_km(10, 41.9), 51);
    }

    /// economy-complete.md C 2.6 step 2: damage above 1 % ends the run, else +1.
    #[test]
    fn c2_6_undamaged_row_counter() {
        assert_eq!((undamaged_row(4, 0.01), undamaged_row(4, 0.0100001), undamaged_row(0, 0.0)), (5, 0, 1));
    }

    /// economy-complete.md C 4, C 4.2, C36, C37, D27: points from level less ranks; unlocks at the exact level; a jump over
    /// several levels marks only the final one; empty lists lock the upgrade screens.
    #[test]
    fn c4_2_level_change_unlocks() {
        assert_eq!((skill_points(5, 36, 3), skill_points(2, 36, 5), skill_points(50, 36, 30)), (2, 0, 6));
        let c = level_change(10, 2, &[10, 20], &[12], 30);
        assert_eq!((c.unlock_skills, c.truck_new, c.trailer_new, c.truck_upgrades_unlocked, c.trailer_upgrades_unlocked, c.refresh_special_offers), (true, true, false, true, false, false));
        let c = level_change(11, 0, &[10, 20], &[], 11);
        assert_eq!((c.unlock_skills, c.truck_new, c.trailer_upgrades_unlocked, c.refresh_special_offers), (false, false, false, true));
    }

    /// economy-complete.md C 2.7, D26, D28 step 2 and the button rule (C19, C35): XP only grows; offers button needs state 7
    /// and `player.flags` bit 3, never on a quick job.
    #[test]
    fn c2_7_continue_xp_and_offers_button() {
        let t = [200, 500, 700];
        assert_eq!(continue_xp(&t, 650, 88), 738);
        assert_eq!(continue_xp(&t, 650, -5), 650);
        assert!(offers_button_shown(true, false, false, false, 8));
        assert!(offers_button_shown(true, true, true, false, 8));
        assert!(!offers_button_shown(true, true, false, false, 8), "a quick job");
        assert!(!offers_button_shown(true, false, false, false, 0), "first delivery");
        assert!(!offers_button_shown(false, false, false, false, 8));
    }
}
