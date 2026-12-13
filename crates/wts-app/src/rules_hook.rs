//! Rules hook (crates/wts-rules): fuel, damage, offences and fatigue running beside the drive.
//! Fuel and fatigue run during ordinary play. `--rules` also runs the offence checks. The truck's numbers go in
//! through [`wts_rules::RulesInput`], the events come out and are printed (the economy lane books
//! the money events, the HUD lane draws the view).
//!
//! The time scale follows the item under the truck (rules.md 1.3.1, see [`Under`]).
//! Map speed cameras: map_triggers.rs. Not wired yet: wrong way, red
//! lights, other map offence triggers (agri, border), police, contacts, the country, rest areas and gas station zones.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};

use wts_drive::{Truck, TruckSpec, TruckState};
use wts_nav::{Graph, eflag};
use wts_formats::vfs::Vfs;
use wts_rules::{Rules, RulesDefs, RulesEvent, RulesInput, fuel};

pub const HELP: &str = "  --rules             enable offence checks and print drive events\n";

/// The engine torque of the last physics tick (f32 bits), from the simulation thread.
static TORQUE: AtomicU32 = AtomicU32::new(0);
static ON: AtomicBool = AtomicBool::new(false);
/// The last frame's game time scale (rules.md 1.3: 20 moving on open road, else 3), f32 bits; 0 before the first frame.
static SCALE: AtomicU32 = AtomicU32::new(0);
/// Litres burnt since the hook started (or the save was read), f32 bits.
static USED_L: AtomicU32 = AtomicU32::new(0);

/// The game time scale of the last simulated frame; `None` before its first frame.
pub fn time_scale() -> Option<f32> {
    Some(f32::from_bits(SCALE.load(Relaxed))).filter(|s| *s > 0.0)
}

/// Litres of fuel burnt so far; `None` before setup.
pub fn used_liters() -> Option<f32> {
    ON.load(Relaxed).then(|| f32::from_bits(USED_L.load(Relaxed)))
}

/// On the simulation thread, after a tick.
pub fn sim_tick(truck: &Truck) {
    if ON.load(Relaxed) {
        TORQUE.store(truck.gross_engine_torque().to_bits(), Relaxed);
    }
}

pub struct Hook {
    rules: Rules,
    diagnostics: bool,
    physical_m: f64,
    resume_vehicle: bool,
    simple: bool,
    rank: usize,
    previous_link: Option<bool>,
    events: Vec<RulesEvent>,
    start_liters: f32,
    told: usize,
    /// Fines booked through the settled fine-paid step (tolls-enforcement-complete M1, M4); money into the bank is the economy lane's.
    fines: wts_rules::tolls::FineLedger,
    log: wts_rules::fines_rules::OffenceLog,
    under: Under,
    scale: wts_rules::fatigue::TimeScaleSetter,
    /// The truck limit L (truck_limit.rs); none until [`Hook::start_limits`].
    limit: Option<super::truck_limit::TruckLimit>,
    /// Map offence triggers (map_triggers.rs): cameras into `reported`; started with `--rules`.
    triggers: Option<super::map_triggers::MapTriggers>,
}

/// The map item under the truck for the time scale (rules.md 1.3.1, "Which item is under the truck").
/// Stock looks it up every 0.1 s and keeps the old answer in between. Its first try is a ray down onto
/// the item's collision; we have no item ids on collision shapes yet, so we use stock's fallback
/// (step 3): the road or prefab whose lane or nav curve passes within 3.125 m of the truck point.
/// Not done: the per-truck held state (placed or parked by the game), and the look/definition flag
/// the fallback also checks (the spec does not name the field).
struct Under {
    acc: f32,
    /// (an item is under the truck, its node 0 has the city bit 25), from the last lookup.
    item: (bool, bool),
}

impl Default for Under {
    /// Starts due, so the first frame looks up at once.
    fn default() -> Under {
        Under { acc: Self::PERIOD, item: (false, false) }
    }
}

impl Under {
    const PERIOD: f32 = 0.1;
    const REACH_M: f32 = 3.125;

    fn step(&mut self, graph: &Graph, p: [f64; 3], dt: f32) -> (bool, bool) {
        self.acc += dt;
        if self.acc >= Self::PERIOD {
            self.acc = (self.acc - Self::PERIOD).max(0.0);
            let item = match graph.nearest(p, 1.0) {
                Some(h) if h.distance <= Self::REACH_M => (true, graph.edges[h.edge as usize].flags & eflag::SLOW_TIME != 0),
                _ => (false, false),
            };
            if item != self.item && cfg!(debug_assertions) {
                let what = match item { (false, _) => "no road or prefab under the truck", (true, true) => "city item (node 0 bit 25)", (true, false) => "open-road item" };
                println!("rules: time scale item at x {:.1} z {:.1}: {what}", p[0], p[2]);
            }
            self.item = item;
        }
        self.item
    }
}

/// rules-complete b6, b10: assignment and each link transition set the rate.
/// Reusing the same Fuel keeps the partial kilometer when the rate changes.
fn link_rate(fuel: &mut fuel::Fuel, previous: &mut Option<bool>, coupled: bool, rank: usize) {
    if *previous != Some(coupled) {
        fuel.set_simple(Some(fuel::simple_l_per_km(fuel.defs.kind, coupled, rank)));
        *previous = Some(coupled);
    }
}

#[test]
fn live_drive_link_changes_keep_fractional_distance() {
    let mut f = fuel::Fuel::new(fuel::FuelDefs { tank_liters: 400.0, ..Default::default() }, 1.0);
    let mut previous = None;
    let mut events = Vec::new();
    let half = RulesInput { speed_mps: 25.0, time_scale: 20.0, dt: 1.0, engine_running: true, ..Default::default() };
    link_rate(&mut f, &mut previous, false, 0);
    f.step(&half, &mut events);
    assert_eq!(f.trip_liters, 0.0);
    link_rate(&mut f, &mut previous, true, 0);
    f.step(&half, &mut events);
    assert!((f.trip_liters - 0.32 / 0.65).abs() < 1e-6);
    link_rate(&mut f, &mut previous, false, 6);
    f.step(&half, &mut events);
    f.step(&half, &mut events);
    assert!((f.trip_liters - 0.32 / 0.65 - 0.23).abs() < 1e-6);
}

impl Hook {
    pub fn new(vfs: &Vfs, spec: &TruckSpec, diagnostics: bool) -> Hook {
        USED_L.store(0, Relaxed);
        SCALE.store(0, Relaxed);
        ON.store(true, Relaxed);
        let defs = RulesDefs::load(vfs);
        for n in &defs.notes {
            println!("rules: {n}");
        }
        let mut tank = fuel::FuelDefs::load(vfs, &spec.truck, &spec.engine.name, &spec.chassis);
        if tank.tank_liters <= 0.0 {
            tank.tank_liters = spec.tank_liters;
        }
        println!("rules: {tank:?}");
        let rules = Rules::new(defs, tank, 1.0);
        let start_liters = rules.fuel.liters();
        Hook { rules, diagnostics, physical_m: 0.0, resume_vehicle: false, simple: true, rank: 0, previous_link: None, events: Vec::with_capacity(8), start_liters, told: 0, fines: Default::default(), log: Default::default(), under: Under::default(), scale: wts_rules::fatigue::TimeScaleSetter::new(wts_rules::fatigue::TIME_COMPRESSION_NORMAL), limit: None, triggers: None }
    }

    /// Starts the truck limit reader (enforcement.md 3.2, 9.23, 9.27.2): L feeds the speeding and camera fines and the
    /// HUD limit sign. `miles`: ATS rule and table values are mph.
    pub fn start_limits(&mut self, vfs: &std::sync::Arc<Vfs>, map: &str, graph: std::sync::Arc<Graph>, miles: bool) {
        self.limit = Some(super::truck_limit::TruckLimit::start(vfs.clone(), map.to_string(), graph, miles));
        if self.diagnostics {
            self.triggers = Some(super::map_triggers::MapTriggers::start(vfs.clone(), map.to_string()));
        }
    }

    /// A stock save's truck and trailer wear, cargo damage, integrity odometer and fuel.
    pub fn load_save(&mut self, profile: &std::path::Path, slot: &str, resume: bool, damage: &mut crate::damage_hook::Hook, active_job: bool) {
        // Any future reload or quick-load path must call `load_save` or `MapTriggers::reset()`: sites and the state list are not saved.
    // Stock saves hold no trigger-site or state data: a load makes every site fresh (FINE-SAVE-TRIGGER).
        if let Some(t) = self.triggers.as_mut() { t.reset(); }
        if let Ok(p) = wts_save::profile::Profile::open(profile) {
            self.simple = p.cvar("g_fuel_simulation").and_then(|v| v.parse::<i32>().ok()).unwrap_or(0) == 0;
            self.rules.fatigue.fatigue_option = p.cvar("g_fatigue").and_then(|v| v.parse::<i32>().ok()).unwrap_or(1) != 0;
        }
        match saved_wear(profile, slot, &mut self.rules.damage) {
            Ok(saved) => {
                self.rank = saved.rank;
                if !resume { return; }
                self.resume_vehicle = true;
                damage.restore(&self.rules.damage, active_job);
                self.rules.fatigue.fatigue = saved.driving;
                self.rules.fatigue.drive = saved.break_timer;
                let fuel = saved.fuel;
                if let Some(f) = fuel {
                    self.rules.fuel = fuel::Fuel::new(self.rules.fuel.defs.clone(), f);
                    self.start_liters = self.rules.fuel.liters();
                }
                let v = self.rules.view();
                println!("rules: save damage truck {:.1} %, trailer {:.1} %, cargo {:.1} %, fuel {:.1} l", v.truck_damage * 100.0, v.trailer_damage * 100.0, v.cargo_damage * 100.0, v.fuel_liters);
                self.feed();
            }
            Err(e) if e.is::<SaveAbsent>() => {} // a new profile has no save yet: nothing to read, defaults stay
            Err(e) => println!("rules: the save's damage was not read: {e}"),
        }
    }

    /// The numbers the stock HUD draws (hud_stock.rs).
    fn feed(&self) {
        let v = self.rules.view();
        if v.tank_liters > 0.0 {
            let x = v.fuel_liters / v.tank_liters;
            crate::hud_stock::feed::fuel(x, crate::hud_stock::fuel_warning(x, v.tank_liters, 0.0, 0.0));
        }

        let max = self.rules.defs.economy.maximum_driving_time;
        if max > 0.0 {
            crate::hud_stock::feed::fatigue(v.fatigue_minutes as f32 / max, v.minutes_until_break as i32);
        }
    }

    /// Once a frame while the truck is simulated.
    pub fn frame(&mut self, graph: &Graph, s: &TruckState, dt: f32, lights: bool, night: bool, engine_on: bool, coupled: bool) -> f32 {
        let (on_item, in_city) = self.under.step(graph, s.position, dt);
        // R5F-6: held = parking brake. Not wired yet: screen_open and multiplayer (no source here).
        let scale = self.scale.update(&wts_rules::fatigue::ScaleSituation { held: s.flags & 2 != 0, speed_mps: s.speed, on_item, slow_item: in_city, multiplayer: false, screen_open: false });
        SCALE.store(scale.to_bits(), Relaxed);
        // enforcement.md 3.2: L each frame from the lane under the truck (rules-complete.md b.8, CHK-FINE-02 reader 2026-12-12).
        let speed_limit_mps = self.limit.as_mut().map_or(0.0, |t| t.frame(graph, s.position));
        crate::hud_stock::feed::limit(speed_limit_mps);
        let over = self.rules.offences.resolved_overspeed(s.speed, speed_limit_mps);
        let reported = self.triggers.as_mut().map_or_else(Default::default, |t| t.frame(s.position, s.speed, over)); // map camera (rules-complete.md b.9)
        if let Some(f) = self.triggers.as_ref().and_then(|t| t.fired) {
            println!("map trigger: offence {} fired by item {:#x} at x {:.1} z {:.1} speed {:.2} m/s", f.offence, f.uid, s.position[0], s.position[2], s.speed); // triggers exist only with diagnostics
        }
        let input = RulesInput {
            dt,
            reported,
            speed_limit_mps,
            time_scale: scale,
            speed_mps: s.speed,
            rpm: s.rpm,
            gross_torque_nm: f32::from_bits(TORQUE.load(Relaxed)),
            engine_running: engine_on,
            low_beams_on: lights,
            lights_required: night,
            ..Default::default()
        };
        self.physical_m += f64::from(dt * s.speed.abs());
        self.events.clear();
        if self.simple { link_rate(&mut self.rules.fuel, &mut self.previous_link, coupled, self.rank); }
        // The live damage hook owns contacts and distance wear in both modes.
        self.rules.fuel.step(&input, &mut self.events);
        self.rules.fatigue.step(&input, &mut self.events);
        if self.diagnostics {
            self.rules.offences.break_overdue = self.rules.fatigue.break_due;
            self.rules.offences.step(&self.rules.defs, &input, &mut self.events);
        }
        USED_L.store((self.start_liters - self.rules.view().fuel_liters).max(0.0).to_bits(), Relaxed);
        for e in &self.events {
            if self.diagnostics { println!("rules: {e:?}"); }
            if let RulesEvent::Offence { kind, amount, overspeed_mps, .. } = e {
                self.log.add(u64::from(crate::fly::play::econ_hook::minute()), kind.index(), *amount); // rules-complete.md FINE-13
                crate::hud_toll::show_fine(kind.index(), *overspeed_mps, *amount); // tolls-enforcement-complete.md 3.3a
                let p = self.fines.pay(u64::from(crate::fly::play::econ_hook::minute()), *kind, *amount); // tolls-enforcement-complete M1, M4
                crate::fly::play::econ_hook::book_fine(*kind, *amount); // tolls-enforcement-complete M1: the bank balance falls
                println!("rules: fine booked: balance {} job fines {} (transaction record {}, bus penalty {})", self.fines.balance, self.fines.job_fines, p.transaction_record, p.bus_penalty);
            }
            self.told += 1;
        }
        self.feed();
        scale
    }

    /// A newly assigned company truck must not write its tank into the previous vehicle.
    pub fn capture(&self, mut state: crate::save::SaveState) -> crate::save::SaveState {
        if self.resume_vehicle {
            let f = &self.rules.fuel;
            let rest = &self.rules.fatigue;
            state.drive_sample = Some(crate::save::DriveSample { litres: f.liters(), tank: f.defs.tank_liters, driving: rest.fatigue, break_timer: rest.drive });
        }
        state
    }

    pub fn report(&self, truck_damage: f32) {
        let (v, f) = (self.rules.view(), &self.rules.fuel);
        println!(
            "rules: {:.3} km driven ({:.2} game km), fuel {:.2}/{:.0} l, used {:.3} l, average {} l/100 game km, truck damage {:.5}, minutes until break {}, {} events",
            self.physical_m / 1000.0,
            f.trip_m / 1000.0,
            v.fuel_liters,
            v.tank_liters,
            self.start_liters - v.fuel_liters,
            f.average_l_per_100km().map_or("-".into(), |a| format!("{a:.1}")),
            truck_damage,
            v.minutes_until_break,
            self.told
        );
    }
}

/// The slot has no `game.sii` yet (a new profile before its first autosave).
#[derive(Debug)]
struct SaveAbsent;
impl std::fmt::Display for SaveAbsent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("no save yet")
    }
}
impl std::error::Error for SaveAbsent {}

#[derive(Debug)]
struct SavedDrive { fuel: Option<f32>, rank: usize, driving: u32, break_timer: u32 }
fn saved_wear(profile: &std::path::Path, slot: &str, d: &mut wts_rules::damage::DamageState) -> anyhow::Result<SavedDrive> {
    use wts_save::bsii::Value;
    if !profile.join("save").join(slot).join("game.sii").is_file() {
        return Err(SaveAbsent.into());
    }
    let profile = wts_save::profile::Profile::open(profile).map_err(|e| anyhow::anyhow!("{e}"))?;
    let g = profile.load_game(slot).map_err(|e| anyhow::anyhow!("{e}"))?;
    let player = g.first("player").map_err(|e| anyhow::anyhow!("{e}"))?;
    // Newer saves keep the driven pair in `player_vehicles`, older ones on the player.
    let linked = |block: usize, field: &'static str| g.id(block, field).ok().flatten().and_then(|id| g.block_of(&id).ok());
    let (truck, trailer) = match linked(player, "assigned_vehicles") {
        Some(v) => (linked(v, "vehicle"), linked(v, "trailer")),
        None => (linked(player, "assigned_truck"), linked(player, "assigned_trailer")),
    };
    // Text saves spell an integral float as an integer.
    let one = |v: &Value| match v {
        Value::F32(b) => f32::from_bits(*b),
        Value::U32(x) => *x as f32,
        Value::I32(x) => *x as f32,
        _ => 0.0,
    };
    let num = |b: usize, field: &'static str| g.get(b, field).map_or(0.0, one);
    let mean = |b: usize, field: &'static str| match g.get(b, field) {
        Ok(Value::F32Arr(a)) if !a.is_empty() => a.iter().map(|x| f32::from_bits(*x)).sum::<f32>() / a.len() as f32,
        // A text save spells an integral float as an integer.
        Ok(Value::U32Arr(a)) if !a.is_empty() => a.iter().map(|x| *x as f32).sum::<f32>() / a.len() as f32,
        Ok(Value::I32Arr(a)) if !a.is_empty() => a.iter().map(|x| *x as f32).sum::<f32>() / a.len() as f32,
        _ => 0.0,
    };
    let mut fuel = None;
    if let Some(t) = truck {
        use wts_rules::damage::{CABIN, CHASSIS, ENGINE, TRANSMISSION, WHEELS};
        for (n, wear, unfixable) in [(CABIN, "cabin_wear", "cabin_wear_unfixable"), (CHASSIS, "chassis_wear", "chassis_wear_unfixable"), (ENGINE, "engine_wear", "engine_wear_unfixable"), (TRANSMISSION, "transmission_wear", "transmission_wear_unfixable")] {
            d.truck[n] = num(t, wear);
            d.truck_unfixable[n] = num(t, unfixable);
        }
        d.truck[WHEELS] = mean(t, "wheels_wear");
        d.truck_unfixable[WHEELS] = mean(t, "wheels_wear_unfixable");
        d.odometer_km = f64::from(num(t, "integrity_odometer")) + f64::from(num(t, "integrity_odometer_float_part"));
        fuel = g.get(t, "fuel_relative").ok().map(one);
    }
    if let Some(t) = trailer {
        use wts_rules::damage::{T_BODY, T_CHASSIS, T_WHEELS};
        // The first trailer of the chain; stock shows the mean over a longer chain.
        d.trailer[T_BODY] = num(t, "trailer_body_wear");
        d.trailer_unfixable[T_BODY] = num(t, "trailer_body_wear_unfixable");
        d.trailer[T_CHASSIS] = num(t, "chassis_wear");
        d.trailer_unfixable[T_CHASSIS] = num(t, "chassis_wear_unfixable");
        d.trailer[T_WHEELS] = mean(t, "wheels_wear");
        d.trailer_unfixable[T_WHEELS] = mean(t, "wheels_wear_unfixable");
        d.cargo = num(t, "cargo_damage");
        // rules.md 3.1: the trailer has its own integrity odometer (g_t = 1 + 1e-6 km).
        d.trailer_odometer_km = f64::from(num(t, "integrity_odometer")) + f64::from(num(t, "integrity_odometer_float_part"));
    }
    let rank = g.first("economy").map_or(0, |e| num(e, "mechanical") as usize);
    Ok(SavedDrive { fuel, rank, driving: num(player, "driving_time") as u32, break_timer: num(player, "time_since_mandatory_break") as u32 })
}

/// The stock fuel run of the behavior spec `rules.md` 1.9 (run 2), repeated in our drive on level ground:
/// same truck, trailer, load and pedal script (5 s idle, then full throttle), no steering.
/// It prints both sides and asserts nothing.
/// Needs the install: `cargo test --release -p wts-app stock_fuel_run -- --ignored --nocapture`.
#[cfg(test)]
mod absent_save {
    use super::*;

    /// A new profile has no `game.sii`: that is the quiet case, not a read fault.
    #[test]
    fn an_empty_profile_has_no_save_yet() {
        let dir = std::env::temp_dir().join(format!("ots-absent-save-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut d = wts_rules::damage::DamageState::default();
        let e = saved_wear(&dir, "autosave", &mut d).unwrap_err();
        let _ = std::fs::remove_dir_all(&dir);
        assert!(e.is::<SaveAbsent>(), "got: {e}");
    }

    /// An `ots` first save (text) with wear on the driven truck and trailer reloads with that damage.
    #[test]
    fn live_drive_restores_rank_fuel_break_counters_and_damage() {
        use wts_save::first::{self, CareerStart};
        use wts_save::game::Placement;
        let at = Placement { pos: [0.0; 3], rot: [1.0, 0.0, 0.0, 0.0] };
        let start = CareerStart { hq_city: "bakersfield".into(), money: 1500, locked_screens: vec![], game_time: 600, truck: "kenworth.w900".into(), truck_at: at, trailer: Some(("scs.flatbed.single_53_4.flatbed".into(), at, true)), job: None, face: 10, garages: vec![], driver_pool: vec![], used: None, relations: [0; 20] };
        let mut text = first::game_text(&start);
        text = text.replacen(" assigned_vehicles_mode: truck\n", " assigned_vehicles_mode: truck\n driving_time: 8\n time_since_mandatory_break: 6\n", 1);
        text = text.replacen(" mechanical: 0\n", " mechanical: 4\n", 1);
        let truck_wear = " cabin_wear: 0.25\n chassis_wear: 0.125\n engine_wear: 0.5\n transmission_wear: 0.0625\n cabin_wear_unfixable: 0.03125\n engine_wear_unfixable: 0.015625\n wheels_wear: 2\n wheels_wear[0]: 0.25\n wheels_wear[1]: 0.75\n integrity_odometer: 120\n";
        assert!(text.contains(" fuel_relative: 1\n") && text.contains(" cargo_damage: 0\n"));
        text = text.replacen(" fuel_relative: 1\n", &format!(" fuel_relative: 0.75\n{truck_wear}"), 1);
        text = text.replacen(" integrity_odometer: 0\n", "", 1);
        text = text.replacen(" cargo_damage: 0\n", " cargo_damage: 0.0625\n trailer_body_wear: 0.125\n", 1);
        // Integral values come back as integers from a text save: wheels at 1 must read 1, not 0.
        text = text.replacen(" integrity_odometer: 0\n", " integrity_odometer: 300\n wheels_wear: 2\n wheels_wear[0]: 1\n wheels_wear[1]: 1\n", 1);
        let dir = std::env::temp_dir().join(format!("ots-saved-damage-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("save/1")).unwrap();
        std::fs::write(dir.join("profile.sii"), "SiiNunit\r\n{\r\nuser_profile : _nameless.1 {\r\n brand: kenworth\r\n map_path: \"/map/usa.mbd\"\r\n company_name: \"Co\"\r\n cached_experience: 0\r\n cached_distance: 0\r\n profile_name: \"T\"\r\n}\r\n\r\n}\r\n").unwrap();
        std::fs::write(dir.join("save/1/info.sii"), first::info_text()).unwrap();
        let doc = wts_save::from_text::to_document(&text).expect("text save parses");
        let mut game = wts_save::game::GameSave::from_text(doc);
        crate::save::DriveSample { litres: 150.0, tank: 400.0, driving: 21, break_timer: 19 }.apply(&mut game).unwrap();
        let prof = wts_save::profile::Profile::open(&dir).unwrap();
        prof.write_game("autosave", "1", &game, "Autosave", 1).unwrap();
        let mut d = wts_rules::damage::DamageState::default();
        let fuel = saved_wear(&dir, "autosave", &mut d);
        let _ = std::fs::remove_dir_all(&dir);
        let saved = fuel.expect("the written save reads");
        assert_eq!(saved.fuel, Some(0.375));
        assert_eq!((saved.rank, saved.driving, saved.break_timer), (4, 21, 19));
        use wts_rules::damage::{CABIN, CHASSIS, ENGINE, TRANSMISSION, T_BODY, WHEELS};
        assert_eq!([d.truck[CABIN], d.truck[CHASSIS], d.truck[ENGINE], d.truck[TRANSMISSION], d.truck[WHEELS]], [0.25, 0.125, 0.5, 0.0625, 0.5]);
        assert_eq!((d.truck_unfixable[CABIN], d.truck_unfixable[ENGINE]), (0.03125, 0.015625));
        assert_eq!(d.odometer_km, 120.0);
        assert_eq!((d.cargo, d.trailer[T_BODY]), (0.0625, 0.125));
        assert_eq!((d.trailer[wts_rules::damage::T_WHEELS], d.trailer_odometer_km), (1.0, 300.0));
    }
}

#[cfg(test)]
mod stock_fuel {
    use std::sync::Arc;

    use wts_drive::collision::{CollisionView, SectorCollision};
    use wts_drive::{TICK_HZ, TrailerChoice, TrailerSpec, Truck, TruckChoice, TruckSpec, Tuning};
    use wts_formats::vfs::Vfs;
    use wts_rules::fuel::{Fuel, FuelDefs, time_scale};
    use wts_rules::RulesInput;

    #[test]
    #[ignore = "reads the player's install"]
    fn stock_fuel_run() -> anyhow::Result<()> {
        let game = std::env::var("WTS_GAME").unwrap_or_else(|_| "F:/Steam/steamapps/common/American Truck Simulator".into());
        let vfs = Vfs::open(std::path::Path::new(&game))?;
        let spec = TruckSpec::load(&vfs, &TruckChoice { truck: "westernstar.57x", chassis: Some("6x4_long"), engine: Some("dd16_600"), transmission: Some("dt12_oa") })?;
        let trailer = TrailerSpec::load(&vfs, &TrailerChoice {
            chassis: "def/vehicle/trailer/scs_flatbed/flatbed53_4ax.sii",
            definition: "def/vehicle/trailer_defs/scs.flatbed.single_53_4.flatbed.sii",
            tire: None,
            body: "def/vehicle/trailer/scs_flatbed/accessory/body_53_oversize.sii",
        })?;
        let mut defs = FuelDefs::load(&vfs, &spec.truck, &spec.engine.name, &spec.chassis);
        defs.tank_liters = 908.5;
        println!("{defs:?}");
        let v = [[0.0, 0.0, 0.0], [4000.0, 0.0, 0.0], [4000.0, 0.0, 4000.0], [0.0, 0.0, 4000.0]];
        let ground = SectorCollision::from_triangles(wts_stream::SectorId::new(0, 0), [0.0; 3], &v, &[[0, 2, 1], [0, 3, 2]]);
        let view = CollisionView::of(&[Arc::new(ground)]);
        let mut truck = Truck::new(spec.clone(), Tuning::default(), [500.0, 0.02, 2000.0], [1.0, 0.0]);
        truck.attach_trailer(trailer, 19958.0);
        let mut state = wts_drive::TruckState::default();
        for _ in 0..5 * TICK_HZ {
            state = truck.tick(Default::default(), &view);
        }
        let mut fuel = Fuel::new(defs, 1.0);
        let dt = 1.0 / TICK_HZ as f32;
        let (full, start) = (908.5, state.position[0]);
        // Stock route (spec 1.9 item table): x 22143 at 0.7 s. The item under the truck is looked up every 0.1 s;
        // its node 0 flag bit 25 gives time scale 3 (only the prefab 22354.5..22413.6 has it on this route).
        const ROUTE_ITEMS: [(f64, f64, u32); 5] = [(22113.1, 22354.5, 0x041a1a05), (22354.5, 22413.6, 0x071a1a05), (22413.6, 22510.3, 0x041a1a01), (22510.3, 22609.7, 0x041a1a05), (22609.7, 22822.4, 0x041a1a01)];
        let mut in_city = false;
        let mut look_acc = 0.1_f32;
        let mut x_at_07 = start;
        // Seconds after full throttle, as the spec's run 2 counts them.
        let tick = |t: f32| ((5.0 + t) * TICK_HZ as f32).round() as u32;
        let mut marks = Vec::new();
        let mut gear = 0;
        let mut second = (0.0, 0.0);
        for step in 0..(45 * TICK_HZ) as u32 {
            let t = step as f32 * dt - 5.0;
            let c = wts_input::Controls { throttle: if t < 0.0 { 0.0 } else { 1.0 }, gear_up: state.gear == 0 && step % 30 == 0, ..Default::default() };
            state = truck.tick(c, &view);
            let torque = truck.gross_engine_torque();
            if step == tick(0.7) {
                x_at_07 = state.position[0];
            }
            let route_x = 22143.0 + (state.position[0] - x_at_07);
            look_acc += dt;
            if look_acc >= 0.1 {
                look_acc -= 0.1;
                in_city = step >= tick(0.7) && ROUTE_ITEMS.iter().any(|&(a, b, f)| (a..b).contains(&(route_x as f64)) && f & (1 << 25) != 0);
            }
            let input = RulesInput { dt, time_scale: time_scale(state.speed, in_city, true), speed_mps: state.speed, rpm: state.rpm, gross_torque_nm: torque, engine_running: truck.engine_running(), ..Default::default() };
            fuel.step(&input, &mut Vec::new());
            if state.gear != gear {
                println!("t {t:5.1}  gear {gear} -> {}  {:5.2} m/s  rpm {:5.0}  {:.3} l", state.gear, state.speed, state.rpm, full - fuel.liters());
                gear = state.gear;
            }
            if t >= 0.0 && step % TICK_HZ as u32 == 0 {
                let (used, x) = (full - fuel.liters(), state.position[0]);
                println!("s {t:4.0}  gear {:2}  rpm {:5.0}  T_g {torque:5.0}  {:5.2} m/s  {:.3} l/s  {:5.1} m/s mean", state.gear, state.rpm, state.speed, used - second.0, x - second.1);
                second = (used, x);
            }
            if step == tick(0.0) || step == tick(0.7) || step == tick(32.4) || step == tick(39.4) {
                marks.push((full - fuel.liters(), fuel.trip_m / 1000.0, state.position[0] - start, state.speed));
            }
        }
        let (idle, a, b, c) = (marks[0], marks[1], marks[2], marks[3]);
        println!("32.4 to 39.4 s: {:.3} l (stock about 1.8), {:.1} model m (stock about 143); 0 to 39.4 s: {:.3} l (stock 7.763)", c.0 - b.0, c.2 - b.2, c.0 - idle.0);
        let liters = b.0 - a.0;
        println!("idle, 5 s: {:.4} l (stock about 0.010)", idle.0);
        println!("0.7 to 32.4 s: {liters:.3} l (stock 5.912, {:+.1} %), {:.1} model m (stock 373.7), {:.2} m/s at 32.4 s (stock 19.25), {:.3} game km (stock 6.07)", (liters / 5.912 - 1.0) * 100.0, b.2 - a.2, b.3, b.1 - a.1);
        Ok(())
    }
}
