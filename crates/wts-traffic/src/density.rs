//! Spawn density rules (spec `traffic.md` 3.3, 3.4, 18.16; part A 3, 4).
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
    /// (hour, f, n), sorted by hour.
    pub table: Vec<[f32; 3]>,
    pub lanes: [f32; 3],
}

impl Rule {
    /// (f, n) at `hour` (0..24): linear between triples, wrapping 24 h.
    pub fn at(&self, hour: f32) -> (f32, f32) {
        let t = &self.table;
        match t.len() {
            0 => (0.0, 0.0),
            1 => (t[0][1], t[0][2]),
            len => {
                let h = hour.rem_euclid(24.0);
                // The triple at or before `h` (the last one when `h` is before the first).
                let i = t.iter().rposition(|x| x[0] <= h).unwrap_or(len - 1);
                let (a, b) = (t[i], t[(i + 1) % len]);
                let start = if a[0] <= h { a[0] } else { a[0] - 24.0 };
                let mut end = b[0];
                while end <= start {
                    end += 24.0;
                }
                let u = (h - start) / (end - start);
                (a[1] + (b[1] - a[1]) * u, a[2] + (b[2] - a[2]) * u)
            }
        }
    }

    /// Kept only when some triple has a count limit above 0 (part A 3.1).
    pub fn active(&self) -> bool {
        self.table.iter().any(|x| x[2] > 0.0)
    }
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
}

impl Density {
    pub fn load(vfs: &Vfs) -> Density {
        let mut index = HashMap::new();
        let mut rules = Vec::new();
        for u in units(vfs, "def/world/traffic_rules_spawn.sui") {
            if u.get("rule").map(|r| r.trim().trim_matches('"')) != Some("density") {
                continue;
            }
            if u.get("context").is_some_and(|c| c.trim() == "true") {
                continue;
            }
            // The first str_param that is not a `key: value` line names the type and its tags (train-spawning.md 5).
            let Some(line) = u.all("str_params").map(|s| s.split('#').next().unwrap_or("").trim().trim_matches('"').to_string()).find(|s| !s.contains(':')) else { continue };
            let (kind, tags) = line.split_once(' ').map_or((line.clone(), String::new()), |(a, b)| (a.to_string(), b.trim().to_string()));
            // Road vehicles only: trams and trains spawn in trains.rs.
            if kind.starts_with("tram") || kind.starts_with("train") || tags.split_whitespace().any(|t| t == "context") {
                continue;
            }
            // Speed class (3.6 table): car for these, truck (truck*, bus, fire, medical) for the rest.
            let truck = !matches!(kind.as_str(), "car" | "car_custom" | "truck_light" | "police" | "escort_front" | "escort_back");
            let nums: Vec<f32> = u.all("num_params").filter_map(|s| s.split('#').next().and_then(|x| x.trim().parse().ok())).collect();
            let mut table: Vec<[f32; 3]> = nums.chunks_exact(3).map(|c| [c[0], c[1], c[2]]).collect();
            table.sort_by(|a, b| a[0].total_cmp(&b[0]));
            let lanes = u.get("lanes").and_then(|l| {
                let v: Vec<f32> = l.split('#').next()?.split_whitespace().filter_map(|x| x.parse().ok()).collect();
                (v.len() == 3).then(|| [v[0], v[1], v[2]])
            });
            let rule = Rule { name: u.name.clone(), truck, vtype: kind, tags, table, lanes: lanes.unwrap_or(LANES_DEFAULT) };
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
        Density { rules, by_lane, by_area }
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
        let mut table = table.to_vec();
        table.sort_by(|a, b| a[0].total_cmp(&b[0]));
        Rule { name: String::new(), truck: false, vtype: "car".into(), tags: String::new(), table, lanes: LANES_DEFAULT }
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
