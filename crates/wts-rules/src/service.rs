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

    /// One frame of holding the pump. Returns false once the tank is full.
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
    pub fn finish(self, employer_pays: bool, events: &mut Vec<RulesEvent>) -> i64 {
        if employer_pays {
            events.push(RulesEvent::Message("@@fuel_paid_by_employer@@"));
            return 0;
        }
        let amount = (self.total + 0.5).floor() as i64;
        if amount > 0 {
            events.push(RulesEvent::Money { reason: MoneyReason::Fuel, amount });
        }
        if self.price_per_liter > 0.0 { (self.total / f64::from(self.price_per_liter)).round() as i64 } else { 0 }
    }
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
