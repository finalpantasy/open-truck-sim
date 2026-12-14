//! A job's route as a line for the map, and how far along it the truck is.
//!
//! The search is `wts_nav::Graph::route` (A* over lanes with landmark
//! bounds). [`search`] is what a worker job runs; the frame loop only reads
//! the finished [`Route`] and moves a [`Tracker`] along it, which looks at a
//! few segments around where it was and allocates nothing.

use wts_nav::query::{Hit, RouteScratch};
use wts_nav::{Graph, eflag, link};

use crate::arrows::{self, Element};

/// A point this close to the line through its neighbours is dropped, metres.
const THIN: f32 = 0.3;

#[derive(Default)]
pub struct Line {
    /// Map position of each point: x (east) and z (south), metres.
    pub pts: Vec<[f32; 2]>,
    /// Metres from the first point to each point.
    pub along: Vec<f64>,
    /// The route elements the arrow layer walks ([`crate::arrows`]).
    pub elements: std::sync::Arc<Vec<Element>>,
    /// For each point, the element it lies on (`u32::MAX` for none); empty for a line built without elements.
    pub elem: Vec<u32>,
}

/// A bend sharper than this (degrees) is rounded.
const ROUND_ABOVE_DEG: f32 = 8.0;
/// The most of a bend's two sides that rounding takes, metres.
const ROUND_REACH_M: f32 = 9.0;

impl Line {
    pub fn length(&self) -> f64 {
        self.along.last().copied().unwrap_or(0.0)
    }

    /// A copy that runs on to `p` (when `p` is not already at its end): the
    /// part from the last lane to the unloading place, for the maps.
    pub fn with_end(&self, p: [f32; 2]) -> Line {
        let mut out = Line { pts: self.pts.clone(), along: self.along.clone(), elements: std::sync::Arc::clone(&self.elements), elem: self.elem.clone() };
        if let Some(&last) = out.pts.last() {
            let step = f64::from((p[0] - last[0]).hypot(p[1] - last[1]));
            if step > 0.5 {
                out.along.push(self.length() + step);
                out.pts.push(p);
                if let Some(&e) = self.elem.last() {
                    out.elem.push(e);
                }
            }
        }
        out
    }

    /// Rounds the sharp bends where lanes meet (the lane points there are far
    /// apart, so the polyline cuts a junction corner square): each bend over
    /// [`ROUND_ABOVE_DEG`] becomes a quadratic curve through the corner as its
    /// control point, taking at most [`ROUND_REACH_M`] (and 45 percent of the
    /// side) from each side. Ends stay where they are.
    fn round_corners(&mut self) {
        let n = self.pts.len();
        if n < 3 {
            return;
        }
        let mut pts: Vec<[f32; 2]> = Vec::with_capacity(n + 24);
        pts.push(self.pts[0]);
        let tagged = self.elem.len() == n;
        let mut elem: Vec<u32> = Vec::new();
        for i in 1..n - 1 {
            if tagged {
                elem.resize(pts.len(), self.elem[i - 1]);
            }
            let (a, p, b) = (self.pts[i - 1], self.pts[i], self.pts[i + 1]);
            let (ux, uz, vx, vz) = (p[0] - a[0], p[1] - a[1], b[0] - p[0], b[1] - p[1]);
            let (lu, lv) = (ux.hypot(uz), vx.hypot(vz));
            if lu < 1e-3 || lv < 1e-3 {
                pts.push(p);
                continue;
            }
            let cos = ((ux * vx + uz * vz) / (lu * lv)).clamp(-1.0, 1.0);
            if cos.acos().to_degrees() <= ROUND_ABOVE_DEG {
                pts.push(p);
                continue;
            }
            let r = ROUND_REACH_M.min(0.45 * lu).min(0.45 * lv);
            let (s, e) = ([p[0] - ux / lu * r, p[1] - uz / lu * r], [p[0] + vx / lv * r, p[1] + vz / lv * r]);
            pts.push(s);
            for k in 1..6 {
                let t = k as f32 / 6.0;
                let (w0, w1, w2) = ((1.0 - t) * (1.0 - t), 2.0 * (1.0 - t) * t, t * t);
                pts.push([w0 * s[0] + w1 * p[0] + w2 * e[0], w0 * s[1] + w1 * p[1] + w2 * e[1]]);
            }
            pts.push(e);
        }
        if tagged {
            elem.resize(pts.len(), self.elem[n - 2]);
        }
        pts.push(self.pts[n - 1]);
        if tagged {
            elem.push(self.elem[n - 1]);
            self.elem = elem;
        }
        self.along.clear();
        let mut m = 0.0f64;
        for (i, p) in pts.iter().enumerate() {
            if i > 0 {
                m += f64::from((p[0] - pts[i - 1][0]).hypot(p[1] - pts[i - 1][1]));
            }
            self.along.push(m);
        }
        self.pts = pts;
    }

    /// The point `m` metres from the start (clamped to the line).
    pub fn at(&self, m: f64) -> Option<[f64; 2]> {
        let last = self.pts.len().checked_sub(1)?;
        if last == 0 {
            return Some([f64::from(self.pts[0][0]), f64::from(self.pts[0][1])]);
        }
        let i = self.along.partition_point(|&a| a <= m).clamp(1, last);
        let (a, b) = (self.pts[i - 1], self.pts[i]);
        let span = (self.along[i] - self.along[i - 1]).max(1e-6);
        let t = ((m - self.along[i - 1]) / span).clamp(0.0, 1.0);
        Some([f64::from(a[0]) + f64::from(b[0] - a[0]) * t, f64::from(a[1]) + f64::from(b[1] - a[1]) * t])
    }
}

pub struct Route {
    /// Lanes in driving order.
    pub path: Vec<u32>,
    pub line: Line,
    /// Metres the search counted (lane changes and ferries included).
    pub length: f64,
    pub from: Hit,
    pub to: Hit,
    /// Lanes the search took out of its queue, and how long it ran.
    pub expanded: u32,
    pub search_ms: f64,
}

fn continues(graph: &Graph, a: u32, b: u32) -> bool {
    graph.successors(a).iter().any(|&v| link::edge(v) == b && link::kind(v) == link::CONTINUE)
}

/// The line of a lane path between two lane positions. A lane left by a lane
/// change is not drawn: the lane beside it covers the same stretch of road.
pub fn line(graph: &Graph, path: &[u32], from: &Hit, to: &Hit) -> Line {
    let (elements, of_lane) = arrows::build(graph, path);
    let mut raw: Vec<([f32; 2], u32)> = Vec::new();
    let last = path.len().saturating_sub(1);
    for (k, &e) in path.iter().enumerate() {
        if k < last && !continues(graph, e, path[k + 1]) {
            if k == 0 {
                raw.push(([from.position[0] as f32, from.position[2] as f32], of_lane[k]));
            }
            continue;
        }
        let n = graph.edges[e as usize].point_count as usize;
        let (lo, hi) = (if k == 0 { f64::from(from.s) } else { f64::NEG_INFINITY }, if k == last { f64::from(to.s) } else { f64::INFINITY });
        let mut s = 0.0f64;
        let mut prev: Option<[f64; 3]> = None;
        if k == 0 {
            raw.push(([from.position[0] as f32, from.position[2] as f32], of_lane[k]));
        }
        for i in 0..n {
            let p = graph.point(e, i);
            if let Some(q) = prev {
                s += ((p[0] - q[0]).powi(2) + (p[1] - q[1]).powi(2) + (p[2] - q[2]).powi(2)).sqrt();
            }
            prev = Some(p);
            if s > lo && s < hi {
                raw.push(([p[0] as f32, p[2] as f32], of_lane[k]));
            }
        }
        if k == last {
            raw.push(([to.position[0] as f32, to.position[2] as f32], of_lane[k]));
        }
    }
    // Thinned: the farthest point that keeps every point between within THIN of the chord.
    let mut out = Line::default();
    let mut anchor = 0;
    if let Some(&first) = raw.first() {
        out.pts.push(first.0);
        out.elem.push(first.1);
        out.along.push(0.0);
    }
    while anchor + 1 < raw.len() {
        let mut end = anchor + 1;
        'grow: while end + 1 < raw.len() {
            let (a, b) = (raw[anchor].0, raw[end + 1].0);
            let (dx, dz) = (b[0] - a[0], b[1] - a[1]);
            let len = dx.hypot(dz).max(1e-6);
            for (p, _) in &raw[anchor + 1..=end] {
                if ((p[0] - a[0]) * dz - (p[1] - a[1]) * dx).abs() / len > THIN {
                    break 'grow;
                }
            }
            end += 1;
        }
        let (a, b) = (raw[anchor].0, raw[end].0);
        let step = f64::from((b[0] - a[0]).hypot(b[1] - a[1]));
        if step > 0.0 {
            out.along.push(out.along.last().copied().unwrap_or(0.0) + step);
            out.pts.push(b);
            out.elem.push(raw[end].1);
        }
        anchor = end;
    }
    out.elements = std::sync::Arc::new(elements);
    out.round_corners();
    out
}

/// The shortest route from `from` to `to`. Runs on a worker.
pub fn search(graph: &Graph, from: Hit, to: Hit, scratch: &mut RouteScratch) -> Option<Route> {
    let t = std::time::Instant::now();
    let mut path = Vec::new();
    let info = graph.route(from, to, scratch, &mut path)?;
    let line = line(graph, &path, &from, &to);
    Some(Route { path, line, length: info.length, from, to, expanded: info.expanded, search_ms: t.elapsed().as_secs_f64() * 1e3 })
}

/// What the drive's down ray found under the truck (firstjob-complete.md LR19): a road or prefab not hidden from the
/// map, any other item or a hidden road or prefab, or nothing.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum RayHit {
    Item(gps_locate::Under),
    Other,
    Nothing,
}

/// The item the truck stands on (LR19, LR20): the ray's item; when the ray hit something else, the nearest road or
/// prefab within the 3 m query (`near`, with its look's `invisible` flag), kept only when invisible; when the ray hit
/// nothing, the previous value stays.
pub fn pick_under(ray: RayHit, near: Option<(gps_locate::Under, bool)>, previous: Option<gps_locate::Under>) -> Option<gps_locate::Under> {
    match ray {
        RayHit::Item(u) => Some(u),
        RayHit::Other => near.filter(|n| n.1).map(|n| n.0),
        RayHit::Nothing => previous,
    }
}

/// The route from where the truck's graph location puts the start (gps-complete.md 17.1, 17.4; firstjob-complete.md
/// LR9, LR12, LR21). `under` is the item the drive's ray found ([`pick_under`]). With an item the location is a state
/// on it (7.8 step 3: the road end the truck's side drives to, or the prefab curve), so the one search starts on that
/// item's own lane nearest the truck, not on a lane leaving the end node (which can be a dead end: loaded save at
/// -108535.8, 6.2, -9329.3). With no item (LR22): the truck position snapped by the filtered 200 m map-node query, and the
/// lane nearest that node. No second lane is tried. Without the item graph the truck position stands in.
pub fn search_from_under(graph: &Graph, position: [f64; 3], under: Option<gps_locate::Under>, to: Hit, scratch: &mut RouteScratch) -> Option<Route> {
    let under_lane = under.and_then(|u| graph.nearest_by(position, 1.0, |e| e.flags & eflag::MAIN == eflag::MAIN && graph.items.get(e.item as usize).is_some_and(|it| it.uid == u.uid)));
    if let Some(lane) = under_lane {
        return search(graph, lane, to, scratch);
    }
    // LR22: no item under the truck: the 200 m map-node query of the company end (3.3 step 3, with all its filters:
    // hidden items and isolated prefabs skipped), smallest 3D distance.
    let at = match GPS.get().and_then(Option::as_ref) {
        Some(gps) => gps.snap(position, SNAP_ITEM_M, vehicle::TRUCK).map_or(position, |(node, _)| gps.node_pos(node)),
        None => position,
    };
    search(graph, graph.nearest_with(at, 1.0, eflag::MAIN)?, to, scratch)
}

/// [`search_from_under`] for callers that have no ground ray yet (a load before the drive has run): the item is the
/// nearest road or prefab lane within 2 m. Not the stock rule (LR21); callers with the drive's `ground_item` use
/// [`search_from_under`] and [`pick_under`].
pub fn search_from(graph: &Graph, position: [f64; 3], to: Hit, scratch: &mut RouteScratch) -> Option<Route> {
    let under = graph
        .nearest_by(position, 1.0, |e| (e.kind == wts_nav::kind::ROAD || e.kind == wts_nav::kind::PREFAB) && e.flags & eflag::MAIN == eflag::MAIN)
        .filter(|h| h.distance < 2.0)
        .map(|h| {
            let e = &graph.edges[h.edge as usize];
            gps_locate::Under { uid: graph.items[e.item as usize].uid, prefab: e.kind == wts_nav::kind::PREFAB }
        });
    search_from_under(graph, position, under, to, scratch)
}

/// Where the truck is on a [`Line`].
#[derive(Clone, Copy, Debug, Default)]
pub struct Tracker {
    /// The segment the truck was last nearest to.
    pub segment: usize,
    /// Metres from the line's start to the nearest point on it.
    pub along: f64,
    /// Metres from the truck to that point.
    pub off: f32,
}

impl Tracker {
    /// Moves to the segment nearest to (`x`, `z`), looking a few segments
    /// back and some ahead of the last one; the whole line when the truck is
    /// far from all of those.
    pub fn update(&mut self, line: &Line, x: f64, z: f64) {
        let n = line.pts.len();
        if n < 2 {
            return;
        }
        let near = |range: std::ops::Range<usize>| {
            let mut best = (f64::MAX, 0usize, 0.0f64);
            for i in range {
                let (a, b) = (line.pts[i], line.pts[i + 1]);
                let (ax, az, dx, dz) = (f64::from(a[0]), f64::from(a[1]), f64::from(b[0] - a[0]), f64::from(b[1] - a[1]));
                let len2 = (dx * dx + dz * dz).max(1e-9);
                let t = (((x - ax) * dx + (z - az) * dz) / len2).clamp(0.0, 1.0);
                let d = (ax + dx * t - x).hypot(az + dz * t - z);
                if d < best.0 {
                    best = (d, i, t);
                }
            }
            best
        };
        let lo = self.segment.saturating_sub(4).min(n - 2);
        let mut best = near(lo..(self.segment + 48).min(n - 1));
        if best.0 > 60.0 {
            best = near(0..n - 1);
        }
        self.segment = best.1;
        self.along = line.along[best.1] + (line.along[best.1 + 1] - line.along[best.1]) * best.2;
        self.off = best.0 as f32;
    }

    pub fn remaining(&self, line: &Line) -> f64 {
        (line.length() - self.along).max(0.0)
    }
}


// ---- The stock GPS route (A:/dev/wts-re/specs/gps-complete.md): the item graph, its ends and the shown pair. ----

use std::sync::{Arc, OnceLock};

use wts_nav::gps::shown::{self, Arm, Entry};
use wts_nav::gps::{GEdge, GpsGraph, SearchScratch, vehicle};

use crate::gps_locate::{self, TruckIn};
use crate::sites::Site;

/// Box half-sizes of the snap (3.1): an item end (company, prefab exit), a bare position, a map pin.
pub const SNAP_ITEM_M: f64 = 200.125;
pub const SNAP_BARE_M: f64 = 50.0;
pub const SNAP_PIN_M: f64 = 9999.0;

static GPS: OnceLock<Option<Arc<GpsGraph>>> = OnceLock::new();

/// The GPS graph of the game's map, built on first use and kept for the process (2.8: once per routing context).
pub fn gps_graph(vfs: &wts_formats::vfs::Vfs, jobs: &wts_jobs::Jobs) -> Option<Arc<GpsGraph>> {
    GPS.get_or_init(|| {
        let t = std::time::Instant::now();
        match GpsGraph::build(vfs, jobs) {
            Ok(g) => {
                println!("gps: item graph of {} nodes, {} edges in {:.1} s", g.nodes.len(), g.edges.len(), t.elapsed().as_secs_f64());
                Some(Arc::new(g))
            }
            Err(e) => {
                eprintln!("gps: no item graph: {e:#}");
                None
            }
        }
    })
    .clone()
}

/// The point a company end snaps from (3.3): the company item, or with `unloading` the first easy unloading spot
/// (difficulty 1); then the nearest exit map point of the company's prefab (first in file order on a tie), else the
/// prefab node nearest P with an item on both sides (the site's gates), else P.
pub fn company_point(gps: &GpsGraph, site: &Site, unloading: bool) -> [f64; 3] {
    let p = if unloading { site.unload_of(1).next().map_or(site.position, |s| s.position) } else { site.position };
    let d2 = |q: &[f64; 3]| (0..3).map(|i| (q[i] - p[i]).powi(2)).sum::<f64>();
    let nearest = |it: &mut dyn Iterator<Item = &[f64; 3]>| it.min_by(|a, b| d2(a).total_cmp(&d2(b))).copied();
    let exits = gps.exits.get(&site.prefab).filter(|_| site.prefab != 0);
    exits.and_then(|e| nearest(&mut e.iter())).or_else(|| nearest(&mut site.gates.iter())).unwrap_or(p)
}

/// The company rule node (3.3): [`company_point`] snapped with the 200.125 m box. (node, item)
pub fn company_node(gps: &GpsGraph, site: &Site, unloading: bool) -> Option<(u32, u32)> {
    gps.snap(company_point(gps, site, unloading), SNAP_ITEM_M, vehicle::TRUCK)
}

/// Where a search starts (3.2).
#[derive(Clone, Copy, Debug)]
pub enum GpsStart {
    /// A bare position (the truck on the road): snapped with the 50 m box, both directions.
    Truck([f64; 3]),
    /// The truck at a pose with the map item under it: its graph location by gps-complete 17.1, 17.4 and RUN Y1 (17.3):
    /// a prefab curve within reach, else the exit point nearest the TRUCK snapped to a map node in 200 m, never the
    /// company rule of 3.3. A map node starts in both directions, a prefab-internal node in direction 0; no node, no
    /// route (17.1 step 5).
    Located(TruckIn),
    /// A company yard the truck stands in: the company rule node, both directions.
    Yard(usize),
    /// One state: a checkpoint segment starts from the route's next entry.
    State(u32),
    /// Both states of one graph node: a restored route point with direction `any` (firstjob-complete.md LR11).
    Node(u32),
}

/// What a GPS search is asked for.
#[derive(Clone, Debug)]
pub struct GpsRequest {
    pub start: GpsStart,
    pub target: GpsTarget,
}

/// Where a search ends.
#[derive(Clone, Copy, Debug)]
pub enum GpsTarget {
    /// A company (site index) by the company rule, with or without its unloading spot (3.3 step 2). A trailer in a
    /// company yard is that company (3.4).
    Site(usize, bool),
    /// A bare position, 50 m box (3.4 [inferred]: a trailer outside any yard).
    Position([f64; 3]),
}

/// A found GPS route: its entries (6), the search's numbers and the truck-side match state.
#[derive(Clone, Debug, Default)]
pub struct GpsRoute {
    pub entries: Vec<Entry>,
    /// Item uid of each entry's edge (the edge that reaches it), for arm B (8.2).
    pub uids: Vec<u64>,
    /// Road items: the Bezier controls and whether the entry's edge runs along the curve (8.2 arm B).
    pub curves: Vec<Option<([[f64; 3]; 4], bool)>>,
    pub cost: f64,
    pub pops: usize,
    pub search_ms: f64,
    /// First entry of the list: the entry before the current one (the passed ones are behind it, 7.7).
    pub front: usize,
    /// The current entry (7.8): entry 0 when the route is set, then whatever the rematch finds.
    pub cur: Option<usize>,
    /// Prefab item under the truck when the route was asked for (0 for none or a road): while the truck is on it the
    /// route is kept at any distance (7.3 planning-item exemption).
    pub plan_item: u64,
}

impl GpsRoute {
    /// The shown pair this frame (8.2) and whether the route is to be dropped and searched again from the truck
    /// (7.3, 7.8): the current entry follows the truck's graph location every update (rematch, then full locate).
    pub fn frame(&mut self, gps: &GpsGraph, truck: &TruckIn) -> ([f64; 2], bool) {
        if self.entries.is_empty() {
            return (shown::shown(&self.entries, Arm::Empty, false), false);
        }
        let got = gps_locate::update(gps, &self.entries, self.cur, self.front, self.plan_item, truck);
        self.cur = got.cur;
        if got.drop {
            return (shown::shown(&self.entries, Arm::Invalid, false), true);
        }
        let Some(c) = self.cur else { return (shown::shown(&self.entries, Arm::Empty, false), false) };
        self.front = self.front.max(c.saturating_sub(1));
        let (pos, dist) = (truck.pos, |i: usize| (0..3).map(|k| (self.entries[i].pos[k] - truck.pos[k]).powi(2)).sum::<f64>().sqrt());
        // Arm B while the truck is on the edge that reaches the current entry (between the previous entry and it);
        // arm A otherwise (equivalent: the spec's "stands at / between" is read as the item under the truck).
        let on_edge = c >= 1 && truck.under.is_some_and(|u| u.uid == self.uids[c]);
        let arm = if on_edge {
            let f = match self.curves[c] {
                Some((cv, along)) => shown::road_fraction(curve_t(&cv, pos), along),
                None => shown::fraction(dist(c - 1), dist(c)),
            };
            Arm::B { prev: c - 1, f }
        } else {
            Arm::A { next: c, d: dist(c) }
        };
        (shown::shown(&self.entries, arm, false), false)
    }
}

/// Curve parameter of the point of a cubic Bezier nearest to `p` (8.2 arm B), by 64 samples refined once.
pub fn curve_t(c: &[[f64; 3]; 4], p: [f64; 3]) -> f64 {
    let at = |t: f64| {
        let u = 1.0 - t;
        let w = [u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t];
        let mut q = [0.0; 3];
        for (k, wk) in w.iter().enumerate() {
            for i in 0..3 {
                q[i] += wk * c[k][i];
            }
        }
        (0..3).map(|i| (q[i] - p[i]).powi(2)).sum::<f64>()
    };
    let best = |lo: f64, hi: f64| (0..=64).map(|k| lo + (hi - lo) * f64::from(k) / 64.0).min_by(|a, b| at(*a).total_cmp(&at(*b))).unwrap_or(lo);
    let t = best(0.0, 1.0);
    best((t - 1.0 / 64.0).max(0.0), (t + 1.0 / 64.0).min(1.0))
}

/// Direction of a saved route point (`gps_waypoint_storage.direction`, route-advisor.md 11.1).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WpDir {
    Any,
    Forward,
    Backward,
}

impl WpDir {
    /// The save's word; None for any other word.
    pub fn parse(word: &str) -> Option<WpDir> {
        match word {
            "any" => Some(WpDir::Any),
            "forward" => Some(WpDir::Forward),
            "backward" => Some(WpDir::Backward),
            _ => None,
        }
    }
}

/// A saved route point as read from the save: `nav_node_position` (1/256 m) and its direction.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Waypoint {
    pub pos: [i32; 3],
    pub dir: WpDir,
}

/// The four saved lists (firstjob-complete.md LR1; the save reader applies the fallbacks and the "none" rule).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SavedLists {
    pub behind: Vec<Waypoint>,
    pub ahead: Vec<Waypoint>,
    pub avoid: Vec<Waypoint>,
    pub history: Vec<Waypoint>,
}

/// A restored route point: its graph node and direction.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stored {
    pub node: u32,
    pub dir: WpDir,
}

impl Stored {
    /// The search start this point gives: both states of the node for `any`, one state otherwise. The state of a node is
    /// `node * 2 + d` with d = 0 leaving along the node's forward item and 1 along its backward item
    /// (`wts_nav::gps` graph.rs); `forward` and `backward` are taken as d = 0 and 1 (reader-questions.md FJ-5: the save
    /// writes `any` only, so no stock save checks it).
    pub fn start(&self) -> GpsStart {
        match self.dir {
            WpDir::Any => GpsStart::Node(self.node),
            WpDir::Forward => GpsStart::State(self.node * 2),
            WpDir::Backward => GpsStart::State(self.node * 2 + 1),
        }
    }
}

/// The route state's four lists after a load.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RouteLists {
    pub behind: Vec<Stored>,
    pub ahead: Vec<Stored>,
    pub avoid: Vec<Stored>,
    pub history: Vec<Stored>,
}

/// Where the first search after a load starts (LR11).
#[derive(Clone, Copy, Debug)]
pub enum LoadStart {
    /// Route kind 0: the route is cleared and no search runs (LR4).
    None,
    /// behind[0] as restored; the truck's position is not used (LR11).
    Stored(GpsStart),
    /// behind is empty after the restore: the truck's graph location is entry 0 (LR11, LR12).
    Truck,
}

/// What a save load does to the route state (LR1 to LR4, LR11).
#[derive(Clone, Debug)]
pub struct Restored {
    pub lists: RouteLists,
    /// The lists were applied: the route revision goes up by 1, "arrived" is cleared, the request time stamp is renewed
    /// and a search starts at once (LR4).
    pub applied: bool,
    pub start: LoadStart,
}

/// The exact-node lookup of a saved point (LR3, route-advisor.md 11.2): the node whose position equals the stored one in
/// all three fixed-point coordinates (1/256 m); the first in node order (map nodes before prefab nodes). None when no
/// node is there (the point is dropped).
pub fn node_at(gps: &GpsGraph, pos: [i32; 3]) -> Option<u32> {
    let near = |q: f64, s: i32| (q * 256.0).round() as i64 == i64::from(s);
    gps.nodes.iter().position(|n| near(n.pos[0], pos[0]) && near(n.pos[1], pos[1]) && near(n.pos[2], pos[2])).map(|i| i as u32)
}

/// [`restore`] with the node lookup given.
pub fn restore_with(lookup: impl Fn([i32; 3]) -> Option<u32>, kind: i32, saved: &SavedLists) -> Restored {
    if kind == 0 {
        return Restored { lists: RouteLists::default(), applied: false, start: LoadStart::None };
    }
    let map = |l: &[Waypoint]| l.iter().filter_map(|w| lookup(w.pos).map(|node| Stored { node, dir: w.dir })).collect::<Vec<_>>();
    let lists = RouteLists { behind: map(&saved.behind), ahead: map(&saved.ahead), avoid: map(&saved.avoid), history: map(&saved.history) };
    let start = lists.behind.first().map_or(LoadStart::Truck, |b| LoadStart::Stored(b.start()));
    Restored { lists, applied: true, start }
}

/// What a save load does to the job route (LR1 to LR4, LR11). `kind` is the route kind of the career session, registry
/// key 2 (LR16; a save without it is 0). `saved` holds the lists the save reader built (LR1, LR2).
pub fn restore(gps: &GpsGraph, kind: i32, saved: &SavedLists) -> Restored {
    restore_with(|p| node_at(gps, p), kind, saved)
}

/// The saved point of a graph node (LR7: direction `any`, position in 1/256 m).
pub fn waypoint_of(gps: &GpsGraph, node: u32) -> Waypoint {
    let p = gps.node_pos(node);
    Waypoint { pos: [(p[0] * 256.0).round() as i32, (p[1] * 256.0).round() as i32, (p[2] * 256.0).round() as i32], dir: WpDir::Any }
}

/// Runs a GPS search (3.2, 5) and makes its entries; `start_item` is the snapped item of a start with no edges.
pub fn gps_search(gps: &GpsGraph, sites: &[Site], req: &GpsRequest, scratch: &mut SearchScratch) -> Option<GpsRoute> {
    gps_search_avoid(gps, sites, req, &[], scratch)
}

/// [`gps_search`] with the player's avoid pins (states closed except as start or target; gps-complete 3.2, 5).
pub fn gps_search_avoid(gps: &GpsGraph, sites: &[Site], req: &GpsRequest, avoid: &[u32], scratch: &mut SearchScratch) -> Option<GpsRoute> {
    let t = std::time::Instant::now();
    let (starts, start_item): (Vec<u32>, u32) = match req.start {
        GpsStart::Truck(p) => gps.snap(p, SNAP_BARE_M, vehicle::TRUCK).map(|(n, i)| (GpsGraph::states_of(n).to_vec(), i))?,
        GpsStart::Located(t) => {
            let gps_locate::Loc::Node { node, .. } = gps_locate::locate(gps, &t) else { return None };
            let (states, n) = wts_nav::gps::yardstart::start_states(node, gps.map_nodes);
            let states = states[..n].to_vec();
            let item = gps.edges_from(states[0]).first().map_or(wts_nav::gps::NONE, |e| e.item);
            (states, item)
        }
        GpsStart::Yard(s) => company_node(gps, sites.get(s)?, false).map(|(n, i)| (GpsGraph::states_of(n).to_vec(), i))?,
        GpsStart::State(s) => (vec![s], gps.edges_from(s).first().map_or(wts_nav::gps::NONE, |e| e.item)),
        GpsStart::Node(n) => (GpsGraph::states_of(n).to_vec(), GpsGraph::states_of(n).iter().find_map(|&s| gps.edges_from(s).first()).map_or(wts_nav::gps::NONE, |e| e.item)),
    };
    let (to, _) = match req.target {
        GpsTarget::Site(s, unloading) => company_node(gps, sites.get(s)?, unloading)?,
        // 3.4 [inferred]: a trailer outside any company yard is a bare position (50 m box); not in the stock job flow.
        GpsTarget::Position(p) => gps.snap(p, SNAP_BARE_M, vehicle::TRUCK)?,
    };
    let targets = GpsGraph::states_of(to);
    let (path, cost, pops) = if starts.iter().any(|s| targets.contains(s)) {
        (Vec::new(), 0.0, 0)
    } else {
        let p = gps.search_avoid(&starts, &targets, avoid, scratch)?;
        (p.edges, p.cost, p.pops)
    };
    Some(route_of(gps, &path, starts[0], start_item, cost, pops, t.elapsed().as_secs_f64() * 1e3))
}

/// A route of `path` (or of the start state alone when `path` is empty: the truck and the target share a node).
pub fn route_of(gps: &GpsGraph, path: &[GEdge], start: u32, start_item: u32, cost: f64, pops: usize, search_ms: f64) -> GpsRoute {
    let mut entries = shown::entries(gps, path);
    if entries.is_empty() {
        let tc = item_tc(gps, start, start_item);
        entries.push(Entry { state: start, item: start_item, pos: gps.node_pos(GpsGraph::node_of(start)), tc, ..Entry::default() });
    }
    let uids = entries.iter().map(|e| gps.item_uid(e.item)).collect();
    let curves = std::iter::once(None)
        .chain(path.iter().map(|e| {
            let c = gps.road_curve(e.item)?;
            let along = gps.items.get(e.item as usize).is_some_and(|it| GpsGraph::node_of(e.from) == it.node0);
            Some((c, along))
        }))
        .collect();
    GpsRoute { entries, uids, curves, cost, pops, search_ms, front: 0, cur: Some(0), plan_item: 0 }
}

/// Time compression of `item` as its edges at `state`'s node carry it (section 4); 20 when none is found.
fn item_tc(gps: &GpsGraph, state: u32, item: u32) -> f64 {
    let node = GpsGraph::node_of(state);
    GpsGraph::states_of(node).iter().flat_map(|&s| gps.edges_from(s)).find(|e| e.item == item).map_or(20.0, |e| f64::from(e.tc))
}

#[cfg(test)]
mod tests {
    use super::*;
    /// gps-complete.md 17.1 step 4, 17.4: a job route from the Rail Export yard of the 12-10 playthrough (no item under
    /// the truck) starts from the one lane nearest the truck's graph location, the map node inside the 200 m box,
    /// with one search and no second lane. Reads the player's cached lane graph and the game's item graph; skipped
    /// without them.
    #[test]
    fn route_start_is_the_graph_location_in_a_yard() {
        let game = std::path::PathBuf::from(std::env::var_os("WTS_GAME").unwrap_or_else(|| "F:/Steam/steamapps/common/American Truck Simulator".into()));
        let Some(path) = wts_nav::cache::path_for(&game).ok().filter(|p| p.is_file()) else { return };
        let Ok(vfs) = wts_formats::vfs::Vfs::open(&game) else { return };
        let Some(gps) = gps_graph(&vfs, &wts_jobs::Jobs::new(0)) else { return };
        let g = wts_nav::cache::load(&path).expect("lane graph");
        let truck = [-105402.1, 3.4, 5968.1];
        let gps_locate::Loc::Node { node, .. } = gps_locate::locate(&gps, &TruckIn { pos: truck, ..TruckIn::default() }) else { panic!("no start node in the 200 m box") };
        let at = gps.node_pos(node);
        let off = (0..3).map(|i| (at[i] - truck[i]).powi(2)).sum::<f64>().sqrt();
        assert!(off <= gps_locate::NEAR_BOX_M * 3f64.sqrt(), "start node {off:.1} m from the truck");
        let first = g.nearest_with(at, 1.0, eflag::MAIN).expect("start lane");
        let to = g.nearest_with([-108344.4, 0.0, -9349.3], 0.0, eflag::MAIN).expect("destination lane");
        let mut scratch = RouteScratch::default();
        let route = std::iter::once(to).chain(g.beside(to, 0.0).into_iter().flatten()).find_map(|t| search_from(&g, truck, t, &mut scratch));
        let route = route.expect("a route from the yard's graph location");
        println!("start node {off:.1} m from the truck; start lane {} at {:.1} m; {} lanes", first.edge, first.distance, route.path.len());
        assert_eq!(route.from.edge, first.edge, "the one start lane is the nearest to the graph location");
    }


    /// firstjob-complete.md LR5, LR6, LR9: a save loaded with the truck on a road 8 m before a prefab end node (run
    /// save-load2 r4: -108535.8, 6.2, -9329.3) gets its route from one search, started from the lane the truck's
    /// graph location is on; the lane that leaves the end node is a dead end. Needs the player's cached lane graph and
    /// the game's item graph; skipped without them.
    #[test]
    fn a_loaded_save_on_a_road_before_a_dead_end_node_routes() {
        let game = std::path::PathBuf::from(std::env::var_os("WTS_GAME").unwrap_or_else(|| "F:/Steam/steamapps/common/American Truck Simulator".into()));
        let Some(path) = wts_nav::cache::path_for(&game).ok().filter(|p| p.is_file()) else { return };
        let Ok(vfs) = wts_formats::vfs::Vfs::open(&game) else { return };
        let Some(_) = gps_graph(&vfs, &wts_jobs::Jobs::new(0)) else { return };
        let g = wts_nav::cache::load(&path).expect("lane graph");
        let truck = [-108535.8, 6.2, -9329.3];
        let to = Hit { edge: 76707, s: 16.234894, distance: 2.249883, position: [-108253.7119140625, 6.2109375, -8546.234619140625] };
        let mut scratch = RouteScratch::default();
        let ray = pick_under(RayHit::Item(gps_locate::Under { uid: 0x4e1c1c54a59a9177, prefab: false }), None, None);
        let route = search_from_under(&g, truck, ray, to, &mut scratch).expect("a route from the loaded truck's lane");
        assert_eq!(route.from.edge, 77100, "the lane under the truck starts it");
        assert!(route.path.len() > 20, "{} lanes", route.path.len());
    }

    /// firstjob-complete.md LR19, LR20: the ray's visible item wins; another hit keeps the near item only when invisible;
    /// no hit keeps the previous item.
    #[test]
    fn the_item_under_the_truck_follows_the_ray() {
        let u = |uid| gps_locate::Under { uid, prefab: false };
        assert_eq!(pick_under(RayHit::Item(u(1)), Some((u(2), true)), Some(u(3))), Some(u(1)));
        assert_eq!(pick_under(RayHit::Other, Some((u(2), false)), Some(u(3))), None);
        assert_eq!(pick_under(RayHit::Other, Some((u(2), true)), Some(u(3))), Some(u(2)));
        assert_eq!(pick_under(RayHit::Other, None, Some(u(3))), None);
        assert_eq!(pick_under(RayHit::Nothing, Some((u(2), true)), Some(u(3))), Some(u(3)));
    }

    fn bent() -> Line {
        // 100 m east, then 50 m south.
        Line { pts: vec![[0.0, 0.0], [100.0, 0.0], [100.0, 50.0]], along: vec![0.0, 100.0, 150.0], ..Line::default() }
    }

    #[test]
    fn tracker_follows_and_counts_down() {
        let line = bent();
        let mut t = Tracker::default();
        t.update(&line, 40.0, 3.0);
        assert_eq!(t.segment, 0);
        assert!((t.remaining(&line) - 110.0).abs() < 1e-6 && (t.off - 3.0).abs() < 1e-5);
        t.update(&line, 102.0, 20.0);
        assert_eq!(t.segment, 1);
        assert!((t.remaining(&line) - 30.0).abs() < 1e-6);
        t.update(&line, 100.0, 80.0);
        assert!(t.remaining(&line).abs() < 1e-6 && (t.off - 30.0).abs() < 1e-5);
    }

    #[test]
    fn a_square_corner_is_rounded_and_the_ends_stay() {
        let mut line = bent();
        line.round_corners();
        assert_eq!(line.pts.first(), Some(&[0.0, 0.0]));
        assert_eq!(line.pts.last(), Some(&[100.0, 50.0]));
        assert!(line.pts.len() > 3 && line.along.len() == line.pts.len());
        // No point is left on the old corner, and the curve stays inside it.
        let near = line.pts.iter().map(|p| (p[0] - 100.0).hypot(p[1])).fold(f32::MAX, f32::min);
        assert!(near > 2.0 && near < 5.0, "{near}");
        // Rounding cuts the corner, so the line is shorter than the 150 m of the square corner, but only a little.
        assert!(line.length() < 150.0 && line.length() > 144.0, "{}", line.length());
        // A gentle bend is left alone.
        let mut gentle = Line { pts: vec![[0.0, 0.0], [50.0, 0.0], [100.0, 3.0]], along: vec![0.0, 50.0, 100.1], ..Line::default() };
        gentle.round_corners();
        assert_eq!(gentle.pts.len(), 3);
    }

    #[test]
    fn the_maps_line_runs_on_to_the_place() {
        let line = bent();
        let longer = line.with_end([100.0, 80.0]);
        assert_eq!(longer.pts.len(), 4);
        assert!((longer.length() - 180.0).abs() < 1e-6);
        // Already there: unchanged.
        assert_eq!(line.with_end([100.0, 50.2]).pts.len(), 3);
    }

    #[test]
    fn point_along_the_line() {
        let line = bent();
        assert_eq!(line.at(0.0), Some([0.0, 0.0]));
        assert_eq!(line.at(125.0), Some([100.0, 25.0]));
        assert_eq!(line.at(900.0), Some([100.0, 50.0]));
    }

    fn wp(x: i32, dir: WpDir) -> Waypoint {
        Waypoint { pos: [x, 0, 0], dir }
    }
    /// A lookup that knows the nodes at x = 10, 20, 30 (nodes 1, 2, 3); every other point has no exact node.
    fn known(p: [i32; 3]) -> Option<u32> {
        (p[1] == 0 && p[2] == 0 && p[0] % 10 == 0 && (10..=30).contains(&p[0])).then(|| (p[0] / 10) as u32)
    }

    /// LR3: a point with no exact node is dropped silently; the others keep their order and direction.
    #[test]
    fn lr3_points_without_a_node_are_dropped() {
        let saved = SavedLists { behind: vec![wp(15, WpDir::Any), wp(20, WpDir::Backward)], ahead: vec![wp(30, WpDir::Any), wp(99, WpDir::Any)], ..SavedLists::default() };
        let r = restore_with(known, 1, &saved);
        assert_eq!(r.lists.behind, vec![Stored { node: 2, dir: WpDir::Backward }]);
        assert_eq!(r.lists.ahead, vec![Stored { node: 3, dir: WpDir::Any }]);
    }

    /// LR4: route kind 0 clears the route (nothing applied, no search); a non-zero kind applies the lists.
    #[test]
    fn lr4_kind_zero_clears_the_route() {
        let saved = SavedLists { behind: vec![wp(10, WpDir::Any)], ahead: vec![wp(20, WpDir::Any)], avoid: vec![wp(30, WpDir::Any)], ..SavedLists::default() };
        let r0 = restore_with(known, 0, &saved);
        assert!(r0.lists == RouteLists::default() && !r0.applied && matches!(r0.start, LoadStart::None));
        let r1 = restore_with(known, 1, &saved);
        assert!(r1.applied);
        assert_eq!((r1.lists.behind.len(), r1.lists.ahead.len(), r1.lists.avoid.len(), r1.lists.history.len()), (1, 1, 1, 0));
    }

    /// LR11: the first search starts from behind[0] as restored (`any` = both states of its node); a direction keeps its
    /// one state; with behind empty after the restore (nothing stored, or every point dropped by LR3) the truck's graph
    /// location is the start.
    #[test]
    fn lr11_first_search_starts_at_restored_behind_zero() {
        let any = SavedLists { behind: vec![wp(20, WpDir::Any), wp(10, WpDir::Any)], ..SavedLists::default() };
        assert!(matches!(restore_with(known, 1, &any).start, LoadStart::Stored(GpsStart::Node(2))));
        let back = SavedLists { behind: vec![wp(30, WpDir::Backward)], ..SavedLists::default() };
        assert!(matches!(restore_with(known, 1, &back).start, LoadStart::Stored(GpsStart::State(7))));
        let dropped = SavedLists { behind: vec![wp(15, WpDir::Any)], ahead: vec![wp(20, WpDir::Any)], ..SavedLists::default() };
        assert!(matches!(restore_with(known, 1, &dropped).start, LoadStart::Truck));
        assert!(matches!(restore_with(known, 1, &SavedLists::default()).start, LoadStart::Truck));
    }

    /// LR3, LR7 on the real map: a node's saved point (1/256 m) finds that node again, and a point beside it finds none.
    /// Reads the player's game; skipped without it.
    #[test]
    fn lr3_node_at_finds_the_stored_node() {
        let game = std::path::PathBuf::from(std::env::var_os("WTS_GAME").unwrap_or_else(|| "F:/Steam/steamapps/common/American Truck Simulator".into()));
        let Ok(vfs) = wts_formats::vfs::Vfs::open(&game) else { return };
        let Some(gps) = gps_graph(&vfs, &wts_jobs::Jobs::new(0)) else { return };
        for node in [0u32, 1000, (gps.map_nodes / 2) as u32] {
            let w = waypoint_of(&gps, node);
            let found = node_at(&gps, w.pos).expect("the node's own point");
            assert_eq!(gps.node_pos(found), gps.node_pos(node), "node {node}: an equal position");
            assert!(node_at(&gps, [w.pos[0] + 1, w.pos[1], w.pos[2]]).is_none_or(|n| n != node));
        }
    }
}
