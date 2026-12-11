//! Damage, wear, repair, insurance and cargo damage as pure rules, after the behavior spec
//! `damage-complete.md` (partial build: only rules tagged `[code]`, `[data]` or `[measured]`).
//!
//! damage-complete DC-01 DC-02 DC-03 DC-04 DC-06 DC-07 DC-08 DC-09 DC-10 DC-11 DC-12 DC-13 DC-14 section 3, 4, 5, 6, 7.
//! Coverage (spec id -> item): DC-01 [`truck_contact_damage`], [`contact_skipped`]; DC-02
//! [`trailer_contact_damage`], [`dragged_trailer_damage`]; DC-03 [`TruckDamage::spread`],
//! [`TrailerDamage::spread`], [`integrity_factor`]; DC-06 [`cargo_damage_gain`], [`car_unit_damage_gain`];
//! DC-07 [`wear_step`]; DC-08 [`start_succeeds`], [`running_failure`]; DC-09 resets; section 4
//! effects ([`torque_factor`], [`gear_limits`], [`wet_grip`], [`battery_target`], [`air_leak`],
//! [`compressor_rate`], [`lamps`], gates, HUD); DC-10 to DC-12 prices; DC-13 [`Insurance`]; DC-14
//! [`hired_driver_cost`], [`resale_value`]; section 6 [`delivery_cargo`].
//! DC-05 built from the def vehicle_mass (is_soft_vehicle); the caller passes the
//! count of bodies the 0.4 factor applies to), DC-3 which service item enables the screen, DC-4 the
//! payer of a quick-job repair, DC-5 the dragged-rate confirm, DC-1 confirm only.
//! A tuning from the player's `damage_data.sii` replaces [`Data::default`] (compiled defaults equal it).

/// What the other body of a contact is (DC-05, DC-8b).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum OtherBody {
    /// Traffic AI vehicle (kind 1) with its def `vehicle_mass` in kg; `None` = unit omits it (class default 0, mods only).
    AiVehicle(Option<f32>),
    /// AI trailer, train car or tram car (reports as a trailer), traffic light or anything else: never takes the factor.
    Other,
}

/// damage-complete DC-05, DC-8b: the 0.4 factor applies once per body that is an AI vehicle with `vehicle_mass` under 3000 kg
/// (physics mass = `vehicle_mass` x 0.0001; a missing value is the class default 0, also under 3000).
pub fn is_soft_vehicle(b: OtherBody) -> bool {
    matches!(b, OtherBody::AiVehicle(m) if m.unwrap_or(0.0) < 3000.0)
}

/// damage-complete DC-05: number of bodies that take the 0.4 factor, for [`contact_energy`].
pub fn soft_vehicle_count(bodies: &[OtherBody]) -> u32 {
    bodies.iter().filter(|b| is_soft_vehicle(**b)).count() as u32
}

/// `damage_data.sii` values `[data]` (DC compiled defaults equal them).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Data {
    pub side: f32,
    pub roof: f32,
    pub truck_coefficient: f32,
    pub trailer_coefficient: f32,
    pub dragged_coefficient: f32,
    pub truck_to_trailer: f32,
    pub car_to_cargo: f32,
    pub cargo_ratio: f32,
    /// Damage and unfixable ratios, truck cabin/chassis/engine/transmission/wheel (section 2 table).
    pub truck_ratio: [(f32, f32); 5],
    pub trailer_ratio: [(f32, f32); 3],
    /// Wear per km (damage, unfixable): truck cabin/chassis/engine/transmission/wheel; trailer body/chassis/wheel.
    pub truck_wear: [(f32, f32); 5],
    pub trailer_wear: [(f32, f32); 3],
}

impl Default for Data {
    fn default() -> Data {
        Data {
            side: 6.0,
            roof: 11.0,
            truck_coefficient: 0.0007,
            trailer_coefficient: 0.0007,
            dragged_coefficient: 2e-5,
            truck_to_trailer: 0.2,
            car_to_cargo: 0.8,
            cargo_ratio: 1.0,
            truck_ratio: TRUCK_RATIOS,
            trailer_ratio: TRAILER_RATIOS,
            truck_wear: [
                (0.0, 0.0),
                (0.0, 0.0),
                WEAR_ENGINE,
                WEAR_TRANSMISSION,
                WEAR_WHEEL,
            ],
            trailer_wear: [(0.0, 0.0), (0.0, 0.0), WEAR_WHEEL],
        }
    }
}

/// One part's damage and unfixable wear, both 0..1.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Part {
    pub damage: f32,
    pub unfixable: f32,
}

impl Part {
    /// `s` = clamp(damage + unfixable, 0, 1) (section symbols).
    pub fn value(&self) -> f32 {
        (self.damage + self.unfixable).clamp(0.0, 1.0)
    }
    fn add(&mut self, d: f32, ratio: f32, unf_ratio: f32, g: f32) {
        self.damage = (self.damage + d * ratio * g).clamp(0.0, 1.0);
        self.unfixable = (self.unfixable + d * unf_ratio * g).clamp(0.0, 1.0);
    }
}

/// Damage and unfixable ratios `[data]` of the truck parts (section 2 table).
pub const TRUCK_RATIOS: [(f32, f32); 5] = [
    (0.8, 0.04),
    (1.0, 0.05),
    (0.5, 0.02),
    (0.3, 0.01),
    (0.15, 0.01),
];
/// Trailer body, chassis, wheel ratios `[data]`.
pub const TRAILER_RATIOS: [(f32, f32); 3] = [(0.8, 0.04), (1.0, 0.05), (0.15, 0.01)];
/// Wear per game km (damage, unfixable) of engine, transmission, wheel `[data]`.
pub const WEAR_ENGINE: (f32, f32) = (2e-6, 2e-7);
pub const WEAR_TRANSMISSION: (f32, f32) = (2e-6, 2e-7);
pub const WEAR_WHEEL: (f32, f32) = (2e-6, 2e-5);

/// DC-03: `g = 1 + 1e-6 * integrity km`.
pub fn integrity_factor(km: f32) -> f32 {
    1.0 + 1e-6 * km
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct TruckDamage {
    pub cabin: Part,
    pub chassis: Part,
    pub engine: Part,
    pub transmission: Part,
    /// Mean over the wheel entries (every position takes the same step).
    pub wheels: Part,
}

impl TruckDamage {
    /// DC-03 truck spread: engine and transmission only when `d > 0.02` (strict).
    pub fn spread(&mut self, d: f32, g: f32) {
        self.spread_with(d, g, &Data::default());
    }
    /// As [`spread`](Self::spread) with the ratios of `data` (the def files).
    pub fn spread_with(&mut self, d: f32, g: f32, data: &Data) {
        let r = data.truck_ratio;
        self.cabin.add(d, r[0].0, r[0].1, g);
        self.chassis.add(d, r[1].0, r[1].1, g);
        if d > 0.02 {
            self.engine.add(d, r[2].0, r[2].1, g);
            self.transmission.add(d, r[3].0, r[3].1, g);
        }
        self.wheels.add(d, r[4].0, r[4].1, g);
    }
    /// `core` = the largest part value (cabin, chassis, engine, transmission; wheels excluded).
    pub fn core(&self) -> f32 {
        self.cabin
            .value()
            .max(self.chassis.value())
            .max(self.engine.value())
            .max(self.transmission.value())
    }
    /// DC-09 full reset: every value 0.
    pub fn reset_full(&mut self) {
        *self = TruckDamage::default();
    }
    /// DC-09 partial reset (the assistance portal): damage 0, part unfixable capped at 0.5, wheel
    /// unfixable `min(mean, 0.5)`.
    pub fn reset_partial(&mut self) {
        for p in [
            &mut self.cabin,
            &mut self.chassis,
            &mut self.engine,
            &mut self.transmission,
            &mut self.wheels,
        ] {
            p.damage = 0.0;
            p.unfixable = p.unfixable.min(0.5);
        }
    }
    /// DC-07 truck wear for `n` whole game km of the integrity odometer (cabin and chassis rates are 0).
    pub fn wear(&mut self, n: f32, g: f32, lifted_wheel_fraction_worn: f32) {
        self.wear_with(n, g, lifted_wheel_fraction_worn, &Data::default());
    }
    /// As [`wear`](Self::wear) with the rates of `data`.
    pub fn wear_with(&mut self, n: f32, g: f32, lifted_wheel_fraction_worn: f32, data: &Data) {
        let w = data.truck_wear;
        wear_step(&mut self.cabin, n, w[0], g);
        wear_step(&mut self.chassis, n, w[1], g);
        wear_step(&mut self.engine, n, w[2], g);
        wear_step(&mut self.transmission, n, w[3], g);
        wear_step(&mut self.wheels, n * lifted_wheel_fraction_worn, w[4], g);
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct TrailerDamage {
    pub body: Part,
    pub chassis: Part,
    pub wheels: Part,
    pub cargo: f32,
}

impl TrailerDamage {
    /// DC-03 trailer spread: no 0.02 gate.
    pub fn spread(&mut self, d: f32, g: f32) {
        self.spread_with(d, g, &Data::default());
    }
    /// As [`spread`](Self::spread) with the ratios of `data`.
    pub fn spread_with(&mut self, d: f32, g: f32, data: &Data) {
        let r = data.trailer_ratio;
        self.body.add(d, r[0].0, r[0].1, g);
        self.chassis.add(d, r[1].0, r[1].1, g);
        self.wheels.add(d, r[2].0, r[2].1, g);
    }
    pub fn core(&self) -> f32 {
        self.body.value().max(self.chassis.value())
    }
    /// DC-07 trailer wear: wheels only (body and chassis rates are 0).
    pub fn wear(&mut self, n: f32, g: f32) {
        self.wear_with(n, g, &Data::default());
    }
    /// As [`wear`](Self::wear) with the rates of `data`.
    pub fn wear_with(&mut self, n: f32, g: f32, data: &Data) {
        let w = data.trailer_wear;
        wear_step(&mut self.body, n, w[0], g);
        wear_step(&mut self.chassis, n, w[1], g);
        wear_step(&mut self.wheels, n, w[2], g);
    }
}

/// DC-07: adds `n * rate * g` damage and `n * unfixable rate * g` unfixable.
pub fn wear_step(p: &mut Part, n: f32, rate: (f32, f32), g: f32) {
    p.damage = (p.damage + n * rate.0 * g).clamp(0.0, 1.0);
    p.unfixable = (p.unfixable + n * rate.1 * g).clamp(0.0, 1.0);
}

// ---- DC-01, DC-02 contact ------------------------------------------------------------------

// damage-complete DC-01 step 1, hit timer edge cases: a hit counts only when the timer is strictly below 0.
// damage-complete section 3 (what causes damage), DC-04 (light object, step 4).
/// DC-01 steps 1 and 2: skipped when flagged ignored, the hit timer is not below 0, or either body is in
/// collision group 3 or 16 (`allow_group16`: the trailer path does not skip 16, DC-02).
pub fn contact_skipped(
    ignored: bool,
    hit_timer: f32,
    groups: [u32; 2],
    allow_group16: bool,
) -> bool {
    ignored
        || !(hit_timer < 0.0)
        || groups
            .iter()
            .any(|&g| g == 3 || (g == 16 && !allow_group16))
}

/// DC-01 step 7: `s` from the vertical component `h` of the truck's own up axis.
pub fn direction_factor(h: f32, side: f32, roof: f32) -> f32 {
    if h <= 0.0 {
        side - (roof - side) * h
    } else {
        side + (1.0 - side) * h
    }
}

/// Energy `e` after the light-object (`0.08`, DC-01 step 4) and soft-vehicle (`0.4` each, step 5, which
/// bodies count is DC-05 / RUN DC-2) factors.
pub fn contact_energy(v: f32, light_object: bool, soft_vehicles: u32) -> f32 {
    let mut e = v * v;
    if light_object {
        e *= 0.08;
    }
    for _ in 0..soft_vehicles {
        e *= 0.4;
    }
    e
}

/// damage-complete DMG-5, DC-01 step 3 and 8: `Some(d)` for a truck body contact with closing speed `v` (strict above 1.38 m/s).
pub fn truck_contact_damage(
    data: &Data,
    v: f32,
    h: f32,
    light_object: bool,
    soft_vehicles: u32,
) -> Option<f32> {
    if v <= 1.38 {
        return None;
    }
    Some(
        direction_factor(h, data.side, data.roof)
            * contact_energy(v, light_object, soft_vehicles)
            * data.truck_coefficient,
    )
}

/// Hit timer when the truck is created (DC-01 edge cases, RUN DC-7 settled [code]): -1.0 s, so the first hit counts.
pub const HIT_TIMER_SPAWN: f32 = -1.0;

/// DC-01 edge cases: the per-frame update subtracts real `dt` only while the timer is above 0 and never clamps.
pub fn hit_timer_step(timer: f32, real_dt: f32) -> f32 {
    if timer > 0.0 { timer - real_dt } else { timer }
}

/// Hit timers (real seconds): truck 0.4, trailer 0.5.
pub const TRUCK_HIT_TIMER: f32 = 0.4;
pub const TRAILER_HIT_TIMER: f32 = 0.5;

/// Camera shake `min(1, 0.032733 v)` (DC-01 step 9).
pub fn camera_shake(v: f32) -> f32 {
    (0.032733 * v).min(1.0)
}

/// DC-02: trailer contact, no speed gate: `e = v^2 * 0.0007` then `d_t = s * e * 0.0007` (as the spec states).
pub fn trailer_contact_damage(
    data: &Data,
    v: f32,
    h: f32,
    light_object: bool,
    soft_vehicles: u32,
) -> f32 {
    let e = contact_energy(v, light_object, soft_vehicles) * data.trailer_coefficient;
    direction_factor(h, data.side, data.roof) * e * data.trailer_coefficient
}

/// DC-02: a dragged trailer at more than 1 km/h adds `km/h * 2e-5` per update call (not frame scaled).
pub fn dragged_trailer_damage(data: &Data, speed_kmh: f32) -> f32 {
    if speed_kmh > 1.0 {
        speed_kmh * data.dragged_coefficient
    } else {
        0.0
    }
}

/// DC-01 step 9 / DC-02: the trailer's share of a truck hit, and the truck's share of a trailer hit
/// (`d * 0.2`).
pub fn spillover(data: &Data, d: f32) -> f32 {
    d * data.truck_to_trailer
}

// ---- DC-06 event -------------------------------------------------------------------------------

/// DC-06: cargo gain `F * d * 0.2 * ratio * (1 + 2 D)`; caller clamps the total to 1 via [`add_cargo`].
pub fn cargo_damage_gain(data: &Data, fragility: f32, d: f32, body_value: f32) -> f32 {
    fragility * d * data.truck_to_trailer * data.cargo_ratio * (1.0 + 2.0 * body_value)
}

pub fn add_cargo(cargo: f32, gain: f32) -> f32 {
    (cargo + gain).clamp(0.0, 1.0)
}

/// DC-06 car-transport unit damage: `d * 0.8 * fragility * (1 + 2 * cabin value)`.
pub fn car_unit_damage_gain(data: &Data, d: f32, fragility: f32, cabin_value: f32) -> f32 {
    d * data.car_to_cargo * fragility * (1.0 + 2.0 * cabin_value)
}

// ---- DC-08 random failures -------------------------------------------------------------------------

/// DC-08 start: succeeds when `core - 0.2 < r` (`r` uniform 0..1).
pub fn start_succeeds(core: f32, r: f32) -> bool {
    core - 0.2 < r
}

/// What a running-failure timer expiry did.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct RunningFailure {
    pub engine_stops: bool,
    pub transmission_breaks: bool,
    pub engine_breaks: bool,
}

/// DC-08 running: `r` stops the engine when `r <= core - 0.5` unless a failed start is pending; `r1 < s_T - 0.5`
/// breaks the transmission, else `r2 < s_E - 0.5` breaks the engine (one part per expiry). Timer redraw is
/// 0..120 real seconds (the caller's draw).
pub fn running_failure(
    core: f32,
    s_t: f32,
    s_e: f32,
    start_pending: bool,
    r: f32,
    r1: f32,
    r2: f32,
) -> RunningFailure {
    let mut f = RunningFailure::default();
    if !start_pending && r <= core - 0.5 {
        f.engine_stops = true;
    }
    if r1 < s_t - 0.5 {
        f.transmission_breaks = true;
    } else if r2 < s_e - 0.5 {
        f.engine_breaks = true;
    }
    f
}

/// DC-08 broken part: damage and unfixable both 1 (DC-6, measured).
pub fn break_part(p: &mut Part) {
    p.damage = 1.0;
    p.unfixable = 1.0;
}

// ---- Section 4 effects --------------------------------------------------------------------------------

/// Engine torque times `1 - 0.4 s_E`.
pub fn torque_factor(s_e: f32) -> f32 {
    1.0 - 0.4 * s_e
}

/// Highest forward and reverse gear (at least 1 each) after transmission damage `s_T`.
pub fn gear_limits(n_fwd: u32, n_rev: u32, s_t: f32) -> (u32, u32) {
    let cut = |n: u32, t: f32| (n - (n as f32 * (s_t - t).clamp(0.0, 1.0)) as u32).max(1);
    (cut(n_fwd, 0.2), cut(n_rev, 0.1))
}

/// Tire term `q` of the wet-grip formula (section 4): 0.2714 for good tires (t 1).
pub fn wet_q(tire_grip: f32) -> f32 {
    0.5 - 0.4 * ((tire_grip - 0.6) * 1.428572).clamp(0.0, 1.0)
}

/// damage-complete section 4 (effects while driving), DMG-56: the fragile skill has no effect on damage.
/// Wet grip factor; `wet` W 0..1, `speed_kmh` V, `s_w` wheel value, `tire_grip` t (1 if none).
pub fn wet_grip(s_w: f32, wet: f32, speed_kmh: f32, tire_grip: f32) -> f32 {
    let q = wet_q(tire_grip);
    let a = q * wet;
    let b = s_w * wet * speed_kmh;
    (1.0 - 0.01 * b - (1.5 * a - 0.015 * a * b)).clamp(0.1, 1.0)
}

/// Battery target `1.15 - 0.16 (s_C + s_E) + 0.04 clamp(rpm * 0.0005 - 0.5, -0.5, 0.5)`; it moves 0.002 per
/// second; the light is on below 0.99 or with the engine off.
pub fn battery_target(s_c: f32, s_e: f32, rpm: f32) -> f32 {
    1.15 - 0.16 * (s_c + s_e) + 0.04 * (rpm * 0.0005 - 0.5).clamp(-0.5, 0.5)
}

/// Both tanks lose `s_C * dt / 2880` (`dt` game seconds).
pub fn air_leak(s_c: f32, dt: f32) -> f32 {
    s_c * dt / 2880.0
}

/// Compressor fill rate toward 1.05: `rpm * 4.1667e-6 * (1 - s_E)`; electric: fixed 0.0041667.
pub fn compressor_rate(rpm: f32, s_e: f32, electric: bool) -> f32 {
    if electric {
        0.0041667
    } else {
        rpm * 4.1667e-6 * (1.0 - s_e)
    }
}

/// Ambient `A` = air temperature minus `max(0, (h - 250) * 0.006)`; water target running `max(A, 0.85 oil)`.
pub fn ambient(air_c: f32, altitude: f32) -> f32 {
    air_c - ((altitude - 250.0) * 0.006).max(0.0)
}

pub fn water_target(running: bool, ambient: f32, oil: f32) -> f32 {
    if running {
        ambient.max(0.85 * oil)
    } else {
        ambient
    }
}

/// Dashboard lamps: indicator 17 (yellow) core above 0.15, 18 (red) core above 0.5, strict.
pub fn lamps(core: f32) -> (bool, bool) {
    (core > 0.15, core > 0.5)
}

/// Gear grind sound on a shift: `s_T > 0.05` and a draw below `s_T`.
pub fn gear_grind(s_t: f32, r: f32) -> bool {
    s_t > 0.05 && r < s_t
}

/// Quick travel gate for the truck: `core <= 0.2` and `max(s_W, core) <= 0.6`.
pub fn quick_travel_truck(core: f32, s_w: f32) -> bool {
    core <= 0.2 && s_w.max(core) <= 0.6
}

/// Quick travel gate for the trailer chain: mean core `<= 0.2`, mean of `max(wheels, core) <= 0.6`.
pub fn quick_travel_trailers(trailers: &[TrailerDamage]) -> bool {
    if trailers.is_empty() {
        return true;
    }
    let n = trailers.len() as f32;
    let core = trailers.iter().map(|t| t.core()).sum::<f32>() / n;
    let wheels = trailers
        .iter()
        .map(|t| t.wheels.value().max(t.core()))
        .sum::<f32>()
        / n;
    core <= 0.2 && wheels <= 0.6
}

/// Weigh scale: `core` = max(truck core, mean trailer core), `wheels` = max(truck wheels, trailer wheels).
/// Returns (warning, fine): warning above 0.1 (no fine); fine above 0.2 core or 0.6 wheels.
pub fn weigh_scale(core: f32, wheels: f32) -> (bool, bool) {
    (core > 0.1, core > 0.2 || wheels > 0.6)
}

/// damage-complete HUD-17: HUD truck bar `min(trunc(100 core), 100)`; the trailer bar is the mean trailer core, truncated.
pub fn hud_bar(core: f32) -> u32 {
    ((100.0 * core) as u32).min(100)
}

// ---- DC-10 to DC-12 prices -------------------------------------------------------------------------

/// DC-10: the repair price of one accessory: `trunc(P f)` when `f >= 0.01`, else 0.
/// damage-complete section 5 (repair), DC-11.
pub fn repair_cost(price: f64, f: f32) -> i64 {
    if f >= 0.01 {
        (price as f32 * f) as i64
    } else {
        0
    }
}

/// DC-10 non-wheel `f = min(damage, 1 - unfixable)`.
pub fn repair_fraction(p: &Part) -> f32 {
    p.damage.min(1.0 - p.unfixable)
}

/// DC-10 diagnosis line from the largest row damage: none, minor (below 0.15) or `truck_diag_warning`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Diagnosis {
    None,
    Minor,
    Warning,
}

pub fn diagnosis(r_max: f32) -> Diagnosis {
    if r_max <= 0.0 {
        Diagnosis::None
    } else if r_max < 0.15 {
        Diagnosis::Minor
    } else {
        Diagnosis::Warning
    }
}

/// DC-11: what the player pays for repairs of total cost `c` under the insurance record `(fixed, ratio)`.
pub fn coinsured(c: i64, insurance: Option<(i64, f32)>) -> i64 {
    match insurance {
        None => c,
        Some((fixed, ratio)) => {
            let pct = (ratio * 100.0) as i64;
            let part = (pct as f64 * 0.01 * c as f64) as i64;
            c.min(fixed.max(part))
        }
    }
}

/// damage-complete DC-12: restoration is offered when `max(s_W, core) >= 0.01` or `km * 1e-6 >= 0.00999999`.
pub fn restoration_offered(core: f32, s_w: f32, integrity_km: f32) -> bool {
    s_w.max(core) >= 0.01 || integrity_km * 1e-6 >= 0.00999999
}

/// damage-complete DC-12: price of one vehicle `sum(trunc(1.1 P) + 1000)` over its accessories.
pub fn restoration_price(accessory_prices: &[f64]) -> i64 {
    accessory_prices
        .iter()
        .map(|p| (1.1 * p) as i64 + 1000)
        .sum()
}

/// damage-complete DC-12 refusal: money strictly below the price.
pub fn restoration_refused(money: i64, price: i64) -> bool {
    money < price
}

// ---- DC-13 insurance ------------------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Insurance {
    pub fixed: i64,
    pub ratio: f32,
}

impl Insurance {
    /// Stock `bank_data.sii` start values `[data]`.
    pub const STOCK: Insurance = Insurance {
        fixed: 1000,
        ratio: 0.1,
    };
    /// Midnight update for `days` days crossed: the first day raises with the severity above 0 (else
    /// decreases), each further day decreases (fixed -100, ratio -0.01; bounds 200..10000, 0.02..1).
    /// Returns the severity left (0).
    pub fn midnight(&mut self, severity: f32, days: u32) -> f32 {
        for day in 0..days {
            if day == 0 && severity > 0.0 {
                self.fixed = (self.fixed + (500.0 * severity) as i64).clamp(200, 10000);
                self.ratio = (self.ratio + severity * 0.05).clamp(0.02, 1.0);
            } else {
                self.fixed = (self.fixed - 100).clamp(200, 10000);
                self.ratio = (self.ratio - 0.01).clamp(0.02, 1.0);
            }
        }
        0.0
    }
}

// ---- DC-14 hired drivers and resale -----------------------------------------------------------------------

/// DC-14: a driver's truck is serviced only when its max unfixable (chassis, cabin, engine, transmission) <= 0.2.
pub fn hired_driver_serviceable(max_unfixable: f32) -> bool {
    max_unfixable <= 0.2
}

/// DC-14 cost: per accessory `P` when its unfixable is above 0.2, else `trunc(P * damage)`; plus
/// `trunc((1 - fuel) * 900)`. Accessories are `(price, damage, unfixable)`.
pub fn hired_driver_cost(accessories: &[(f64, f32, f32)], fuel: f32) -> i64 {
    let parts: i64 = accessories
        .iter()
        .map(|&(p, d, u)| {
            if u > 0.2 {
                p as i64
            } else {
                (p as f32 * d) as i64
            }
        })
        .sum();
    parts + ((1.0 - fuel) * 900.0) as i64
}

/// DC-14 resale: `o = km * 2e-7`, `u = min(unf, 1 - o)`, `r = min(dmg, 1 - (u + o))`,
/// `P - trunc(r P) - trunc(2 u P) - trunc(4 o P)`, floor `trunc(0.1 P)`.
/// damage-complete DMG-64, DC-14: accessory resale value with wear.
pub fn resale_value(price: f64, damage: f32, unfixable: f32, km: f32) -> i64 {
    let o = km as f64 * 2e-7;
    let u = (unfixable as f64).min(1.0 - o);
    let r = (damage as f64).min(1.0 - (u + o));
    let v = price as i64 - (r * price) as i64 - (2.0 * u * price) as i64 - (4.0 * o * price) as i64;
    v.max((0.1 * price) as i64)
}

// ---- Section 6 cargo damage at delivery ---------------------------------------------------------------------

/// Delivery deductions for the mean cargo damage `c` (0..1) of the chain.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DeliveryCargo {
    /// Damage in percent (`100 c`, 0 when `c <= 0.01`).
    pub percent: f32,
    pub money_deduction: i64,
    pub xp_deduction: i64,
    /// Medal index (first `i` with `percent < level[i]`, else the last).
    pub medal: usize,
    /// The undamaged-cargo streak resets when `c > 0.01`.
    pub streak_resets: bool,
}

/// Section 6 with `pay_sum` T, `xp_sum` S, and the `economy_data.sii` numbers `[data]`: cost factor 0.04, cost 5.0,
/// xp factor 0.04, xp 5, levels 0.5, 2, 5, 10, 20, 40, 100.
/// damage-complete section 6 (cargo damage at delivery).
pub fn delivery_cargo(mean_damage: f32, pay_sum: f64, xp_sum: f64) -> DeliveryCargo {
    const LEVELS: [f32; 7] = [0.5, 2.0, 5.0, 10.0, 20.0, 40.0, 100.0];
    let c = if mean_damage <= 0.01 {
        0.0
    } else {
        mean_damage
    };
    let dp = 100.0 * c as f64;
    let md = (dp * 0.04 * pay_sum + dp * 5.0 + 0.5).floor() as i64;
    let xd = (dp * 0.04 * xp_sum + dp * 5.0).floor() as i64;
    let medal = LEVELS
        .iter()
        .position(|&l| (dp as f32) < l)
        .unwrap_or(LEVELS.len() - 1);
    DeliveryCargo {
        percent: dp as f32,
        money_deduction: if c > 0.0 { md } else { 0 },
        xp_deduction: if c > 0.0 { xd } else { 0 },
        medal,
        streak_resets: mean_damage > 0.01,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn near(a: f32, b: f32, e: f32) {
        assert!((a - b).abs() <= e, "{a} vs {b}");
    }

    /// Worked example 1 (DC-01, DC-03, section 4): level side hit at 10 m/s, `g` 1.
    #[test]
    fn dc01_side_hit_example_1() {
        let data = Data::default();
        let d = truck_contact_damage(&data, 10.0, 0.0, false, 0).unwrap();
        near(d, 0.42, 1e-6);
        let mut t = TruckDamage::default();
        t.spread(d, 1.0);
        near(t.chassis.value(), 0.441, 1e-5);
        near(t.engine.value(), 0.2184, 1e-5);
        near(t.transmission.value(), 0.1302, 1e-5);
        near(t.cabin.value(), 0.3528, 1e-5);
        near(t.core(), 0.441, 1e-5);
        assert_eq!(hud_bar(t.core()), 44);
        assert_eq!(lamps(t.core()), (true, false));
        assert!(!quick_travel_truck(t.core(), t.wheels.value()));
        assert!(weigh_scale(t.core(), 0.0).1);
        near(torque_factor(t.engine.value()), 0.91264, 1e-4);
    }

    // damage-complete DC-01 steps 1 to 8, DMG-5, HUD-17, section 3
    #[test]
    fn dc01_gates_and_factors() {
        let data = Data::default();
        assert_eq!(truck_contact_damage(&data, 1.38, 1.0, false, 0), None);
        assert!(truck_contact_damage(&data, 1.39, 1.0, false, 0).is_some());
        // worked example 2: fence at 4.0 m/s upright; integrity 20,000 km gives g 1.02
        let d = truck_contact_damage(&data, 4.0, 1.0, false, 0).unwrap();
        near(d, 0.0112, 1e-6);
        let mut t = TruckDamage::default();
        t.spread(d, integrity_factor(20_000.0));
        near(t.chassis.damage, 0.0114240, 1e-6);
        assert_eq!(t.engine.damage, 0.0);
        // slim cone at 4.0 m/s upright: 16 * 0.08 * 0.0007
        near(
            truck_contact_damage(&data, 4.0, 1.0, true, 0).unwrap(),
            0.000896,
            1e-8,
        );
        // two soft vehicles 0.16; upside down s = 11; roof factor
        near(contact_energy(10.0, false, 2), 16.0, 1e-4);
        near(direction_factor(-1.0, 6.0, 11.0), 11.0, 1e-6);
        near(direction_factor(0.5, 6.0, 11.0), 3.5, 1e-6);
        near(camera_shake(40.0), 1.0, 1e-6);
        assert!(contact_skipped(true, -0.1, [1, 1], false));
        assert!(contact_skipped(false, 0.1, [1, 1], false));
        assert!(!contact_skipped(false, -0.1, [1, 1], false));
        assert!(contact_skipped(false, -0.1, [3, 1], true));
        assert!(contact_skipped(false, -0.1, [16, 1], false));
        assert!(!contact_skipped(false, -0.1, [16, 1], true));
    }

    // damage-complete DC-01 step 1 and edge cases: strictly below 0 counts; exactly 0, -0.0 and above 0 skip.
    #[test]
    fn dc01_hit_timer_exactly_zero_skips() {
        assert!(!contact_skipped(false, -0.0001, [1, 1], false));
        assert!(!contact_skipped(false, -0.1, [1, 1], false));
        assert!(contact_skipped(false, 0.0, [1, 1], false));
        assert!(contact_skipped(false, -0.0, [1, 1], false));
        assert!(contact_skipped(false, 0.1, [1, 1], false));
        assert!(contact_skipped(false, 0.4, [1, 1], false));
        assert!(!contact_skipped(false, HIT_TIMER_SPAWN, [1, 1], false));
        // counts down in real seconds only while above 0; never clamped
        near(hit_timer_step(0.4, 0.1), 0.3, 1e-6);
        let after = hit_timer_step(0.05, 0.1);
        near(after, -0.05, 1e-6);
        assert_eq!(hit_timer_step(after, 0.1), after);
        assert_eq!(hit_timer_step(0.0, 0.1), 0.0);
        assert_eq!(HIT_TIMER_SPAWN, -1.0);
        assert_eq!((TRUCK_HIT_TIMER, TRAILER_HIT_TIMER), (0.4, 0.5));
    }

    // damage-complete DC-04 worked: slim cone at 4.0 m/s on an upright truck, d = 16 * 0.08 * 0.0007.
    #[test]
    fn dc04_light_object_cone() {
        let data = Data::default();
        near(
            truck_contact_damage(&data, 4.0, 1.0, true, 0).unwrap(),
            0.000896,
            1e-8,
        );
        near(contact_energy(4.0, true, 0), 1.28, 1e-6);
    }

    // damage-complete DC-02, DC-03, section 3
    #[test]
    fn dc02_trailer_and_dragged() {
        let data = Data::default();
        near(
            trailer_contact_damage(&data, 10.0, 1.0, false, 0),
            100.0 * 0.0007 * 0.0007,
            1e-9,
        );
        near(dragged_trailer_damage(&data, 50.0), 0.001, 1e-9);
        assert_eq!(dragged_trailer_damage(&data, 1.0), 0.0);
        near(spillover(&data, 0.0185281), 0.00370562, 1e-7);
        let mut tr = TrailerDamage::default();
        tr.spread(0.01, 1.0);
        near(tr.body.damage, 0.008, 1e-7);
        near(tr.chassis.damage, 0.01, 1e-7);
    }

    // damage-complete DC-06, section 7 (example 3)
    #[test]
    fn dc06_cargo_example_3_and_units() {
        let data = Data::default();
        near(cargo_damage_gain(&data, 0.2, 0.2954, 0.0747), 0.01358, 1e-5);
        assert_eq!(add_cargo(0.99, 0.5), 1.0);
        near(
            car_unit_damage_gain(&data, 0.1, 0.5, 0.25),
            0.1 * 0.8 * 0.5 * 1.5,
            1e-7,
        );
    }

    // damage-complete DC-07, section 7 (example 12)
    #[test]
    fn dc07_wear_example_12_and_over_1000_km() {
        let mut t = TruckDamage::default();
        t.wear(1000.0, 1.0, 1.0);
        near(t.engine.damage, 0.002, 1e-7);
        near(t.transmission.damage, 0.002, 1e-7);
        near(t.wheels.damage, 0.002, 1e-7);
        near(t.wheels.unfixable, 0.02, 1e-6);
        let mut p = Part::default();
        wear_step(&mut p, 45.74, WEAR_WHEEL, 1.0035);
        near(p.damage, 9.18e-5, 1e-7);
        let mut tr = TrailerDamage::default();
        tr.wear(10.0, 1.0);
        assert_eq!(tr.body.damage, 0.0);
        near(tr.wheels.damage, 2e-5, 1e-9);
    }

    // damage-complete DC-08
    #[test]
    fn dc08_failures() {
        assert!(start_succeeds(0.1, 0.0));
        assert!(!start_succeeds(0.7, 0.5));
        assert!(start_succeeds(0.7, 0.51));
        let f = running_failure(0.4, 0.4, 0.4, false, 0.0, 0.0, 0.0);
        assert_eq!(f, RunningFailure::default(), "never fires at 0.5 or less");
        let f = running_failure(0.9, 0.9, 0.9, false, 0.3, 0.3, 0.0);
        assert!(f.engine_stops && f.transmission_breaks && !f.engine_breaks);
        let f = running_failure(0.9, 0.9, 0.9, true, 0.3, 0.9, 0.3);
        assert!(!f.engine_stops && f.engine_breaks && !f.transmission_breaks);
        let mut p = Part {
            damage: 0.9,
            unfixable: 0.0,
        };
        break_part(&mut p);
        assert_eq!((p.damage, p.unfixable), (1.0, 1.0));
    }

    // damage-complete DC-09
    #[test]
    fn dc09_resets() {
        let mut t = TruckDamage::default();
        t.spread(1.0, 1.0);
        t.engine.unfixable = 0.9;
        t.reset_partial();
        assert_eq!(t.core(), t.core().max(0.0));
        assert_eq!(t.engine.damage, 0.0);
        assert_eq!(t.engine.unfixable, 0.5);
        t.reset_full();
        assert_eq!(t, TruckDamage::default());
    }

    // damage-complete section 4, section 7 (examples 7, 8, 9)
    #[test]
    fn section4_examples_7_8_9() {
        assert_eq!(gear_limits(18, 4, 0.5), (13, 3));
        assert_eq!(gear_limits(18, 4, 1.0), (4, 1));
        assert_eq!(gear_limits(18, 4, 0.0), (18, 4));
        near(wet_q(1.0), 0.2714, 1e-4);
        near(wet_q(1.0), 0.2714, 1e-4);
        near(wet_grip(0.5, 1.0, 96.6, 1.0), 0.3065, 1e-3);
        assert_eq!(wet_grip(1.0, 1.0, 96.6, 1.0), 0.1);
        near(battery_target(0.5, 0.5, 1000.0), 0.99, 1e-6);
        near(air_leak(1.0, 1.0), 0.000347, 1e-6);
        near(
            compressor_rate(1000.0, 0.5, false),
            1000.0 * 4.1667e-6 * 0.5,
            1e-9,
        );
        near(ambient(20.0, 1250.0), 14.0, 1e-5);
        near(water_target(true, 14.0, 100.0), 85.0, 1e-4);
        assert_eq!(lamps(0.15), (false, false));
        assert_eq!(lamps(0.5), (true, false));
        assert!(gear_grind(0.5, 0.4) && !gear_grind(0.05, 0.0));
        assert_eq!(weigh_scale(0.1, 0.0), (false, false));
        assert_eq!(weigh_scale(0.11, 0.0), (true, false));
        assert_eq!(weigh_scale(0.1, 0.61), (false, true));
        assert_eq!(hud_bar(1.0), 100);
    }

    // damage-complete section 4
    #[test]
    fn quick_travel_gates() {
        assert!(quick_travel_truck(0.2, 0.6));
        assert!(!quick_travel_truck(0.2, 0.61));
        let mut a = TrailerDamage::default();
        a.chassis.damage = 0.19;
        a.wheels.damage = 0.59;
        assert!(quick_travel_trailers(&[a]));
        a.wheels.damage = 0.61;
        assert!(!quick_travel_trailers(&[a]));
    }

    // damage-complete DC-10, DC-11, DC-12, section 5
    #[test]
    fn dc10_to_dc12_prices_example_5_and_10() {
        assert_eq!(repair_cost(37950.0, 0.10), 3795);
        assert_eq!(repair_cost(10000.0, 0.0091), 0);
        assert_eq!(repair_cost(10000.0, 0.01), 100);
        near(
            repair_fraction(&Part {
                damage: 0.9,
                unfixable: 0.3,
            }),
            0.7,
            1e-6,
        );
        assert_eq!(coinsured(8240, Some((1000, 0.1))), 1000);
        assert_eq!(coinsured(11089, Some((1000, 0.1))), 1108);
        assert_eq!(coinsured(500, Some((1000, 0.1))), 500);
        assert_eq!(coinsured(8240, None), 8240);
        assert_eq!(diagnosis(0.0), Diagnosis::None);
        assert_eq!(diagnosis(0.149), Diagnosis::Minor);
        assert_eq!(diagnosis(0.15), Diagnosis::Warning);
        assert_eq!(restoration_price(&[37950.0]), 42745);
        assert!(restoration_refused(1543, 180_375));
        assert!(!restoration_refused(100, 100));
        assert!(restoration_offered(0.0, 0.01, 0.0));
        assert!(restoration_offered(0.0, 0.0, 10_000.0));
        assert!(!restoration_offered(0.0, 0.0, 9_000.0));
    }

    // damage-complete DC-13, section 5
    #[test]
    fn dc13_insurance_example_6() {
        let mut i = Insurance::STOCK;
        assert_eq!(i.midnight(0.4, 1), 0.0);
        assert_eq!(i.fixed, 1200);
        near(i.ratio, 0.12, 1e-6);
        let mut j = Insurance::STOCK;
        j.midnight(0.0, 1);
        assert_eq!(j.fixed, 900);
        near(j.ratio, 0.09, 1e-6);
        let mut k = Insurance::STOCK;
        k.midnight(0.4, 3);
        assert_eq!(k.fixed, 1000);
        let mut m = Insurance {
            fixed: 200,
            ratio: 0.02,
        };
        m.midnight(0.0, 5);
        assert_eq!((m.fixed, m.ratio), (200, 0.02));
    }

    // damage-complete DC-14, DMG-64, section 5
    #[test]
    fn dc14_example_11_and_resale() {
        let cost = hired_driver_cost(
            &[(37950.0, 0.3, 0.1), (5000.0, 0.0, 0.3), (20000.0, 0.0, 0.0)],
            0.4,
        );
        assert_eq!(cost, 16925);
        assert!(hired_driver_serviceable(0.2));
        assert!(!hired_driver_serviceable(0.21));
        assert_eq!(resale_value(1000.0, 0.0, 0.0, 0.0), 1000);
        assert_eq!(resale_value(1000.0, 1.0, 1.0, 0.0), 100);
        assert_eq!(resale_value(1000.0, 0.2, 0.1, 0.0), 1000 - 200 - 200);
    }

    // damage-complete section 6
    #[test]
    fn section6_example_4() {
        let r = delivery_cargo(0.015, 4166.0, 16.0);
        assert_eq!((r.money_deduction, r.xp_deduction), (257, 8));
        assert!(r.streak_resets);
        assert_eq!(r.medal, 1);
        let ok = delivery_cargo(0.008, 4166.0, 16.0);
        assert_eq!((ok.money_deduction, ok.xp_deduction, ok.medal), (0, 0, 0));
        assert!(!ok.streak_resets);
        assert_eq!(delivery_cargo(0.01, 100.0, 1.0).percent, 0.0);
        assert_eq!(delivery_cargo(1.0, 100.0, 1.0).medal, 6);
    }

    // damage-complete DC-05, DC-8b
    #[test]
    fn dc_05_vehicle_mass_gate() {
        assert!(is_soft_vehicle(OtherBody::AiVehicle(Some(1700.0))));
        assert!(is_soft_vehicle(OtherBody::AiVehicle(Some(2999.0))));
        assert!(!is_soft_vehicle(OtherBody::AiVehicle(Some(3000.0))));
        assert!(!is_soft_vehicle(OtherBody::AiVehicle(Some(196000.0))));
        assert!(is_soft_vehicle(OtherBody::AiVehicle(None)));
        assert!(!is_soft_vehicle(OtherBody::Other));
        assert_eq!(
            soft_vehicle_count(&[
                OtherBody::AiVehicle(Some(1700.0)),
                OtherBody::AiVehicle(Some(1500.0))
            ]),
            2
        );
        near(contact_energy(10.0, false, 2), 16.0, 1e-4);
        near(contact_energy(10.0, false, 1), 40.0, 1e-4);
    }
}
