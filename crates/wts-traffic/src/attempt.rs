//! The settled rules around a spawn attempt (spec `traffic-complete.md` 3.1, 3.2, 3.7, 6.1, 6.2, 6.7, 6.9, 6.10, 10.1, 10.4,
//! [code]): types asked, rule-string parse, crossing look-ahead and shift, pending-record match, the model-wait cycle,
//! lanes behind, danger windows, world rules, the removal pass. Pure functions. traffic-complete 6.

/// Types asked of a lane: its access set limited to type numbers 0 to 39, lowest first. traffic-complete 3.1.
pub fn types_asked(access: u64) -> Vec<u8> {
    (0..40u8).filter(|t| access >> t & 1 == 1).collect()
}

/// A parsed rule string. traffic-complete 3.2.
#[derive(Clone, Debug, PartialEq)]
pub struct RuleStr {
    pub crossing_distance_min: f32,
    pub lanes: [f32; 3],
    pub exclusive: bool,
    pub ranged: bool,
    pub context: bool,
    pub vehicle: String,
}

/// `str_params[]` lines in file order: a line starting with `crossing_distance_min:`, `lanes:`, `exclusive:`, `ranged:` or
/// `context:` sets that field; the first other line is the vehicle string and ends parsing. Failures (rule not loaded): an
/// empty line, a value that does not parse, `lanes` with other than 3 numbers or a sum off 1.0 by 1e-5 or more, true/false
/// misspelled, no vehicle string. Defaults: lanes 0.65 0.30 0.05. traffic-complete 3.2.
pub fn parse_rule_string(lines: &[&str]) -> Option<RuleStr> {
    let mut r = RuleStr { crossing_distance_min: 0.0, lanes: [0.65, 0.30, 0.05], exclusive: false, ranged: false, context: false, vehicle: String::new() };
    let flag = |v: &str| match v.trim() {
        "true" => Some(true),
        "false" => Some(false),
        _ => None,
    };
    for line in lines {
        if line.trim().is_empty() {
            return None;
        }
        let Some((key, val)) = line.split_once(':') else {
            r.vehicle = line.trim().to_string();
            return Some(r);
        };
        match key.trim() {
            "crossing_distance_min" => r.crossing_distance_min = val.trim().parse().ok()?,
            "lanes" => {
                let n: Vec<f32> = val.split_whitespace().map(|x| x.parse().ok()).collect::<Option<_>>()?;
                if n.len() != 3 || (n.iter().sum::<f32>() - 1.0).abs() >= 1e-5 {
                    return None;
                }
                r.lanes = [n[0], n[1], n[2]];
            }
            "exclusive" => r.exclusive = flag(val)?,
            "ranged" => r.ranged = flag(val)?,
            "context" => r.context = flag(val)?,
            _ => {
                r.vehicle = line.trim().to_string();
                return Some(r);
            }
        }
    }
    None
}

/// A lane met on the crossing look-ahead walk.
#[derive(Clone, Copy, Debug)]
pub struct WalkLane {
    pub length: f32,
    /// Its item holds a light or sign-group rule in state 0 or 1.
    pub crossing: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Walk {
    /// A crossing within c: the shortfall c - d.
    Crossing(f32),
    /// d passed c with none: the point is marked evaluated.
    Clear,
    /// A lane with no successor: ends without marking.
    DeadEnd,
}

/// Crossing look-ahead for one rule with `c` > 0. `rest` = lane length - position; `next` yields the last successor of the
/// current lane. The start lane's own item is never checked. traffic-complete 3.7 step 2.
///
/// Each step (RQ-T2): (a) the current lane's last successor, none: dead end (before the distance test); (b) d += the rest of
/// the current lane; (c) d > c: clear; (d) enter the successor: a crossing gives c - d, d NOT including the entered lane's
/// own length (the crossing sits at its start); (e) its length is the next rest.
pub fn crossing_walk(c: f32, rest: f32, mut next: impl FnMut() -> Option<WalkLane>) -> Walk {
    let (mut d, mut remaining) = (0.0f32, rest);
    loop {
        let Some(l) = next() else { return Walk::DeadEnd };
        d += remaining;
        if d > c {
            return Walk::Clear;
        }
        if l.crossing {
            return Walk::Crossing(c - d);
        }
        remaining = l.length;
    }
}

/// Move a lane entry back by `shortfall`: past the lane start it continues on the single predecessor (the last in its list);
/// with none the position is clamped to 0. `predecessors` yields the lengths of successive predecessors. traffic-complete 3.7.
pub fn shift_back(pos: f32, shortfall: f32, mut predecessors: impl FnMut() -> Option<f32>) -> (usize, f32) {
    let mut back = 0usize;
    let mut p = pos - shortfall;
    while p < 0.0 {
        match predecessors() {
            Some(len) => {
                p += len;
                back += 1;
            }
            None => return (back, 0.0),
        }
    }
    (back, p)
}

/// A pending record matches when the lane is the same, |position difference| <= 1.0 (inclusive) and the rule is the same (or
/// any rule when none is given). traffic-complete 6.1 step 7.
pub fn pending_matches(rec: (u32, f32, u32), lane: u32, pos: f32, rule: Option<u32>) -> bool {
    rec.0 == lane && (rec.1 - pos).abs() <= 1.0 && rule.is_none_or(|r| r == rec.2)
}

/// 27.91 item 5 (TF9, open RT-REFF-105): the 1.05 s added to the cycle is unread, so it is 0 (R_eff = 1 / (1 / R + P)).
const CYCLE_ADD: f32 = 0.0;

/// Cycle per spawn for a rule below its limit: T = 1 / R + 1.05 + 1.0 x P(second wait); returns R_eff = 1 / T.
/// traffic-complete 6.2 [code, inferred]; with P = 0 this is the count model's R_eff = 1 / (1 / R + 1.05).
pub fn effective_rate(r: f32, p_second_wait: f32) -> f32 {
    1.0 / (1.0 / r + CYCLE_ADD + p_second_wait)
}

/// Lanes behind are walked only when the lane has previous lanes and s < 3.0 x v0. traffic-complete 6.7.
pub fn walks_behind(has_previous: bool, s: f32, v0: f32) -> bool {
    has_previous && s < 3.0 * v0
}

/// Among a lane's previous lanes `(allows, preferred)`: keep the first that allows; a later allowed one replaces it only when
/// it has a preference mark (the lane's "open" test) the kept one lacks; a later allowed lane that does not replace it sets
/// "merge seen". Returns (kept, merge seen).
/// traffic-complete 6.7.
pub fn pick_previous(prev: &[(bool, bool)]) -> (Option<usize>, bool) {
    let mut kept: Option<usize> = None;
    let mut merge = false;
    for (i, &(allows, pref)) in prev.iter().enumerate() {
        if !allows {
            continue;
        }
        match kept {
            None => kept = Some(i),
            Some(k) => {
                // Correction 2026-12-10 (RQ-T3): merge seen only when this lane does not replace the kept one.
                if pref && !prev[k].1 {
                    kept = Some(i);
                } else {
                    merge = true;
                }
            }
        }
    }
    (kept, merge)
}

/// The preference mark of a previous lane (the lane's "open" test). traffic-complete 6.7 [code, RQ-T3]: bit 4 of its own lane
/// flag word clear; a prefab lane also needs both curve masks to share a bit with the complement of the prefab's blocked-curve
/// mask, and, with a controlled-node flag, its node entry in the node's active set. `prefab` is
/// `(masks, blocked, controlled_node_active)`; `controlled_node_active` is None when the prefab has no controlled-node flag.
pub fn lane_marked(flag_word: u32, prefab: Option<([u32; 2], u32, Option<bool>)>) -> bool {
    if flag_word & 0x10 != 0 {
        return false;
    }
    prefab.is_none_or(|(masks, blocked, node)| masks.iter().all(|m| m & !blocked != 0) && node.unwrap_or(true))
}

/// Junction-conflict-object ids used by the danger rules. traffic-complete 6.9 [code, RQ-T4].
pub const KIND_ROAD_BLOCK: u32 = 0xf000;
pub const KIND_JUNCTION_CONFLICT: u32 = 0x10000;
pub const KIND_CURVE: u32 = 0x13000;
pub const KIND_GATE: u32 = 0x14000;
pub const KIND_SINGLE_TRACK: u32 = 0x1a000;

/// The danger kind of a rule by type id (6.9, RQ-T4); `state` is the conflict object's mode, `v` a curve's curvature.
/// `live_entry` = [`live_entry`]; `linked_lane_vehicle` only matters for mode 2 with no own occupant.
pub fn danger_of(type_id: u32, state: u32, live_entry: bool, linked_lane_vehicle: bool, v: f32, has_trailer: bool) -> Danger {
    match type_id {
        KIND_ROAD_BLOCK => Danger::A,
        KIND_JUNCTION_CONFLICT => Danger::Group { state, live_entry, linked_lane_vehicle },
        KIND_CURVE => Danger::B { v, has_trailer },
        KIND_GATE => Danger::C,
        KIND_SINGLE_TRACK => Danger::D,
        _ => Danger::Other,
    }
}

/// "With a live entry" for the junction conflict object (6.9, RQ-T4): modes 0, 1, 3, 4, 5 count the object's own occupants plus
/// every participant record's; mode 2 reads only its own count, and a nonzero own count gives the default 5 / 5 window.
pub fn live_entry(mode: u32, own: u32, participants: u32) -> bool {
    if mode == 2 { own != 0 } else { own + participants != 0 }
}

/// A prepared vehicle matches a spot (6.1 step 3): ready, prepared for this rule, the lane allows the combination (6.6 step 5),
/// its region equals the spot's and its spawn conditions pass at the spot. The country is not compared.
pub fn cache_matches(ready: bool, entry_rule: usize, rule: usize, lane_allows: bool, entry_region: u32, spot_region: u32, conditions_pass: bool) -> bool {
    ready && entry_rule == rule && lane_allows && entry_region == spot_region && conditions_pass
}


/// Kind of a traffic rule for the danger window.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Danger {
    A,
    /// Light or sign group: state, a live entry present, and (for state 2) a linked lane's vehicle.
    Group { state: u32, live_entry: bool, linked_lane_vehicle: bool },
    /// Kind B with the rule value v; tested only for vehicles with a trailer.
    B { v: f32, has_trailer: bool },
    C,
    D,
    Other,
}

/// (behind, ahead) of the body window [rear - b, front + a], or None when not tested. traffic-complete 6.9, metres.
pub fn danger_window(k: Danger) -> Option<(f32, f32)> {
    match k {
        Danger::A | Danger::C => Some((20.0, 5.0)),
        Danger::Group { state, live_entry, linked_lane_vehicle } => Some(match (state, live_entry) {
            (0 | 1 | 3 | 5, true) => (5.0, 20.0),
            (4, true) => (5.0, 50.0),
            (2, false) if !linked_lane_vehicle => return None,
            _ => (5.0, 5.0),
        }),
        Danger::B { v, has_trailer } => (has_trailer && 1.0 / v.abs() < 60.0).then_some((0.0, 0.0)),
        Danger::D => Some((30.0, 30.0)),
        Danger::Other => None,
    }
}

/// A rule at `pos` along the path is inside the window of a body spanning [rear, front]. traffic-complete 6.9.
pub fn in_window(pos: f32, rear: f32, front: f32, w: (f32, f32)) -> bool {
    pos >= rear - w.0 && pos <= front + w.1
}

/// World-rule test radius in metres, 3D from the spawn position. traffic-complete 6.10: W0 100, W2 600, W7 90, other W 5,
/// X 60, W1 never tested.
pub fn world_rule_radius(kind: &str) -> Option<f32> {
    match kind {
        "W0" => Some(100.0),
        "W1" => None,
        "W2" => Some(600.0),
        "W7" => Some(90.0),
        "X" => Some(60.0),
        k if k.starts_with('W') => Some(5.0),
        _ => None,
    }
}

/// Convoy test for a vehicle that is not an escort: refused when the 3D distance to either convoy end is under 90 m (8100 m^2).
/// traffic-complete 6.10.
pub fn convoy_too_close(d2_to_ends: [f32; 2]) -> bool {
    d2_to_ends.iter().any(|&d| d < 8100.0)
}

/// One removal pass over the main list (a swap-remove list): a removal fills the slot with the last vehicle, which is tested in
/// the same visit. Returns the surviving list in its new order. traffic-complete 10.1.
pub fn removal_pass<T>(list: &mut Vec<T>, mut removable: impl FnMut(&T) -> bool) {
    let mut i = 0;
    while i < list.len() {
        if removable(&list[i]) {
            list.swap_remove(i);
        } else {
            i += 1;
        }
    }
}

/// Callers of the clear-everything routine. traffic-complete 10.4.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClearCaller {
    Teleport,
    SaveLoad,
    TimeSkip { clear_traffic: bool },
    MapUnload,
    ReplayStart,
    /// Multiplayer modes 2 to 5 in session states 6 to 9.
    MultiplayerSession,
}

/// (clear the list, clear pending and cache). traffic-complete 10.4.
pub fn clears(c: ClearCaller) -> (bool, bool) {
    match c {
        ClearCaller::MultiplayerSession => (false, true),
        ClearCaller::TimeSkip { clear_traffic } => (clear_traffic, clear_traffic),
        _ => (true, true),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn types_and_rule_string_3_1_3_2() {
        // traffic-complete 3.1, 3.2
        assert_eq!(types_asked(0b10101 | 1 << 45), vec![0, 2, 4]);
        let r = parse_rule_string(&["crossing_distance_min: 450", "ranged: true", "s_car_u"]).unwrap();
        assert_eq!((r.crossing_distance_min, r.ranged, r.vehicle.as_str(), r.lanes), (450.0, true, "s_car_u", [0.65, 0.30, 0.05]));
        assert_eq!(parse_rule_string(&["lanes: 0.5 0.3 0.2", "car urban"]).unwrap().lanes, [0.5, 0.3, 0.2]);
        assert!(parse_rule_string(&["lanes: 0.5 0.3", "car"]).is_none());
        assert!(parse_rule_string(&["lanes: 0.5 0.3 0.3", "car"]).is_none());
        assert!(parse_rule_string(&["ranged: yes", "car"]).is_none());
        assert!(parse_rule_string(&["ranged: true", ""]).is_none());
        assert!(parse_rule_string(&["context: true"]).is_none(), "no vehicle string");
        let t = parse_rule_string(&["train_car.cargo.box 4-7", "ranged: true"]).unwrap();
        assert!(!t.ranged, "lines after the vehicle string are not read");
    }

    #[test]
    fn crossing_look_ahead_3_7() {
        // traffic-complete 3.7
        // The spec's worked example (RQ-T2): start lane 200 m at 50 (rest 150), A 250 m, B 300 m holding the crossing:
        // d = 400 on entering B (B's own length not counted), shortfall 50.
        let mut lanes = vec![WalkLane { length: 250.0, crossing: false }, WalkLane { length: 300.0, crossing: true }].into_iter();
        assert_eq!(crossing_walk(450.0, 150.0, || lanes.next()), Walk::Crossing(50.0));
        // d = c exactly is still checked: shortfall 0.
        let mut eq = vec![WalkLane { length: 300.0, crossing: true }].into_iter();
        assert_eq!(crossing_walk(450.0, 450.0, || eq.next()), Walk::Crossing(0.0));
        let mut none = std::iter::empty::<WalkLane>();
        assert_eq!(crossing_walk(450.0, 50.0, || none.next()), Walk::DeadEnd);
        // A start lane longer than c with no successor ends unmarked (the successor test comes first).
        let mut none = std::iter::empty::<WalkLane>();
        assert_eq!(crossing_walk(450.0, 900.0, || none.next()), Walk::DeadEnd);
        let mut long = std::iter::repeat(WalkLane { length: 300.0, crossing: false });
        assert_eq!(crossing_walk(450.0, 50.0, || long.next()), Walk::Clear);
        // The point moves back across one predecessor, or clamps at 0 with none.
        let mut p = vec![200.0].into_iter();
        assert_eq!(shift_back(30.0, 100.0, || p.next()), (1, 130.0));
        assert_eq!(shift_back(30.0, 100.0, || None), (0, 0.0));
        assert_eq!(shift_back(130.0, 100.0, || None), (0, 30.0));
    }

    #[test]
    fn attempt_6_1_6_2() {
        // traffic-complete 6.1, 6.2
        assert!(pending_matches((1, 10.0, 3), 1, 11.0, Some(3)) && !pending_matches((1, 10.0, 3), 1, 11.01, Some(3)));
        assert!(pending_matches((1, 10.0, 3), 1, 10.5, None) && !pending_matches((1, 10.0, 3), 1, 10.5, Some(4)));
        // 27.91 item 5: no 1.05 s term while it is unread: R_eff = 1 / (1 / R + P).
        assert!((effective_rate(0.5, 0.0) - 0.5).abs() < 1e-6);
        assert!(effective_rate(0.5, 0.106) < effective_rate(0.5, 0.0));
    }

    #[test]
    fn lanes_behind_6_7() {
        // traffic-complete 6.7
        assert!(walks_behind(true, 29.0, 10.0) && !walks_behind(true, 30.0, 10.0) && !walks_behind(false, 1.0, 10.0));
        assert_eq!(pick_previous(&[(false, false), (true, false)]), (Some(1), false));
        assert_eq!(pick_previous(&[(true, false), (true, true)]), (Some(1), false), "a replacement leaves merge seen as it was");
        assert_eq!(pick_previous(&[(true, true), (true, false)]), (Some(0), true));
        assert_eq!(pick_previous(&[(false, true)]), (None, false));
    }

    #[test]
    fn danger_and_world_6_9_6_10() {
        // traffic-complete 6.9, 6.10
        assert_eq!(danger_window(Danger::A), Some((20.0, 5.0)));
        assert_eq!(danger_window(Danger::D), Some((30.0, 30.0)));
        assert_eq!(danger_window(Danger::Group { state: 0, live_entry: true, linked_lane_vehicle: false }), Some((5.0, 20.0)));
        assert_eq!(danger_window(Danger::Group { state: 4, live_entry: true, linked_lane_vehicle: false }), Some((5.0, 50.0)));
        assert_eq!(danger_window(Danger::Group { state: 2, live_entry: false, linked_lane_vehicle: false }), None);
        assert_eq!(danger_window(Danger::Group { state: 2, live_entry: false, linked_lane_vehicle: true }), Some((5.0, 5.0)));
        assert_eq!(danger_window(Danger::Group { state: 6, live_entry: false, linked_lane_vehicle: false }), Some((5.0, 5.0)));
        assert_eq!(danger_window(Danger::B { v: 0.05, has_trailer: true }), Some((0.0, 0.0)));
        assert_eq!(danger_window(Danger::B { v: 0.01, has_trailer: false }), None);
        assert_eq!(danger_window(Danger::B { v: 0.001, has_trailer: true }), None);
        assert!(in_window(24.0, 30.0, 40.0, (20.0, 5.0)) && !in_window(9.0, 30.0, 40.0, (20.0, 5.0)) && in_window(45.0, 30.0, 40.0, (20.0, 5.0)));
        assert_eq!((world_rule_radius("W0"), world_rule_radius("W1"), world_rule_radius("W2"), world_rule_radius("W7"), world_rule_radius("W5"), world_rule_radius("X")), (Some(100.0), None, Some(600.0), Some(90.0), Some(5.0), Some(60.0)));
        assert!(convoy_too_close([8099.0, 1e9]) && !convoy_too_close([8100.0, 9000.0]));
    }


    #[test]
    fn marks_kinds_and_cache_match_6_7_6_9_6_1() {
        // traffic-complete 6.7 (RQ-T3) preference mark.
        assert!(lane_marked(0, None) && !lane_marked(0x10, None));
        assert!(lane_marked(0, Some(([1, 2], 4, None))) && !lane_marked(0, Some(([1, 2], 3, None))));
        assert!(!lane_marked(0, Some(([1, 2], 0, Some(false)))) && lane_marked(0, Some(([1, 2], 0, Some(true)))));
        // traffic-complete 6.9 (RQ-T4).
        assert_eq!(danger_of(KIND_ROAD_BLOCK, 0, false, false, 0.0, false), Danger::A);
        assert_eq!(danger_of(KIND_SINGLE_TRACK, 0, false, false, 0.0, false), Danger::D);
        assert_eq!(danger_of(0x6000, 0, false, false, 0.0, false), Danger::Other);
        assert!(live_entry(3, 0, 1) && !live_entry(3, 0, 0) && !live_entry(2, 0, 4) && live_entry(2, 1, 0));
        // traffic-complete 6.1 step 3: country is not an input.
        assert!(cache_matches(true, 1, 1, true, 7, 7, true) && !cache_matches(true, 1, 1, true, 7, 8, true) && !cache_matches(false, 1, 1, true, 7, 7, true));
    }
    #[test]
    fn removal_and_clear_10_1_10_4() {
        // traffic-complete 10.1: a removal fills the slot with the last vehicle, tested in the same visit.
        let mut l = vec![1, 2, 3, 4, 5, 6];
        removal_pass(&mut l, |x| x % 2 == 0);
        assert_eq!(l, vec![1, 5, 3]);
        // traffic-complete 10.4
        assert_eq!(clears(ClearCaller::Teleport), (true, true));
        assert_eq!(clears(ClearCaller::MultiplayerSession), (false, true));
        assert_eq!(clears(ClearCaller::TimeSkip { clear_traffic: false }), (false, false));
        assert_eq!(clears(ClearCaller::TimeSkip { clear_traffic: true }), (true, true));
    }
}
