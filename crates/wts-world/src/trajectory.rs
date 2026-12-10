//! Trajectory item rule tokens (spec `world-content-2.md` section 25.4 T-1 and 25.4 T-2).
//!
//! Settled: lane rules vs order rules, block kinds, the block effect numbers, the not_spawn radius,
//! the adviser message keys, which tokens the player-side handler takes, the access-rule table.
//! Open: the distance direction of `circ_emp_bl` (game check movers-D), see [`circ_emp_bl_should_stop`].

use glam::Vec3;

/// What a rule token becomes at load (T-1): only `park_spot` and `park_spot_r` are lane rules.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RuleClass {
    Lane,
    Order,
}

pub fn classify(token: &str) -> RuleClass {
    match token {
        "park_spot" | "park_spot_r" => RuleClass::Lane,
        _ => RuleClass::Order,
    }
}

/// Seconds a `park_spot` lane rule holds one vehicle: first param below 0.05 holds for 86,400 s,
/// `park_spot_r` never reserves (traffic.md 18.13.3, cited in spec 25.4).
pub const PARK_SPOT_HOLD_SECONDS: f32 = 86_400.0;

pub fn park_spot_reservation(token: &str, params: &[f32]) -> Option<f32> {
    match token {
        "park_spot" if params.first().copied().unwrap_or(f32::MAX) < 0.05 => Some(PARK_SPOT_HOLD_SECONDS),
        _ => None,
    }
}

/// Block rules registered once in the manager block list (T-1).
pub fn is_block(token: &str) -> bool {
    matches!(token, "bl" | "back_bl" | "circ_emp_bl")
}

/// Persistent order rules fire every time; every other order rule fires once (done flag).
/// Spec T-1: "once (done flag), except persistent block and stop rules".
pub fn fires_once(token: &str) -> bool {
    !matches!(token, "bl" | "back_bl" | "circ_emp_bl" | "st_vehicle")
}

/// Cosine above which a vehicle counts as roughly parallel to the block (T-1).
pub const BLOCK_PARALLEL_COS: f32 = 0.906;
/// Distance under which a blocked vehicle is also shifted sideways (T-1).
pub const BLOCK_SHIFT_DISTANCE: f32 = 8.0;
/// Heading window of `circ_emp_bl`, degrees (T-2).
pub const CIRC_EMP_BL_HEADING_DEG: f32 = 20.0;
/// Vehicle state a blocked non-escort vehicle is put in (T-1), unless already 5 or 6.
pub const BLOCKED_STATE: u32 = 6;
/// Fixed radius of the separate not_spawn rule type, meters (T-2).
pub const NOT_SPAWN_FIXED_RADIUS: f32 = 60.0;

/// Effect of a block on a non-escort vehicle: new state (None = leave) and sideways shift (None = none).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct BlockEffect {
    pub new_state: Option<u32>,
    pub shift: Option<f32>,
}

pub fn block_effect(vehicle_state: u32, cos_to_block: f32, distance: f32, width_extent: f32) -> BlockEffect {
    let new_state = if vehicle_state == 5 || vehicle_state == 6 { None } else { Some(BLOCKED_STATE) };
    let shift = (cos_to_block > BLOCK_PARALLEL_COS || distance < BLOCK_SHIFT_DISTANCE).then(|| (4.0 - width_extent) * 0.5);
    BlockEffect { new_state, shift }
}

/// `circ_emp_bl`, non-escort vehicle: only the heading test is settled (within 20 degrees of the rule direction).
/// The distance test (spec: stop when the distance is at least param 2) is OPEN, game check movers-D, and is
/// deliberately not applied here: the caller must not stop vehicles on distance until movers-D answers.
pub fn circ_emp_bl_should_stop(vehicle_fwd: Vec3, rule_dir: Vec3, _distance: f32, _range: f32) -> Option<bool> {
    let c = vehicle_fwd.normalize_or_zero().dot(rule_dir.normalize_or_zero());
    if c < CIRC_EMP_BL_HEADING_DEG.to_radians().cos() {
        return Some(false);
    }
    None // heading matches; the distance direction is open (movers-D)
}

/// `not_spawn` (spawner): a candidate is rejected when its squared distance to the rule point is below param 1 squared.
pub fn not_spawn_rejects(rule_pos: Vec3, radius: f32, candidate: Vec3) -> bool {
    rule_pos.distance_squared(candidate) < radius * radius
}

/// Player-side handler (T-2): tokens it handles.
pub fn player_handles(token: &str) -> bool {
    matches!(token, "pl_mess_tigh" | "pl_mess_path" | "pl_mess_chan" | "pl_mess_stop" | "pl_mess_w_ba" | "canc_fr_st" | "canc_bc_st" | "pl_off_road")
}

/// The player rule fires when the squared distance is at most the squared activation (param 1).
pub fn player_rule_fires(rule_pos: Vec3, player_pos: Vec3, activation: f32) -> bool {
    rule_pos.distance_squared(player_pos) <= activation * activation
}

/// Adviser message key of a message token (T-2, from the game string table). `pl_mess_slow` has no consumer.
pub fn adviser_message_key(token: &str) -> Option<&'static str> {
    Some(match token {
        "es_mess_tigh" | "pl_mess_tigh" => "@@adviser_tight_route@@",
        "es_mess_chan" | "pl_mess_chan" => "@@adviser_change_maneuver@@",
        "es_mess_path" | "pl_mess_path" => "@@adviser_path_for_you@@",
        "es_mess_w_ba" | "pl_mess_w_ba" => "@@adviser_wait_back@@",
        "pl_mess_stop" => "@@adviser_compulsory_stop@@",
        "pl_mess_near" => "@@adviser_escorts_nearby@@",
        _ => return None,
    })
}

/// One row of the access-rule table (spec 25.4, `def/world/traffic_rules.sii`).
#[derive(Clone, Copy, Debug)]
pub struct AccessRule {
    pub allow: bool,
    pub exclusive: bool,
    pub kinds: &'static [&'static str],
}

pub fn access_rule(name: &str) -> Option<AccessRule> {
    const T: bool = true;
    const F: bool = false;
    let r = |allow, exclusive, kinds| Some(AccessRule { allow, exclusive, kinds });
    match name {
        "_tj_default" => None,
        "trucks_only" => r(T, T, &["truck", "truck_semi", "truck_heavy", "escort_all"]),
        "car_only" => r(T, T, &["car", "escort_all"]),
        "bus_only" => r(T, T, &["bus"]),
        "custom_only" => r(T, T, &["custom_all"]),
        "es_only" => r(T, T, &["escort_all"]),
        "es_fr_only" => r(T, T, &["escort_front"]),
        "es_ba_only" => r(T, T, &["escort_back"]),
        "no_trucks" => r(F, F, &["truck_semi", "truck_heavy", "truck_long"]),
        "agri_check_t" => r(T, T, &["truck_semi", "truck_heavy", "truck_medium", "truck_long"]),
        "agri_check_o" => r(F, F, &["truck_semi", "truck_heavy", "truck_medium", "truck_long"]),
        _ => None,
    }
}

/// Whether a vehicle with the given kind names may use a lane under access rule `name` (no rule or unknown: open to all).
pub fn access_admits(name: &str, vehicle_kinds: &[&str]) -> bool {
    let Some(r) = access_rule(name) else { return true };
    let hit = vehicle_kinds.iter().any(|k| r.kinds.contains(k));
    if r.allow { hit } else { !hit }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn s25_4_t1_lane_vs_order_tokens() {
        assert_eq!(classify("park_spot"), RuleClass::Lane);
        assert_eq!(classify("park_spot_r"), RuleClass::Lane);
        for t in ["bl", "back_bl", "circ_emp_bl", "canc_bl", "not_spawn", "on_special", "lf_blink_on", "es_mess_chan"] {
            assert_eq!(classify(t), RuleClass::Order, "{t}");
        }
    }

    #[test]
    fn s25_4_park_spot_reservation() {
        assert_eq!(park_spot_reservation("park_spot", &[0.0]), Some(86_400.0));
        assert_eq!(park_spot_reservation("park_spot", &[0.049]), Some(86_400.0));
        assert_eq!(park_spot_reservation("park_spot", &[0.05]), None);
        assert_eq!(park_spot_reservation("park_spot_r", &[0.0]), None);
    }

    #[test]
    fn s25_4_t1_order_rules_and_blocks() {
        assert!(is_block("bl") && is_block("back_bl") && is_block("circ_emp_bl") && !is_block("canc_bl"));
        assert!(!fires_once("bl") && !fires_once("st_vehicle") && fires_once("pl_mess_tigh"));
        // state 6 unless already 5 or 6
        assert_eq!(block_effect(1, 0.0, 20.0, 2.5).new_state, Some(6));
        assert_eq!(block_effect(5, 0.0, 20.0, 2.5).new_state, None);
        assert_eq!(block_effect(6, 0.0, 20.0, 2.5).new_state, None);
        // shift only when parallel (cos > 0.906) or closer than 8 m: (4 - width) x 0.5
        assert_eq!(block_effect(1, 0.5, 20.0, 2.5).shift, None);
        assert_eq!(block_effect(1, 0.91, 20.0, 2.5).shift, Some(0.75));
        assert_eq!(block_effect(1, 0.0, 7.9, 3.0).shift, Some(0.5));
        assert_eq!(block_effect(1, 0.906, 8.0, 2.5).shift, None);
    }

    #[test]
    fn s25_4_t2_not_spawn_radius() {
        let r = Vec3::ZERO;
        assert!(not_spawn_rejects(r, 100.0, Vec3::new(99.9, 0.0, 0.0)));
        assert!(!not_spawn_rejects(r, 100.0, Vec3::new(100.0, 0.0, 0.0)));
        assert!(not_spawn_rejects(r, NOT_SPAWN_FIXED_RADIUS, Vec3::new(0.0, 59.0, 0.0)));
    }

    #[test]
    fn s25_4_t2_circ_emp_bl_heading_only_distance_open_movers_d() {
        let dir = Vec3::X;
        let at = |deg: f32| Vec3::new(deg.to_radians().cos(), 0.0, deg.to_radians().sin());
        assert_eq!(circ_emp_bl_should_stop(at(25.0), dir, 1.0, 10.0), Some(false));
        // heading within 20 degrees: the distance rule is open (movers-D), no verdict
        assert_eq!(circ_emp_bl_should_stop(at(15.0), dir, 1.0, 10.0), None);
        assert_eq!(circ_emp_bl_should_stop(at(15.0), dir, 50.0, 10.0), None);
    }

    #[test]
    fn s25_4_t2_player_handler() {
        for t in ["pl_mess_tigh", "pl_mess_path", "pl_mess_chan", "pl_mess_stop", "pl_mess_w_ba", "canc_fr_st", "canc_bc_st", "pl_off_road"] {
            assert!(player_handles(t), "{t}");
        }
        assert!(!player_handles("pl_mess_slow") && !player_handles("bl") && !player_handles("pl_mess_near"));
        assert!(player_rule_fires(Vec3::ZERO, Vec3::new(10.0, 0.0, 0.0), 10.0));
        assert!(!player_rule_fires(Vec3::ZERO, Vec3::new(10.1, 0.0, 0.0), 10.0));
    }

    #[test]
    fn s25_4_t2_adviser_message_keys() {
        assert_eq!(adviser_message_key("es_mess_tigh"), Some("@@adviser_tight_route@@"));
        assert_eq!(adviser_message_key("pl_mess_tigh"), Some("@@adviser_tight_route@@"));
        assert_eq!(adviser_message_key("pl_mess_chan"), Some("@@adviser_change_maneuver@@"));
        assert_eq!(adviser_message_key("es_mess_path"), Some("@@adviser_path_for_you@@"));
        assert_eq!(adviser_message_key("pl_mess_w_ba"), Some("@@adviser_wait_back@@"));
        assert_eq!(adviser_message_key("pl_mess_stop"), Some("@@adviser_compulsory_stop@@"));
        assert_eq!(adviser_message_key("pl_mess_near"), Some("@@adviser_escorts_nearby@@"));
        assert_eq!(adviser_message_key("pl_mess_slow"), None);
    }

    #[test]
    fn s25_4_access_rules() {
        assert!(access_admits("_tj_default", &["car"]));
        assert!(access_admits("car_only", &["car"]) && access_admits("car_only", &["escort_all"]) && !access_admits("car_only", &["truck"]));
        assert!(access_admits("trucks_only", &["truck_semi"]) && !access_admits("trucks_only", &["bus"]));
        assert!(!access_admits("no_trucks", &["truck_heavy"]) && access_admits("no_trucks", &["car"]));
        assert!(access_admits("es_fr_only", &["escort_front"]) && !access_admits("es_fr_only", &["escort_back"]));
    }
}
