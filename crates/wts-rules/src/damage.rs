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
/// A group-2 body with a mass value up to this (inclusive) is a light object.
const LIGHT_MASS: f32 = 0.175;
const LIGHT_FACTOR: f32 = 0.08;
/// AI traffic body value below this (strict) is a car or light pickup.
const CAR_VALUE_LIMIT: f32 = 3000.0;
const CAR_FACTOR: f32 = 0.4;
/// Wheel lift value at or above which a wheel index wears nothing.
const LIFT_SKIP: f32 = 0.5;

/// `g = 1 + 1e-6 * (whole km + fraction)` of one vehicle's integrity odometer (15.1 rule 6).
fn age_of(odometer_km: f64) -> f32 {
    1.0 + 1e-6 * odometer_km as f32
}

/// Direction factor `s` (15.1 rule 3): `h = 1 - 2 (x^2 + z^2)` is the vertical part of the truck's up axis;
/// `6 - 5h` for `h > 0` (side factor and 1), `6 + 5|h|` for `h <= 0` (side and roof factor).
pub fn direction_factor(d: &RulesDefs, quat_x: f32, quat_z: f32) -> f32 {
    let (side, roof) = (d.damage.side_damage_factor, d.damage.roof_damage_factor);
    let h = 1.0 - 2.0 * (quat_x * quat_x + quat_z * quat_z);
    if h > 0.0 { side + (1.0 - side) * h } else { side - (roof - side) * h }
}

/// Wheel wear steps of one wheel index (15.1 rule 8): every qualifying accessory (wheel or tire type with an index)
/// adds one step, none when the index's lift value is `>= 0.5`. Stock trucks have one per index.
pub fn wheel_wear_steps(qualifying_accessories: u32, lift: f32) -> u32 {
    if lift >= LIFT_SKIP { 0 } else { qualifying_accessories }
}

/// Damage fractions, 0 to 1. `*_unfixable` is wear a repair never removes.
#[derive(Clone, Copy, Debug, PartialEq)]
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
    /// The truck's hit timer (15.1 rule 1b): a hit sets 0.4 s, it counts down and is not floored at 0. Contacts pass only
    /// while it is strictly below 0.
    hit_timer_s: f32,
    /// The coupled trailer's own integrity odometer, game km (its spread and wear use their own `g`, 15.1 rule 6).
    pub trailer_odometer_km: f64,
    /// The trailer's own contact cooldown (0.5 s, spec 3.5).
    trailer_cooldown_s: f32,
}

fn add(v: &mut f32, x: f32) {
    *v = (*v + x).clamp(0.0, 1.0);
}

impl Default for DamageState {
    fn default() -> Self {
        Self {
            truck: [0.0; 5],
            truck_unfixable: [0.0; 5],
            trailer: [0.0; 3],
            trailer_unfixable: [0.0; 3],
            cargo: 0.0,
            new_severity: 0.0,
            odometer_km: 0.0,
            hit_timer_s: -1.0,
            trailer_odometer_km: 0.0,
            trailer_cooldown_s: 0.0,
        }
    }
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

    /// `g` of the truck's own integrity odometer (15.1 rule 6).
    fn age(&self) -> f32 {
        age_of(self.odometer_km)
    }
    /// `g` of the trailer's own integrity odometer.
    fn trailer_age(&self) -> f32 {
        age_of(self.trailer_odometer_km)
    }

    /// The size `d` of one contact before the part ratios (15.1 rules 1 to 4), 0.0 when the contact is skipped.
    /// Gates (a) ignore flag and (b) the hit timer are the caller's (`step`); here (c) groups 3 and 16, (d) strict
    /// `v > 1.38`, (e) the scripted-group skip, then impulse, direction and `d = s * e * coef`.
    pub fn contact_size(d: &RulesDefs, coef: f32, c: &Contact) -> f32 {
        let (a, b) = (c.a, c.b);
        if [a.group, b.group].iter().any(|g| matches!(g, 3 | 16)) {
            return 0.0;
        }
        let v = c.normal_speed_mps.abs();
        if !(v > MIN_SPEED_MPS) {
            return 0.0;
        }
        // 1e: skipped only when all three hold: a scripted group (19..=21), the script test true, a record with flag byte 0.
        let scripted = [a.group, b.group].iter().any(|g| matches!(g, 19..=21));
        if scripted && c.script_test && c.script_flag == Some(0) {
            return 0.0;
        }
        let mut e = v * v;
        // A group-2 body with mass value at most 0.175 (inclusive; a static body, mass 0, qualifies).
        if [a, b].iter().any(|x| x.group == 2 && x.mass <= LIGHT_MASS) {
            e *= LIGHT_FACTOR;
        }
        // Each AI traffic body (either shape, so up to twice) in groups 4, 5, 22 with body value strictly under 3000.
        for x in [a, b] {
            if matches!(x.group, 4 | 5 | 22) && x.ai_vehicle_value.is_some_and(|val| val < CAR_VALUE_LIMIT) {
                e *= CAR_FACTOR;
            }
        }
        direction_factor(d, c.quat_x, c.quat_z) * e * coef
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

    // TODO(RUN DC-2 / DC-05): the identity of the "body value under 3000" (`ai_vehicle_value`) is narrowed, not settled; the
    // 0.4 factor above follows the vehicle-mass census until DC-2 answers.
    // TODO(cargo damage event, damage-effects.md 15.5 items 3 and 6): the severity/cargo/car-unit event is a call into the
    // game-event object and was not runnable; `hit_trailer`'s cargo term below is the older spec 3.5 estimate, not a 15.x rule.

    /// Spread on the trailer with `size`, then the cargo with `cargo_size` (spec 3.5): the truck's `d` on a truck hit,
    /// the trailer's `d_t` on its own, so `truck_to_trailer_dmg` reaches cargo once. Returns the cargo damage added.
    fn hit_trailer(&mut self, d: &RulesDefs, size: f32, cargo_size: f32, fragility: f32) -> f32 {
        let g = self.trailer_age();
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
            // 15.1 rule 9: `d_t = km/h * 2e-5` per call, only above 1 km/h.
            let kmh = w.abs() * 3.6;
            if !(kmh > 1.0) {
                return;
            }
            trailer = kmh * d.damage.dragged_trailer_damage_coef;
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
            self.hit_timer_s = COOLDOWN_S;
        }
        events.push(RulesEvent::Hit { truck, trailer, cargo });
    }

    /// Wear for `n` whole km (15.1 rule 8): `st = n * g`, engine and transmission damage `st * rate`, their unfixable
    /// share likewise, cabin and chassis rates 0 (data); each wheel gets `wheel_steps` times the wheel rates (see
    /// `wheel_wear_steps`; stock is 1). The trailer wears with its own `g`.
    /// TODO(RUN DW-1): what raises this call and with which `n` is open (damage-effects.md 15.5 item 1); `step` calls it
    /// once per whole km crossed with `n` = the km crossed, which is a placeholder cadence, not a settled rule.
    pub fn wear(&mut self, d: &RulesDefs, n: u32, trailer: bool, wheel_steps: u32) {
        let st = n as f32 * self.age();
        for p in 0..5 {
            let steps = if p == WHEELS { wheel_steps as f32 } else { 1.0 };
            add(&mut self.truck[p], st * d.damage.truck_wear[p] * steps);
            add(&mut self.truck_unfixable[p], st * d.damage.truck_wear_unfixable[p] * steps);
        }
        if trailer {
            let st = n as f32 * self.trailer_age();
            for p in 0..3 {
                add(&mut self.trailer[p], st * d.damage.trailer_wear[p]);
                add(&mut self.trailer_unfixable[p], st * d.damage.trailer_wear_unfixable[p]);
            }
        }
    }

    pub fn step(&mut self, d: &RulesDefs, i: &RulesInput, events: &mut Vec<RulesEvent>) {
        // Not floored at 0: a timer of exactly 0 still blocks (15.1 rule 1b). Bounded so it cannot run off.
        self.hit_timer_s = (self.hit_timer_s - i.dt).max(-1.0);
        self.trailer_cooldown_s = (self.trailer_cooldown_s - i.dt).max(0.0);
        let before = self.odometer_km.floor();
        let km = f64::from(i.speed_mps.abs() * i.dt * i.time_scale) / 1000.0;
        self.odometer_km += km;
        if i.trailer_attached {
            self.trailer_odometer_km += km;
        }
        let whole = (self.odometer_km.floor() - before) as u32;
        if whole > 0 {
            self.wear(d, whole, i.trailer_attached, 1);
        }
        if let Some(c) = &i.contact {
            // (a) ignore flag, (b) hit timer strictly below 0 (trailer hits: their own 0.5 s timer).
            let open = if c.on_trailer || c.drag_speed_mps.is_some() { self.trailer_cooldown_s <= 0.0 } else { self.hit_timer_s < 0.0 };
            if !c.ignore && open {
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
    use crate::input::ContactBody;

    /// The fixture with the stock coefficient, so the spec's examples hold.
    fn spec_defs() -> RulesDefs {
        let mut d = defs();
        d.damage.truck_damage_coef = 0.0007;
        d
    }

    fn upright(v: f32) -> Contact {
        Contact { normal_speed_mps: v, ..Default::default() }
    }

    /// On its side (h = 0, s = 6): the old specs worked examples.
    fn side(v: f32) -> Contact {
        Contact { normal_speed_mps: v, quat_x: std::f32::consts::FRAC_1_SQRT_2, ..Default::default() }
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
    fn speed_floor_light_object_car_and_direction() {
        let d = spec_defs();
        let size = |c: &Contact| DamageState::contact_size(&d, 0.0007, c);
        let car = ContactBody { group: 5, mass: 1.0, ai_vehicle_value: Some(1700.0) };
        assert_eq!(size(&side(1.38)), 0.0);
        near(size(&Contact { b: car, ..upright(5.0) }), 25.0 * 0.4 * 0.0007);
        // The factors multiply: a car plus a cone is 0.4 * 0.08.
        let cone = ContactBody { group: 2, mass: 0.0, ai_vehicle_value: None };
        near(size(&Contact { a: car, b: cone, ..upright(10.0) }), 0.07 * 0.4 * 0.08);
        near(size(&Contact { quat_x: 1.0, ..upright(10.0) }), 0.77);
        // h = 1 - 2 (x^2 + z^2): a quarter turn is on its side, 6.
        let q = std::f32::consts::FRAC_1_SQRT_2;
        near(direction_factor(&d, q, 0.0), 6.0);
        near(direction_factor(&d, 0.0, 0.0), 1.0);
        near(direction_factor(&d, 1.0, 0.0), 11.0);
    }

    #[test]
    fn script_skip_needs_all_three_parts() {
        let d = spec_defs();
        let scripted = ContactBody { group: 19, mass: 1.0, ai_vehicle_value: None };
        let size = |test, flag| DamageState::contact_size(&d, 0.0007, &Contact { b: scripted, script_test: test, script_flag: flag, ..upright(10.0) });
        assert_eq!(size(true, Some(0)), 0.0);
        near(size(true, Some(1)), 0.07);
        near(size(false, Some(0)), 0.07);
        near(size(true, None), 0.07);
    }

    fn rows(text: &str) -> Vec<Vec<f32>> {
        text.lines().filter(|l| !l.trim().is_empty()).map(|l| l.split('\t').map(|c| c.trim().parse::<f32>().unwrap_or(f32::NAN)).collect()).collect()
    }

    /// Relative 2e-5 plus a tiny absolute floor: the oracle values are 32-bit floats.
    fn close(a: f32, b: f32, what: &str) {
        assert!((a - b).abs() <= 2e-5 * b.abs() + 1e-9, "{what}: {a} != {b}");
    }

    /// `dmgwear-contact` (63 rows, numbers only): d or "no call" and the timer after, over v, orientation, groups, mass,
    /// vehicle value, script flag, ignore flag and timer.
    #[test]
    fn contact_table_gates_and_impulse() {
        let d = spec_defs();
        let n = include_str!("damage_r5/contact.tsv").lines().count();
        assert_eq!(n, 63);
        for line in include_str!("damage_r5/contact.tsv").lines() {
            let f: Vec<&str> = line.split('\t').collect();
            let p = |i: usize| f[i].parse::<f32>().unwrap();
            let body = |g: f32| ContactBody { group: g as u8, mass: p(7), ai_vehicle_value: Some(p(8)) };
            let c = Contact {
                normal_speed_mps: p(0),
                quat_x: p(2),
                quat_z: p(4),
                a: body(p(5)),
                b: body(p(6)),
                ignore: p(9) == 1.0,
                script_test: p(11) == 1.0,
                script_flag: Some(p(12) as u8),
                ..Default::default()
            };
            let mut s = DamageState { hit_timer_s: p(10), ..Default::default() };
            let mut ev = Vec::new();
            s.step(&d, &RulesInput { dt: 0.0, contact: Some(c), ..Default::default() }, &mut ev);
            close(s.hit_timer_s, p(13), line);
            match f[14] {
                "-" => assert!(ev.is_empty(), "{line}: expected no call"),
                x => match ev[..] {
                    [RulesEvent::Hit { truck, .. }] => close(truck, x.parse().unwrap(), line),
                    _ => panic!("{line}: expected one hit"),
                },
            }
        }
    }

    #[test]
    fn spread_tables_truck_and_trailer() {
        let d = spec_defs();
        for r in rows(include_str!("damage_r5/spread-truck.tsv")) {
            let mut s = DamageState { truck: [r[3]; 5], truck_unfixable: [r[3]; 5], odometer_km: f64::from(r[1]) + f64::from(r[2]), ..Default::default() };
            s.spread_truck(&d, r[0]);
            for (i, col) in [4, 5, 6, 7].into_iter().enumerate() {
                close(s.truck[i], r[col], &format!("truck part {i} {r:?}"));
                close(s.truck_unfixable[i], r[col + 4], &format!("truck unfixable {i} {r:?}"));
            }
            close(s.truck[WHEELS], r[14], "wheel");
            close(s.truck_unfixable[WHEELS], r[16], "wheel unfixable");
        }
        for r in rows(include_str!("damage_r5/spread-trailer.tsv")) {
            let mut s = DamageState { trailer: [r[3]; 3], trailer_unfixable: [r[3]; 3], trailer_odometer_km: f64::from(r[1]) + f64::from(r[2]), ..Default::default() };
            s.hit_trailer(&d, r[0], 0.0, 0.0);
            close(s.trailer[T_CHASSIS], r[5], "trailer chassis");
            close(s.trailer_unfixable[T_CHASSIS], r[9], "trailer chassis unfixable");
            close(s.trailer[T_BODY], r[12], "trailer body");
            close(s.trailer_unfixable[T_BODY], r[13], "trailer body unfixable");
            close(s.trailer[T_WHEELS], r[14], "trailer wheel");
            close(s.trailer_unfixable[T_WHEELS], r[16], "trailer wheel unfixable");
        }
    }

    #[test]
    fn wear_tables_truck_wheels_and_trailer() {
        let d = spec_defs();
        for r in rows(include_str!("damage_r5/wear-truck.tsv")) {
            let odo = f64::from(r[2]) + f64::from(r[3]);
            // Wheel indexes of the table: 0 has two accessories, 1 one, 2 none (no index or not a wheel), 3 one with lift r[1].
            for (steps, w, wu) in [(wheel_wear_steps(2, 0.0), 15, 17), (wheel_wear_steps(1, r[1]), 16, 18), (wheel_wear_steps(1, 0.0), 20, 22), (wheel_wear_steps(0, 0.0), 21, 23)] {
                let mut s = DamageState { truck: [r[4]; 5], truck_unfixable: [r[4]; 5], odometer_km: odo, ..Default::default() };
                s.wear(&d, r[0] as u32, false, steps);
                close(s.truck[CABIN], r[5], "cabin");
                close(s.truck[CHASSIS], r[6], "chassis");
                close(s.truck[ENGINE], r[7], "engine");
                close(s.truck[TRANSMISSION], r[8], "transmission");
                close(s.truck_unfixable[ENGINE], r[11], "engine unfixable");
                close(s.truck[WHEELS], r[w], &format!("wheel {r:?}"));
                close(s.truck_unfixable[WHEELS], r[wu], "wheel unfixable");
            }
        }
        for r in rows(include_str!("damage_r5/wear-trailer.tsv")) {
            let mut s = DamageState { trailer: [r[3]; 3], trailer_unfixable: [r[3]; 3], trailer_odometer_km: f64::from(r[1]) + f64::from(r[2]), ..Default::default() };
            s.wear(&d, r[0] as u32, true, 1);
            close(s.trailer[T_BODY], r[12], "trailer body");
            close(s.trailer[T_CHASSIS], r[5], "trailer chassis");
            // The table has no accessories, so no wheel index: wheels stay at the start value (the name lookup is not tabled).
            close(r[14], r[3], "table wheel");
        }
        // Our one-value wheels take the stock step: n * g * 2e-6 and 2e-5.
        let mut s = DamageState { trailer_odometer_km: 20_000.0, ..Default::default() };
        s.wear(&d, 45, true, 1);
        close(s.trailer[T_WHEELS], 45.0 * 1.02 * 2e-6, "trailer wheel step");
        close(s.trailer_unfixable[T_WHEELS], 45.0 * 1.02 * 2e-5, "trailer wheel unfixable step");
    }

    /// `dmgwear-snap-hud`: the core value the HUD truncates, in 32-bit floats.
    #[test]
    fn hud_core_value_table() {
        for r in rows(include_str!("damage_r5/hud.tsv")) {
            let s = DamageState { truck: [r[3], r[2], r[0], r[1], 0.0], truck_unfixable: [r[7], r[6], r[4], r[5], 0.0], ..Default::default() };
            close(s.truck_total(), r[8].min(1.0), &format!("{r:?}"));
        }
        // 0.29 plus 0.01 is 0.29999998 in f32.
        let s = DamageState { truck: [0.0, 0.29, 0.0, 0.0, 0.0], truck_unfixable: [0.0, 0.01, 0.0, 0.0, 0.0], ..Default::default() };
        assert_eq!(s.truck_total().to_bits(), 0.29999998_f32.to_bits());
    }

    #[test]
    fn hit_timer_strictly_below_zero_and_dragged_trailer_floor() {
        let d = spec_defs();
        let mut s = DamageState::default();
        let mut ev = Vec::new();
        s.step(&d, &RulesInput { dt: 0.0, contact: Some(upright(10.0)), ..Default::default() }, &mut ev);
        assert_eq!((ev.len(), s.hit_timer_s), (1, 0.4));
        // 0.4 s later the timer is exactly 0 (or float-close): not strictly below 0, so a second hit within it is refused.
        s.step(&d, &RulesInput { dt: 0.4, contact: Some(upright(10.0)), ..Default::default() }, &mut ev);
        assert_eq!(ev.len(), 1);
        // Dragging: no damage at or under 1 km/h.
        let mut s = DamageState::default();
        let drag = |ms: f32| Contact { drag_speed_mps: Some(ms), ..Default::default() };
        s.step(&d, &RulesInput { dt: 0.0, contact: Some(drag(1.0 / 3.6)), ..Default::default() }, &mut Vec::new());
        assert_eq!(s.trailer, [0.0; 3]);
        s.step(&d, &RulesInput { dt: 0.0, contact: Some(drag(10.0)), ..Default::default() }, &mut Vec::new());
        assert!(s.trailer[T_CHASSIS] > 0.0);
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
