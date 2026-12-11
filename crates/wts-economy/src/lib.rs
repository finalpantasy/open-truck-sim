//! Player money (lane B1): job pay, delivery result, XP and level, bank, loans.
//!
//! Numbers come from the player's install at run time ([`defs::EconomyDefs`]); the rules follow
//! the behavior spec `economy.md`. The rules lane's money events go in through
//! [`bank::Bank::book_rules`]. Nothing here draws; the HUD reads [`Economy`] and the results.

pub mod abandon;
pub mod access;
pub mod bank;
pub mod coinsurance;
pub mod bankevents;
pub mod dealer;
pub mod dealer_values;
pub mod events;
pub mod deadline;
pub mod destinations;
pub mod defs;
pub mod delivery;
pub mod garage;
pub mod gates;
pub mod utilization;
pub mod drivers;
pub mod level;
pub mod newgame;
pub mod offernode;
pub mod used_stock;
pub mod pay;
pub mod results;
pub mod skills;
pub mod used;
pub mod save;
pub mod take;
pub mod takeflow;

pub use bank::Bank;
pub use defs::EconomyDefs;
pub use pay::{pay, CargoPay, JobInputs, JobKind, PayParts, Skills};

/// The player's money state.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Economy {
    pub bank: Bank,
    pub xp: u64,
    pub skills: Skills,
}

impl Economy {
    pub fn from_save(s: &save::EconomyState) -> Self {
        let mut bank = Bank::new(s.money);
        // The next noon run is `game_time + payment_timer`; a timer of 0 or none means the next
        // 12:00 (spec 7.5). The save keeps seconds of the minute apart, so round to the minute.
        bank.next_run_min = Some(match s.payment_timer_s {
            Some(t) if t > 0.0 => s.game_time_min + (t / 60.0).round() as u32,
            _ => bank::next_noon(s.game_time_min),
        });
        bank.loans = s.loans.iter().map(bank::Loan::from_saved).collect();
        (bank.overdraft, bank.overdraft_timer_s, bank.overdraft_warn_count) = (s.overdraft, s.overdraft_timer_s, s.overdraft_warn_count);
        Economy { bank, xp: s.xp, skills: s.skills }
    }

    pub fn level(&self, d: &EconomyDefs) -> u32 {
        level::level(&d.level_xp, self.xp)
    }

    /// Pays a delivered job into the bank and adds its XP.
    pub fn deliver(&mut self, d: &EconomyDefs, r: &delivery::Delivered, game_min: u32) -> delivery::DeliveryResult {
        let out = delivery::deliver(d, r, self.level(d), &self.skills);
        self.bank.book(game_min, out.payout, bank::Reason::JobPay);
        // XP never falls below the start of the level the player had before the job (spec `skills.md` 0.2).
        let floor = level::xp_for(&d.level_xp, self.level(d));
        self.xp = (self.xp as i64 + out.xp.gained()).max(floor as i64) as u64;
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn delivery_pays_and_levels() {
        let d = defs::fixture::defs();
        let mut e = Economy { bank: Bank::new(1000), xp: 150, skills: Skills::default() };
        let r = delivery::Delivered {
            job: JobInputs { kind: JobKind::Quick, units: 16, distance_km: 500, urgency: 0, ferry_price: 0, cargo: CargoPay { unit_reward_per_km: 0.7, ..Default::default() } },
            distance_xp_km: 500.0,
            minutes_late: 0.0,
            cargo_damage_pct: 0.0,
            parked: None,
            double_trailer: false,
            parked_at_load: false,
        };
        let out = e.deliver(&d, &r, 60);
        // level 0 at 150 XP: no level bonus
        assert_eq!(out.payout, 350 + 3752);
        assert_eq!(e.bank.balance, 1000 + 4102);
        assert_eq!(e.xp, 650);
        assert_eq!(e.level(&d), 1);
    }
}
// Gate timing probe (gate-speed3): no code.
