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

/// truck-dealer-complete.md 1, 4.1, 5, R10: Purchase is enabled when `price <= balance` and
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

/// truck-dealer-complete.md 6.1, R16: vehicle slots of one owned garage by size.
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

/// truck-dealer-complete.md 6.1, 6.2: the first free slot index of a garage whose slots are `occupied` (true = taken), or
/// `None` when every slot of its size is taken. Section 6.2 says only "a free vehicle slot of the
/// HQ garage" for the first truck; the lowest index is what `wts_save`'s `buy_first_truck` takes
/// (its step 6), not a rule this spec states.
pub fn first_free_slot(size: GarageSize, occupied: &[bool]) -> Option<usize> {
    (0..size.vehicle_slots()).find(|&i| !occupied.get(i).copied().unwrap_or(false))
}

/// truck-dealer-complete.md 6.1, R16: any free vehicle slot in any owned garage (`(size, occupied)` pairs). The caller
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

/// truck-dealer-complete.md 7, R21, R23: checks, then `bank.money_account -= price` with a history line. The save-side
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

/// truck-dealer-complete.md 8, R24, R25 and `job-offers.md` 5a.3: after the buy the own-truck rules run (Freight Market,
/// External Contracts) and `overview.compman_w`, the Truck Manager and the recruitment map open.
pub fn truck_bought(access: &mut Access, own: OwnVehicles) {
    access.own_vehicles(OwnVehicles { truck: true, ..own });
    access.truck_acquired();
    access.unlock("overview.compman_w");
}

/// truck-dealer-complete.md 2.4, R5: open when `floor(m/1440) mod 7 != 6` and `480 <= m mod 1440 < 1080`. Gates
/// the drive-in prompt only; "Visit selected dealer" opens the showroom at any hour.
pub fn is_open(game_min: u32) -> bool {
    game_min / 1440 % 7 != 6 && (480..1080).contains(&(game_min % 1440))
}

/// truck-dealer-complete.md 2.5, R7: "Buy online" needs `player.trucks` count at least `truck_count_for_online`
/// (`economy_data.sii`; 3 in stock, [`TRUCKS_FOR_ONLINE`]).
pub fn online_unlocked(trucks_owned: u32, truck_count_for_online: u32) -> bool {
    trucks_owned >= truck_count_for_online
}

/// truck-dealer-complete.md 2.3, R4 step 3: the brand is the Truck Preference value cut at the first underscore; empty
/// matches no dealer.
pub fn brand_of_preference(pref: &str) -> &str {
    pref.split('_').next().unwrap_or("")
}

/// truck-dealer-complete.md 6.3, R19 step 4: Confirm is enabled only with a garage and a free slot selected.
pub fn confirm_enabled(garage_selected: bool, slot_selected: bool, slot_free: bool) -> Result<(), &'static str> {
    if !garage_selected {
        return Err("Please, select a garage to continue.");
    }
    if !slot_selected || !slot_free {
        return Err("Please, select an available slot to continue.");
    }
    Ok(())
}

/// STUB truck-dealer-complete.md R31 (TDC-2): which garage and slot the choice screen preselects is not read.
pub const R31_PRESELECT_OPEN: &str = "R31 TDC-2";
/// STUB truck-dealer-complete.md R27 (TDC-3): stock offer list order; until closed, file order per archive (section 10.4).
pub const R27_ORDER_OPEN: &str = "R27 TDC-3";
/// STUB truck-dealer-complete.md R34 (TDC-4): the `trucks_bought_online` counter; a dealer-visit purchase leaves it 0 (7.6).
pub const R34_ONLINE_COUNTER_OPEN: &str = "R34 TDC-4";

// ---- truck-dealer-complete.md settled rules, second batch -------------------------------------------------

/// truck-dealer-complete.md 3.1, R13 `[code]`: the condition shown on a used offer, 1 (worst) to 5 (best). `s` is
/// [`crate::dealer_values::cond_scalar`]; the state is `5 - i` for the first `i` in 0..=3 with `s < thr[i]`
/// (thresholds 0.1, 0.2, 0.3, 0.4), else 1.
pub fn condition_state(s: f32) -> u8 {
    const THR: [f32; 4] = [0.1, 0.2, 0.3, 0.4];
    THR.iter().position(|&t| s < t).map_or(1, |i| 5 - i as u8)
}

/// truck-dealer-complete.md 4.1, R10 `[code]`: the text on Purchase and Trade In when the level is too low.
pub fn level_lock_text(required_level: u32, player_level: u32) -> Option<String> {
    (player_level < required_level).then(|| format!("Available from Level {required_level}"))
}

/// What Trade In does (truck-dealer-complete.md 4.1, 5 item 4, R11 `[code]`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TradeIn {
    /// Refused on a job: "We are sorry, but it takes a while to process a new purchase ..."
    OnJob,
    /// No trade-in value (no own truck) or level too low or the difference is above the balance.
    Disabled,
    /// Enabled; `amount = price - value` (negative: the player receives money).
    Enabled { amount: i64 },
}

/// The text of [`TradeIn::OnJob`] (truck-dealer-complete.md 5 item 4 `[data]`).
pub const TRADE_IN_ON_JOB_TEXT: &str = "We are sorry, but it takes a while to process a new purchase and we don't want to hold you up while you're working. Please, come back later if you wish to exchange your truck.";

/// truck-dealer-complete.md 4.1, 5 item 4, R11: Trade In is enabled when a trade-in value exists, the level
/// is enough and `price - value <= balance`; the job refusal comes first.
pub fn trade_in(price: i64, value: Option<i64>, required_level: u32, player_level: u32, balance: i64, on_job: bool) -> TradeIn {
    if on_job {
        return TradeIn::OnJob;
    }
    match value {
        Some(v) if player_level >= required_level && price - v <= balance => TradeIn::Enabled { amount: price - v },
        _ => TradeIn::Disabled,
    }
}

/// One dealer as the first-dealer pick sees it (truck-dealer-complete.md 2.3 step 4).
#[derive(Clone, Debug, PartialEq)]
pub struct DealerSite {
    pub city: String,
    pub brand: String,
    /// Squared straight-line distance from the player, supplied by the caller (2.3 step 4 does not say 2D or 3D).
    pub dist_sq: f64,
    /// The dealer's city carries the HQ city's country flag.
    pub in_hq_country: bool,
}

/// truck-dealer-complete.md 2.3 steps 3 and 4, R3, R4 `[code]`: the dealer the first-dealer mail names. Candidates are the
/// dealers of the profile's brand (empty brand matches none); two winners are kept, the nearest in the HQ city's
/// country and the nearest overall, and the first wins when it exists. A tie in distance keeps the earlier dealer in
/// list order (the spec does not read the tie rule: reader question 12-10 unquarantine/dealer).
pub fn first_dealer_pick<'a>(brand: &str, dealers: &'a [DealerSite]) -> Option<&'a DealerSite> {
    if brand.is_empty() {
        return None;
    }
    let nearest = |only_country: bool| {
        let mut best: Option<&DealerSite> = None;
        for d in dealers.iter().filter(|d| d.brand == brand && (!only_country || d.in_hq_country)) {
            if best.map_or(true, |b| d.dist_sq < b.dist_sq) {
                best = Some(d);
            }
        }
        best
    };
    nearest(true).or_else(|| nearest(false))
}

/// truck-dealer-complete.md 2.3 step 1, R3 `[code]`: the countdown is armed when the player has a truck job and at least
/// one truck delivery is done.
pub fn first_dealer_armed(has_truck_job: bool, truck_deliveries: u32) -> bool {
    has_truck_job && truck_deliveries >= 1
}

/// truck-dealer-complete.md 2.3 step 6, R3 `[code]`: the event is dropped when registry key 5 is set or when
/// `unlocked_dealers` already holds a city of the brand (`unlocked_brands`: the brand of each unlocked city).
pub fn first_dealer_dropped(registry_key5: bool, unlocked_brands: &[&str], brand: &str) -> bool {
    registry_key5 || unlocked_brands.contains(&brand)
}

/// truck-dealer-complete.md 2.2 step 3, R2 `[code]`: entering the unlock trigger of a still-locked dealer appends its
/// city and returns the HUD text; an unlocked one does nothing.
pub fn discover_dealer(unlocked: &mut Vec<String>, city: &str, brand_name: &str) -> Option<String> {
    if unlocked.iter().any(|c| c == city) {
        return None;
    }
    unlocked.push(city.to_string());
    Some(format!("{brand_name} truck dealer discovered!"))
}

/// truck-dealer-complete.md 2.4, R5 `[data]`: the closed text with the two hours filled in.
pub fn closed_text(start: &str, end: &str) -> String {
    format!("The truck dealer is closed. Opening hours: Monday - Saturday {start} - {end}")
}

/// Where the player ends up after the first truck (truck-dealer-complete.md 6.2, R17 `[code]` + `[measured]`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FirstTruck {
    /// Truck mode on an assigned job truck: stays in it, the truck goes to the HQ.
    DeliverToHq,
    /// Bus or car mode with a city text: the switch question.
    SwitchQuestion,
    /// Otherwise: put in the new truck at the dealer's spot.
    PutInTruck,
}

/// truck-dealer-complete.md 6.2, R17.
pub fn first_truck_outcome(truck_mode_on_job_truck: bool, bus_or_car_mode_with_city: bool) -> FirstTruck {
    if truck_mode_on_job_truck {
        FirstTruck::DeliverToHq
    } else if bus_or_car_mode_with_city {
        FirstTruck::SwitchQuestion
    } else {
        FirstTruck::PutInTruck
    }
}

/// The message of a first truck (truck-dealer-complete.md 6.2, R17, R20 `[data]`); the switch question needs `$CITY$`.
pub fn first_truck_text(o: FirstTruck, city: &str) -> String {
    match o {
        FirstTruck::DeliverToHq => "Thank you for buying your first truck from us! We will deliver it to your headquarters where you can pick it up after you finish your current job.".into(),
        FirstTruck::SwitchQuestion => format!("Do you want to switch to your new truck in {city}?"),
        FirstTruck::PutInTruck => "Thank you for buying your first truck from us! Please, come again!".into(),
    }
}

/// The placement case of a later truck (truck-dealer-complete.md 6.3 step 6, 6.4).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LaterTruck {
    /// Driving the new truck and the old one is sent to a garage.
    DriveSendOld,
    /// Driving the new truck, no old truck to send.
    DriveNoOld,
    /// The new truck is delivered to a garage (no drive: a job, "No", or online).
    Deliver,
    /// Trade-in.
    TradeIn,
}

/// truck-dealer-complete.md 6.3 step 6, 6.4, R18, R20 `[data]`: the confirmation text (`$TRUCK$` for a trade-in), and with
/// `insured` (the bank data has an insurance block; stock always) the insurance sentence of step 7.
pub fn later_truck_text(c: LaterTruck, city: &str, truck: &str, insured: bool) -> String {
    let mut t = match c {
        LaterTruck::DriveSendOld => format!("Thank you for your purchase. Enjoy your new truck! We will take your old one to your garage in {city} right away."),
        LaterTruck::DriveNoOld => "Thank you for your purchase. Enjoy your new truck!".to_string(),
        LaterTruck::Deliver => format!("Thank you for your purchase. We will deliver your newly bought truck to your garage in {city} immediately."),
        LaterTruck::TradeIn => format!("Congratulations! You successfully traded your old truck for a brand new {truck}. It's been a pleasure doing business with you!"),
    };
    if insured {
        t.push_str(" Please note that all trucks bought here have regular insurance paid already.");
    }
    t
}

/// truck-dealer-complete.md 6.3 step 2, R18 `[code]`: the drive question is skipped on a truck, bus or car job.
pub fn drive_question_asked(on_truck_bus_or_car_job: bool) -> bool {
    !on_truck_bus_or_car_job
}

/// truck-dealer-complete.md 4.4, 13.4, R26 `[data]` + `[code]`: the level that unlocks `truck.upgrades` (or the trailer
/// shop): the smallest value over the union of the base `unlock_levels` file and every suffix file (`levels` = all values of
/// all files). `None` when no file lists a level.
pub fn upgrade_shop_level(levels: &[u32]) -> Option<u32> {
    levels.iter().copied().min()
}

/// truck-dealer-complete.md 12.1 items 1 and 2, R35 `[code]`: the three text fields of the left panel as numbers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PriceLines {
    /// Configurator: Original price, Additional price (negative when cheaper), New total.
    Configurator { original: i64, additional: i64, new_total: i64 },
    /// Upgrade shop: Price (cart total), Refunds (shown as minus R), Total = cart - R.
    UpgradeShop { price: i64, refunds: i64, total: i64 },
}

/// Configurator lines: both list prices are the 4.1 sum; no `truck_refund` and no wear enter them.
pub fn configurator_lines(original: i64, new_list: i64) -> PriceLines {
    PriceLines::Configurator { original, additional: new_list - original, new_total: new_list }
}

/// Upgrade-shop lines: `refund_total` is R (12.1 items 3 and 4).
pub fn upgrade_shop_lines(cart_total: i64, refund_total: i64) -> PriceLines {
    PriceLines::UpgradeShop { price: cart_total, refunds: -refund_total, total: cart_total - refund_total }
}

/// One part taken off the truck (truck-dealer-complete.md 12.1 item 3).
#[derive(Clone, Copy, Debug)]
pub struct Removed {
    pub price: f32,
    /// `w = clamp(a + b, 0, 1)`, supplied by the caller (the save fields behind a and b are not mapped).
    pub w: f32,
    /// A paint job part (v is 0). The one further exempt part token of the spec is not named: reader question.
    pub paint_job: bool,
}

/// truck-dealer-complete.md 12.1 item 3, R35 `[code]`: R for a normal removal, the sum of the per-part values
/// ([`crate::dealer_values::refund_value`]).
pub fn removal_refund_total(parts: &[Removed], truck_refund: f32) -> i64 {
    parts.iter().filter(|p| !p.paint_job).map(|p| crate::dealer_values::refund_value(p.price, p.w, truck_refund)).sum()
}

/// The data class of a part for the wear lookup (truck-dealer-complete.md 14.1, R29 `[code]`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WearClass {
    Engine,
    Transmission,
    Cabin,
    Chassis,
    /// A wheel part: its 16-bit wheel index (65535 = none).
    Wheel(u16),
    /// Interior, truck base data, head lights, paint job, addons and their sub-items.
    Other,
}

/// The stored wear lists of one truck (fixable and unfixable per class).
#[derive(Clone, Debug, Default)]
pub struct TruckWear {
    pub engine: (f32, f32),
    pub transmission: (f32, f32),
    pub cabin: (f32, f32),
    pub chassis: (f32, f32),
    pub wheels: Vec<f32>,
    pub wheels_unfixable: Vec<f32>,
}

/// truck-dealer-complete.md 14.1, R29: `(fixable, unfixable)` wear one part reports: its class's stored value, a wheel's list
/// entry (0 for index 65535 or past the list end), 0 for any other class.
pub fn part_wear(class: WearClass, w: &TruckWear) -> (f32, f32) {
    match class {
        WearClass::Engine => w.engine,
        WearClass::Transmission => w.transmission,
        WearClass::Cabin => w.cabin,
        WearClass::Chassis => w.chassis,
        WearClass::Wheel(i) if i != u16::MAX => (w.wheels.get(usize::from(i)).copied().unwrap_or(0.0), w.wheels_unfixable.get(usize::from(i)).copied().unwrap_or(0.0)),
        _ => (0.0, 0.0),
    }
}

#[cfg(test)]
mod batch2_tests {
    use super::*;

    fn site(city: &str, brand: &str, d: f64, hq: bool) -> DealerSite {
        DealerSite { city: city.into(), brand: brand.into(), dist_sq: d, in_hq_country: hq }
    }

    /// truck-dealer-complete.md 3.1, R13.
    #[test]
    fn td_3_1_condition_worked_examples() {
        // the three worked examples of 3.1: s = 0 -> 5, 0.12 -> 4, 0.42 -> 1; thresholds are strict.
        assert_eq!([0.0, 0.12, 0.42].map(condition_state), [5, 4, 1]);
        assert_eq!([0.0999, 0.1, 0.1999, 0.2, 0.2999, 0.3, 0.3999, 0.4].map(condition_state), [5, 4, 4, 3, 3, 2, 2, 1]);
    }

    /// truck-dealer-complete.md 4.1, 5, R10, R11.
    #[test]
    fn td_4_1_level_lock_and_trade_in() {
        assert_eq!(level_lock_text(5, 3).as_deref(), Some("Available from Level 5"));
        assert_eq!(level_lock_text(5, 5), None);
        assert_eq!(trade_in(100_000, Some(30_000), 0, 0, 80_000, true), TradeIn::OnJob);
        assert_eq!(trade_in(100_000, Some(30_000), 0, 0, 70_000, false), TradeIn::Enabled { amount: 70_000 });
        assert_eq!(trade_in(100_000, Some(30_000), 0, 0, 69_999, false), TradeIn::Disabled);
        assert_eq!(trade_in(100_000, None, 0, 0, 1_000_000, false), TradeIn::Disabled);
        assert_eq!(trade_in(100_000, Some(130_000), 0, 0, 0, false), TradeIn::Enabled { amount: -30_000 });
        assert_eq!(trade_in(100_000, Some(30_000), 4, 3, 1_000_000, false), TradeIn::Disabled);
        assert!(TRADE_IN_ON_JOB_TEXT.starts_with("We are sorry"));
    }

    /// truck-dealer-complete.md 2.3, R3, R4.
    #[test]
    fn td_2_3_first_dealer_pick_and_drop() {
        let d = [site("a", "volvo", 9.0, false), site("b", "volvo", 4.0, false), site("c", "mack", 1.0, true), site("d", "volvo", 25.0, true)];
        // nearest in the HQ country wins when it exists, else the nearest overall.
        assert_eq!(first_dealer_pick("volvo", &d).map(|s| s.city.as_str()), Some("d"));
        assert_eq!(first_dealer_pick("volvo", &d[..2]).map(|s| s.city.as_str()), Some("b"));
        assert_eq!(first_dealer_pick("", &d), None);
        assert_eq!(first_dealer_pick("kenworth", &d), None);
        assert!(first_dealer_armed(true, 1) && !first_dealer_armed(true, 0) && !first_dealer_armed(false, 5));
        assert!(first_dealer_dropped(true, &[], "volvo"));
        assert!(first_dealer_dropped(false, &["mack", "volvo"], "volvo"));
        assert!(!first_dealer_dropped(false, &["mack"], "volvo"));
    }

    /// truck-dealer-complete.md 2.2, 2.4, R2, R5.
    #[test]
    fn td_2_2_discovery_once() {
        let mut u = vec![];
        assert_eq!(discover_dealer(&mut u, "stockton", "Volvo").as_deref(), Some("Volvo truck dealer discovered!"));
        assert_eq!(discover_dealer(&mut u, "stockton", "Volvo"), None);
        assert_eq!(u, ["stockton"]);
        assert_eq!(closed_text("8:00", "18:00"), "The truck dealer is closed. Opening hours: Monday - Saturday 8:00 - 18:00");
    }

    /// truck-dealer-complete.md 6.2, 6.3, 6.4, R17, R18, R20.
    #[test]
    fn td_6_2_and_6_3_outcomes_and_texts() {
        assert_eq!(first_truck_outcome(true, true), FirstTruck::DeliverToHq);
        assert_eq!(first_truck_outcome(false, true), FirstTruck::SwitchQuestion);
        assert_eq!(first_truck_outcome(false, false), FirstTruck::PutInTruck);
        assert_eq!(first_truck_text(FirstTruck::SwitchQuestion, "Fresno"), "Do you want to switch to your new truck in Fresno?");
        assert!(first_truck_text(FirstTruck::PutInTruck, "").ends_with("Please, come again!"));
        let t = later_truck_text(LaterTruck::Deliver, "Fresno", "", true);
        assert_eq!(t, "Thank you for your purchase. We will deliver your newly bought truck to your garage in Fresno immediately. Please note that all trucks bought here have regular insurance paid already.");
        assert_eq!(later_truck_text(LaterTruck::DriveNoOld, "", "", false), "Thank you for your purchase. Enjoy your new truck!");
        assert!(later_truck_text(LaterTruck::DriveSendOld, "Fresno", "", false).ends_with("to your garage in Fresno right away."));
        assert!(later_truck_text(LaterTruck::TradeIn, "", "Volvo VNL", false).contains("brand new Volvo VNL."));
        assert!(!drive_question_asked(true) && drive_question_asked(false));
    }

    /// truck-dealer-complete.md 4.4, 13.4, R26.
    #[test]
    fn td_4_4_upgrade_shop_level_is_the_smallest_listed() {
        // 13.4: base file alone 3, any brand archive adds a file whose smallest is 1; trailer 5.
        assert_eq!(upgrade_shop_level(&[3, 4, 24]), Some(3));
        assert_eq!(upgrade_shop_level(&[3, 4, 24, 1, 10, 28]), Some(1));
        assert_eq!(upgrade_shop_level(&[]), None);
    }

    /// truck-dealer-complete.md 12.1, R35.
    #[test]
    fn td_12_1_price_lines_and_removal_refund() {
        assert_eq!(configurator_lines(121_525, 118_000), PriceLines::Configurator { original: 121_525, additional: -3_525, new_total: 118_000 });
        // item 5 examples: P 5,340 with w 0 gives 3,204 and w 0.25 gives 2,403.
        let parts = [Removed { price: 5_340.0, w: 0.0, paint_job: false }, Removed { price: 5_340.0, w: 0.25, paint_job: false }, Removed { price: 2_800.0, w: 0.0, paint_job: true }];
        let r = removal_refund_total(&parts, 0.6);
        assert_eq!(r, 3_204 + 2_403);
        assert_eq!(upgrade_shop_lines(10_000, r), PriceLines::UpgradeShop { price: 10_000, refunds: -5_607, total: 4_393 });
    }

    /// truck-dealer-complete.md 14.1, R29.
    #[test]
    fn td_14_1_part_wear_by_class() {
        let w = TruckWear { engine: (0.1, 0.2), transmission: (0.3, 0.4), cabin: (0.5, 0.6), chassis: (0.7, 0.8), wheels: vec![0.01, 0.02], wheels_unfixable: vec![0.03, 0.04] };
        assert_eq!(part_wear(WearClass::Engine, &w), (0.1, 0.2));
        assert_eq!(part_wear(WearClass::Chassis, &w), (0.7, 0.8));
        assert_eq!(part_wear(WearClass::Wheel(1), &w), (0.02, 0.04));
        assert_eq!(part_wear(WearClass::Wheel(2), &w), (0.0, 0.0), "index at the list length gives 0");
        assert_eq!(part_wear(WearClass::Wheel(65535), &w), (0.0, 0.0));
        assert_eq!(part_wear(WearClass::Other, &w), (0.0, 0.0));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// truck-dealer-complete.md 5, R10, R21.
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

    /// truck-dealer-complete.md 7, R21.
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

    /// truck-dealer-complete.md 6.1, R16.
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

    /// truck-dealer-complete.md 8, R25: no truck, Freight Market locked; buy; it opens.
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

    /// truck-dealer-complete.md 2.4, R5.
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

    /// truck-dealer-complete.md 2.5, 2.3, 6.3, R7, R19.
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
