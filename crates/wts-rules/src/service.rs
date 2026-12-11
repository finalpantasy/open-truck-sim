//! Station refuelling, the emergency refuel and the tow, after the behavior spec `rules.md` 1.7.
//!
//! Source (public): the country files (`def/country.sii` and what it includes) with `fuel_price`,
//! `petrol_price`, `driving_tired_offence`; field names as the files write them.
//!

use std::collections::BTreeMap;

use wts_formats::defs::definitions;
use wts_formats::sii::Unit;
use wts_formats::vfs::Vfs;

use crate::defs::RulesDefs;
use crate::events::{MoneyReason, RulesEvent};
use crate::fuel::{EngineKind, Fuel};

#[derive(Clone, Copy, Debug, Default, PartialEq)]
/// tolls-enforcement-complete.md B2 per-country looked-up values (fuel price, petrol price, driving_tired_offence).
pub struct Country {
    pub fuel_price: f32,
    pub petrol_price: f32,
    pub driving_tired_offence: bool,
}

impl Country {
    pub fn from_unit(u: &Unit) -> Self {
        let num = |k: &str| u.get(k).and_then(|v| v.trim().parse().ok()).unwrap_or(0.0);
        Country { fuel_price: num("fuel_price"), petrol_price: num("petrol_price"), driving_tired_offence: u.get("driving_tired_offence") == Some("true") }
    }

    /// rules-complete.md F6 price per liter by country.
    pub fn price(&self, kind: EngineKind) -> f32 {
        if kind == EngineKind::Petrol { self.petrol_price } else { self.fuel_price }
    }
}

/// Countries by token (`california`).
pub fn countries(vfs: &Vfs) -> BTreeMap<String, Country> {
    definitions(vfs, "def", "country").iter().map(|(name, u)| (name.rsplit('.').next().unwrap_or(name).to_string(), Country::from_unit(u))).collect()
}

/// A pump adds one step every this many real seconds (spec 1.7).
const STEP_S: f32 = 0.3;
/// The first nine steps, liters; then the big step, or the small one for a tank under 100 l.
const SLOW_L: f32 = 0.618_034;
const FAST_L: f32 = 16.180_34;
const FAST_SMALL_L: f32 = 1.618_034;

/// One stop at a pump.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StationRefuel {
    pub price_per_liter: f32,
    total: f64,
    timer_s: f32,
    steps: u32,
}

impl StationRefuel {
    /// The price at a fuel-pump map item (spec 1.7): the country price times `1 - fuel_discount_in_garage`.
    /// Gas-station prefabs pay the full price, so pass the country price to `new` for those.
    pub fn garage_price(d: &RulesDefs, country_price: f32) -> f32 {
        country_price * (1.0 - d.economy.fuel_discount_in_garage)
    }

    pub fn new(price_per_liter: f32) -> Self {
        StationRefuel { price_per_liter, total: 0.0, timer_s: 0.0, steps: 0 }
    }

    /// One frame at the pump (R5-4): fills only while the interaction key is held and the engine is off; otherwise the step counter
    /// and the timer reset to 0. No speed test. Returns false once the tank is full.
    /// rules-complete.md F4 interaction key handler for refuel (R5-4).
    pub fn hold(&mut self, fuel: &mut Fuel, dt: f32, key_held: bool, engine_running: bool) -> bool {
        if !key_held || engine_running {
            self.steps = 0;
            self.timer_s = 0.0;
            return fuel.fraction < 1.0;
        }
        self.pump(fuel, dt)
    }

    /// One frame of holding the pump. Returns false once the tank is full.
    /// rules-complete.md F5 refuel step controller (R5-5).
    pub fn pump(&mut self, fuel: &mut Fuel, dt: f32) -> bool {
        self.timer_s += dt;
        while self.timer_s >= STEP_S && fuel.fraction < 1.0 {
            self.timer_s -= STEP_S;
            self.steps += 1;
            let step = match self.steps {
                1..=9 => SLOW_L,
                _ if fuel.defs.tank_liters >= 100.0 => FAST_L,
                _ => FAST_SMALL_L,
            };
            self.fill(fuel, step);
        }
        fuel.fraction < 1.0
    }

    /// Puts up to `want` liters in and adds their price to the stop's total.
    pub fn fill(&mut self, fuel: &mut Fuel, want: f32) -> f32 {
        let got = fuel.add(want);
        self.total += f64::from(got) * f64::from(self.price_per_liter);
        got
    }

    /// Pushes the payment (whole dollars, half up) and returns the liters paid for.
    /// rules-complete.md FUEL-48 refuel mode exit: payment on exit.
    pub fn finish(self, employer_pays: bool, events: &mut Vec<RulesEvent>) -> i64 {
        if employer_pays {
            events.push(RulesEvent::Message("@@fuel_paid_by_employer@@"));
            return 0;
        }
        let (amount, liters) = refuel_bill(self.total as f32, self.price_per_liter);
        if amount > 0 {
            events.push(RulesEvent::Money { reason: MoneyReason::Fuel, amount });
        }
        liters
    }
}

/// The bill of one pump stop (rules-complete.md 9.2 b8, oracle `money-fuelpay`): `money = floor(total + 0.5)` and
/// `liters = floor(total / price + 0.5)`, both in single precision; a stop whose money is 0 charges nothing and adds no liters.
pub fn refuel_bill(total: f32, price: f32) -> (i64, i64) {
    let money = (total + 0.5).floor() as i64;
    if money == 0 {
        return (0, 0);
    }
    (money, (total / price + 0.5).floor() as i64)
}

/// Pushes the payment and returns the game seconds it takes (spec 1.7; a tank under 100 l gets `refuel_fuel_small`).
pub fn emergency_refuel(d: &RulesDefs, fuel: &mut Fuel, price_per_liter: f32, events: &mut Vec<RulesEvent>) -> Option<f32> {
    let e = &d.economy;
    let liters = if fuel.defs.tank_liters < 100.0 { e.refuel_fuel_small } else { e.refuel_fuel };
    let amount = (price_per_liter * liters * e.refuel_price_factor + e.refuel_price_base) as i64;
    fuel.add(liters);
    events.push(RulesEvent::Money { reason: MoneyReason::EmergencyRefuel, amount });
    Some(e.refuel_time_base)
}

/// Tow over a straight-line distance: (price, game seconds).
pub fn tow(d: &RulesDefs, meters: f32, price_per_liter: f32, tank_liters: f32) -> (i64, f32) {
    let e = &d.economy;
    let price = meters * e.tow_price_factor + e.tow_price_base + price_per_liter * e.tow_fuel_ratio * tank_liters * e.refuel_price_factor;
    (price as i64, e.tow_time_base + meters * e.tow_time_factor)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::defs::fixture::{defs, parse};
    use crate::fuel::FuelDefs;

    fn empty_tank() -> Fuel {
        Fuel::new(FuelDefs { tank_liters: 400.0, ..Default::default() }, 0.0)
    }

    #[test]
    fn a_country_reads_its_prices() {
        // tolls-enforcement-complete.md B2 a state line changes only looked-up values: fuel price and driving_tired_offence come from the country def
        let u = parse("SiiNunit\n{\ncountry_data : country.data.test {\n fuel_price: 2.16938\n petrol_price: 1.5\n driving_tired_offence: true\n}\n}\n");
        let c = Country::from_unit(&u[0]);
        assert_eq!((c.price(EngineKind::Diesel), c.price(EngineKind::Petrol), c.driving_tired_offence), (2.16938, 1.5, true));
    }

    #[test]
    fn a_station_stop_bills_once_in_whole_dollars() {
        let mut tank = empty_tank();
        let mut s = StationRefuel::new(2.16938);
        for _ in 0..100 {
            s.fill(&mut tank, 1.0);
        }
        let mut ev = Vec::new();
        assert_eq!(s.finish(false, &mut ev), 100);
        assert_eq!(ev, vec![RulesEvent::Money { reason: MoneyReason::Fuel, amount: 217 }]);
        let mut ev = Vec::new();
        StationRefuel::new(2.0).finish(true, &mut ev);
        assert_eq!(ev, vec![RulesEvent::Message("@@fuel_paid_by_employer@@")]);
    }

    #[test]
    fn emergency_refuel_and_tow_follow_the_economy_file() {
        let d = defs();
        let mut ev = Vec::new();
        assert_eq!(emergency_refuel(&d, &mut empty_tank(), 2.0, &mut ev), Some(1800.0));
        assert_eq!(ev, vec![RulesEvent::Money { reason: MoneyReason::EmergencyRefuel, amount: (2.0f32 * 56.79 * 3.0 + 150.0) as i64 }]);
        assert_eq!(tow(&d, 1000.0, 2.0, 400.0), (550, 4800.0));
    }

    #[test]
    fn a_small_tank_gets_ten_liters() {
        let d = defs();
        let mut tank = empty_tank();
        tank.defs.tank_liters = 90.0;
        let mut ev = Vec::new();
        assert_eq!(emergency_refuel(&d, &mut tank, 2.0, &mut ev), Some(1800.0));
        assert_eq!(ev, vec![RulesEvent::Money { reason: MoneyReason::EmergencyRefuel, amount: (2.0f32 * 10.0 * 3.0 + 150.0) as i64 }]);
        assert!((tank.liters() - 10.0).abs() < 0.01);
    }

    #[test]
    fn the_pump_starts_slow_then_runs_fast_and_stops_full() {
        let mut tank = empty_tank();
        let mut s = StationRefuel::new(1.0);
        // 2.75 s of frames: nine slow steps.
        for _ in 0..275 {
            assert!(s.pump(&mut tank, 0.01));
        }
        assert!((tank.liters() - 9.0 * 0.618_034).abs() < 0.01, "{}", tank.liters());
        s.pump(&mut tank, 0.3);
        assert!((tank.liters() - 9.0 * 0.618_034 - 16.180_34).abs() < 0.01);
        assert!(!s.pump(&mut tank, 60.0));
        assert_eq!(tank.liters(), 400.0);
        let mut ev = Vec::new();
        assert_eq!(s.finish(false, &mut ev), 400);
    }
}

/// A paid service (damage-effects.md 5.2 as corrected 2026-12-08, code and game).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PaidService {
    /// The service screen's repair.
    Repair,
    Refuel,
    Recharge,
    AssistanceCall,
    Recover,
    AssistancePortal,
}

/// Only the paid-service dialogs (refuel, recharge, assistance call, recover, assistance portal) autosave; a
/// repair on the service screen writes no save.
pub fn autosaves(s: PaidService) -> bool {
    s != PaidService::Repair
}

#[cfg(test)]
mod autosave_tests {
    use super::*;

    #[test]
    fn a_repair_writes_no_save_and_the_five_dialogs_do() {
        assert!(!autosaves(PaidService::Repair));
        for s in [PaidService::Refuel, PaidService::Recharge, PaidService::AssistanceCall, PaidService::Recover, PaidService::AssistancePortal] {
            assert!(autosaves(s), "{s:?}");
        }
    }
}

/// Whether a mode (the prompt the item area asks for) is allowed for the vehicle (R5-3). `mask` is the vehicle-mode mask of the
/// vehicle kind (bit `1 << mode` set forbids), `kind` 0 truck / 1 bus / 2 car / 3 none (RUN RQ-1211-RT3), `job_object` a pending job object on the player.
/// Refuel (24) and the service prompt (1) have no further test: no speed or engine test on entering the area.
/// rules-complete.md F3 mode allowed for the vehicle (R5-3).
pub fn mode_allowed(mask: u32, kind: u32, mode: u32, job_object: bool) -> bool {
    if mode < 32 && mask & (1 << mode) != 0 {
        return false;
    }
    match mode {
        1 | 8 | 10 | 12 | 24 | 27 => true,
        2 | 14 => kind != 1,
        3 => !(kind == 1 && job_object),
        // Modes 29 and 30 were not read (rules-complete R5-3); the oracle (ocv-svc-modeallowed) shows them allowed for every kind: stub.
        29 | 30 => true,
        16 | 31 => kind == 1,
        _ => kind == 0,
    }
}

#[cfg(test)]
mod r5_tests {
    use crate::fuel::FuelDefs;
    use super::*;

    #[test]
    fn r5_3_mode_allowed_per_kind() {
        // rules-complete.md R5-3 mode allowed (section 9.1 row F3)
        for kind in [0, 1] {
            assert!(mode_allowed(0, kind, 24, false) && mode_allowed(0, kind, 1, false));
        }
        assert!(mode_allowed(0, 0, 15, false) && !mode_allowed(0, 1, 15, false));
        assert!(mode_allowed(0, 0, 2, false) && !mode_allowed(0, 1, 14, false));
        assert!(mode_allowed(0, 1, 3, false) && !mode_allowed(0, 1, 3, true) && mode_allowed(0, 0, 3, false) && mode_allowed(0, 0, 3, true));
        assert!(mode_allowed(0, 1, 16, false) && !mode_allowed(0, 0, 31, false));
        assert!(!mode_allowed(1 << 24, 0, 24, false));
    }

    #[test]
    fn r5_4_refuel_needs_the_key_held_with_the_engine_off() {
        let mut tank = Fuel::new(FuelDefs { tank_liters: 400.0, ..Default::default() }, 0.0);
        let mut s = StationRefuel::new(1.0);
        // key not held: nothing fills and the counters stay at 0
        for _ in 0..100 {
            assert!(s.hold(&mut tank, 0.01, false, false));
        }
        assert_eq!(tank.liters(), 0.0);
        // engine running: nothing fills even with the key held
        for _ in 0..100 {
            assert!(s.hold(&mut tank, 0.01, true, true));
        }
        assert_eq!(tank.liters(), 0.0);
        // held, engine off: the first step comes at 0.3 s
        for _ in 0..30 {
            s.hold(&mut tank, 0.0101, true, false);
        }
        assert!((tank.liters() - 0.618_034).abs() < 1e-4, "{}", tank.liters());
        // releasing resets the step counter to the slow steps
        for _ in 0..12 {
            s.hold(&mut tank, 0.3, true, false);
        }
        // the timer was mid-way (0.2 s), so a release must clear it, not only the steps
        s.hold(&mut tank, 0.2, true, false);
        s.hold(&mut tank, 0.01, false, false);
        s.hold(&mut tank, 0.3, false, false);
        let before = tank.liters();
        // 0.2 s of carried timer would make this 0.2 + 0.1 = 0.3 s step; after a reset it must not
        s.hold(&mut tank, 0.1, true, false);
        assert_eq!(tank.liters(), before);
        s.hold(&mut tank, 0.21, true, false);
        assert!((tank.liters() - before - 0.618_034).abs() < 1e-4);
    }
}

/// The sleep key (R5-4): the player's driving state is not 1 or 2 and |speed| <= 0.1 m/s, either sign (0.1 passes, 0.11 refuses).
/// rules-complete.md F9 time-skip offer and sleep key (R5-7).
pub fn sleep_key_ok(driving_state: i32, speed_mps: f32) -> bool {
    driving_state != 1 && driving_state != 2 && speed_mps.abs() <= 0.1
}

#[cfg(test)]
mod ocv_svc_tests {
    use super::*;

    #[test]
    fn r5_3_ocv_svc_modeallowed_rows() {
        let mut n = 0;
        for l in include_str!("../tests/data/ocv-svc-modeallowed.tsv").lines().skip(1).filter(|l| !l.trim().is_empty()) {
            let f: Vec<u32> = l.trim().split('\t').map(|v| v.parse().unwrap()).collect();
            assert_eq!(mode_allowed(f[3], f[1], f[0], f[2] != 0), f[4] != 0, "row {l}");
            n += 1;
        }
        assert_eq!(n, 528);
    }

    #[test]
    fn r5_4_ocv_svc_sleepkey_rows() {
        let mut n = 0;
        for l in include_str!("../tests/data/ocv-svc-sleepkey.tsv").lines().skip(1).filter(|l| !l.trim().is_empty()) {
            let f: Vec<&str> = l.trim().split('\t').collect();
            let req: i32 = f[2].parse().unwrap();
            assert_eq!(sleep_key_ok(f[0].parse().unwrap(), f[1].parse().unwrap()), req == 22, "row {l}");
            n += 1;
        }
        assert_eq!(n, 60);
    }
}
