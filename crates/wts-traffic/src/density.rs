//! Spawn density rules (spec `traffic.md` 3.3, 3.4, 18.16; part A 3, 4). traffic-complete 4 (4.1 to 4.3 all here).
//!
//! `def/world/traffic_rules_spawn.sui` holds `traffic_rule_data` units with
//! `rule: "density"`, `str_params[]` (the vehicle type first) and
//! `num_params[]` triples (hour, frequency f, count limit n), plus an optional
//! `lanes: p0 p1 p2`. `def/world/traffic_lane.sii` lists each lane type's
//! `traffic_rules[]`.
//!
//! Ours, not stock: only the `car` and `truck` types are read (the traffic pool
//! has only those models), rules with `context` (company areas) are skipped,
//! and an area's "replace lane rules" flag is not read.

use std::collections::HashMap;

use wts_formats::defs::units;
use wts_formats::vfs::Vfs;

use crate::params as k;

/// The 40 vehicle-type bits of an access word (27.29).
const VEHICLE_BITS: u64 = (1 << 40) - 1;

/// `lanes:` default (part A 3.5).
pub const LANES_DEFAULT: [f32; 3] = [0.65, 0.30, 0.05];

#[derive(Clone, Debug, PartialEq)]
pub struct Rule {
    pub name: String,
    /// Truck speed class (truck*, bus, fire, medical).
    pub truck: bool,
    /// The vehicle type (`truck_light`) and the tag string after it (`tourist`, `urban !large_city`).
    pub vtype: String,
    pub tags: String,
    /// (hour, f, n) in file order (traffic-complete 4.1: not sorted).
    pub table: Vec<[f32; 3]>,
    pub lanes: [f32; 3],
    /// Rule-string flags (traffic-complete 3.2): `exclusive` and `ranged` feed 3.4 and 3.6.1.
    pub exclusive: bool,
    pub ranged: bool,
}

impl Rule {
    /// (f, n) at `hour` (0..24), cut to whole game minutes (traffic-complete 4.1).
    pub fn at(&self, hour: f32) -> (f32, f32) {
        self.at_minutes((hour.max(0.0) * 60.0 + 1e-3).floor() as u32)
    }

    /// traffic-complete 4.1 [code]: triples in file order; h = (whole game minutes mod 1440) / 60; for triple i and the
    /// next j (cyclic) take j.hour + 24 when it is <= i.hour and h + 24 when h < i.hour; the first i with h <= j.hour
    /// blends straight to j. No match: 0. One triple: constant.
    pub fn at_minutes(&self, minutes: u32) -> (f32, f32) {
        let t = &self.table;
        match t.len() {
            0 => (0.0, 0.0),
            1 => (t[0][1], t[0][2]),
            len => {
                let h = (minutes % 1440) as f32 / 60.0;
                for i in 0..len {
                    let (a, b) = (t[i], t[(i + 1) % len]);
                    let end = if b[0] <= a[0] { b[0] + 24.0 } else { b[0] };
                    let hh = if h < a[0] { h + 24.0 } else { h };
                    if hh <= end {
                        let u = (hh - a[0]) / (end - a[0]);
                        return (a[1] + (b[1] - a[1]) * u, a[2] + (b[2] - a[2]) * u);
                    }
                }
                (0.0, 0.0)
            }
        }
    }

    /// Kept only when some triple has a count limit above 0 (part A 3.1).
    pub fn active(&self) -> bool {
        self.table.iter().any(|x| x[2] > 0.0)
    }
}

/// `lanes: p0 p1 p2` (traffic-complete 4.1 [code]): exactly 3 numbers summing to 1 within 1e-5, else None.
pub fn parse_lanes(s: &str) -> Option<[f32; 3]> {
    let v: Vec<f32> = s.split_whitespace().map(|x| x.parse().ok()).collect::<Option<_>>()?;
    (v.len() == 3 && (v[0] + v[1] + v[2] - 1.0).abs() <= 1e-5).then(|| [v[0], v[1], v[2]])
}

/// Stock vehicle types without the tag `road` (traffic-complete 4.1 [data]): their rate cap and count cap are 1.0.
pub const NO_ROAD_TYPES: [&str; 10] = ["car_custom", "truck_custom", "bus_custom", "tram", "train", "train_wire", "train_custom", "escort_front", "escort_back", "special"];

/// The cap on g_traffic for a type (traffic-complete 4.1 [code]): 1.0 without `road`, none with it.
pub fn traffic_cap(vtype: &str) -> f32 {
    if NO_ROAD_TYPES.contains(&vtype) { 1.0 } else { f32::INFINITY }
}

/// M: the spawn-rate factor of the camera's ground speed (part A 3.3).
pub fn speed_factor(v: f32) -> f32 {
    let pts = k::SPAWN_FREQUENCY_SPEED_FACTORS;
    let mut prev = [0.0, 1.0];
    for p in pts {
        if v <= p[0] {
            return prev[1] + (p[1] - prev[1]) * ((v - prev[0]) / (p[0] - prev[0])).max(0.0);
        }
        prev = p;
    }
    prev[1]
}

/// traffic-complete 4.3 (G = trunc(50 g_traffic)).
/// `vehicle_spawn_count_limit` for a density setting `g` (part A 4).
pub fn global_limit(g: f32) -> usize {
    (k::MAX_VEHICLE_COUNT * g).max(0.0) as usize
}

/// A rule's count limit now: `min(trunc(max(1, min(g, cap)) n), G)` (part A 3.4).
pub fn count_limit(n: f32, g: f32, cap: f32, global: usize) -> usize {
    ((g.min(cap).max(1.0) * n).max(0.0) as usize).min(global)
}

/// The rules and which lane types carry them.
#[derive(Clone, Debug, Default)]
pub struct Density {
    pub rules: Vec<Rule>,
    /// Lane type (full unit name, `traffic_lane.road.local`) -> indices into `rules`.
    pub by_lane: HashMap<String, Vec<u16>>,
    /// Traffic Area rule token (`city_area`) -> density rules, and whether it marks the area urban.
    pub by_area: HashMap<String, (Vec<u16>, bool)>,
    /// Lane type (short unit name, `road.local`) -> its access word (spec 27.29, 27.30): the vehicle types it admits, bits 0 to 19.
    pub lane_access: HashMap<String, u64>,
    /// Vehicle type name (`car`, `truck_light`) -> its bit in an access word.
    pub type_bits: HashMap<String, usize>,
    /// Prefab curve access rule name (`trucks_only`, `rail_tram`, as the .ppd curve block names it; ConverterPIX `ppd_curve_t` and the SCS
    /// modding wiki prefab descriptor page) -> the curve's word (27.30 item 5: the rule folded onto the all-types word). Only rules whose
    /// vehicle bits differ from the all-types word are listed; a curve with no rule, or any other rule, admits every vehicle type.
    pub curve_access: HashMap<String, u64>,
}

impl Density {
    pub fn load(vfs: &Vfs) -> Density {
        let mut index = HashMap::new();
        let mut rules = Vec::new();
        for u in units(vfs, "def/world/traffic_rules_spawn.sui") {
            if u.get("rule").map(|r| r.trim().trim_matches('"')) != Some("density") {
                continue;
            }
            // traffic-complete 3.2: the `str_params[]` lines in file order go through the rule-string parse; a rule it
            // refuses is not loaded. Keyword attributes the unit holds outside the lines count as lines before them.
            let strip = |s: &str| s.split('#').next().unwrap_or("").trim().trim_matches('"').trim().to_string();
            let mut lines: Vec<String> = Vec::new();
            for key in ["crossing_distance_min", "lanes", "exclusive", "ranged", "context"] {
                if let Some(v) = u.get(key) {
                    lines.push(format!("{key}: {}", strip(v)));
                }
            }
            lines.extend(u.all("str_params").map(strip));
            let refs: Vec<&str> = lines.iter().map(String::as_str).collect();
            let Some(rs) = crate::attempt::parse_rule_string(&refs) else { continue };
            // Ours: company-area (`context`) rules are skipped (the pool has no depot spawns).
            if rs.context {
                continue;
            }
            let line = rs.vehicle.clone();
            let (kind, tags) = line.split_once(' ').map_or((line.clone(), String::new()), |(a, b)| (a.to_string(), b.trim().to_string()));
            // Road vehicles only: trams and trains spawn in trains.rs.
            if kind.starts_with("tram") || kind.starts_with("train") || tags.split_whitespace().any(|t| t == "context") {
                continue;
            }
            // Speed class (3.6 table): car for these, truck (truck*, bus, fire, medical) for the rest.
            let truck = !matches!(kind.as_str(), "car" | "car_custom" | "truck_light" | "police" | "escort_front" | "escort_back");
            let nums: Vec<f32> = u.all("num_params").filter_map(|s| s.split('#').next().and_then(|x| x.trim().parse().ok())).collect();
            let table: Vec<[f32; 3]> = nums.chunks_exact(3).map(|c| [c[0], c[1], c[2]]).collect();
            let rule = Rule { name: u.name.clone(), truck, vtype: kind, tags, table, lanes: rs.lanes, exclusive: rs.exclusive, ranged: rs.ranged };
            if rule.active() {
                index.insert(u.name.clone(), rules.len() as u16);
                rules.push(rule);
            }
        }
        // Rules expand through `additional_rules[]`, recursively (train-spawning.md Answers 1).
        let extra: HashMap<String, Vec<String>> = units(vfs, "def/world/traffic_rules.sii").iter().map(|u| (u.name.clone(), u.all("additional_rules").map(|r| r.trim().to_string()).collect())).collect();
        let expand = |roots: Vec<String>| {
            let (mut seen, mut stack) = (Vec::<String>::new(), roots);
            while let Some(r) = stack.pop() {
                if seen.contains(&r) || seen.len() > 256 {
                    continue;
                }
                stack.extend(extra.get(&r).into_iter().flatten().cloned());
                seen.push(r);
            }
            seen
        };
        let mut by_area = HashMap::new();
        for name in extra.keys() {
            let all = expand(vec![name.clone()]);
            let list: Vec<u16> = all.iter().filter_map(|r| index.get(r).copied()).collect();
            let urban = all.iter().any(|r| r == "traffic_rule.urban_area");
            if !list.is_empty() || urban {
                by_area.insert(name.trim_start_matches("traffic_rule.").to_string(), (list, urban));
            }
        }
        let mut by_lane = HashMap::new();
        for u in units(vfs, "def/world/traffic_lane.sii") {
            let list: Vec<u16> = expand(u.all("traffic_rules").map(|r| r.trim().to_string()).collect()).iter().filter_map(|r| index.get(r).copied()).collect();
            if !list.is_empty() {
                by_lane.insert(u.name.clone(), list);
            }
        }
        let access = wts_world::access_word::AccessDefs::load(vfs);
        let lane_access = access.lane_type_table().into_iter().collect();
        let type_bits = access.vehicles.iter().enumerate().map(|(i, v)| (v.name.clone(), i)).collect();
        let curve_access = access.rules.keys().filter_map(|n| { let w = access.trajectory_word(n, false); (w & VEHICLE_BITS != wts_world::access_word::TJ_DEFAULT_WORD & VEHICLE_BITS).then(|| (n.clone(), w)) }).collect();
        Density { rules, by_lane, by_area, lane_access, type_bits, curve_access }
    }

    pub fn is_empty(&self) -> bool {
        self.rules.is_empty()
    }
}

/// The spawn-lane draw on a point with `n` lanes (part A 3.5): 0 is the
/// outermost lane. `r`, `r2` uniform in [0, 1).
pub fn pick_lane(p: [f32; 3], n: u8, r: f32, r2: f32) -> u8 {
    if n <= 1 || r < p[0] {
        return 0;
    }
    if n == 2 {
        return 1;
    }
    if r < p[0] + p[1] {
        return 1;
    }
    if n == 3 { 2 } else { 2 + ((r2 * f32::from(n - 2)) as u8).min(n - 3) }
}

/// The rules of one spawn lane (traffic.md Answers 2026-12-08, A2): for each vehicle type that has an
/// area rule inside a covering Traffic Area, every lane rule of that type is dropped and the area rules of the
/// type stand alone. Lane rules of other types stay. `type_masks[t]` is the rule mask of vehicle type `t`.
pub fn merge_rules(lane: u32, area: u32, type_masks: &[u32]) -> u32 {
    let mut keep = lane;
    for &t in type_masks {
        if area & t != 0 {
            keep &= !t;
        }
    }
    keep | area
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rule(table: &[[f32; 3]]) -> Rule {
        let table = table.to_vec();
        Rule { name: String::new(), truck: false, vtype: "car".into(), tags: String::new(), table, lanes: LANES_DEFAULT, exclusive: false, ranged: false }
    }

    #[test]
    fn table_interpolates_and_wraps_24_hours() {
        // s_car_h: 7:00 0.4/30, 17:00 0.4/30, 0:00 0.2/15 (spec 3.3 table).
        let r = rule(&[[7.0, 0.4, 30.0], [17.0, 0.4, 30.0], [0.0, 0.2, 15.0]]);
        assert_eq!(r.at(12.0), (0.4, 30.0));
        assert_eq!(r.at(0.0), (0.2, 15.0));
        let (f, n) = r.at(3.5);
        assert!((f - 0.3).abs() < 1e-5 && (n - 22.5).abs() < 1e-4, "{f} {n}");
        // 17:00 -> 24:00 halfway is 20:30.
        let (f, n) = r.at(20.5);
        assert!((f - 0.3).abs() < 1e-5 && (n - 22.5).abs() < 1e-4, "{f} {n}");
        assert_eq!(rule(&[[0.0, 0.03, 1.0]]).at(9.0), (0.03, 1.0));
    }

    #[test]
    fn speed_factor_follows_the_points() {
        assert_eq!(speed_factor(0.0), 1.0);
        assert_eq!(speed_factor(5.556), 1.0);
        assert!((speed_factor(15.278) - 1.5).abs() < 1e-3);
        assert_eq!(speed_factor(100.0), 4.0);
    }

    #[test]
    fn area_rule_of_a_type_replaces_the_lane_rules_of_that_type() {
        // Rules: 0 s_car_h (lane), 1 s_truck_h (lane), 2 s_car_u (area), 3 s_medical_u (area).
        let types = [0b0101, 0b0010, 0b1000];
        assert_eq!(merge_rules(0b0011, 0b1100, &types), 0b1110, "s_car_h dropped, s_truck_h kept");
        assert_eq!(merge_rules(0b0011, 0, &types), 0b0011, "outside every area: lane rules only");
        assert_eq!(merge_rules(0b0011, 0b1000, &types), 0b1011, "an area with no car rule leaves s_car_h");
    }

    #[test]
    fn count_limit_cuts_and_caps() {
        // traffic-complete 4.3 and 4.2 (count limit of a rule); traffic-complete 4 (tables and limits)
        assert_eq!(global_limit(1.0), 50);
        assert_eq!(count_limit(22.5, 1.0, f32::INFINITY, 50), 22);
        assert_eq!(count_limit(40.0, 2.0, f32::INFINITY, 50), 50);
        assert_eq!(count_limit(3.0, 0.5, f32::INFINITY, 50), 3);
    }

    #[test]
    fn lane_draw_matches_the_spec() {
        let p = LANES_DEFAULT;
        assert_eq!(pick_lane(p, 1, 0.9, 0.0), 0);
        assert_eq!(pick_lane(p, 2, 0.5, 0.0), 0);
        assert_eq!(pick_lane(p, 2, 0.7, 0.0), 1);
        assert_eq!(pick_lane(p, 3, 0.9, 0.0), 1);
        assert_eq!(pick_lane(p, 3, 0.97, 0.0), 2);
        assert_eq!(pick_lane(p, 5, 0.97, 0.99), 4);
        assert_eq!(pick_lane([1.0, 0.0, 0.0], 3, 0.99, 0.0), 0);
    }
}

#[cfg(test)]
mod spec_4_1_tests {
    use super::*;

    fn r(table: &[[f32; 3]]) -> Rule {
        Rule { name: String::new(), truck: false, vtype: "car".into(), tags: String::new(), table: table.to_vec(), lanes: LANES_DEFAULT, exclusive: false, ranged: false }
    }

    #[test]
    fn s_car_u_values_match_the_4_1_table() {
        // traffic-complete 4.1 table: s_car_u 6 1.0 40; 12 0.6 40; 17 1.0 40; 0 0.2 25 -> 12:00 (0.6, 40), 03:00 (0.6, 32.5).
        let t = r(&[[6.0, 1.0, 40.0], [12.0, 0.6, 40.0], [17.0, 1.0, 40.0], [0.0, 0.2, 25.0]]);
        assert_eq!(t.at_minutes(720), (0.6, 40.0));
        let (f, n) = t.at_minutes(180);
        assert!((f - 0.6).abs() < 1e-5 && (n - 32.5).abs() < 1e-4, "{f} {n}");
    }

    #[test]
    fn s_car_h_at_0300_matches_the_4_1_table() {
        // 4.1 table: s_car_h at 03:00 is (0.2857, 21.43).
        let t = r(&[[7.0, 0.4, 30.0], [17.0, 0.4, 30.0], [0.0, 0.2, 15.0]]);
        let (f, n) = t.at_minutes(180);
        assert!((f - 0.2857).abs() < 1e-3 && (n - 21.43).abs() < 1e-2, "{f} {n}");
    }

    #[test]
    fn file_order_is_kept_not_sorted() {
        // 4.1: "triples in file order (not sorted)": a table out of order finds the first i whose h <= j.hour.
        let t = r(&[[17.0, 1.0, 10.0], [6.0, 0.0, 0.0]]);
        // i = 0: j = 6 -> 30; h = 20 -> inside 17..30; blend (20-17)/13 of the way to 0.
        let (f, _) = t.at_minutes(20 * 60);
        assert!((f - (1.0 - 3.0 / 13.0)).abs() < 1e-5, "{f}");
    }

    #[test]
    fn game_minutes_are_whole_and_wrap_a_day() {
        let t = r(&[[0.0, 0.0, 0.0], [12.0, 1.0, 10.0]]);
        assert_eq!(t.at_minutes(360), t.at_minutes(360 + 1440));
        let (f, _) = t.at(6.0 + 0.9 / 60.0); // 6 h 0.9 min: cut to 360 whole minutes
        assert!((f - 0.5).abs() < 1e-5, "{f}");
    }

    #[test]
    fn lanes_must_be_three_numbers_summing_to_one() {
        // 4.1: exactly 3 numbers summing to 1 within 1e-5, else the rule fails to load.
        assert_eq!(parse_lanes("0.5 0.3 0.2"), Some([0.5, 0.3, 0.2]));
        assert_eq!(parse_lanes("1 0 0"), Some([1.0, 0.0, 0.0]));
        assert_eq!(parse_lanes("0.5 0.3"), None);
        assert_eq!(parse_lanes("0.5 0.3 0.3"), None);
        assert_eq!(parse_lanes("0.5 0.3 x"), None);
        assert_eq!(parse_lanes("0.4 0.3 0.2 0.1"), None);
    }

    #[test]
    fn types_without_road_are_capped_at_one() {
        // 4.1: car_custom has no `road` tag, so g_traffic 2 gives rate and count limit factor 1.0; car has none.
        assert_eq!(traffic_cap("car_custom"), 1.0);
        assert_eq!(traffic_cap("special"), 1.0);
        assert_eq!(traffic_cap("car"), f32::INFINITY);
        assert_eq!(count_limit(3.0, 2.0, traffic_cap("car_custom"), 50), 3);
        assert_eq!(count_limit(3.0, 2.0, traffic_cap("car"), 50), 6);
    }
}
