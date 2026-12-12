//! The first `game.sii` and `info.sii` of a new career, in stock's unit and field names
//! (`save-format.md` 1.5, 4.3, 4.4, 8.1, 9.3). Written as text, which the game reads.
//!
//! It holds what `ots` reads back and writes into: economy, bank, player, the driven record with
//! truck, trailer and job, the HQ garage, the logs. The market (company offers, drivers, events)
//! is not in it, so whether stock itself loads this save is unchecked.

use crate::game::{Error, GameSave, Placement};
use crate::text::quote_str;

/// The first job, taken with a company truck and trailer (`first-job.md` 2.2-2.3).
#[derive(Clone, Debug, PartialEq)]
pub struct FirstJob {
    /// Cargo name without `cargo.`.
    pub cargo: String,
    /// (company, city).
    pub source: (String, String),
    pub target: (String, String),
    pub cargo_kg: f32,
    pub planned_km: u32,
    /// Where the trailer is left.
    pub target_at: [f64; 3],
}

/// The garage units of a save, in the install's fixed order (firstjob-complete C 2.5, measured, 124 entries, the
/// same for every HQ and seed).
pub const GARAGE_ORDER: [&str; 124] = [
    "shreveport", "las_cruces", "lufkin", "cheyenne", "little_rock", "portland", "abilene", "texarkana", "san_antonio", "wichita", "reno", "san_diego",
    "steamboat_sp", "st_george", "cape_girarde", "seattle", "tucson", "elko", "jefferson_ci", "yuma", "chicago", "alexandria", "miles_city", "montrose",
    "odessa", "woodward", "pierre", "el_dorado", "sioux_city", "farmington", "kalispell", "new_orleans", "marion", "jackson", "kansas_ci_mo", "mobridge",
    "boise", "twin_falls", "rapid_city", "san_francisc", "fort_stockto", "oklahoma_cit", "ontario", "austin", "watertown", "salmon", "champaign",
    "baton_rouge", "denver", "sterling", "springfield", "omaha", "evanston", "price", "sacramento", "st_louis", "springfie_il", "alamosa", "tulsa",
    "el_paso", "scottsbluff", "kennewick", "spokane", "mcalester", "bend", "missoula", "mcallen", "grand_island", "los_angeles", "albuquerque",
    "santa_fe", "hays", "kirksville", "des_moines", "topeka", "dallas", "amarillo", "lamar", "fresno", "roswell", "colorado_spr", "moab", "north_platte",
    "flagstaff", "sioux_falls", "fayetteville", "fort_collins", "beaumont", "monroe", "phoenix", "gillette", "garden_city", "billings", "lake_charles",
    "mason_city", "corpus_chris", "laredo", "casper", "carson_city", "helena", "lawton", "wenatchee", "vernal", "peoria", "pine_bluff", "great_falls",
    "lincoln", "bakersfield", "eugene", "houston", "salem", "council_bluf", "salina_ks", "las_vegas", "fort_smith", "redding", "iowa_city", "olympia",
    "idaho_falls", "medford", "jonesboro", "coeur_dalene", "del_rio", "salt_lake",
];

/// One AI driver of the new-career pool (C 2.6): `driver.<index>`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AiDriver {
    pub index: u32,
    pub xp: u32,
    /// `[adr (class bitmask), long_dist, heavy, fragile, urgent, mechanical]`.
    pub skills: [u32; 6],
}

/// What a new career starts from.

#[derive(Clone, Debug, PartialEq)]
pub struct CareerStart {
    pub hq_city: String,
    /// `bank.money_account` of the install's initial save.
    pub money: i64,
    /// `economy.screen_access_list` (the locked screens) of the install's initial save.
    pub locked_screens: Vec<String>,
    pub game_time: u32,
    /// Truck definition name (`kenworth.w900`).
    pub truck: String,
    pub truck_at: Placement,
    /// Trailer definition name without `trailer_def.`, pose, coupled.
    pub trailer: Option<(String, Placement, bool)>,
    pub job: Option<FirstJob>,
    /// The profile's `face` (0 for `empty`): the player driver unit is `driver.<face>` (firstjob-complete C 2.5 step 4).
    pub face: u32,
    /// The garage units in file order; empty means only the HQ garage (older callers).
    pub garages: Vec<String>,
    /// The AI driver pool in pool order (XP highest first); empty for a save made from the play state.
    pub driver_pool: Vec<AiDriver>,
    /// The used-truck stock built at Truck Preference Yes (C 2.8); `None` before it (the first-load save holds 0 offers, next time 0).
    pub used: Option<UsedStock>,
    /// `economy.relations[20]`: the profile's `cached_stats` (save-format.md 13.1 load rule); zeros for a profile made by hand.
    pub relations: [u8; 20],
}

/// One offer of `used_vehicle_assortment` (truck-dealer.md 2.5, firstjob-complete C 2.8): the `vehicle` unit first, then its accessories.
#[derive(Clone, Debug, PartialEq)]
pub struct UsedOffer {
    pub truck: Vec<crate::game::TextUnit>,
    pub price: u64,
    pub expiration: u64,
}

/// `economy.used_vehicle_assortment`: the offers and `next_generation_game_time`.
#[derive(Clone, Debug, PartialEq)]
pub struct UsedStock {
    pub next_generation: u64,
    pub offers: Vec<UsedOffer>,
}

/// A text unit as SII text (raw values, arrays as `key: n` then `key[i]: v`).
pub(crate) fn text_unit(u: &crate::game::TextUnit, name: &str) -> String {
    let mut body = String::new();
    for (k, v, arr) in &u.fields {
        if *arr {
            body.push_str(&array(k, v));
        } else {
            body.push_str(&format!(" {k}: {}\n", v.first().map_or("", |s| s.as_str())));
        }
    }
    unit(&u.kind, name, &body)
}

fn place(p: &Placement) -> String {
    let f = |v: f64| (v as f32).to_string();
    format!("({}, {}, {}) ({}; {}, {}, {})", f(p.pos[0]), f(p.pos[1]), f(p.pos[2]), p.rot[0], p.rot[1], p.rot[2], p.rot[3])
}

fn array(key: &str, items: &[String]) -> String {
    let mut s = format!(" {key}: {}\n", items.len());
    for (i, v) in items.iter().enumerate() {
        s.push_str(&format!(" {key}[{i}]: {v}\n"));
    }
    s
}

/// The empty `job_info` of an AI driver (C 2.6, measured).
const JOB_INFO_BODY: &str = " cargo: null
 source_company: null
 target_company: null
 cargo_model_index: 0
 is_articulated: false
 is_cargo_market_job: false
 start_time: 0
 planned_distance_km: 0
 ferry_time: 0
 ferry_price: 0
 urgency: nil
 special: null
 car: null
 units_count: 0
 fill_ratio: 1
";

fn profit_log(name: &str, history_age: u32) -> String {
    unit("profit_log", name, &format!(" stats_data: 0
 acc_distance_free: 0
 acc_distance_on_job: 0
 history_age: {history_age}
"))
}

fn unit(kind: &str, name: &str, body: &str) -> String {
    format!("{kind} : {name} {{\n{body}}}\n\n")
}

/// A `player_vehicles` record.
fn record(name: &str, vehicle: &str, trailer: &str, at: &Placement, trailer_at: Option<&Placement>, coupled: bool) -> String {
    let poses: Vec<String> = trailer_at.map(place).into_iter().collect();
    let body = format!(
        " vehicle: {vehicle}\n trailer: {trailer}\n stored_vehicle_placement: {}\n{} stored_trailer_attached: {coupled}\n",
        place(at),
        array("stored_trailer_placements", &poses)
    );
    unit("player_vehicles", name, &body)
}

/// The text of the first `game.sii`.
pub fn game_text(s: &CareerStart) -> String {
    game_text_with_truck(s, &[])
}

/// The text of the first `game.sii` with the driven truck's own units (the `vehicle` first, then every accessory in
/// order, as the take builds them from the Truck Preference file). Empty: a lone `data.sii` accessory of `s.truck`.
pub fn game_text_with_truck(s: &CareerStart, parts: &[crate::game::TextUnit]) -> String {
    game_text_with_units(s, parts, &[])
}

/// [`game_text_with_truck`] and the coupled trailer's own units (the `trailer` first, then its chain members, accessories and load).
pub fn game_text_with_units(s: &CareerStart, parts: &[crate::game::TextUnit], trailer_parts: &[crate::game::TextUnit]) -> String {
    // Nameless ids: any value unique in the file loads (save-format.md 8.1).
    let id = |n: u32| format!("_nameless.100.{n:04x}");
    let (econ, bank, player, progress, events) = (id(1), id(2), id(3), id(4), id(5));
    let (mail, police, log, used, driven) = (id(6), id(7), id(8), id(9), id(10));
    let (own, truck, truck_data, trailer, job) = (id(11), id(12), id(13), id(14), id(15));
    let driver_log = id(17);
    let registry = id(18);
    let hq = &s.hq_city;
    let company = |(c, city): &(String, String)| format!("company.volatile.{c}.{city}");
    let mut companies: Vec<String> = Vec::new();
    if let Some(j) = &s.job {
        companies.push(company(&j.source));
        if j.target != j.source {
            companies.push(company(&j.target));
        }
    }
    let zeros = |n: usize| vec!["0".to_string(); n];
    let mut t = String::from("SiiNunit\n{\n");

    let mut e = format!(
        " bank: {bank}\n player: {player}\n game_progress: {progress}\n event_queue: {events}\n mail_ctrl: {mail}\n police_ctrl: {police}\n delivery_log: {log}\n registry: {registry}\n used_vehicle_assortment: {used}\n"
    );
    e.push_str(&array("companies", &companies));
    let mut garage_names: Vec<&str> = s.garages.iter().map(String::as_str).collect();
    // A city outside the table (a test HQ) still gets its owned garage.
    if !hq.is_empty() && !garage_names.contains(&hq.as_str()) {
        garage_names.push(hq);
    }
    e.push_str(&array("garages", &garage_names.iter().map(|c| format!("garage.{c}")).collect::<Vec<_>>()));

    e.push_str(&format!(" game_time: {}\n experience_points: 0\n adr: 0\n long_dist: 0\n heavy: 0\n fragile: 0\n urgent: 0\n mechanical: 0\n new_game: false\n", s.game_time));
    let visited: Vec<String> = (!hq.is_empty()).then(|| hq.clone()).into_iter().collect();
    e.push_str(&array("visited_cities", &visited));
    e.push_str(&array("visited_cities_count", &visited.iter().map(|_| "1".to_string()).collect::<Vec<_>>()));
    e.push_str(&format!(" last_visited_city: {}\n", if hq.is_empty() { "\"\"" } else { hq.as_str() }));
    e.push_str(&array("driver_pool", &s.driver_pool.iter().map(|d| format!("driver.{}", d.index)).collect::<Vec<_>>()));
    e.push_str(" drivers_offer: 0\n");

    e.push_str(&array("screen_access_list", &s.locked_screens.iter().map(|l| quote_str(l)).collect::<Vec<_>>()));
    e.push_str(" stored_camera_mode: 2\n");
    for f in ["total_distances_by_mode", "total_game_times_by_mode", "total_real_times_by_mode"] {
        e.push_str(&array(f, &zeros(3)));
    }
    e.push_str(&array("relations", &s.relations.iter().map(|b| b.to_string()).collect::<Vec<_>>()));
    t.push_str(&unit("economy", &econ, &e));
    t.push_str(&unit("bank", &bank, &format!(" money_account: {}\n", s.money)));

    let driver = format!("driver.{}", s.face);
    let current = if s.job.is_some() { job.as_str() } else { "null" };
    let has_truck = !s.truck.is_empty();
    let hq_value = if hq.is_empty() { "\"\"".to_string() } else { hq.clone() };
    let assigned = if has_truck { driven.as_str() } else { "null" };
    let mut p = format!(" hq_city: {hq_value}\n flags: 0\n assigned_vehicles: {assigned}\n assigned_vehicles_mode: truck\n");

    p.push_str(&array("my_vehicles", std::slice::from_ref(&own)));
    p.push_str(" trucks: 0\n truck_profit_logs: 0\n trailers: 0\n");
    // C 2.5 step 5: the player gets the driver appended, with 0 in each of its three timer arrays.
    let own_driver: Vec<String> = (!hq.is_empty()).then(|| driver.clone()).into_iter().collect();
    let zero_each: Vec<String> = own_driver.iter().map(|_| "0".to_string()).collect();
    p.push_str(&array("drivers", &own_driver));
    for f in ["driver_flags", "driver_readiness_timer", "driver_undrivable_truck_timers"] {
        p.push_str(&array(f, &zero_each));
    }

    p.push_str(&format!(" current_job: {current}\n selected_job: null\n free_roam_distance: 0\n"));
    t.push_str(&unit("player", &player, &p));

    let trailer_ref = if s.trailer.is_some() { trailer.as_str() } else { "null" };
    let (trailer_at, coupled) = s.trailer.as_ref().map_or((None, false), |(_, at, c)| (Some(at), *c));
    if has_truck {
        t.push_str(&record(&driven, &truck, trailer_ref, &s.truck_at, trailer_at, coupled));
    }

    t.push_str(&record(&own, "null", "null", &s.truck_at, None, false));
    if has_truck && !parts.is_empty() {
        push_renamed(&mut t, parts, &truck, "101");
    } else if has_truck {
        t.push_str(&unit(
            "vehicle",
            &truck,
            &format!(" fuel_relative: 1\n odometer: 0\n odometer_float_part: 0\n integrity_odometer: 0\n integrity_odometer_float_part: 0\n{}", array("accessories", std::slice::from_ref(&truck_data))),
        ));
        t.push_str(&unit("vehicle_accessory", &truck_data, &format!(" data_path: {}\n refund: 0\n", quote_str(&format!("/def/vehicle/truck/{}/data.sii", s.truck)))));
    }

    if s.trailer.is_some() && !trailer_parts.is_empty() {
        push_renamed(&mut t, trailer_parts, &trailer, "102");
    } else if let Some((def, ..)) = &s.trailer {
        let kg = s.job.as_ref().map_or(0.0, |j| j.cargo_kg);
        let body = format!(
            " trailer_definition: trailer_def.{def}\n cargo_mass: {kg}\n cargo_damage: 0\n slave_trailer: null\n odometer: 0\n odometer_float_part: 0\n integrity_odometer: 0\n integrity_odometer_float_part: 0\n accessories: 0\n"
        );
        t.push_str(&unit("trailer", &trailer, &body));
    }
    if let Some(j) = &s.job {
        let spot = place(&Placement { pos: j.target_at, rot: [1.0, 0.0, 0.0, 0.0] });
        // The deadline is ours (a day): `ots` jobs have none yet.
        let body = format!(
            " company_truck: {truck}\n company_trailer: {trailer_ref}\n target_placement: {spot}\n target_placement_medium: (0, 1e20, 0) (1; 0, 0, 0)\n target_placement_hard: (0, 1e20, 0) (1; 0, 0, 0)\n target_placement_rigid: (0, 1e20, 0) (1; 0, 0, 0)\n source_placement: (0, 0, 0) (1; 0, 0, 0)\n selected_target: nil\n time_lower_limit: {}\n time_upper_limit: {}\n job_distance: 0\n fuel_consumed: 0\n last_reported_fuel: 0\n total_fines: 0\n is_trailer_loaded: true\n online_job_id: nil\n autoload_used: true\n cargo: cargo.{}\n source_company: {}\n target_company: {}\n cargo_model_index: 0\n is_articulated: true\n is_cargo_market_job: false\n start_time: {}\n planned_distance_km: {}\n ferry_time: 0\n ferry_price: 0\n urgency: 0\n units_count: 1\n fill_ratio: 1\n",
            s.game_time.saturating_sub(61), // first-job.md 2.3: 539 at minute 600
            s.game_time + 1440,
            j.cargo,
            company(&j.source),
            company(&j.target),
            s.game_time,
            j.planned_km,
        );
        t.push_str(&unit("player_job", &job, &body));
    }
    for c in &companies {
        let short = c.split('.').nth(2).unwrap_or_default();
        t.push_str(&unit("company", c, &format!(" permanent_data: company.permanent.{short}\n delivered_trailer: null\n delivered_pos: 0\n job_offer: 0\n discovered: true\n")));
    }
    // C 2.5: field order vehicles, drivers, trailers, status, profit_log, productivity; the HQ garage is owned (status 6,
    // tiny: one vehicle slot, one driver slot), every other garage is status 0 with 0 in each array. Each garage is
    // followed by its own profit_log unit (history_age 14).
    for (i, c) in garage_names.iter().enumerate() {
        let log_id = id(0x1000 + i as u32);
        let body = if *c == hq.as_str() {
            format!("{}{} trailers: 0
 status: 6
 profit_log: {log_id}
 productivity: 0
", array("vehicles", &["null".to_string()]), array("drivers", std::slice::from_ref(&driver)))
        } else {
            format!(" vehicles: 0
 drivers: 0
 trailers: 0
 status: 0
 profit_log: {log_id}
 productivity: 0
")
        };
        t.push_str(&unit("garage", &format!("garage.{c}"), &body));
        t.push_str(&profit_log(&log_id, 14));
    }
    if !hq.is_empty() {
        t.push_str(&unit("driver_player", &driver, &format!(" profit_log: {driver_log}
")));
        t.push_str(&profit_log(&driver_log, 8));
    }
    // C 2.6: every driver_ai field in save order, then its job_info unit and its profit_log unit (history_age 8).
    for d in &s.driver_pool {
        let [adr, long_dist, heavy, fragile, urgent, mechanical] = d.skills;
        let (job_id, log_id) = (id(0x2000 + 2 * d.index), id(0x2001 + 2 * d.index));
        let body = format!(
            " adr: {adr}
 long_dist: {long_dist}
 heavy: {heavy}
 fragile: {fragile}
 urgent: {urgent}
 mechanical: {mechanical}
 hometown: \"\"
 current_city: \"\"
 state: 1
 on_duty_timer: 0
 extra_maintenance: 0
 driver_job: {job_id}
 experience_points: {}
 training_policy: 0
 adopted_truck: null
 assigned_truck: null
 assigned_truck_efficiency: 1
 assigned_truck_axle_count: 2
 assigned_truck_mass: 10000
 slot_truck_efficiency: 1
 slot_truck_axle_count: 2
 slot_truck_mass: 10000
 adopted_trailer: null
 assigned_trailer: null
 old_hometown: \"\"
 profit_log: {log_id}
",
            d.xp
        );
        t.push_str(&unit("driver_ai", &format!("driver.{}", d.index), &body));
        t.push_str(&unit("job_info", &job_id, JOB_INFO_BODY));
        t.push_str(&profit_log(&log_id, 8));
    }

    // firstjob-complete.md LR16-LR18: the registry's key 2 is the route kind, 0 at the economy setup of a new career (LR17), 1 with a
    // job route (LR18). Placed after the driver pool as stock writes it (save-format.md 4.1).
    let route_kind = i32::from(s.job.is_some());
    t.push_str(&unit("registry", &registry, &format!(" data: 1\n data[0]: {route_kind}\n valid: 1\n valid[0]: true\n keys: 1\n keys[0]: 2\n index: 1\n index[0]: 0\n")));
    t.push_str(&unit("delivery_log", &log, " version: 1\n entries: 0\n cached_jobs_count: 0\n"));
    t.push_str(&unit("economy_event_queue", &events, &String::new()));
    for (kind, name) in [("game_progress", &progress), ("mail_ctrl", &mail), ("police_ctrl", &police)] {
        t.push_str(&unit(kind, name, ""));
    }
    t.push_str(&used_text(&used, s.used.as_ref()));
    t.push_str("}\n");
    t
}


/// `used_vehicle_assortment`, then each `used_truck_offer` and, after them, the offers' vehicles with their accessories (save-format.md 4.1 order).
/// Without a stock: no offers and next time 0 (the first-load save, firstjob-complete C 2.8, measured).
fn used_text(id: &str, stock: Option<&UsedStock>) -> String {
    let Some(stock) = stock else { return unit("used_vehicle_assortment", id, " trucks: 0\n next_generation_game_time: 0\n") };
    let nameless = |n: u32| format!("_nameless.200.{n:04x}");
    let mut next = 0u32;
    let mut take = || {
        next += 1;
        nameless(next)
    };
    let offer_ids: Vec<String> = stock.offers.iter().map(|_| take()).collect();
    let mut body = array("trucks", &offer_ids);
    body.push_str(&format!(" next_generation_game_time: {}\n", stock.next_generation));
    let mut t = unit("used_vehicle_assortment", id, &body);
    let mut vehicles = String::new();
    for (offer, oid) in stock.offers.iter().zip(&offer_ids) {
        let vid = take();
        t.push_str(&unit("used_truck_offer", oid, &format!(" lefthand_traffic: false\n truck: {vid}\n price: {}\n expiration_game_time: {}\n", offer.price, offer.expiration)));
        // The def's unit names become fresh ids; every value that names one follows.
        let mut names: Vec<(String, String)> = Vec::new();
        for (i, u) in offer.truck.iter().enumerate() {
            names.push((u.name.clone(), if i == 0 { vid.clone() } else { take() }));
        }
        for (u, (_, new)) in offer.truck.iter().zip(&names) {
            let mut u = u.clone();
            for f in &mut u.fields {
                for v in &mut f.1 {
                    if let Some((_, n)) = names.iter().find(|(old, _)| old == v.trim()) {
                        *v = n.clone();
                    }
                }
            }
            vehicles.push_str(&text_unit(&u, new));
        }
    }
    t.push_str(&vehicles);
    t
}
/// Pushes a take's units: the first takes `first_id`, every other a fresh `_nameless.<prefix>.n`, and each value that names one follows.
fn push_renamed(t: &mut String, parts: &[crate::game::TextUnit], first_id: &str, prefix: &str) {
    let names: Vec<(String, String)> = parts.iter().enumerate().map(|(i, u)| (u.name.clone(), if i == 0 { first_id.to_string() } else { format!("_nameless.{prefix}.{i:04x}") })).collect();
    for (u, (_, new)) in parts.iter().zip(&names) {
        let mut u = u.clone();
        for f in &mut u.fields {
            for v in &mut f.1 {
                if let Some((_, n)) = names.iter().find(|(old, _)| old == v.trim()) {
                    *v = n.clone();
                }
            }
        }
        t.push_str(&text_unit(&u, new));
    }
}

/// The first save, ready for the writes `ots` makes.
pub fn game(s: &CareerStart) -> Result<GameSave, Error> {
    game_with_truck(s, &[])
}

/// [`game`] with the driven truck's own units ([`game_text_with_truck`]).
pub fn game_with_truck(s: &CareerStart, parts: &[crate::game::TextUnit]) -> Result<GameSave, Error> {
    game_with_units(s, parts, &[])
}

/// [`game`] with the truck's and the trailer's own units.
pub fn game_with_units(s: &CareerStart, parts: &[crate::game::TextUnit], trailer_parts: &[crate::game::TextUnit]) -> Result<GameSave, Error> {
    let doc = crate::from_text::to_document(&game_text_with_units(s, parts, trailer_parts)).map_err(|e| Error::Take(format!("first save: {e}")))?;
    Ok(GameSave::from_text(doc))
}

/// An `info.sii` for [`crate::profile::Profile::write_game`] to fill in (name, time, counts).
pub fn info_text() -> String {
    let body = " name: \"\"\n time: 0\n file_time: 0\n version: 105\n info_version: 1\n dependencies: 0\n info_players_experience: 0\n info_unlocked_recruitments: 0\n info_unlocked_dealers: 0\n info_visited_cities: 1\n info_money_account: 0\n info_explored_ratio: 0\n";
    format!("SiiNunit\n{{\n{}}}\n", unit("save_container", "_nameless.100.ffff", body))
}

/// `money_account` and the locked screens of the install's `def/initial_save/normal/` files.
pub fn initial_values(game_sii: &str, locked_screens_sui: &str) -> (Option<i64>, Vec<String>) {
    let value = |line: &str, key: &str| line.trim().strip_prefix(key)?.split_once(':').map(|(_, v)| v.trim().to_string());
    let money = game_sii.lines().find_map(|l| value(l, "money_account")?.parse().ok());
    let screens = locked_screens_sui.lines().filter_map(|l| value(l, "screen_access_list")).map(|v| v.trim_matches('"').to_string()).collect();
    (money, screens)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::game::Placement;

    /// save-format-complete (first-job truck): stock reads the truck's engine, transmission, chassis and cabin from the vehicle's
    /// accessory units; a save with only the `data.sii` accessory logs "Engine/Transmission/Chasis/Cabin accessory is missing".
    #[test]
    fn first_save_holds_every_accessory_unit_of_the_truck() {
        let at = Placement { pos: [0.0; 3], rot: [1.0, 0.0, 0.0, 0.0] };
        let start = CareerStart { hq_city: "bakersfield".into(), money: 1500, locked_screens: vec![], game_time: 600, truck: "kenworth.w900".into(), truck_at: at, trailer: None, job: None, face: 10, garages: vec![], driver_pool: vec![], used: None, relations: [0; 20] };
        let preset = "vehicle : .truck {\n fuel_relative: 1\n accessories[]: .data\n accessories[]: .engine\n accessories[]: .paint\n accessories[]: .wheel\n}\n\
vehicle_accessory : .data {\n data_path: \"/def/vehicle/truck/kenworth.w900/data.sii\"\n}\n\
vehicle_accessory : .engine {\n data_path: \"/def/vehicle/truck/kenworth.w900/engine/x.sii\"\n}\n\
vehicle_paint_job_accessory : .paint {\n base_color: (1, 0, 0)\n data_path: \"/def/vehicle/truck/kenworth.w900/paint_job/a.sii\"\n}\n\
vehicle_wheel_accessory : .wheel {\n offset: 0\n data_path: \"/def/vehicle/f_tire/1.sii\"\n}\n";
        let parts = crate::game::read_units(preset).unwrap();
        let lone = game(&start).unwrap();
        assert_eq!(lone.driven_truck_fuel().unwrap().unwrap().1.len(), 1, "before: the lone data.sii accessory");
        let full = game_with_truck(&start, &parts).unwrap();
        let (fuel, paths) = full.driven_truck_fuel().unwrap().unwrap();
        assert_eq!(fuel, 1.0);
        assert_eq!(paths, ["/def/vehicle/truck/kenworth.w900/data.sii", "/def/vehicle/truck/kenworth.w900/engine/x.sii", "/def/vehicle/truck/kenworth.w900/paint_job/a.sii", "/def/vehicle/f_tire/1.sii"]);
        let text = game_text_with_truck(&start, &parts);
        assert!(text.contains("vehicle_paint_job_accessory : ") && text.contains("vehicle_wheel_accessory : "));
        // The player's record still points at the vehicle unit, and the text reads back as the same truck.
        let back = crate::game::GameSave::from_text(crate::from_text::to_document(&text).unwrap());
        assert_eq!(back.driven_truck_fuel().unwrap().unwrap().1, paths);
        assert_eq!(back.summary().unwrap().truck_def.as_deref(), Some("/def/vehicle/truck/kenworth.w900/data.sii"));
    }

    /// firstjob-complete C 2.4: the first save holds flags 0; the career flow ORs its bits in (12 at Continue).
    #[test]
    fn first_save_flags_take_the_career_bits() {
        let at = Placement { pos: [0.0; 3], rot: [1.0, 0.0, 0.0, 0.0] };
        let start = CareerStart { hq_city: "bakersfield".into(), money: 1500, locked_screens: vec![], game_time: 600, truck: "kenworth.w900".into(), truck_at: at, trailer: None, job: None, face: 10, garages: vec![], driver_pool: vec![], used: None, relations: [0; 20] };
        let mut g = game(&start).unwrap();
        assert_eq!(g.player_flags(), Some(0));
        g.or_player_flags(4).unwrap();
        g.or_player_flags(8).unwrap();
        assert_eq!(g.player_flags(), Some(12));
        // C 2.5 step 4: the player driver is named from the face (M0 face 10 -> driver.10).
        let text = game_text(&start);
        assert!(text.contains("driver_player : driver.10 {") && !text.contains("driver.0"));
    }

    /// firstjob-complete LR16-LR18: a new career's registry holds key 2 = 0 and the economy points at it; a save with no job route
    /// writes 0 again, and a key the registry lacks is appended to all four arrays.
    #[test]
    fn registry_key_2_is_the_route_kind() {
        let at = Placement { pos: [0.0; 3], rot: [1.0, 0.0, 0.0, 0.0] };
        let start = CareerStart { hq_city: "bakersfield".into(), money: 1500, locked_screens: vec![], game_time: 600, truck: "kenworth.w900".into(), truck_at: at, trailer: None, job: None, face: 10, garages: vec![], driver_pool: vec![], used: None, relations: [0; 20] };
        let text = game_text(&start);
        assert!(text.contains(" registry: _nameless.100.0012\n"), "the economy points at the registry");
        let reg = unit_text(&text, "registry", "_nameless.100.0012");
        assert_eq!((value(reg, "data[0]"), value(reg, "keys[0]"), value(reg, "index[0]"), value(reg, "valid[0]")), ("0", "2", "0", "true"));
        let mut g = game(&start).unwrap();
        assert!(g.set_route_kind().unwrap());
        assert!(g.set_registry(1, 1).unwrap(), "a new key");
        let text = crate::text::to_text(&g.doc).replace("\r\n", "\n");
        let reg = unit_text(&text, "registry", "_nameless.100.0012");
        assert_eq!(reg.lines().map(str::trim).filter(|l| !l.is_empty()).collect::<Vec<_>>(), ["data: 2", "data[0]: 0", "data[1]: 1", "valid: 2", "valid[0]: true", "valid[1]: true", "keys: 2", "keys[0]: 2", "keys[1]: 1", "index: 2", "index[0]: 0", "index[1]: 1"]);
        assert!(g.set_registry(2, 1).unwrap(), "an existing key");
        let text = crate::text::to_text(&g.doc).replace("\r\n", "\n");
        assert_eq!(value(unit_text(&text, "registry", "_nameless.100.0012"), "data[0]"), "1");
    }

    /// Text of the unit `kind : name`, up to its closing brace.
    fn unit_text<'a>(text: &'a str, kind: &str, name: &str) -> &'a str {
        let head = format!("{kind} : {name} {{
");
        let a = text.find(&head).unwrap_or_else(|| panic!("no unit {head}")) + head.len();
        &text[a..a + text[a..].find("}
").unwrap()]
    }

    fn keys(body: &str) -> Vec<&str> {
        body.lines().filter_map(|l| l.trim().split_once(':').map(|(k, _)| k)).filter(|k| !k.contains('[')).collect()
    }

    fn value<'a>(body: &'a str, key: &str) -> &'a str {
        body.lines().find_map(|l| l.trim().strip_prefix(key)?.strip_prefix(':')).unwrap().trim()
    }

    /// firstjob-complete C 2.5 and C 2.6: field order and values of garages, driver_ai, job_info and profit logs.
    #[test]
    fn garage_driver_and_log_units_follow_the_spec() {
        let at = Placement { pos: [0.0; 3], rot: [1.0, 0.0, 0.0, 0.0] };
        let pool = vec![AiDriver { index: 3, xp: 1234, skills: [1, 2, 0, 0, 1, 0] }, AiDriver { index: 4, xp: 500, skills: [0; 6] }];
        let start = CareerStart { hq_city: "bakersfield".into(), money: 1500, locked_screens: vec![], game_time: 600, truck: "kenworth.w900".into(), truck_at: at, trailer: None, job: None, face: 10, garages: vec!["reno".into(), "bakersfield".into()], driver_pool: pool, used: None, relations: [0; 20] };
        let text = game_text(&start);

        // Unowned garage: 0 in each array, then status, profit_log, productivity; its log has history_age 14.
        let reno = unit_text(&text, "garage", "garage.reno");
        assert_eq!(keys(reno), ["vehicles", "drivers", "trailers", "status", "profit_log", "productivity"]);
        assert_eq!((value(reno, "vehicles"), value(reno, "drivers"), value(reno, "trailers"), value(reno, "status"), value(reno, "productivity")), ("0", "0", "0", "0", "0"));
        let log = unit_text(&text, "profit_log", value(reno, "profit_log"));
        assert_eq!(keys(log), ["stats_data", "acc_distance_free", "acc_distance_on_job", "history_age"]);
        assert_eq!(value(log, "history_age"), "14");
        // HQ garage: one vehicle slot, the driver, status 6, same order.
        let hq = unit_text(&text, "garage", "garage.bakersfield");
        assert_eq!(keys(hq), ["vehicles", "drivers", "trailers", "status", "profit_log", "productivity"]);
        assert!(hq.contains("vehicles[0]: null") && hq.contains("drivers[0]: driver.10") && value(hq, "status") == "6");
        assert_eq!(value(unit_text(&text, "profit_log", value(hq, "profit_log")), "history_age"), "14");

        // driver_ai: save order, null links, job_info (urgency nil, fill_ratio 1), profit_log history_age 8.
        let d = unit_text(&text, "driver_ai", "driver.3");
        assert_eq!(
            keys(d),
            ["adr", "long_dist", "heavy", "fragile", "urgent", "mechanical", "hometown", "current_city", "state", "on_duty_timer", "extra_maintenance", "driver_job", "experience_points", "training_policy", "adopted_truck", "assigned_truck", "assigned_truck_efficiency", "assigned_truck_axle_count", "assigned_truck_mass", "slot_truck_efficiency", "slot_truck_axle_count", "slot_truck_mass", "adopted_trailer", "assigned_trailer", "old_hometown", "profit_log"]
        );
        assert_eq!((value(d, "experience_points"), value(d, "adr"), value(d, "long_dist"), value(d, "assigned_truck_mass"), value(d, "assigned_truck"), value(d, "assigned_trailer")), ("1234", "1", "2", "10000", "null", "null"));
        let job = unit_text(&text, "job_info", value(d, "driver_job"));
        assert_eq!(
            keys(job),
            ["cargo", "source_company", "target_company", "cargo_model_index", "is_articulated", "is_cargo_market_job", "start_time", "planned_distance_km", "ferry_time", "ferry_price", "urgency", "special", "car", "units_count", "fill_ratio"]
        );
        assert_eq!((value(job, "urgency"), value(job, "fill_ratio"), value(job, "cargo")), ("nil", "1", "null"));
        assert_eq!(value(unit_text(&text, "profit_log", value(d, "profit_log")), "history_age"), "8");
        // The player driver's log is also 8.
        assert_eq!(value(unit_text(&text, "profit_log", value(unit_text(&text, "driver_player", "driver.10"), "profit_log")), "history_age"), "8");
    }

    #[test]
    fn s13_1_economy_relations_are_the_profiles_cached_stats() {
        let at = Placement { pos: [0.0; 3], rot: [1.0, 0.0, 0.0, 0.0] };
        let mut rel = [0u8; 20];
        for (i, b) in rel.iter_mut().enumerate() {
            *b = (i as u8) * 11 + 3;
        }
        let start = CareerStart { hq_city: "bakersfield".into(), money: 1500, locked_screens: vec![], game_time: 600, truck: "kenworth.w900".into(), truck_at: at, trailer: None, job: None, face: 10, garages: vec![], driver_pool: vec![], used: None, relations: rel };
        let text = game_text(&start);
        assert!(text.contains(" relations: 20\n relations[0]: 3\n relations[1]: 14\n"));
        assert!(text.contains(" relations[19]: 212\n"));
    }

    /// C 2.5 unit placement: visited cities and last_visited_city in the economy unit; hq_city and the driver arrays in the player unit.
    #[test]
    fn visited_cities_are_economy_fields_and_hq_is_a_player_field() {
        let at = Placement { pos: [0.0; 3], rot: [1.0, 0.0, 0.0, 0.0] };
        let start = CareerStart { hq_city: "bakersfield".into(), money: 1500, locked_screens: vec![], game_time: 600, truck: "kenworth.w900".into(), truck_at: at, trailer: None, job: None, face: 10, garages: vec![], driver_pool: vec![], used: None, relations: [0; 20] };
        let text = game_text(&start);
        let econ = text.split("economy : ").nth(1).unwrap().split("
}
").next().unwrap().to_string();
        let player = text.split("player : ").nth(1).unwrap().split("
}
").next().unwrap().to_string();
        assert!(econ.contains("visited_cities[0]: bakersfield") && econ.contains("visited_cities_count[0]: 1") && econ.contains("last_visited_city: bakersfield"));
        assert!(!econ.contains("hq_city") && !econ.contains("driver_flags"));
        assert!(player.contains("hq_city: bakersfield") && player.contains("drivers[0]: driver.10") && player.contains("driver_undrivable_truck_timers[0]: 0"));
        assert!(!player.contains("visited_cities") && !player.contains("last_visited_city"));
    }

    /// A desktop job taken on a first-job save (backlog 12-10, save-recheck): the save's short
    /// `player_job` struct once made the take fail ("no field target_placement_medium") and the
    /// first job came back on load. save-job-take.md 2 and 5.1; save-format-complete the job schema.
    #[test]
    fn desktop_take_on_a_first_job_save_returns_the_taken_job() {
        use crate::game::{GameSave, RuntimeOffer, Take, TextUnit};
        let at = Placement { pos: [10.0, 0.0, 20.0], rot: [1.0, 0.0, 0.0, 0.0] };
        let job = FirstJob { cargo: "big_tyres".into(), source: ("bit_rd_wrk".into(), "bakersfield".into()), target: ("ai_car_whs".into(), "bakersfield".into()), cargo_kg: 1000.0, planned_km: 1, target_at: [5.0, 0.0, 5.0] };
        let start = CareerStart { hq_city: "bakersfield".into(), money: 1500, locked_screens: vec![], game_time: 600, truck: "kenworth.w900".into(), truck_at: at, trailer: Some(("lodeking.renow_drop".into(), at, true)), job: Some(job), face: 10, garages: vec![], driver_pool: vec![], used: None, relations: [0; 20] };
        let mut g = game(&start).unwrap();
        assert!(g.finish_delivered_job(false).is_ok());
        let mut trailer = TextUnit { kind: "trailer".into(), name: "t".into(), fields: vec![] };
        trailer.set("trailer_definition", "trailer_def.lodeking.renow_drop");
        let take = Take {
            company: "company.volatile.re_train.bakersfield".into(),
            slot: 0,
            now: 700,
            time_lower_limit: 100,
            time_upper_limit: 400,
            cargo_model_index: 3,
            is_articulated: true,
            truck: None,
            trailer: vec![trailer],
            last_reported_fuel: 100.0,
            targets: [Some(at), Some(at), None],
            truck_pose: None,
            trailer_pose: at,
            trailer_attached: true,
        };
        let offer = RuntimeOffer { cargo: "cargo.jet_inlet_cowl".into(), target: "re_train.bakersfield".into(), shortest_distance_km: 2, ferry_time: 0, ferry_price: 0, urgency: 1, units_count: 4, fill_ratio: 1.0 };
        g.take_job_offer(&take, &offer).expect("the take");
        let bytes = crate::text::to_text(&g.doc);
        let back = GameSave::from_text(crate::from_text::to_document(&bytes).unwrap());
        let player = back.first("player").unwrap();
        let jid = back.id(player, "current_job").unwrap().unwrap();
        let jb = back.block_of(&jid).unwrap();
        assert_eq!(back.text(jb, "cargo").unwrap(), "cargo.jet_inlet_cowl");
        assert_eq!(back.text(jb, "target_company").unwrap(), "company.volatile.re_train.bakersfield");
    }

    /// A two-member trailer chain as the take builds it: the first unit takes the `trailer` id, the chain's other units get
    /// unique `_nameless.102.*` ids, and every value that names a unit (`slave_trailer`, `accessories[]`, a reference back to the
    /// first unit's old id) follows its rename.
    #[test]
    fn trailer_chain_units_are_renamed_and_their_references_follow() {
        let at = Placement { pos: [0.0; 3], rot: [1.0, 0.0, 0.0, 0.0] };
        let job = FirstJob { cargo: "big_tyres".into(), source: ("bit_rd_wrk".into(), "bakersfield".into()), target: ("ai_car_whs".into(), "bakersfield".into()), cargo_kg: 1000.0, planned_km: 1, target_at: [5.0, 0.0, 5.0] };
        let start = CareerStart { hq_city: "bakersfield".into(), money: 1500, locked_screens: vec![], game_time: 600, truck: "kenworth.w900".into(), truck_at: at, trailer: Some(("scs.box.double".into(), at, true)), job: Some(job), face: 10, garages: vec![], driver_pool: vec![], used: None, relations: [0; 20] };
        let chain = "trailer : .head {\n slave_trailer: .tail\n accessories[]: .head_data\n accessories[]: .head_load\n}\n\
vehicle_accessory : .head_data {\n data_path: \"/def/vehicle/trailer/scs.box/data.sii\"\n}\n\
vehicle_cargo_accessory : .head_load {\n master: .head\n}\n\
trailer : .tail {\n master_trailer: .head\n accessories[]: .tail_data\n}\n\
vehicle_accessory : .tail_data {\n data_path: \"/def/vehicle/trailer/scs.box/data.sii\"\n}\n";
        let parts = crate::game::read_units(chain).unwrap();
        let text = game_text_with_units(&start, &[], &parts);
        let trailer_id = "_nameless.100.000e";
        // The head is the unit the player record names, under the `trailer` id.
        let head = unit_text(&text, "trailer", trailer_id);
        let tail_id = value(head, "slave_trailer");
        assert!(tail_id.starts_with("_nameless.102."), "{head}");
        let data_id = head.lines().find_map(|l| l.trim().strip_prefix("accessories[0]:")).unwrap().trim();
        let load_id = head.lines().find_map(|l| l.trim().strip_prefix("accessories[1]:")).unwrap().trim();
        // Every id the chain takes is unique and none keeps a source name.
        let ids: Vec<&str> = text.lines().filter_map(|l| l.strip_suffix(" {")).filter_map(|l| l.split_once(" : ")).map(|(_, n)| n).filter(|n| n.starts_with("_nameless.102.")).collect();
        let mut sorted = ids.clone();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(ids.len(), 4, "head's accessories and the tail's make four more units: {ids:?}");
        assert_eq!(sorted.len(), ids.len(), "duplicate ids: {ids:?}");
        assert!(!text.contains(" .head") && !text.contains(" .tail"), "a source name is left:\n{text}");
        // A reference to the first unit's old id points at the `trailer` id (it was not renamed before).
        assert_eq!(value(unit_text(&text, "vehicle_cargo_accessory", load_id), "master"), trailer_id);
        let tail = unit_text(&text, "trailer", tail_id);
        assert_eq!(value(tail, "master_trailer"), trailer_id);
        let tail_data = tail.lines().find_map(|l| l.trim().strip_prefix("accessories[0]:")).unwrap().trim();
        assert!(text.contains(&format!("vehicle_accessory : {tail_data} {{")) && tail_data != data_id);
        assert!(text.contains(&format!("vehicle_accessory : {data_id} {{")));
    }
}
