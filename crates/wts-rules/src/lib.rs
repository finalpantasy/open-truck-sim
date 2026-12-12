//! Truck rules that run while you drive (lane C1): fuel, damage, offences and fines, fatigue and sleep.
//!
//! Shape: the simulation fills a [`RulesInput`] once a frame; [`Rules::step`] returns the
//! [`RulesEvent`]s of that frame. Money goes out as [`RulesEvent::Money`] for the economy lane (B1)
//! to book; the HUD lane reads [`Rules::view`]. Nothing here draws, saves or books.
//!
//! Numbers come from the player's install at run time ([`defs::RulesDefs`]: `def/police_data.sii`,
//! `def/damage_data.sii`, `def/economy_data.sii`, `def/service_data.sii`, `def/game_data.sii`).
//! The rules follow the behavior spec `rules.md`. What the spec leaves open has a line in
//! `run/lanes/re-questions.md` and is left out, never filled with a fitted number.

pub mod camera_window;
pub mod crossing;
pub mod damage;
pub mod damage_rules;
pub mod defs;
pub mod enforcement;
pub mod events;
pub mod fatigue;
pub mod fatigue_rules;
pub mod ferry;
pub mod fines;
pub mod fines_rules;
pub mod fuel;
pub mod fuel_rules;
pub mod input;
pub mod insurance;
pub mod service;
pub mod stations;
pub mod tollgate;
pub mod tolls;
pub mod truck_limit;
pub mod tolls_rules;

pub use events::{MoneyReason, RulesEvent};
pub use input::RulesInput;

use damage::DamageState;
pub use defs::RulesDefs;
use fatigue::Fatigue;
use fines::Offences;
use fuel::{Fuel, FuelDefs};

/// All rule state of one truck (and its trailer and cargo).
pub struct Rules {
    pub defs: RulesDefs,
    pub fuel: Fuel,
    pub damage: DamageState,
    pub offences: Offences,
    pub fatigue: Fatigue,
    pub insurance: insurance::Coinsurance,
    /// Metres driven, for wear per km.
    odometer_m: f64,
}

/// What the HUD lane draws, copied out so it holds no borrow.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct RulesView {
    pub fuel_liters: f32,
    pub tank_liters: f32,
    pub fatigue_minutes: u32,
    pub minutes_until_break: u32,
    pub truck_damage: f32,
    pub trailer_damage: f32,
    pub cargo_damage: f32,
}

impl Rules {
    pub fn new(defs: RulesDefs, fuel: FuelDefs, fuel_fraction: f32) -> Self {
        let fatigue = Fatigue::new(&defs);
        Rules { fuel: Fuel::new(fuel, fuel_fraction), damage: DamageState::default(), offences: Offences::default(), fatigue, insurance: Default::default(), odometer_m: 0.0, defs }
    }

    /// One frame. `events` is appended to (the caller clears it), so no allocation once it has grown.
    pub fn step(&mut self, i: &RulesInput, events: &mut Vec<RulesEvent>) {
        if i.dt <= 0.0 {
            return;
        }
        self.odometer_m += f64::from(i.speed_mps.abs() * i.dt);
        self.fuel.step(i, events);
        self.damage.step(&self.defs, i, events);
        self.insurance.accident_severity += std::mem::take(&mut self.damage.new_severity);
        self.fatigue.step(i, events);
        self.offences.break_overdue = self.fatigue.break_due;
        self.offences.step(&self.defs, i, events);
    }

    pub fn odometer_km(&self) -> f64 {
        self.odometer_m / 1000.0
    }

    pub fn view(&self) -> RulesView {
        RulesView {
            fuel_liters: self.fuel.liters(),
            tank_liters: self.fuel.defs.tank_liters,
            fatigue_minutes: self.fatigue.fatigue,
            minutes_until_break: self.fatigue.minutes_until_break(),
            truck_damage: self.damage.truck_total(),
            trailer_damage: self.damage.trailer_total(),
            cargo_damage: self.damage.cargo,
        }
    }
}
