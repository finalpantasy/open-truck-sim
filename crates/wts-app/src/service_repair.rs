//! Truck repair at a service point (damage-complete DC-10, DC-11, DC-4 measured lines).
//!
//! Flow, as measured in the stock game (rules-complete CHK-DMG-07, 2026-12-12): near a service point the prompt
//! "To repair, upgrade, or paint your vehicle press Enter" shows; Enter opens the service dialog, then the diagnostics
//! screen, "Repair all" selects every row, Confirm pays and clears the damage.
//!
//! Rules used:
//! - DC-10 price of a row = sum over its accessories of `trunc(P * f)` (`wts_damage::repair_cost`, f from `repair_fraction`).
//! - DC-11 pay `coinsured(total)` once per confirm, no balance check (the bank may go negative), total 0 changes nothing,
//!   repair rows keep the unfixable wear.
//! - DC-4 [measured 12-12]: a company truck on a quick job: the player pays nothing and the damage goes to 0; an owned
//!   truck with no job: money falls by the total.
//!
//! Read 12-12 (DC-4): the rows show full prices; "Total to pay" is `coinsured(sum of rows)`: 33,335 -> 3,333 and 77,465 -> 7,746 at the base insurance. Open:
//! the trailer rows are not priced (no trailer accessory prices read); the insurance record is not read from the save
//! (`None`, so the pay is the total); the service item's activation area (R5-1) is a named unread stub radius (RADIUS_M_UNREAD_STUB).
//! Test shortcut `--service-repair-script D`: once, labelled in the log, sets every truck part's damage to D and treats the
//! truck as at a service point; it then presses the real keys (Enter, R, Enter) through [`key`].

use std::sync::Mutex;
use wts_damage::{Part, TruckDamage};

/// Base insurance record (bank_data fixed 1000, ratio 0.10 [data]); the save's own record is not read (re-questions line 2026-12-12 repair-a6).
const BASE_INSURANCE: (i64, f32) = (1000, 0.10);

pub const PROMPT: &str = "To repair, upgrade, or paint your vehicle press Enter";
/// STUB, NOT READ: the service item's activation area (rules-complete R5-1) is unread; 30 m is a placeholder radius.
/// Reader question: run/lanes/re-questions.md, line "2026-12-12 repair-a6 (DC-3 / R5-9 / R5-1)".
const RADIUS_M_UNREAD_STUB: f64 = 30.0;

/// Accessory prices `P` behind each truck row; `wheels` holds one price per wheel accessory.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Prices {
    pub engine: Vec<f64>,
    pub transmission: Vec<f64>,
    pub chassis: Vec<f64>,
    pub cabin: Vec<f64>,
    pub wheels: Vec<f64>,
}

/// Who pays: the player (owned truck) or nobody (company truck on a quick job, DC-4 measured).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Payer {
    Player,
    Company,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Quote {
    /// Engine, transmission, chassis, cabin, wheels (not shown: the per-part rule is open).
    pub rows: [i64; 5],
    /// Sum of the rows at full price.
    pub total: i64,
    /// "Total to pay": `coinsured(total)`, damage-complete DC-4 (read 12-12).
    pub shown: i64,
}

fn row(prices: &[f64], p: &Part) -> i64 {
    prices.iter().map(|&price| wts_damage::repair_cost(price, wts_damage::repair_fraction(p))).sum()
}

/// DC-10: the price of repairing every row.
pub fn quote(p: &Prices, d: &TruckDamage) -> Quote {
    let rows = [row(&p.engine, &d.engine), row(&p.transmission, &d.transmission), row(&p.chassis, &d.chassis), row(&p.cabin, &d.cabin), row(&p.wheels, &d.wheels)];
    let total = rows.iter().sum();
    Quote { rows, total, shown: wts_damage::coinsured(total, Some(BASE_INSURANCE)) }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Settled {
    /// What leaves the player's bank.
    pub pay: i64,
    /// Whether the damage is cleared (false for total 0: nothing changes).
    pub clear: bool,
}

/// DC-11 and DC-4: one confirm.
pub fn settle(total: i64, payer: Payer, insurance: Option<(i64, f32)>) -> Settled {
    if total <= 0 {
        return Settled { pay: 0, clear: false };
    }
    let pay = match payer {
        Payer::Player => wts_damage::coinsured(total, insurance),
        Payer::Company => 0,
    };
    Settled { pay, clear: true }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Screen {
    Closed,
    Dialog,
    Rows { all: bool },
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Key {
    Enter,
    RepairAll,
    Escape,
}

struct State {
    prices: Prices,
    /// The player has a job, refreshed every frame (only the test shortcut reads it; the payer follows the truck).
    job_active: bool,
    /// The serviced truck is the player's own (DMG-65), refreshed every frame; never decided by the job.
    truck_owned: bool,
    keys: Vec<Key>,
    points: Vec<[f64; 3]>,
    scan_center: Option<[f64; 2]>,
    scanning: bool,
    near_shortcut: bool,
    screen: Screen,
    queue: Vec<Key>,
    script: Option<Script>,
    log: Vec<String>,
}

struct Script {
    damage: f32,
    clock: f64,
    next: usize,
    /// `--service-repair-job 1|0`: arm only while a job is (not) active, so the scenario meets the state it names.
    want_job: Option<bool>,
    armed: bool,
}

static STATE: Mutex<Option<State>> = Mutex::new(None);
static NEW_POINTS: Mutex<Option<Vec<[f64; 3]>>> = Mutex::new(None);

fn state() -> std::sync::MutexGuard<'static, Option<State>> {
    STATE.lock().unwrap_or_else(|e| e.into_inner())
}

/// `--service-repair` and `--service-repair-script D`: removes them from the arguments; true when the feature is on.
pub fn take(args: &mut Vec<String>) -> Option<Option<(f32, Option<bool>)>> {
    let mut script = None;
    let want_job = args.iter().position(|a| a == "--service-repair-job").map(|i| {
        args.remove(i);
        (i < args.len()).then(|| args.remove(i)).is_some_and(|v| v == "1")
    });
    if let Some(i) = args.iter().position(|a| a == "--service-repair-script") {
        args.remove(i);
        script = Some(((i < args.len()).then(|| args.remove(i)).and_then(|s| s.parse::<f32>().ok()).unwrap_or(0.35), want_job));
    }
    let on = args.iter().position(|a| a == "--service-repair").map(|i| args.remove(i)).is_some();
    (on || script.is_some()).then_some(script)
}

pub fn on() -> bool {
    state().is_some()
}

/// Who pays, by the serviced truck (rules-complete DMG-65; measured CHK-DMG-07 13c): the player's own truck pays even
/// while a job runs; a company truck (a quick job's) is repaired for nothing and its damage still clears.
pub fn payer_for(truck_owned: bool) -> Payer {
    if truck_owned { Payer::Player } else { Payer::Company }
}

/// Starts the hook.
pub fn init(prices: Prices, script: Option<(f32, Option<bool>)>) {
    println!("service-repair: on, accessory prices engine {:?} transmission {:?} chassis {:?} cabin {:?} wheels {:?}", prices.engine, prices.transmission, prices.chassis, prices.cabin, prices.wheels);
    if prices == Prices::default() {
        println!("service-repair: WARNING no accessory prices were read, every total will be $0 and a repair will do nothing");
    }
    *state() = Some(State {
        prices,
        job_active: false,
        truck_owned: false,
        keys: Vec::with_capacity(8),
        points: Vec::new(),
        scan_center: None,
        scanning: false,
        near_shortcut: false,
        screen: Screen::Closed,
        queue: Vec::with_capacity(8),
        script: script.map(|(damage, want_job)| Script { damage, clock: 0.0, next: 0, want_job, armed: false }),
        log: Vec::new(),
    });
}

/// A real key from the window. True when the hook took it.
pub fn key(k: Key) -> bool {
    let mut g = state();
    let Some(s) = g.as_mut() else { return false };

    if s.screen == Screen::Closed && k != Key::Enter {
        return false;
    }
    s.queue.push(k);
    s.screen != Screen::Closed
}

fn near(s: &State, pos: [f64; 3]) -> bool {
    s.near_shortcut || s.points.iter().any(|p| (p[0] - pos[0]).hypot(p[2] - pos[2]) <= RADIUS_M_UNREAD_STUB)
}

/// Service points (item type 1) of the sectors around `at`, read off the map in a thread.
fn scan(vfs: std::sync::Arc<wts_formats::vfs::Vfs>, map: String, at: [f64; 2]) {
    std::thread::spawn(move || {
        let jobs = wts_jobs::Jobs::new(1);
        let index = wts_world::map::MapIndex::open(&vfs, &map);
        let sectors = index.sectors_in([at[0] - 3000.0, at[1] - 3000.0, at[0] + 3000.0, at[1] + 3000.0]);
        let mut found = Vec::new();
        if let Ok(loaded) = wts_world::map::load(&vfs, &jobs, &map, &sectors) {
            for item in &loaded.items {
                // service-type byte = low byte of the item flags (rules-complete R5-8 [data]): 1 is service/repair
                if let wts_formats::map::ItemData::Service(sv) = &item.data
                    && item.header.flags & 0xff == 1
                    && let Some(p) = loaded.node_pos(sv.node_uid)
                {
                    found.push(p);
                }
            }
        }
        println!("service-repair: scan found {} service point(s) within 3 km of ({:.0}, {:.0})", found.len(), at[0], at[1]);
        *NEW_POINTS.lock().unwrap_or_else(|e| e.into_inner()) = Some(found);
    });
}

pub struct World<'a> {
    pub vfs: &'a std::sync::Arc<wts_formats::vfs::Vfs>,
    pub map: &'a str,
}

/// Once a frame: scans for points, runs the test script, applies queued keys. `damage` is the live truck, `job_active`
/// whether the player has a job now.
pub fn frame(pos: [f64; 3], dt: f32, job_active: bool, truck_owned: bool, damage: &mut crate::damage_hook::Hook, world: World<'_>) {
    let mut g = state();
    let Some(s) = g.as_mut() else { return };
    s.job_active = job_active;
    s.truck_owned = truck_owned;
    if let Some(p) = NEW_POINTS.lock().unwrap_or_else(|e| e.into_inner()).take() {
        s.points = p;
        s.scanning = false;
    }
    let far = s.scan_center.is_none_or(|c| (c[0] - pos[0]).hypot(c[1] - pos[2]) > 1500.0);
    if far && !s.scanning && s.script.is_none() {
        s.scanning = true;
        s.scan_center = Some([pos[0], pos[2]]);
        scan(world.vfs.clone(), world.map.to_string(), [pos[0], pos[2]]);
    }
    let mut keys = std::mem::take(&mut s.keys); // no allocation: the same Vec every frame
    keys.clear();
    if let Some(sc) = s.script.as_mut() {
        sc.clock += f64::from(dt);
        if !sc.armed && sc.clock > 3.0 && sc.want_job.is_none_or(|w| w == job_active) {
            sc.armed = true;
            sc.clock = 4.0 - 1.0;
            damage.shortcut_raise_damage(sc.damage);
            s.near_shortcut = true;
            println!("service-repair: SHORTCUT (test only, fires once): every truck part's damage raised to at least {:.2}, and the truck counts as at a service point until the repair is confirmed; job active {job_active}", sc.damage);
        }
        let steps = [Key::Enter, Key::Enter, Key::RepairAll, Key::Enter];
        if sc.armed && sc.next < steps.len() && sc.clock > 4.0 + sc.next as f64 {
            keys.push(steps[sc.next]);
            sc.next += 1;
        }
    }
    keys.extend(s.queue.drain(..));
    let here = near(s, pos);
    for k in keys.drain(..) {
        step(s, k, damage, here);
    }
    s.keys = keys;
    if !near(s, pos) && s.screen != Screen::Closed {
        s.screen = Screen::Closed;
    }
    if s.script.as_ref().is_some_and(|sc| sc.next >= 4) {
        s.near_shortcut = false; // single use: the shortcut ends with its last key whether or not the repair went through
    }
    let _ = &s.log;
}

fn step(s: &mut State, k: Key, damage: &mut crate::damage_hook::Hook, here: bool) {
    match (s.screen, k) {
        (Screen::Closed, Key::Enter) if here => s.screen = Screen::Dialog,
        (Screen::Dialog, Key::Enter) => s.screen = Screen::Rows { all: false },
        (Screen::Rows { .. }, Key::RepairAll) => s.screen = Screen::Rows { all: true },
        (Screen::Rows { all: true }, Key::Enter) => confirm(s, damage),
        (Screen::Closed, _) => {}
        (_, Key::Escape) => s.screen = Screen::Closed,
        _ => {}
    }
}

/// What one confirm does (DC-11, DC-4).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Plan {
    /// The player would pay but the charge cannot be booked (no bank account): nothing changes.
    Refuse,
    Apply(Settled),
}

pub fn plan(sum: i64, payer: Payer, insurance: Option<(i64, f32)>, can_book: bool) -> Plan {
    let s = settle(sum, payer, insurance);
    if payer == Payer::Player && s.pay > 0 && !can_book { Plan::Refuse } else { Plan::Apply(s) }
}

fn confirm(s: &mut State, damage: &mut crate::damage_hook::Hook) {
    let q = quote(&s.prices, damage.truck());
    let payer = payer_for(s.truck_owned);
    let before_damage = damage.truck_damage();
    let money_before = crate::fly::play::econ_hook::balance();
    println!("service-repair: rows engine={} transmission={} chassis={} cabin={} wheels={} sum={} job={}", q.rows[0], q.rows[1], q.rows[2], q.rows[3], q.rows[4], q.total, u8::from(s.job_active));
    s.screen = Screen::Closed;
    s.near_shortcut = false;
    let settled = match plan(q.total, payer, Some(BASE_INSURANCE), money_before.is_some()) {
        Plan::Refuse => {
            let msg = "Repair refused: the charge cannot be booked (no bank account in this run).";
            println!("service-repair: {msg}");
            crate::hud::notice(msg);
            return;
        }
        Plan::Apply(p) => p,
    };
    if settled.pay > 0 {
        crate::fly::play::econ_hook::book_repair(settled.pay);
    }
    if settled.clear {
        damage.repair_all();
    }
    let money_after = crate::fly::play::econ_hook::balance();
    println!(
        "service-repair: result payer={} total={} pay={} money_before={} money_after={} damage_before={:.4} damage_after={:.4}",
        if payer == Payer::Player { "player" } else { "company" },
        q.shown,
        settled.pay,
        money_before.map_or("-".into(), |m| m.to_string()),
        money_after.map_or("-".into(), |m| m.to_string()),
        before_damage,
        damage.truck_damage()
    );
}

/// Prompt and screens, over the world.
pub fn draw(o: &mut wts_render::overlay::Overlay, (w, h): (f32, f32), pos: [f64; 3], damage: &TruckDamage) {
    let g = state();
    let Some(s) = g.as_ref() else { return };
    let u = h / 900.0;
    let text = |o: &mut wts_render::overlay::Overlay, face: usize, x: f32, y: f32, t: &str| {
        o.text(face, x, y, [0xE6, 0xE6, 0xE6, 0xFF], t);
    };
    match s.screen {
        Screen::Closed => {
            if near(s, pos) {
                let (bw, bh) = (460.0 * u, 48.0 * u);
                let x = w / 2.0 - bw / 2.0;
                o.rect(x, 120.0 * u, bw, bh, [0x17, 0x18, 0x19, 0xBF]);
                let tw = o.text_width(0, PROMPT);
                text(o, 0, w / 2.0 - tw / 2.0, 132.0 * u, PROMPT);
            }
        }
        Screen::Dialog | Screen::Rows { .. } => {
            let (bw, bh) = (520.0 * u, 300.0 * u);
            let (x, y) = (w / 2.0 - bw / 2.0, h / 2.0 - bh / 2.0);
            o.rect(x, y, bw, bh, [0x1E, 0x20, 0x22, 0xF0]);
            let q = quote(&s.prices, damage);
            match s.screen {
                Screen::Dialog => {
                    text(o, 1, x + 20.0 * u, y + 20.0 * u, "SERVICE");
                    text(o, 0, x + 20.0 * u, y + 80.0 * u, "Service (Enter)    Close (Esc)");
                }
                _ => {
                    text(o, 1, x + 20.0 * u, y + 20.0 * u, "Vehicle Diagnostics");
                    let pct = |p: &Part| format!("{:.0} %", 100.0 * wts_damage::repair_fraction(p));
                    let names = [("Engine", &damage.engine), ("Transmission", &damage.transmission), ("Chassis", &damage.chassis), ("Cabin", &damage.cabin), ("Wheels", &damage.wheels)];
                    for (i, (n, p)) in names.iter().enumerate() {
                        text(o, 0, x + 20.0 * u, y + (70.0 + 28.0 * i as f32) * u, &format!("{n}: damage {}   ${}", pct(p), q.rows[i]));
                    }
                    text(o, 1, x + 20.0 * u, y + 220.0 * u, &format!("Total to pay: ${}", q.shown));
                    let hint = if matches!(s.screen, Screen::Rows { all: true }) { "Confirm (Enter)" } else { "Repair all (R)" };
                    text(o, 0, x + 20.0 * u, y + 260.0 * u, hint);
                }
            }
        }
    }
}

/// The row an accessory fills: wheel accessories by unit kind, the rest by the folder of the def path
/// (`def/vehicle/truck/<truck>/<engine|transmission|chassis|cabin>/...`, the public layout).
fn part_of(kind: &str, path: &str) -> Option<usize> {
    if kind == "vehicle_wheel_accessory" {
        return Some(4);
    }
    ["engine", "transmission", "chassis", "cabin"].iter().position(|d| path.contains(&format!("/{d}/")))
}

/// `price:` of an accessory def file.
fn def_price(vfs: &wts_formats::vfs::Vfs, data_path: &str) -> Option<f64> {
    let bytes = vfs.read(data_path.trim().trim_matches('"').trim_start_matches('/')).ok()?;
    String::from_utf8_lossy(&bytes).lines().find_map(|l| l.trim().strip_prefix("price:").and_then(|v| v.trim().parse::<f64>().ok()))
}

fn add(p: &mut Prices, part: usize, price: f64) {
    [&mut p.engine, &mut p.transmission, &mut p.chassis, &mut p.cabin, &mut p.wheels][part].push(price);
}

/// The prices of the accessories a text `.sii` (a truck desktop preset) names: each unit's `data_path`.
pub fn prices_of_text(vfs: &wts_formats::vfs::Vfs, text: &str) -> Prices {
    let mut p = Prices::default();
    let mut kind = String::new();
    for l in text.lines().map(str::trim) {
        if let Some((head, _)) = l.split_once(':') && head.trim().contains("_accessory") {
            kind = head.trim().split_whitespace().next().unwrap_or("").to_string();
        } else if let Some(path) = l.strip_prefix("data_path:") {
            let path = path.trim().trim_matches('"');
            if let Some(part) = part_of(&kind, path) && let Some(price) = def_price(vfs, path) {
                add(&mut p, part, price);
            }
        }
    }
    p
}

/// The prices of the driven truck's accessories in a saved game.
pub fn prices_of_save(vfs: &wts_formats::vfs::Vfs, profile: &std::path::Path, slot: &str) -> Option<Prices> {
    use wts_save::bsii::Value;
    let prof = wts_save::profile::Profile::open(profile).map_err(|e| println!("service-repair: profile {e}")).ok()?;
    let g = prof.load_game(slot).map_err(|e| println!("service-repair: load_game {e}")).ok()?;
    let player = g.first("player").ok()?;
    let linked = |block: usize, field: &'static str| g.id(block, field).ok().flatten().and_then(|id| g.block_of(&id).ok());
    let truck = match linked(player, "assigned_vehicles") {
        Some(v) => linked(v, "vehicle"),
        None => linked(player, "assigned_truck"),
    }.or_else(|| { println!("service-repair: no truck block in the save"); None })?;
    let wheels = g.all("vehicle_wheel_accessory");
    let mut p = Prices::default();
    let ids = g.ids(truck, "accessories");
    println!("service-repair: save truck accessories: {:?}", ids.as_ref().map(|v| v.len()).map_err(|e| e.to_string()));
    for id in ids.ok()? {
        let Ok(b) = g.block_of(&id) else { continue };
        let Ok(Value::Str(path)) = g.get(b, "data_path") else { println!("service-repair: accessory without a data_path: {:?}", g.get(b, "data_path").map(|_| ())); continue };
        let kind = if wheels.contains(&b) { "vehicle_wheel_accessory" } else { "" };
        if let Some(part) = part_of(kind, path) && let Some(price) = def_price(vfs, path) {
            add(&mut p, part, price);
        }
    }
    Some(p)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn damaged(d: f32) -> TruckDamage {
        let part = Part { damage: d, unfixable: 0.0 };
        TruckDamage { cabin: part, chassis: part, engine: part, transmission: part, wheels: part }
    }

    fn prices() -> Prices {
        Prices { engine: vec![10000.0], transmission: vec![4000.0], chassis: vec![6000.0], cabin: vec![5000.0], wheels: vec![500.0, 500.0] }
    }

    // DC-10: trunc(P f) per accessory, wheels each priced
    #[test]
    fn quote_prices_every_accessory() {
        let q = quote(&prices(), &damaged(0.5));
        assert_eq!(q.rows, [5000, 2000, 3000, 2500, 500]);
        assert_eq!(q.total, 13000);
        assert_eq!(quote(&prices(), &damaged(0.0)).total, 0);
        assert_eq!(quote(&prices(), &damaged(0.0099)).total, 0, "0.0099 is free");
    }

    // DC-4 [measured 12-12]: quick job on a company truck: nothing paid, damage cleared
    #[test]
    fn quick_job_company_truck_pays_nothing_and_clears() {
        assert_eq!(settle(7746, Payer::Company, None), Settled { pay: 0, clear: true });
    }

    // DC-4 [measured 12-12]: owned truck: money falls by the total (3,333)
    #[test]
    fn owned_truck_pays_the_total() {
        assert_eq!(settle(3333, Payer::Player, None), Settled { pay: 3333, clear: true });
    }

    // DC-11 step 2: coinsurance when a record exists (8,240 -> 1,000 at fixed 1000 / ratio 0.1)
    #[test]
    fn insurance_applies_once() {
        assert_eq!(settle(8240, Payer::Player, Some((1000, 0.1))).pay, 1000);
    }

    // DC-11 step 3: no balance check, the bank goes negative
    #[test]
    fn overdraft_is_allowed() {
        let mut bank = wts_economy::bank::Bank::new(100);
        let pay = settle(3333, Payer::Player, None).pay;
        bank.book(0, -pay, wts_economy::bank::Reason::Rules(wts_rules::MoneyReason::Repair));
        assert_eq!(bank.balance, -3233);
        assert!(bank.overdraft);
    }

    // DC-11 step 1: total 0 does nothing
    #[test]
    fn total_zero_changes_nothing() {
        assert_eq!(settle(0, Payer::Player, None), Settled { pay: 0, clear: false });
        assert_eq!(settle(0, Payer::Company, None), Settled { pay: 0, clear: false });
    }
}

#[cfg(test)]
mod shown_total {
    use super::*;

    // damage-complete DC-4 [read 12-12]: rows at full price, "Total to pay" = coinsured(sum) at the base insurance
    #[test]
    fn total_to_pay_is_the_coinsured_sum() {
        assert_eq!(wts_damage::coinsured(33_335, Some(BASE_INSURANCE)), 3_333);
        assert_eq!(wts_damage::coinsured(77_465, Some(BASE_INSURANCE)), 7_746);
        assert_eq!(settle(33_335, Payer::Player, Some(BASE_INSURANCE)).pay, 3_333);
        assert_eq!(settle(77_465, Payer::Company, Some(BASE_INSURANCE)).pay, 0);
    }
}

#[cfg(test)]
mod review_fixes {
    use super::*;

    // DMG-65: the truck decides, not the job. An owned truck pays the coinsured total on a freight-market job too;
    // a quick-job company truck is free.
    #[test]
    fn dmg_65_owned_truck_on_job_pays() {
        assert_eq!(payer_for(true), Payer::Player);
        assert_eq!(payer_for(false), Payer::Company);
        assert_eq!(settle(33_335, payer_for(true), Some(BASE_INSURANCE)).pay, 3_333);
        assert_eq!(settle(33_335, payer_for(false), Some(BASE_INSURANCE)), Settled { pay: 0, clear: true });
    }

    // A charge that cannot be booked is refused and nothing is cleared; a free repair needs no account.
    #[test]
    fn unbookable_charge_is_refused() {
        assert_eq!(plan(33_335, Payer::Player, Some(BASE_INSURANCE), false), Plan::Refuse);
        assert_eq!(plan(33_335, Payer::Player, Some(BASE_INSURANCE), true), Plan::Apply(Settled { pay: 3_333, clear: true }));
        assert_eq!(plan(33_335, Payer::Company, Some(BASE_INSURANCE), false), Plan::Apply(Settled { pay: 0, clear: true }));
        assert_eq!(plan(0, Payer::Player, Some(BASE_INSURANCE), false), Plan::Apply(Settled { pay: 0, clear: false }));
    }
}
