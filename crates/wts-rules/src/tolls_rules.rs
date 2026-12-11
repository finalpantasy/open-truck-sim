//! Toll gates, class prices, distance tolls, ferries and statistics as pure functions, after rules-complete.md section 5
//! (rules TBF-xx).

/// rules-complete.md TBF-01: gate type tokens: one_time 0, start 1, end 2, oversize 3; the compiled default is -1 (none).
pub fn gate_type(token: &str) -> i32 {
    match token {
        "one_time" => 0,
        "start" => 1,
        "end" => 2,
        "oversize" => 3,
        _ => -1,
    }
}

/// rules-complete.md TBF-02: gate_trigger compiled defaults: max activation speed 1.0 km/h, one_way true, trailer_activation false.
pub const GATE_DEFAULTS: (f32, bool, bool) = (1.0, true, false);

/// rules-complete.md TBF-03: the trigger shape: a circle (radius above 0) or a rectangle (two sizes).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Shape {
    Circle(f32),
    Rect(f32, f32),
}

/// rules-complete.md TBF-03 and TBF-05: giving both circle and rectangle dimensions logs "Badly defined trigger dimensions" and is invalid.
pub fn shape(radius: Option<f32>, rect: Option<(f32, f32)>) -> Result<Option<Shape>, &'static str> {
    match (radius, rect) {
        (Some(_), Some(_)) => Err("Badly defined trigger dimensions"),
        (Some(r), None) => Ok(Some(Shape::Circle(r))),
        (None, Some((a, b))) => Ok(Some(Shape::Rect(a, b))),
        (None, None) => Ok(None),
    }
}

/// rules-complete.md TBF-04: speeds in the unit file are km/h, converted to m/s at load.
pub fn speed_to_mps(kmh: f32) -> f32 {
    kmh / 3.6
}

/// rules-complete.md TBF-06: activation of a gate with a type outside 0..3 logs "Unknown tollgate type" and charges nothing.
pub fn type_known(t: i32) -> Result<(), &'static str> {
    if (0..=3).contains(&t) { Ok(()) } else { Err("Unknown tollgate type") }
}

/// rules-complete.md TBF-07 (partial, the trailer gate is open, RUN CHK-TBF-07): speed window and direction.
pub fn can_activate(speed: f32, max_speed: f32, min_speed: f32, one_way: bool, heading_ok: bool) -> bool {
    speed.abs() >= min_speed && speed.abs() <= max_speed && (!one_way || heading_ok)
}

/// rules-complete.md TBF-10: the gate latch: entering with allowed speed raises the prompt; leaving the shape (plus 2 m) resets.
pub fn gate_latch(latched: bool, inside: bool, speed_ok: bool) -> (bool, bool) {
    if !inside { (false, false) } else if !latched && speed_ok { (true, true) } else { (latched, false) }
}

/// rules-complete.md TBF-11: the start-automatic message shows for an automatic start only.
pub fn start_message(gate_type: i32, automatic: bool) -> Option<&'static str> {
    if gate_type == 1 && automatic { Some("toll_start_automatic") } else { None }
}

/// rules-complete.md TBF-13: activation by type: 0 pays `toll` with the fraction dropped, 1 stores the start, 2 pays the route
/// amount and clears the start, 3 does nothing; any other type logs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Activation {
    Pay(i64),
    StoreStart,
    PayDistance,
    Nothing,
    Unknown,
}

pub fn activate_by_type(t: i32, toll: f32) -> Activation {
    match t {
        0 => Activation::Pay(toll as i64),
        1 => Activation::StoreStart,
        2 => Activation::PayDistance,
        3 => Activation::Nothing,
        _ => Activation::Unknown,
    }
}

/// rules-complete.md TBF-14: the pay step: `A < 0` pays nothing ("Unable to pay toll!"); an employer-paying job moves no money.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pay {
    Refused,
    ByEmployer,
    Expense(i64),
}

pub fn pay_step(amount: i64, employer_pays: bool) -> Pay {
    if amount < 0 { Pay::Refused } else if employer_pays { Pay::ByEmployer } else { Pay::Expense(amount) }
}

/// rules-complete.md TBF-15: the end gate amount `A = ceil(D * rate)` of a finished route; an end gate with no start is 0.
pub fn distance_toll(km: f32, rate: f32, has_start: bool) -> i64 {
    if !has_start { 0 } else { (km * rate).ceil() as i64 }
}

/// rules-complete.md TBF-16: a trigger's `toll_onetime`, `toll_start` or `toll_end` action sets gate type 0, 1 or 2 and the toll to
/// its first number (0 if none); a negative value is rejected; an oversize gate is never overridden.
pub fn override_gate(current: (i32, f32), action: &str, first_number: Option<f32>) -> (i32, f32) {
    let t = match action {
        "toll_onetime" => 0,
        "toll_start" => 1,
        "toll_end" => 2,
        _ => return current,
    };
    let toll = first_number.unwrap_or(0.0);
    if current.0 == 3 || toll < 0.0 { current } else { (t, toll) }
}

/// rules-complete.md TBF-19: the bank expense: below zero the first time sends the debt mail, back above zero the recovery mail.
pub fn debt_mail(before: i64, after: i64) -> Option<&'static str> {
    if before >= 0 && after < 0 { Some("debt") } else if before < 0 && after >= 0 { Some("recovery") } else { None }
}

/// rules-complete.md TBF-20: the telemetry event `player.tollgate.paid` carries `pay.amount`; the paid message is "Toll of $MONEY$ paid."
pub const TELEMETRY_EVENT: &str = "player.tollgate.paid";

/// rules-complete.md TBF-21: a distance toll's route request: planner mode 3 from the stored start node to the end node.
pub const ROUTE_MODE: u32 = 3;

/// rules-complete.md TBF-22: the toll prompt text key by state.
pub fn prompt_key(t: i32, start_automatic: bool, pending: bool) -> &'static str {
    match t {
        2 if pending => "Calculating toll",
        1 if start_automatic => "toll_start_automatic",
        1 => "toll_start",
        2 => "toll_end",
        _ => "toll",
    }
}

/// rules-complete.md TBF-25: the trigger action names the handler accepts.
pub fn toll_action_known(name: &str) -> bool {
    matches!(name, "toll_onetime" | "toll_start" | "toll_end" | "_pay_toll" | "_park_toll" | "_park_check" | "check_and")
}

/// rules-complete.md TBF-26: the statistics hook counts offence kinds 0 and 5 only.
pub fn counts_for_statistics(kind: u32) -> bool {
    kind == 0 || kind == 5
}

/// rules-complete.md TBF-27 (RUN RQ-1211-RT3): truck mode is vehicle kind 0, or no vehicle object (`None`). Kinds: 0 truck,
/// 1 bus, 2 car, 3 none.
pub fn is_truck_mode(kind: Option<u32>) -> bool {
    matches!(kind, None | Some(0))
}

/// rules-complete.md TBF-35: the ferry prompt starts when inside the box, the latch is clear, `|speed| < 1.5 m/s`, the HUD allows
/// kind 8 and the unit is loaded; when any of the first conditions fails the latch is set.
pub fn ferry_activation(latched: bool, hud_allows: bool, unit_loaded: bool, inside: bool, speed: f32) -> (bool, bool) {
    if !hud_allows || !unit_loaded {
        return (true, false);
    }
    if inside && !latched && speed.abs() < 1.5 { (true, true) } else if !inside { (false, false) } else { (latched, false) }
}

/// rules-complete.md TBF-36: the node-in-truck-box test: x and z inclusive, y always passes.
pub fn node_in_box(x: f32, z: f32, min: (f32, f32), max: (f32, f32)) -> bool {
    x >= min.0 && x <= max.0 && z >= min.1 && z <= max.1
}

/// rules-complete.md TBF-41: the telemetry event of an embark: `player.use.ferry` or `player.use.train`.
pub fn ferry_event(train: bool) -> &'static str {
    if train { "player.use.train" } else { "player.use.ferry" }
}

/// rules-complete.md TBF-42: only a valid-cargo job enters the job-sync queue.
pub fn queues_job_sync(valid_cargo: bool) -> bool {
    valid_cargo
}

/// rules-complete.md TBF-52: career statistics: discovered cities are the discovered tokens that are also visible city items;
/// discovered countries the distinct countries of discovered cities that have a city def.
pub fn discovered_cities(discovered: &[&str], visible: &[&str]) -> usize {
    discovered.iter().filter(|c| visible.contains(c)).count()
}

/// tolls-enforcement-complete.md B3 discovery statistics: distinct countries of discovered cities.
pub fn discovered_countries(countries_of_discovered: &[Option<&str>]) -> usize {
    let mut seen: Vec<&str> = Vec::new();
    for c in countries_of_discovered.iter().flatten() {
        if !seen.contains(c) {
            seen.push(c);
        }
    }
    seen.len()
}

/// rules-complete.md TBF-53: a teleport moves the trailer along when coupled; blocked occupancy logs and leaves it.
pub fn teleport_trailer(coupled: bool, destination_free: bool) -> Option<bool> {
    if coupled { Some(destination_free) } else { None }
}

/// rules-complete.md TBF-57: `trailer_count` counts the trailers in the chain behind the truck.
pub fn trailer_count(chain: usize) -> u32 {
    chain as u32
}

/// rules-complete.md TBF-60: the player safe-place sampler stores up to 4 places.
pub const SAFE_PLACES_MAX: usize = 4;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tbf_01_to_06_load() {
        // rules-complete.md TBF-01, TBF-02, TBF-03, TBF-04, TBF-05, TBF-06.
        assert_eq!((gate_type("one_time"), gate_type("oversize"), gate_type("custom")), (0, 3, -1));
        assert_eq!(GATE_DEFAULTS, (1.0, true, false));
        assert_eq!(shape(Some(3.0), None), Ok(Some(Shape::Circle(3.0))));
        assert_eq!(shape(None, Some((2.0, 4.0))), Ok(Some(Shape::Rect(2.0, 4.0))));
        assert!(shape(Some(3.0), Some((1.0, 1.0))).is_err());
        assert!((speed_to_mps(36.0) - 10.0).abs() < 1e-6);
        assert!(type_known(3).is_ok() && type_known(-1).is_err() && type_known(4).is_err());
    }

    #[test]
    fn tbf_07_to_16_activation() {
        // rules-complete.md TBF-07, TBF-10, TBF-11, TBF-13, TBF-14, TBF-15, TBF-16.
        assert!(can_activate(0.2, 1.0, 0.0, true, true));
        assert!(!can_activate(2.0, 1.0, 0.0, true, true));
        assert!(!can_activate(0.2, 1.0, 0.0, true, false));
        assert_eq!(gate_latch(false, true, true), (true, true));
        assert_eq!(gate_latch(true, true, true), (true, false));
        assert_eq!(gate_latch(true, false, true), (false, false));
        assert_eq!(start_message(1, true), Some("toll_start_automatic"));
        assert_eq!(start_message(1, false), None);
        assert_eq!(activate_by_type(0, 25.9), Activation::Pay(25));
        assert_eq!(activate_by_type(1, 0.0), Activation::StoreStart);
        assert_eq!(activate_by_type(2, 0.0), Activation::PayDistance);
        assert_eq!(activate_by_type(3, 0.0), Activation::Nothing);
        assert_eq!(activate_by_type(-1, 0.0), Activation::Unknown);
        assert_eq!(pay_step(-1, false), Pay::Refused);
        assert_eq!(pay_step(5, true), Pay::ByEmployer);
        assert_eq!(pay_step(0, false), Pay::Expense(0));
        assert_eq!(distance_toll(12.1, 0.255, true), 4);
        assert_eq!(distance_toll(12.1, 0.255, false), 0);
        assert_eq!(override_gate((-1, 0.0), "toll_onetime", Some(17.0)), (0, 17.0));
        assert_eq!(override_gate((0, 5.0), "toll_end", Some(-1.0)), (0, 5.0));
        assert_eq!(override_gate((3, 5.0), "toll_end", Some(9.0)), (3, 5.0));
        assert_eq!(override_gate((-1, 0.0), "toll_start", None), (1, 0.0));
    }

    #[test]
    fn tbf_19_to_27_pay_and_texts() {
        // rules-complete.md TBF-19, TBF-20, TBF-21, TBF-22, TBF-25, TBF-26, TBF-27.
        assert_eq!(debt_mail(10, -5), Some("debt"));
        assert_eq!(debt_mail(-10, 5), Some("recovery"));
        assert_eq!(debt_mail(10, 5), None);
        assert_eq!(TELEMETRY_EVENT, "player.tollgate.paid");
        assert_eq!(ROUTE_MODE, 3);
        assert_eq!(prompt_key(2, false, true), "Calculating toll");
        assert_eq!(prompt_key(1, true, false), "toll_start_automatic");
        assert!(toll_action_known("check_and") && !toll_action_known("pay"));
        assert!(counts_for_statistics(0) && counts_for_statistics(5) && !counts_for_statistics(3));
        assert!(is_truck_mode(Some(0)) && is_truck_mode(None) && !is_truck_mode(Some(1)) && !is_truck_mode(Some(2)));
    }

    #[test]
    fn tbf_35_36_41_42_ferry() {
        // rules-complete.md TBF-35, TBF-36, TBF-41, TBF-42; measured prompt at 1.29 m/s, none at 1.88.
        assert_eq!(ferry_activation(false, true, true, true, 1.29), (true, true));
        assert_eq!(ferry_activation(false, true, true, true, 1.88), (false, false));
        assert_eq!(ferry_activation(false, false, true, true, 0.1), (true, false), "HUD refuses: the latch is set");
        assert_eq!(ferry_activation(true, true, true, false, 0.0), (false, false));
        assert!(node_in_box(1.0, 1.0, (0.0, 0.0), (1.0, 1.0)) && !node_in_box(1.1, 0.0, (0.0, 0.0), (1.0, 1.0)));
        assert_eq!((ferry_event(false), ferry_event(true)), ("player.use.ferry", "player.use.train"));
        assert!(queues_job_sync(true) && !queues_job_sync(false));
    }

    #[test]
    fn tbf_52_53_57_60_misc() {
        // tolls-enforcement-complete.md B3 discovered countries are distinct
        // rules-complete.md TBF-52, TBF-53, TBF-57, TBF-60.
        assert_eq!(discovered_cities(&["a", "b", "z"], &["a", "b", "c"]), 2);
        assert_eq!(discovered_countries(&[Some("us"), Some("us"), None, Some("ca")]), 2);
        assert_eq!(teleport_trailer(true, false), Some(false));
        assert_eq!(teleport_trailer(false, true), None);
        assert_eq!(trailer_count(2), 2);
        assert_eq!(SAFE_PLACES_MAX, 4);
    }
}
