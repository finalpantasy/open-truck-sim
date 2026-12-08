//! Damage, wear and repair cost, after the behavior spec `rules.md` section 3 (lane C2). The
//! coefficients and ratios are `damage_data.sii`, restore prices `service_data.sii`.
//!
//! One value stands for all wheels (hits and wear treat them alike; a raised lift axle, which wears
//! nothing, is not modeled). Damage effects on driving are not specified.

use crate::defs::RulesDefs;
use crate::insurance::Coinsurance;
use crate::events::RulesEvent;
use crate::input::{Contact, RulesInput};

pub const CABIN: usize = 0;
pub const CHASSIS: usize = 1;
pub const ENGINE: usize = 2;
pub const TRANSMISSION: usize = 3;
pub const WHEELS: usize = 4;
/// Trailer parts: body, chassis, wheels.
pub const T_BODY: usize = 0;
pub const T_CHASSIS: usize = 1;
pub const T_WHEELS: usize = 2;

/// Contacts at or under this normal speed do nothing.
const MIN_SPEED_MPS: f32 = 1.38;
/// No further contact damage for this long after a damaging contact.
const COOLDOWN_S: f32 = 0.4;
const TRAILER_COOLDOWN_S: f32 = 0.5;
/// Engine and transmission are hit only by a bigger blow.
const DRIVETRAIN_MIN: f32 = 0.02;

/// Damage fractions, 0 to 1. `*_unfixable` is wear a repair never removes.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct DamageState {
    pub truck: [f32; 5],
    pub truck_unfixable: [f32; 5],
    pub trailer: [f32; 3],
    pub trailer_unfixable: [f32; 3],
    pub cargo: f32,
    /// Raw damage of truck-body hits not yet handed to the insurance (damage-effects.md 9.3).
    pub new_severity: f32,
    /// Integrity odometer, game km.
    pub odometer_km: f64,
    cooldown_s: f32,
    /// The trailer's own contact cooldown (0.5 s, spec 3.5).
    trailer_cooldown_s: f32,
}

fn add(v: &mut f32, x: f32) {
    *v = (*v + x).clamp(0.0, 1.0);
}

impl DamageState {
    /// The truck's core value (damage-effects.md 1.2): the worst of cabin, chassis, engine and transmission,
    /// damage plus unfixable. Wheels are not in it. The HUD bar shows it.
    pub fn truck_total(&self) -> f32 {
        [CABIN, CHASSIS, ENGINE, TRANSMISSION].iter().map(|&n| (self.truck[n] + self.truck_unfixable[n]).min(1.0)).fold(0.0, f32::max)
    }
    /// The trailer's core value (9.1): the worse of body and chassis.
    pub fn trailer_total(&self) -> f32 {
        [T_BODY, T_CHASSIS].iter().map(|&n| (self.trailer[n] + self.trailer_unfixable[n]).min(1.0)).fold(0.0, f32::max)
    }
    /// Quick travel with a trailer (9.1, measured check 16): refused when its core is above 0.2 or its wheels
    /// (or core) above 0.6; otherwise the trailer comes along coupled at the truck-only price.
    pub fn trailer_may_quick_travel(&self) -> bool {
        let wheels = (self.trailer[T_WHEELS] + self.trailer_unfixable[T_WHEELS]).min(1.0);
        self.trailer_total() <= 0.2 && wheels.max(self.trailer_total()) <= 0.6
    }

    /// Every increment grows with the odometer (spec 3.1).
    fn age(&self) -> f32 {
        1.0 + 1e-6 * self.odometer_km as f32
    }

    /// The size of one contact before the part ratios (spec 3.2 steps 1 to 5).
    pub fn contact_size(d: &RulesDefs, coef: f32, c: &Contact) -> f32 {
        let v = c.normal_speed_mps.abs();
        if v <= MIN_SPEED_MPS {
            return 0.0;
        }
        let mut e = v * v;
        if c.light_object {
            e *= 0.08;
        }
        for mass in [c.own_mass_kg, c.other_mass_kg].into_iter().flatten() {
            if mass < 3000.0 {
                e *= 0.4;
            }
        }
        let (side, roof) = (d.damage.side_damage_factor, d.damage.roof_damage_factor);
        let h = c.normal_up.clamp(-1.0, 1.0);
        let s = if h <= 0.0 { side - (roof - side) * h } else { side + (1.0 - side) * h };
        s * e * coef
    }

    /// Spread on the truck (spec 3.4).
    fn spread_truck(&mut self, d: &RulesDefs, size: f32) {
        let g = self.age();
        for n in 0..5 {
            if (n == ENGINE || n == TRANSMISSION) && size <= DRIVETRAIN_MIN {
                continue;
            }
            add(&mut self.truck[n], size * d.damage.truck_ratio[n] * g);
            add(&mut self.truck_unfixable[n], size * d.damage.truck_unfixable_ratio[n] * g);
        }
    }

    /// Spread on the trailer with `size`, then the cargo with `cargo_size` (spec 3.5): the truck's `d` on a truck hit,
    /// the trailer's `d_t` on its own, so `truck_to_trailer_dmg` reaches cargo once. Returns the cargo damage added.
    fn hit_trailer(&mut self, d: &RulesDefs, size: f32, cargo_size: f32, fragility: f32) -> f32 {
        let g = self.age();
        for n in 0..3 {
            add(&mut self.trailer[n], size * d.damage.trailer_ratio[n] * g);
            add(&mut self.trailer_unfixable[n], size * d.damage.trailer_unfixable_ratio[n] * g);
        }
        let f = if fragility > 0.0 { fragility } else { 0.001 };
        let worn = (self.trailer[T_BODY] + self.trailer_unfixable[T_BODY]).clamp(0.0, 1.0);
        let cargo = f * cargo_size * d.damage.truck_to_trailer_dmg * d.damage.cargo_damage_ratio * (1.0 + 2.0 * worn);
        add(&mut self.cargo, cargo);
        cargo
    }

    fn contact(&mut self, d: &RulesDefs, c: &Contact, i: &RulesInput, events: &mut Vec<RulesEvent>) {
        let share = d.damage.truck_to_trailer_dmg;
        let (truck, trailer);
        let mut cargo = 0.0;
        if let Some(w) = c.drag_speed_mps {
            trailer = w.abs() * d.damage.dragged_trailer_damage_coef;
            cargo = self.hit_trailer(d, trailer, trailer, i.cargo_fragility);
            truck = trailer * share;
            self.spread_truck(d, truck);
        } else if c.on_trailer {
            trailer = Self::contact_size(d, d.damage.trailer_damage_coef, c);
            if trailer <= 0.0 {
                return;
            }
            cargo = self.hit_trailer(d, trailer, trailer, i.cargo_fragility);
            truck = if i.trailer_attached { trailer * share } else { 0.0 };
            self.spread_truck(d, truck);
        } else {
            truck = Self::contact_size(d, d.damage.truck_damage_coef, c);
            if truck <= 0.0 {
                return;
            }
            self.new_severity += truck;
            self.spread_truck(d, truck);
            trailer = if i.trailer_attached { truck * share } else { 0.0 };
            if i.trailer_attached {
                cargo = self.hit_trailer(d, trailer, truck, i.cargo_fragility);
            }
        }
        if c.on_trailer || c.drag_speed_mps.is_some() {
            self.trailer_cooldown_s = TRAILER_COOLDOWN_S;
        } else {
            self.cooldown_s = COOLDOWN_S;
        }
        events.push(RulesEvent::Hit { truck, trailer, cargo });
    }

    /// One km of wear (spec 3.6).
    fn wear_km(&mut self, d: &RulesDefs, trailer: bool) {
        let g = self.age();
        for n in 0..5 {
            add(&mut self.truck[n], d.damage.truck_wear[n] * g);
            add(&mut self.truck_unfixable[n], d.damage.truck_wear_unfixable[n] * g);
        }
        if trailer {
            for n in 0..3 {
                add(&mut self.trailer[n], d.damage.trailer_wear[n] * g);
                add(&mut self.trailer_unfixable[n], d.damage.trailer_wear_unfixable[n] * g);
            }
        }
    }

    pub fn step(&mut self, d: &RulesDefs, i: &RulesInput, events: &mut Vec<RulesEvent>) {
        self.cooldown_s = (self.cooldown_s - i.dt).max(0.0);
        self.trailer_cooldown_s = (self.trailer_cooldown_s - i.dt).max(0.0);
        let before = self.odometer_km.floor();
        self.odometer_km += f64::from(i.speed_mps.abs() * i.dt * i.time_scale) / 1000.0;
        for _ in 0..(self.odometer_km.floor() - before) as u32 {
            self.wear_km(d, i.trailer_attached);
        }
        if let Some(c) = &i.contact {
            let wait = if c.on_trailer || c.drag_speed_mps.is_some() { self.trailer_cooldown_s } else { self.cooldown_s };
            if wait <= 0.0 {
                self.contact(d, c, i, events);
            }
        }
    }

    /// Repair price (spec 3.7): `prices` are the accessory prices behind cabin, chassis, engine and
    /// transmission, `wheel_prices` one per wheel or tyre accessory.
    pub fn repair_cost(&self, prices: [f32; 4], wheel_prices: &[f32]) -> i64 {
        let part = |n: usize, price: f32| {
            let f = self.truck[n].min(1.0 - self.truck_unfixable[n]);
            if f >= 0.01 { (price * f) as i64 } else { 0 }
        };
        (0..4).map(|n| part(n, prices[n])).sum::<i64>() + wheel_prices.iter().map(|p| part(WHEELS, *p)).sum::<i64>()
    }

    /// Confirms a repair of the truck rows and, when `trailer_cost` is above 0, the trailer rows: damage goes,
    /// unfixable wear stays, and the insurance applies once to the sum. No balance check and no autosave.
    pub fn repair(&mut self, prices: [f32; 4], wheel_prices: &[f32], trailer_cost: i64, insurance: &Coinsurance, events: &mut Vec<RulesEvent>) {
        let amount = insurance.pays(self.repair_cost(prices, wheel_prices) + trailer_cost);
        self.truck = [0.0; 5];
        if trailer_cost > 0 {
            self.trailer = [0.0; 3];
        }
        if amount > 0 {
            events.push(RulesEvent::Money { reason: crate::MoneyReason::Repair, amount });
        }
    }

    /// Total restoration of the truck (not the trailers): refused, changing nothing, when `balance` is below the
    /// price; otherwise all damage and unfixable wear and the integrity odometer go to 0. Not insured.
    pub fn restore_truck(&mut self, accessory_prices: &[f32], balance: i64, events: &mut Vec<RulesEvent>) -> bool {
        let price = crate::insurance::restoration_price(accessory_prices);
        if balance < price {
            return false;
        }
        self.truck = [0.0; 5];
        self.truck_unfixable = [0.0; 5];
        self.odometer_km = 0.0;
        events.push(RulesEvent::Money { reason: crate::MoneyReason::Repair, amount: price });
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::defs::fixture::defs;

    /// The fixture with the stock coefficient, so the spec's examples hold.
    fn spec_defs() -> RulesDefs {
        let mut d = defs();
        d.damage.truck_damage_coef = 0.0007;
        d
    }

    fn side(v: f32) -> Contact {
        Contact { normal_speed_mps: v, ..Default::default() }
    }

    fn near(a: f32, b: f32) {
        assert!((a - b).abs() < 1e-5, "{a} != {b}");
    }

    #[test]
    fn a_wall_hit_matches_the_specs_example() {
        let d = spec_defs();
        let mut s = DamageState::default();
        s.step(&d, &RulesInput { dt: 0.01, contact: Some(side(10.0)), ..Default::default() }, &mut Vec::new());
        near(s.truck[CABIN], 0.336);
        near(s.truck[CHASSIS], 0.42);
        near(s.truck[ENGINE], 0.21);
        near(s.truck[TRANSMISSION], 0.126);
        near(s.truck[WHEELS], 0.063);
        near(s.truck_unfixable[CABIN], 0.0168);
        assert_eq!(s.trailer, [0.0; 3]);
    }

    #[test]
    fn speed_floor_small_vehicle_and_direction() {
        let d = spec_defs();
        let size = |c: &Contact| DamageState::contact_size(&d, 0.0007, c);
        assert_eq!(size(&side(1.38)), 0.0);
        near(size(&Contact { other_mass_kg: Some(1500.0), ..side(5.0) }), 0.042);
        near(size(&Contact { light_object: true, ..side(10.0) }), 0.42 * 0.08);
        near(size(&Contact { normal_up: -1.0, ..side(10.0) }), 11.0 * 100.0 * 0.0007);
        near(size(&Contact { normal_up: 1.0, ..side(10.0) }), 100.0 * 0.0007);
    }

    #[test]
    fn only_truck_body_hits_count_for_insurance_severity() {
        let d = spec_defs();
        let mut s = DamageState::default();
        s.step(&d, &RulesInput { dt: 0.1, trailer_attached: true, contact: Some(Contact { on_trailer: true, ..side(10.0) }), ..Default::default() }, &mut Vec::new());
        assert_eq!(s.new_severity, 0.0);
        s.step(&d, &RulesInput { dt: 0.1, contact: Some(side(10.0)), ..Default::default() }, &mut Vec::new());
        near(s.new_severity, DamageState::contact_size(&d, d.damage.truck_damage_coef, &side(10.0)));
    }

    #[test]
    fn total_restoration_is_refused_short_of_money_and_a_repair_is_not() {
        // Check 15: restoration refuses and changes nothing; a plain repair has no balance test.
        let mut s = DamageState { truck: [0.2; 5], truck_unfixable: [0.1; 5], odometer_km: 20000.0, ..Default::default() };
        let before = s;
        let mut ev = Vec::new();
        let price = crate::insurance::restoration_price(&[100_000.0, 50_000.0]);
        assert_eq!(price, 167_000);
        assert!(!s.restore_truck(&[100_000.0, 50_000.0], price - 1, &mut ev));
        assert_eq!((s, ev.len()), (before, 0));
        s.repair([10_000.0; 4], &[], 0, &Coinsurance::default(), &mut ev);
        assert_eq!(ev, vec![RulesEvent::Money { reason: crate::MoneyReason::Repair, amount: 1000 }]);
        assert!(s.restore_truck(&[100_000.0, 50_000.0], price, &mut ev));
        assert_eq!((s.truck_unfixable, s.odometer_km), ([0.0; 5], 0.0));
    }

    #[test]
    fn a_damaged_trailer_cannot_quick_travel() {
        let t = |chassis, body, wheels| DamageState { trailer: [body, chassis, wheels], ..Default::default() }.trailer_may_quick_travel();
        assert!(!t(0.21, 0.0, 0.0));
        assert!(!t(0.0, 0.21, 0.0));
        assert!(t(0.19, 0.0, 0.59));
        assert!(!t(0.19, 0.0, 0.61));
    }

    #[test]
    fn a_small_hit_spares_engine_and_transmission_and_the_cooldown_holds() {
        let d = spec_defs();
        let mut s = DamageState::default();
        let i = RulesInput { dt: 0.1, contact: Some(side(2.0)), ..Default::default() };
        let mut ev = Vec::new();
        s.step(&d, &i, &mut ev);
        assert_eq!((s.truck[ENGINE], s.truck[TRANSMISSION]), (0.0, 0.0));
        assert!(s.truck[CHASSIS] > 0.0);
        s.step(&d, &i, &mut ev);
        assert_eq!(ev.len(), 1, "inside 0.4 s");
        for _ in 0..4 {
            s.step(&d, &i, &mut ev);
        }
        assert_eq!(ev.len(), 2);
    }

    #[test]
    fn the_trailer_takes_a_share_and_the_cargo_follows() {
        let d = spec_defs();
        let mut s = DamageState::default();
        s.step(&d, &RulesInput { dt: 0.01, contact: Some(side(10.0)), trailer_attached: true, cargo_fragility: 0.5, ..Default::default() }, &mut Vec::new());
        let dt = 0.42 * 0.2;
        near(s.trailer[T_CHASSIS], dt);
        let worn = dt * 0.8 + dt * 0.04;
        near(s.cargo, 0.5 * 0.42 * 0.2 * (1.0 + 2.0 * worn));
    }

    #[test]
    fn wear_comes_in_whole_game_km_and_grows_with_age() {
        let d = defs();
        let mut s = DamageState::default();
        // 20 m/s at scale 19 for 10 s = 3.8 game km.
        for _ in 0..10 {
            s.step(&d, &RulesInput { dt: 1.0, speed_mps: 20.0, time_scale: 19.0, ..Default::default() }, &mut Vec::new());
        }
        assert!((s.truck[ENGINE] - 6e-6).abs() < 1e-9, "three whole km");
        assert!((s.truck_unfixable[WHEELS] - 6e-5).abs() < 1e-8);
        assert_eq!(s.truck[CABIN], 0.0);
        let mut old = DamageState { odometer_km: 500_000.0, ..Default::default() };
        old.spread_truck(&d, 0.1);
        near(old.truck[CHASSIS], 0.15);
    }

    #[test]
    fn repair_charges_parts_over_one_percent_and_keeps_unfixable() {
        let mut s = DamageState { truck: [0.5, 0.005, 0.0, 0.0, 0.1], truck_unfixable: [0.0, 0.0, 0.0, 0.0, 0.05], ..Default::default() };
        let mut ev = Vec::new();
        s.repair([1000.0, 2000.0, 3000.0, 4000.0], &[100.0, 100.0], 0, &Coinsurance::default(), &mut ev);
        assert_eq!(ev, vec![RulesEvent::Money { reason: crate::MoneyReason::Repair, amount: 520 }]);
        assert_eq!(s.truck, [0.0; 5]);
        assert_eq!(s.truck_unfixable[WHEELS], 0.05);
    }
}
