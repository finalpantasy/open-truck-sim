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
    e.push_str(&array("garages", &[format!("garage.{hq}")]));
    e.push_str(&format!(" game_time: {}\n experience_points: 0\n adr: 0\n long_dist: 0\n heavy: 0\n fragile: 0\n urgent: 0\n mechanical: 0\n new_game: false\n", s.game_time));
    e.push_str(&array("visited_cities", std::slice::from_ref(hq)));
    e.push_str(" visited_cities_count: 1\n");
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
    let mut p = format!(" hq_city: {hq}\n flags: 0\n assigned_vehicles: {driven}\n assigned_vehicles_mode: truck\n");
    p.push_str(&array("my_vehicles", std::slice::from_ref(&own)));
    p.push_str(" trucks: 0\n truck_profit_logs: 0\n trailers: 0\n");
    p.push_str(&array("drivers", std::slice::from_ref(&driver)));
    p.push_str(&format!(" current_job: {current}\n selected_job: null\n free_roam_distance: 0\n"));
    t.push_str(&unit("player", &player, &p));

    let trailer_ref = if s.trailer.is_some() { trailer.as_str() } else { "null" };
    let (trailer_at, coupled) = s.trailer.as_ref().map_or((None, false), |(_, at, c)| (Some(at), *c));
    t.push_str(&record(&driven, &truck, trailer_ref, &s.truck_at, trailer_at, coupled));
    t.push_str(&record(&own, "null", "null", &s.truck_at, None, false));
    t.push_str(&unit(
        "vehicle",
        &truck,
        &format!(" fuel_relative: 1\n odometer: 0\n odometer_float_part: 0\n integrity_odometer: 0\n integrity_odometer_float_part: 0\n{}", array("accessories", std::slice::from_ref(&truck_data))),
    ));
    t.push_str(&unit("vehicle_accessory", &truck_data, &format!(" data_path: {}\n refund: 0\n", quote_str(&format!("/def/vehicle/truck/{}/data.sii", s.truck)))));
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
    let garage = format!("{} vehicles: 0\n trailers: 0\n status: 6\n profit_log: {garage_log}\n", array("drivers", std::slice::from_ref(&driver)));
    t.push_str(&unit("garage", &format!("garage.{hq}"), &garage));
    t.push_str(&unit("driver_player", &driver, &format!(" profit_log: {driver_log}\n")));
    for l in [&garage_log, &driver_log] {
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
        let start = CareerStart { hq_city: "bakersfield".into(), money: 1500, locked_screens: vec![], game_time: 600, truck: "kenworth.w900".into(), truck_at: at, trailer: None, job: None, face: 10 };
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
