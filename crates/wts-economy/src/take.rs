//! Rules: economy-complete.md B 2, B 2.2, B 2.3, B 2.4, B 2.5, B 2.6, B20, B24, B25, B26, B27, B28, B29, B42, B49, B64, B71, B74, B75, B76.
//! What taking an offer writes into the player's job (the economy side only): the field table of B 2.3, the
//! cleared offer slot (B 2.4), the Cargo Market seed replacement and gate (B 2.5), and the money rule (B 2.6).
//! The world side (trailers, trucks, route, autosave) belongs to the caller.

use crate::deadline::{limits, Loading, Rules};

/// Which list the offer came from (economy-complete.md B 2.1).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    /// Quick Job or the first job: builds a company truck.
    Quick,
    FreightMarket,
    CargoMarket,
}

/// The slot's offer fields the take reads (`job_offer_data` or `cargo_offer_data`).
#[derive(Clone, Debug, PartialEq)]
pub struct Offer {
    pub cargo: String,
    pub units_count: u32,
    pub fill_ratio: f32,
    pub target: String,
    pub shortest_distance_km: u16,
    pub ferry_time: u16,
    pub ferry_price: u32,
    pub urgency: u32,
    pub model_value: u32,
    /// Freight and quick offers: number of trailers the trailer definition lists (B28).
    pub definition_trailers: u32,
    /// Cargo offers: the offer's double flag (B74).
    pub double: bool,
    /// Cargo Market only: `unit_load_time` of the cargo, seconds per unit.
    pub unit_load_time: f32,
}

/// The nil online job id (economy-complete.md B 2.3).
pub const NIL_ONLINE_JOB: u64 = u64::MAX;

/// `player_job` at take time (economy-complete.md B 2.3).
#[derive(Clone, Debug, PartialEq)]
pub struct Job {
    pub company_truck: bool,
    pub company_trailer: bool,
    pub time_lower_limit: u32,
    pub time_upper_limit: u32,
    pub job_distance: f32,
    pub fuel_consumed: f32,
    pub total_fines: i64,
    pub last_reported_fuel: f32,
    pub is_trailer_loaded: bool,
    pub autoload_used: bool,
    pub online_job_id: u64,
    pub cargo: String,
    pub units_count: u32,
    pub fill_ratio: f32,
    pub target_company: String,
    pub cargo_model_index: u32,
    pub is_articulated: bool,
    pub is_cargo_market_job: bool,
    pub start_time: u32,
    pub planned_distance_km: u16,
    pub ferry_time: u16,
    pub ferry_price: u32,
    pub urgency: u16,
}

/// Litres in a truck: tank litres x `fuel_relative` (economy-complete.md B42).
pub fn fuel_litres(tank_litres: f32, fuel_relative: f32) -> f32 {
    tank_litres * fuel_relative
}

/// B28: a freight or quick offer is articulated when its trailer definition lists more than one trailer; none: false.
pub fn offer_articulated(definition_trailers: u32) -> bool {
    definition_trailers > 1
}

/// B71: an own trailer counts as articulated in truck mode when it has a `slave_trailer`.
pub fn own_trailer_articulated(truck_mode: bool, has_slave: bool) -> bool {
    truck_mode && has_slave
}

/// What the take needs from the player and the truck.
#[derive(Clone, Copy, Debug)]
pub struct Context {
    pub now: u32,
    /// `player.driving_time` as it stands at the take (before the reset of B 2.2 step 6f).
    pub driving_time: u32,
    /// Tank litres x fuel_relative of the truck that ends up assigned (company truck after step 6, else the own truck).
    pub litres: f32,
    /// B71 for a Cargo Market take.
    pub own_trailer_articulated: bool,
}

/// Build the job (economy-complete.md B 2.2 step 3 and 5, B 2.3, B24, B25, B26). `None` when the deadline has no
/// answer (urgency past the window list, B 3.4).
pub fn make_job(src: Source, o: &Offer, rules: &Rules, ctx: &Context) -> Option<Job> {
    let cm = src == Source::CargoMarket;
    let loading = cm.then_some(Loading { units: o.units_count, unit_load_time: o.unit_load_time });
    let (lower, upper) = limits(rules, ctx.now, o.shortest_distance_km, o.ferry_time, o.urgency, ctx.driving_time, loading)?;
    Some(Job {
        company_truck: src == Source::Quick,
        company_trailer: !cm,
        time_lower_limit: lower,
        time_upper_limit: upper,
        job_distance: 0.0,
        fuel_consumed: 0.0,
        total_fines: 0,
        last_reported_fuel: ctx.litres,
        is_trailer_loaded: !cm,
        autoload_used: !cm,
        online_job_id: NIL_ONLINE_JOB,
        cargo: o.cargo.clone(),
        units_count: o.units_count,
        fill_ratio: o.fill_ratio,
        target_company: format!("company.volatile.{}", o.target),
        cargo_model_index: o.model_value,
        is_articulated: if cm { ctx.own_trailer_articulated } else { offer_articulated(o.definition_trailers) },
        is_cargo_market_job: cm,
        start_time: ctx.now,
        planned_distance_km: o.shortest_distance_km,
        ferry_time: o.ferry_time,
        ferry_price: o.ferry_price,
        urgency: o.urgency as u16,
    })
}

/// The `driving_time` after the take: a Quick Job or first job resets it to 0 (B 2.2 step 6f); the Freight and
/// Cargo Markets keep it (B 2.5 "not done").
pub fn driving_time_after(src: Source, before: u32) -> u32 {
    if src == Source::Quick { 0 } else { before }
}

/// The slot after the take (economy-complete.md B 2.4, B64): cleared in place.
pub fn clear_taken(o: &mut Offer) {
    o.target.clear();
    o.urgency = u32::MAX;
    o.shortest_distance_km = 0;
    o.ferry_time = 0;
    o.ferry_price = 0;
    o.cargo.clear();
    o.model_value = 0;
    o.units_count = 0;
    o.fill_ratio = 1.0;
}

/// Cargo Market gate (economy-complete.md B 2.5 step 7, B49): articulated with `g_simple_parking_doubles` on and no
/// easy target spot stops the take.
pub fn cargo_take_blocked(articulated: bool, simple_parking_doubles: bool, target_has_easy_spot: bool) -> bool {
    articulated && simple_parking_doubles && !target_has_easy_spot
}

/// New seed for the taken Cargo Market offer (economy-complete.md B 2.5 step 11, B76): now + min + floor((max - min)
/// x r / 2^32); `r` is the next 32-bit draw of the global economy generator. Stock: 180 and 1800.
pub fn new_seed_expiry(now: u32, validity_min: u32, validity_max: u32, r: u32) -> u32 {
    now + validity_min + (((validity_max - validity_min) as u64 * r as u64) >> 32) as u32
}

/// B 2.6: the take moves no money; the ferry price is copied, not charged.
pub fn take_money_change() -> i64 {
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn offer() -> Offer {
        Offer {
            cargo: "stones".into(),
            units_count: 7,
            fill_ratio: 0.5,
            target: "sc_mine.bakersfield".into(),
            shortest_distance_km: 41,
            ferry_time: 0,
            ferry_price: 0,
            urgency: 0,
            model_value: 5,
            definition_trailers: 1,
            double: true,
            unit_load_time: 30.0,
        }
    }

    // economy-complete.md B 2.1, B20, B 2.2, B 2.3, B24, B25, B26, B28, B29 and the S1 example of B 3.5: start 600, 41 km: 539 / 939.
    #[test]
    fn b2_3_quick_job_fields() {
        let ctx = Context { now: 600, driving_time: 0, litres: 280.0, own_trailer_articulated: false };
        let j = make_job(Source::Quick, &offer(), &Rules::default(), &ctx).unwrap();
        assert_eq!((j.time_lower_limit, j.time_upper_limit), (539, 939));
        assert!(j.company_truck && j.company_trailer && j.is_trailer_loaded && j.autoload_used && !j.is_cargo_market_job);
        assert_eq!(j.online_job_id, NIL_ONLINE_JOB);
        assert_eq!(j.target_company, "company.volatile.sc_mine.bakersfield");
        assert_eq!((j.start_time, j.planned_distance_km, j.units_count, j.last_reported_fuel), (600, 41, 7, 280.0));
        assert_eq!((j.job_distance, j.fuel_consumed, j.total_fines), (0.0, 0.0, 0));
        assert!(!j.is_articulated);
    }

    // economy-complete.md B 2.1 (Cargo Market has its own routine), B 2.3 (Cargo Market column), B75, B74, B71: no company truck or trailer, not loaded, own trailer
    // decides articulation, loading time added to both limits (7 units x 30 s = 3 minutes).
    #[test]
    fn b2_3_cargo_market_fields() {
        let ctx = Context { now: 600, driving_time: 0, litres: 100.0, own_trailer_articulated: own_trailer_articulated(true, true) };
        let j = make_job(Source::CargoMarket, &offer(), &Rules::default(), &ctx).unwrap();
        assert!(!j.company_truck && !j.company_trailer && !j.is_trailer_loaded && !j.autoload_used && j.is_cargo_market_job);
        assert!(j.is_articulated);
        assert_eq!((j.time_lower_limit, j.time_upper_limit), (539 + 3, 939 + 3));
        assert!(!own_trailer_articulated(false, true) && !own_trailer_articulated(true, false));
    }

    // economy-complete.md B 2.3 `is_articulated`, B28: more than one trailer in the definition.
    #[test]
    fn b28_articulated_by_definition() {
        let mut o = offer();
        o.definition_trailers = 2;
        let ctx = Context { now: 600, driving_time: 0, litres: 0.0, own_trailer_articulated: false };
        assert!(make_job(Source::FreightMarket, &o, &Rules::default(), &ctx).unwrap().is_articulated);
        assert!(!offer_articulated(0));
    }

    // economy-complete.md B 3.4, B29: an urgency past the window list gives no job.
    #[test]
    fn b29_bad_urgency_gives_none() {
        let mut o = offer();
        o.urgency = 9;
        let ctx = Context { now: 600, driving_time: 0, litres: 0.0, own_trailer_articulated: false };
        assert!(make_job(Source::Quick, &o, &Rules::default(), &ctx).is_none());
    }

    // economy-complete.md B 2.2 step 6f, B 2.5: only the Quick Job take resets driving_time.
    #[test]
    fn b2_2_driving_time_reset() {
        assert_eq!(driving_time_after(Source::Quick, 300), 0);
        assert_eq!(driving_time_after(Source::FreightMarket, 300), 300);
        assert_eq!(driving_time_after(Source::CargoMarket, 300), 300);
    }

    // economy-complete.md B 2.4, B64: the slot is cleared in place.
    #[test]
    fn b2_4_slot_cleared() {
        let mut o = offer();
        clear_taken(&mut o);
        assert_eq!((o.target.as_str(), o.urgency, o.shortest_distance_km, o.units_count, o.fill_ratio), ("", u32::MAX, 0, 0, 1.0));
        assert!(o.cargo.is_empty());
    }

    // economy-complete.md B42: tank litres x fuel_relative.
    #[test]
    fn b42_litres() {
        assert_eq!(fuel_litres(400.0, 0.5), 200.0);
    }

    // economy-complete.md B 2.5 step 7, B49: the gate.
    #[test]
    fn b2_5_gate() {
        assert!(cargo_take_blocked(true, true, false));
        assert!(!cargo_take_blocked(true, true, true));
        assert!(!cargo_take_blocked(false, true, false));
        assert!(!cargo_take_blocked(true, false, false));
    }

    // economy-complete.md B 2.5 step 11, B76: now + 180 + floor(1620 r / 2^32); r = 0 gives 180, r = 2^31 gives 990.
    #[test]
    fn b2_5_new_seed() {
        assert_eq!(new_seed_expiry(1000, 180, 1800, 0), 1180);
        assert_eq!(new_seed_expiry(1000, 180, 1800, 1 << 31), 1000 + 180 + 810);
        assert_eq!(new_seed_expiry(1000, 180, 1800, u32::MAX), 1000 + 180 + 1619);
    }

    // economy-complete.md B 2.6: no money moves at the take.
    #[test]
    fn b2_6_no_money() {
        assert_eq!(take_money_change(), 0);
    }
}
