//! Route generation: walks road items and prefab nodes of the map's sectors
//! and lays a short road-following polyline through a chosen spot and the
//! densest sectors around it.
//!
//! Map files (public format): sectors are `map/<map>/sec<x><z>.base` and
//! `.aux`; a Road item joins two nodes, a Prefab item (junction, interchange)
//! joins all of its nodes. Source: the SCS modding wiki "Map format" pages;
//! parsing is `rw_scsmap`'s.
//!
//! Method:
//! 1. Load every sector of the map and build a graph: one vertex
//!    per map node, one edge per road item, and an edge between every two nodes
//!    of a prefab.
//! 2. Rank the sectors within road reach of the spot by how many items they
//!    hold; each one's waypoint is its road node nearest the sector centre.
//! 3. A tour: densest sectors first, a sector joins if it is not next to one
//!    already chosen and the flight still fits the time budget. The tour flies
//!    the shortest road path to the nearest waypoint not yet visited, with
//!    roads already flown costing four times their length. The legs between
//!    dense sectors are the open-road stretches.
//! 4. Sample each road as the Hermite curve between its nodes (node forward
//!    vectors as tangents, scaled by the chord, as the world build does) and
//!    each prefab crossing as a straight chord, at most 20 m apart.
//! 5. Speed: an open-road speed, a town speed inside City item areas, a bend
//!    limit from the polyline's turn radius, then acceleration limits both ways.

use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap, HashSet};
use std::time::Instant;

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use wts_formats::map::files::Sector;
use wts_formats::map::kdop::{node_position, rotate};
use wts_formats::map::{Item, ItemData, Node};
use wts_formats::vfs::Vfs;
use wts_jobs::Jobs;

use crate::route::{Route, dist};

/// Point spacing aimed for; the file's stated maximum is `route::MAX_GAP_M`.
const SPACING_M: f64 = 20.0;
const OPEN_SPEED: f64 = 36.0;
const TOWN_SPEED: f64 = 18.0;
const BEND_SPEED_FLOOR: f64 = 8.0;
const LATERAL_ACCEL: f64 = 3.0;
const ACCEL: f64 = 2.5;

pub struct Options {
    pub name: String,
    pub map: String,
    pub map_scale: f64,
    /// Longest flight allowed, in seconds at `speed_scale`.
    pub seconds: f64,
    /// The camera flies at this multiple of the truck-like speed profile.
    pub speed_scale: f64,
    /// Waypoints are picked within this road distance of the spot (km of map).
    pub reach_km: f64,
    /// Waypoints are at least this far apart on the ground (km of map).
    pub min_apart_km: f64,
    /// Ground position (x, z) the route passes through.
    pub through: [f64; 2],
}

#[derive(Debug, Default, Clone)]
pub struct Stats {
    /// The road node the route was planned through.
    pub root: [f64; 3],
    pub sectors: usize,
    pub nodes: usize,
    pub roads: usize,
    pub prefabs: usize,
    pub cities: usize,
    pub route_nodes: usize,
    pub waypoints: usize,
    /// Sector coordinates and item counts of the dense sectors on the route.
    pub dense: Vec<((i32, i32), usize)>,
    pub town_points: usize,
    pub load_ms: f64,
    pub path_ms: f64,
}

#[derive(Default)]
struct Links {
    nodes: Vec<(u64, [f64; 3], [f32; 4])>,
    roads: Vec<(u64, u64, f32)>,
    prefabs: Vec<Vec<u64>>,
    cities: Vec<(u64, f32, u64)>,
    /// Items of every kind, compound children included.
    items: usize,
}

fn collect(items: &[Item], nodes: &[Node], out: &mut Links) {
    out.items += items.len();
    out.nodes.extend(nodes.iter().map(|n| (n.uid, node_position(n), n.rotation)));
    for item in items {
        match &item.data {
            ItemData::Road(r) => out.roads.push((r.node0_uid, r.node1_uid, r.length)),
            ItemData::Prefab(p) if p.head.node_uids.len() > 1 => out.prefabs.push(p.head.node_uids.clone()),
            ItemData::City(c) => out.cities.push((c.node_uid, c.width.max(c.height), c.city.0)),
            ItemData::Compound(c) => collect(&c.items, &c.nodes, out),
            _ => {}
        }
    }
}

fn load_sector(vfs: &Vfs, map: &str, stem: &str) -> Result<Links> {
    wts_trace::span!("bench load sector");
    let mut out = Links::default();
    let path = format!("map/{map}/{stem}.base");
    let base = Sector::parse(&vfs.read(&path)?).map_err(|e| anyhow::anyhow!("{path}: {e}"))?;
    collect(&base.items, &base.nodes, &mut out);
    if let Ok(bytes) = vfs.read(&format!("map/{map}/{stem}.aux"))
        && let Ok(aux) = Sector::parse(&bytes) {
            collect(&aux.items, &aux.nodes, &mut out);
        }
    Ok(out)
}

/// `sec-0012+0003.base` to its sector coordinates.
fn sector_coords(file: &str) -> Option<(i32, i32, &str)> {
    let stem = file.strip_suffix(".base")?;
    let s = stem.strip_prefix("sec")?;
    (s.len() == 10).then_some(())?;
    Some((s[0..5].parse().ok()?, s[5..10].parse().ok()?, stem))
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Prefab,
    /// Road walked from its first node to its second.
    RoadForward,
    RoadBackward,
}

impl Kind {
    fn flipped(self) -> Self {
        match self {
            Kind::RoadForward => Kind::RoadBackward,
            Kind::RoadBackward => Kind::RoadForward,
            Kind::Prefab => Kind::Prefab,
        }
    }
}

struct Graph {
    pos: Vec<[f64; 3]>,
    rot: Vec<[f32; 4]>,
    adj: Vec<Vec<(u32, f32, Kind)>>,
}

fn hermite(g: &Graph, a: u32, b: u32, t: f64) -> [f64; 3] {
    let (p0, p1) = (g.pos[a as usize], g.pos[b as usize]);
    let chord = dist(p0, p1);
    let m0 = rotate(g.rot[a as usize], [0.0, 0.0, -1.0]);
    let m1 = rotate(g.rot[b as usize], [0.0, 0.0, -1.0]);
    let (t2, t3) = (t * t, t * t * t);
    let (h0, h1, h2, h3) = (2.0 * t3 - 3.0 * t2 + 1.0, t3 - 2.0 * t2 + t, -2.0 * t3 + 3.0 * t2, t3 - t2);
    [0, 1, 2].map(|i| h0 * p0[i] + h1 * m0[i] * chord + h2 * p1[i] + h3 * m1[i] * chord)
}

/// Appends the samples of the edge `a -> b` after `a` (which is already there).
fn emit(g: &Graph, a: u32, b: u32, kind: Kind, out: &mut Vec<[f64; 3]>) {
    let (pa, pb) = (g.pos[a as usize], g.pos[b as usize]);
    match kind {
        Kind::Prefab => {
            let n = (dist(pa, pb) / SPACING_M).ceil().max(1.0) as usize;
            for i in 1..=n {
                let t = i as f64 / n as f64;
                out.push([0, 1, 2].map(|k| pa[k] + (pb[k] - pa[k]) * t));
            }
        }
        Kind::RoadForward | Kind::RoadBackward => {
            // The curve always runs first node -> second node.
            let (n0, n1) = if kind == Kind::RoadForward { (a, b) } else { (b, a) };
            let curve = |t: f64| hermite(g, n0, n1, if kind == Kind::RoadForward { t } else { 1.0 - t });
            let mut arc = 0.0;
            let mut prev = curve(0.0);
            for i in 1..=16 {
                let p = curve(f64::from(i) / 16.0);
                arc += dist(prev, p);
                prev = p;
            }
            // Parameter steps are not even in arc length; the factor keeps the
            // longest step under the spacing on bent roads.
            let n = (arc * 1.25 / SPACING_M).ceil().max(1.0) as usize;
            for i in 1..n {
                out.push(curve(i as f64 / n as f64));
            }
            out.push(pb);
        }
    }
}

fn speeds(points: &[[f64; 3]], towns: &[([f64; 2], f64)], stats: &mut Stats) -> Vec<f32> {
    let n = points.len();
    let mut v = vec![OPEN_SPEED; n];
    for (i, p) in points.iter().enumerate() {
        if towns.iter().any(|(c, r)| (p[0] - c[0]).powi(2) + (p[2] - c[1]).powi(2) < r * r) {
            v[i] = TOWN_SPEED;
            stats.town_points += 1;
        }
    }
    for i in 1..n - 1 {
        let (a, b, c) = (points[i - 1], points[i], points[i + 1]);
        let (u, w) = ([b[0] - a[0], b[2] - a[2]], [c[0] - b[0], c[2] - b[2]]);
        let (lu, lw) = (u[0].hypot(u[1]), w[0].hypot(w[1]));
        if lu < 1e-6 || lw < 1e-6 {
            continue;
        }
        let turn = ((u[0] * w[1] - u[1] * w[0]) / (lu * lw)).clamp(-1.0, 1.0).asin().abs();
        let back = u[0] * w[0] + u[1] * w[1] < 0.0;
        let turn = if back { std::f64::consts::PI - turn } else { turn };
        if turn > 1e-4 {
            let radius = 0.5 * (lu + lw) / turn;
            v[i] = v[i].min((LATERAL_ACCEL * radius).sqrt().max(BEND_SPEED_FLOOR));
        }
    }
    for i in 1..n {
        let ds = dist(points[i - 1], points[i]);
        v[i] = v[i].min((v[i - 1] * v[i - 1] + 2.0 * ACCEL * ds).sqrt());
    }
    for i in (0..n - 1).rev() {
        let ds = dist(points[i], points[i + 1]);
        v[i] = v[i].min((v[i + 1] * v[i + 1] + 2.0 * ACCEL * ds).sqrt());
    }
    v.into_iter().map(|s| (s * 10.0).round() as f32 / 10.0).collect()
}

struct Tree {
    best: Vec<f64>,
    /// Parent node and the index of the edge in the parent's adjacency list.
    parent: Vec<(u32, u32)>,
    /// Nodes reached by the last search: only these are reset for the next.
    touched: Vec<u32>,
}

const NONE: u32 = u32::MAX;

impl Tree {
    fn new(n: usize) -> Self {
        Tree { best: vec![f64::INFINITY; n], parent: vec![(NONE, 0); n], touched: Vec::new() }
    }
}

/// Shortest paths from `src` out to `limit` metres. Edges in `used` (node,
/// edge index) cost `USED_PENALTY` times their length, which steers later legs
/// onto roads not yet flown.
fn dijkstra(g: &Graph, src: u32, limit: f64, used: Option<&HashSet<(u32, u32)>>, tree: &mut Tree) {
    for i in tree.touched.drain(..) {
        tree.best[i as usize] = f64::INFINITY;
        tree.parent[i as usize] = (NONE, 0);
    }
    let mut heap = BinaryHeap::new();
    tree.best[src as usize] = 0.0;
    tree.touched.push(src);
    heap.push(Reverse((0u64, src)));
    while let Some(Reverse((bits, u))) = heap.pop() {
        let d = f64::from_bits(bits);
        if d > tree.best[u as usize] {
            continue;
        }
        if d > limit {
            break;
        }
        for (ei, &(v, w, _)) in g.adj[u as usize].iter().enumerate() {
            let penalty = if used.is_some_and(|used| used.contains(&(u, ei as u32))) { USED_PENALTY } else { 1.0 };
            let nd = d + f64::from(w) * penalty;
            if nd < tree.best[v as usize] {
                if tree.best[v as usize].is_infinite() {
                    tree.touched.push(v);
                }
                tree.best[v as usize] = nd;
                tree.parent[v as usize] = (u, ei as u32);
                heap.push(Reverse((nd.to_bits(), v)));
            }
        }
    }
}

const USED_PENALTY: f64 = 4.0;
/// Sector edge in metres (same as `wts_world::map::SECTOR_SIZE`).
const SECTOR_SIZE: f64 = 4000.0;
/// Dense sectors tried as waypoints before giving up on adding more.
const MAX_TRIES: usize = 24;

fn sector_of(p: [f64; 3]) -> (i32, i32) {
    ((p[0] / SECTOR_SIZE).floor() as i32, (p[2] / SECTOR_SIZE).floor() as i32)
}

/// A tour over the waypoints: starts at the second one, then always flies to
/// the nearest waypoint not yet visited. `limit` bounds each path search.
/// Returns the polyline and the map nodes crossed, or `None` if a waypoint
/// cannot be reached.
fn tour(g: &Graph, waypoints: &[u32], limit: f64, tree: &mut Tree) -> Option<(Vec<[f64; 3]>, usize)> {
    let mut used: HashSet<(u32, u32)> = HashSet::new();
    let mut left: Vec<u32> = waypoints.to_vec();
    let mut cur = left.remove(1);
    let mut points = vec![g.pos[cur as usize]];
    let mut crossed = 0;
    let mut chain = Vec::new();
    while !left.is_empty() {
        dijkstra(g, cur, limit, Some(&used), tree);
        let (slot, &next) = left.iter().enumerate().min_by(|a, b| tree.best[*a.1 as usize].total_cmp(&tree.best[*b.1 as usize]))?;
        if tree.best[next as usize].is_infinite() {
            return None;
        }
        left.remove(slot);
        chain.clear();
        let mut u = next;
        while u != cur {
            let (p, ei) = tree.parent[u as usize];
            chain.push((p, u, ei));
            u = p;
        }
        for &(a, b, ei) in chain.iter().rev() {
            let (_, _, kind) = g.adj[a as usize][ei as usize];
            emit(g, a, b, kind, &mut points);
            crossed += 1;
            used.insert((a, ei));
            if let Some(back) = g.adj[b as usize].iter().position(|e| e.0 == a && e.2 == kind.flipped()) {
                used.insert((b, back as u32));
            }
        }
        cur = next;
    }
    Some((points, crossed))
}

/// The map's road graph and what the planners rank by. Load once, plan often.
pub struct World {
    pub map: String,
    g: Graph,
    on_road: Vec<bool>,
    /// Items per sector.
    density: HashMap<(i32, i32), usize>,
    /// City item areas: ground centre, radius, city name token.
    towns: Vec<([f64; 2], f64, u64)>,
    /// Per sector, the road node nearest the sector's centre.
    anchors: HashMap<(i32, i32), u32>,
    pub stats: Stats,
}

pub fn load_world(vfs: &Vfs, jobs: &Jobs, map: &str) -> Result<World> {
    wts_trace::zone!("bench map load");
    let mut stats = Stats::default();
    let t0 = Instant::now();
    let (files, _) = vfs.list(&format!("map/{map}"));
    let sectors: Vec<(i32, i32, String)> = files.iter().filter_map(|f| sector_coords(f)).map(|(x, z, stem)| (x, z, stem.to_string())).collect();
    if sectors.is_empty() {
        bail!("map '{map}' has no sectors");
    }
    let parts = jobs.map(&sectors, 1, &|s| load_sector(vfs, map, &s.2).with_context(|| s.2.clone()));
    let mut links = Links::default();
    let mut density: HashMap<(i32, i32), usize> = HashMap::new();
    for (p, s) in parts.into_iter().zip(&sectors) {
        let p = p?;
        density.insert((s.0, s.1), p.items);
        links.nodes.extend(p.nodes);
        links.roads.extend(p.roads);
        links.prefabs.extend(p.prefabs);
        links.cities.extend(p.cities);
        stats.sectors += 1;
    }

    let mut index: HashMap<u64, u32> = HashMap::with_capacity(links.nodes.len());
    let mut g = Graph { pos: Vec::new(), rot: Vec::new(), adj: Vec::new() };
    for (uid, pos, rot) in &links.nodes {
        if !index.contains_key(uid) {
            index.insert(*uid, g.pos.len() as u32);
            g.pos.push(*pos);
            g.rot.push(*rot);
        }
    }
    g.adj.resize_with(g.pos.len(), Vec::new);
    let mut on_road = vec![false; g.pos.len()];
    for (n0, n1, length) in &links.roads {
        let (Some(&a), Some(&b)) = (index.get(n0), index.get(n1)) else { continue };
        let chord = dist(g.pos[a as usize], g.pos[b as usize]) as f32;
        let w = if *length > chord { *length } else { chord };
        g.adj[a as usize].push((b, w, Kind::RoadForward));
        g.adj[b as usize].push((a, w, Kind::RoadBackward));
        on_road[a as usize] = true;
        on_road[b as usize] = true;
        stats.roads += 1;
    }
    for uids in &links.prefabs {
        let ids: Vec<u32> = uids.iter().filter_map(|u| index.get(u).copied()).collect();
        for (i, &a) in ids.iter().enumerate() {
            for &b in &ids[i + 1..] {
                let w = dist(g.pos[a as usize], g.pos[b as usize]) as f32;
                g.adj[a as usize].push((b, w, Kind::Prefab));
                g.adj[b as usize].push((a, w, Kind::Prefab));
            }
        }
        stats.prefabs += 1;
    }
    stats.nodes = g.pos.len();
    let towns: Vec<([f64; 2], f64, u64)> = links
        .cities
        .iter()
        .filter_map(|(uid, size, token)| index.get(uid).map(|&i| ([g.pos[i as usize][0], g.pos[i as usize][2]], f64::from(*size) * 0.5, *token)))
        .collect();
    stats.cities = towns.len();

    let mut nearest: HashMap<(i32, i32), (u32, f64)> = HashMap::new();
    for i in (0..g.pos.len()).filter(|&i| on_road[i]) {
        let key = sector_of(g.pos[i]);
        let centre = [(f64::from(key.0) + 0.5) * SECTOR_SIZE, (f64::from(key.1) + 0.5) * SECTOR_SIZE];
        let d2 = (g.pos[i][0] - centre[0]).powi(2) + (g.pos[i][2] - centre[1]).powi(2);
        let slot = nearest.entry(key).or_insert((i as u32, d2));
        if d2 < slot.1 {
            *slot = (i as u32, d2);
        }
    }
    let anchors = nearest.into_iter().map(|(k, (node, _))| (k, node)).collect();
    stats.load_ms = t0.elapsed().as_secs_f64() * 1e3;
    Ok(World { map: map.to_string(), g, on_road, density, towns, anchors, stats })
}

/// Plans one route through `opt.through` and the densest sectors within reach.
pub fn plan(world: &World, opt: &Options) -> Result<(Route, Stats)> {
    wts_trace::zone!("bench route plan");
    let g = &world.g;
    let mut stats = world.stats.clone();
    let t1 = Instant::now();
    let ground = |i: usize| (g.pos[i][0] - opt.through[0]).powi(2) + (g.pos[i][2] - opt.through[1]).powi(2);
    let root = (0..g.pos.len())
        .filter(|&i| world.on_road[i])
        .min_by(|&a, &b| ground(a).total_cmp(&ground(b)))
        .context("no road nodes loaded")? as u32;
    stats.root = g.pos[root as usize];

    let reach = opt.reach_km * 1000.0;
    let mut tree = Tree::new(g.pos.len());
    dijkstra(g, root, reach, None, &mut tree);
    // Candidate waypoints: the anchors of the sectors within road reach.
    let mut ranked: Vec<(usize, (i32, i32), u32)> = world
        .anchors
        .iter()
        .filter(|(_, node)| tree.best[**node as usize] <= reach)
        .filter_map(|(key, node)| world.density.get(key).map(|&items| (items, *key, *node)))
        .collect();
    ranked.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));

    // Densest first: a sector joins the tour if it is not next to one already
    // in it and the flight still fits the time budget.
    let towns: Vec<([f64; 2], f64)> = world.towns.iter().map(|t| (t.0, t.1)).collect();
    let mut waypoints = vec![root];
    let mut picked: Option<(Route, usize, usize)> = None;
    let mut tries = 0;
    for &(items, key, node) in &ranked {
        if tries == MAX_TRIES {
            break;
        }
        let p = g.pos[node as usize];
        if waypoints.iter().any(|&w| (g.pos[w as usize][0] - p[0]).hypot(g.pos[w as usize][2] - p[2]) < opt.min_apart_km * 1000.0) {
            continue;
        }
        tries += 1;
        waypoints.push(node);
        // Two waypoints are at most 2 x reach apart; used roads cost 4 x.
        let Some((mut points, crossed)) = tour(g, &waypoints, reach * 2.0 * USED_PENALTY, &mut tree) else {
            waypoints.pop();
            continue;
        };
        points.dedup_by(|b, a| dist(*a, *b) < 0.01);
        for p in &mut points {
            *p = p.map(|v| (v * 1000.0).round() / 1000.0);
        }
        let mut counted = Stats::default();
        let speed = speeds(&points, &towns, &mut counted);
        let mut route = Route::new(&opt.name, &world.map, opt.map_scale, points, speed);
        route.speed_scale = opt.speed_scale;
        if route.duration_s() <= opt.seconds {
            picked = Some((route, crossed, counted.town_points));
            stats.dense.push((key, items));
        } else {
            waypoints.pop();
        }
    }
    let (route, crossed, town_points) = picked.with_context(|| format!("no dense sector within {} km fits a {} s flight", opt.reach_km, opt.seconds))?;
    stats.route_nodes = crossed;
    stats.town_points = town_points;
    stats.waypoints = waypoints.len();
    stats.path_ms = t1.elapsed().as_secs_f64() * 1e3;
    Ok((route, stats))
}

/// Loads the map and plans one route (the gate route).
pub fn generate(vfs: &Vfs, jobs: &Jobs, opt: &Options) -> Result<(Route, Stats)> {
    plan(&load_world(vfs, jobs, &opt.map)?, opt)
}

pub struct CityOptions {
    /// How many city routes to make.
    pub count: usize,
    pub map_scale: f64,
    /// Longest flight per city, in seconds at `speed_scale`.
    pub seconds: f64,
    pub speed_scale: f64,
    /// Each route stays within this road distance of its centre (km of map).
    pub reach_km: f64,
    /// Waypoints inside one city are at least this far apart (km of map).
    pub min_apart_km: f64,
    /// City centres are at least this far apart (km of map).
    pub spacing_km: f64,
}

/// Where the real game and the engine can both be started for one city: a
/// road node on the route, facing the way the route leaves it.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StartSpot {
    pub position: [f64; 3],
    /// Unit vector along the route.
    pub forward: [f64; 3],
    /// Degrees: 0 looks north (-Z), 90 east (+X), as `wts shot --look` takes it.
    pub yaw_deg: f64,
    /// Distance along the city's route (map metres).
    pub route_m: f64,
}

pub struct CityRoute {
    /// City name from the map's City item, or the sector name if none is near.
    pub name: String,
    pub sector: (i32, i32),
    pub items: usize,
    pub route: Route,
    pub start: StartSpot,
}

/// A start spot stays this far (route metres) from a node where the road
/// graph ends.
const START_CLEAR_M: f64 = 50.0;

/// The first route point at least [`START_CLEAR_M`] of route past point `i`,
/// or before it when the route ends sooner.
fn clear_of_end(route: &Route, i: usize) -> usize {
    let at = route.distance_at(i);
    (i..route.points.len())
        .find(|&k| route.distance_at(k) - at >= START_CLEAR_M)
        .or_else(|| (0..i).rev().find(|&k| at - route.distance_at(k) >= START_CLEAR_M))
        .unwrap_or(i)
}

/// One short route through each of the densest city centres: sectors ranked
/// by item count, one per city, centres at least `spacing_km` apart. The
/// start spot is the centre sector's anchor node (its road node nearest the
/// sector centre), which every route passes; when the road graph ends at
/// that node, the spot is [`START_CLEAR_M`] along the route from it.
pub fn cities(world: &World, opt: &CityOptions) -> Result<Vec<CityRoute>> {
    let g = &world.g;
    let mut ranked: Vec<(usize, (i32, i32), u32)> =
        world.anchors.iter().filter_map(|(key, node)| world.density.get(key).map(|&items| (items, *key, *node))).collect();
    ranked.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
    let mut out: Vec<CityRoute> = Vec::new();
    let mut seen: HashSet<u64> = HashSet::new();
    let mut centres: Vec<[f64; 3]> = Vec::new();
    for &(items, key, node) in ranked.iter().take(400) {
        if out.len() == opt.count {
            break;
        }
        let p = g.pos[node as usize];
        if centres.iter().any(|c| (c[0] - p[0]).hypot(c[2] - p[2]) < opt.spacing_km * 1000.0) {
            continue;
        }
        // The nearest City item within 6 km names the sector.
        let city = world
            .towns
            .iter()
            .map(|t| ((t.0[0] - p[0]).hypot(t.0[1] - p[2]), t.2))
            .filter(|(d, _)| *d < 6000.0)
            .min_by(|a, b| a.0.total_cmp(&b.0))
            .map(|(_, token)| token);
        if city.is_some_and(|token| seen.contains(&token)) {
            continue;
        }
        let name = city.map_or_else(|| format!("sec{:+05}{:+05}", key.0, key.1), wts_formats::token_text);
        let plan_opt = Options {
            name: format!("ats-city-{name}"),
            map: world.map.clone(),
            map_scale: opt.map_scale,
            seconds: opt.seconds,
            speed_scale: opt.speed_scale,
            reach_km: opt.reach_km,
            min_apart_km: opt.min_apart_km,
            through: [p[0], p[2]],
        };
        let Ok((route, _)) = plan(world, &plan_opt) else { continue };
        let Some(i) = (0..route.points.len()).find(|&i| dist(route.points[i], p) < 0.01) else { continue };
        // Where the road graph ends, the road stops under the middle of a truck
        // placed on the node and the game drops it through the map (Billings
        // and Nampa, 2026-12-05, docs/missing-materials.md). Start along the route.
        let i = if g.adj[node as usize].len() < 2 { clear_of_end(&route, i) } else { i };
        // Heading: the way the route leaves the spot (arrives, if it ends there).
        let j = i.min(route.points.len() - 2);
        let (a, b) = (route.points[j], route.points[j + 1]);
        let l = dist(a, b).max(1e-9);
        let forward = [(b[0] - a[0]) / l, (b[1] - a[1]) / l, (b[2] - a[2]) / l];
        let round = |v: f64| (v * 1e4).round() / 1e4;
        let start = StartSpot {
            position: route.points[i],
            forward: forward.map(round),
            yaw_deg: (forward[0].atan2(-forward[2]).to_degrees().rem_euclid(360.0) * 100.0).round() / 100.0,
            route_m: (route.distance_at(i) * 1000.0).round() / 1000.0,
        };
        if let Some(token) = city {
            seen.insert(token);
        }
        centres.push(p);
        out.push(CityRoute { name, sector: key, items, route, start });
    }
    if out.len() < opt.count {
        bail!("only {} of {} city routes could be made", out.len(), opt.count);
    }
    Ok(out)
}

pub const CITIES_FORMAT: &str = "wts-bench-cities";

/// `bench/cities/index.json`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CityIndex {
    pub format: String,
    pub version: u32,
    pub map: String,
    pub cities: Vec<CityEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CityEntry {
    /// 1 is the densest.
    pub rank: usize,
    pub name: String,
    /// Route file, next to the index.
    pub file: String,
    /// Sector coordinates (x, z) of the city centre; a sector is 4000 m.
    pub sector: [i32; 2],
    /// Map items in that sector.
    pub items: usize,
    pub map_length_km: f64,
    /// Flight time at the route's `speed_scale`.
    pub flight_s: f64,
    pub speed_scale: f64,
    pub start: StartSpot,
}
