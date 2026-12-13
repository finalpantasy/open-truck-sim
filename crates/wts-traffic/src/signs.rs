//! Sign speed rules on road lanes (enforcement.md 9.27.2 items 2 to 10), shared by the player's truck limit
//! (`wts-app` truck_limit.rs) and the AI vehicles' posted-rule latch (`crate::posted`, traffic-complete 27.80).
//!
//! Reads the Sign items of one 4 km map sector and turns each sign's `speed_limit` rule (with its
//! `additional_rules`) into entries on the road lanes it attaches to. Each entry carries the class mask for the
//! player's truck, an AI car and an AI truck. Not built: the prefab lane-pick (a sign hosted by a prefab gets no rule).
use std::collections::HashMap;

use glam::{DQuat, DVec3};
use wts_formats::defs::{definitions, units};
use wts_formats::map::ItemData;
use wts_formats::map::items::SignValue;
use wts_formats::vfs::Vfs;
use wts_nav::{Graph, SECTOR_SIZE, kind};

/// 9.27.2 item 4: the host item is found within 20 m of the sign.
const HOST_SEARCH_M: f32 = 20.0;
/// 9.27.2 item 6: the first lane's point within 10.0 m of the sign (x, z).
const ATTACH_M: f64 = 10.0;
/// 9.27.2 item 7: cos 25 degrees between the sign's forward axis and the lane direction.
const ATTACH_DOT: f64 = 0.906_307_76;

/// The vehicle types a speed rule holds (traffic-complete 27.82 item 3): `str_params` tokens, and whether the rule starts from
/// every type (`num_params[1]` non-zero, "exclude") or from none. A token toggles every type whose name or any of whose tags equals it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Classes {
    pub tokens: Vec<String>,
    pub exclude: bool,
}

impl Classes {
    pub fn of(str_params: &[&str], exclude: bool) -> Classes {
        Classes { tokens: str_params.iter().map(|s| s.trim().trim_matches('"').to_string()).filter(|s| !s.is_empty()).collect(), exclude }
    }

    /// Whether a vehicle type with this `name` and `tags` (its own name is one of them) is in the rule's set. No tokens: every type.
    /// A type that matches two tokens is toggled twice (27.82 item 3 edge). `None` type (a vehicle with no traffic type) has no tags.
    pub fn holds(&self, name: &str, tags: &[String]) -> bool {
        if self.tokens.is_empty() {
            return true;
        }
        let toggles = self.tokens.iter().filter(|t| t.as_str() == name || tags.iter().any(|g| g == *t)).count();
        self.exclude ^ (toggles % 2 == 1)
    }
}

/// Vehicle types from `def/vehicle/traffic_vehicle_type.sii`: name (the unit's last part) to its tags, the name included (27.82 item 3).
pub type Types = HashMap<String, Vec<String>>;

pub fn load_types(vfs: &Vfs) -> Types {
    units(vfs, "def/vehicle/traffic_vehicle_type.sii")
        .iter()
        .filter(|u| u.kind == "traffic_vehicle_type")
        .map(|u| {
            let name = u.name.rsplit('.').next().unwrap_or("").to_string();
            let mut tags: Vec<String> = u.all("tags").map(|t| t.trim().trim_matches('"').to_string()).collect();
            tags.push(name.clone());
            (name, tags)
        })
        .collect()
}

/// The vehicle type the player's truck is (27.82 item 3: the type named `truck`).
pub const PLAYER_TYPE: &str = "truck";

/// One speed-rule entry on a road lane: its place along the lane, its limit in m/s (0 = `limit_end`) and its class set.
#[derive(Clone, Debug, PartialEq)]
pub struct SignEntry {
    pub lane: u32,
    pub s: f32,
    pub limit_mps: f32,
    pub classes: Classes,
}

/// One `traffic_rule_data` unit as far as speed rules go.
#[derive(Clone, Debug, Default)]
pub struct RuleUnit {
    speed: bool,
    /// `num_params[0]` in the country's unit (mph in ATS), 0 or less = none (`limit_end`).
    limit: f32,
    /// The vehicle types the unit holds.
    classes: Classes,
    additional: Vec<String>,
}

fn short(token: &str) -> &str {
    token.trim().trim_matches('"').rsplit_once("traffic_rule.").map_or(token.trim().trim_matches('"'), |p| p.1)
}

fn rule_book(vfs: &Vfs) -> HashMap<String, RuleUnit> {
    units(vfs, "def/world/traffic_rules.sii")
        .iter()
        .filter(|u| u.kind == "traffic_rule_data")
        .map(|u| {
            let nums: Vec<f32> = u.all("num_params").filter_map(|v| v.trim().parse().ok()).collect();
            let strs: Vec<&str> = u.all("str_params").collect();
            let exclude = nums.get(1).is_some_and(|v| *v != 0.0);
            let r = RuleUnit {
                speed: u.get("rule").is_some_and(|r| r.trim().trim_matches('"') == "speed_limit"),
                limit: nums.first().copied().unwrap_or(0.0),
                classes: Classes::of(&strs, exclude),
                additional: u.all("additional_rules").map(|a| short(a).to_string()).collect(),
            };
            (u.short_name().to_string(), r)
        })
        .collect()
}

/// 9.27.2 item 3: one entry per rule unit and per unit in its `additional_rules`, depth first; speed rules only.
fn speed_entries(book: &HashMap<String, RuleUnit>, token: &str, to_mps: f32, out: &mut Vec<(f32, Classes)>, depth: u32) {
    let Some(r) = book.get(token) else { return };
    if r.speed {
        out.push((if r.limit > 0.0 { r.limit * to_mps } else { 0.0 }, r.classes.clone()));
    }
    if depth < 8 {
        for a in &r.additional {
            speed_entries(book, a, to_mps, out, depth + 1);
        }
    }
}

/// The closest point of a lane to `p` in x, z: (distance along the lane, point, unit direction).
pub fn project(g: &Graph, edge: u32, p: [f64; 3]) -> Option<(f32, DVec3, DVec3)> {
    let e = &g.edges[edge as usize];
    let o = g.origin(e.sector);
    let pts: Vec<DVec3> = g.points[e.first_point as usize..e.first_point as usize + usize::from(e.point_count)].iter().map(|q| DVec3::new(o[0] + f64::from(q[0]), f64::from(q[1]), o[1] + f64::from(q[2]))).collect();
    let mut best: Option<(f64, f32, DVec3, DVec3)> = None;
    let mut run = 0.0f64;
    for w in pts.windows(2) {
        let d = w[1] - w[0];
        let len = d.length();
        if len <= 1e-6 {
            continue;
        }
        let t = (((p[0] - w[0].x) * d.x + (p[2] - w[0].z) * d.z) / (d.x * d.x + d.z * d.z).max(1e-12)).clamp(0.0, 1.0);
        let at = w[0] + d * t;
        let dist = (p[0] - at.x).hypot(p[2] - at.z);
        if best.is_none_or(|b| dist < b.0) {
            best = Some((dist, (run + len * t) as f32, at, d / len));
        }
        run += len;
    }
    best.map(|b| (b.1, b.2, b.3))
}

/// The definitions a sign rule needs: `traffic_rules.sii`, the sign templates and the sign models.
pub struct SignData {
    book: HashMap<String, RuleUnit>,
    templates: std::collections::BTreeMap<String, wts_formats::sii::Unit>,
    signs: std::collections::BTreeMap<String, wts_formats::sii::Unit>,
    pub types: Types,
}

impl SignData {
    pub fn load(vfs: &Vfs) -> SignData {
        SignData { book: rule_book(vfs), templates: definitions(vfs, "def/sign", "templates"), signs: wts_formats::defs::WorldDefs::load(vfs).signs, types: load_types(vfs) }
    }
}

/// What the worker hands back.

/// Reads the signs of one sector and attaches their speed rules to road lanes (9.27.2 items 2 to 10).
pub fn sector_entries(vfs: &Vfs, map: &str, g: &Graph, data: &SignData, sector: (i32, i32), to_mps: f32) -> anyhow::Result<Vec<SignEntry>> {
    let index = wts_world::map::MapIndex::open(vfs, map);
    let (x0, z0) = (f64::from(sector.0) * SECTOR_SIZE, f64::from(sector.1) * SECTOR_SIZE);
    let sectors: Vec<_> = index.sectors.iter().filter(|s| (s.x, s.z) == sector).collect();
    let jobs = wts_jobs::Jobs::new(1);
    let loaded = wts_world::map::load(vfs, &jobs, map, &sectors)?;
    let mut out = Vec::new();
    for item in &loaded.items {
        let ItemData::Sign(s) = &item.data else { continue };
        let (Some(p), Some(node)) = (loaded.node_pos(s.node_uid), loaded.node(s.node_uid)) else { continue };
        if p[0] < x0 || p[0] >= x0 + SECTOR_SIZE || p[2] < z0 || p[2] >= z0 + SECTOR_SIZE {
            continue;
        }
        // 9.27.2 item 2: the item-level record first (the item's rule override, then its template), no fallback to
        // the model when a template is set; with no template, the model's `traffic_rule`.
        let over = s.overrides.iter().filter(|o| o.id == u32::MAX).flat_map(|o| o.attributes.iter()).find_map(|a| match (&a.value, a.index) {
            (SignValue::Text(t), 0) => Some(t.to_string_lossy().to_string()),
            _ => None,
        });
        let template = s.override_template.to_string_lossy().to_string();
        let rule = if let Some(r) = over.filter(|r| r.contains("traffic_rule.")) {
            Some(short(&r).to_string())
        } else if !template.is_empty() {
            let name = template.split_once('.').map_or(template.as_str(), |p| p.1);
            data.templates.get(name).and_then(|t| t.get("path")).and_then(|path| units(vfs, path).into_iter().find(|u| u.kind == "sign_template")).and_then(|u| u.get("traffic_rule").map(|r| short(r).to_string()))
        } else {
            data.signs.get(&s.model.to_string()).and_then(|u| u.get("traffic_rule")).map(|r| short(r).to_string())
        };
        let Some(rule) = rule.filter(|r| !r.is_empty() && r != "null") else { continue };
        let mut made = Vec::new();
        speed_entries(&data.book, &rule, to_mps, &mut made, 0);
        if made.is_empty() {
            continue;
        }
        // Items 4 to 7: the host, the nearest lane within 10 m, facing the lane within 25 degrees.
        let Some(host) = g.nearest(p, 1.0).filter(|h| h.distance <= HOST_SEARCH_M) else { continue };
        let he = g.edges[host.edge as usize];
        if he.kind != kind::ROAD {
            continue; // prefab lane-pick not built (module doc)
        }
        let Some((_, at, dir)) = project(g, host.edge, p) else { continue };
        if (at.x - p[0]).hypot(at.z - p[2]) > ATTACH_M {
            continue;
        }
        let q = DQuat::from_xyzw(f64::from(node.rotation[1]), f64::from(node.rotation[2]), f64::from(node.rotation[3]), f64::from(node.rotation[0])).normalize();
        let fwd = (q * DVec3::NEG_Z).normalize_or_zero();
        if fwd.dot(dir) < ATTACH_DOT {
            continue;
        }
        // Items 5 and 10 (9.28.1 pass 15 item a): the lanes of the same road item and carriageway (same direction).
        let lo = host.edge.saturating_sub(16);
        let hi = (host.edge + 16).min(g.edges.len().saturating_sub(1) as u32);
        for id in lo..=hi {
            let e = &g.edges[id as usize];
            if e.item != he.item || e.kind != kind::ROAD {
                continue;
            }
            let Some((s_at, _, d)) = project(g, id, p) else { continue };
            if d.dot(dir) <= 0.0 {
                continue;
            }
            for (limit_mps, classes) in &made {
                out.push(SignEntry { lane: id, s: s_at.clamp(0.0, e.length), limit_mps: *limit_mps, classes: classes.clone() });
            }
        }
    }
    Ok(out)
}


/// Every speed-rule entry of the sectors that cover the square `centre` +- `half` m (x, z), for the AI latch in a headless run.
/// A sector that cannot be read is reported on stderr and skipped.
pub fn square_entries(vfs: &Vfs, map: &str, g: &Graph, centre: [f64; 2], half: f64, to_mps: f32) -> (Vec<SignEntry>, Types) {
    let data = SignData::load(vfs);
    let cell = |v: f64| (v / SECTOR_SIZE).floor() as i32;
    let mut out = Vec::new();
    for sx in cell(centre[0] - half)..=cell(centre[0] + half) {
        for sz in cell(centre[1] - half)..=cell(centre[1] + half) {
            match sector_entries(vfs, map, g, &data, (sx, sz), to_mps) {
                Ok(list) => out.extend(list),
                Err(e) => eprintln!("posted rules: sector ({sx}, {sz}) not read: {e:#}"),
            }
        }
    }
    (out, data.types)
}
