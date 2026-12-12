//! `ots play --econ`: the money of `wts-economy` (behavior spec `economy.md`) wired into play.
//!
//! The bank, XP and skills start from the stock save of `--profile` (`Economy::from_save`), a job
//! taken in this run is priced by the stock formula instead of the freight crate's own, its
//! delivery goes into the bank and XP (`Economy::deliver`, which books into the `Bank`), and
//! every stock save `ots` writes carries both.
//!
//! Rules: economy-complete.md B 3.2, B 3.5, E03, E06, E08, C 2.6. Our jobs all use a company truck, so the running job is a Quick
//! Job unless a loaded save says otherwise. The driving minutes are the clock
//! minutes that pass while a job is under way (stock counts the driver's, rest taken off).

use std::sync::Mutex;

use anyhow::{Context, Result};
use wts_economy::delivery::{Delivered, DeliveryResult, Parked};
use wts_economy::save::EconomyState;
use wts_economy::save::SavedJob;
use wts_economy::{pay, CargoPay, Economy, EconomyDefs, JobInputs, JobKind};
use wts_formats::vfs::Vfs;
use wts_freight::defs::Cargo;
use wts_freight::offers::Offer;
use wts_freight::sites::{Spot, spot};
use wts_save::bsii::Value;
use wts_save::game::GameSave;

/// `garage.profit_log.history_age`, days (save-delivery.md 11.1).
const GARAGE_LOG_DAYS: u32 = 14;

/// The player's money of this run; `None` without `--econ`.
static ACCOUNT: Mutex<Option<Account>> = Mutex::new(None);
/// Test only (`--career-fine N`): one fine of N, booked through [`book_fine`] at the first take.
static FINE_SHORTCUT: Mutex<Option<i64>> = Mutex::new(None);

struct Account {
    defs: EconomyDefs,
    money: Economy,
    /// The save's game minute at load, 0 without one.
    start_min: u32,
    /// The game minute at the last frame.
    now: u32,
    /// Driving minutes since the last sleep or company truck, and the part of a minute not counted yet.
    driving: u32,
    driving_part: f32,
    /// The job the save was written with.
    saved_job: Option<SavedJob>,
    /// The owned garages' (day, profit) entries.
    garage_log: Vec<(u32, i64)>,
}

/// A job's price, kept on the job until its delivery is booked.
pub struct Ticket {
    /// What the offer shows.
    pub pay: i64,
    /// The row's own fixed part of that pay (desktop-jobs-complete R22).
    pub fixed: i64,
    job: Delivered,
    booked: bool,
    window: Countdown,
    /// The take has happened: the window is set (the first frame).
    started: bool,
    /// The job came from the save, with its window.
    loaded: bool,
    ferry_time: u32,
    /// Map kilometres driven on the job.
    driven_km: f32,
    /// The game minute of the take (the job's `start_time`, firstjob-complete E R7); `None` for a job from the save.
    taken_min: Option<u32>,
}

/// The delivery window of a job: minutes left at the take, counted down by the world clock.
#[derive(Clone, Copy, Default)]
struct Countdown {
    left: f32,
    hours: Option<f32>,
}

impl Countdown {
    /// Whole minutes left at the clock's `hours`, negative when late.
    fn step(&mut self, hours: Option<f32>) -> i32 {
        if let (Some(was), Some(now)) = (self.hours, hours) {
            let d = (now - was).rem_euclid(24.0);
            // A step of half a day or more is the clock going back a little, not time passing.
            if d < 12.0 {
                self.left -= d * 60.0;
            }
        }
        self.hours = hours.or(self.hours);
        self.left.round() as i32
    }
}

impl Ticket {
    /// A stock save's job keeps the window it was taken with (`time_upper_limit` less the clock).
    pub fn set_minutes_left(&mut self, minutes: i64) {
        self.window = Countdown { left: minutes as f32, hours: None };
        self.loaded = true;
    }

    /// The distance driven so far (freight.rs, each frame).
    pub fn set_driven_km(&mut self, km: f32) {
        self.driven_km = km;
    }

    /// Set the delivery's cargo damage from the damage hook's fraction (DC-06).
    pub fn set_cargo_damage(&mut self, fraction: f32) {
        self.job.cargo_damage_pct = fraction.clamp(0.0, 1.0) * 100.0;
    }

    /// A hand park earns the class of the spot accepted on detach (C-R1, trailer-parking.md 0.12 and 2).
    pub(super) fn finish_parking(&mut self, autoparked: bool, accepted: Option<&Spot>) {
        if self.booked || autoparked {
            return;
        }
        self.job.parked = match accepted.filter(|s| s.is_unload()).map(Spot::difficulty) {
            Some(spot::EASY) => Some(Parked::Easy),
            Some(spot::MEDIUM) => Some(Parked::Medium),
            Some(spot::HARD) => Some(Parked::Hard),
            _ => None,
        };
    }

    /// The delivery_log and profit_log take the booked result at the next stock write (save-delivery.md 2).
    fn saved_delivery(&self, r: &DeliveryResult) -> wts_save::game::DeliveryResult {
        wts_save::game::DeliveryResult {
            xp: r.xp.gained().max(0),
            pay: r.payout,
            pay_before: r.payout + r.late_deduction + r.damage_deduction,
            cargo_damage: (wts_economy::delivery::counted_damage(self.job.cargo_damage_pct) / 100.0).clamp(0.0, 1.0),
            parking: match self.job.parked {
                Some(Parked::Hard) => 3,
                Some(Parked::Medium) => 2,
                _ => 1,
            },
            teleported: false,
        }
    }
}

/// `time_upper_limit` less the take minute (economy-complete B 3.2), after `driving` minutes.
fn window_minutes(km: u32, ferry_time: u32, urgency: u32, driving: u32) -> i64 {
    let rules = wts_freight::market::Rules::default();
    let u = urgency.min(2) as u8;
    wts_freight::market::earliest_start(&rules, 0, km, ferry_time, u, driving) + i64::from(rules.delivery_window[usize::from(u)])
}

/// The game minute, for the job lists; a new career's start without `--econ`.
pub fn minute() -> u32 {
    account().as_ref().map_or(wts_economy::newgame::START_MINUTE, |a| a.now.max(wts_economy::newgame::START_MINUTE))
}

/// Applied skill ranks used to generate the live Quick Jobs list.
pub fn offer_skills() -> wts_freight::market::Skills {
    account().as_ref().map_or_else(Default::default, |a| super::stock_jobs::market_skills(a.money.skills))
}

/// The driver level and the top bar's XP bar fill in px (menus-and-autosave.md 5 item 20): `192 x (XP - XP of the earlier levels) / level_xp[min(N, 29)]`.
pub fn level_bar() -> Option<(u32, f32)> {
    account().as_ref().map(|a| crate::ui::desktop_topbar::level_bar(&a.defs.level_xp, a.money.xp))
}

/// The XP of a delivery whose results screen is up, credited by [`credit_xp`] on Continue.
static PENDING_XP: Mutex<Option<i64>> = Mutex::new(None);

/// Results Continue (firstjob-complete E R20): XP = max(old XP + the screen's XP total, first XP of the current level).
pub fn credit_xp() {
    let Some(gained) = PENDING_XP.lock().unwrap_or_else(|e| e.into_inner()).take() else { return };
    if let Some(a) = account().as_mut() {
        a.money.xp = wts_economy::results::continue_xp(&a.defs.level_xp, a.money.xp, gained);
    }
}

fn account() -> std::sync::MutexGuard<'static, Option<Account>> {
    ACCOUNT.lock().unwrap_or_else(|e| e.into_inner())
}

fn cargo_pay(c: &Cargo) -> CargoPay {
    CargoPay { unit_reward_per_km: c.unit_reward_per_km, fragility: c.fragility, valuable: c.valuable, adr_class: c.adr_class }
}

impl Account {
    /// A fine paid (tolls-enforcement-complete M1 [code]): the bank balance falls by the amount (below zero is the overdraft).
    fn pay_fine(&mut self, kind: wts_rules::fines::OffenceKind, amount: i64) {
        self.money.bank.book(self.now, -amount, wts_economy::bank::Reason::Rules(wts_rules::MoneyReason::Fine(kind)));
    }

    fn new(defs: EconomyDefs, save: Option<&EconomyState>) -> Self {
        let money = save.map_or_else(Economy::default, Economy::from_save);
        let start_min = save.map_or(0, |s| s.game_time_min);
        Account { defs, money, start_min, now: start_min, driving: save.map_or(0, |s| s.driving_time), driving_part: 0.0, saved_job: save.and_then(|s| s.job.clone()), garage_log: save.map_or_else(Vec::new, |s| s.garage_log.clone()) }
    }

    fn price(&self, job: &JobInputs) -> i64 {
        pay(&self.defs, job, self.money.level(&self.defs), &self.money.skills).total()
    }

    fn ticket(&self, cargo: CargoPay, o: &Offer) -> Ticket {
        // Stock keeps a job's distance in whole kilometres.
        let km = o.map_km.max(0.0) as u32;
        let kind = wts_economy::pay::running_kind(false, false);
        let inputs = JobInputs { kind, units: o.units, distance_km: km, urgency: u32::from(o.urgency), ferry_price: i64::from(o.ferry_price), cargo };
        let window = window_minutes(km, o.ferry_time, inputs.urgency, self.driving) as f32;
        let total = self.price(&inputs);
        let fixed = pay(&self.defs, &inputs, self.money.level(&self.defs), &self.money.skills).fixed;
        let job = Delivered { job: inputs, distance_xp_km: 0.0, minutes_late: 0.0, cargo_damage_pct: 0.0, parked: None, double_trailer: false, parked_at_load: false };
        Ticket { pay: total, fixed, job, booked: false, window: Countdown { left: window, hours: None }, started: false, loaded: false, ferry_time: o.ferry_time, driven_km: 0.0, taken_min: None }
    }

    /// The take, once: the limits read the driving minutes, then a company truck starts them again.
    /// A job from the save keeps its window and takes its pay inputs from the saved job.
    fn take(&mut self, t: &mut Ticket) {
        if t.loaded {
            if let Some(j) = &self.saved_job {
                let job = &mut t.job.job;
                (job.kind, job.units, job.distance_km, job.urgency, job.ferry_price) = (j.kind, j.units, j.distance_km, j.urgency, j.ferry_price);
                t.pay = self.price(&t.job.job);
                // The job's own take minute comes from the save (`start_time`), not the career start.
                t.taken_min = Some(j.start_time);
            }
            return;
        }
        t.window.left = window_minutes(t.job.job.distance_km, t.ferry_time, t.job.job.urgency, self.driving) as f32;
        t.taken_min = Some(self.now);
        if t.job.job.kind == JobKind::Quick {
            (self.driving, self.driving_part) = (0, 0.0);
        }
    }

    fn drive(&mut self, minutes: f32) {
        self.driving_part += minutes.max(0.0);
        let whole = self.driving_part as u32;
        self.driving += whole;
        self.driving_part -= whole as f32;
    }

    /// The HUD's 7-day figure: what the garage profit logs hold.
    fn week_profit(&self) -> i64 {
        self.garage_log.iter().map(|e| e.1).sum()
    }

    /// A delivery's profit entry: appended, then the entries 14 days old go (save-delivery.md 11.1).
    fn log_profit(&mut self, day: u32, revenue: i64) {
        self.garage_log.push((day, revenue));
        if day >= GARAGE_LOG_DAYS {
            self.garage_log.retain(|e| e.0 > day - GARAGE_LOG_DAYS);
        }
    }

    /// Books a ticket's delivery; `None` when it is booked already.
    fn book(&mut self, t: &mut Ticket, game_min: u32) -> Option<DeliveryResult> {
        if std::mem::replace(&mut t.booked, true) {
            return None;
        }
        t.job.distance_xp_km = t.driven_km;
        let r = self.money.deliver(&self.defs, &t.job, game_min);
        self.log_profit(game_min / 1440, r.payout);
        Some(r)
    }

    /// The world clock's hour as a game minute at or after the save's.
    fn game_min(&self, hours: Option<f32>) -> u32 {
        let Some(h) = hours else { return self.start_min };
        let day = self.start_min - self.start_min % 1440;
        let m = day + (h.rem_euclid(24.0) * 60.0) as u32;
        if m < self.start_min { m + 1440 } else { m }
    }
}

/// The live account values captured when a stock save is requested.
#[derive(Clone, Copy)]
pub(crate) struct SaveMoney {
    balance: i64,
    xp: u64,
}

impl SaveMoney {
    #[cfg(test)]
    pub(crate) fn fixture(balance: i64, xp: u64) -> Self {
        Self { balance, xp }
    }

    fn from_account(a: &Account) -> Self {
        Self { balance: a.money.bank.balance, xp: a.money.xp }
    }

    pub(crate) fn apply(self, game: &mut GameSave) -> Result<()> {
        let err = |e: wts_save::game::Error| anyhow::anyhow!("{e}");
        game.set_money(self.balance).map_err(err)?;
        let unit = game.first("economy").map_err(err)?;
        let xp = self.xp;
        let v = match game.get(unit, "experience_points").map_err(err)? {
            Value::U32(_) => Value::U32(xp as u32),
            Value::I32(_) => Value::I32(xp as i32),
            Value::I64(_) => Value::I64(xp as i64),
            _ => Value::U64(xp),
        };
        game.set(unit, "experience_points", v).map_err(err)
    }
}

/// `--econ`: reads the install's economy numbers and, with `--profile`, the save's money.
/// Called before the first job is set up, so that job is priced here too.
pub fn start(vfs: &Vfs, stock: Option<&(std::path::PathBuf, String)>) -> Result<()> {
    let defs = EconomyDefs::load(vfs);
    for n in &defs.notes {
        eprintln!("econ: note: {n}");
    }
    // A profile with no save yet is a new career: the install's initial save gives the money.
    let new = stock.is_some_and(|(dir, slot)| !dir.join("save").join(slot).join("game.sii").is_file());
    let save = stock
        .filter(|_| !new)
        .map(|(dir, slot)| {
            let profile = wts_save::profile::Profile::open(dir).map_err(|e| anyhow::anyhow!("{e}"))?;
            let game = profile.load_game(slot).map_err(|e| anyhow::anyhow!("{e}"))?;
            println!("econ: save delivery log: {} deliveries", game.profile_mirror().map_or(0, |m| m.deliveries)); // play-check: what the app read back
            super::stock_jobs::remember_save(&game); // the Quick Job list loads this save's job_offer slots
            EconomyState::read(&game).with_context(|| format!("econ: {}/save/{slot}", dir.display()))
        })
        .transpose()?;
    let mut a = Account::new(defs, save.as_ref());
    if new {
        let text = |p: &str| vfs.read(p).map(|b| String::from_utf8_lossy(&b).into_owned()).with_context(|| format!("new career: {p}"));
        let (money, locked) = wts_save::first::initial_values(&text("def/initial_save/normal/game.sii")?, &text("def/initial_save/normal/locked_screens.sui")?);
        let money = money.context("new career: no money_account in the initial save")?;
        (a.money, _) = wts_economy::newgame::new_career(money);
        a.start_min = wts_economy::newgame::START_MINUTE;
        crate::save::set_initial(money, locked);
    }
    crate::ui::status::set_week_profit(a.week_profit());
    let m = &a.money;
    println!("econ: bank {} | xp {} level {} | skills {:?}", m.bank.balance, m.xp, m.level(&a.defs), m.skills);
    crate::ui::status::set_balance(m.bank.balance);
    *account() = Some(a);
    Ok(())
}

/// A fine of the rules hook reaches the account (M1): the balance, the HUD figure and the next save.
pub fn book_fine(kind: wts_rules::fines::OffenceKind, amount: i64) {
    let mut guard = account();
    let Some(a) = guard.as_mut() else { return };
    let before = a.money.bank.balance;
    a.pay_fine(kind, amount);
    crate::ui::status::set_balance(a.money.bank.balance);
    println!("econ: fine paid ${amount}: bank {before} -> {}", a.money.bank.balance);
}

/// The bank balance, `None` without `--econ`.
pub fn balance() -> Option<i64> {
    account().as_ref().map(|a| a.money.bank.balance)
}

/// A repair paid at a service point (damage-complete DC-11): the balance falls by `amount`, below zero is the overdraft.
pub fn book_repair(amount: i64) {
    let mut guard = account();
    let Some(a) = guard.as_mut() else { return };
    let before = a.money.bank.balance;
    a.money.bank.book(a.now, -amount, wts_economy::bank::Reason::Rules(wts_rules::MoneyReason::Repair));
    crate::ui::status::set_balance(a.money.bank.balance);
    println!("econ: repair paid ${amount}: bank {before} -> {}", a.money.bank.balance);
}

/// `--career-fine N` (test only, once).
pub fn set_fine_shortcut(n: i64) {
    *FINE_SHORTCUT.lock().unwrap_or_else(|e| e.into_inner()) = Some(n);
}

/// The stock price of a job being set up; `None` for a cargo the install does not define.
/// Without `--econ` it is priced at level 0 and nothing books it.
pub fn quote(vfs: &Vfs, cargo: Option<&Cargo>, offer: &Offer) -> Option<Ticket> {
    let c = cargo_pay(cargo?);
    let held = account().as_ref().map(|a| a.ticket(c, offer));
    let t = held.unwrap_or_else(|| Account::new(EconomyDefs::load(vfs), None).ticket(c, offer));
    let j = &t.job.job;
    println!("econ: job priced at ${} ({} units, {} km, unit reward {} per km, {:?})", t.pay, j.units, j.distance_km, j.cargo.unit_reward_per_km, j.kind);
    Some(t)
}

/// The Quick Job list's pay column: the price each job would be taken at.
pub fn price_list(vfs: &Vfs, defs: &wts_freight::defs::Defs, offers: &mut [wts_freight::offers::Offer]) {
    let fresh = Account::new(EconomyDefs::load(vfs), None);
    let held = account();
    let a = held.as_ref().unwrap_or(&fresh);
    for o in offers {
        if let Some(c) = defs.cargoes.get(&o.cargo) {
            let t = a.ticket(cargo_pay(c), o);
            o.pay = t.pay as f64;
            QUICK_FIXED.store(t.fixed, std::sync::atomic::Ordering::Relaxed);
        }
    }
}

/// Once a frame: the job's time left goes to the HUD; a delivered job's pay and XP go into the account, once.
pub fn frame(ticket: Option<&mut Ticket>, delivered: bool, hours: Option<f32>) -> Option<(wts_save::game::DeliveryResult, bool)> {
    let mut guard = account();
    if let Some(a) = guard.as_mut() {
        let now = a.game_min(hours);
        // The HUD's 7-day figure is worked out again at each day change.
        if now / 1440 != a.now / 1440 {
            crate::ui::status::set_week_profit(a.week_profit());
        }
        a.now = now;
    }
    let t = ticket.filter(|t| !t.booked)?;
    if !std::mem::replace(&mut t.started, true) {
        crate::career_hook::job_started(); // play-check checkpoint: a ticket started, the per-job shortcut arms
        if let Some(a) = guard.as_mut() {
            a.take(t);
        }
        let fine = FINE_SHORTCUT.lock().unwrap_or_else(|e| e.into_inner()).take();
        if let Some(n) = fine {
            drop(guard);
            book_fine(wts_rules::fines::OffenceKind::Speeding, n);
            guard = account();
        }
    }
    let was = t.window.left;
    let left = t.window.step(hours);
    crate::hud_stock::feed::job_minutes(Some(left));
    if let Some(a) = guard.as_mut() {
        a.drive(was - t.window.left);
    }
    if !delivered {
        return None;
    }
    t.job.minutes_late = (-left).max(0) as _;
    let a = guard.as_mut()?;
    let (before, xp_before, minute) = (a.money.bank.balance, a.money.xp, a.game_min(hours));
    let level_before = a.money.level(&a.defs);
    let r = a.book(t, minute)?;
    // Career hook: the results screen. Its XP is credited on Continue, not at the build (firstjob-complete E R16 last line, E R20).
    let results_own_save = crate::career_hook::delivered(&a.defs, &t.job, &r, (level_before, a.money.level(&a.defs)), xp_before, a.money.skills, minute, t.taken_min);
    if results_own_save {
        a.money.xp = xp_before;
        *PENDING_XP.lock().unwrap_or_else(|e| e.into_inner()) = Some(r.xp.gained());
    }
    // The balance as booked, over the job's own addition to the money row.
    crate::ui::status::set_balance(a.money.bank.balance);
    crate::ui::status::set_week_profit(a.week_profit());
    println!(
        "econ: delivery paid ${}: bank {before} -> {} ({:+}), xp {xp_before} -> {} ({:+}), level {}",
        r.payout,
        a.money.bank.balance,
        a.money.bank.balance - before,
        a.money.xp,
        r.xp.gained(),
        a.money.level(&a.defs)
    );
    Some((t.saved_delivery(&r), results_own_save))
}

/// With `--econ`, a stock save takes the account's money and XP at request time.
pub(crate) fn save_money() -> Option<SaveMoney> {
    account().as_ref().map(SaveMoney::from_account)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Round numbers of our own, not the game's.
    fn defs() -> EconomyDefs {
        EconomyDefs { fixed_revenue: 600.0, revenue_coef_per_km: 0.9, reward_bonus_level: 0.01, exp_cargo_delivery: 1.0, level_xp: vec![200], ..Default::default() }
    }

    fn cargo() -> CargoPay {
        CargoPay { unit_reward_per_km: 0.5, ..Default::default() }
    }

    fn save() -> EconomyState {
        EconomyState { money: 1000, xp: 450, skills: Default::default(), game_time_min: 2 * 1440 + 600, loans: Vec::new(), loan_limit: 0, payment_timer_s: None, overdraft: false, overdraft_timer_s: 0.0, overdraft_warn_count: 0, screen_access: Vec::new(), flags: 0, job: None, offers: Vec::new(), driving_time: 0, garage_log: Vec::new() }
    }

    /// A job row of `units` over `km`: no urgency, no ferry.
    fn offer(units: u32, km: f64) -> Offer {
        let hit = wts_nav::query::Hit { edge: 0, s: 0.0, distance: 0.0, position: [0.0; 3] };
        Offer { cargo: String::new(), source: 0, dest: 0, trailer: 0, units, cargo_kg: 0.0, road_m: 0.0, map_km: km, pay: 0.0, urgency: 0, ferry_time: 0, ferry_price: 0, drawn: true, from: hit, to: hit, pickup: None, unload: None }
    }

    /// The stock numbers the worked examples of economy-complete.md B 3.5 and E08 use.
    fn stock() -> EconomyDefs {
        EconomyDefs { minimal_driver_salary: 350.0, driver_revenue_coef_per_km: 0.67, reward_bonus_level: 0.01, cargo_damage_cost: 5.0, cargo_damage_cost_factor: 0.04, exp_cargo_delivery: 1.0, exp_damaged_cargo: 5.0, exp_damaged_cargo_factor: 0.04, exp_park_bonus: [15.0, 40.0, 90.0], level_xp: vec![200], ..Default::default() }
    }

    #[test]
    fn a_fine_lowers_the_balance_and_can_overdraw() {
        let mut a = Account::new(stock(), Some(&save()));
        a.pay_fine(wts_rules::fines::OffenceKind::Speeding, 400);
        assert_eq!(a.money.bank.balance, 600);
        a.pay_fine(wts_rules::fines::OffenceKind::RedLight, 700);
        assert_eq!((a.money.bank.balance, a.money.bank.overdraft), (-100, true));
    }

    #[test]
    fn a_saved_job_keeps_its_take_minute() {
        let mut st = save();
        st.job = Some(wts_economy::save::SavedJob { cargo: "x".into(), kind: JobKind::Quick, units: 5, distance_km: 40, urgency: 0, ferry_price: 0, start_time: 2 * 1440 + 540, time_lower_limit: 0, time_upper_limit: 0, total_fines: 0 });
        let mut a = Account::new(stock(), Some(&st));
        let mut t = a.ticket(cargo(), &offer(5, 40.0));
        t.set_minutes_left(100);
        a.take(&mut t);
        assert_eq!(t.taken_min, Some(2 * 1440 + 540));
    }

    #[test]
    fn save_snapshot_keeps_account_balance_and_xp() {
        let mut account = Account::new(stock(), Some(&save()));
        let captured = SaveMoney::from_account(&account);
        account.money.bank.balance += 800;
        account.money.xp += 60;
        let next = SaveMoney::from_account(&account);
        let src = "SiiNunit\n{\neconomy : test.economy {\nexperience_points: 0\n}\nbank : test.bank {\nmoney_account: 0\n}\n}";
        let mut game = GameSave::from_text(wts_save::from_text::to_document(src).unwrap());
        let read = |game: &GameSave| {
            (game.int(game.bank().unwrap(), "money_account").unwrap(), game.int(game.first("economy").unwrap(), "experience_points").unwrap())
        };
        captured.apply(&mut game).unwrap();
        assert_eq!(read(&game), (1000, 450));
        next.apply(&mut game).unwrap();
        assert_eq!(read(&game), (1800, 510));
    }

    #[test]
    fn c_r1_parking_xp_and_save_log_use_the_accepted_unloading_spot() {
        use wts_freight::delivery::{Fit, Stage, TOLERANCE, step};

        let src = "SiiNunit\n{\nplayer : test.player {\ncurrent_job: test.job\nassigned_vehicles: null\n}\neconomy : test.economy {\ngame_time: 665\n}\nplayer_job : test.job {\n}\n}";
        let game = GameSave::from_text(wts_save::from_text::to_document(src).unwrap());
        for (flags, previous, automatic, bonus, parking) in [
            (Some(0xf1), Stage::Parked, false, 15, "1"),
            (Some(0x62), Stage::Parked, false, 40, "2"),
            (Some(0x63), Stage::Parked, false, 90, "3"),
            (Some(0x63), Stage::Parked, true, 0, "1"),
            (Some(0x63), Stage::Arrived, false, 90, "3"),
            (None, Stage::Parked, false, 0, "1"),
            (Some(0xf5), Stage::Parked, false, 0, "1"),
            (Some(0xf0), Stage::Parked, false, 0, "1"),
        ] {
            let dst = flags.map(|flags| Spot { position: [0.0; 3], heading: [0.0, 1.0], flags });
            let mut a = Account::new(stock(), None);
            let mut t = a.ticket(cargo(), &offer(52, 328.0));
            t.set_driven_km(1.0);
            let fit = dst.as_ref().map(|s| Fit::of(s, [0.0, 0.0], [0.0, -1.0]));
            if dst.as_ref().is_some_and(Spot::is_unload) {
                assert_eq!(step(previous, 0.0, fit, false, 0.0, &TOLERANCE), Stage::Delivered);
            }
            t.finish_parking(automatic, dst.as_ref());

            let r = a.book(&mut t, 665).unwrap();
            assert_eq!(r.xp.parking, bonus, "{flags:?} {previous:?} automatic={automatic}");
            let log = game.job_log_entry(&t.saved_delivery(&r)).unwrap().unwrap();
            assert_eq!(log.0[4], (1 + bonus).to_string());
            assert_eq!(log.0[11], parking);
            assert!(a.book(&mut t, 665).is_none());
            assert_eq!((a.money.xp, a.money.bank.balance), ((1 + bonus) as u64, r.payout));
        }
    }

    #[test]
    fn acceptance_first_job_san_diego_pays_564_and_0_xp() {
        // C 6.1: fruit_juic_t 0.88, 21 units, 24 km, driven 1.0 km, damage 2.7 %, parking skipped.
        let mut a = Account::new(stock(), None);
        let mut t = a.ticket(CargoPay { unit_reward_per_km: 0.88, fragility: 0.5, ..Default::default() }, &offer(21, 24.0));
        assert_eq!(t.pay, 647);
        t.set_driven_km(1.0);
        t.set_cargo_damage(0.027);
        assert!((t.job.cargo_damage_pct - 2.7).abs() < 1e-5);
        let r = a.book(&mut t, 665).unwrap();
        assert_eq!((r.payout, r.damage_deduction, r.xp.gained(), a.money.xp), (564, 83, 0, 0));
    }

    #[test]
    fn acceptance_bakersfield_pays_494_and_88_xp() {
        // C 6.2: stones 0.75, 7 units, 41 km, driven 48 km, medium parking.
        let mut a = Account::new(stock(), None);
        let mut t = a.ticket(CargoPay { unit_reward_per_km: 0.75, ..Default::default() }, &offer(7, 41.0));
        t.set_driven_km(48.0);
        t.job.parked = Some(wts_economy::delivery::Parked::Medium);
        let r = a.book(&mut t, 665).unwrap();
        assert_eq!((r.payout, r.xp.gained()), (494, 88));
    }

    #[test]
    fn acceptance_barstow_pays_4166_and_shows_9_h_51_min_at_815() {
        // economy-complete.md B 3.5, E06, E08: Barstow pays $4,166 and shows 9 h 51 min.
        // Utility Poles, 52 units, 0.334, 328 km, taken at minute 789 (B 3.5: upper 1406).
        let a = Account::new(stock(), None);
        let t = a.ticket(CargoPay { unit_reward_per_km: 0.334, ..Default::default() }, &offer(52, 328.0));
        assert_eq!(t.pay, 4166);
        let upper = 789 + window_minutes(328, 0, 0, 0);
        assert_eq!(upper, 1406);
        let mut line = String::new();
        crate::hud_stock::write_job_time(&mut line, upper - 815);
        assert_eq!(line, "9 h 51 min");
    }

    #[test]
    fn acceptance_deadlines_s1_939_and_the_houma_ferry_1038_1438() {
        // economy-complete.md B 3.2, B 3.5: S1 939 and the Houma ferry window.
        assert_eq!(600 + window_minutes(41, 0, 0, 0), 939);
        // Houma to Lake Charles: minute 831, 292 km, ferry 25 min, easy, 42 driving minutes.
        let rules = wts_freight::market::Rules::default();
        assert_eq!(wts_freight::market::earliest_start(&rules, 831, 292, 25, 0, 42), 1038);
        assert_eq!(831 + window_minutes(292, 25, 0, 42), 1438);
    }

    #[test]
    fn b3_the_window_reads_the_driving_minutes_then_a_company_truck_resets_them() {
        // economy-complete.md B 3.1, B 3.2: P is read before the company-truck reset.
        let mut a = Account::new(stock(), Some(&EconomyState { driving_time: 708, ..save() }));
        let mut t = a.ticket(cargo(), &offer(10, 538.0));
        a.take(&mut t);
        // B 3.5 `autosave_job_3`: P = 708 before the reset gives one sleep.
        assert_eq!(7966 + t.window.left as i64, 9386);
        assert_eq!(a.driving, 0);
        a.drive(0.6);
        a.drive(0.6);
        assert_eq!(a.driving, 1);
    }

    #[test]
    fn r11_the_week_figure_is_the_garage_log_pruned_at_14_days() {
        // hud-complete 6.1 R11, measured: 650 + 4640 = 5290.
        let mut a = Account::new(stock(), Some(&EconomyState { garage_log: vec![(0, 650), (1, 4640)], ..save() }));
        assert_eq!(a.week_profit(), 5290);
        a.log_profit(14, 100);
        assert_eq!(a.week_profit(), 4740);
    }

    #[test]
    fn delivery_books_the_quoted_pay_once() {
        let mut a = Account::new(defs(), Some(&save()));
        let mut t = a.ticket(cargo(), &offer(10, 100.9));
        let inputs = JobInputs { kind: JobKind::Quick, units: 10, distance_km: 100, urgency: 0, ferry_price: 0, cargo: cargo() };
        assert_eq!(t.pay, pay(&a.defs, &inputs, a.money.level(&a.defs), &a.money.skills).total());
        let r = a.book(&mut t, 700).unwrap();
        assert_eq!(r.payout, t.pay);
        assert_eq!(a.money.bank.balance, 1000 + t.pay);
        assert_eq!(a.money.xp, 450 + r.xp.gained() as u64);
        assert!(r.xp.gained() > 0);
        assert!(a.book(&mut t, 700).is_none());
        assert_eq!(a.money.bank.balance, 1000 + t.pay);
    }

    #[test]
    fn without_a_save_the_account_starts_empty() {
        let a = Account::new(defs(), None);
        assert_eq!((a.money.bank.balance, a.money.xp, a.game_min(None)), (0, 0, 0));
    }

    #[test]
    fn utility_poles_barstow_to_san_diego_pays_as_stock() {
        // The pay row of the same Barstow job is the quick price, not the freight market's $5,727.
        let a = Account::new(EconomyDefs { fixed_revenue: 600.0, revenue_coef_per_km: 0.9, ..stock() }, None);
        assert_eq!(a.ticket(CargoPay { unit_reward_per_km: 0.334, ..Default::default() }, &offer(52, 328.0)).pay, 4166);
    }

    #[test]
    fn the_job_time_counts_down_past_midnight_and_goes_negative() {
        assert_eq!(window_minutes(41, 0, 0, 0), 339); // measured take: minute 600, window to 939
        let mut c = Countdown { left: 90.0, hours: None };
        assert_eq!(c.step(Some(23.5)), 90);
        assert_eq!(c.step(Some(0.5)), 30);
        assert_eq!(c.step(Some(0.49)), 30);
        assert_eq!(c.step(Some(1.49)), -30);
    }

    #[test]
    fn game_minute_runs_forward_from_the_save() {
        let a = Account::new(defs(), Some(&save()));
        assert_eq!(a.game_min(Some(10.5)), 2 * 1440 + 630);
        assert_eq!(a.game_min(Some(1.0)), 3 * 1440 + 60);
    }
}

/// The fixed part of the last priced quick-job row (350 at stock settings), for the row's pay per distance.
static QUICK_FIXED: std::sync::atomic::AtomicI64 = std::sync::atomic::AtomicI64::new(350);

pub fn quick_fixed() -> f64 {
    QUICK_FIXED.load(std::sync::atomic::Ordering::Relaxed) as f64
}
