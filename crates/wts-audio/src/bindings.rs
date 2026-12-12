//! The four parameter binding tables of `sound-complete.md` section 1 (sound slot to the event parameters the
//! game ever writes; every other parameter stays at the bank default). Slot names are the keys of a vehicle
//! part's `sounds[]: "slot|soundref"` list.
//!
//! Open and not built (writers unread, queued in `run/lanes/game-check-queue.md`): sound-complete 5 and SC-1 (writer map of
//! every source field), SC-4 (start_bad condition), SC-5 (rain), SC-6 (reverse and air-cutoff triggers), SC-7 (horn gates,
//! parking sensor, shade), SC-8 (Audio options rows). Nothing here is invented; those rows stay empty tables entries.

/// One row: slot name and the parameters written (empty = none, a one-shot or input-driven event).
pub type Row = (&'static str, &'static [&'static str]);

/// 1.1 Player truck (every stock truck). The engine event's own `turbo` is not written.
pub const PLAYER_TRUCK: &[Row] = &[
    ("engine", &["rpm", "load", "brake", "temperature", "thr_change"]),
    ("exhaust", &["rpm", "load", "thr_change"]),
    ("turbo", &["turbo", "load"]),
    ("start_bad", &[]),
    ("exhaust_ignite", &[]),
    ("retarder", &["retarder"]),
    ("air_gear", &[]),
    ("gear_grind", &[]),
    ("gear_wrong", &[]),
    ("aero_noise", &["aero_speed", "aero_wnd"]),
    ("rain_noise", &["rain_int"]),
    ("horn", &[]),
    ("air_brake", &["air_pressure"]),
    ("air_cutoff", &[]),
    ("reverse", &[]),
    ("lift_axle", &[]),
    ("hook_attach", &[]),
    ("hook_detach", &[]),
    ("trailer_cables", &[]),
    ("air_warning", &[]),
    ("weigh_green", &[]),
    ("weigh_red", &[]),
    ("blinker_on", &[]),
    ("blinker_off", &[]),
    ("wipers_up", &[]),
    ("wipers_down", &[]),
    ("stick_lights", &[]),
    ("stick_high_beam", &[]),
    ("stick_light_horn", &[]),
    ("stick_blinker", &[]),
    ("stick_blinker_off", &[]),
    ("stick_hazard_warning", &[]),
    ("stick_wipers", &[]),
    ("stick_retarder", &[]),
    ("stick_engine_brake", &[]),
    ("stick_park_brake", &[]),
    ("stick_park_brake_off", &[]),
    ("stick_entrance_doors", &[]),
    ("system_warning1", &[]),
    ("system_warning2", &[]),
    ("system_warning3", &[]),
    ("noise", &[]),
    ("parking_sensor", &["obj_distance"]),
    ("window_move", &["window_stop"]),
    ("window_click", &[]),
    ("windowshade_move", &["shade_stop"]),
    ("entrance_doors_open", &[]),
    ("entrance_doors_close", &[]),
];

/// 1.2 Player trailer and other AI vehicles.
pub const TRAILER_AND_AI: &[Row] = &[
    ("engine", &["rpm", "load", "brake"]),
    ("exhaust", &["rpm", "load"]),
    ("turbo", &["turbo"]),
    ("start_bad", &[]),
    ("sliding_axle", &["axle_speed"]),
    ("sliding_axle_end", &["axle_speed"]),
];

/// 1.3 Tires and suspension: the two source fields measured as `speed` and `skid_speed`, and `susp_speed`.
pub const TIRES: &[Row] = &[
    ("asphalt", &["speed", "skid_speed"]),
    ("rumble", &["speed", "skid_speed"]),
    ("gravel", &["speed", "skid_speed"]),
    ("grass", &["speed", "skid_speed"]),
    ("snow", &["speed", "skid_speed"]),
    ("noise_suspension", &["susp_speed"]),
];

/// 1.4 Remote (other player's) truck; `trans_rpm` is only ever written for remote trucks.
pub const REMOTE_TRUCK: &[Row] = &[
    ("remote engine", &["rpm", "load", "brake", "turbo"]),
    ("retarder_remote", &["retarder", "trans_rpm"]),
    ("lift_axle", &[]),
    ("reverse", &[]),
    ("horn", &[]),
    ("air_horn", &[]),
    ("entrance doors ext", &[]),
];

/// The parameters one slot receives in a table.
pub fn params(table: &[Row], slot: &str) -> Option<&'static [&'static str]> {
    table.iter().find(|r| r.0 == slot).map(|r| r.1)
}

#[cfg(test)]
mod tests {
    use super::*;

    // sound-complete 1, 1.1, 4, SC-1: the player table's named rows.
    #[test]
    fn player_truck_table() {
        assert_eq!(params(PLAYER_TRUCK, "engine"), Some(&["rpm", "load", "brake", "temperature", "thr_change"][..]));
        assert!(!params(PLAYER_TRUCK, "engine").unwrap().contains(&"turbo"), "the engine event's own turbo is not written");
        assert_eq!(params(PLAYER_TRUCK, "turbo"), Some(&["turbo", "load"][..]));
        assert_eq!(params(PLAYER_TRUCK, "retarder"), Some(&["retarder"][..]));
        assert_eq!(params(PLAYER_TRUCK, "horn"), Some(&[][..]));
        assert_eq!(params(PLAYER_TRUCK, "aero_noise").unwrap().len(), 2);
        assert_eq!(params(PLAYER_TRUCK, "nonexistent"), None);
    }

    // sound-complete 1.2: trailer and AI vehicles write fewer parameters than the player truck.
    #[test]
    fn trailer_table() {
        for slot in ["engine", "exhaust", "turbo"] {
            let t = params(TRAILER_AND_AI, slot).unwrap();
            let p = params(PLAYER_TRUCK, slot).unwrap();
            assert!(t.iter().all(|x| p.contains(x)), "{slot}: trailer parameters are a subset of the player's");
        }
        assert_eq!(params(TRAILER_AND_AI, "sliding_axle"), params(TRAILER_AND_AI, "sliding_axle_end"));
    }

    // sound-complete 1.3, SC-30: five surface slots with two parameters, suspension with one.
    #[test]
    fn tire_table() {
        assert_eq!(TIRES.iter().filter(|r| r.1 == ["speed", "skid_speed"]).count(), 5);
        assert_eq!(params(TIRES, "noise_suspension"), Some(&["susp_speed"][..]));
    }

    // sound-complete 1.4: trans_rpm exists only in the remote table.
    #[test]
    fn trans_rpm_is_remote_only() {
        let has = |t: &[Row]| t.iter().any(|r| r.1.contains(&"trans_rpm"));
        assert!(has(REMOTE_TRUCK) && !has(PLAYER_TRUCK) && !has(TRAILER_AND_AI) && !has(TIRES));
    }

    // sound-complete 0, 1, 4 row 1: nothing else is written: every parameter name our truck events write is in a table
    // (play, note, wetness and daytime belong to input-driven or world events, not to a slot table).
    #[test]
    fn written_parameters_are_in_the_tables() {
        let src = include_str!("truck_events.rs");
        let mut names = Vec::new();
        for part in src.split("set_parameter(\"").skip(1) {
            let n = part.split('"').next().unwrap();
            if !names.contains(&n) {
                names.push(n);
            }
        }
        assert!(names.len() >= 5, "found {names:?}");
        let all = [PLAYER_TRUCK, TRAILER_AND_AI, TIRES, REMOTE_TRUCK];
        for n in names {
            // "Event Cone Angle" is FMOD's built-in parameter (it computes it itself in the game); ours sets it by hand.
            if ["play", "note", "wetness", "daytime", "Event Cone Angle"].contains(&n) {
                continue;
            }
            assert!(all.iter().any(|t| t.iter().any(|r| r.1.contains(&n))), "{n} is not in any binding table");
        }
    }
}

#[cfg(test)]
mod sc14 {
    // sound-complete SC-14: interior_sound_volume 0.25 and interior_sound_pitch 0.8 are read by the game but no FMOD
    // object receives them in the cab; no binding table row and no event code applies them.
    #[test]
    fn interior_sound_values_are_never_applied() {
        for src in [include_str!("truck_events.rs"), include_str!("truck_synth.rs"), include_str!("truck_buses.rs")] {
            assert!(!src.contains("set_parameter(\"interior_sound"));
        }
        assert!(super::PLAYER_TRUCK.iter().all(|r| !r.1.iter().any(|p| p.starts_with("interior_sound"))));
    }
}
