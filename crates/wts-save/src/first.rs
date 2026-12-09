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
    // Nameless ids: any value unique in the file loads (save-format.md 8.1).
    let id = |n: u32| format!("_nameless.100.{n:04x}");
    let (econ, bank, player, progress, events) = (id(1), id(2), id(3), id(4), id(5));
    let (mail, police, log, used, driven) = (id(6), id(7), id(8), id(9), id(10));
    let (own, truck, truck_data, trailer, job) = (id(11), id(12), id(13), id(14), id(15));
    let (garage_log, driver_log) = (id(16), id(17));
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
        " bank: {bank}\n player: {player}\n game_progress: {progress}\n event_queue: {events}\n mail_ctrl: {mail}\n police_ctrl: {police}\n delivery_log: {log}\n used_vehicle_assortment: {used}\n"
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
    e.push_str(&array("driver_pool", &s.driver_pool.iter().map(|d| format!("driver.{}", d.index)).collect::<Vec<_>>()));
    e.push_str(" drivers_offer: 0\n");

    e.push_str(&array("screen_access_list", &s.locked_screens.iter().map(|l| quote_str(l)).collect::<Vec<_>>()));
    e.push_str(" stored_camera_mode: 2\n");
    for f in ["total_distances_by_mode", "total_game_times_by_mode", "total_real_times_by_mode"] {
        e.push_str(&array(f, &zeros(3)));
    }
    e.push_str(&array("relations", &zeros(20)));
    t.push_str(&unit("economy", &econ, &e));
    t.push_str(&unit("bank", &bank, &format!(" money_account: {}\n", s.money)));

    let driver = format!("driver.{}", s.face);
    let current = if s.job.is_some() { job.as_str() } else { "null" };
    let has_truck = !s.truck.is_empty();
    let hq_value = if hq.is_empty() { "\"\"".to_string() } else { hq.clone() };
    let assigned = if has_truck { driven.as_str() } else { "null" };
    let mut p = format!(" hq_city: {hq_value}\n last_visited_city: {hq_value}\n flags: 0\n assigned_vehicles: {assigned}\n assigned_vehicles_mode: truck\n");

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
    if has_truck {
        t.push_str(&unit(
            "vehicle",
            &truck,
            &format!(" fuel_relative: 1\n odometer: 0\n odometer_float_part: 0\n integrity_odometer: 0\n integrity_odometer_float_part: 0\n{}", array("accessories", std::slice::from_ref(&truck_data))),
        ));
        t.push_str(&unit("vehicle_accessory", &truck_data, &format!(" data_path: {}\n refund: 0\n", quote_str(&format!("/def/vehicle/truck/{}/data.sii", s.truck)))));
    }

    if let Some((def, ..)) = &s.trailer {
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
            " company_truck: {truck}\n company_trailer: {trailer_ref}\n target_placement: {spot}\n cargo: cargo.{}\n source_company: {}\n target_company: {}\n is_trailer_loaded: true\n autoload_used: true\n start_time: {}\n time_upper_limit: {}\n planned_distance_km: {}\n urgency: 0\n units_count: 1\n job_distance: 0\n fuel_consumed: 0\n last_reported_fuel: 0\n total_fines: 0\n",
            j.cargo,
            company(&j.source),
            company(&j.target),
            s.game_time,
            s.game_time + 1440,
            j.planned_km,
        );
        t.push_str(&unit("player_job", &job, &body));
    }
    for c in &companies {
        let short = c.split('.').nth(2).unwrap_or_default();
        t.push_str(&unit("company", c, &format!(" permanent_data: company.permanent.{short}\n delivered_trailer: null\n delivered_pos: 0\n job_offer: 0\n discovered: true\n")));
    }
    // C 2.5: the HQ garage is owned (status 6, tiny: one vehicle slot, one driver slot); every other garage is status 0.
    for c in &garage_names {
        let body = if *c == hq.as_str() {
            format!(" vehicles: 1\n vehicles[0]: null\n{} trailers: 0\n status: 6\n profit_log: {garage_log}\n productivity: 0\n", array("drivers", std::slice::from_ref(&driver)))
        } else {
            " status: 0\n".to_string()
        };
        t.push_str(&unit("garage", &format!("garage.{c}"), &body));
    }
    if !hq.is_empty() {
        t.push_str(&unit("driver_player", &driver, &format!(" profit_log: {driver_log}\n")));
    }
    // C 2.6: the constants the spec names; the fields it only describes (efficiencies, axles, masses, links, job_info,
    // profit_log unit) are left to the unit defaults.
    for d in &s.driver_pool {
        let [adr, long_dist, heavy, fragile, urgent, mechanical] = d.skills;
        let body = format!(
            " experience_points: {}\n adr: {adr}\n long_dist: {long_dist}\n heavy: {heavy}\n fragile: {fragile}\n urgent: {urgent}\n mechanical: {mechanical}\n state: 1\n hometown: \"\"\n current_city: \"\"\n old_hometown: \"\"\n on_duty_timer: 0\n extra_maintenance: 0\n training_policy: 0\n",
            d.xp
        );
        t.push_str(&unit("driver_ai", &format!("driver.{}", d.index), &body));
    }

    let logs: Vec<&String> = if hq.is_empty() { Vec::new() } else { vec![&garage_log, &driver_log] };
    for l in logs {
        t.push_str(&unit("profit_log", l, " stats_data: 0\n acc_distance_free: 0\n acc_distance_on_job: 0\n"));
    }

    t.push_str(&unit("delivery_log", &log, " version: 1\n entries: 0\n cached_jobs_count: 0\n"));
    for (kind, name) in [("game_progress", &progress), ("economy_event_queue", &events), ("mail_ctrl", &mail), ("police_ctrl", &police), ("used_vehicle_assortment", &used)] {
        t.push_str(&unit(kind, name, ""));
    }
    t.push_str("}\n");
    t
}

/// The first save, ready for the writes `ots` makes.
pub fn game(s: &CareerStart) -> Result<GameSave, Error> {
    let doc = crate::from_text::to_document(&game_text(s)).map_err(|e| Error::Take(format!("first save: {e}")))?;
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

    /// firstjob-complete C 2.4: the first save holds flags 0; the career flow ORs its bits in (12 at Continue).
    #[test]
    fn first_save_flags_take_the_career_bits() {
        let at = Placement { pos: [0.0; 3], rot: [1.0, 0.0, 0.0, 0.0] };
        let start = CareerStart { hq_city: "bakersfield".into(), money: 1500, locked_screens: vec![], game_time: 600, truck: "kenworth.w900".into(), truck_at: at, trailer: None, job: None, face: 10, garages: vec![], driver_pool: vec![] };
        let mut g = game(&start).unwrap();
        assert_eq!(g.player_flags(), Some(0));
        g.or_player_flags(4).unwrap();
        g.or_player_flags(8).unwrap();
        assert_eq!(g.player_flags(), Some(12));
        // C 2.5 step 4: the player driver is named from the face (M0 face 10 -> driver.10).
        let text = game_text(&start);
        assert!(text.contains("driver_player : driver.10 {") && !text.contains("driver.0"));
    }
}
