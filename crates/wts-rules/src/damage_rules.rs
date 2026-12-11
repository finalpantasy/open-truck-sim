//! Damage, wear, service prices and engine failures as pure functions, after rules-complete.md section 3
//! (rules DMG-xx). Values are fractions 0..1 unless noted; no state is held here.

fn clamp01(x: f32) -> f32 {
    x.clamp(0.0, 1.0)
}

/// rules-complete.md DMG-10: `g = 1 + 1e-6 * integrity km` (km with fraction).
pub fn integrity_g(integrity_km: f64) -> f32 {
    (1.0 + 1e-6 * integrity_km) as f32
}

/// One truck part: damage and the unfixable share.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Part {
    pub damage: f32,
    pub unfixable: f32,
}

impl Part {
    /// `clamp(damage + unfixable)`, the part value used by the core (DMG-25).
    pub fn value(&self) -> f32 {
        clamp01(self.damage + self.unfixable)
    }
}

/// rules-complete.md DMG-10: truck damage spread of one hit `d`. Engine and transmission change only when
/// `d > 0.02` (strict); cabin, chassis and every wheel always. `ratio` and `unfixable_ratio` are
/// `[cabin, chassis, engine, transmission, wheel]`. Part order: cabin, chassis, engine, transmission.
pub fn spread_truck(parts: &mut [Part; 4], wheels: &mut [Part], d: f32, ratio: [f32; 5], unfixable_ratio: [f32; 5], g: f32) {
    let apply = |p: &mut Part, i: usize| {
        p.damage = clamp01(p.damage + d * ratio[i] * g);
        p.unfixable = clamp01(p.unfixable + d * unfixable_ratio[i] * g);
    };
    apply(&mut parts[0], 0);
    apply(&mut parts[1], 1);
    if d > 0.02 {
        apply(&mut parts[2], 2);
        apply(&mut parts[3], 3);
    }
    for w in wheels.iter_mut() {
        apply(w, 4);
    }
}

/// rules-complete.md DMG-11: trailer spread (body, chassis, wheels), no 0.02 gate, `g` of the trailer's own odometer.
/// `ratio` is `[body, chassis, wheel]`.
pub fn spread_trailer(parts: &mut [Part; 2], wheels: &mut [Part], d: f32, ratio: [f32; 3], unfixable_ratio: [f32; 3], g: f32) {
    let apply = |p: &mut Part, i: usize| {
        p.damage = clamp01(p.damage + d * ratio[i] * g);
        p.unfixable = clamp01(p.unfixable + d * unfixable_ratio[i] * g);
    };
    apply(&mut parts[0], 0);
    apply(&mut parts[1], 1);
    for w in wheels.iter_mut() {
        apply(w, 2);
    }
}

/// rules-complete.md DMG-12: cargo damage added by a hit `d`. `d_part` is `clamp(body + body unfixable)` when the trailer
/// has a body, else chassis plus its unfixable. Needs a live damageable cargo and a coupled first trailer (caller's gate).
/// `fragility` defaults to 0.001.
pub fn cargo_damage_added(fragility: f32, d: f32, cargo_damage_ratio: f32, d_part: f32) -> f32 {
    fragility * d * 0.2 * cargo_damage_ratio * (1.0 + 2.0 * clamp01(d_part))
}

/// rules-complete.md DMG-12: accident severity grows by `d` on a truck hit; trailer hits never add severity.
pub fn severity_added(truck_hit: bool, d: f32) -> f32 {
    if truck_hit { d } else { 0.0 }
}

/// rules-complete.md DMG-13: car-job unit damage added by a hit.
pub fn car_unit_damage_added(d: f32, car_fragility: f32, cabin: Part) -> f32 {
    d * 0.8 * car_fragility * (1.0 + 2.0 * cabin.value())
}

/// rules-complete.md DMG-14 and DMG-15: the mean of the wheel values (0 with no wheels).
pub fn mean_wheel_damage(wheels: &[Part]) -> f32 {
    if wheels.is_empty() { 0.0 } else { wheels.iter().map(|w| w.damage).sum::<f32>() / wheels.len() as f32 }
}

/// rules-complete.md DMG-15: mean wheel unfixable.
pub fn mean_wheel_unfixable(wheels: &[Part]) -> f32 {
    if wheels.is_empty() { 0.0 } else { wheels.iter().map(|w| w.unfixable).sum::<f32>() / wheels.len() as f32 }
}

/// rules-complete.md DMG-16: truck wear for `n` whole km: engine and transmission `n * 2e-6 * g`, unfixable
/// `n * 2e-7 * g`, cabin and chassis rates 0. Returns `(damage, unfixable)` to add to each of the two parts.
pub fn truck_wear(n: f32, g: f32) -> (f32, f32) {
    (n * 2e-6 * g, n * 2e-7 * g)
}

/// rules-complete.md DMG-16 and DMG-18: wheel wear. Each qualifying accessory of a wheel index adds one step, none when
/// that index's lift value is at least 0.5. Returns the multiple of the per-wheel rate for that index.
pub fn wheel_steps(accessories_on_index: u32, lift: f32) -> u32 {
    if lift >= 0.5 { 0 } else { accessories_on_index }
}

/// rules-complete.md DMG-18: trailer wear uses the trailer's own `g`; same pattern as DMG-16 with the trailer rate.
pub fn trailer_wheel_wear(rate: f32, n: f32, g: f32, steps: u32) -> f32 {
    rate * n * g * steps as f32
}

/// rules-complete.md DMG-19: full reset of one part (damage, unfixable 0; the odometer reset is the caller's).
pub fn full_reset(parts: &mut [Part]) {
    for p in parts {
        *p = Part::default();
    }
}

/// rules-complete.md DMG-22: partial reset. Damage 0, part unfixable capped at 0.5, each wheel unfixable set to
/// `min(mean wheel unfixable, 0.5)`.
/// rules-complete.md DMG-57 caller of partial reset (portal action accepted).
pub fn partial_reset(parts: &mut [Part], wheels: &mut [Part]) {
    let mean = mean_wheel_unfixable(wheels);
    for p in parts {
        p.damage = 0.0;
        p.unfixable = p.unfixable.min(0.5);
    }
    for w in wheels {
        w.damage = 0.0;
        w.unfixable = mean.min(0.5);
    }
}

/// rules-complete.md DMG-25: truck core = the worst of chassis, cabin, engine, transmission.
pub fn truck_core(parts: &[Part; 4]) -> f32 {
    parts.iter().map(Part::value).fold(0.0, f32::max)
}

/// rules-complete.md DMG-25: trailer core = max(chassis, body). Base core is the chassis alone.
pub fn trailer_core(parts: &[Part; 2]) -> f32 {
    parts[0].value().max(parts[1].value())
}

/// rules-complete.md DMG-26: max unfixable over cabin, chassis, engine and transmission (wheels not included).
pub fn max_unfixable(parts: &[Part; 4]) -> f32 {
    parts.iter().map(|p| clamp01(p.unfixable)).fold(0.0, f32::max)
}

/// rules-complete.md DMG-27 and DMG-28: the value of one part row: a wheel row is the wheel mean, other rows the part.
pub fn part_value(p: Part) -> f32 {
    p.value()
}

/// Engine electric or combustion inputs of the gauge effects.
#[derive(Clone, Copy, Debug)]
pub struct GaugeInput {
    pub s_e: f32,
    pub s_c: f32,
    pub rpm: f32,
    pub throttle: f32,
    pub electric: bool,
}

/// rules-complete.md DMG-29: gauge targets `(oil temperature, exhaust temperature, battery)`, and the
/// battery rate 0.002.
pub fn gauge_targets(i: &GaugeInput) -> (f32, f32, f32) {
    let oil = 90.0 + 60.0 * i.s_e + 0.005 * i.throttle * i.rpm;
    let exhaust = 650.0 + 200.0 * i.s_e;
    let battery = 1.15 - 0.16 * (i.s_c + i.s_e) + 0.04 * (i.rpm * 0.0005 - 0.5).clamp(-0.5, 0.5);
    (oil, exhaust, battery)
}

/// rules-complete.md DMG-29: air leak per frame `s_C * dt / 2880`, dt scaled by the game time scale.
pub fn air_leak(s_c: f32, dt_scaled: f32) -> f32 {
    s_c * dt_scaled / 2880.0
}

/// rules-complete.md DMG-30: air compressor rate; target 1.05. Electric drivetrains a fixed 0.0041667.
pub fn compressor_rate(rpm: f32, s_e: f32, electric: bool) -> f32 {
    if electric { 0.0041667 } else { rpm.abs() * 4.1667e-6 * (1.0 - s_e) }
}

/// rules-complete.md DMG-31: a gear grind plays on a shift when `s_T > 0.05` and the draw (0..1) is below `s_T`.
pub fn gear_grind(s_t: f32, draw: f32) -> bool {
    s_t > 0.05 && draw < s_t
}

/// rules-complete.md DMG-33: dashboard lights `(light 17, light 18)`: core above 0.15 and above 0.5.
pub fn dashboard_lights(core: f32) -> (bool, bool) {
    (core > 0.15, core > 0.5)
}

/// rules-complete.md DMG-52: engine torque factor `1 - 0.4 s_E`; zero while the engine is off and `|speed| < 2 m/s`.
pub fn engine_torque_factor(s_e: f32, engine_on: bool, speed_mps: f32) -> f32 {
    if !engine_on && speed_mps.abs() < 2.0 { 0.0 } else { 1.0 - 0.4 * s_e }
}

/// rules-complete.md DMG-53: highest `(forward, reverse)` gear: `n - trunc(n * clamp(s_T - 0.2 / 0.1, 0, 1))`, at least 1.
pub fn gear_limits(n_fwd: u32, n_rev: u32, s_t: f32) -> (u32, u32) {
    let f = n_fwd.saturating_sub((n_fwd as f32 * (s_t - 0.2).clamp(0.0, 1.0)) as u32).max(1);
    let r = n_rev.saturating_sub((n_rev as f32 * (s_t - 0.1).clamp(0.0, 1.0)) as u32).max(1);
    (f, r)
}

/// rules-complete.md DMG-54: wet-grip factor. `wetness` 0..1, `speed_mps`, `tire_wet_grip` the mean over the tires
/// (1 with none), `s_w` the wheel damage. Dry road gives 1.
pub fn wet_grip(wetness: f32, speed_mps: f32, tire_wet_grip: f32, s_w: f32) -> f32 {
    if wetness <= 0.0 {
        return 1.0;
    }
    let v = speed_mps.abs() * 3.6;
    let q = 0.5 - 0.4 * ((tire_wet_grip - 0.6) * 1.428572).clamp(0.0, 1.0);
    let a = q * wetness;
    let b = s_w * wetness * v;
    (1.0 - 0.01 * b - (1.5 * a - 0.015 * b * a)).clamp(0.1, 1.0)
}

/// rules-complete.md DMG-62: the start succeeds when `core - 0.2 < r`, `r` uniform 0..1. No fuel never starts.
pub fn start_succeeds(core: f32, r: f32, has_fuel: bool) -> bool {
    has_fuel && core - 0.2 < r
}

/// What a running-engine timer expiry does (DMG-61).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RunningFailure {
    pub stall: bool,
    pub transmission_broken: bool,
    pub engine_broken: bool,
}

/// rules-complete.md DMG-61: engine timer expiry. Stall unless a failed start is pending when `r <= core - 0.5`; a pending
/// failed start always stops it. Breakdown at every expiry: `r1 < s_T - 0.5` breaks the transmission, else `r2 < s_E - 0.5`
/// breaks the engine. The caller redraws the timer in 0..120 s.
pub fn running_failure(core: f32, s_t: f32, s_e: f32, failed_start_pending: bool, r_stall: f32, r1: f32, r2: f32) -> RunningFailure {
    let stall = failed_start_pending || r_stall <= core - 0.5;
    let transmission_broken = r1 < s_t - 0.5;
    let engine_broken = !transmission_broken && r2 < s_e - 0.5;
    RunningFailure { stall, transmission_broken, engine_broken }
}

/// rules-complete.md DMG-34: truck quick travel is allowed when `core <= 0.2` and `max(s_W, core) <= 0.6`.
pub fn quick_travel_truck(core: f32, s_w: f32) -> bool {
    core <= 0.2 && s_w.max(core) <= 0.6
}

/// rules-complete.md DMG-35 and DMG-36: a trailer chain is refused when its mean core is above 0.2 or its mean of
/// `max(wheel, core)` is above 0.6.
/// rules-complete.md A10 quick travel with a damaged chain.
pub fn quick_travel_chain(cores: &[f32], wheels: &[f32]) -> bool {
    let n = cores.len().max(1) as f32;
    let mean_core = cores.iter().sum::<f32>() / n;
    let mean_w = cores.iter().zip(wheels).map(|(c, w)| c.max(*w)).sum::<f32>() / n;
    mean_core <= 0.2 && mean_w <= 0.6
}

/// rules-complete.md DMG-44: restoration is offered when `max(s_W, core) >= 0.01` or `integrity km * 1e-6 >= 0.00999999`.
pub fn restoration_offered(core: f32, s_w: f32, integrity_km: f64) -> bool {
    s_w.max(core) >= 0.01 || integrity_km * 1e-6 >= 0.00999999
}

/// rules-complete.md DMG-45: restoration is refused when `money < price` (strict).
/// rules-complete.md A11 total restoration refused short of money.
pub fn restoration_allowed(money: i64, price: i64) -> bool {
    money >= price
}

/// rules-complete.md DMG-51: repair and replace price of one row. `parts` are `(accessory price P, f)` with
/// `f = min(damage, 1 - unfixable)`. Repair adds `trunc(P * f)` when `f >= 0.01`; replace adds the full `P`.
/// rules-complete.md F8 service screen row prices (R5-6).
pub fn row_prices(parts: &[(f32, f32)]) -> (i64, i64) {
    let mut repair = 0i64;
    let mut replace = 0i64;
    for &(p, f) in parts {
        if f >= 0.01 {
            repair += (p * f) as i64;
        }
        replace += p as i64;
    }
    (repair, replace)
}

/// rules-complete.md DMG-51: a row display value below 0.01 shows as 0.01 when the repair price is above 0.
pub fn row_display(value: f32, repair_price: i64) -> f32 {
    if repair_price > 0 && value < 0.01 { 0.01 } else { value }
}

/// rules-complete.md DMG-55 and DMG-58: the hired driver's truck is serviced only when its max unfixable is `<= 0.2`.
pub fn hired_service_allowed(max_unfixable: f32) -> bool {
    max_unfixable <= 0.2
}

/// rules-complete.md DMG-55: garage cost of one accessory: full price when unfixable `> 0.2`, else `trunc(P * damage)`.
pub fn hired_accessory_cost(price: f32, damage: f32, unfixable: f32) -> i64 {
    if unfixable > 0.2 { price as i64 } else { (price * damage) as i64 }
}

/// rules-complete.md DMG-55: plus `trunc((1 - fuel fraction) * 900)` for the fill.
pub fn hired_fuel_cost(fuel_fraction: f32) -> i64 {
    ((1.0 - fuel_fraction) * 900.0) as i64
}

/// rules-complete.md DMG-55: a part's unfixable survives the service only when it is `<= 0.2`... above 0.2 it drops to 0.
pub fn hired_kept_unfixable(unfixable: f32) -> f32 {
    if unfixable > 0.2 { 0.0 } else { unfixable }
}

/// rules-complete.md DMG-64: accessory resale value with wear: `P - trunc(r P) - trunc(2 u P) - trunc(4 o P)`, floor
/// `trunc(0.1 P)`; `o = integrity km * 2e-7`, `u = min(unfixable, 1 - o)`, `r = min(damage, 1 - (u + o))`.
pub fn accessory_value(price: f32, damage: f32, unfixable: f32, integrity_km: f64) -> i64 {
    let o = (integrity_km * 2e-7) as f32;
    let u = unfixable.min(1.0 - o);
    let r = damage.min(1.0 - (u + o));
    let v = price as i64 - (r * price) as i64 - (2.0 * u * price) as i64 - (4.0 * o * price) as i64;
    v.max((0.1 * price) as i64)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(d: f32, u: f32) -> Part {
        Part { damage: d, unfixable: u }
    }

    #[test]
    fn dmg_10_spread_gates_engine_at_002() {
        // rules-complete.md DMG-10: example 1 (g = 1.02 at 20000 km, chassis + 1.02 d).
        let g = integrity_g(20000.0);
        assert!((g - 1.02).abs() < 1e-6);
        let mut parts = [Part::default(); 4];
        let mut wheels = [Part::default(); 2];
        spread_truck(&mut parts, &mut wheels, 0.0112124, [0.0, 1.0, 1.0, 1.0, 1.0], [0.0; 5], g);
        assert!((parts[1].damage - 0.0114366).abs() < 1e-6);
        assert_eq!(parts[2].damage, 0.0, "d <= 0.02 never touches the engine");
        spread_truck(&mut parts, &mut wheels, 0.5, [0.0, 1.0, 1.0, 1.0, 1.0], [0.0; 5], 1.0);
        assert!(parts[2].damage > 0.4 && parts[3].damage > 0.4);
    }

    #[test]
    fn dmg_11_trailer_spread_has_no_gate() {
        // rules-complete.md DMG-11 trailer damage spread
        let mut parts = [Part::default(); 2];
        let mut wheels = [Part::default(); 1];
        spread_trailer(&mut parts, &mut wheels, 0.01, [1.0, 1.0, 1.0], [0.1, 0.1, 0.1], 1.0);
        assert!((parts[0].damage - 0.01).abs() < 1e-7 && (wheels[0].unfixable - 0.001).abs() < 1e-7);
    }

    #[test]
    fn dmg_12_and_13_cargo_and_car() {
        // rules-complete.md DMG-13 car-job unit damage
        // rules-complete.md DMG-12 example 4: F 0.2, d 0.2954, 1 + 2D = 1 gives 0.011816.
        assert!((cargo_damage_added(0.2, 0.2954, 1.0, 0.0) - 0.011816).abs() < 1e-6);
        assert_eq!(severity_added(true, 0.3), 0.3);
        assert_eq!(severity_added(false, 0.3), 0.0);
        assert!((car_unit_damage_added(1.0, 0.5, p(0.5, 0.0)) - 0.8).abs() < 1e-6);
    }

    #[test]
    fn dmg_14_15_wheel_means() {
        // rules-complete.md DMG-14 mean wheel damage, DMG-15 mean wheel unfixable
        let w = [p(0.2, 0.1), p(0.4, 0.3)];
        assert!((mean_wheel_damage(&w) - 0.3).abs() < 1e-6 && (mean_wheel_unfixable(&w) - 0.2).abs() < 1e-6);
        assert_eq!(mean_wheel_damage(&[]), 0.0);
    }

    #[test]
    fn dmg_16_17_18_wear() {
        // rules-complete.md DMG-16 truck wear per distance, DMG-18 trailer wear per distance
        let (d, u) = truck_wear(10.0, 1.0);
        assert!((d - 2e-5).abs() < 1e-9 && (u - 2e-6).abs() < 1e-10);
        assert_eq!(wheel_steps(4, 0.0), 4, "four accessories: four times the rate");
        assert_eq!(wheel_steps(1, 0.5), 0, "a lifted axle wears nothing");
        assert!((trailer_wheel_wear(1e-6, 10.0, 1.1, 2) - 2.2e-5).abs() < 1e-9);
    }

    #[test]
    fn dmg_19_to_28_resets_and_core() {
        // rules-complete.md DMG-25 core damage, DMG-26 max unfixable
        let mut parts = [p(0.3, 0.6), p(0.1, 0.2), p(0.4, 0.0), p(0.0, 0.0)];
        let mut wheels = [p(0.2, 0.9), p(0.2, 0.3)];
        assert!((truck_core(&parts) - 0.9).abs() < 1e-6, "DMG-25");
        assert!((max_unfixable(&parts) - 0.6).abs() < 1e-6, "DMG-26");
        assert_eq!(trailer_core(&[p(0.2, 0.0), p(0.5, 0.0)]), 0.5);
        assert_eq!(part_value(p(0.8, 0.5)), 1.0, "DMG-27, DMG-28");
        partial_reset(&mut parts, &mut wheels);
        assert_eq!(parts[0], p(0.0, 0.5), "DMG-22: capped at 0.5");
        assert!((wheels[0].unfixable - 0.5).abs() < 1e-6 && wheels[0].damage == 0.0, "mean 0.6 capped");
        full_reset(&mut parts);
        assert_eq!(parts[0], Part::default());
    }

    #[test]
    fn dmg_29_30_31_33_effects() {
        // rules-complete.md DMG-29 gauge effects, DMG-30 air compressor, DMG-31 gear grind, DMG-33 dashboard lights
        let i = GaugeInput { s_e: 0.5, s_c: 0.2, rpm: 1000.0, throttle: 1.0, electric: false };
        let (oil, ex, bat) = gauge_targets(&i);
        assert!((oil - 125.0).abs() < 1e-4 && (ex - 750.0).abs() < 1e-4);
        assert!((bat - (1.15 - 0.16 * 0.7 + 0.0)).abs() < 1e-5);
        assert!((air_leak(1.0, 2880.0) - 1.0).abs() < 1e-6);
        assert!((compressor_rate(1000.0, 0.0, false) - 4.1667e-3).abs() < 1e-7);
        assert_eq!(compressor_rate(5000.0, 0.9, true), 0.0041667);
        assert!(gear_grind(0.3, 0.2) && !gear_grind(0.04, 0.0) && !gear_grind(0.3, 0.5));
        assert_eq!(dashboard_lights(0.16), (true, false));
        assert_eq!(dashboard_lights(0.6), (true, true));
    }

    #[test]
    fn dmg_52_53_54_driving_effects() {
        // rules-complete.md DMG-52 torque factor, DMG-53 gear limits, DMG-54 wet grip
        assert!((engine_torque_factor(0.5, true, 0.0) - 0.8).abs() < 1e-6);
        assert_eq!(engine_torque_factor(0.5, false, 1.0), 0.0);
        assert_eq!(gear_limits(12, 4, 0.0), (12, 4));
        assert_eq!(gear_limits(12, 4, 1.0), (3, 1), "forward: 12 - trunc(12 * 0.8) = 3, never below 1");
        assert_eq!(wet_grip(0.0, 20.0, 1.0, 1.0), 1.0, "dry road");
        let g = wet_grip(1.0, 0.0, 0.6, 0.0);
        assert!((g - (1.0 - 1.5 * 0.5)).abs() < 1e-5 || g == 0.1);
    }

    #[test]
    fn dmg_61_62_engine_failures() {
        // rules-complete.md DMG-61 running failure roll, DMG-62 start failure
        assert!(start_succeeds(0.1, 0.0, true), "core <= 0.2 always starts");
        assert!(!start_succeeds(0.5, 0.25, true) && start_succeeds(0.5, 0.31, true));
        assert!(!start_succeeds(0.0, 0.9, false));
        let f = running_failure(0.4, 0.0, 0.0, false, 0.0, 1.0, 1.0);
        assert!(!f.stall && !f.transmission_broken && !f.engine_broken, "core <= 0.5 never stalls");
        assert!(running_failure(0.4, 0.0, 0.0, true, 1.0, 1.0, 1.0).stall);
        let f = running_failure(0.9, 0.9, 0.9, false, 0.1, 0.1, 0.1);
        assert!(f.stall && f.transmission_broken && !f.engine_broken);
        assert!(running_failure(0.9, 0.0, 0.9, false, 1.0, 1.0, 0.1).engine_broken);
    }

    #[test]
    fn dmg_34_35_36_quick_travel() {
        // rules-complete.md A10 (0.21 refused, 0.19 with wheels 0.59 allowed, 0.61 refused)
        assert!(quick_travel_truck(0.2, 0.6) && !quick_travel_truck(0.21, 0.0) && !quick_travel_truck(0.0, 0.61));
        // example 7: chain core 0.19 and wheels 0.59 allowed, wheels 0.61 refused.
        assert!(quick_travel_chain(&[0.19], &[0.59]) && !quick_travel_chain(&[0.19], &[0.61]));
    }

    #[test]
    fn dmg_44_45_restoration() {
        // rules-complete.md A11 (180,375 refused at 1,543)
        // rules-complete.md DMG-44 restoration offer
        assert!(restoration_offered(0.0, 0.01, 0.0) && !restoration_offered(0.0, 0.009, 0.0));
        assert!(restoration_offered(0.0, 0.0, 10_000.0));
        // example 5: $180,375 refused at $1,543.
        assert!(!restoration_allowed(1543, 180_375) && restoration_allowed(180_375, 180_375));
    }

    #[test]
    fn dmg_51_row_prices() {
        // rules-complete.md DMG-51 row repair price and display
        // example 6: engine row f = 0.10, P 37950: 3795; cabin f = 0.0091 free.
        assert_eq!(row_prices(&[(37950.0, 0.10)]), (3795, 37950));
        assert_eq!(row_prices(&[(1000.0, 0.0091)]), (0, 1000));
        assert_eq!(row_display(0.005, 10), 0.01);
        assert_eq!(row_display(0.005, 0), 0.005);
    }

    #[test]
    fn dmg_55_58_hired_service() {
        // rules-complete.md DMG-55 hired-driver service, DMG-58 max-unfixable gate
        assert!(hired_service_allowed(0.2) && !hired_service_allowed(0.21));
        assert_eq!(hired_accessory_cost(1000.0, 0.5, 0.3), 1000);
        assert_eq!(hired_accessory_cost(1000.0, 0.5, 0.1), 500);
        assert_eq!(hired_fuel_cost(0.5), 450);
        assert_eq!(hired_kept_unfixable(0.3), 0.0);
        assert_eq!(hired_kept_unfixable(0.1), 0.1);
    }

    #[test]
    fn dmg_64_accessory_value() {
        // rules-complete.md DMG-64 accessory value with wear
        assert_eq!(accessory_value(1000.0, 0.0, 0.0, 0.0), 1000);
        assert_eq!(accessory_value(1000.0, 0.2, 0.1, 0.0), 1000 - 200 - 200);
        assert_eq!(accessory_value(1000.0, 1.0, 1.0, 0.0), 100, "floor 0.1 P");
    }
}
