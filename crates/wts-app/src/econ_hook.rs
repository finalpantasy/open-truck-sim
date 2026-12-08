//! `ots play --econ`: the money of `wts-economy` (behavior spec `economy.md`) wired into play.
//!
//! The bank, XP and skills start from the stock save of `--profile` (`Economy::from_save`), a job
//! taken in this run is priced by the stock formula instead of the freight crate's own, its
//! delivery goes into the bank and XP (`Economy::deliver`, which books into the `Bank`), and
//! every stock save `ots` writes carries both.
//!
//! What our jobs do not have yet, and so go in as nothing: urgency (all offers are the easy
//! window), ferry price, deadline, cargo damage and the parking XP bonus. The first job of a
//! new profile is paid as a Quick Job (company truck and trailer, spec `first-job.md` corrections), so every
//! job under --econ is priced with the quick job table.

use std::sync::Mutex;

use anyhow::{Context, Result};
use wts_economy::delivery::{Delivered, DeliveryResult};
use wts_economy::save::EconomyState;
use wts_economy::{pay, CargoPay, Economy, EconomyDefs, JobInputs, JobKind};
use wts_formats::vfs::Vfs;
use wts_freight::defs::Cargo;
use wts_save::bsii::Value;
use wts_save::game::GameSave;

/// The player's money of this run; `None` without `--econ`.
static ACCOUNT: Mutex<Option<Account>> = Mutex::new(None);

struct Account {
    defs: EconomyDefs,
    money: Economy,
    /// The save's game minute at load, 0 without one.
    start_min: u32,
}

/// A job's price, kept on the job until its delivery is booked.
pub struct Ticket {
    /// What the offer shows.
    pub pay: i64,
    job: Delivered,
    booked: bool,
}

fn account() -> std::sync::MutexGuard<'static, Option<Account>> {
    ACCOUNT.lock().unwrap_or_else(|e| e.into_inner())
}

fn cargo_pay(c: &Cargo) -> CargoPay {
    CargoPay { unit_reward_per_km: c.unit_reward_per_km, fragility: c.fragility, valuable: c.valuable, adr_class: c.adr_class }
}

impl Account {
    fn new(defs: EconomyDefs, save: Option<&EconomyState>) -> Self {
        let money = save.map_or_else(Economy::default, Economy::from_save);
        Account { defs, money, start_min: save.map_or(0, |s| s.game_time_min) }
    }

    fn ticket(&self, cargo: CargoPay, units: u32, map_km: f64) -> Ticket {
        // Stock keeps a job's distance in whole kilometres.
        let km = map_km.max(0.0) as u32;
        let inputs = JobInputs { kind: JobKind::Quick, units, distance_km: km, urgency: 0, ferry_price: 0, cargo };
        let total = pay(&self.defs, &inputs, self.money.level(&self.defs), &self.money.skills).total();
        let job = Delivered { job: inputs, distance_xp_km: km as f32, minutes_late: 0.0, cargo_damage_pct: 0.0, parked: None, double_trailer: false, parked_at_load: false };
        Ticket { pay: total, job, booked: false }
    }

    /// Books a ticket's delivery; `None` when it is booked already.
    fn book(&mut self, t: &mut Ticket, game_min: u32) -> Option<DeliveryResult> {
        if std::mem::replace(&mut t.booked, true) {
            return None;
        }
        Some(self.money.deliver(&self.defs, &t.job, game_min))
    }

    /// The world clock's hour as a game minute at or after the save's.
    fn game_min(&self, hours: Option<f32>) -> u32 {
        let Some(h) = hours else { return self.start_min };
        let day = self.start_min - self.start_min % 1440;
        let m = day + (h.rem_euclid(24.0) * 60.0) as u32;
        if m < self.start_min { m + 1440 } else { m }
    }

    /// Writes the balance and the XP into a stock save.
    fn write(&self, game: &mut GameSave) -> Result<()> {
        let err = |e: wts_save::game::Error| anyhow::anyhow!("{e}");
        game.set_money(self.money.bank.balance).map_err(err)?;
        let unit = game.first("economy").map_err(err)?;
        let xp = self.money.xp;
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
    let m = &a.money;
    println!("econ: bank {} | xp {} level {} | skills {:?}", m.bank.balance, m.xp, m.level(&a.defs), m.skills);
    crate::ui::status::set_balance(m.bank.balance);
    *account() = Some(a);
    Ok(())
}

/// `--econ --new-career`: a new career's account (`first-job.md` 9.8): the money of the install's
/// `/def/initial_save/normal/game.sii` (`money_account`, 1500 in stock), XP 0, skills 0, the clock at minute 600.
pub fn start_new_career(vfs: &Vfs) -> Result<()> {
    let defs = EconomyDefs::load(vfs);
    let text = vfs.read("/def/initial_save/normal/game.sii").map(|b| String::from_utf8_lossy(&b).into_owned()).context("econ: /def/initial_save/normal/game.sii")?;
    let money = wts_economy::newgame::text_field(&text, "money_account").context("econ: the initial save has no money_account")?;
    let (econ, _) = wts_economy::newgame::new_career(money);
    let a = Account { defs, money: econ, start_min: wts_economy::newgame::START_MINUTE };
    println!("econ: new career: bank {} | xp {} | minute {}", a.money.bank.balance, a.money.xp, a.start_min);
    crate::ui::status::set_balance(a.money.bank.balance);
    *account() = Some(a);
    Ok(())
}

/// The price of a job being set up; `None` without `--econ`.
pub fn quote(cargo: Option<&Cargo>, units: u32, map_km: f64) -> Option<Ticket> {
    let t = account().as_ref().zip(cargo).map(|(a, c)| a.ticket(cargo_pay(c), units, map_km))?;
    let j = &t.job.job;
    println!("econ: job priced at ${} ({} units, {} km, unit reward {} per km, {:?})", t.pay, j.units, j.distance_km, j.cargo.unit_reward_per_km, j.kind);
    Some(t)
}

/// Once a frame: a delivered job's pay and XP go into the account, once.
pub fn frame(ticket: Option<&mut Ticket>, delivered: bool, hours: Option<f32>) {
    let Some(t) = ticket.filter(|t| delivered && !t.booked) else { return };
    let mut guard = account();
    let Some(a) = guard.as_mut() else { return };
    let (before, xp_before, minute) = (a.money.bank.balance, a.money.xp, a.game_min(hours));
    let level_before = a.money.level(&a.defs);
    let Some(r) = a.book(t, minute) else { return };
    crate::career_hook::delivered(&a.defs, &t.job, &r, (level_before, a.money.level(&a.defs)), xp_before, a.money.skills, minute); // career hook: the results screen
    // The balance as booked, over the job's own addition to the money row.
    crate::ui::status::set_balance(a.money.bank.balance);
    // The save's delivery_log and profit_log take this at the next stock write (save-delivery.md 2).
    let parking = match t.job.parked {
        Some(wts_economy::delivery::Parked::Hard) => 3,
        Some(wts_economy::delivery::Parked::Medium) => 2,
        _ => 1,
    };
    crate::save::note_delivery(wts_save::game::DeliveryResult {
        xp: r.xp.gained().max(0),
        pay: r.payout,
        pay_before: r.payout + r.late_deduction + r.damage_deduction,
        cargo_damage: (wts_economy::delivery::counted_damage(t.job.cargo_damage_pct) / 100.0).clamp(0.0, 1.0),
        parking,
        teleported: false,
    });
    println!(
        "econ: delivery paid ${}: bank {before} -> {} ({:+}), xp {xp_before} -> {} ({:+}), level {}",
        r.payout,
        a.money.bank.balance,
        a.money.bank.balance - before,
        a.money.xp,
        r.xp.gained(),
        a.money.level(&a.defs)
    );
}

/// Save hook (save.rs): with `--econ`, a stock save being written takes the account's money and XP.
pub fn apply(game: &mut GameSave) -> Result<()> {
    account().as_ref().map_or(Ok(()), |a| a.write(game))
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
        EconomyState { money: 1000, xp: 450, skills: Default::default(), game_time_min: 2 * 1440 + 600, loans: Vec::new(), loan_limit: 0, payment_timer_s: None, screen_access: Vec::new(), flags: 0, job: None, offers: Vec::new() }
    }

    #[test]
    fn delivery_books_the_quoted_pay_once() {
        let mut a = Account::new(defs(), Some(&save()));
        let mut t = a.ticket(cargo(), 10, 100.9);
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
    fn game_minute_runs_forward_from_the_save() {
        let a = Account::new(defs(), Some(&save()));
        assert_eq!(a.game_min(Some(10.5)), 2 * 1440 + 630);
        assert_eq!(a.game_min(Some(1.0)), 3 * 1440 + 60);
    }
}
