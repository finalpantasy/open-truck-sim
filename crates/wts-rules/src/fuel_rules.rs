//! Fuel, refuel, tow and assistance as pure functions, after rules-complete.md section 1 (rules FUEL-xx).
//! The engine-based rate itself is `fuel::rate_lps`; this file holds the bookkeeping around it.

/// rules-complete.md FUEL-02: fuel kind from the engine type token; an unknown token resets to diesel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Diesel,
    Petrol,
    Electric,
}

pub fn kind_from_engine_type(token: &str) -> Kind {
    match token {
        "electric" => Kind::Electric,
        "petrol" => Kind::Petrol,
        _ => Kind::Diesel,
    }
}

/// rules-complete.md FUEL-01: the smoothed rate. `dt <= 0.25`: `q_s = (1 - 4dt) q_s + 4dt q`, else `q_s = q`.
pub fn smooth_rate(q_s: f32, q: f32, dt: f32) -> f32 {
    if dt <= 0.25 { (1.0 - 4.0 * dt) * q_s + 4.0 * dt * q } else { q }
}

/// rules-complete.md FUEL-01: bookkeeping `p -= q dt s / C`; once `|p| > 1e-5`, `f = clamp(f + p, 0, 1)` and `p = 0`.
pub fn book(f: f32, p: f32, q: f32, dt: f32, scale: f32, capacity: f32) -> (f32, f32) {
    if capacity <= 0.0 {
        return (f, p);
    }
    let p = p - q * dt * scale / capacity;
    if p.abs() > 1e-5 { ((f + p).clamp(0.0, 1.0), 0.0) } else { (f, p) }
}

/// rules-complete.md FUEL-03: capacity refresh. Chassis tank size, replaced by the accessory sum when tank accessories exist;
/// AdBlue the chassis value, replaced by the accessory sum when above 0, and 0 when the engine's `adblue_consumption <= 0`.
pub fn capacities(chassis_tank: f32, accessory_tanks: &[f32], chassis_adblue: f32, accessory_adblue: &[f32], adblue_consumption: f32) -> (f32, f32) {
    let tank_sum: f32 = accessory_tanks.iter().sum();
    let c = if accessory_tanks.iter().any(|t| *t > 0.0) { tank_sum } else { chassis_tank };
    let a_sum: f32 = accessory_adblue.iter().sum();
    let mut a = if a_sum > 0.0 { a_sum } else { chassis_adblue };
    if adblue_consumption <= 0.0 {
        a = 0.0;
    }
    (c, a)
}

/// rules-complete.md FUEL-04 to FUEL-10 and FUEL-24: the getters. Liters shown `C * (f + p)`; zero capacity gives 0.
pub fn liters(capacity: f32, f: f32, p: f32) -> f32 {
    capacity * (f + p)
}

/// rules-complete.md FUEL-05: AdBlue level `max(0, C_a - (C - L) * adblue_consumption)`; FUEL-06: fraction `level / C_a`.
pub fn adblue_level(c_a: f32, capacity: f32, liters: f32, consumption: f32) -> f32 {
    (c_a - (capacity - liters) * consumption).max(0.0)
}

pub fn adblue_fraction(c_a: f32, level: f32) -> f32 {
    if c_a > 0.0 { level / c_a } else { 0.0 }
}

/// rules-complete.md FUEL-07 and FUEL-08: range `liters / rate per km` (0 when the rate is 0 or less).
pub fn range_km(liters: f32, rate_per_km: f32) -> f32 {
    if rate_per_km <= 0.0 { 0.0 } else { liters / rate_per_km }
}

/// rules-complete.md FUEL-24: warning flags `(fuel low, adblue empty, adblue low)`: `f + p < 0.15`, fraction `<= 0`, `< 0.15`.
pub fn warnings(f: f32, p: f32, adblue_fraction: f32) -> (bool, bool, bool) {
    (f + p < 0.15, adblue_fraction <= 0.0, adblue_fraction < 0.15)
}

/// rules-complete.md FUEL-25: with no AdBlue (level <= 0) the throttle is capped at `no_adblue_power_limit`.
pub fn adblue_throttle_cap(throttle: f32, level: f32, limit: f32) -> f32 {
    if level <= 0.0 { throttle.min(limit) } else { throttle }
}

/// rules-complete.md FUEL-09 and FUEL-10: fuel mass of the tank, `liters * 0.832` diesel or `0.7489` petrol, halved, rounded,
/// doubled. Electric has none.
pub fn fuel_mass(kind: Kind, liters: f32) -> f32 {
    let density = match kind {
        Kind::Diesel => 0.832,
        Kind::Petrol => 0.7489,
        Kind::Electric => return 0.0,
    };
    (liters * density * 0.5).round() * 2.0
}

/// Trip counters, split into a remainder and a whole count (FUEL-12).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Trip {
    pub meters: f32,
    pub km: u32,
    pub liters: f32,
    pub whole_liters: u32,
    pub minutes: f32,
    pub whole_minutes: u32,
}

/// rules-complete.md FUEL-12: the trip adder, run when `|speed| > 1 km/h`. Meters carry at 1000, liters at 1, minutes at 1.
pub fn trip_add(t: &mut Trip, meters: f32, liters: f32, minutes: f32) {
    t.meters += meters;
    while t.meters >= 1000.0 {
        t.meters -= 1000.0;
        t.km += 1;
    }
    t.liters += liters;
    while t.liters >= 1.0 {
        t.liters -= 1.0;
        t.whole_liters += 1;
    }
    t.minutes += minutes;
    while t.minutes >= 1.0 {
        t.minutes -= 1.0;
        t.whole_minutes += 1;
    }
}

/// rules-complete.md FUEL-11: consumption average `(whole L + remainder) * 1000 / (whole km * 1000 + remainder m)`, 0 while
/// the distance remainder is `<= 100 m` (the quirk).
pub fn consumption_average(t: &Trip) -> f32 {
    if t.meters <= 100.0 {
        return 0.0;
    }
    (t.whole_liters as f32 + t.liters) * 1000.0 / (t.km as f32 * 1000.0 + t.meters)
}

/// rules-complete.md FUEL-46: the Ecodriving factor `e = (1 - v(rank)) / (1 - v(max))`; `v(0) = 0`; with no profile 1.
pub fn ecodriving_factor(decrease_per_rank: &[f32], rank: Option<usize>) -> f32 {
    let Some(rank) = rank else { return 1.0 };
    let v = |r: usize| if r == 0 { 0.0 } else { decrease_per_rank.get(r - 1).copied().unwrap_or(0.0) };
    (1.0 - v(rank)) / (1.0 - v(decrease_per_rank.len()))
}

/// rules-complete.md FUEL-13: the simple-model rate setter: per-km rate and idle L/h by kind and trailer byte, times `e`.
/// Diesel 0.23 / 0.32, petrol 0.093 / 0.11, electric 0.72 / 1.0 per km; idle 2.1, 1.3, 0.
pub fn set_simple_rates(kind: Kind, trailer: bool, eco: f32) -> (f32, f32) {
    let (a, b, idle) = match kind {
        Kind::Diesel => (0.23, 0.32, 2.1),
        Kind::Petrol => (0.093, 0.11, 1.3),
        Kind::Electric => (0.72, 1.0, 0.0),
    };
    (eco * if trailer { b } else { a }, idle)
}

/// rules-complete.md FUEL-14: the simple per-km drain `f = max(0, f - km * rate / C)`.
pub fn simple_distance_drain(f: f32, km: f32, rate: f32, capacity: f32) -> f32 {
    if capacity <= 0.0 { f } else { (f - km * rate / capacity).max(0.0) }
}

/// rules-complete.md FUEL-15: the idle drain per game minute, with the engine on and `|speed| <= 1 km/h`.
pub fn simple_idle_drain(f: f32, idle_l_per_h: f32, capacity: f32, minutes: f32, engine_on: bool, speed_kmh: f32) -> f32 {
    if !engine_on || speed_kmh.abs() > 1.0 || capacity <= 0.0 {
        return f;
    }
    (f - idle_l_per_h / capacity * minutes / 60.0).max(0.0)
}

/// rules-complete.md FUEL-27: price per liter by kind from the country table; no country gives the default 1.542.
pub fn price_per_liter(kind: Kind, country: Option<(f32, f32)>) -> f32 {
    match country {
        None => 1.542,
        Some((fuel, petrol)) => if kind == Kind::Petrol { petrol } else { fuel },
    }
}

/// rules-complete.md FUEL-47: the garage discount applies to a kind-35 item (`fuel_discount_in_garage`, stock 0.15).
pub fn station_price(price: f32, item_kind: u8, garage_discount: f32) -> f32 {
    if item_kind == 35 { price * (1.0 - garage_discount) } else { price }
}

/// rules-complete.md FUEL-28 (RUN RQ-1211-RT1): the controller adds 1 to the step counter when its 0.3 s timer runs out, then
/// calls this with the counter AFTER the increment. Counter 1 to 9 (9 slow steps): 0.618034 L; 10 and up: 16.18034 L when
/// `C >= 100`, else 1.618034 L; capped to the room left in the tank. Returns `(liters added, cost)`.
pub fn refuel_step(counter: u32, capacity: f32, room_liters: f32, price: f32) -> (f32, f32) {
    let l: f32 = if counter < 10 { 0.618034 } else if capacity >= 100.0 { 16.18034 } else { 1.618034 };
    let l = l.min(room_liters.max(0.0));
    (l, l * price)
}

/// rules-complete.md FUEL-28: the counter starts at 0 and resets to 0 when the key is not held; otherwise it grows by 1 per step.
pub fn refuel_counter_next(counter: u32, key_held: bool) -> u32 {
    if key_held { counter + 1 } else { 0 }
}

/// rules-complete.md FUEL-28: the timer is real frame time, one step per 0.3 s.
pub const REFUEL_STEP_S: f32 = 0.3;

/// rules-complete.md FUEL-28: at `f >= 0.99` the controller ends.
pub fn refuel_done(f: f32) -> bool {
    f >= 0.99
}

/// rules-complete.md FUEL-32: refuel to full with charge: `money = trunc(price * (1 - f_old) * C)`, then a time pass.
pub fn refuel_to_full_cost(price: f32, f_old: f32, capacity: f32) -> i64 {
    (price * (1.0 - f_old) * capacity) as i64
}

/// rules-complete.md FUEL-36: tow price `trunc(d * factor + base + P * max(0, ratio - (f + p)) * C * refuel_price_factor)` and
/// time `d * time_factor + time_base`, `d` the larger of truck and trailer distance to the destination.
pub struct Tow {
    pub price_base: f32,
    pub price_factor: f32,
    pub time_base: f32,
    pub time_factor: f32,
    pub fuel_ratio: f32,
    pub refuel_price_factor: f32,
}

pub fn tow_price_and_time(t: &Tow, d: f32, p_station: f32, f_plus_p: f32, capacity: f32) -> (i64, f32) {
    let missing = (t.fuel_ratio - f_plus_p).max(0.0);
    let price = d * t.price_factor + t.price_base + p_station * missing * capacity * t.refuel_price_factor;
    (price as i64, d * t.time_factor + t.time_base)
}

/// rules-complete.md FUEL-37 and FUEL-38: emergency refuel `f = min(1, f + R / C)`, `R` = `refuel_fuel` when `C >= 100`, else
/// `refuel_fuel_small`.
pub fn emergency_refuel(f: f32, capacity: f32, refuel_fuel: f32, refuel_fuel_small: f32) -> f32 {
    let r = if capacity >= 100.0 { refuel_fuel } else { refuel_fuel_small };
    (f + r / capacity).min(1.0)
}

/// rules-complete.md FUEL-52: the assistance entry for fuel: `money = P * R * refuel_price_factor + refuel_price_base`, time the base
/// seconds; for electric `money = recharge_price_factor * recharge_energy + recharge_price_base`, no station price.
pub fn assistance_fuel_money(p: f32, r: f32, factor: f32, base: f32) -> f32 {
    p * r * factor + base
}

pub fn assistance_recharge_money(factor: f32, energy: f32, base: f32) -> f32 {
    factor * energy + base
}

/// rules-complete.md FUEL-53: the accepted assistance passes `seconds / 60` minutes of kind 2.
pub fn assistance_minutes(seconds: f32) -> u32 {
    (seconds / 60.0) as u32
}

/// rules-complete.md FUEL-49: the service item type selects the interaction mode: 0 refuel (24; none for electric), 1 service
/// (1), 2 (7), 5 (11), 7 weigh (6), 8 weigh category (15); any other type no mode.
pub fn service_mode(service_type: u8, electric: bool) -> Option<u32> {
    match service_type {
        0 if !electric => Some(24),
        1 => Some(1),
        2 => Some(7),
        5 => Some(11),
        7 => Some(6),
        8 => Some(15),
        _ => None,
    }
}

/// rules-complete.md FUEL-26: the engine-data compiled defaults a loader starts from (rpm limit 2500, coefficient 1.0,
/// `adblue_consumption` 0.05, `no_adblue_power_limit` 1.0).
pub const ENGINE_DEFAULTS: (f32, f32, f32, f32) = (2500.0, 1.0, 0.05, 1.0);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fuel_01_02_03_basics() {
        // rules-complete.md FUEL-01, FUEL-02, FUEL-03.
        assert_eq!(kind_from_engine_type("petrol"), Kind::Petrol);
        assert_eq!(kind_from_engine_type("wat"), Kind::Diesel);
        assert_eq!(kind_from_engine_type("electric"), Kind::Electric);
        assert!((smooth_rate(0.0, 1.0, 0.1) - 0.4).abs() < 1e-6);
        assert_eq!(smooth_rate(5.0, 1.0, 0.5), 1.0);
        let (f, p) = book(0.5, 0.0, 1.0, 1.0, 10.0, 100.0);
        assert!((f - 0.4).abs() < 1e-6 && p == 0.0);
        let (f, p) = book(0.5, 0.0, 0.0001, 1.0, 1.0, 100.0);
        assert_eq!(f, 0.5);
        assert!(p < 0.0, "below 1e-5 stays in p");
        let (c, a) = capacities(100.0, &[150.0, 100.0], 80.0, &[], 0.05);
        assert_eq!((c, a), (250.0, 80.0));
        assert_eq!(capacities(100.0, &[], 80.0, &[40.0], 0.0).1, 0.0);
    }

    #[test]
    fn fuel_04_to_10_getters_and_warnings() {
        // rules-complete.md FUEL-04 to FUEL-10, FUEL-24, FUEL-25.
        assert_eq!(liters(200.0, 0.5, 0.0), 100.0);
        let lvl = adblue_level(80.0, 200.0, 100.0, 0.05);
        assert!((lvl - 75.0).abs() < 1e-4);
        assert!((adblue_fraction(80.0, lvl) - 0.9375).abs() < 1e-5);
        assert_eq!(range_km(100.0, 0.0), 0.0);
        assert_eq!(range_km(100.0, 0.5), 200.0);
        assert_eq!(warnings(0.1, 0.0, 0.0), (true, true, true));
        assert_eq!(warnings(0.5, 0.0, 0.5), (false, false, false));
        assert_eq!(adblue_throttle_cap(1.0, 0.0, 0.4), 0.4);
        assert_eq!(adblue_throttle_cap(1.0, 1.0, 0.4), 1.0);
        assert_eq!(fuel_mass(Kind::Diesel, 100.0), 84.0);
        assert_eq!(fuel_mass(Kind::Electric, 100.0), 0.0);
    }

    #[test]
    fn fuel_11_12_trip_counters() {
        // rules-complete.md FUEL-11, FUEL-12.
        let mut t = Trip::default();
        trip_add(&mut t, 2500.0, 3.5, 90.5);
        assert_eq!((t.km, t.whole_liters, t.whole_minutes), (2, 3, 90));
        assert!((t.meters - 500.0).abs() < 1e-3);
        assert!((consumption_average(&t) - 3.5 * 1000.0 / 2500.0).abs() < 1e-3);
        let mut u = Trip::default();
        trip_add(&mut u, 90.0, 1.0, 0.0);
        assert_eq!(consumption_average(&u), 0.0, "remainder <= 100 m");
    }

    #[test]
    fn fuel_13_14_15_46_simple_model() {
        // rules-complete.md FUEL-13, FUEL-14, FUEL-15, FUEL-46.
        let table = [0.10, 0.15, 0.20, 0.25, 0.30, 0.35];
        let e0 = ecodriving_factor(&table, Some(0));
        assert!((e0 - 1.5385).abs() < 1e-4);
        assert!((ecodriving_factor(&table, Some(6)) - 1.0).abs() < 1e-6);
        assert_eq!(ecodriving_factor(&table, None), 1.0);
        let (rate, idle) = set_simple_rates(Kind::Diesel, true, e0);
        assert!((rate - 0.4923).abs() < 1e-4 && idle == 2.1);
        assert_eq!(set_simple_rates(Kind::Diesel, false, 1.0).0, 0.23);
        assert_eq!(set_simple_rates(Kind::Electric, true, 1.0), (1.0, 0.0));
        assert!((simple_distance_drain(0.5, 10.0, 0.5, 100.0) - 0.45).abs() < 1e-6);
        assert_eq!(simple_distance_drain(0.001, 10.0, 0.5, 100.0), 0.0);
        assert!((simple_idle_drain(0.5, 2.1, 100.0, 60.0, true, 0.0) - 0.479).abs() < 1e-6);
        assert_eq!(simple_idle_drain(0.5, 2.1, 100.0, 60.0, true, 5.0), 0.5);
    }

    #[test]
    fn fuel_27_28_32_47_station() {
        // rules-complete.md FUEL-27, FUEL-28, FUEL-32, FUEL-47, FUEL-49.
        assert_eq!(price_per_liter(Kind::Diesel, None), 1.542);
        assert_eq!(price_per_liter(Kind::Petrol, Some((1.0, 2.0))), 2.0);
        assert_eq!(price_per_liter(Kind::Diesel, Some((1.0, 2.0))), 1.0);
        assert!((station_price(2.0, 35, 0.15) - 1.7).abs() < 1e-6);
        assert_eq!(station_price(2.0, 1, 0.15), 2.0);
        assert_eq!(refuel_step(1, 400.0, 100.0, 2.0), (0.618034, 0.618034 * 2.0));
        assert_eq!(refuel_step(10, 400.0, 100.0, 2.0).0, 16.18034);
        assert_eq!(refuel_step(10, 50.0, 100.0, 2.0).0, 1.618034);
        assert_eq!(refuel_step(10, 400.0, 3.0, 2.0).0, 3.0);
        assert!(refuel_done(0.99) && !refuel_done(0.98));
        assert_eq!(REFUEL_STEP_S, 0.3);
        assert_eq!(refuel_to_full_cost(2.0, 0.5, 100.0), 100);
        assert_eq!(service_mode(0, false), Some(24));
        assert_eq!(service_mode(0, true), None);
        assert_eq!(service_mode(7, false), Some(6));
        assert_eq!(service_mode(3, false), None);
        assert_eq!(ENGINE_DEFAULTS.0, 2500.0);
    }

    #[test]
    fn fuel_36_37_52_53_assistance() {
        // rules-complete.md FUEL-36, FUEL-37, FUEL-38, FUEL-52, FUEL-53 with the compiled defaults.
        let t = Tow { price_base: 150.0, price_factor: 0.4, time_base: 1800.0, time_factor: 3.0, fuel_ratio: 0.3, refuel_price_factor: 3.0 };
        let (price, time) = tow_price_and_time(&t, 1000.0, 2.0, 0.1, 100.0);
        assert_eq!(price, (1000.0 * 0.4 + 150.0 + 2.0 * 0.2 * 100.0 * 3.0) as i64);
        assert_eq!(time, 4800.0);
        assert!((emergency_refuel(0.1, 400.0, 56.79, 10.0) - (0.1 + 56.79 / 400.0)).abs() < 1e-6);
        assert!((emergency_refuel(0.1, 50.0, 56.79, 10.0) - 0.3).abs() < 1e-6);
        assert_eq!(emergency_refuel(0.99, 50.0, 56.79, 10.0), 1.0);
        assert_eq!(assistance_fuel_money(2.0, 56.79, 3.0, 150.0), 2.0 * 56.79 * 3.0 + 150.0);
        assert_eq!(assistance_recharge_money(2.0, 100.0, 150.0), 350.0);
        assert_eq!(assistance_minutes(1800.0), 30);
    }
}
