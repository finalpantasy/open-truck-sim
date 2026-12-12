//! The mode-0 edge cost of the stock route planner ("Best", truck, time-based): `route-advisor.md`
//! 2.1-2.4, which the offer distance search uses (job-offers-answers.md 11). Per edge of our lane graph:
//! the cost the search minimizes and the scaled length D = tc x L it sums.
//!
//! Not applied: the post-load walk that adds the roundabout bit to ring prefabs lacking it
//! (format-unknowns A.4); truck-closed lanes are skipped by the search, not costed here. Our graph is per lane, stock's per item: a lane
//! change costs nothing here and adds no length. Prefab waits follow route-advisor.md 12.3: lights when
//! the prefab item has flag bit 19 and the curve a semaphore id, a stop when the curve's traffic rule is
//! (or lists in `additional_rules`) a `rule: "stop"` unit, turns from the blinker flags, own side = right.

use std::collections::{HashMap, HashSet};

use wts_formats::defs::units;
use wts_formats::vfs::Vfs;
use wts_nav::{Graph, curve, eflag, kind};

/// Stock `map_data` values (route-advisor.md 2.1), routing set, truck.
pub struct Params {
    /// The map header's `time_compression_normal` and `time_compresion_city` (rules.md 1.3.1): 20 and 3 in usa.mbd.
    pub tc_normal: f32,
    pub tc_city: f32,
    pub v_fast: f32,
    pub narrow_usage: f32,
    pub road_usage: f32,
    pub city_or_slow: f32,
    pub semaphore_wait: f32,
    pub stop_wait: f32,
    pub own_turn: f32,
    pub opposite_turn: f32,
    /// `navigation_gps_avoid_additive_penalty` (2.1).
    pub gps_avoid: f32,
    /// `navigation_turn_back_limit`, read as the roundabout multiplier (2.1, Q4): 2.0.
    pub roundabout: f32,
}

impl Default for Params {
    fn default() -> Self {
        Params { tc_normal: 20.0, tc_city: 3.0, v_fast: 30.6, narrow_usage: 0.8, road_usage: 0.9, city_or_slow: 0.25, semaphore_wait: 90.0, stop_wait: 60.0, own_turn: 15.0, opposite_turn: 45.0, gps_avoid: 20000.0, roundabout: 2.0 }
    }
}

const V_MIN: f32 = 2.78;
const V_UNKNOWN: f32 = 8.33;
/// Road flag word: GPS avoid (docs/formats/map-sectors.md).
const ROAD_GPS_AVOID: u32 = 1 << 28;
/// Prefab item flag bit 19: its curves' semaphores count in the route cost (route-advisor.md 12.3).
const PREFAB_LIGHTS: u32 = 1 << 19;

/// Truck speed limits per country id, m/s: by lane speed class (rural, urban), and the lowest of each column.
#[derive(Default)]
pub struct Limits {
    by_class: HashMap<(u8, String), (f32, f32)>,
    lowest: HashMap<u8, (f32, f32)>,
    /// Traffic rule tokens that give the stop wait (route-advisor.md 12.3).
    pub stop_rules: HashSet<String>,
}

/// A country id as a `u8`; 256 or more is skipped, not wrapped onto another country.
pub(crate) fn country_id(v: &str) -> Option<u8> {
    v.trim().parse::<u32>().ok().and_then(|v| u8::try_from(v).ok())
}

impl Limits {
    /// `def/country/<state>/speed_limits.sii`, truck units; values are mph (traffic.md 4).
    pub fn load(vfs: &Vfs) -> Limits {
        let mut out = Limits::default();
        let (files, _) = vfs.list("def/country");
        for f in files.iter().filter(|f| f.ends_with(".sii") || f.ends_with(".sui")) {
            let stem = f.rsplit_once('.').map_or(f.as_str(), |x| x.0);
            let Some(id) = units(vfs, &format!("def/country/{f}")).iter().find_map(|u| u.get("country_id").and_then(country_id)) else { continue };
            for u in units(vfs, &format!("def/country/{stem}/speed_limits.sii")).iter().filter(|u| u.name.ends_with(".truck")) {
                let num = |k: &str| u.all(k).map(|v| v.trim().parse::<f32>().unwrap_or(0.0) * 0.447_04).collect::<Vec<f32>>();
                let (rural, urban) = (num("limit"), num("urban_limit"));
                for (i, class) in u.all("lane_speed_class").enumerate() {
                    let r = rural.get(i).copied().unwrap_or(0.0);
                    let b = urban.get(i).copied().filter(|&v| v > 0.0).unwrap_or(r);
                    out.by_class.insert((id, class.trim().to_string()), (r, b));
                    let low = out.lowest.entry(id).or_insert((f32::INFINITY, f32::INFINITY));
                    if r > 0.01 {
                        low.0 = low.0.min(r);
                    }
                    if b > 0.01 {
                        low.1 = low.1.min(b);
                    }
                }
            }
        }
        out.stop_rules = stop_rules(vfs);
        out
    }
}

/// `traffic_rule_data` units of `def/world/traffic_rules.sii` whose `rule` is `stop`, or that list such
/// a unit in `additional_rules[]` (recursively), by token (route-advisor.md 12.3).
pub fn stop_rules(vfs: &Vfs) -> HashSet<String> {
    let rules: HashMap<String, (bool, Vec<String>)> = units(vfs, "def/world/traffic_rules.sii")
        .into_iter()
        .filter(|u| u.kind == "traffic_rule_data")
        .map(|u| {
            let stop = u.get("rule").is_some_and(|r| r.trim() == "stop");
            let more = u.all("additional_rules").map(|r| r.trim().trim_start_matches("traffic_rule.").to_string()).collect();
            (u.short_name().to_string(), (stop, more))
        })
        .collect();
    fn is_stop(name: &str, rules: &HashMap<String, (bool, Vec<String>)>, seen: &mut HashSet<String>) -> bool {
        seen.insert(name.to_string()) && rules.get(name).is_some_and(|(stop, more)| *stop || more.iter().any(|m| is_stop(m, rules, seen)))
    }
    rules.keys().filter(|k| is_stop(k, &rules, &mut HashSet::new())).cloned().collect()
}

/// `speed_class` of each `traffic_lane_data` (`def/world/traffic_lane.sii`), by lane type token.
pub fn lane_classes(vfs: &Vfs) -> HashMap<String, String> {
    wts_formats::defs::definitions(vfs, "def/world", "traffic_lane")
        .into_values()
        .filter_map(|u| Some((u.name.clone(), u.get("speed_class")?.trim().to_string())))
        .collect()
}

/// Per edge: (mode-0 cost, scaled length D). Ferry and train links: cost and D are their length.
pub fn costs(graph: &Graph, limits: &Limits, classes: &HashMap<String, String>, p: &Params) -> Vec<(f32, f32)> {
    graph
        .edges
        .iter()
        .enumerate()
        .map(|(i, e)| {
            // 2.2: L is the item curve (road centre line node to node, prefab nav curve).
            let l = graph.curve_len.get(i).copied().unwrap_or(e.length);
            if e.kind == kind::FERRY || e.kind == kind::TRAIN {
                return (l, l);
            }
            let slow = e.flags & eflag::SLOW_TIME != 0;
            let d = if slow { p.tc_city } else { p.tc_normal } * l;
            // 2.3 step 2: the base speed, the urban column in city (job-offers-answers 11.8 (1): slow-time
            // plus node bit 24 or the item city bit, eflag::IN_CITY).
            let city = e.flags & eflag::IN_CITY != 0;
            let col = |r: (f32, f32)| if city { r.1 } else { r.0 };
            let road_class = (e.kind == kind::ROAD && e.lane_type != u16::MAX).then(|| classes.get(graph.name(u32::from(e.lane_type)))).flatten();
            let mut v = match road_class {
                Some(class) => match limits.by_class.get(&(e.country, class.clone())).map(|&r| col(r)).filter(|&v| v > 0.01) {
                    Some(lim) => lim.clamp(V_MIN, p.v_fast),
                    None => p.v_fast.min(V_UNKNOWN),
                },
                None => match limits.lowest.get(&e.country).map(|&r| col(r)).filter(|v| v.is_finite()) {
                    Some(low) => p.v_fast.min(low).max(V_MIN),
                    None => p.v_fast.min(V_UNKNOWN),
                },
            };
            // 2.3 step 3: narrow = fewer than 2 lanes on the traversed side (1.3).
            let narrow = e.kind == kind::ROAD
                && graph.looks.get(usize::from(e.def)).is_some_and(|look| {
                    let right_side = (e.flags & eflag::REVERSE == 0) != (e.flags & eflag::LEFT_HAND != 0);
                    (if right_side { look.lanes_right } else { look.lanes_left }) < 2
                });
            v *= if narrow { p.narrow_usage } else { p.road_usage };
            if slow {
                v *= p.city_or_slow;
            }
            // 2.3 step 1: waits of a prefab traversal.
            let mut w = 0.0;
            if e.kind == kind::PREFAB {
                if e.semaphore >= 0 && graph.items.get(e.item as usize).is_some_and(|it| it.flags & PREFAB_LIGHTS != 0) {
                    w += p.semaphore_wait;
                }
                if e.traffic_rule != u16::MAX && limits.stop_rules.contains(graph.name(u32::from(e.traffic_rule)).trim_start_matches("traffic_rule.")) {
                    w += p.stop_wait;
                }
                if e.curve_flags & curve::RIGHT_BLINKER != 0 {
                    w += p.own_turn;
                }
                if e.curve_flags & curve::LEFT_BLINKER != 0 {
                    w += p.opposite_turn;
                }
            }
            let t = d / v + w;
            // 2.2 step 5: A = 20000 on a road with the GPS-avoid flag (road flag word bit 28,
            // job-offers-answers 11.5 (1)). Prefabs: stock sets no `nav_mode` and ignores the obsolete
            // `gps_avoid` (route-advisor 1.2), so none. Step 4: m = 2 on a roundabout prefab (11.8 (4)).
            let a = if e.kind == kind::ROAD && graph.items.get(e.item as usize).is_some_and(|it| it.flags & ROAD_GPS_AVOID != 0) { p.gps_avoid } else { 0.0 };
            let m = if e.flags & eflag::ROUNDABOUT != 0 { p.roundabout } else { 1.0 };
            let cost = l.max((m * d.max(p.v_fast * t) + a) / 3.0);
            (cost, d)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    #[test]
    fn country_id_over_255_is_skipped() {
        assert_eq!(super::country_id(" 7 "), Some(7));
        assert_eq!(super::country_id("255"), Some(255));
        assert_eq!(super::country_id("256"), None);
        assert_eq!(super::country_id("x"), None);
    }

    #[test]
    fn worked_example_rural_freeway() {
        // route-advisor.md 2.3 (tc 19 there): 55 mph freeway, no events: cost = 19 L x 30.6 / (24.6 x 0.9) / 3 = 8.77 L.
        let (l, v) = (100.0f32, 55.0 * 0.447_04f32 * 0.9);
        let d = 19.0 * l;
        let cost = l.max(d.max(30.6 * d / v) / 3.0);
        assert!((cost / l - 8.77).abs() < 0.02, "{}", cost / l);
    }
}

/// How each road edge's speed lookup in [`costs`] ends: class and limit found, class without a limit
/// for its country, no class (lowest of the country), nothing (the 8.33 m/s fallback); with up to five
/// examples of each miss (country id, lane type, class). For the install tests.
pub fn lookup_report(graph: &Graph, limits: &Limits, classes: &HashMap<String, String>) -> String {
    let (mut n, mut ex) = ([0usize; 4], [const { Vec::<String>::new() }; 4]);
    let mut seen = HashSet::new();
    for e in graph.edges.iter().filter(|e| e.kind == kind::ROAD) {
        let lane = if e.lane_type == u16::MAX { "-" } else { graph.name(u32::from(e.lane_type)) };
        let class = (e.lane_type != u16::MAX).then(|| classes.get(lane)).flatten();
        let k = match class {
            Some(c) if limits.by_class.contains_key(&(e.country, c.clone())) => 0,
            Some(_) => 1,
            None if limits.lowest.contains_key(&e.country) => 2,
            None => 3,
        };
        n[k] += 1;
        if k > 0 && ex[k].len() < 5 && seen.insert((k, e.country, lane.to_string())) {
            ex[k].push(format!("country {} lane {lane} class {}", e.country, class.map_or("-", |c| c.as_str())));
        }
    }
    let countries: std::collections::BTreeSet<u8> = limits.lowest.keys().copied().collect();
    format!(
        "roads: class+limit {}, class without limit {}, no class (country lowest) {}, fallback {}\nlimit countries {:?}; {} classes; {} lane types with a class\nclass without limit: {:?}\nno class: {:?}\nfallback: {:?}",
        n[0], n[1], n[2], n[3], countries, limits.by_class.len(), classes.len(), ex[1], ex[2], ex[3]
    )
}
