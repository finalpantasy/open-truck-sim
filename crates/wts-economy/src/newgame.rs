//! The economy side of a new career (spec `new-game.md` 4, `first-job.md` 1): the starting state and the router
//! that decides which screen a loaded profile goes to. Numbers come from the player's install
//! (`/def/initial_save/normal/game.sii`), never from here.

use crate::access::{self, Access};
use crate::Economy;
use crate::bank::Bank;
use crate::pay::Skills;

/// Game minute a new career starts at (`game_time` of the initial save, spec `first-job.md` 2.3).
pub const START_MINUTE: u32 = 600;

/// `player.flags` bit 5 (value 32): set at the end of the garage intro after Company Branding (`new-game.md` 4.1).
pub const FLAG_BRANDING_DONE: u32 = 32;

/// `player.flags` bit 6 (value 64): set by the after-intro event that opens the home screen (firstjob-complete E R30).
pub const FLAG_AFTER_INTRO: u32 = 64;

/// The first value of `field` in a text save (`bank.money_account: 1500`), as a whole number.
pub fn text_field(text: &str, field: &str) -> Option<i64> {
    text.lines().find_map(|l| {
        let (k, v) = l.trim().split_once(':')?;
        (k.trim() == field).then(|| v.trim().parse().ok()).flatten()
    })
}

/// A new career before anything is bought: the initial save's money, no XP, no loans, the starter lock list.
pub fn new_career(initial_money: i64) -> (Economy, Access) {
    let econ = Economy { bank: Bank::new(initial_money), xp: 0, skills: Skills::default() };
    (econ, Access::new_profile())
}

/// What the start router sees of a loaded profile.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Profile {
    /// `player.hq_city`; empty when none is chosen or the saved one no longer exists.
    pub hq_city: String,
    /// Profile `brand` (the Truck Preference's `truck_desktop` file name, e.g. `volvo_vnr_e`).
    pub brand: String,
    pub flags: u32,
    pub company_name: String,
    pub company_logo: String,
}

/// The screen a load goes to, checked in this order after every load (`new-game.md` 4.1 step 3). The re-park
/// check does not apply to a new career.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Start {
    SelectHq,
    TruckPreference,
    CompanyBranding,
    /// Bit 3 set, bit 5 clear, name and logo set (quit during the garage intro): the intro plays again
    /// (`first-job.md` 9.7 step 4, 9.8 gap 6).
    GarageIntro,
    Enter,
}

pub fn start_router(p: &Profile) -> Start {
    if p.hq_city.is_empty() {
        Start::SelectHq
    } else if p.brand.is_empty() {
        Start::TruckPreference
    } else if p.flags & access::FLAG_FIRST_JOB_PAST != 0 && p.flags & FLAG_BRANDING_DONE == 0 && (p.company_name.is_empty() || p.company_logo.is_empty()) {
        Start::CompanyBranding
    } else if p.flags & access::FLAG_FIRST_JOB_PAST != 0 && p.flags & FLAG_BRANDING_DONE == 0 {
        Start::GarageIntro
    } else {
        Start::Enter
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_career_starts_with_the_initial_save_money_and_the_starter_locks() {
        let money = text_field("SiiNunit\n{\nbank : _nameless.1 {\n money_account: 1500\n}\n}", "money_account").unwrap();
        let (e, a) = new_career(money);
        assert_eq!((e.bank.balance, e.xp), (1500, 0));
        assert_eq!(a.saved().len(), 38);
        assert_eq!(START_MINUTE, 600);
    }

    #[test]
    fn the_router_asks_for_hq_then_truck_then_branding() {
        let mut p = Profile::default();
        assert_eq!(start_router(&p), Start::SelectHq);
        p.hq_city = "san_diego".into();
        assert_eq!(start_router(&p), Start::TruckPreference);
        p.brand = "volvo_vnr_e".into();
        assert_eq!(start_router(&p), Start::Enter);
        // branding only after the first job (bit 3), until bit 5 is set
        p.flags = access::FLAG_FIRST_JOB_PAST;
        assert_eq!(start_router(&p), Start::CompanyBranding);
        p.company_name = "Acme".into();
        p.company_logo = "logo_1".into();
        assert_eq!(start_router(&p), Start::GarageIntro);
        p.flags |= FLAG_BRANDING_DONE;
        assert_eq!(start_router(&p), Start::Enter);
        p.flags &= !FLAG_BRANDING_DONE;
        p.company_name.clear();
        p.flags |= FLAG_BRANDING_DONE;
        assert_eq!(start_router(&p), Start::Enter);
    }
}
