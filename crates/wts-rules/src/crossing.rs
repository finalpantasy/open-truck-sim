//! Ferry routes, price, crossing time and arrival (spec tolls-enforcement-complete F1, F3 to F7, A8). The boarding
//! prompt (F2) is in `ferry.rs`. Open and left out: car-mode price in play (RUN TE-R9), the 50 m rule in play
//! (TE-R8), the job time-left drop (TE-R7).

/// One ferry route, both directions equal (tolls-enforcement-complete F1): price USD, time minutes, distance km.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Route {
    pub name: &'static str,
    pub price: i32,
    pub minutes: u32,
    pub km: f32,
}

/// The stock routes (tolls-enforcement-complete F1); no train data exists in stock (F7).
/// tolls-enforcement-complete.md G8 ferry_data rows.
pub const ROUTES: [Route; 5] = [
    Route { name: "Galveston-Bolivar", price: 0, minutes: 18, km: 4.0 },
    Route { name: "Cameron-Holly Beach", price: 5, minutes: 15, km: 0.5 },
    Route { name: "Port Fourchon", price: 0, minutes: 18, km: 1.0 },
    Route { name: "Cote Blanche", price: 0, minutes: 10, km: 0.5 },
    Route { name: "Coupeville-Port Townsend", price: 100, minutes: 35, km: 10.0 },
];

/// Vehicle class of the crossing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Class {
    Truck,
    Bus,
    Car,
}

/// Price by class (tolls-enforcement-complete F3): stock files set only `price`, so bus and car pay 0; 0 also when
/// the employer pays. `bus` and `car` are the optional `price_bus` and `price_car`.
pub fn price(price: i32, bus: Option<i32>, car: Option<i32>, class: Class, employer_pays: bool) -> i32 {
    if employer_pays {
        return 0;
    }
    match class {
        Class::Truck => price,
        Class::Bus => bus.unwrap_or(0),
        Class::Car => car.unwrap_or(0),
    }
}

/// The screen's time text parts (tolls-enforcement-complete F3): hours omitted when 0, then minutes.
pub fn hours_minutes(m: u32) -> (Option<u32>, u32) {
    (if m >= 60 { Some(m / 60) } else { None }, m % 60)
}

/// What a crossing of `m` minutes does to the clock and timers (tolls-enforcement-complete F5, F6: no fuel, wear
/// or cargo damage write).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CrossingTime {
    /// Game clock and total minutes added.
    pub clock_min: u32,
    /// Subtracted from fatigue and the driving timer (each floors at 0).
    pub fatigue_sub_min: u32,
    /// Car mode: rest added ("Mandatory break timer reset by car ferrying.").
    pub car_rest_min: u32,
    /// Weather re-rolled when m > 60.
    pub reroll_weather: bool,
    /// Job timers advance by this many game seconds (60 per minute).
    pub job_timer_s: u32,
}

/// rules-complete.md A17 ferry crossing: game minutes, timers and counters.
pub fn crossing_time(m: u32, car_mode: bool) -> CrossingTime {
    CrossingTime { clock_min: m, fatigue_sub_min: m, car_rest_min: if car_mode { m } else { 0 }, reroll_weather: m > 60, job_timer_s: 60 * m }
}

/// Fatigue or driving timer after the crossing, floor 0 (tolls-enforcement-complete F5).
pub fn timer_after(timer_min: u32, m: u32) -> u32 {
    timer_min.saturating_sub(m)
}

/// Distance within which an uncoupled trailer still travels with the truck, meters (tolls-enforcement-complete F4).
pub const TRAILER_FOLLOW_M: f32 = 50.0;

/// The trailer moves with the truck when coupled or within 50 m, else it stays (tolls-enforcement-complete F4).
pub fn trailer_follows(coupled: bool, distance_m: f32) -> bool {
    coupled || distance_m <= TRAILER_FOLLOW_M
}

/// Arrival position: target node plus `unload_offset`, both in world axes (tolls-enforcement-complete F4).
pub fn arrival(node: [f32; 3], unload_offset: [f32; 3]) -> [f32; 3] {
    [node[0] + unload_offset[0], node[1] + unload_offset[1], node[2] + unload_offset[2]]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn routes_prices_and_crossing_effects_follow_the_spec() {
        // tolls-enforcement-complete.md G8 ferry route rows
        // rules-complete.md A17 (ferry: 0 dollars, +18 game minutes, timers -18, arrival offset 17, 0, -6)
        // tolls-enforcement-complete F1, F3, F4, F5, F6, F7, A8
        assert_eq!(ROUTES.map(|r| (r.price, r.minutes)), [(0, 18), (5, 15), (0, 18), (0, 10), (100, 35)]);
        assert_eq!(price(100, None, None, Class::Truck, false), 100);
        assert_eq!(price(100, None, None, Class::Bus, false), 0);
        assert_eq!(price(100, None, Some(7), Class::Car, false), 7);
        assert_eq!(price(100, None, None, Class::Truck, true), 0);
        assert_eq!(hours_minutes(35), (None, 35));
        assert_eq!(hours_minutes(95), (Some(1), 35));
        let c = crossing_time(18, false);
        assert_eq!((c.clock_min, c.fatigue_sub_min, c.car_rest_min, c.reroll_weather, c.job_timer_s), (18, 18, 0, false, 1080));
        assert_eq!(timer_after(10, 18), 0, "floor 0");
        assert!(crossing_time(61, false).reroll_weather && !crossing_time(60, false).reroll_weather);
        assert_eq!(crossing_time(15, true).car_rest_min, 15);
        assert!(trailer_follows(true, 500.0) && trailer_follows(false, 50.0) && !trailer_follows(false, 50.1));
        assert_eq!(arrival([100.0, 0.0, 200.0], [17.0, 0.0, -6.0]), [117.0, 0.0, 194.0], "A8 offset");
    }
}
