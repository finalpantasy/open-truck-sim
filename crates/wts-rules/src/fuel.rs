//! Fuel and AdBlue, after the behavior spec `rules.md` section 1 (lane C2).
//!
//! Source (public): field names and files are the SCS modding wiki's `accessory_engine_data` and
//! `accessory_chassis_data`; the rate, the game-time scale and the tank bookkeeping are the spec's
//! numbers.
//!
//! Not done: tank accessories that replace the chassis capacity, electric regeneration, and the fuel
//! mass change while driving (the drive crate sets the mass at start).

use wts_formats::defs::units;
use wts_formats::vfs::Vfs;

use crate::events::RulesEvent;
use crate::input::RulesInput;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum EngineKind {
    #[default]
    Diesel,
    Petrol,
    Electric,
}

/// What the rate needs of the engine and the tank.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FuelDefs {
    pub kind: EngineKind,
    pub consumption_coef: f32,
    /// Liters of AdBlue per liter of fuel.
    pub adblue_consumption: f32,
    pub rpm_limit: f32,
    pub tank_liters: f32,
    pub adblue_tank_liters: f32,
}

impl Default for FuelDefs {
    /// The spec's defaults for a file that leaves a field out.
    fn default() -> Self {
        FuelDefs { kind: EngineKind::Diesel, consumption_coef: 1.0, adblue_consumption: 0.05, rpm_limit: 2500.0, tank_liters: 0.0, adblue_tank_liters: 0.0 }
    }
}

impl FuelDefs {
    /// Reads the engine and chassis unit files of a truck: `def/vehicle/truck/<truck>/{engine,chassis}/<stem>.sii`,
    /// the stem being the unit name's first part.
    pub fn load(vfs: &Vfs, truck: &str, engine_unit: &str, chassis_unit: &str) -> Self {
        let read = |slot: &str, name: &str| {
            let stem = name.split('.').next().unwrap_or(name);
            units(vfs, &format!("/def/vehicle/truck/{truck}/{slot}/{stem}.sii")).into_iter().next()
        };
        let mut d = FuelDefs::default();
        let num = |u: &wts_formats::sii::Unit, key: &str| u.get(key).and_then(|v| v.trim().parse::<f32>().ok());
        if let Some(e) = read("engine", engine_unit) {
            d.kind = match e.get("type") {
                Some("petrol") => EngineKind::Petrol,
                Some("electric") => EngineKind::Electric,
                _ => EngineKind::Diesel,
            };
            d.consumption_coef = num(&e, "consumption_coef").unwrap_or(d.consumption_coef);
            d.adblue_consumption = num(&e, "adblue_consumption").unwrap_or(d.adblue_consumption);
            d.rpm_limit = num(&e, "rpm_limit").unwrap_or(d.rpm_limit);
        }
        if let Some(c) = read("chassis", chassis_unit) {
            d.tank_liters = num(&c, "tank_size").unwrap_or(0.0);
            d.adblue_tank_liters = num(&c, "adblue_tank_size").unwrap_or(0.0);
        }
        d
    }

    /// The fitted tank accessories (spec 1.4): their `fuel_tank_size` sum replaces the chassis tank, and
    /// their `adblue_tank_size` sum the AdBlue tank. `names` are `accessory/tank` unit file stems.
    pub fn fit_tanks(&mut self, vfs: &Vfs, truck: &str, names: &[&str]) {
        let found: Vec<_> = names.iter().flat_map(|n| units(vfs, &format!("/def/vehicle/truck/{truck}/accessory/tank/{n}.sii"))).collect();
        self.set_tanks(&found);
    }

    fn set_tanks(&mut self, units: &[wts_formats::sii::Unit]) {
        let sum = |key: &str| units.iter().filter_map(|u| u.get(key).and_then(|v| v.trim().parse::<f32>().ok())).sum::<f32>();
        let (fuel, adblue) = (sum("fuel_tank_size"), sum("adblue_tank_size"));
        if fuel > 0.0 {
            self.tank_liters = fuel;
            self.adblue_tank_liters = adblue;
        }
    }
}

/// The best-economy engine speed (spec 1.1): no definition field.
fn n_eco(kind: EngineKind) -> f32 {
    match kind {
        EngineKind::Petrol => 2500.0,
        _ => 1150.0,
    }
}

/// Fuel rate, liters per second of engine running (spec 1.2). `gross_torque_nm` is the torque the
/// cylinders make before friction.
pub fn rate_lps(d: &FuelDefs, rpm: f32, gross_torque_nm: f32) -> f32 {
    let n = rpm.abs().min(1.5 * d.rpm_limit);
    let shape = |k: f32| 1.0 + k * (n / n_eco(d.kind) - 1.0).powi(2);
    let q = d.consumption_coef
        * match d.kind {
            EngineKind::Diesel => 3.95e-9 * n * gross_torque_nm * shape(0.25),
            EngineKind::Petrol => 3.95e-9 * 1.18 * n * gross_torque_nm * shape(0.15),
            EngineKind::Electric => 1.77e-8 * n * gross_torque_nm,
        };
    q.max(0.0)
}

/// Torque the cylinders make before friction (rules-complete.md b2): `T + (0.0015 |w| + 0.66) * R * k_tv`, `T` the drivetrain input
/// torque, `R` the engine friction value, `k_tv` the global tuning value (1.0, fixed by the oracle grid).
pub fn gross_torque_nm(rpm: f32, drivetrain_torque_nm: f32, engine_friction: f32) -> f32 {
    let w = rpm.abs() / 9.549_296;
    drivetrain_torque_nm + (0.0015 * w + 0.66) * engine_friction
}

/// The game time scale (spec 1.3: 20 on the open road, 3 in a city): fuel, like the game clock, runs this much faster than real time.
/// rules-complete.md A15 time scale 20 on the open road, 3 standing or in a city item.
pub fn time_scale(speed_mps: f32, in_city: bool, on_road: bool) -> f32 {
    if speed_mps.abs() * 3.6 >= 0.1 && on_road && !in_city { 20.0 } else { 3.0 }
}

/// The simple model's idle burn, liters per game hour with the engine running and the truck standing (skills.md B1).
pub fn simple_idle_l_per_h(kind: EngineKind) -> f32 {
    match kind {
        EngineKind::Diesel => 2.1,
        EngineKind::Petrol => 1.3,
        EngineKind::Electric => 0.0,
    }
}

/// Ecodriving saving by rank 0..6 (`skill_percentage_decrease`, skills.md 2.5).
const ECO_SAVING: [f32; 7] = [0.0, 0.10, 0.15, 0.20, 0.25, 0.30, 0.35];

/// The simple per-km fuel model, the stock default (fuel simulation off; skills.md 2.5): liters per km is
/// `base * 0.01 * (1 - d[r]) / (1 - 0.35)`, with a base by fuel type and trailer state. It drains once per whole
/// game km of odometer.
pub fn simple_l_per_km(kind: EngineKind, trailer: bool, rank: usize) -> f32 {
    simple_base(kind, trailer) * 0.01 * (1.0 - ECO_SAVING[rank.min(6)]) / (1.0 - ECO_SAVING[6])
}

/// The simple model's rate setter at Ecodriving rank 0 (rules-complete.md b6, oracle `fuel_simple`): 0.23 / 0.32 L per km diesel
/// without / with trailer, 0.093 / 0.11 petrol, 0.72 / 1.0 kWh electric. The live rate above divides this by (1 - 0.35), the
/// measured results-screen value (diesel with trailer 0.4923).
pub fn simple_setter_l_per_km(kind: EngineKind, trailer: bool) -> f32 {
    simple_base(kind, trailer) * 0.01
}

fn simple_base(kind: EngineKind, trailer: bool) -> f32 {
    match (kind, trailer) {
        (EngineKind::Diesel, false) => 23.0,
        (EngineKind::Diesel, true) => 32.0,
        (EngineKind::Petrol, false) => 9.3,
        (EngineKind::Petrol, true) => 11.0,
        (EngineKind::Electric, false) => 72.0,
        (EngineKind::Electric, true) => 100.0,
    }
}

/// The tank (spec 1.4): a fraction of capacity plus a small pending amount.
#[derive(Clone, Debug, PartialEq)]
pub struct Fuel {
    pub defs: FuelDefs,
    pub(crate) fraction: f32,
    pending: f32,
    /// Smoothed instant rate, liters per real second (spec 1.6).
    pub smoothed_lps: f32,
    /// Trip counters: game metres and liters (spec 1.6).
    pub trip_m: f64,
    pub trip_liters: f64,
    empty_told: bool,
    /// Set for the simple model: liters per km, and the game km already counted.
    simple: Option<(f32, f64)>,
    idle_l_per_h: f32,
}

impl Fuel {
    /// Switches to the simple per-km model (fuel simulation off) at `l_per_km`; `None` returns to the engine rate.
    pub fn set_simple(&mut self, l_per_km: Option<f32>) {
        self.idle_l_per_h = if l_per_km.is_some() { simple_idle_l_per_h(self.defs.kind) } else { 0.0 };
        self.simple = l_per_km.map(|q| (q, self.simple.map_or(0.0, |s| s.1)));
    }

    pub fn new(defs: FuelDefs, fraction: f32) -> Self {
        Fuel { defs, fraction: fraction.clamp(0.0, 1.0), pending: 0.0, smoothed_lps: 0.0, trip_m: 0.0, trip_liters: 0.0, empty_told: false, simple: None, idle_l_per_h: 0.0 }
    }

    pub fn liters(&self) -> f32 {
        self.defs.tank_liters * (self.fraction + self.pending)
    }

    /// AdBlue is derived from the fuel used since the tank was full (spec 1.4).
    pub fn adblue_liters(&self) -> f32 {
        if self.defs.adblue_consumption <= 0.0 {
            return 0.0;
        }
        (self.defs.adblue_tank_liters - (self.defs.tank_liters - self.liters()) * self.defs.adblue_consumption).max(0.0)
    }

    /// Average consumption of the trip, liters per 100 game km.
    pub fn average_l_per_100km(&self) -> Option<f64> {
        (self.trip_m > 0.0).then(|| self.trip_liters / self.trip_m * 100_000.0)
    }

    pub fn step(&mut self, i: &RulesInput, events: &mut Vec<RulesEvent>) {
        if let Some((q_km, km)) = self.simple {
            let now = km + f64::from(i.speed_mps.abs() * i.dt * i.time_scale) / 1000.0;
            let whole = now.floor() - km.floor();
            self.simple = Some((q_km, now));
            if i.engine_running && (i.speed_mps * 3.6).abs() <= 1.0 && self.defs.tank_liters > 0.0 {
                let used = self.idle_l_per_h * i.dt * i.time_scale / 3600.0;
                self.pending -= used / self.defs.tank_liters;
                self.trip_liters += f64::from(used);
                if self.pending.abs() > 1e-5 {
                    self.fraction = (self.fraction + self.pending).clamp(0.0, 1.0);
                    self.pending = 0.0;
                }
            }
            if whole >= 1.0 && self.defs.tank_liters > 0.0 {
                let used = q_km * whole as f32;
                self.fraction = (self.fraction - used / self.defs.tank_liters).max(0.0);
                self.trip_liters += f64::from(used);
                if self.liters() <= 0.0 && !self.empty_told {
                    self.empty_told = true;
                    events.push(RulesEvent::OutOfFuel);
                }
            }
            self.trip_m += f64::from(i.speed_mps.abs() * i.dt * i.time_scale);
            return;
        }
        if !i.engine_running || self.defs.tank_liters <= 0.0 {
            self.smoothed_lps = 0.0;
            return;
        }
        let q = rate_lps(&self.defs, i.rpm, i.gross_torque_nm);
        self.smoothed_lps = if i.dt <= 0.25 { (1.0 - 4.0 * i.dt) * self.smoothed_lps + 4.0 * i.dt * q } else { q };
        let used = q * i.dt * i.time_scale;
        self.pending -= used / self.defs.tank_liters;
        if self.pending.abs() > 1e-5 {
            self.fraction = (self.fraction + self.pending).clamp(0.0, 1.0);
            self.pending = 0.0;
        }
        if i.speed_mps.abs() * 3.6 > 1.0 {
            self.trip_m += f64::from(i.speed_mps.abs() * i.dt * i.time_scale);
            self.trip_liters += f64::from(used);
        }
        if self.liters() <= 0.0 && !self.empty_told {
            self.empty_told = true;
            events.push(RulesEvent::OutOfFuel);
        }
    }

    /// Adds up to `want` liters (tank space limits it); returns the liters taken. Paying is the
    /// caller's ([`crate::service`]).
    pub fn add(&mut self, want: f32) -> f32 {
        let take = want.min(self.defs.tank_liters - self.liters()).max(0.0);
        if take <= 0.0 {
            return 0.0;
        }
        self.fraction = ((self.liters() + take) / self.defs.tank_liters).min(1.0);
        self.pending = 0.0;
        self.empty_told = false;
        take
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_simple_model_idles_at_two_point_one_liters_an_hour() {
        let mut f = Fuel::new(FuelDefs { tank_liters: 500.0, ..FuelDefs::default() }, 1.0);
        f.set_simple(Some(0.23));
        // 15 game minutes at time scale 3 is 300 real seconds.
        let i = RulesInput { dt: 1.0, engine_running: true, time_scale: 3.0, ..Default::default() };
        for _ in 0..300 {
            f.step(&i, &mut Vec::new());
        }
        assert!((500.0 - f.liters() - 0.525).abs() < 1e-3, "{}", 500.0 - f.liters());
        f.step(&RulesInput { engine_running: false, ..i }, &mut Vec::new());
        assert!((500.0 - f.liters() - 0.525).abs() < 1e-3);
    }

    #[test]
    fn the_simple_model_matches_the_listed_rates_and_drains_by_whole_km() {
        let l100 = |r| simple_l_per_km(EngineKind::Diesel, false, r) * 100.0;
        assert!((l100(0) - 35.38).abs() < 0.05 && (l100(6) - 23.0).abs() < 1e-3, "{} {}", l100(0), l100(6));
        assert!((simple_l_per_km(EngineKind::Diesel, true, 0) * 100.0 - 49.2).abs() < 0.05);
        let mut f = Fuel::new(FuelDefs { tank_liters: 500.0, ..FuelDefs::default() }, 1.0);
        f.set_simple(Some(0.23));
        let i = RulesInput { dt: 1.0, speed_mps: 125.0, time_scale: 1.0, ..Default::default() };
        for _ in 0..7 {
            f.step(&i, &mut Vec::new());
        }
        assert_eq!(f.liters(), 500.0);
        f.step(&i, &mut Vec::new());
        assert!((f.liters() - (500.0 - 0.23)).abs() < 1e-3);
    }

    #[test]
    fn tank_accessories_replace_the_chassis_tank() {
        let u = crate::defs::fixture::parse("SiiNunit
{
accessory_addon_tank_data : long_chrome_240.x.tank {
 fuel_tank_size: 908.5
}
}
");
        let mut d = w900();
        d.set_tanks(&u);
        assert_eq!((d.tank_liters, d.adblue_tank_liters), (908.5, 0.0));
        d.set_tanks(&[]);
        assert_eq!(d.tank_liters, 908.5);
    }

    fn w900() -> FuelDefs {
        FuelDefs { rpm_limit: 2000.0, tank_liters: 833.0, adblue_tank_liters: 80.0, ..FuelDefs::default() }
    }

    #[test]
    fn rate_matches_the_specs_worked_numbers() {
        let d = w900();
        assert!((rate_lps(&d, 1150.0, 1000.0) - 4.54e-3).abs() < 1e-5);
        let shape = rate_lps(&d, 1500.0, 1000.0) / (3.95e-9 * 1500.0 * 1000.0);
        assert!((shape - 1.023).abs() < 1e-3);
        assert_eq!(rate_lps(&d, 1500.0, -50.0), 0.0);
        // The speed ceiling is 1.5 times the limit.
        assert_eq!(rate_lps(&d, 9000.0, 100.0), rate_lps(&d, 3000.0, 100.0));
    }

    #[test]
    fn petrol_and_electric_use_their_own_constants() {
        let petrol = FuelDefs { kind: EngineKind::Petrol, ..w900() };
        assert!((rate_lps(&petrol, 2500.0, 100.0) - 3.95e-9 * 1.18 * 2500.0 * 100.0).abs() < 1e-7);
        let ev = FuelDefs { kind: EngineKind::Electric, ..w900() };
        assert!((rate_lps(&ev, 1000.0, 100.0) - 1.77e-8 * 1000.0 * 100.0).abs() < 1e-7);
    }

    #[test]
    fn time_scale_is_19_on_the_open_road_else_3() {
        // rules-complete.md A15 (open road scale, 3 standing or in a city item)
        assert_eq!(time_scale(20.0, false, true), 20.0);
        assert_eq!(time_scale(20.0, true, true), 3.0);
        assert_eq!(time_scale(0.0, false, true), 3.0);
        assert_eq!(time_scale(20.0, false, false), 3.0);
    }

    #[test]
    fn the_tank_drains_by_rate_times_game_time() {
        let mut f = Fuel::new(w900(), 0.5);
        let mut ev = Vec::new();
        let i = RulesInput { dt: 1.0 / 60.0, engine_running: true, rpm: 1150.0, gross_torque_nm: 1000.0, time_scale: 19.0, speed_mps: 25.0, ..Default::default() };
        let start = f.liters();
        for _ in 0..6000 {
            f.step(&i, &mut ev);
        }
        // 100 s real: q * 100 * 19.
        let expect = 4.54e-3 * 100.0 * 19.0;
        assert!((start - f.liters() - expect).abs() < 0.05, "used {} expected {expect}", start - f.liters());
        assert!((f.trip_m - 25.0 * 100.0 * 19.0).abs() < 100.0);
        assert!(ev.is_empty());
        assert!((f.adblue_liters() - (80.0 - (833.0 - f.liters()) * 0.05)).abs() < 1e-3);
    }

    #[test]
    fn an_empty_tank_says_so_once() {
        let mut f = Fuel::new(w900(), 0.0001);
        let mut ev = Vec::new();
        let i = RulesInput { dt: 1.0, engine_running: true, rpm: 1500.0, gross_torque_nm: 2000.0, time_scale: 19.0, ..Default::default() };
        f.step(&i, &mut ev);
        f.step(&i, &mut ev);
        assert_eq!(ev, vec![RulesEvent::OutOfFuel]);
        assert_eq!(f.liters(), 0.0);
    }

    #[test]
    fn engine_off_burns_nothing() {
        let mut f = Fuel::new(w900(), 0.5);
        let before = f.liters();
        f.step(&RulesInput { dt: 1.0, rpm: 1500.0, gross_torque_nm: 500.0, time_scale: 19.0, ..Default::default() }, &mut Vec::new());
        assert_eq!(f.liters(), before);
    }

    #[test]
    fn adding_stops_at_the_tank() {
        let mut f = Fuel::new(FuelDefs { tank_liters: 400.0, ..w900() }, 0.9);
        assert!((f.add(100.0) - 40.0).abs() < 1e-3);
        assert_eq!(f.liters(), 400.0);
        assert_eq!(f.add(10.0), 0.0);
    }
}

/// Oracle vectors: the stock fuel functions over a grid (`tests/data/*.tsv`).
#[cfg(test)]
mod oracle_vectors {
    use super::*;

    fn rows(text: &str) -> Vec<Vec<f32>> {
        text.lines().filter(|l| !l.starts_with('#')).skip(1).map(|l| l.split('\t').map(|v| v.parse().unwrap()).collect()).collect()
    }

    /// rules-complete.md b2: engine-model rate over rpm x drivetrain torque x friction value, within 1e-5 relative.
    #[test]
    fn b2_engine_rate_grid_matches_stock_within_1e5() {
        let d = FuelDefs::default();
        let r = rows(include_str!("../tests/data/fuel_engine.tsv"));
        assert_eq!(r.len(), 50);
        for v in r {
            let q = rate_lps(&d, v[0], gross_torque_nm(v[0], v[1], v[2]));
            let tol = (v[3].abs() * 1e-5).max(1e-12);
            assert!((q - v[3]).abs() <= tol, "row {v:?}: got {q}");
            let frac = -(q as f64) / 473.0;
            assert!((frac - f64::from(v[5])).abs() <= f64::from(v[5].abs()) * 2e-3 + 1e-9, "row {v:?}: fraction {frac}");
        }
    }

    /// rules-complete.md b6 and A13: simple per-km rate (rank 0) and idle burn by engine kind and trailer.
    #[test]
    fn b6_simple_rate_and_idle_match_stock() {
        let r = rows(include_str!("../tests/data/fuel_simple.tsv"));
        assert_eq!(r.len(), 6);
        for v in r {
            let kind = match v[0] as u32 { 1 => EngineKind::Diesel, 3 => EngineKind::Petrol, _ => EngineKind::Electric };
            let got = simple_setter_l_per_km(kind, v[1] != 0.0);
            assert!((got - v[2]).abs() <= v[2] * 1e-5, "row {v:?}: got {got}");
            assert_eq!(simple_idle_l_per_h(kind), v[3], "row {v:?}");
        }
    }
}
