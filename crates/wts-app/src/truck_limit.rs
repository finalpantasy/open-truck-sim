//! Truck limit data (enforcement.md 9.27.2 sign rules onto lanes, 9.23 stored limit S, 9.19.2 country cap): the
//! per-frame L the rules hook hands to `wts_rules` as `speed_limit_mps`, and the HUD limit sign.
//!
//! A worker thread reads the Sign items of the 4 km map sectors around the truck, turns each sign's `speed_limit`
//! rule (with its `additional_rules`) into entries on the road lanes it attaches to, and builds the lane graph's
//! predecessor lists once. The frame step only reads what the worker finished; it never waits on it.
//!
//! Not built (open, named in the report): the prefab lane-pick (a sign hosted by a prefab gets no rule here),
//! `traffic_rule_lane_count` (all same-carriageway lanes get the rule), the 9.27.2 item 9 pruning, the urban lane
//! bit 20 source (9.13: every lane is taken as rural), country rules on the path, and the 3 s hold before a re-snap
//! to a lane without speed-class bits.

use std::collections::{HashMap, HashSet};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::Arc;

use glam::{DQuat, DVec3};
use wts_formats::defs::{definitions, units};
use wts_formats::map::ItemData;
use wts_formats::map::items::SignValue;
use wts_formats::vfs::Vfs;
use wts_nav::{Graph, SECTOR_SIZE, kind, link};
use wts_rules::enforcement::HudLimit;
use wts_rules::truck_limit::{CountryLimit, Entry, Latch, Move, lookup_on_lane, rule_applies, truck_limit};

/// 9.27.2 item 4: the host item is found within 20 m of the sign.
const HOST_SEARCH_M: f32 = 20.0;
/// 9.27.2 item 6: the first lane's point within 10.0 m of the sign (x, z).
const ATTACH_M: f64 = 10.0;
/// 9.27.2 item 7: cos 25 degrees between the sign's forward axis and the lane direction.
const ATTACH_DOT: f64 = 0.906_307_76;
/// The lane under the truck: stock's nearest-lane fallback reach of the item lookup (rules.md 1.3.1 step 3).
const REACH_M: f32 = 3.125;

/// One `traffic_rule_data` unit as far as speed rules go.
#[derive(Clone, Debug, Default)]
pub(crate) struct RuleUnit {
    speed: bool,
    /// `num_params[0]` in the country's unit (mph in ATS), 0 or less = none (`limit_end`).
    limit: f32,
    applies: bool,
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
                applies: rule_applies(&strs, exclude),
                additional: u.all("additional_rules").map(|a| short(a).to_string()).collect(),
            };
            (u.short_name().to_string(), r)
        })
        .collect()
}

/// 9.27.2 item 3: one entry per rule unit and per unit in its `additional_rules`, depth first; speed rules only.
fn speed_entries(book: &HashMap<String, RuleUnit>, token: &str, to_mps: f32, out: &mut Vec<(f32, bool)>, depth: u32) {
    let Some(r) = book.get(token) else { return };
    if r.speed {
        out.push((if r.limit > 0.0 { r.limit * to_mps } else { 0.0 }, r.applies));
    }
    if depth < 8 {
        for a in &r.additional {
            speed_entries(book, a, to_mps, out, depth + 1);
        }
    }
}

/// The closest point of a lane to `p` in x, z: (distance along the lane, point, unit direction).
fn project(g: &Graph, edge: u32, p: [f64; 3]) -> Option<(f32, DVec3, DVec3)> {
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
pub(crate) struct SignData {
    book: HashMap<String, RuleUnit>,
    templates: std::collections::BTreeMap<String, wts_formats::sii::Unit>,
    signs: std::collections::BTreeMap<String, wts_formats::sii::Unit>,
}

impl SignData {
    pub(crate) fn load(vfs: &Vfs) -> SignData {
        SignData { book: rule_book(vfs), templates: definitions(vfs, "def/sign", "templates"), signs: wts_formats::defs::WorldDefs::load(vfs).signs }
    }
}

/// What the worker hands back.
enum Done {
    Preds(Vec<u32>, Vec<u32>),
    Entries(Vec<(u32, f32, f32, bool)>),
}

/// Reads the signs of one sector and attaches their speed rules to road lanes (9.27.2 items 2 to 10).
pub(crate) fn sector_entries(vfs: &Vfs, map: &str, g: &Graph, data: &SignData, sector: (i32, i32), to_mps: f32) -> Vec<(u32, f32, f32, bool)> {
    let index = wts_world::map::MapIndex::open(vfs, map);
    let (x0, z0) = (f64::from(sector.0) * SECTOR_SIZE, f64::from(sector.1) * SECTOR_SIZE);
    let sectors: Vec<_> = index.sectors.iter().filter(|s| (s.x, s.z) == sector).collect();
    let jobs = wts_jobs::Jobs::new(1);
    let Ok(loaded) = wts_world::map::load(vfs, &jobs, map, &sectors) else { return Vec::new() };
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
        let hi = (host.edge + 16).min(g.edges.len() as u32 - 1);
        for id in lo..=hi {
            let e = &g.edges[id as usize];
            if e.item != he.item || e.kind != kind::ROAD {
                continue;
            }
            let Some((s_at, _, d)) = project(g, id, p) else { continue };
            if d.dot(dir) <= 0.0 {
                continue;
            }
            for &(limit, applies) in &made {
                out.push((id, s_at.clamp(0.0, e.length), limit, applies));
            }
        }
    }
    out
}

fn predecessors(g: &Graph) -> (Vec<u32>, Vec<u32>) {
    let n = g.edges.len();
    let mut count = vec![0u32; n + 1];
    for e in g.edges.iter() {
        for &v in &g.succ[e.succ_start as usize..e.succ_start as usize + usize::from(e.succ_count)] {
            if v >> link::SHIFT == link::CONTINUE {
                count[link::edge(v) as usize + 1] += 1;
            }
        }
    }
    for i in 0..n {
        count[i + 1] += count[i];
    }
    let mut fill = count.clone();
    let mut list = vec![0u32; count[n] as usize];
    for (id, e) in g.edges.iter().enumerate() {
        for &v in &g.succ[e.succ_start as usize..e.succ_start as usize + usize::from(e.succ_count)] {
            if v >> link::SHIFT == link::CONTINUE {
                let t = link::edge(v) as usize;
                list[fill[t] as usize] = id as u32;
                fill[t] += 1;
            }
        }
    }
    (count, list)
}

/// The per-frame L writer with its data.
pub struct TruckLimit {
    tx: Sender<(i32, i32)>,
    rx: Receiver<Done>,
    asked: HashSet<(i32, i32)>,
    entries: HashMap<u32, Vec<Entry>>,
    preds: (Vec<u32>, Vec<u32>),
    country: wts_traffic::limits::Limits,
    latch: Latch,
    /// Country context: (country id, lane speed class) of the last road lane held (9.23.1 item 2).
    context: Option<(u8, &'static str)>,
    pub last: f32,
}

impl TruckLimit {
    /// Starts the worker. `miles`: rule and table values are mph (ATS).
    pub fn start(vfs: Arc<Vfs>, map: String, graph: Arc<Graph>, miles: bool) -> TruckLimit {
        let (tx, wrx) = channel::<(i32, i32)>();
        let (wtx, rx) = channel::<Done>();
        let country = wts_traffic::limits::Limits::load(&vfs, miles);
        let to_mps = if miles { 0.447_04 } else { 1.0 / 3.6 };
        let _ = std::thread::Builder::new().name("truck-limit".into()).spawn(move || {
            let (c, l) = predecessors(&graph);
            if wtx.send(Done::Preds(c, l)).is_err() {
                return;
            }
            let data = SignData::load(&vfs);
            while let Ok(sector) = wrx.recv() {
                if wtx.send(Done::Entries(sector_entries(&vfs, &map, &graph, &data, sector, to_mps))).is_err() {
                    return;
                }
            }
        });
        TruckLimit { tx, rx, asked: HashSet::new(), entries: HashMap::new(), preds: (Vec::new(), Vec::new()), country, latch: Latch::default(), context: None, last: 0.0 }
    }

    /// No worker: the caller adds the entries ([`TruckLimit::add`]); the predecessor lists are built here.
    pub(crate) fn without_worker(vfs: &Vfs, graph: &Graph, miles: bool) -> TruckLimit {
        let (tx, _) = channel::<(i32, i32)>();
        let (_, rx) = channel::<Done>();
        TruckLimit { tx, rx, asked: HashSet::new(), entries: HashMap::new(), preds: predecessors(graph), country: wts_traffic::limits::Limits::load(vfs, miles), latch: Latch::default(), context: None, last: 0.0 }
    }

    /// Adds entries read by [`sector_entries`] (the worker's, or a test's).
    pub fn add(&mut self, list: Vec<(u32, f32, f32, bool)>) {
        for (lane, s, limit_mps, applies) in list {
            let v = self.entries.entry(lane).or_default();
            v.push(Entry { s, limit_mps, applies });
            v.sort_by(|a, b| a.s.total_cmp(&b.s));
        }
    }

    fn take(&mut self) {
        while let Ok(d) = self.rx.try_recv() {
            match d {
                Done::Preds(c, l) => self.preds = (c, l),
                Done::Entries(list) => self.add(list),
            }
        }
    }

    /// 9.23.2: the nearest applying entry at or behind `s` on the lane, then back through the lanes behind it while
    /// there is exactly one (a merge stops the walk: which branch stock follows there is not read).
    fn lookup(&self, lane: u32, s: f32) -> f32 {
        let at = |l: u32, s: f32| self.entries.get(&l).and_then(|v| lookup_on_lane(v, s));
        if let Some(v) = at(lane, s) {
            return if v > 0.0 { v } else { -1.0 };
        }
        let (c, l) = &self.preds;
        let mut cur = lane;
        let mut seen = 0usize;
        while (cur as usize) + 1 < c.len() && seen < c.len() {
            let (a, b) = (c[cur as usize] as usize, c[cur as usize + 1] as usize);
            if b - a != 1 {
                break;
            }
            cur = l[a];
            if cur == lane {
                break;
            }
            if let Some(v) = at(cur, f32::INFINITY) {
                return if v > 0.0 { v } else { -1.0 };
            }
            seen += 1;
        }
        -1.0
    }

    /// One frame at truck position `p`: L in m/s (0 none, -1 a no-limit lane).
    pub fn frame(&mut self, g: &Graph, p: [f64; 3]) -> f32 {
        self.take();
        let sector = ((p[0] / SECTOR_SIZE).floor() as i32, (p[2] / SECTOR_SIZE).floor() as i32);
        for dz in -1..=1 {
            for dx in -1..=1 {
                let k = (sector.0 + dx, sector.1 + dz);
                if self.asked.insert(k) {
                    let _ = self.tx.send(k);
                }
            }
        }
        let Some(h) = g.nearest(p, 1.0).filter(|h| h.distance <= REACH_M) else {
            self.latch.lost();
            self.last = truck_limit(-1.0, None, false, HudLimit::Automatic, false);
            return self.last;
        };
        let s = project(g, h.edge, p).map_or(h.s, |x| x.0);
        let e = &g.edges[h.edge as usize];
        let how = if self.context.is_none() {
            Move::Resnap
        } else {
            let held = self.held_lane();
            if held == Some(h.edge) {
                Move::Along
            } else if held.is_some_and(|l| {
                let he = &g.edges[l as usize];
                g.succ[he.succ_start as usize..he.succ_start as usize + usize::from(he.succ_count)].iter().any(|&v| v >> link::SHIFT == link::CONTINUE && link::edge(v) == h.edge)
            }) {
                Move::Next
            } else {
                Move::Resnap
            }
        };
        if e.kind == kind::ROAD && e.lane_type != u16::MAX && e.country != 0 {
            self.context = Some((e.country, wts_nav::build::speed_class(&g.names[usize::from(e.lane_type)])));
        } else if self.context.is_none() {
            self.context = Some((0, "local_road"));
        }
        let empty: [Entry; 0] = [];
        let list: &[Entry] = self.entries.get(&h.edge).map_or(&empty, |v| v.as_slice());
        let mut latch = self.latch;
        let stored = latch.step(h.edge, s, how, list, || self.lookup(h.edge, s));
        self.latch = latch;
        let country = self.context.filter(|c| c.0 != 0).map(|(id, class)| {
            let t = self.country.get(id, class).1;
            CountryLimit { rural: t.rural, urban: t.urban, max: t.max }
        });
        self.last = truck_limit(stored, country, false, HudLimit::Automatic, false);
        self.last
    }

    fn held_lane(&self) -> Option<u32> {
        self.latch.lane()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GAME: &str = "F:/Steam/steamapps/common/American Truck Simulator";

    /// The point `s` metres along a lane.
    fn point_at(g: &Graph, edge: u32, s: f32) -> [f64; 3] {
        let e = &g.edges[edge as usize];
        let o = g.origin(e.sector);
        let pts: Vec<DVec3> = g.points[e.first_point as usize..e.first_point as usize + usize::from(e.point_count)].iter().map(|q| DVec3::new(o[0] + f64::from(q[0]), f64::from(q[1]), o[1] + f64::from(q[2]))).collect();
        let mut left = f64::from(s);
        for w in pts.windows(2) {
            let len = (w[1] - w[0]).length();
            if left <= len {
                let p = w[0] + (w[1] - w[0]) * (left / len.max(1e-9));
                return [p.x, p.y, p.z];
            }
            left -= len;
        }
        let p = pts[pts.len() - 1];
        [p.x, p.y, p.z]
    }

    /// Drives the lane under `from` forward 1 m a step (first CONTINUE successor at each lane end) until `until` says
    /// stop; returns L at that point.
    fn drive(t: &mut TruckLimit, g: &Graph, from: [f64; 3], until: impl Fn([f64; 3]) -> bool) -> f32 {
        let h = g.nearest(from, 1.0).expect("a lane at the start");
        eprintln!("start lane {} item {:#x} at {:?}", h.edge, g.items[g.edges[h.edge as usize].item as usize].uid, h.position);
        let (mut lane, mut s) = (h.edge, project(g, h.edge, from).unwrap().0);
        for _ in 0..2000 {
            let p = point_at(g, lane, s);
            let l = t.frame(g, p);
            if until(p) {
                return l;
            }
            s += 1.0;
            if s > g.edges[lane as usize].length {
                let e = &g.edges[lane as usize];
                let next = g.succ[e.succ_start as usize..e.succ_start as usize + usize::from(e.succ_count)].iter().find(|&&v| v >> link::SHIFT == link::CONTINUE).copied();
                let Some(v) = next else { return l };
                (lane, s) = (link::edge(v), 0.0);
            }
        }
        panic!("did not reach the stop point");
    }

    /// rules-complete.md 6.2 CHK-FINE-02 reader 2026-12-12: the 13c camera at (17441, -19270) on Iowa freeway item
    /// 0x54202e3da6230033 fines with L = 55 mph = 24.5872 m/s. Source: the item-override rule `limit_55` of the two
    /// signs 38 to 42 m before it (enforcement.md 9.23.1 item 3, 9.27.2), not the lane class (freeway, 70 mph).
    /// Without the sign entries the same drive gives the Iowa truck freeway `limit` 70 mph = 31.2928 m/s.
    #[test]
    fn chk_fine_02_camera_limit_is_the_55_sign_not_the_freeway_70() {
        let game = std::path::Path::new(GAME);
        if !game.exists() {
            eprintln!("skipped: no install at {GAME}");
            return;
        }
        let vfs = Vfs::open(game).unwrap();
        let jobs = wts_jobs::Jobs::new(4);
        let g = Arc::new(wts_nav::cache::load_or_build(&vfs, &jobs, &wts_nav::cache::path_for(game).unwrap()).unwrap());
        let start = [17438.0, 10.6, -19340.0];
        let at_camera = |p: [f64; 3]| p[2] >= -19270.0;
        // Country table only (no signs read): the lane class answer.
        let mut bare = TruckLimit::without_worker(&vfs, &g, true);
        let l70 = drive(&mut bare, &g, start, at_camera);
        assert!((l70 - 31.2928).abs() < 1e-3, "country only: {l70}");
        // With the sign rules of the camera's sector.
        let data = SignData::load(&vfs);
        let list = sector_entries(&vfs, "usa", &g, &data, ((17441.0 / SECTOR_SIZE).floor() as i32, (-19270.0 / SECTOR_SIZE).floor() as i32), 0.447_04);
        assert!(list.iter().any(|e| (e.2 - 24.5872).abs() < 1e-3), "no 55 entry read near the camera");
        let mut signs = TruckLimit::without_worker(&vfs, &g, true);
        signs.add(list);
        let l = drive(&mut signs, &g, start, at_camera);
        assert!((l - 24.5872).abs() < 1e-4, "camera L {l}");
    }
}
