//! Definitions the GPS graph reads: prefab descriptors (nav-node table, curves, spawn kinds), prefab
//! models (`gps_avoid`, `nav_mode`), road looks (lanes and their speed classes), country speed limits
//! (`.sii` and `.sui` country files), stop rules, ferry connections and the `map_data` navigation values.
//!
//! Sources: SCS modding wiki (unit files, prefab descriptor), `docs/formats/*.md`, spec
//! `route-advisor.md` 1.3-1.4, 2.1, 12.3 and `gps-complete.md` 2.5, 4.

use std::collections::{HashMap, HashSet};

use wts_formats::defs::{definitions, units};
use wts_formats::ppd;
use wts_formats::vfs::Vfs;
use wts_jobs::Jobs;

use super::cost::Params;
use super::ppdnav::{self, NavNode};

/// mph → m/s.
pub const MPH: f32 = 0.447_04;
/// km/h → m/s.
pub const KPH: f32 = 1.0 / 3.6;

/// One curve of a prefab descriptor, as the GPS needs it.
#[derive(Debug, Clone)]
pub struct Curve {
    pub start: [f32; 3],
    pub end: [f32; 3],
    pub start_rot: [f32; 4],
    pub end_rot: [f32; 4],
    pub flags: u32,
    pub semaphore: i32,
    /// The curve's traffic rule gives the stop wait (route-advisor 12.3).
    pub stop: bool,
}

/// A prefab model's navigation data.
#[derive(Debug, Clone)]
pub struct PrefabNav {
    /// Descriptor nodes: position and direction (model space).
    pub nodes: Vec<([f32; 3], [f32; 3])>,
    /// Output curve indices of each descriptor node (the nav curve runs into that node).
    pub outputs: Vec<Vec<u32>>,
    pub curves: Vec<Curve>,
    pub nav: Vec<NavNode>,
    /// Map points with nav flag 0x400 (prefab exits), model space.
    pub exits: Vec<[f32; 3]>,
    /// `gps_avoid: true` or a `nav_mode` naming avoid (section 4).
    pub avoid: bool,
    /// A spawn point of type 3 or 6 (route-advisor 1.4).
    pub special: bool,
}

/// A road look: the lane type of each lane, right side (first node → second) and left side.
#[derive(Debug, Clone, Default)]
pub struct LookLanes {
    pub right: Vec<String>,
    pub left: Vec<String>,
    /// The look has a `template_right` / `template_left` (14.6 step 3).
    pub template_right: bool,
    pub template_left: bool,
    /// Variants in file order: `lane_variants[]`, `template_variants_right[]`, `template_variants_left[]` (14.6 step 1).
    pub variants: Vec<Variant>,
}

/// A `road_template_variant` unit (14.6 step 1).
#[derive(Debug, Clone, Default)]
pub struct Variant {
    /// `lane_variant` token, 0 when absent.
    pub token: u64,
    /// `variant_names[]` and `model_variants[]` as tokens.
    pub names: Vec<u64>,
    pub right: Vec<String>,
    pub left: Vec<String>,
}

/// Truck speed limits (m/s) per country id.
#[derive(Debug, Clone, Default)]
pub struct Limits {
    /// (country, lane speed class) → (rural `limit`, `urban_limit`).
    pub by_class: HashMap<(u8, String), (f32, f32)>,
    /// country → lowest (rural, urban) over the truck lane classes.
    pub lowest: HashMap<u8, (f32, f32)>,
}

impl Limits {
    pub fn limit(&self, country: u8, class: &str, city: bool) -> Option<f32> {
        self.by_class.get(&(country, class.to_string())).map(|&(r, u)| if city { u } else { r })
    }
    pub fn lowest(&self, country: u8, city: bool) -> Option<f32> {
        self.lowest.get(&country).map(|&(r, u)| if city { u } else { r }).filter(|v| v.is_finite())
    }
}

/// A ferry connection unit `conn.<from>.<to>`: distance km and time minutes.
#[derive(Debug, Clone)]
pub struct FerryConn {
    pub from: String,
    pub to: String,
    pub km: f32,
    pub minutes: f32,
}

/// Everything besides the map items.
pub struct Defs {
    pub prefabs: HashMap<u64, PrefabNav>,
    pub looks: HashMap<u64, LookLanes>,
    /// Lane type → `speed_class` (`def/world/traffic_lane*.sii`).
    pub classes: HashMap<String, String>,
    pub limits: Limits,
    pub ferries: Vec<FerryConn>,
    pub params: Params,
}

fn num(u: &wts_formats::sii::Unit, key: &str) -> Option<f32> {
    u.get(key).and_then(|v| v.trim().parse::<f32>().ok())
}

/// A traffic rule name with its `traffic_rule.` prefix.
pub fn full_rule(name: &str) -> String {
    if name.starts_with("traffic_rule.") { name.to_string() } else { format!("traffic_rule.{name}") }
}

/// `traffic_rule_data` units whose `rule` is `stop`, or that list such a unit in `additional_rules[]`.
pub fn stop_rules(vfs: &Vfs) -> HashSet<String> {
    let mut rules: HashMap<String, (bool, Vec<String>)> = HashMap::new();
    for (_, u) in definitions(vfs, "def/world", "traffic_rules") {
        if u.kind != "traffic_rule_data" {
            continue;
        }
        let stop = u.get("rule").is_some_and(|r| r.trim().trim_matches('"') == "stop");
        let more = u.all("additional_rules").map(|r| full_rule(r.trim().trim_matches('"'))).collect();
        rules.insert(full_rule(&u.name), (stop, more));
    }
    fn is_stop(name: &str, rules: &HashMap<String, (bool, Vec<String>)>, seen: &mut HashSet<String>) -> bool {
        seen.insert(name.to_string()) && rules.get(name).is_some_and(|(stop, more)| *stop || more.iter().any(|m| is_stop(m, rules, seen)))
    }
    rules.keys().filter(|k| is_stop(k, &rules, &mut HashSet::new())).cloned().collect()
}

/// Country speed limits, truck units. Country ids come from both `.sii` and `.sui` country files
/// (spec 12 item 13); `imperial_units: true` values are mph.
pub fn limits(vfs: &Vfs) -> Limits {
    let mut out = Limits::default();
    let (files, _) = vfs.list("def/country");
    for f in files.iter().filter(|f| f.ends_with(".sii") || f.ends_with(".sui")) {
        let stem = f.split('.').next().unwrap_or(f);
        let us = units(vfs, &format!("def/country/{f}"));
        let Some(data) = us.iter().find(|u| u.get("country_id").is_some()) else { continue };
        let Some(id) = data.get("country_id").and_then(|v| v.trim().parse::<u32>().ok()) else { continue };
        let imperial = data.get("imperial_units").is_some_and(|v| v.trim() == "true");
        let scale = if imperial { MPH } else { KPH };
        for u in units(vfs, &format!("def/country/{stem}/speed_limits.sii")) {
            if u.get("vehicle_speed_class").map(str::trim) != Some("truck") {
                continue;
            }
            let col = |k: &str| u.all(k).map(|v| v.trim().parse::<f32>().unwrap_or(0.0) * scale).collect::<Vec<f32>>();
            let (rural, urban) = (col("limit"), col("urban_limit"));
            for (i, class) in u.all("lane_speed_class").enumerate() {
                let r = rural.get(i).copied().unwrap_or(0.0);
                let b = urban.get(i).copied().unwrap_or(0.0);
                out.by_class.insert((id as u8, class.trim().to_string()), (r, b));
                let low = out.lowest.entry(id as u8).or_insert((f32::INFINITY, f32::INFINITY));
                if r > 0.01 {
                    low.0 = low.0.min(r);
                }
                if b > 0.01 {
                    low.1 = low.1.min(b);
                }
            }
        }
    }
    out
}

/// `def/ferry/connection/*` units.
pub fn ferry_connections(vfs: &Vfs) -> Vec<FerryConn> {
    let (files, _) = vfs.list("def/ferry/connection");
    let mut out = Vec::new();
    for f in files.iter().filter(|f| f.ends_with(".sii")) {
        for u in units(vfs, &format!("def/ferry/connection/{f}")) {
            if u.kind != "ferry_connection" {
                continue;
            }
            let mut parts = u.name.split('.');
            if let (Some(_), Some(a), Some(b)) = (parts.next(), parts.next(), parts.next()) {
                out.push(FerryConn { from: a.to_string(), to: b.to_string(), km: num(&u, "distance").unwrap_or(0.0), minutes: num(&u, "time").unwrap_or(0.0) });
            }
        }
    }
    out.sort_by(|a, b| (&a.from, &a.to).cmp(&(&b.from, &b.to)));
    out
}

/// `map_data` navigation values over the defaults, and the map header's time compressions.
pub fn params(vfs: &Vfs, map: &str) -> Params {
    let mut p = Params::default();
    if let Some(u) = units(vfs, "def/map_data.sii").into_iter().find(|u| u.kind == "map_data") {
        let set = |k: &str, v: &mut f32| {
            if let Some(x) = num(&u, k) {
                *v = x;
            }
        };
        set("navigation_maximum_speed", &mut p.v_fast);
        set("navigation_roundabout_penalty", &mut p.roundabout);
        set("navigation_gps_avoid_additive_penalty", &mut p.gps_avoid);
        set("navigation_special_prefab_additive_penalty", &mut p.special);
        set("navigation_special_prefab_additive_penalty_city", &mut p.special_city);
        set("navigation_turn_back_length", &mut p.turn_back);
        set("navigation_prohibited_vehicle_type_penalty", &mut p.prohibited);
        for (prefix, s) in [("navigation_", &mut p.routing), ("navigation_time_", &mut p.time)] {
            set(&format!("{prefix}narrow_road_max_speed_usage"), &mut s.narrow_usage);
            set(&format!("{prefix}road_max_speed_usage"), &mut s.road_usage);
            set(&format!("{prefix}city_or_slowtime_speed_penalty"), &mut s.city_or_slow);
            set(&format!("{prefix}semaphore_wait_duration"), &mut s.semaphore);
            set(&format!("{prefix}stop_wait_duration"), &mut s.stop);
            set(&format!("{prefix}turn_own_side_duration"), &mut s.own_turn);
            set(&format!("{prefix}turn_oposite_side_duration"), &mut s.opposite_turn);
        }
    }
    if let Ok(bytes) = vfs.read(&format!("map/{map}.mbd")) {
        if let Ok(m) = wts_formats::map::files::Mbd::parse(&bytes) {
            if m.body.time_compression > 0.0 {
                p.tc_normal = m.body.time_compression;
            }
            if m.body.city_time_compression > 0.0 {
                p.tc_slow = m.body.city_time_compression;
            }
        }
    }
    p
}

/// Loads the definitions for the prefab models `models`.
pub fn load(vfs: &Vfs, jobs: &Jobs, map: &str, models: &[u64]) -> Defs {
    wts_trace::zone!("gps load defs");
    let stops = stop_rules(vfs);
    let prefab_units = definitions(vfs, "def/world", "prefab");
    let wanted: Vec<(u64, String, bool)> = models
        .iter()
        .filter_map(|&t| {
            let u = prefab_units.get(&wts_formats::token_text(t))?;
            let path = u.get("prefab_desc")?.trim().trim_matches('"').to_string();
            let avoid = u.get("gps_avoid").is_some_and(|v| v.trim() == "true") || u.get("nav_mode").is_some_and(|v| v.contains("avoid"));
            Some((t, path, avoid))
        })
        .collect();
    let parsed = jobs.map(&wanted, 4, &|(_, path, avoid)| -> Option<PrefabNav> {
        let bytes = vfs.read(path).ok()?;
        let desc = ppd::parse(&bytes).ok()?;
        let extras = ppd::curve_extras(&bytes).ok()?;
        let nav = ppdnav::parse(&bytes)?;
        let curves = desc
            .curves
            .iter()
            .zip(&extras)
            .map(|(c, x)| Curve { start: c.start, end: c.end, start_rot: c.start_rotation, end_rot: c.end_rotation, flags: c.flags, semaphore: x.semaphore_id, stop: !x.traffic_rule.is_empty() && stops.contains(&full_rule(&x.traffic_rule)) })
            .collect();
        Some(PrefabNav {
            nodes: desc.nodes.iter().map(|n| (n.position, n.direction)).collect(),
            outputs: desc.nodes.iter().map(|n| n.output_lanes.clone()).collect(),
            curves,
            nav,
            exits: desc.exits.clone(),
            avoid: *avoid,
            special: desc.spawn_points.iter().any(|s| s.kind == 3 || s.kind == 6),
        })
    });
    let prefabs = wanted.iter().zip(parsed).filter_map(|((t, _, _), p)| Some((*t, p?))).collect();
    let look_units = definitions(vfs, "def/world", "road_look");
    let lanes = |u: &wts_formats::sii::Unit, k: &str| u.all(k).map(|l| l.trim().trim_matches('"').to_string()).collect::<Vec<_>>();
    let looks = look_units
        .iter()
        .filter(|(_, u)| u.kind == "road_look")
        .map(|(token, u)| {
            let tok = |s: &str| wts_formats::token(s.trim().trim_matches('"'));
            let variants = ["lane_variants", "template_variants_right", "template_variants_left"]
                .iter()
                .flat_map(|k| u.all(k))
                .filter_map(|v| look_units.get(v.trim().trim_start_matches('.')))
                .map(|v| Variant {
                    token: v.get("lane_variant").map_or(0, tok),
                    names: v.all("variant_names").chain(v.all("model_variants")).map(tok).collect(),
                    right: lanes(v, "lanes_right"),
                    left: lanes(v, "lanes_left"),
                })
                .collect();
            let (template_right, template_left) = (u.get("template_right").is_some(), u.get("template_left").is_some());
            (wts_formats::token(token), LookLanes { right: lanes(u, "lanes_right"), left: lanes(u, "lanes_left"), template_right, template_left, variants })
        })
        .collect();
    let classes = definitions(vfs, "def/world", "traffic_lane").into_values().filter_map(|u| Some((u.name.clone(), u.get("speed_class")?.trim().to_string()))).collect();
    Defs { prefabs, looks, classes, limits: limits(vfs), ferries: ferry_connections(vfs), params: params(vfs, map) }
}
