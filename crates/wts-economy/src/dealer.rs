//! Truck dealer rules (spec `truck-dealer-complete.md`, "TDC"): when a purchase is allowed, what it
//! costs the bank, which garage slot the first truck takes, opening hours, the online lock. Only
//! settled rules (`[code]`, `[data]`, `[measured]`); open ones are stubs naming their id. Nothing
//! here draws or touches the save: [`wts_save`] writes the truck units (`save_buy.rs` in wts-app).

use crate::access::{Access, OwnVehicles};
use crate::bank::{Bank, Reason};

/// Section 2.3: `first_dealer_unlock_delay`, seconds `[data]`. The stock value, for tests; a run reads
/// it from the install (`tutorial_hints.rs` in wts-app).
pub const FIRST_DEALER_DELAY_S: f32 = 180.0;
/// Section 2.5: `truck_count_for_online` of the stock `economy_data.sii` `[data]`. The stock value;
/// [`online_unlocked`] takes the install's value.
pub const TRUCKS_FOR_ONLINE: u32 = 3;
/// Section 1 step 1 `[measured]`: money of a new profile.
pub const NEW_PROFILE_MONEY: i64 = 1_500;

/// Why a purchase is refused (sections 1.5, 6.1).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refused {
    /// List price above the bank balance (section 5.1: no loan step in the dealer).
    TooExpensive,
    /// Player level below the configuration's required level.
    LevelTooLow,
    /// "Sorry, you don't have any space left in your garages!"
    NoGarageSpace,
}

/// Section 1 step 5 / 4.1 / 5.1 (R10): Purchase is enabled when `price <= balance` and
/// `level >= required`. The level is tested first: 4.1 gives the button the text
/// "Available from Level N" whenever the level is too low, whatever the balance.
pub fn check_purchase(price: i64, required_level: u32, balance: i64, player_level: u32) -> Result<(), Refused> {
    if player_level < required_level {
        return Err(Refused::LevelTooLow);
    }
    if price > balance {
        return Err(Refused::TooExpensive);
    }
    Ok(())
}

/// Section 6.1 (R16): vehicle slots of one owned garage by size.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GarageSize {
    Tiny,
    Small,
    Large,
}

impl GarageSize {
    /// Tiny 1, small 3, large 5.
    pub fn vehicle_slots(self) -> usize {
        match self {
            GarageSize::Tiny => 1,
            GarageSize::Small => 3,
            GarageSize::Large => 5,
        }
    }
}

/// Section 6.1: the first free slot index of a garage whose slots are `occupied` (true = taken), or
/// `None` when every slot of its size is taken. Section 6.2 says only "a free vehicle slot of the
/// HQ garage" for the first truck; the lowest index is what `wts_save`'s `buy_first_truck` takes
/// (its step 6), not a rule this spec states.
pub fn first_free_slot(size: GarageSize, occupied: &[bool]) -> Option<usize> {
    (0..size.vehicle_slots()).find(|&i| !occupied.get(i).copied().unwrap_or(false))
}

/// Section 6.1: any free vehicle slot in any owned garage (`(size, occupied)` pairs). The caller
/// passes owned garages only (status bit 2 set).
pub fn has_free_slot(garages: &[(GarageSize, Vec<bool>)]) -> bool {
    garages.iter().any(|(s, o)| first_free_slot(*s, o).is_some())
}

/// The state a purchase needs (the HUD or UI fills it from the save and the economy).
#[derive(Clone, Copy, Debug)]
pub struct Buyer {
    pub player_level: u32,
    pub game_min: u32,
    pub free_slot: bool,
}

/// Section 7.7 (R21): checks, then `bank.money_account -= price` with a history line. The save-side
/// writes (truck units, `owned_trucks`, garage slot, `my_vehicles[0]`) are `wts_save`'s
/// `buy_first_truck`; call this first and that only when it returns `Ok`.
pub fn pay_for_truck(bank: &mut Bank, b: &Buyer, price: i64, required_level: u32) -> Result<(), Refused> {
    check_purchase(price, required_level, bank.balance, b.player_level)?;
    if !b.free_slot {
        return Err(Refused::NoGarageSpace);
    }
    bank.book(b.game_min, -price, Reason::TruckPurchase);
    Ok(())
}

/// Section 8 + `job-offers.md` 5a.3: after the buy the own-truck rules run (Freight Market,
/// External Contracts) and `overview.compman_w`, the Truck Manager and the recruitment map open.
pub fn truck_bought(access: &mut Access, own: OwnVehicles) {
    access.own_vehicles(OwnVehicles { truck: true, ..own });
    access.truck_acquired();
    access.unlock("overview.compman_w");
}

/// Section 2.4 (R05): open when `floor(m/1440) mod 7 != 6` and `480 <= m mod 1440 < 1080`. Gates
/// the drive-in prompt only; "Visit selected dealer" opens the showroom at any hour.
pub fn is_open(game_min: u32) -> bool {
    game_min / 1440 % 7 != 6 && (480..1080).contains(&(game_min % 1440))
}

/// Section 2.5 (R07): "Buy online" needs `player.trucks` count at least `truck_count_for_online`
/// (`economy_data.sii`; 3 in stock, [`TRUCKS_FOR_ONLINE`]).
pub fn online_unlocked(trucks_owned: u32, truck_count_for_online: u32) -> bool {
    trucks_owned >= truck_count_for_online
}

/// Section 2.3 step 3: the brand is the Truck Preference value cut at the first underscore; empty
/// matches no dealer.
pub fn brand_of_preference(pref: &str) -> &str {
    pref.split('_').next().unwrap_or("")
}

/// Section 6.3 step 4 (R19): Confirm is enabled only with a garage and a free slot selected.
pub fn confirm_enabled(garage_selected: bool, slot_selected: bool, slot_free: bool) -> Result<(), &'static str> {
    if !garage_selected {
        return Err("Please, select a garage to continue.");
    }
    if !slot_selected || !slot_free {
        return Err("Please, select an available slot to continue.");
    }
    Ok(())
}

/// STUB R31 (TDC-2): which garage and slot the choice screen preselects is not read.
pub const R31_PRESELECT_OPEN: &str = "R31 TDC-2";
/// STUB R27 (TDC-3): stock offer list order; until closed, file order per archive (section 10.4).
pub const R27_ORDER_OPEN: &str = "R27 TDC-3";
/// STUB R34 (TDC-4): the `trucks_bought_online` counter; a dealer-visit purchase leaves it 0 (7.6).
pub const R34_ONLINE_COUNTER_OPEN: &str = "R34 TDC-4";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn td_5_1_purchase_gate() {
        // section 5.3: 131,500 cash buys volvo_vnl2018_300 at 126,705; 112,506 needs 111,006 more than 1,500.
        assert_eq!(check_purchase(126_705, 0, 131_500, 0), Ok(()));
        assert_eq!(check_purchase(126_705, 0, 1_500, 0), Err(Refused::TooExpensive));
        assert_eq!(check_purchase(126_705, 0, 126_705, 0), Ok(()));
        assert_eq!(check_purchase(100, 3, 1_000, 2), Err(Refused::LevelTooLow));
        assert_eq!(check_purchase(100, 3, 1_000, 3), Ok(()));
        // 4.1: too low a level names the level even when the money is short too.
        assert_eq!(check_purchase(2_000, 3, 1_000, 2), Err(Refused::LevelTooLow));
    }

    #[test]
    fn td_7_7_bank_falls_by_exactly_the_price() {
        let mut bank = Bank::new(131_500);
        let b = Buyer { player_level: 0, game_min: 100, free_slot: true };
        pay_for_truck(&mut bank, &b, 126_705, 0).unwrap();
        assert_eq!(bank.balance, 4_795);
        assert!(!bank.overdraft);
        assert_eq!(bank.history.len(), 1);
        assert_eq!(bank.history[0].amount, -126_705);
    }

    #[test]
    fn td_5_1_refused_purchase_leaves_the_bank_alone() {
        let mut bank = Bank::new(NEW_PROFILE_MONEY);
        let b = Buyer { player_level: 0, game_min: 0, free_slot: true };
        assert_eq!(pay_for_truck(&mut bank, &b, 112_506, 0), Err(Refused::TooExpensive));
        assert_eq!(bank.balance, 1_500);
        assert!(bank.history.is_empty());
    }

    #[test]
    fn td_6_1_no_space_refuses_and_slot_counts() {
        let mut bank = Bank::new(200_000);
        let b = Buyer { player_level: 0, game_min: 0, free_slot: false };
        assert_eq!(pay_for_truck(&mut bank, &b, 126_705, 0), Err(Refused::NoGarageSpace));
        assert_eq!(bank.balance, 200_000);
        assert_eq!([GarageSize::Tiny, GarageSize::Small, GarageSize::Large].map(GarageSize::vehicle_slots), [1, 3, 5]);
        assert_eq!(first_free_slot(GarageSize::Small, &[true, false, true]), Some(1));
        assert_eq!(first_free_slot(GarageSize::Tiny, &[true]), None);
        assert!(!has_free_slot(&[(GarageSize::Tiny, vec![true])]));
        assert!(has_free_slot(&[(GarageSize::Tiny, vec![true]), (GarageSize::Large, vec![])]));
    }

    /// Section 8 and 5a.3: no truck, Freight Market locked; buy; it opens.
    #[test]
    fn td_8_buying_the_first_truck_unlocks_the_freight_market() {
        let mut access = Access::new_profile();
        access.on_load(OwnVehicles::default());
        assert!(access.is_locked("jobs.company"));
        assert!(access.is_locked("screen.truckman"));

        let mut bank = Bank::new(131_500);
        let b = Buyer { player_level: 0, game_min: 600, free_slot: true };
        pay_for_truck(&mut bank, &b, 126_705, 0).unwrap();
        truck_bought(&mut access, OwnVehicles::default());
        assert!(!access.is_locked("jobs.company"));
        assert!(!access.is_locked("screen.truckman"));
        assert!(!access.is_locked("screen.recruit_map"));
        assert!(!access.is_locked("overview.compman_w"));
        // Reloading the save with the truck owned keeps it open (rule 1 then 2).
        access.on_load(OwnVehicles { truck: true, ..Default::default() });
        assert!(!access.is_locked("jobs.company"));
        // A refused buy leaves it locked.
        let mut a2 = Access::new_profile();
        a2.on_load(OwnVehicles::default());
        let mut poor = Bank::new(1_500);
        assert!(pay_for_truck(&mut poor, &b, 126_705, 0).is_err());
        assert!(a2.is_locked("jobs.company"));
    }

    #[test]
    fn td_2_4_opening_hours() {
        assert!(is_open(480));
        assert!(!is_open(479));
        assert!(is_open(1079));
        assert!(!is_open(1080));
        assert!(is_open(5 * 1440 + 600));
        assert!(!is_open(6 * 1440 + 600), "day index 6 is closed");
        assert!(is_open(7 * 1440 + 600));
    }

    #[test]
    fn td_2_5_and_2_3_small_rules() {
        assert!(!online_unlocked(2, TRUCKS_FOR_ONLINE) && online_unlocked(3, TRUCKS_FOR_ONLINE));
        assert_eq!(brand_of_preference("volvo_vnr_e"), "volvo");
        assert_eq!(brand_of_preference(""), "");
        assert_eq!(FIRST_DEALER_DELAY_S, 180.0);
        assert_eq!(confirm_enabled(false, true, true), Err("Please, select a garage to continue."));
        assert_eq!(confirm_enabled(true, true, false), Err("Please, select an available slot to continue."));
        assert_eq!(confirm_enabled(true, true, true), Ok(()));
    }
}
